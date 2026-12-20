//! Sole authoritative runtime owner for TechMaster self-evolution under
//! `~/.humanagent/evolution/tech_master/`.
//!
//! Responsibilities:
//! - Immutable versioned storage (`versions/vNNNN/...`), atomic `state.json`, append-only
//!   `upgrade_history.jsonl`, and daily `retrospectives/YYYY-MM-DD.md`.
//! - Kernel-executed pre-promote test runner (with bounded timeout and SHA-256 evidence).
//! - 30-minute dead-man's-switch verification watchdog (auto-rollback with `verify_timeout_30m`).
//! - Daily 02:00 `Asia/Shanghai` retrospective scheduler (deduped via `lastRetrospectiveDate`).
//! - Strict role isolation helpers consumed exclusively by TechMaster context assembly & tools.
//! - Trace attribution (`task.evolution_version`) and read-only HTTP/tool projections.

use crate::{CreateTrustLevel, KernelRuntime};
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ha_operators::fsm::{
    compute_candidate_manifest_digest, evaluate_tech_master_confirm_gate,
    evaluate_tech_master_daily_retrospective_gate, evaluate_tech_master_evolution_transition,
    evaluate_tech_master_promote_gate, evaluate_tech_master_rollback_gate,
    evaluate_tech_master_watchdog, format_tech_master_boot_history_briefing,
    format_tech_master_prompt_overlay_section, validate_tech_master_evolution_candidate,
    DailyRetrospectiveDecision, EvolutionCandidateManifest, EvolutionConfirmGuardFacts,
    EvolutionContentBundle, EvolutionHistoryEntry, EvolutionHistoryEventKind,
    EvolutionLifecycleState, EvolutionOp, EvolutionPromoteGuardFacts,
    EvolutionRollbackGuardFacts, EvolutionStatus, EvolutionTestCaseReceipt,
    EvolutionTestEvidence, EvolutionWatchdogAction, TECH_MASTER_BASE_VERSION,
    TECH_MASTER_VERIFY_TIMEOUT_REASON,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{ConsoleAgentRole, JournalEntry, SubagentRole, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TEST_TIMEOUT_SECS: u64 = 60;
const TEST_OUTPUT_TAIL_BYTES: usize = 2_048;
const WATCHDOG_POLL_SECS: u64 = 15;
const TECH_MASTER_GLOBAL_AGENT_KEY: &str = "global:tech_master";

pub fn is_tech_master_role(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> bool {
    role == ConsoleAgentRole::TechMaster || subagent_role == Some(SubagentRole::TechMaster)
}

fn is_valid_date_slug(date: &str) -> bool {
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

fn is_safe_version_id(version: &str) -> bool {
    if version == TECH_MASTER_BASE_VERSION {
        return true;
    }
    let Some(rest) = version.strip_prefix('v') else {
        return false;
    };
    !rest.is_empty() && rest.len() <= 8 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn extract_skill_description(skill_md: &str) -> String {
    let trimmed = skill_md.trim_start();
    if let Some(after_open) = trimmed.strip_prefix("---") {
        if let Some(close_idx) = after_open.find("\n---") {
            let fm = &after_open[..close_idx];
            for line in fm.lines() {
                if let Some(val) = line.trim_start().strip_prefix("description:") {
                    let clean = val.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() {
                        return clean.to_string();
                    }
                }
            }
        }
    }
    "TechMaster evolved skill".to_string()
}

fn truncate_tail(bytes: &[u8], max_bytes: usize) -> String {
    let slice = if bytes.len() > max_bytes {
        &bytes[bytes.len() - max_bytes..]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).to_string()
}

fn format_beijing_date_and_hour(now_utc: DateTime<Utc>) -> (String, u32) {
    let offset = ha_operators::patrol_op::resolve_timezone_offset("Asia/Shanghai", now_utc)
        .unwrap_or_else(|_| chrono::FixedOffset::east_opt(8 * 3600).expect("UTC+8 valid"));
    let local = now_utc.with_timezone(&offset);
    (local.format("%Y-%m-%d").to_string(), local.hour())
}

fn format_version_id(seq: u64) -> String {
    format!("v{seq:04}")
}

fn collect_bundle_from_dir(dir: &Path) -> Result<EvolutionContentBundle, String> {
    let sys_path = dir.join("system_prompt_overlay.md");
    let role_path = dir.join("role_prompt_overlay.md");
    let system_prompt_overlay = if sys_path.is_file() {
        fs::read_to_string(&sys_path)
            .map_err(|e| format!("failed to read {}: {e}", sys_path.display()))?
    } else {
        String::new()
    };
    let role_prompt_overlay = if role_path.is_file() {
        fs::read_to_string(&role_path)
            .map_err(|e| format!("failed to read {}: {e}", role_path.display()))?
    } else {
        String::new()
    };

    let mut skills = BTreeMap::new();
    let skills_dir = dir.join("skills");
    if skills_dir.is_dir() {
        for entry in fs::read_dir(&skills_dir)
            .map_err(|e| format!("failed to read {}: {e}", skills_dir.display()))?
        {
            let entry = entry.map_err(|e| format!("failed to read skill dir entry: {e}"))?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let slug = entry.file_name().to_string_lossy().to_string();
            let skill_md = path.join("SKILL.md");
            if skill_md.is_file() {
                let body = fs::read_to_string(&skill_md)
                    .map_err(|e| format!("failed to read {}: {e}", skill_md.display()))?;
                skills.insert(slug, body);
            }
        }
    }

    let mut tests = BTreeMap::new();
    let tests_dir = dir.join("tests");
    if tests_dir.is_dir() {
        for entry in fs::read_dir(&tests_dir)
            .map_err(|e| format!("failed to read {}: {e}", tests_dir.display()))?
        {
            let entry = entry.map_err(|e| format!("failed to read tests dir entry: {e}"))?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let body = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            tests.insert(name, body);
        }
    }

    Ok(EvolutionContentBundle {
        system_prompt_overlay,
        role_prompt_overlay,
        skills,
        tests,
    })
}

fn write_bundle_to_dir(dir: &Path, bundle: &EvolutionContentBundle) -> Result<(), String> {
    ha_types::atomic_fs::ensure_dir(dir)
        .map_err(|e| format!("failed to create version dir {}: {e}", dir.display()))?;
    ha_types::atomic_fs::atomic_write_bytes_with_mode(
        &dir.join("system_prompt_overlay.md"),
        bundle.system_prompt_overlay.as_bytes(),
        None,
    )
    .map_err(|e| format!("failed to write system_prompt_overlay.md: {e}"))?;
    ha_types::atomic_fs::atomic_write_bytes_with_mode(
        &dir.join("role_prompt_overlay.md"),
        bundle.role_prompt_overlay.as_bytes(),
        None,
    )
    .map_err(|e| format!("failed to write role_prompt_overlay.md: {e}"))?;

    let skills_dir = dir.join("skills");
    ha_types::atomic_fs::ensure_dir(&skills_dir)
        .map_err(|e| format!("failed to create skills dir {}: {e}", skills_dir.display()))?;
    for (slug, content) in &bundle.skills {
        let skill_dir = skills_dir.join(slug);
        ha_types::atomic_fs::ensure_dir(&skill_dir)
            .map_err(|e| format!("failed to create skill dir {}: {e}", skill_dir.display()))?;
        ha_types::atomic_fs::atomic_write_bytes_with_mode(
            &skill_dir.join("SKILL.md"),
            content.as_bytes(),
            None,
        )
        .map_err(|e| format!("failed to write skill {slug}/SKILL.md: {e}"))?;
    }

    let tests_dir = dir.join("tests");
    ha_types::atomic_fs::ensure_dir(&tests_dir)
        .map_err(|e| format!("failed to create tests dir {}: {e}", tests_dir.display()))?;
    for (name, content) in &bundle.tests {
        let test_path = tests_dir.join(name);
        ha_types::atomic_fs::atomic_write_bytes_with_mode(
            &test_path,
            content.as_bytes(),
            Some(0o755),
        )
        .map_err(|e| format!("failed to write test {name}: {e}"))?;
    }
    Ok(())
}

fn interpreter_for_test(name: &str) -> (&'static str, &'static [&'static str]) {
    if name.ends_with(".py") {
        ("python3", &[])
    } else if name.ends_with(".js") || name.ends_with(".mjs") {
        ("node", &[])
    } else {
        ("/bin/sh", &[])
    }
}

fn run_single_test_script(
    version: &str,
    version_dir: &Path,
    name: &str,
    path: &Path,
) -> EvolutionTestCaseReceipt {
    let (prog, extra_args) = interpreter_for_test(name);
    let started = Instant::now();
    let mut cmd = Command::new(prog);
    for a in extra_args {
        cmd.arg(a);
    }
    cmd.arg(path)
        .current_dir(version_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("HA_TM_EVO_VERSION", version)
        .env("HA_TM_EVO_CANDIDATE_DIR", version_dir)
        .env(
            "HA_TM_EVO_SYSTEM_OVERLAY",
            version_dir.join("system_prompt_overlay.md"),
        )
        .env(
            "HA_TM_EVO_ROLE_OVERLAY",
            version_dir.join("role_prompt_overlay.md"),
        )
        .env("HA_TM_EVO_SKILLS_DIR", version_dir.join("skills"))
        .env("HA_TM_EVO_TESTS_DIR", version_dir.join("tests"));

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return EvolutionTestCaseReceipt {
                name: name.to_string(),
                passed: false,
                exit_code: -1,
                duration_ms: started.elapsed().as_millis() as u64,
                stdout_tail: String::new(),
                stderr_tail: format!("failed to spawn test interpreter `{prog}`: {err}"),
            };
        }
    };

    let deadline = started + Duration::from_secs(TEST_TIMEOUT_SECS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    if let Err(err) = child.kill() {
                        eprintln!("[tech_master_evo] failed to kill timed-out test {name}: {err}");
                    }
                    if let Err(err) = child.wait() {
                        eprintln!("[tech_master_evo] failed to reap timed-out test {name}: {err}");
                    }
                    break Err(format!("test timed out after {TEST_TIMEOUT_SECS}s"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => break Err(format!("try_wait failed: {err}")),
        }
    };

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        if let Err(err) = out.read_to_end(&mut stdout_buf) {
            eprintln!("[tech_master_evo] failed reading stdout for {name}: {err}");
        }
    }
    if let Some(mut err_r) = child.stderr.take() {
        if let Err(err) = err_r.read_to_end(&mut stderr_buf) {
            eprintln!("[tech_master_evo] failed reading stderr for {name}: {err}");
        }
    }

    let duration_ms = started.elapsed().as_millis() as u64;
    match status {
        Ok(st) => {
            let code = st.code().unwrap_or(-1);
            EvolutionTestCaseReceipt {
                name: name.to_string(),
                passed: st.success(),
                exit_code: code,
                duration_ms,
                stdout_tail: truncate_tail(&stdout_buf, TEST_OUTPUT_TAIL_BYTES),
                stderr_tail: truncate_tail(&stderr_buf, TEST_OUTPUT_TAIL_BYTES),
            }
        }
        Err(msg) => EvolutionTestCaseReceipt {
            name: name.to_string(),
            passed: false,
            exit_code: 124,
            duration_ms,
            stdout_tail: truncate_tail(&stdout_buf, TEST_OUTPUT_TAIL_BYTES),
            stderr_tail: if stderr_buf.is_empty() {
                msg
            } else {
                format!("{}\n{msg}", truncate_tail(&stderr_buf, TEST_OUTPUT_TAIL_BYTES))
            },
        },
    }
}

fn diff_text_summary(label: &str, from: &str, to: &str) -> Value {
    if from == to {
        return json!({ "section": label, "changed": false, "addedLines": 0, "removedLines": 0, "preview": [] });
    }
    let from_lines: Vec<&str> = from.lines().collect();
    let to_lines: Vec<&str> = to.lines().collect();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for line in &from_lines {
        if !to_lines.contains(line) {
            removed.push(format!("- {line}"));
        }
    }
    for line in &to_lines {
        if !from_lines.contains(line) {
            added.push(format!("+ {line}"));
        }
    }
    let mut preview: Vec<String> = Vec::new();
    for line in removed.iter().take(20) {
        preview.push(line.clone());
    }
    for line in added.iter().take(20) {
        preview.push(line.clone());
    }
    json!({
        "section": label,
        "changed": true,
        "addedLines": added.len(),
        "removedLines": removed.len(),
        "preview": preview,
    })
}

pub struct TechMasterStageInput {
    pub reason: String,
    pub system_prompt_overlay: Option<String>,
    pub role_prompt_overlay: Option<String>,
    pub skills: Option<BTreeMap<String, String>>,
    pub tests: Option<BTreeMap<String, String>>,
    pub allow_test_removal_reason: Option<String>,
}

impl KernelRuntime {
    pub fn tech_master_evolution_root(&self) -> PathBuf {
        self.storage_layout().tech_master_evolution_dir()
    }

    fn tm_evo_state_path(&self) -> PathBuf {
        self.tech_master_evolution_root().join("state.json")
    }

    fn tm_evo_history_path(&self) -> PathBuf {
        self.tech_master_evolution_root().join("upgrade_history.jsonl")
    }

    fn tm_evo_versions_dir(&self) -> PathBuf {
        self.tech_master_evolution_root().join("versions")
    }

    fn tm_evo_version_dir(&self, version: &str) -> Result<PathBuf, String> {
        if !is_safe_version_id(version) {
            return Err(format!("invalid evolution version id: `{version}`"));
        }
        Ok(self.tm_evo_versions_dir().join(version))
    }

    fn tm_evo_retrospectives_dir(&self) -> PathBuf {
        self.tech_master_evolution_root().join("retrospectives")
    }

    fn ensure_tm_evo_dirs(&self) -> Result<(), String> {
        let root = self.tech_master_evolution_root();
        for dir in [
            root.clone(),
            self.tm_evo_versions_dir(),
            self.tm_evo_retrospectives_dir(),
        ] {
            ha_types::atomic_fs::ensure_dir(&dir)
                .map_err(|e| format!("failed to create evolution dir {}: {e}", dir.display()))?;
        }
        Ok(())
    }

    pub fn load_tech_master_evolution_state(&self) -> Result<EvolutionLifecycleState, String> {
        let path = self.tm_evo_state_path();
        match ha_store::read_json_document::<EvolutionLifecycleState>(&path) {
            Ok(Some(state)) => Ok(state),
            Ok(None) => Ok(EvolutionLifecycleState::initial(Utc::now().to_rfc3339())),
            Err(err) => Err(format!(
                "failed to read TechMaster evolution state {}: {err}",
                path.display()
            )),
        }
    }

    fn save_tech_master_evolution_state(
        &self,
        state: &EvolutionLifecycleState,
    ) -> Result<(), String> {
        self.ensure_tm_evo_dirs()?;
        ha_store::write_json_document(&self.tm_evo_state_path(), state)
            .map_err(|e| format!("failed to write TechMaster evolution state: {e}"))
    }

    pub fn load_tech_master_evolution_history(&self) -> Result<Vec<EvolutionHistoryEntry>, String> {
        let path = self.tm_evo_history_path();
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let file = fs::File::open(&path)
            .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
        let reader = BufReader::new(file);
        let mut out = Vec::new();
        for (idx, line) in reader.lines().enumerate() {
            let line = line.map_err(|e| format!("failed to read line {} of {}: {e}", idx + 1, path.display()))?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let entry: EvolutionHistoryEntry = serde_json::from_str(trimmed).map_err(|e| {
                format!(
                    "corrupt TechMaster evolution history at {}:{}: {e}",
                    path.display(),
                    idx + 1
                )
            })?;
            out.push(entry);
        }
        Ok(out)
    }

    fn append_tm_evo_history(
        &self,
        mut entry: EvolutionHistoryEntry,
    ) -> Result<EvolutionHistoryEntry, String> {
        self.ensure_tm_evo_dirs()?;
        let existing = self.load_tech_master_evolution_history()?;
        entry.seq = existing.last().map(|e| e.seq + 1).unwrap_or(1);
        ha_types::atomic_fs::append_jsonl_line(&self.tm_evo_history_path(), &entry)
            .map_err(|e| format!("failed to append upgrade_history.jsonl: {e}"))?;
        Ok(entry)
    }

    fn load_tm_evo_bundle(&self, version: &str) -> Result<EvolutionContentBundle, String> {
        if version == TECH_MASTER_BASE_VERSION {
            return Ok(EvolutionContentBundle::default());
        }
        let dir = self.tm_evo_version_dir(version)?;
        if !dir.is_dir() {
            return Err(format!("TechMaster evolution version `{version}` does not exist"));
        }
        collect_bundle_from_dir(&dir)
    }

    fn load_tm_evo_manifest(&self, version: &str) -> Result<EvolutionCandidateManifest, String> {
        let dir = self.tm_evo_version_dir(version)?;
        let path = dir.join("manifest.json");
        ha_store::read_json_document::<EvolutionCandidateManifest>(&path)
            .map_err(|e| format!("failed to read manifest for `{version}`: {e}"))?
            .ok_or_else(|| format!("manifest missing for TechMaster evolution version `{version}`"))
    }

    fn load_tm_evo_test_evidence(
        &self,
        version: &str,
    ) -> Result<Option<EvolutionTestEvidence>, String> {
        let dir = self.tm_evo_version_dir(version)?;
        let path = dir.join("test-evidence.json");
        ha_store::read_json_document::<EvolutionTestEvidence>(&path)
            .map_err(|e| format!("failed to read test-evidence.json for `{version}`: {e}"))
    }

    fn reconcile_watchdog_locked(
        &self,
        now_utc: DateTime<Utc>,
    ) -> Result<(EvolutionLifecycleState, Option<EvolutionHistoryEntry>), String> {
        let mut state = self.load_tech_master_evolution_state()?;
        let deadline_elapsed = state
            .verify_deadline_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| now_utc >= dt.with_timezone(&Utc));

        let action = evaluate_tech_master_watchdog(state.status, deadline_elapsed)?;
        if action != EvolutionWatchdogAction::AutoRollbackTimeout {
            return Ok((state, None));
        }

        let next_status =
            evaluate_tech_master_evolution_transition(state.status, EvolutionOp::VerifyTimeout)?;
        let from_version = state.active_version.clone();
        let to_version = state.last_known_good.clone();
        let now_str = now_utc.to_rfc3339();
        state.active_version = to_version.clone();
        state.status = next_status;
        state.pending_version = None;
        state.promoted_at = None;
        state.verify_deadline_at = None;
        state.updated_at = now_str.clone();
        self.save_tech_master_evolution_state(&state)?;

        let entry = self.append_tm_evo_history(EvolutionHistoryEntry {
            seq: 0,
            ts: now_str,
            kind: EvolutionHistoryEventKind::VerifyTimeoutRollback,
            version: from_version.clone(),
            from_version,
            to_version,
            reason: "未在 30 分钟验证窗口内收到 TechMaster 主动 confirm，内核看门狗已自动回退到 lastKnownGood".to_string(),
            summary: Some("Automatic rollback after 30-minute unconfirmed verification window".to_string()),
            evidence_digest: None,
            tests_passed: None,
            tests_total: None,
            rollback_trigger: Some(TECH_MASTER_VERIFY_TIMEOUT_REASON.to_string()),
        })?;
        Ok((state, Some(entry)))
    }

    pub fn reconcile_tech_master_evolution_watchdog(
        &self,
        now_utc: DateTime<Utc>,
    ) -> Result<Option<EvolutionHistoryEntry>, String> {
        let _guard = self
            .tech_master_evolution_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (_, entry) = self.reconcile_watchdog_locked(now_utc)?;
        Ok(entry)
    }

    pub fn stage_tech_master_evolution(
        &self,
        input: TechMasterStageInput,
    ) -> Result<Value, String> {
        let reason = input.reason.trim();
        if reason.is_empty() {
            return Err("stage reason must not be empty".to_string());
        }
        let _guard = self
            .tech_master_evolution_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.ensure_tm_evo_dirs()?;
        let (mut state, _) = self.reconcile_watchdog_locked(Utc::now())?;

        let parent_version = state.last_known_good.clone();
        let parent_bundle = self.load_tm_evo_bundle(&parent_version)?;
        let prev_test_names: Vec<String> = parent_bundle.tests.keys().cloned().collect();

        let mut merged = parent_bundle;
        if let Some(sys) = input.system_prompt_overlay {
            merged.system_prompt_overlay = sys;
        }
        if let Some(role) = input.role_prompt_overlay {
            merged.role_prompt_overlay = role;
        }
        if let Some(skills) = input.skills {
            merged.skills = skills;
        }
        if let Some(tests) = input.tests {
            merged.tests = tests;
        }

        validate_tech_master_evolution_candidate(
            &merged,
            &prev_test_names,
            input.allow_test_removal_reason.as_deref(),
        )?;

        let version = format_version_id(state.next_version_seq);
        let version_dir = self.tm_evo_version_dir(&version)?;
        write_bundle_to_dir(&version_dir, &merged)?;

        let digest = compute_candidate_manifest_digest(&merged);
        let now_str = Utc::now().to_rfc3339();
        let manifest = EvolutionCandidateManifest {
            version: version.clone(),
            parent_version: parent_version.clone(),
            created_at: now_str.clone(),
            reason: reason.to_string(),
            candidate_digest: digest.clone(),
            allow_test_removal_reason: input
                .allow_test_removal_reason
                .filter(|s| !s.trim().is_empty()),
            skill_names: merged.skills.keys().cloned().collect(),
            test_names: merged.tests.keys().cloned().collect(),
            system_overlay_bytes: merged.system_prompt_overlay.len(),
            role_overlay_bytes: merged.role_prompt_overlay.len(),
        };
        ha_store::write_json_document(&version_dir.join("manifest.json"), &manifest)
            .map_err(|e| format!("failed to write candidate manifest.json: {e}"))?;

        state.next_version_seq = state.next_version_seq.saturating_add(1);
        state.updated_at = now_str.clone();
        self.save_tech_master_evolution_state(&state)?;

        let history_entry = self.append_tm_evo_history(EvolutionHistoryEntry {
            seq: 0,
            ts: now_str,
            kind: EvolutionHistoryEventKind::Staged,
            version: version.clone(),
            from_version: parent_version,
            to_version: version.clone(),
            reason: reason.to_string(),
            summary: Some(format!(
                "Staged {} skill(s), {} test(s)",
                manifest.skill_names.len(),
                manifest.test_names.len()
            )),
            evidence_digest: Some(digest),
            tests_passed: None,
            tests_total: Some(manifest.test_names.len()),
            rollback_trigger: None,
        })?;

        Ok(json!({
            "ok": true,
            "version": version,
            "manifest": manifest,
            "historyEntry": history_entry,
        }))
    }

    fn execute_candidate_tests_internal(&self, version: &str) -> Result<EvolutionTestEvidence, String> {
        let version_dir = self.tm_evo_version_dir(version)?;
        let manifest = self.load_tm_evo_manifest(version)?;
        let bundle = collect_bundle_from_dir(&version_dir)?;

        let parent_bundle = self.load_tm_evo_bundle(&manifest.parent_version)?;
        let prev_tests: Vec<String> = parent_bundle.tests.keys().cloned().collect();
        let l0_ok = validate_tech_master_evolution_candidate(
            &bundle,
            &prev_tests,
            manifest.allow_test_removal_reason.as_deref(),
        )
        .is_ok();
        let actual_digest = compute_candidate_manifest_digest(&bundle);
        let digest_ok = actual_digest == manifest.candidate_digest;

        let mut cases = Vec::new();
        let mut passed = 0usize;
        if l0_ok && digest_ok {
            let tests_dir = version_dir.join("tests");
            for name in bundle.tests.keys() {
                let path = tests_dir.join(name);
                let receipt = run_single_test_script(version, &version_dir, name, &path);
                if receipt.passed {
                    passed += 1;
                }
                cases.push(receipt);
            }
        }
        let evidence = EvolutionTestEvidence {
            version: version.to_string(),
            candidate_digest: actual_digest,
            executed_at: Utc::now().to_rfc3339(),
            l0_invariants_passed: l0_ok,
            tests_passed: passed,
            tests_total: bundle.tests.len(),
            cases,
        };
        ha_store::write_json_document(&version_dir.join("test-evidence.json"), &evidence)
            .map_err(|e| format!("failed to persist test-evidence.json: {e}"))?;
        Ok(evidence)
    }

    pub fn promote_tech_master_evolution_now(
        self: &Arc<Self>,
        version: &str,
    ) -> Result<Value, String> {
        self.promote_tech_master_evolution(version, Utc::now())
    }

    pub fn promote_tech_master_evolution(
        self: &Arc<Self>,
        version: &str,
        now_utc: DateTime<Utc>,
    ) -> Result<Value, String> {
        let version = version.trim();
        if version.is_empty() || version == TECH_MASTER_BASE_VERSION || !is_safe_version_id(version) {
            return Err(format!("invalid candidate version to promote: `{version}`"));
        }

        let (state, evidence, manifest, history_entry) = {
            let _guard = self
                .tech_master_evolution_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (mut state, _) = self.reconcile_watchdog_locked(now_utc)?;

            // Check verifying conflict lock via FSM before executing candidate tests.
            let next_status =
                evaluate_tech_master_evolution_transition(state.status, EvolutionOp::Promote)?;

            let version_dir = self.tm_evo_version_dir(version)?;
            if !version_dir.is_dir() {
                evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
                    has_candidate: false,
                    not_already_verifying: state.status != EvolutionStatus::Verifying,
                    l0_invariants_passed: false,
                    digest_matches_candidate: false,
                    tests_non_empty: false,
                    tests_all_passed: false,
                })?;
            }
            let manifest = self.load_tm_evo_manifest(version)?;
            let evidence = self.execute_candidate_tests_internal(version)?;

            evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
                has_candidate: true,
                not_already_verifying: state.status != EvolutionStatus::Verifying,
                l0_invariants_passed: evidence.l0_invariants_passed,
                digest_matches_candidate: evidence.candidate_digest == manifest.candidate_digest,
                tests_non_empty: evidence.tests_total > 0,
                tests_all_passed: evidence.tests_total > 0
                    && evidence.tests_passed == evidence.tests_total,
            })?;

            let from_version = state.active_version.clone();
            let now_str = now_utc.to_rfc3339();
            let deadline = now_utc + ChronoDuration::seconds(state.verify_window_secs as i64);
            let deadline_str = deadline.to_rfc3339();

            state.active_version = version.to_string();
            state.status = next_status;
            state.pending_version = Some(version.to_string());
            state.promoted_at = Some(now_str.clone());
            state.verify_deadline_at = Some(deadline_str.clone());
            state.updated_at = now_str.clone();
            self.save_tech_master_evolution_state(&state)?;

            let entry = self.append_tm_evo_history(EvolutionHistoryEntry {
                seq: 0,
                ts: now_str,
                kind: EvolutionHistoryEventKind::Promoted,
                version: version.to_string(),
                from_version,
                to_version: version.to_string(),
                reason: manifest.reason.clone(),
                summary: Some(format!(
                    "Promoted into 30m verifying window (deadline {deadline_str})"
                )),
                evidence_digest: Some(evidence.candidate_digest.clone()),
                tests_passed: Some(evidence.tests_passed),
                tests_total: Some(evidence.tests_total),
                rollback_trigger: None,
            })?;
            (state, evidence, manifest, entry)
        };

        // Spawn live verification task on global:tech_master outside the evolution mutex.
        let verify_directive = format!(
            "[TechMaster Self-Evolution Post-Upgrade Verification]\n\
             Version `{}` has just been promoted into its 30-minute `verifying` window (deadline: `{}`).\n\
             Reason: {}\n\
             Tests passed before switch: {}/{}\n\n\
             Required actions:\n\
             1. Review the boot upgrade-history briefing and verify this live session loaded `{}` cleanly.\n\
             2. Run a focused live check of the new overlay/skills (read-only or safe smoke test).\n\
             3. If verified healthy, call `tech_master.evolution_transition(action=\"confirm\", version=\"{}\", summary=\"...\", evidence=\"...\")` BEFORE the 30-minute deadline.\n\
             4. If ANY defect or regression appears, immediately call `tech_master.evolution_transition(action=\"rollback\", reason=\"...\")`.\n\
             Note: If you do not call `confirm` before `{}`, the kernel watchdog will automatically roll back to `{}` (`verify_timeout_30m`).",
            version,
            state.verify_deadline_at.as_deref().unwrap_or(""),
            manifest.reason,
            evidence.tests_passed,
            evidence.tests_total,
            version,
            version,
            state.verify_deadline_at.as_deref().unwrap_or(""),
            state.last_known_good
        );
        let verification_task_id = self
            .create_task(
                TaskCreateInput {
                    title: format!("TechMaster 升级验证 {version}"),
                    directive: verify_directive,
                    project_id: Some("global".to_string()),
                    initial_owner: Some(TECH_MASTER_GLOBAL_AGENT_KEY.to_string()),
                    agent_key: Some(TECH_MASTER_GLOBAL_AGENT_KEY.to_string()),
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .map(|t| t.snapshot.task_id)
            .map_err(|e| format!("promoted {version}, but failed to spawn verification task: {e}"))?;

        Ok(json!({
            "ok": true,
            "state": state,
            "testEvidence": evidence,
            "historyEntry": history_entry,
            "verificationTaskId": verification_task_id,
        }))
    }

    pub fn confirm_tech_master_evolution(
        &self,
        version: Option<&str>,
        summary: Option<&str>,
        evidence: &str,
        now_utc: DateTime<Utc>,
    ) -> Result<Value, String> {
        let evidence_trimmed = evidence.trim();
        let _guard = self
            .tech_master_evolution_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (mut state, timed_out_entry) = self.reconcile_watchdog_locked(now_utc)?;
        if timed_out_entry.is_some() {
            return Err(
                "已超过 30 分钟验证窗口（verify_timeout_30m），内核已自动回退到 lastKnownGood"
                    .to_string(),
            );
        }

        let next_status =
            evaluate_tech_master_evolution_transition(state.status, EvolutionOp::Confirm)?;
        let requested_version = version
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(state.active_version.as_str());
        let within_deadline = state
            .verify_deadline_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| now_utc < dt.with_timezone(&Utc));

        evaluate_tech_master_confirm_gate(EvolutionConfirmGuardFacts {
            version_matches_active: requested_version == state.active_version,
            within_deadline,
            has_evidence: !evidence_trimmed.is_empty(),
        })?;

        let confirmed_version = state.active_version.clone();
        let prev_lkg = state.last_known_good.clone();
        let now_str = now_utc.to_rfc3339();
        state.status = next_status;
        state.last_known_good = confirmed_version.clone();
        state.pending_version = None;
        state.promoted_at = None;
        state.verify_deadline_at = None;
        state.updated_at = now_str.clone();
        self.save_tech_master_evolution_state(&state)?;

        let test_ev = self.load_tm_evo_test_evidence(&confirmed_version)?;
        let entry = self.append_tm_evo_history(EvolutionHistoryEntry {
            seq: 0,
            ts: now_str,
            kind: EvolutionHistoryEventKind::Confirmed,
            version: confirmed_version.clone(),
            from_version: prev_lkg,
            to_version: confirmed_version,
            reason: summary
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("live verification passed")
                .to_string(),
            summary: Some(evidence_trimmed.to_string()),
            evidence_digest: test_ev.as_ref().map(|e| e.candidate_digest.clone()),
            tests_passed: test_ev.as_ref().map(|e| e.tests_passed),
            tests_total: test_ev.as_ref().map(|e| e.tests_total),
            rollback_trigger: None,
        })?;

        Ok(json!({
            "ok": true,
            "state": state,
            "historyEntry": entry,
        }))
    }

    pub fn rollback_tech_master_evolution(
        &self,
        target_version: Option<&str>,
        reason: &str,
        now_utc: DateTime<Utc>,
    ) -> Result<Value, String> {
        let reason_trimmed = reason.trim();
        if reason_trimmed.is_empty() {
            return Err("rollback reason must not be empty".to_string());
        }
        let _guard = self
            .tech_master_evolution_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (mut state, _) = self.reconcile_watchdog_locked(now_utc)?;

        let next_status =
            evaluate_tech_master_evolution_transition(state.status, EvolutionOp::SelfRollback)?;
        let history = self.load_tech_master_evolution_history()?;

        let resolved_target = if let Some(explicit) = target_version.map(str::trim).filter(|s| !s.is_empty()) {
            explicit.to_string()
        } else if state.status == EvolutionStatus::Verifying {
            state.last_known_good.clone()
        } else {
            history
                .iter()
                .rev()
                .find(|e| {
                    e.kind == EvolutionHistoryEventKind::Confirmed
                        && e.version != state.active_version
                })
                .map(|e| e.version.clone())
                .unwrap_or_else(|| TECH_MASTER_BASE_VERSION.to_string())
        };

        let is_valid_target = resolved_target == TECH_MASTER_BASE_VERSION
            || (is_safe_version_id(&resolved_target)
                && self
                    .tm_evo_version_dir(&resolved_target)
                    .is_ok_and(|p| p.is_dir())
                && history.iter().any(|e| {
                    e.kind == EvolutionHistoryEventKind::Confirmed && e.version == resolved_target
                }));

        evaluate_tech_master_rollback_gate(EvolutionRollbackGuardFacts {
            has_valid_target: is_valid_target,
            target_differs_from_active: resolved_target != state.active_version,
        })?;

        let from_version = state.active_version.clone();
        let now_str = now_utc.to_rfc3339();
        state.active_version = resolved_target.clone();
        state.last_known_good = resolved_target.clone();
        state.status = next_status;
        state.pending_version = None;
        state.promoted_at = None;
        state.verify_deadline_at = None;
        state.updated_at = now_str.clone();
        self.save_tech_master_evolution_state(&state)?;

        let entry = self.append_tm_evo_history(EvolutionHistoryEntry {
            seq: 0,
            ts: now_str,
            kind: EvolutionHistoryEventKind::RolledBack,
            version: from_version.clone(),
            from_version,
            to_version: resolved_target,
            reason: reason_trimmed.to_string(),
            summary: Some("Proactive rollback executed by TechMaster".to_string()),
            evidence_digest: None,
            tests_passed: None,
            tests_total: None,
            rollback_trigger: Some("self_rollback".to_string()),
        })?;

        Ok(json!({
            "ok": true,
            "state": state,
            "historyEntry": entry,
        }))
    }

    pub fn load_active_tech_master_overlay_section(
        &self,
        now_utc: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let state = {
            let _guard = self
                .tech_master_evolution_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (st, _) = self.reconcile_watchdog_locked(now_utc)?;
            st
        };
        if state.active_version == TECH_MASTER_BASE_VERSION {
            return Ok(None);
        }
        let version_dir = self.tm_evo_version_dir(&state.active_version)?;
        let bundle = collect_bundle_from_dir(&version_dir)?;
        let skill_paths: Vec<(String, String, String)> = bundle
            .skills
            .iter()
            .map(|(slug, body)| {
                let desc = extract_skill_description(body);
                let abs = version_dir.join("skills").join(slug).join("SKILL.md");
                (slug.clone(), desc, abs.display().to_string())
            })
            .collect();
        Ok(format_tech_master_prompt_overlay_section(
            &state.active_version,
            state.status,
            &bundle,
            &skill_paths,
        ))
    }

    pub fn build_tech_master_boot_briefing(
        &self,
        now_utc: DateTime<Utc>,
    ) -> Result<(String, String), String> {
        let (state, history) = {
            let _guard = self
                .tech_master_evolution_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (st, _) = self.reconcile_watchdog_locked(now_utc)?;
            let hist = self.load_tech_master_evolution_history()?;
            (st, hist)
        };
        let remaining_secs = state
            .verify_deadline_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| (dt.with_timezone(&Utc) - now_utc).num_seconds().max(0));
        let briefing = format_tech_master_boot_history_briefing(&state, &history, remaining_secs);
        Ok((state.active_version, briefing))
    }

    pub fn record_task_evolution_version_if_missing(
        &self,
        task_id: &str,
        journal_entries: &[JournalEntry],
        evolution_version: &str,
    ) -> Result<(), String> {
        if journal_entries
            .iter()
            .any(|e| e.kind == "task.evolution_version")
        {
            return Ok(());
        }
        self.store
            .append(
                &self.store.journal_path(task_id),
                "task.evolution_version",
                BTreeMap::from([(
                    "evolutionVersion".to_string(),
                    Value::String(evolution_version.to_string()),
                )]),
            )
            .map(|_| ())
            .map_err(|e| format!("failed to persist task.evolution_version for {task_id}: {e}"))
    }

    pub fn inspect_tech_master_evolution_traces(
        &self,
        version_filter: Option<&str>,
        only_failures: bool,
        since_hours: Option<u64>,
        limit: usize,
    ) -> Value {
        let cutoff = since_hours.map(|h| Utc::now() - ChronoDuration::hours(h as i64));
        let mut tasks = self.list_tasks(None);
        tasks.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        let mut items = Vec::new();
        for t in tasks {
            let is_tm = t.snapshot.subagent_role == Some(SubagentRole::TechMaster)
                || t.snapshot
                    .agent_key
                    .as_deref()
                    .is_some_and(|k| k.ends_with(":tech_master"));
            if !is_tm {
                continue;
            }
            if let Some(c) = cutoff {
                if let Ok(ts) = DateTime::parse_from_rfc3339(&t.snapshot.updated_at) {
                    if ts.with_timezone(&Utc) < c {
                        continue;
                    }
                }
            }
            let entries = self.store.replay(&self.store.journal_path(&t.snapshot.task_id));
            let evo_ver = entries
                .iter()
                .find(|e| e.kind == "task.evolution_version")
                .and_then(|e| e.data.get("evolutionVersion"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            if let Some(vf) = version_filter.map(str::trim).filter(|s| !s.is_empty()) {
                if evo_ver != vf {
                    continue;
                }
            }
            let tool_errors: Vec<String> = entries
                .iter()
                .filter(|e| e.kind == "tool.result" && e.data.get("ok").and_then(Value::as_bool) == Some(false))
                .map(|e| {
                    let name = e.data.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let out = e.data.get("output").and_then(Value::as_str).unwrap_or("");
                    let short: String = out.chars().take(120).collect();
                    format!("{name}: {short}")
                })
                .collect();
            let is_failure = t.snapshot.status == TaskStatus::Failed || !tool_errors.is_empty();
            if only_failures && !is_failure {
                continue;
            }
            items.push(json!({
                "taskId": t.snapshot.task_id,
                "title": t.snapshot.title,
                "agentKey": t.snapshot.agent_key,
                "subagentRole": t.snapshot.subagent_role,
                "evolutionVersion": evo_ver,
                "status": t.snapshot.status,
                "turnCount": t.snapshot.turn_count,
                "toolErrorCount": tool_errors.len(),
                "toolErrorSamples": tool_errors.into_iter().take(5).collect::<Vec<_>>(),
                "updatedAt": t.snapshot.updated_at,
                "error": t.snapshot.error,
            }));
            if items.len() >= limit.clamp(1, 200) {
                break;
            }
        }
        json!({
            "ok": true,
            "count": items.len(),
            "traces": items,
        })
    }

    pub fn diff_tech_master_versions(&self, from_ver: &str, to_ver: &str) -> Result<Value, String> {
        let a = self.load_tm_evo_bundle(from_ver)?;
        let b = self.load_tm_evo_bundle(to_ver)?;
        let mut skill_diffs = Vec::new();
        let all_skill_keys: std::collections::BTreeSet<&str> = a
            .skills
            .keys()
            .chain(b.skills.keys())
            .map(String::as_str)
            .collect();
        for slug in all_skill_keys {
            let av = a.skills.get(slug).map(String::as_str).unwrap_or("");
            let bv = b.skills.get(slug).map(String::as_str).unwrap_or("");
            if av != bv {
                skill_diffs.push(diff_text_summary(&format!("skill:{slug}"), av, bv));
            }
        }
        let mut test_diffs = Vec::new();
        let all_test_keys: std::collections::BTreeSet<&str> = a
            .tests
            .keys()
            .chain(b.tests.keys())
            .map(String::as_str)
            .collect();
        for name in all_test_keys {
            let av = a.tests.get(name).map(String::as_str).unwrap_or("");
            let bv = b.tests.get(name).map(String::as_str).unwrap_or("");
            if av != bv {
                test_diffs.push(diff_text_summary(&format!("test:{name}"), av, bv));
            }
        }
        Ok(json!({
            "ok": true,
            "fromVersion": from_ver,
            "toVersion": to_ver,
            "systemPromptOverlay": diff_text_summary("system_prompt_overlay", &a.system_prompt_overlay, &b.system_prompt_overlay),
            "rolePromptOverlay": diff_text_summary("role_prompt_overlay", &a.role_prompt_overlay, &b.role_prompt_overlay),
            "skills": skill_diffs,
            "tests": test_diffs,
        }))
    }

    pub fn list_tech_master_retrospectives(&self, limit: usize) -> Result<Value, String> {
        let dir = self.tm_evo_retrospectives_dir();
        if !dir.is_dir() {
            return Ok(json!({ "ok": true, "retrospectives": [] }));
        }
        let mut items = Vec::new();
        for entry in fs::read_dir(&dir)
            .map_err(|e| format!("failed to read {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| format!("failed to read retrospective entry: {e}"))?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            let date = file_name.trim_end_matches(".md").to_string();
            let content = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            items.push((date, path.display().to_string(), content));
        }
        items.sort_by(|a, b| b.0.cmp(&a.0));
        let out: Vec<Value> = items
            .into_iter()
            .take(limit.clamp(1, 100))
            .map(|(date, path, content)| {
                json!({
                    "date": date,
                    "path": path,
                    "content": content,
                })
            })
            .collect();
        Ok(json!({ "ok": true, "retrospectives": out }))
    }

    pub fn record_tech_master_retrospective(
        &self,
        date_opt: Option<&str>,
        summary: &str,
        findings: Option<&str>,
        actions_taken: Option<&str>,
        now_utc: DateTime<Utc>,
    ) -> Result<Value, String> {
        let summary_trimmed = summary.trim();
        if summary_trimmed.is_empty() {
            return Err("retrospective summary must not be empty".to_string());
        }
        let (today_cst, _) = format_beijing_date_and_hour(now_utc);
        let date = date_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&today_cst);
        if !is_valid_date_slug(date) {
            return Err(format!(
                "invalid retrospective date `{date}` (expected YYYY-MM-DD)"
            ));
        }

        let _guard = self
            .tech_master_evolution_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.ensure_tm_evo_dirs()?;
        let (mut state, _) = self.reconcile_watchdog_locked(now_utc)?;

        let mut md = format!(
            "# TechMaster Daily Retrospective ({date}, Asia/Shanghai)\n\n\
             - Recorded at: `{}`\n\
             - Active version: `{}`\n\
             - LastKnownGood: `{}`\n\
             - Status: `{:?}`\n\n\
             ## Summary\n{summary_trimmed}\n",
            now_utc.to_rfc3339(),
            state.active_version,
            state.last_known_good,
            state.status,
        );
        if let Some(f) = findings.map(str::trim).filter(|s| !s.is_empty()) {
            md.push_str(&format!("\n## Findings\n{f}\n"));
        }
        if let Some(a) = actions_taken.map(str::trim).filter(|s| !s.is_empty()) {
            md.push_str(&format!("\n## Actions Taken\n{a}\n"));
        }

        let path = self.tm_evo_retrospectives_dir().join(format!("{date}.md"));
        ha_types::atomic_fs::atomic_write_bytes_with_mode(&path, md.as_bytes(), None)
            .map_err(|e| format!("failed to write retrospective {}: {e}", path.display()))?;

        state.last_retrospective_date = Some(date.to_string());
        state.updated_at = now_utc.to_rfc3339();
        self.save_tech_master_evolution_state(&state)?;

        let entry = self.append_tm_evo_history(EvolutionHistoryEntry {
            seq: 0,
            ts: now_utc.to_rfc3339(),
            kind: EvolutionHistoryEventKind::RetrospectiveRecorded,
            version: state.active_version.clone(),
            from_version: state.active_version.clone(),
            to_version: state.active_version.clone(),
            reason: format!("daily retrospective {date} recorded"),
            summary: Some(summary_trimmed.to_string()),
            evidence_digest: None,
            tests_passed: None,
            tests_total: None,
            rollback_trigger: None,
        })?;

        Ok(json!({
            "ok": true,
            "date": date,
            "path": path.display().to_string(),
            "historyEntry": entry,
        }))
    }

    pub fn maybe_trigger_daily_tech_master_retrospective(
        self: &Arc<Self>,
        now_utc: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let (today_cst, hour_cst) = format_beijing_date_and_hour(now_utc);
        let should_trigger = {
            let _guard = self
                .tech_master_evolution_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (mut state, _) = self.reconcile_watchdog_locked(now_utc)?;
            let decision = evaluate_tech_master_daily_retrospective_gate(
                hour_cst,
                state.last_retrospective_date.as_deref(),
                &today_cst,
            )?;
            if decision != DailyRetrospectiveDecision::TriggerRetrospective {
                false
            } else {
                // Stamp date atomically BEFORE spawning to guarantee at-most-once daily wakeup.
                state.last_retrospective_date = Some(today_cst.clone());
                state.updated_at = now_utc.to_rfc3339();
                self.save_tech_master_evolution_state(&state)?;
                true
            }
        };
        if !should_trigger {
            return Ok(None);
        }

        let directive = format!(
            "[TechMaster Daily 02:00 CST Memory & Evolution Retrospective — {today_cst}]\n\
             It is past 02:00 Asia/Shanghai. Execute your daily proactive retrospective:\n\
             1. Review the injected Boot Upgrade-History Briefing and run `tech_master.evolution_inspect(action=\"history\", limit=50)`.\n\
             2. Run `tech_master.evolution_inspect(action=\"traces\", sinceHours=24, limit=100)` to audit past 24h tool errors, failures, and regressions by `evolutionVersion`.\n\
             3. Run `tech_master.override_telemetry(action=\"audit_watched\", sinceHours=24)` to inspect watched hot-override targets (e.g. `web-search`). For `needs_improvement`, research better strategies via GitHub/web search and activate a tested hot override; for `auto_rollback_recommended`, roll back immediately; for `ready_to_graduate_to_source`, run `export_graduation` to prepare source integration.\n\
             4. If the active version shows clear regression, immediately call `tech_master.evolution_transition(action=\"rollback\", reason=\"...\")`.\n\
             5. Persist your structured summary via `tech_master.evolution_retrospective(date=\"{today_cst}\", summary=\"...\", findings=\"...\", actionsTaken=\"...\")`."
        );
        let created = self
            .create_task(
                TaskCreateInput {
                    title: format!("TechMaster 每日 02:00 回溯检查 {today_cst}"),
                    directive,
                    project_id: Some("global".to_string()),
                    initial_owner: Some(TECH_MASTER_GLOBAL_AGENT_KEY.to_string()),
                    agent_key: Some(TECH_MASTER_GLOBAL_AGENT_KEY.to_string()),
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .map_err(|e| format!("failed to spawn daily TechMaster retrospective task: {e}"))?;
        Ok(Some(created.snapshot.task_id))
    }

    pub fn tech_master_evolution_status_now_json(&self) -> Result<Value, String> {
        self.tech_master_evolution_status_json(Utc::now())
    }

    pub fn tech_master_evolution_status_json(&self, now_utc: DateTime<Utc>) -> Result<Value, String> {
        let (state, history) = {
            let _guard = self
                .tech_master_evolution_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (st, _) = self.reconcile_watchdog_locked(now_utc)?;
            let hist = self.load_tech_master_evolution_history()?;
            (st, hist)
        };
        let remaining_secs = state
            .verify_deadline_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| (dt.with_timezone(&Utc) - now_utc).num_seconds().max(0));
        let active_bundle = self.load_tm_evo_bundle(&state.active_version).ok();
        let active_skills: Vec<String> = active_bundle
            .as_ref()
            .map(|b| b.skills.keys().cloned().collect())
            .unwrap_or_default();
        let recent_history: Vec<&EvolutionHistoryEntry> = history.iter().rev().take(15).collect();
        Ok(json!({
            "ok": true,
            "root": self.tech_master_evolution_root().display().to_string(),
            "state": state,
            "remainingVerifySecs": remaining_secs,
            "activeSkills": active_skills,
            "historyCount": history.len(),
            "recentHistory": recent_history,
        }))
    }

    pub fn tech_master_evolution_history_json(&self, limit: usize) -> Result<Value, String> {
        let history = self.load_tech_master_evolution_history()?;
        let total = history.len();
        let start = total.saturating_sub(limit.clamp(1, 500));
        let retrospectives = self.list_tech_master_retrospectives(30)?;
        Ok(json!({
            "ok": true,
            "total": total,
            "history": &history[start..],
            "retrospectives": retrospectives["retrospectives"],
        }))
    }

    pub(crate) fn spawn_tech_master_evolution_loop(self: &Arc<Self>) {
        if let Err(err) = self.reconcile_tech_master_evolution_watchdog(Utc::now()) {
            eprintln!("[tech_master_evo] boot watchdog reconcile failed: {err}");
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(WATCHDOG_POLL_SECS)).await;
                if rt.is_restarting_freeze() {
                    continue;
                }
                let rt_bg = Arc::clone(&rt);
                if let Err(err) = tokio::task::spawn_blocking(move || {
                    let now = Utc::now();
                    if let Err(e) = rt_bg.reconcile_tech_master_evolution_watchdog(now) {
                        eprintln!("[tech_master_evo] watchdog reconcile error: {e}");
                    }
                    if let Err(e) = rt_bg.maybe_trigger_daily_tech_master_retrospective(now) {
                        eprintln!("[tech_master_evo] daily retrospective trigger error: {e}");
                    }
                })
                .await
                {
                    eprintln!("[tech_master_evo] background loop join error: {err}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn assemble_turn_context_injects_briefing_and_stamps_version_only_for_tech_master() {
        let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        ha_types::atomic_fs::ensure_dir(&base).expect("create extension tmp base");
        let dir = base.join(format!("ha-tm-ctx-{}", uuid::Uuid::new_v4().simple()));
        ha_types::atomic_fs::ensure_dir(&dir).expect("create isolated data_root");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let standalone_task = rt
            .create_task(
                TaskCreateInput {
                    title: "tm standalone ctx".into(),
                    directive: "check boot briefing".into(),
                    project_id: Some("global".into()),
                    initial_owner: Some(TECH_MASTER_GLOBAL_AGENT_KEY.into()),
                    agent_key: Some(TECH_MASTER_GLOBAL_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create standalone tm task");
        let (tm_msgs, _, _) = rt
            .assemble_turn_context(
                &standalone_task.snapshot.task_id,
                &standalone_task.snapshot,
                &TECH_MASTER_GLOBAL_AGENT_KEY.to_string(),
                ConsoleAgentRole::TechMaster,
            )
            .expect("assemble standalone tm context");
        assert!(
            tm_msgs
                .iter()
                .any(|m| m.content.contains("TechMaster Self-Evolution Boot Upgrade-History Briefing")),
            "standalone TechMaster must receive boot upgrade-history briefing"
        );
        let tm_journal = rt
            .store
            .replay(&rt.store.journal_path(&standalone_task.snapshot.task_id));
        assert!(
            tm_journal.iter().any(|e| e.kind == "task.evolution_version"),
            "standalone TechMaster task journal must record task.evolution_version"
        );

        let sub_task = rt
            .create_task(
                TaskCreateInput {
                    title: "tm subagent ctx".into(),
                    directive: "check subagent boot briefing".into(),
                    project_id: Some("proj".into()),
                    subagent_role: Some(SubagentRole::TechMaster),
                    initial_owner: Some("proj:implicit".into()),
                    agent_key: Some("proj:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create subagent tm task");
        let (sub_msgs, _, _) = rt
            .assemble_turn_context(
                &sub_task.snapshot.task_id,
                &sub_task.snapshot,
                &"proj:implicit".to_string(),
                ConsoleAgentRole::Implicit,
            )
            .expect("assemble subagent tm context");
        assert!(
            sub_msgs
                .iter()
                .any(|m| m.content.contains("TechMaster Self-Evolution Boot Upgrade-History Briefing")),
            "SubagentRole::TechMaster must receive boot upgrade-history briefing"
        );
        let sub_journal = rt.store.replay(&rt.store.journal_path(&sub_task.snapshot.task_id));
        assert!(
            sub_journal.iter().any(|e| e.kind == "task.evolution_version"),
            "SubagentRole::TechMaster task journal must record task.evolution_version"
        );

        let ceo_task = rt
            .create_task(
                TaskCreateInput {
                    title: "ceo ctx".into(),
                    directive: "normal ceo turn".into(),
                    project_id: Some("global".into()),
                    initial_owner: Some("global:ceo".into()),
                    agent_key: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create ceo task");
        let (ceo_msgs, _, _) = rt
            .assemble_turn_context(
                &ceo_task.snapshot.task_id,
                &ceo_task.snapshot,
                &"global:ceo".to_string(),
                ConsoleAgentRole::Ceo,
            )
            .expect("assemble ceo context");
        assert!(
            !ceo_msgs
                .iter()
                .any(|m| m.content.contains("TechMaster Self-Evolution Boot Upgrade-History Briefing")),
            "CEO must never receive TechMaster boot upgrade-history briefing"
        );
        let ceo_journal = rt.store.replay(&rt.store.journal_path(&ceo_task.snapshot.task_id));
        assert!(
            !ceo_journal.iter().any(|e| e.kind == "task.evolution_version"),
            "CEO task journal must never record task.evolution_version"
        );

        ha_types::atomic_fs::remove_dir_if_exists(&dir).expect("cleanup isolated data_root");
    }
}
