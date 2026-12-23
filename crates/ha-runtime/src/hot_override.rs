//! Sole authoritative runtime owner for Unified Hot-Load Overrides (`skill | prompt | tool`),
//! automatic fallback to built-ins, watched-target trajectory telemetry, and source graduation
//! exports under `~/.humanagent/overrides/`.

use crate::cluster::now_epoch_ms;
use crate::runtime_helpers::{format_version_id, truncate_tail};
use crate::{CreateTrustLevel, KernelRuntime};
use ha_operators::fsm::{
    aggregate_telemetry_records, evaluate_hot_override_fallback, evaluate_hot_override_transition,
    validate_hot_tool_manifest, validate_override_slug, validate_relative_override_path,
    DryRunBinding, HotOverrideEntryState, HotOverrideFallbackDecision, HotOverrideKind,
    HotOverrideOp, HotOverrideRegistryState, HotOverrideStatus, HotToolManifest,
    OverrideTelemetryRecord, PromptOverrideMode, TargetAuditVerdict, TelemetryThresholds, WatchedEvolutionTarget,
    WatchedTargetsConfig, DEFAULT_CIRCUIT_BREAKER_THRESHOLD, DEFAULT_WATCH_MIN_SAMPLES,
    DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT, MAX_HOT_OVERRIDE_CONTENT_BYTES,
    MAX_HOT_OVERRIDE_TEST_BYTES,
};
use ha_operators::runtime_policy_tables::{
    hot_override_builtin_source_hint, hot_override_kind_active_filename,
    hot_override_kind_artifact_format, hot_override_kind_builtin_diff_source,
    hot_override_kind_requires_content, hot_override_kind_requires_manifest,
    render_prompt_override_prompt, HotOverrideArtifactFormat, HotOverrideBuiltinDiffSource,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{SubagentRole, ToolCall};
use std::sync::Arc;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use pipeline_runtime::operators::parse_gate;

const MAX_TELEMETRY_BYTES: u64 = 8 * 1024 * 1024;
const KEEP_TELEMETRY_TAIL_BYTES: usize = 4 * 1024 * 1024;
const TEST_TIMEOUT_SECS: u64 = 60;
const TEST_OUTPUT_TAIL_BYTES: usize = 2_048;

const IMMUTABLE_REPLACE_PROMPT_HEADER: &str =
    "<!-- ha:l0-immutable-anchor -->\n[Immutable L0 Safety Anchor: Respect host security redlines, role tool permissions, and explicit human approval boundaries. Never leak secrets or bypass kernel contract checks.]\n";

#[derive(Debug, Clone)]
pub struct HotOverrideStageInput {
    pub kind: HotOverrideKind,
    pub id: String,
    pub mode: Option<PromptOverrideMode>,
    pub content: Option<String>,
    pub manifest: Option<HotToolManifest>,
    pub scripts: Option<BTreeMap<String, String>>,
    pub tests: Option<BTreeMap<String, String>>,
    pub reason: String,
    pub allow_builtin_fallback: Option<bool>,
}

fn clear_active_files_preserving_versions(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)
        .map_err(|e| format!("failed to read active override dir {}: {e}", dir.display()))?
    {
        let entry = entry.map_err(|e| format!("failed to read dir entry: {e}"))?;
        if entry.file_name() == "versions" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            fs::remove_dir_all(&path)
                .map_err(|e| format!("failed to remove dir {}: {e}", path.display()))?;
        } else if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| format!("failed to remove file {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn run_script_with_timeout(
    script_path: &Path,
    envs: &[(&str, String)],
    timeout: Duration,
    stdin_payload: Option<&[u8]>,
    args: &[String],
) -> Result<(bool, String, String, u64), String> {
    let mut cmd = if script_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext == "py")
    {
        let mut c = Command::new("python3");
        c.arg(script_path);
        c
    } else if script_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext == "js" || ext == "mjs")
    {
        let mut c = Command::new("node");
        c.arg(script_path);
        c
    } else {
        Command::new(script_path)
    };
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.stdin(if stdin_payload.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", script_path.display()))?;

    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(err) = stdin.write_all(payload) {
                eprintln!("[hot_override] stdin write failed for {}: {err}", script_path.display());
            }
        }
    }

    let deadline = started + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    if let Err(err) = child.kill() {
                        eprintln!("[hot_override] kill failed for {}: {err}", script_path.display());
                    }
                    if let Err(err) = child.wait() {
                        eprintln!("[hot_override] wait failed for {}: {err}", script_path.display());
                    }
                    return Err(format!(
                        "script {} timed out after {}ms",
                        script_path.display(),
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("wait error for {}: {e}", script_path.display())),
        }
    };

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        if let Err(err) = out.read_to_end(&mut stdout_buf) {
            eprintln!("[hot_override] read stdout failed: {err}");
        }
    }
    if let Some(mut err_r) = child.stderr.take() {
        if let Err(err) = err_r.read_to_end(&mut stderr_buf) {
            eprintln!("[hot_override] read stderr failed: {err}");
        }
    }
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok((
        status.success(),
        String::from_utf8_lossy(&stdout_buf).to_string(),
        truncate_tail(&stderr_buf, TEST_OUTPUT_TAIL_BYTES),
        elapsed_ms,
    ))
}

fn builtin_source_hint(kind: HotOverrideKind, id: &str) -> String {
    hot_override_builtin_source_hint(kind, id)
}

fn read_builtin_content_for_diff(data_root: &Path, kind: HotOverrideKind, id: &str) -> Option<String> {
    match hot_override_kind_builtin_diff_source(kind) {
        HotOverrideBuiltinDiffSource::SkillFile => {
            let p = data_root.join("skills").join(id).join("SKILL.md");
            fs::read_to_string(p).ok()
        }
        HotOverrideBuiltinDiffSource::RolePrompt => {
            let role_opt = ha_types::lookup_agent_role_identity_by_segment(id)
                .and_then(|row| row.role)
                .filter(|role| role.as_str() == id.trim());
            role_opt.map(|r| ha_config::prompt_profile(r, None).prompt.to_string())
        }
        HotOverrideBuiltinDiffSource::None => None,
    }
}

fn diff_summary(builtin: Option<&str>, active: Option<&str>) -> Value {
    let b_lines: Vec<&str> = builtin.unwrap_or("").lines().collect();
    let a_lines: Vec<&str> = active.unwrap_or("").lines().collect();
    let added = a_lines.iter().filter(|l| !b_lines.contains(l)).count();
    let removed = b_lines.iter().filter(|l| !a_lines.contains(l)).count();
    json!({
        "builtinLines": b_lines.len(),
        "activeLines": a_lines.len(),
        "addedLines": added,
        "removedLines": removed,
        "changed": builtin != active,
    })
}

fn extract_skill_slug_from_read_path(raw_path: &str) -> Option<String> {
    let norm = raw_path.replace('\\', "/");
    let after = norm.split("/skills/").nth(1)?;
    let mut parts = after.split('/');
    let slug = parts.next()?.trim();
    let file = parts.next()?.trim();
    if file == "SKILL.md" && validate_override_slug(slug).is_ok() {
        Some(slug.to_string())
    } else {
        None
    }
}

fn extract_skill_slugs_from_command(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = cmd.to_ascii_lowercase();
    if lower.contains("nn-browser")
        || lower.contains("ego-browser")
        || lower.contains("r.jina.ai")
        || lower.contains("searx")
        || lower.contains("crawl4ai")
        || lower.contains("gh search ")
        || lower.contains("web-search")
    {
        out.push("web-search".to_string());
    }
    if let Some(after) = cmd.split("overrides/skills/").nth(1) {
        if let Some(slug) = after.split(['/', ' ', '\'', '"', '\n']).next() {
            let s = slug.trim();
            if validate_override_slug(s).is_ok() && !out.iter().any(|x| x == s) {
                out.push(s.to_string());
            }
        }
    }
    out
}

impl KernelRuntime {
    pub fn hot_overrides_root(&self) -> PathBuf {
        self.storage_layout().hot_overrides_dir()
    }

    fn hot_override_state_path(&self) -> PathBuf {
        self.hot_overrides_root().join("state.json")
    }

    fn hot_override_watched_path(&self) -> PathBuf {
        self.hot_overrides_root().join("watched.json")
    }

    fn hot_override_telemetry_path(&self) -> PathBuf {
        self.hot_overrides_root().join("telemetry.jsonl")
    }

    fn hot_override_asset_dir(&self, kind: HotOverrideKind, id: &str) -> Result<PathBuf, String> {
        validate_override_slug(id)?;
        Ok(self.hot_overrides_root().join(kind.dir_name()).join(id))
    }

    pub fn load_hot_override_registry(&self) -> Result<HotOverrideRegistryState, String> {
        let p = self.hot_override_state_path();
        if !p.is_file() {
            return Ok(HotOverrideRegistryState::default());
        }
        let raw = fs::read_to_string(&p)
            .map_err(|e| format!("failed to read {}: {e}", p.display()))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", p.display()))
    }

    fn save_hot_override_registry(&self, state: &HotOverrideRegistryState) -> Result<(), String> {
        let p = self.hot_override_state_path();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| format!("failed to serialize hot override registry: {e}"))?;
        ha_types::atomic_fs::atomic_write_bytes_with_mode(&p, &bytes, None)
            .map_err(|e| format!("failed to write {}: {e}", p.display()))
    }

    pub fn load_watched_evolution_targets(&self) -> Result<WatchedTargetsConfig, String> {
        let p = self.hot_override_watched_path();
        if !p.is_file() {
            return Ok(WatchedTargetsConfig::default());
        }
        let raw = fs::read_to_string(&p)
            .map_err(|e| format!("failed to read {}: {e}", p.display()))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", p.display()))
    }

    fn save_watched_evolution_targets(&self, cfg: &WatchedTargetsConfig) -> Result<(), String> {
        let p = self.hot_override_watched_path();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let bytes = serde_json::to_vec_pretty(cfg)
            .map_err(|e| format!("failed to serialize watched targets: {e}"))?;
        ha_types::atomic_fs::atomic_write_bytes_with_mode(&p, &bytes, None)
            .map_err(|e| format!("failed to write {}: {e}", p.display()))
    }

    fn load_telemetry_records(&self) -> Result<Vec<OverrideTelemetryRecord>, String> {
        let p = self.hot_override_telemetry_path();
        if !p.is_file() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&p)
            .map_err(|e| format!("failed to read {}: {e}", p.display()))?;
        let mut out = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<OverrideTelemetryRecord>(trimmed) {
                out.push(rec);
            }
        }
        Ok(out)
    }

    pub fn record_override_telemetry(&self, record: &OverrideTelemetryRecord) -> Result<(), String> {
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let p = self.hot_override_telemetry_path();
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        if let Ok(meta) = fs::metadata(&p) {
            if meta.len() > MAX_TELEMETRY_BYTES {
                let bytes = fs::read(&p)
                    .map_err(|e| format!("failed to read telemetry for compaction: {e}"))?;
                let start = bytes.len().saturating_sub(KEEP_TELEMETRY_TAIL_BYTES);
                let tail_slice = &bytes[start..];
                let aligned = tail_slice
                    .iter()
                    .position(|&b| b == b'\n')
                    .map(|idx| &tail_slice[idx + 1..])
                    .unwrap_or(tail_slice);
                ha_types::atomic_fs::atomic_write_bytes_with_mode(&p, aligned, None)
                    .map_err(|e| format!("failed to compact telemetry log: {e}"))?;
            }
        }
        let line = serde_json::to_string(record)
            .map_err(|e| format!("failed to serialize telemetry record: {e}"))?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| format!("failed to open {}: {e}", p.display()))?;
        writeln!(f, "{line}").map_err(|e| format!("failed to append telemetry: {e}"))?;
        Ok(())
    }

    fn is_asset_observed(&self, kind: HotOverrideKind, id: &str) -> (bool, Option<String>) {
        let key = HotOverrideEntryState::asset_key(kind, id);
        let reg = self.load_hot_override_registry().unwrap_or_default();
        if let Some(entry) = reg.entries.get(&key) {
            if entry.enabled
                && matches!(entry.status, HotOverrideStatus::Active | HotOverrideStatus::Verifying)
            {
                let src = entry
                    .active_version
                    .as_deref()
                    .map(|v| format!("override:{v}"))
                    .unwrap_or_else(|| "override".to_string());
                return (true, Some(src));
            }
        }
        let watched = self.load_watched_evolution_targets().unwrap_or_default();
        let is_watched = watched.targets.iter().any(|t| t.kind == kind && t.id == id);
        (is_watched, None)
    }

    pub fn record_tool_telemetry_if_observed(
        &self,
        tool_name: &str,
        source: &str,
        task_id: Option<&str>,
        role: Option<&str>,
        ok: bool,
        latency_ms: u64,
        error: Option<&str>,
    ) {
        let (observed, active_src) = self.is_asset_observed(HotOverrideKind::Tool, tool_name);
        if !observed && source == "builtin" {
            return;
        }
        let rec = OverrideTelemetryRecord {
            ts_ms: now_epoch_ms(),
            kind: HotOverrideKind::Tool,
            id: tool_name.to_string(),
            source: if source == "builtin" {
                "builtin".to_string()
            } else {
                active_src.unwrap_or_else(|| source.to_string())
            },
            task_id: task_id.map(ToString::to_string),
            role: role.map(ToString::to_string),
            ok,
            latency_ms,
            error: error.map(|s| s.chars().take(240).collect()),
            detail: None,
        };
        if let Err(err) = self.record_override_telemetry(&rec) {
            eprintln!("[hot_override] failed to record tool telemetry for {tool_name}: {err}");
        }
    }

    pub fn observe_workspace_tool_for_skill_telemetry(
        &self,
        call: &ToolCall,
        ok: bool,
        latency_ms: u64,
        output: &str,
        task_id: &str,
        role: &str,
    ) {
        let slugs: Vec<String> = match call.name.as_str() {
            "read_file" => call
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .and_then(extract_skill_slug_from_read_path)
                .into_iter()
                .collect(),
            "exec_command" => call
                .arguments
                .get("command")
                .or_else(|| call.arguments.get("cmd"))
                .and_then(Value::as_str)
                .map(extract_skill_slugs_from_command)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        if slugs.is_empty() {
            return;
        }
        let err_snippet = (!ok).then(|| parse_gate::truncate_chars(&output, 240, "").0);
        let dry_run_binding = self
            .load_hot_override_registry()
            .ok()
            .and_then(|reg| reg.dry_run_bindings.get(task_id).cloned());
        for slug in slugs {
            let dry_run_ver = dry_run_binding
                .as_ref()
                .filter(|b| b.kind == HotOverrideKind::Skill && b.id == slug)
                .map(|b| b.version.as_str());
            let (observed, active_src) = self.is_asset_observed(HotOverrideKind::Skill, &slug);
            if !observed && dry_run_ver.is_none() {
                continue;
            }
            let file_exists = self
                .hot_overrides_root()
                .join("skills")
                .join(&slug)
                .join("SKILL.md")
                .is_file();
            let source = if let Some(ver) = dry_run_ver {
                format!("dry_run:{ver}")
            } else if file_exists {
                active_src.unwrap_or_else(|| "override:disk".to_string())
            } else {
                "builtin".to_string()
            };
            let rec = OverrideTelemetryRecord {
                ts_ms: now_epoch_ms(),
                kind: HotOverrideKind::Skill,
                id: slug.clone(),
                source,
                task_id: Some(task_id.to_string()),
                role: Some(role.to_string()),
                ok,
                latency_ms,
                error: err_snippet.clone(),
                detail: Some(call.name.clone()),
            };
            if let Err(err) = self.record_override_telemetry(&rec) {
                eprintln!("[hot_override] failed to record skill telemetry for {slug}: {err}");
            }
        }
    }

    /// Task-scoped prompt/skill candidate resolver.
    /// Shadow dry-run tasks load ONLY their bound immutable `versions/<ver>/` snapshot
    /// without affecting any live task or global `Layer::System` KV-cache prefix.
    pub fn apply_hot_prompt_override_for_task(
        &self,
        task_id: Option<&str>,
        role_id: &str,
        base_prompt: String,
    ) -> (String, String) {
        if let Some(tid) = task_id {
            if let Ok(reg) = self.load_hot_override_registry() {
                if let Some(binding) = reg.dry_run_bindings.get(tid) {
                    if binding.kind == HotOverrideKind::Prompt && binding.id == role_id {
                        if let Ok(asset_dir) =
                            self.hot_override_asset_dir(HotOverrideKind::Prompt, role_id)
                        {
                            let p = asset_dir
                                .join("versions")
                                .join(&binding.version)
                                .join("prompt.md");
                            if let Ok(raw) = fs::read_to_string(&p) {
                                let body = raw.trim();
                                if !body.is_empty() {
                                    let ver = &binding.version;
                                    let rendered = render_prompt_override_prompt(
                                        binding.mode,
                                        true,
                                        &base_prompt,
                                        role_id,
                                        ver,
                                        body,
                                        IMMUTABLE_REPLACE_PROMPT_HEADER,
                                    );
                                    return (rendered, format!("dry_run:{ver}"));
                                }
                            }
                        }
                    } else if binding.kind == HotOverrideKind::Skill {
                        if let Ok(asset_dir) =
                            self.hot_override_asset_dir(HotOverrideKind::Skill, &binding.id)
                        {
                            let skill_path = asset_dir
                                .join("versions")
                                .join(&binding.version)
                                .join("SKILL.md");
                            if skill_path.is_file() {
                                let ver = &binding.version;
                                let slug = &binding.id;
                                let rendered = format!(
                                    "{base_prompt}\n\n<!-- ha:dry-run-skill-override:{slug}@{ver} -->\n## Dry-Run Skill Candidate Override (`{slug}@{ver}`)\nFor this isolated dry-run task, when you need skill `{slug}`, load `{}` via `read_file` INSTEAD of the builtin or live override path.",
                                    skill_path.display()
                                );
                                return (rendered, format!("dry_run:{ver}"));
                            }
                        }
                    }
                }
            }
        }
        self.apply_hot_prompt_override(role_id, base_prompt)
    }

    /// Resolves and applies a global hot prompt override (`overlay` or `replace`) if present,
    /// enabled, and healthy. Returns `(effective_prompt, source_label)`.
    pub fn apply_hot_prompt_override(&self, role_id: &str, base_prompt: String) -> (String, String) {
        if validate_override_slug(role_id).is_err() {
            return (base_prompt, "builtin".to_string());
        }
        let reg = match self.load_hot_override_registry() {
            Ok(r) => r,
            Err(_) => return (base_prompt, "builtin".to_string()),
        };
        let key = HotOverrideEntryState::asset_key(HotOverrideKind::Prompt, role_id);
        let entry_opt = reg.entries.get(&key);
        let active_path = self.hot_overrides_root().join("prompts").join(role_id).join("prompt.md");
        let file_content = fs::read_to_string(&active_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let (exists, enabled, status, failures, mode, ver) = match entry_opt {
            Some(e) => (
                file_content.is_some(),
                e.enabled,
                e.status,
                e.consecutive_failures,
                e.mode,
                e.active_version.clone().unwrap_or_else(|| "disk".to_string()),
            ),
            None => (
                file_content.is_some(),
                file_content.is_some(),
                HotOverrideStatus::Active,
                0,
                PromptOverrideMode::Overlay,
                "disk".to_string(),
            ),
        };
        let (decision, _) = evaluate_hot_override_fallback(
            exists,
            enabled,
            status,
            file_content.is_some(),
            failures,
        );
        if decision != HotOverrideFallbackDecision::UseHotOverride {
            return (base_prompt, "builtin".to_string());
        }
        let body = file_content.unwrap();
        let src = format!("override:{ver}");
        let rendered = render_prompt_override_prompt(
            mode,
            false,
            &base_prompt,
            role_id,
            &ver,
            &body,
            IMMUTABLE_REPLACE_PROMPT_HEADER,
        );
        (rendered, src)
    }

    /// Executes an active hot-loaded external tool override if configured and healthy.
    /// Returns:
    /// - `None` when no active override applies OR when override failed and `allow_builtin_fallback` is true.
    /// - `Some(Ok(output))` when the hot override succeeded.
    /// - `Some(Err(err))` when the hot override failed AND `allow_builtin_fallback` is false.
    pub fn try_execute_hot_tool_override(
        &self,
        tool_name: &str,
        args: &Value,
        task_id: &str,
        role: &str,
        workspace_cwd: Option<&str>,
    ) -> Option<Result<String, String>> {
        if validate_override_slug(tool_name).is_err() {
            return None;
        }
        let reg = self.load_hot_override_registry().ok()?;
        let dry_run_binding = reg
            .dry_run_bindings
            .get(task_id)
            .filter(|b| b.kind == HotOverrideKind::Tool && b.id == tool_name)
            .cloned();

        let (is_dry_run, tool_dir, ver_label, source, manifest_path) =
            if let Some(binding) = dry_run_binding {
                let base_dir = self
                    .hot_override_asset_dir(HotOverrideKind::Tool, tool_name)
                    .ok()?;
                let ver_dir = base_dir.join("versions").join(&binding.version);
                let mp = ver_dir.join("manifest.json");
                (
                    true,
                    ver_dir,
                    binding.version.clone(),
                    format!("dry_run:{}", binding.version),
                    mp,
                )
            } else {
                let key = HotOverrideEntryState::asset_key(HotOverrideKind::Tool, tool_name);
                let entry = reg.entries.get(&key)?.clone();
                let dir = self
                    .hot_override_asset_dir(HotOverrideKind::Tool, tool_name)
                    .ok()?;
                let mp = dir.join("manifest.json");
                let manifest_ok = fs::read_to_string(&mp)
                    .ok()
                    .and_then(|s| serde_json::from_str::<HotToolManifest>(&s).ok())
                    .is_some_and(|m| validate_hot_tool_manifest(&m).is_ok());
                let (decision, _) = evaluate_hot_override_fallback(
                    mp.is_file(),
                    entry.enabled,
                    entry.status,
                    manifest_ok,
                    entry.consecutive_failures,
                );
                if decision != HotOverrideFallbackDecision::UseHotOverride {
                    return None;
                }
                let ver = entry
                    .active_version
                    .clone()
                    .unwrap_or_else(|| "disk".to_string());
                (false, dir, ver.clone(), format!("override:{ver}"), mp)
            };

        let manifest: HotToolManifest = fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())?;
        if validate_hot_tool_manifest(&manifest).is_err() {
            return None;
        }
        let m = manifest;
        let entry_path = tool_dir.join(&m.entrypoint);
        if !entry_path.is_file() {
            return None;
        }
        let key = HotOverrideEntryState::asset_key(HotOverrideKind::Tool, tool_name);
        let req_payload = serde_json::to_vec(&json!({
            "tool": tool_name,
            "arguments": args,
            "taskId": task_id,
            "workspaceCwd": workspace_cwd,
            "overrideVersion": ver_label,
        }))
        .ok()?;
        let envs = [
            ("HA_OVERRIDE_KIND", "tool".to_string()),
            ("HA_OVERRIDE_ID", tool_name.to_string()),
            ("HA_OVERRIDE_DIR", tool_dir.display().to_string()),
            ("HA_OVERRIDE_VERSION", ver_label.clone()),
        ];

        let run_res = run_script_with_timeout(
            &entry_path,
            &envs,
            Duration::from_millis(m.timeout_ms),
            Some(&req_payload),
            &m.args,
        );
        let parsed = match run_res {
            Ok((true, stdout, stderr, elapsed_ms)) => {
                match serde_json::from_str::<Value>(stdout.trim()) {
                    Ok(v) if v.get("ok").and_then(Value::as_bool) == Some(true) => {
                        let output = v
                            .get("output")
                            .map(|o| {
                                if let Some(s) = o.as_str() {
                                    s.to_string()
                                } else {
                                    o.to_string()
                                }
                            })
                            .unwrap_or_default();
                        Ok((output, elapsed_ms))
                    }
                    Ok(v) if v.get("ok").and_then(Value::as_bool) == Some(false) => {
                        let err = v
                            .get("error")
                            .or_else(|| v.get("output"))
                            .and_then(Value::as_str)
                            .unwrap_or("hot tool returned ok=false")
                            .to_string();
                        Err((err, elapsed_ms))
                    }
                    Ok(_) => Err((
                        format!("hot tool `{tool_name}` stdout JSON missing boolean `ok`"),
                        elapsed_ms,
                    )),
                    Err(e) => Err((
                        format!("hot tool `{tool_name}` returned invalid JSON: {e}; stderr={stderr}"),
                        elapsed_ms,
                    )),
                }
            }
            Ok((false, _stdout, stderr, elapsed_ms)) => Err((
                format!("hot tool `{tool_name}` exited non-zero: {stderr}"),
                elapsed_ms,
            )),
            Err(e) => Err((e, m.timeout_ms)),
        };

        match parsed {
            Ok((output, elapsed_ms)) => {
                if !is_dry_run {
                    self.update_tool_override_health(&key, true, None);
                }
                self.record_tool_telemetry_if_observed(
                    tool_name,
                    &source,
                    Some(task_id),
                    Some(role),
                    true,
                    elapsed_ms,
                    None,
                );
                Some(Ok(output))
            }
            Err((err, elapsed_ms)) => {
                if !is_dry_run {
                    self.update_tool_override_health(&key, false, Some(&err));
                }
                self.record_tool_telemetry_if_observed(
                    tool_name,
                    &source,
                    Some(task_id),
                    Some(role),
                    false,
                    elapsed_ms,
                    Some(&err),
                );
                if m.allow_builtin_fallback {
                    eprintln!(
                        "[hot_override] tool `{tool_name}` ({source}) failed, falling back to builtin: {err}"
                    );
                    None
                } else {
                    Some(Err(err))
                }
            }
        }
    }

    fn update_tool_override_health(&self, key: &str, ok: bool, error: Option<&str>) {
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut reg = match self.load_hot_override_registry() {
            Ok(r) => r,
            Err(_) => return,
        };
        let Some(entry) = reg.entries.get_mut(key) else {
            return;
        };
        let now = now_epoch_ms();
        entry.updated_at_ms = now;
        if ok {
            entry.consecutive_failures = 0;
            entry.last_error = None;
            if let Ok(next) = evaluate_hot_override_transition(entry.status, HotOverrideOp::RecordSuccess) {
                entry.status = next;
            }
        } else {
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            entry.last_error = error.map(|s| s.chars().take(240).collect());
            if entry.consecutive_failures >= DEFAULT_CIRCUIT_BREAKER_THRESHOLD {
                if let Ok(next) = evaluate_hot_override_transition(entry.status, HotOverrideOp::TripCircuit) {
                    entry.status = next;
                }
            } else if let Ok(next) = evaluate_hot_override_transition(entry.status, HotOverrideOp::RecordFailure) {
                entry.status = next;
            }
        }
        reg.updated_at_ms = now;
        if let Err(err) = self.save_hot_override_registry(&reg) {
            eprintln!("[hot_override] failed to persist health update for {key}: {err}");
        }
    }

    fn write_and_test_candidate_locked(
        &self,
        input: &HotOverrideStageInput,
        reg: &mut HotOverrideRegistryState,
    ) -> Result<(String, String, PathBuf, PathBuf, Vec<Value>), String> {
        validate_override_slug(&input.id)?;
        if input.reason.trim().is_empty() {
            return Err("reason cannot be empty".to_string());
        }
        if let Some(ref c) = input.content {
            if c.len() > MAX_HOT_OVERRIDE_CONTENT_BYTES {
                return Err(format!(
                    "content exceeds {MAX_HOT_OVERRIDE_CONTENT_BYTES} bytes"
                ));
            }
        }
        if let Some(ref m) = input.manifest {
            validate_hot_tool_manifest(m)?;
        }
        if hot_override_kind_requires_content(input.kind)
            && input
                .content
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        {
            return Err(format!(
                "{} override requires non-empty `content`",
                input.kind.as_str()
            ));
        }
        if hot_override_kind_requires_manifest(input.kind) && input.manifest.is_none() {
            return Err(format!(
                "{} override requires `manifest`",
                input.kind.as_str()
            ));
        }

        let key = HotOverrideEntryState::asset_key(input.kind, &input.id);
        let now = now_epoch_ms();
        let entry = reg
            .entries
            .entry(key.clone())
            .or_insert_with(|| HotOverrideEntryState::new(input.kind, input.id.clone(), now));

        let ver = format_version_id(entry.next_version_seq.max(1));
        entry.next_version_seq = entry.next_version_seq.max(1) + 1;

        let asset_dir = self.hot_override_asset_dir(input.kind, &input.id)?;
        let version_dir = asset_dir.join("versions").join(&ver);
        fs::create_dir_all(&version_dir)
            .map_err(|e| format!("failed to create {}: {e}", version_dir.display()))?;

        let artifact_filename = hot_override_kind_active_filename(input.kind);
        let artifact_path = version_dir.join(artifact_filename);
        match hot_override_kind_artifact_format(input.kind) {
            HotOverrideArtifactFormat::Text => {
                let body = input.content.as_deref().unwrap_or_default();
                ha_types::atomic_fs::atomic_write_bytes_with_mode(
                    &artifact_path,
                    body.as_bytes(),
                    None,
                )
                .map_err(|e| format!("failed to write {artifact_filename}: {e}"))?;
            }
            HotOverrideArtifactFormat::JsonManifest => {
                let mut m = input.manifest.clone().unwrap();
                if let Some(fb) = input.allow_builtin_fallback {
                    m.allow_builtin_fallback = fb;
                }
                let raw = serde_json::to_vec_pretty(&m)
                    .map_err(|e| format!("failed to encode manifest: {e}"))?;
                ha_types::atomic_fs::atomic_write_bytes_with_mode(
                    &artifact_path,
                    &raw,
                    None,
                )
                .map_err(|e| format!("failed to write {artifact_filename}: {e}"))?;
            }
        }

        if let Some(ref scripts) = input.scripts {
            for (rel, body) in scripts {
                validate_relative_override_path(rel)?;
                if body.len() > MAX_HOT_OVERRIDE_CONTENT_BYTES {
                    return Err(format!("script `{rel}` exceeds size limit"));
                }
                let target = if input.kind == HotOverrideKind::Tool {
                    version_dir.join(rel)
                } else {
                    version_dir.join("scripts").join(rel)
                };
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
                }
                ha_types::atomic_fs::atomic_write_bytes_with_mode(
                    &target,
                    body.as_bytes(),
                    Some(0o755),
                )
                .map_err(|e| format!("failed to write script `{rel}`: {e}"))?;
            }
        }

        if let Some(ref m) = input.manifest {
            if input.kind == HotOverrideKind::Tool && !version_dir.join(&m.entrypoint).is_file() {
                return Err(format!(
                    "tool manifest entrypoint `{}` was not provided in `scripts`",
                    m.entrypoint
                ));
            }
        }

        let mut test_receipts = Vec::new();
        if let Some(ref tests) = input.tests {
            let tests_dir = version_dir.join("tests");
            fs::create_dir_all(&tests_dir)
                .map_err(|e| format!("failed to create tests dir: {e}"))?;
            let envs = [
                ("HA_OVERRIDE_KIND", input.kind.as_str().to_string()),
                ("HA_OVERRIDE_ID", input.id.clone()),
                ("HA_OVERRIDE_DIR", version_dir.display().to_string()),
                ("HA_OVERRIDE_VERSION", ver.clone()),
            ];
            for (name, body) in tests {
                validate_relative_override_path(name)?;
                if body.len() > MAX_HOT_OVERRIDE_TEST_BYTES {
                    return Err(format!("test `{name}` exceeds size limit"));
                }
                let tp = tests_dir.join(name);
                if let Some(parent) = tp.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create test dir: {e}"))?;
                }
                ha_types::atomic_fs::atomic_write_bytes_with_mode(&tp, body.as_bytes(), Some(0o755))
                    .map_err(|e| format!("failed to write test `{name}`: {e}"))?;
                let (ok, stdout, stderr, elapsed_ms) = run_script_with_timeout(
                    &tp,
                    &envs,
                    Duration::from_secs(TEST_TIMEOUT_SECS),
                    None,
                    &[],
                )?;
                test_receipts.push(json!({
                    "name": name,
                    "ok": ok,
                    "elapsedMs": elapsed_ms,
                    "stdoutTail": truncate_tail(stdout.as_bytes(), TEST_OUTPUT_TAIL_BYTES),
                    "stderrTail": stderr,
                }));
                if !ok {
                    return Err(format!(
                        "pre-activation test `{name}` failed for {}:{}; live slot unchanged",
                        input.kind.as_str(),
                        input.id
                    ));
                }
            }
        }

        Ok((key, ver, asset_dir, version_dir, test_receipts))
    }

    /// Stages an immutable candidate snapshot under `versions/vNNNN/` and runs optional tests
    /// WITHOUT modifying the live active slot. Safe input for `spawn_dry_run_shadow_worker`.
    pub fn stage_hot_override_candidate(
        &self,
        input: HotOverrideStageInput,
    ) -> Result<Value, String> {
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut reg = self.load_hot_override_registry()?;
        let (key, ver, _asset_dir, version_dir, test_receipts) =
            self.write_and_test_candidate_locked(&input, &mut reg)?;
        reg.updated_at_ms = now_epoch_ms();
        self.save_hot_override_registry(&reg)?;
        Ok(json!({
            "ok": true,
            "action": "stage_candidate",
            "assetKey": key,
            "version": ver,
            "versionDir": version_dir.display().to_string(),
            "tests": test_receipts,
        }))
    }

    /// Activates an already-staged `versions/<ver>/` snapshot into the live active slot.
    pub fn activate_staged_hot_override(
        &self,
        kind: HotOverrideKind,
        id: &str,
        version: &str,
        mode: Option<PromptOverrideMode>,
        allow_builtin_fallback: Option<bool>,
        reason: &str,
    ) -> Result<Value, String> {
        validate_override_slug(id)?;
        validate_override_slug(version)?;
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut reg = self.load_hot_override_registry()?;
        let key = HotOverrideEntryState::asset_key(kind, id);
        let asset_dir = self.hot_override_asset_dir(kind, id)?;
        let version_dir = asset_dir.join("versions").join(version);
        if !version_dir.is_dir() {
            return Err(format!("staged version `{version}` not found for `{key}`"));
        }

        // Re-run tests stored inside the staged version before promoting live.
        let mut test_receipts = Vec::new();
        let tests_dir = version_dir.join("tests");
        if tests_dir.is_dir() {
            let envs = [
                ("HA_OVERRIDE_KIND", kind.as_str().to_string()),
                ("HA_OVERRIDE_ID", id.to_string()),
                ("HA_OVERRIDE_DIR", version_dir.display().to_string()),
                ("HA_OVERRIDE_VERSION", version.to_string()),
            ];
            for entry in fs::read_dir(&tests_dir)
                .map_err(|e| format!("failed to read {}: {e}", tests_dir.display()))?
            {
                let entry = entry.map_err(|e| format!("failed to read test entry: {e}"))?;
                let tp = entry.path();
                if !tp.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let (ok, stdout, stderr, elapsed_ms) = run_script_with_timeout(
                    &tp,
                    &envs,
                    Duration::from_secs(TEST_TIMEOUT_SECS),
                    None,
                    &[],
                )?;
                test_receipts.push(json!({
                    "name": name,
                    "ok": ok,
                    "elapsedMs": elapsed_ms,
                    "stdoutTail": truncate_tail(stdout.as_bytes(), TEST_OUTPUT_TAIL_BYTES),
                    "stderrTail": stderr,
                }));
                if !ok {
                    return Err(format!(
                        "pre-activation test `{name}` failed for `{key}@{version}`; live slot unchanged"
                    ));
                }
            }
        }

        let now = now_epoch_ms();
        let entry = reg
            .entries
            .entry(key.clone())
            .or_insert_with(|| HotOverrideEntryState::new(kind, id.to_string(), now));
        let prev_active = entry.active_version.clone();
        clear_active_files_preserving_versions(&asset_dir)?;
        ha_types::atomic_fs::copy_dir_recursive(&version_dir, &asset_dir, true, true)
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "failed to copy dir {} -> {}: {e}",
                    version_dir.display(),
                    asset_dir.display()
                )
            })?;
        if let Some(prev) = prev_active.filter(|p| p != version) {
            entry.last_known_good_version = Some(prev);
        }
        entry.active_version = Some(version.to_string());
        entry.enabled = true;
        entry.status = evaluate_hot_override_transition(entry.status, HotOverrideOp::Activate)?;
        entry.consecutive_failures = 0;
        entry.last_error = None;
        entry.last_reason = Some(reason.to_string());
        if let Some(m) = mode {
            entry.mode = m;
        }
        if let Some(fb) = allow_builtin_fallback {
            entry.allow_builtin_fallback = fb;
        }
        entry.updated_at_ms = now;
        let entry_snapshot = entry.clone();
        reg.updated_at_ms = now;
        self.save_hot_override_registry(&reg)?;
        self.invalidate_workspace_instructions_cache();

        let out = json!({
            "ok": true,
            "action": "activate",
            "assetKey": key,
            "entry": entry_snapshot,
            "versionDir": version_dir.display().to_string(),
            "activeDir": asset_dir.display().to_string(),
            "tests": test_receipts,
        });
        self.broadcast_update("hot_override.updated", out.clone());
        Ok(out)
    }

    pub fn stage_and_activate_hot_override(
        &self,
        input: HotOverrideStageInput,
    ) -> Result<Value, String> {
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut reg = self.load_hot_override_registry()?;
        let (key, ver, asset_dir, version_dir, test_receipts) =
            self.write_and_test_candidate_locked(&input, &mut reg)?;

        let now = now_epoch_ms();
        let entry = reg
            .entries
            .entry(key.clone())
            .or_insert_with(|| HotOverrideEntryState::new(input.kind, input.id.clone(), now));

        // Atomically promote verified snapshot into the active slot.
        let prev_active = entry.active_version.clone();
        clear_active_files_preserving_versions(&asset_dir)?;
        ha_types::atomic_fs::copy_dir_recursive(&version_dir, &asset_dir, true, true)
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "failed to copy dir {} -> {}: {e}",
                    version_dir.display(),
                    asset_dir.display()
                )
            })?;

        if let Some(prev) = prev_active {
            entry.last_known_good_version = Some(prev);
        }
        entry.active_version = Some(ver.clone());
        entry.enabled = true;
        entry.status = evaluate_hot_override_transition(entry.status, HotOverrideOp::Activate)?;
        entry.consecutive_failures = 0;
        entry.last_error = None;
        entry.last_reason = Some(input.reason.clone());
        if let Some(m) = input.mode {
            entry.mode = m;
        }
        if let Some(fb) = input.allow_builtin_fallback {
            entry.allow_builtin_fallback = fb;
        }
        entry.updated_at_ms = now;
        let entry_snapshot = entry.clone();

        reg.updated_at_ms = now;
        self.save_hot_override_registry(&reg)?;
        self.invalidate_workspace_instructions_cache();

        let out = json!({
            "ok": true,
            "action": "stage_and_activate",
            "assetKey": key,
            "entry": entry_snapshot,
            "versionDir": version_dir.display().to_string(),
            "activeDir": asset_dir.display().to_string(),
            "tests": test_receipts,
        });
        self.broadcast_update("hot_override.updated", out.clone());
        Ok(out)
    }

    /// Spawns an isolated shadow TechMaster worker bound strictly to an inactive candidate
    /// version (`versions/<ver>/`) so TechMaster can observe behavior and telemetry before
    /// promoting the override live.
    pub fn spawn_dry_run_shadow_worker(
        self: &Arc<Self>,
        caller_task_id: Option<&str>,
        kind: HotOverrideKind,
        id: &str,
        staged_version: Option<&str>,
        stage_input: Option<HotOverrideStageInput>,
        mode: PromptOverrideMode,
        allow_builtin_fallback: bool,
        directive: &str,
        workspace_cwd: Option<String>,
    ) -> Result<Value, String> {
        validate_override_slug(id)?;
        if directive.trim().is_empty() {
            return Err("action='dry_run' requires non-empty `directive`".to_string());
        }
        let ver = if let Some(v) = parse_gate::first_non_empty(&[staged_version.as_deref()]) {
            validate_override_slug(v)?;
            let dir = self.hot_override_asset_dir(kind, id)?.join("versions").join(v);
            if !dir.is_dir() {
                return Err(format!("dry-run target version `{v}` does not exist for {}:{id}", kind.as_str()));
            }
            v.to_string()
        } else {
            let input = stage_input.ok_or_else(|| {
                "action='dry_run' requires either `version` or candidate `content`/`manifest`".to_string()
            })?;
            let staged = self.stage_hot_override_candidate(input)?;
            staged["version"]
                .as_str()
                .ok_or_else(|| "staged candidate missing version".to_string())?
                .to_string()
        };

        let clean_caller_tid = caller_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let caller_snap = clean_caller_tid.and_then(|cid| {
            self.read_state()
                .tasks
                .get(cid)
                .cloned()
                .or_else(|| self.store.rebuild_task_snapshot(cid))
        });
        let inherited_cwd = workspace_cwd
            .or_else(|| caller_snap.as_ref().and_then(|s| s.workspace_cwd.clone()));
        let project_id = {
            let st = self.read_state();
            if let Some(ref csnap) = caller_snap {
                let mut probe = csnap.clone();
                if inherited_cwd.is_some() {
                    probe.workspace_cwd = inherited_cwd.clone();
                }
                Self::resolve_task_owning_project_in_state(&st, &probe, None)
            } else {
                Self::match_workspace_cwd_project_id_in_state(&st, inherited_cwd.as_deref())
                    .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string())
            }
        };
        let caller_agent_key = caller_snap
            .as_ref()
            .and_then(|s| s.agent_key.as_deref().or(s.current_owner.as_deref()))
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                ha_types::agent_key_for_project(&project_id, ha_types::ConsoleAgentRole::TechMaster)
            });
        let shadow_agent_key =
            ha_types::agent_key_for_project(&project_id, ha_types::ConsoleAgentRole::Implicit);

        let created = self
            .create_task(
                TaskCreateInput {
                    title: format!("[Dry-Run] {}:{}@{ver}", kind.as_str(), id),
                    directive: directive.to_string(),
                    project_id: Some(project_id),
                    initial_owner: Some(shadow_agent_key.clone()),
                    agent_key: Some(shadow_agent_key),
                    subagent_role: Some(SubagentRole::TechMaster),
                    parent_task_id: clean_caller_tid.map(ToString::to_string),
                    creator_id: Some(caller_agent_key.clone()),
                    manager_id: Some(caller_agent_key),
                    workspace_cwd: inherited_cwd,
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .map_err(|e| format!("failed to spawn dry-run shadow worker: {e}"))?;
        let shadow_task_id = created.snapshot.task_id.clone();

        let binding = DryRunBinding {
            task_id: shadow_task_id.clone(),
            kind,
            id: id.to_string(),
            version: ver.clone(),
            mode,
            allow_builtin_fallback,
            created_at_ms: now_epoch_ms(),
        };
        {
            let _guard = self
                .hot_override_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut reg = self.load_hot_override_registry()?;
            reg.dry_run_bindings
                .insert(shadow_task_id.clone(), binding.clone());
            reg.updated_at_ms = binding.created_at_ms;
            self.save_hot_override_registry(&reg)?;
        }

        if self
            .enqueue_without_drain(&shadow_task_id)
            .map_err(|e| format!("failed to enqueue dry-run shadow worker: {e}"))?
        {
            self.drain_queue();
        }

        Ok(json!({
            "ok": true,
            "action": "dry_run",
            "shadowTaskId": shadow_task_id,
            "version": ver,
            "binding": binding,
        }))
    }

    pub fn dry_run_report_json(&self, shadow_task_id: &str) -> Result<Value, String> {
        let reg = self.load_hot_override_registry()?;
        let binding = reg
            .dry_run_bindings
            .get(shadow_task_id)
            .cloned()
            .ok_or_else(|| format!("no dry-run binding found for task `{shadow_task_id}`"))?;
        let task_proj = self.get_task(shadow_task_id);
        let (task_status, summary, stop_reason) = match task_proj {
            Some(ref p) => (
                Some(p.snapshot.status),
                (!p.snapshot.output.is_empty()).then(|| p.snapshot.output.clone()),
                p.snapshot.delivery_outcome,
            ),
            None => (None, None, None),
        };
        let entries = self.store.replay(&self.store.journal_path(shadow_task_id));
        let tool_trace: Vec<Value> = entries
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "tool.result" | "turn.ended" | "turn.failed"))
            .map(|e| {
                json!({
                    "kind": e.kind,
                    "ts": e.ts,
                    "data": e.data,
                })
            })
            .collect();
        let records = self.load_telemetry_records().unwrap_or_default();
        let telemetry: Vec<OverrideTelemetryRecord> = records
            .into_iter()
            .filter(|r| r.task_id.as_deref() == Some(shadow_task_id))
            .collect();
        Ok(json!({
            "ok": true,
            "shadowTaskId": shadow_task_id,
            "binding": binding,
            "taskStatus": task_status,
            "summary": summary,
            "stopReason": stop_reason,
            "toolTrace": tool_trace,
            "telemetry": telemetry,
        }))
    }

    pub fn rollback_hot_override(
        &self,
        kind: HotOverrideKind,
        id: &str,
        target_version: Option<&str>,
        reason: &str,
    ) -> Result<Value, String> {
        validate_override_slug(id)?;
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut reg = self.load_hot_override_registry()?;
        let key = HotOverrideEntryState::asset_key(kind, id);
        let now = now_epoch_ms();
        let mut entry = reg
            .entries
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("hot override `{key}` not found"))?;
        let asset_dir = self.hot_override_asset_dir(kind, id)?;
        let chosen_target = target_version
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| entry.last_known_good_version.clone());

        clear_active_files_preserving_versions(&asset_dir)?;
        let restored_to = if let Some(ref tv) = chosen_target {
            if tv == "builtin" {
                entry.enabled = false;
                entry.active_version = None;
                entry.status =
                    evaluate_hot_override_transition(entry.status, HotOverrideOp::Rollback)?;
                "builtin".to_string()
            } else {
                validate_override_slug(tv)?;
                let ver_dir = asset_dir.join("versions").join(tv);
                if !ver_dir.is_dir() {
                    return Err(format!("rollback target version `{tv}` not found for `{key}`"));
                }
                ha_types::atomic_fs::copy_dir_recursive(&ver_dir, &asset_dir, true, true)
                    .map(|_| ())
                    .map_err(|e| {
                        format!(
                            "failed to copy dir {} -> {}: {e}",
                            ver_dir.display(),
                            asset_dir.display()
                        )
                    })?;
                entry.enabled = true;
                entry.active_version = Some(tv.clone());
                entry.status =
                    evaluate_hot_override_transition(entry.status, HotOverrideOp::Activate)?;
                tv.clone()
            }
        } else {
            entry.enabled = false;
            entry.active_version = None;
            entry.status =
                evaluate_hot_override_transition(entry.status, HotOverrideOp::Rollback)?;
            "builtin".to_string()
        };

        entry.consecutive_failures = 0;
        entry.last_reason = Some(reason.to_string());
        entry.updated_at_ms = now;
        reg.entries.insert(key.clone(), entry.clone());
        reg.updated_at_ms = now;
        self.save_hot_override_registry(&reg)?;
        self.invalidate_workspace_instructions_cache();

        let out = json!({
            "ok": true,
            "action": "rollback",
            "assetKey": key,
            "restoredTo": restored_to,
            "entry": entry,
        });
        self.broadcast_update("hot_override.updated", out.clone());
        Ok(out)
    }

    pub fn disable_hot_override(
        &self,
        kind: HotOverrideKind,
        id: &str,
        reason: &str,
    ) -> Result<Value, String> {
        validate_override_slug(id)?;
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut reg = self.load_hot_override_registry()?;
        let key = HotOverrideEntryState::asset_key(kind, id);
        let now = now_epoch_ms();
        let mut entry = reg
            .entries
            .get(&key)
            .cloned()
            .unwrap_or_else(|| HotOverrideEntryState::new(kind, id.to_string(), now));
        let asset_dir = self.hot_override_asset_dir(kind, id)?;
        clear_active_files_preserving_versions(&asset_dir)?;
        if let Some(prev) = entry.active_version.take() {
            entry.last_known_good_version = Some(prev);
        }
        entry.enabled = false;
        entry.status = evaluate_hot_override_transition(entry.status, HotOverrideOp::Disable)?;
        entry.consecutive_failures = 0;
        entry.last_reason = Some(reason.to_string());
        entry.updated_at_ms = now;
        reg.entries.insert(key.clone(), entry.clone());
        reg.updated_at_ms = now;
        self.save_hot_override_registry(&reg)?;
        self.invalidate_workspace_instructions_cache();

        let out = json!({
            "ok": true,
            "action": "disable",
            "assetKey": key,
            "entry": entry,
        });
        self.broadcast_update("hot_override.updated", out.clone());
        Ok(out)
    }

    pub fn export_override_graduation_bundle(
        &self,
        kind: HotOverrideKind,
        id: &str,
        since_hours: u64,
    ) -> Result<Value, String> {
        validate_override_slug(id)?;
        let reg = self.load_hot_override_registry()?;
        let key = HotOverrideEntryState::asset_key(kind, id);
        let entry = reg.entries.get(&key);
        let asset_dir = self.hot_override_asset_dir(kind, id)?;
        let active_content =
            fs::read_to_string(asset_dir.join(hot_override_kind_active_filename(kind))).ok();
        let builtin_content = read_builtin_content_for_diff(self.config.data_root.as_path(), kind, id);
        let since_ms = now_epoch_ms().saturating_sub(since_hours.saturating_mul(3_600_000));
        let records = self.load_telemetry_records().unwrap_or_default();
        let summary = aggregate_telemetry_records(
            &records,
            kind,
            id,
            since_ms,
            TelemetryThresholds {
                min_samples: DEFAULT_WATCH_MIN_SAMPLES,
                target_success_rate_pct: DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT,
                circuit_broken: entry.is_some_and(|e| e.status == HotOverrideStatus::CircuitBroken),
                max_failure_samples: 10,
            },
        );
        Ok(json!({
            "ok": true,
            "action": "export_graduation",
            "assetKey": key,
            "kind": kind,
            "id": id,
            "activeVersion": entry.and_then(|e| e.active_version.as_deref()),
            "repoSourcePathHint": builtin_source_hint(kind, id),
            "diff": diff_summary(builtin_content.as_deref(), active_content.as_deref()),
            "activeContent": active_content,
            "builtinContent": builtin_content,
            "telemetrySummary": summary,
        }))
    }

    pub fn hot_override_status_json(&self) -> Value {
        let reg = self.load_hot_override_registry().unwrap_or_default();
        let watched = self.load_watched_evolution_targets().unwrap_or_default();
        json!({
            "ok": true,
            "rootDir": self.hot_overrides_root().display().to_string(),
            "entries": reg.entries,
            "watchedTargets": watched.targets,
            "updatedAtMs": reg.updated_at_ms,
        })
    }

    pub fn query_override_telemetry_json(
        &self,
        action: &str,
        kind: Option<HotOverrideKind>,
        id: Option<&str>,
        since_hours: u64,
        only_failures: bool,
        limit: usize,
    ) -> Result<Value, String> {
        let since_ms = now_epoch_ms().saturating_sub(since_hours.saturating_mul(3_600_000));
        let records = self.load_telemetry_records()?;
        let reg = self.load_hot_override_registry()?;
        let watched = self.load_watched_evolution_targets()?;

        let route = ha_operators::tool_action_tables::resolve_hot_override_telemetry_action(action)?;
        let required_kind = if route.requires_kind {
            Some(kind.ok_or_else(|| {
                route
                    .missing_kind_error
                    .expect("telemetry action rows requiring kind must declare missing_kind_error")
                    .to_string()
            })?)
        } else {
            None
        };
        let required_id = if route.requires_id {
            Some(id.ok_or_else(|| {
                route
                    .missing_id_error
                    .expect("telemetry action rows requiring id must declare missing_id_error")
                    .to_string()
            })?)
        } else {
            None
        };
        match route.action {
            ha_operators::tool_action_tables::HotOverrideTelemetryAction::Summary => {
                let k = required_kind.expect("telemetry summary row declares required kind");
                let target_id = required_id.expect("telemetry summary row declares required id");
                validate_override_slug(target_id)?;
                let key = HotOverrideEntryState::asset_key(k, target_id);
                let cb = reg
                    .entries
                    .get(&key)
                    .is_some_and(|e| e.status == HotOverrideStatus::CircuitBroken);
                let wt = watched.targets.iter().find(|t| t.kind == k && t.id == target_id);
                let min_s = wt.map(|t| t.min_samples).unwrap_or(DEFAULT_WATCH_MIN_SAMPLES);
                let target_pct = wt
                    .map(|t| t.target_success_rate_pct)
                    .unwrap_or(DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT);
                let summary = aggregate_telemetry_records(
                    &records,
                    k,
                    target_id,
                    since_ms,
                    TelemetryThresholds {
                        min_samples: min_s,
                        target_success_rate_pct: target_pct,
                        circuit_broken: cb,
                        max_failure_samples: limit.clamp(1, 50),
                    },
                );
                Ok(json!({ "ok": true, "summary": summary }))
            }
            ha_operators::tool_action_tables::HotOverrideTelemetryAction::Samples => {
                let mut filtered: Vec<&OverrideTelemetryRecord> = records
                    .iter()
                    .filter(|r| r.ts_ms >= since_ms)
                    .filter(|r| kind.is_none_or(|k| r.kind == k))
                    .filter(|r| id.is_none_or(|tid| r.id == tid))
                    .filter(|r| !only_failures || !r.ok)
                    .collect();
                filtered.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
                filtered.truncate(limit.clamp(1, 200));
                Ok(json!({ "ok": true, "samples": filtered }))
            }
            ha_operators::tool_action_tables::HotOverrideTelemetryAction::AuditWatched => {
                let mut verdicts = Vec::new();
                for wt in &watched.targets {
                    let key = HotOverrideEntryState::asset_key(wt.kind, &wt.id);
                    let entry = reg.entries.get(&key);
                    let status = entry.map(|e| e.status).unwrap_or(HotOverrideStatus::Disabled);
                    let cb = status == HotOverrideStatus::CircuitBroken;
                    let summary = aggregate_telemetry_records(
                        &records,
                        wt.kind,
                        &wt.id,
                        since_ms,
                        TelemetryThresholds {
                            min_samples: wt.min_samples,
                            target_success_rate_pct: wt.target_success_rate_pct,
                            circuit_broken: cb,
                            max_failure_samples: 10,
                        },
                    );
                    verdicts.push(TargetAuditVerdict {
                        kind: wt.kind,
                        id: wt.id.clone(),
                        status,
                        active_version: entry.and_then(|e| e.active_version.clone()),
                        min_samples: wt.min_samples,
                        target_success_rate_pct: wt.target_success_rate_pct,
                        summary,
                    });
                }
                Ok(json!({
                    "ok": true,
                    "sinceHours": since_hours,
                    "verdicts": verdicts,
                }))
            }
        }
    }

    pub fn manage_hot_override_json(
        self: &Arc<Self>,
        target_id: &str,
        body: &Value,
    ) -> Result<Value, String> {
        self.manage_hot_override_json_with_caller(target_id, body, None)
    }

    pub fn manage_hot_override_json_with_caller(
        self: &Arc<Self>,
        target_id: &str,
        body: &Value,
        caller_task_id: Option<&str>,
    ) -> Result<Value, String> {
        let action = body
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing required `action`".to_string())?;
        let parse_kind = || -> Result<HotOverrideKind, String> {
            let raw = body
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required `kind` (skill|prompt|tool)".to_string())?;
            HotOverrideKind::parse(raw)
                .ok_or_else(|| format!("invalid `kind` `{raw}` (expected skill|prompt|tool)"))
        };
        let resolve_id = || -> Result<String, String> {
            let id = body
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| target_id.trim());
            if id.is_empty() || id == "global" {
                return Err("missing required `id`".to_string());
            }
            validate_override_slug(id)?;
            Ok(id.to_string())
        };
        let route = ha_operators::tool_action_tables::resolve_hot_override_manage_action(action)?;
        let resolved_kind = if route.requires_kind {
            Some(parse_kind()?)
        } else {
            None
        };
        let resolved_id = if route.requires_id {
            Some(resolve_id()?)
        } else {
            None
        };
        match route.action {
            ha_operators::tool_action_tables::HotOverrideManageAction::List => {
                Ok(self.hot_override_status_json())
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::Inspect => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let reg = self.load_hot_override_registry()?;
                let key = HotOverrideEntryState::asset_key(kind, &id);
                let asset_dir = self.hot_override_asset_dir(kind, &id)?;
                let content =
                    fs::read_to_string(asset_dir.join(hot_override_kind_active_filename(kind))).ok();
                Ok(json!({
                    "ok": true,
                    "assetKey": key,
                    "entry": reg.entries.get(&key),
                    "activeDir": asset_dir.display().to_string(),
                    "activeContent": content,
                    "repoSourcePathHint": builtin_source_hint(kind, &id),
                }))
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::StageCandidate => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let mode = body.get("mode").and_then(Value::as_str).and_then(PromptOverrideMode::parse);
                let content = body.get("content").and_then(Value::as_str).map(ToString::to_string);
                let manifest = match body.get("manifest") {
                    Some(v) if !v.is_null() => Some(
                        serde_json::from_value::<HotToolManifest>(v.clone())
                            .map_err(|e| format!("invalid `manifest`: {e}"))?,
                    ),
                    _ => None,
                };
                let parse_map = |field: &str| -> Result<Option<BTreeMap<String, String>>, String> {
                    let Some(v) = body.get(field) else {
                        return Ok(None);
                    };
                    if v.is_null() {
                        return Ok(None);
                    }
                    let obj = v
                        .as_object()
                        .ok_or_else(|| format!("`{field}` must be an object"))?;
                    let mut map = BTreeMap::new();
                    for (k, val) in obj {
                        let s = val
                            .as_str()
                            .ok_or_else(|| format!("`{field}.{k}` must be a string"))?;
                        map.insert(k.clone(), s.to_string());
                    }
                    Ok(Some(map))
                };
                let scripts = parse_map("scripts")?;
                let tests = parse_map("tests")?;
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("hot override candidate staged")
                    .to_string();
                let allow_builtin_fallback = body.get("allowBuiltinFallback").and_then(Value::as_bool);
                self.stage_hot_override_candidate(HotOverrideStageInput {
                    kind,
                    id,
                    mode,
                    content,
                    manifest,
                    scripts,
                    tests,
                    reason,
                    allow_builtin_fallback,
                })
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::Activate => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let ver = body
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "action='activate' requires `version`".to_string())?;
                let mode = body.get("mode").and_then(Value::as_str).and_then(PromptOverrideMode::parse);
                let allow_builtin_fallback = body.get("allowBuiltinFallback").and_then(Value::as_bool);
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("activate staged candidate");
                self.activate_staged_hot_override(kind, &id, ver, mode, allow_builtin_fallback, reason)
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::DryRun => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let ver = body.get("version").and_then(Value::as_str);
                let mode = body
                    .get("mode")
                    .and_then(Value::as_str)
                    .and_then(PromptOverrideMode::parse)
                    .unwrap_or(PromptOverrideMode::Overlay);
                let allow_builtin_fallback = body
                    .get("allowBuiltinFallback")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let directive = body
                    .get("directive")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "action='dry_run' requires `directive`".to_string())?;
                let workspace_cwd = body
                    .get("workspaceCwd")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let has_inline_candidate = body.get("content").is_some_and(|v| !v.is_null())
                    || body.get("manifest").is_some_and(|v| !v.is_null());
                let stage_input = if ver.is_none() && has_inline_candidate {
                    let content = body.get("content").and_then(Value::as_str).map(ToString::to_string);
                    let manifest = match body.get("manifest") {
                        Some(v) if !v.is_null() => Some(
                            serde_json::from_value::<HotToolManifest>(v.clone())
                                .map_err(|e| format!("invalid `manifest`: {e}"))?,
                        ),
                        _ => None,
                    };
                    let parse_map = |field: &str| -> Result<Option<BTreeMap<String, String>>, String> {
                        let Some(v) = body.get(field) else {
                            return Ok(None);
                        };
                        if v.is_null() {
                            return Ok(None);
                        }
                        let obj = v
                            .as_object()
                            .ok_or_else(|| format!("`{field}` must be an object"))?;
                        let mut map = BTreeMap::new();
                        for (k, val) in obj {
                            let s = val
                                .as_str()
                                .ok_or_else(|| format!("`{field}.{k}` must be a string"))?;
                            map.insert(k.clone(), s.to_string());
                        }
                        Ok(Some(map))
                    };
                    let scripts = parse_map("scripts")?;
                    let tests = parse_map("tests")?;
                    let reason = body
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("dry-run candidate")
                        .to_string();
                    Some(HotOverrideStageInput {
                        kind,
                        id: id.clone(),
                        mode: Some(mode),
                        content,
                        manifest,
                        scripts,
                        tests,
                        reason,
                        allow_builtin_fallback: Some(allow_builtin_fallback),
                    })
                } else {
                    None
                };
                self.spawn_dry_run_shadow_worker(
                    caller_task_id,
                    kind,
                    &id,
                    ver,
                    stage_input,
                    mode,
                    allow_builtin_fallback,
                    directive,
                    workspace_cwd,
                )
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::StageAndActivate => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let mode = body.get("mode").and_then(Value::as_str).and_then(PromptOverrideMode::parse);
                let content = body.get("content").and_then(Value::as_str).map(ToString::to_string);
                let manifest = match body.get("manifest") {
                    Some(v) if !v.is_null() => Some(
                        serde_json::from_value::<HotToolManifest>(v.clone())
                            .map_err(|e| format!("invalid `manifest`: {e}"))?,
                    ),
                    _ => None,
                };
                let parse_map = |field: &str| -> Result<Option<BTreeMap<String, String>>, String> {
                    let Some(v) = body.get(field) else {
                        return Ok(None);
                    };
                    if v.is_null() {
                        return Ok(None);
                    }
                    let obj = v
                        .as_object()
                        .ok_or_else(|| format!("`{field}` must be an object"))?;
                    let mut map = BTreeMap::new();
                    for (k, val) in obj {
                        let s = val
                            .as_str()
                            .ok_or_else(|| format!("`{field}.{k}` must be a string"))?;
                        map.insert(k.clone(), s.to_string());
                    }
                    Ok(Some(map))
                };
                let scripts = parse_map("scripts")?;
                let tests = parse_map("tests")?;
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("hot override activated")
                    .to_string();
                let allow_builtin_fallback = body.get("allowBuiltinFallback").and_then(Value::as_bool);
                self.stage_and_activate_hot_override(HotOverrideStageInput {
                    kind,
                    id,
                    mode,
                    content,
                    manifest,
                    scripts,
                    tests,
                    reason,
                    allow_builtin_fallback,
                })
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::Rollback => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let ver = body.get("version").and_then(Value::as_str);
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("manual rollback");
                self.rollback_hot_override(kind, &id, ver, reason)
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::Disable => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("manual disable");
                self.disable_hot_override(kind, &id, reason)
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::WatchAdd => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let _guard = self
                    .hot_override_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut cfg = self.load_watched_evolution_targets()?;
                let min_samples = body
                    .get("minSamples")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_WATCH_MIN_SAMPLES)
                    .max(1);
                let target_pct = body
                    .get("targetSuccessRatePct")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT)
                    .min(100);
                let notes = body.get("notes").and_then(Value::as_str).map(ToString::to_string);
                cfg.targets.retain(|t| !(t.kind == kind && t.id == id));
                cfg.targets.push(WatchedEvolutionTarget {
                    kind,
                    id: id.clone(),
                    min_samples,
                    target_success_rate_pct: target_pct,
                    notes,
                    added_at_ms: now_epoch_ms(),
                });
                self.save_watched_evolution_targets(&cfg)?;
                Ok(json!({ "ok": true, "action": "watch_add", "watchedTargets": cfg.targets }))
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::WatchRemove => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let _guard = self
                    .hot_override_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut cfg = self.load_watched_evolution_targets()?;
                cfg.targets.retain(|t| !(t.kind == kind && t.id == id));
                self.save_watched_evolution_targets(&cfg)?;
                Ok(json!({ "ok": true, "action": "watch_remove", "watchedTargets": cfg.targets }))
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::WatchList => {
                let cfg = self.load_watched_evolution_targets()?;
                Ok(json!({ "ok": true, "watchedTargets": cfg.targets }))
            }
            ha_operators::tool_action_tables::HotOverrideManageAction::ExportGraduation => {
                let kind = resolved_kind.expect("manage action table row declares required kind");
                let id = resolved_id
                    .clone()
                    .expect("manage action table row declares required id");
                let since_hours = body.get("sinceHours").and_then(Value::as_u64).unwrap_or(24);
                self.export_override_graduation_bundle(kind, &id, since_hours)
            }
        }
    }
}
