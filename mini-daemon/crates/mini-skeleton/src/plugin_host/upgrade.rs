//! Upgrade inbox (`upgrade_inbox.json`) Gate 1/2 authority enforcement,
//! isolated Rehearsal receipt generation, immutable version dir staging (`N=3`),
//! `--ui-only` atomic UI swap, and Staged Drain OTA (`releases/pending/`, `releases/lkg/`).

use crate::util::{atomic_write_bytes, atomic_write_ptr, now_ms, read_ptr, validate_safe_id};
use mini_config::{
    PluginKind, PluginRiskTier, RehearsalReceipt, UpgradeEvent, UpgradeInboxEntry,
    UpgradeInboxState, UpgradeStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Gate 1/2 authorization actor check delegated to `mini-operators` L0 permission chip.
fn enforce_gate1_tech_master(actor: &str) -> Result<(), String> {
    let trimmed = actor.trim().to_ascii_lowercase();
    let canonical_actor = appsdk_table_engine::find_rule(
        crate::g15_tables::GATE1_TECH_MASTER_PATTERNS,
        |r| {
            if r.is_suffix {
                trimmed.ends_with(r.pattern)
            } else {
                trimmed == r.pattern
            }
        },
    )
    .ok()
    .flatten()
    .map(|r| r.canonical)
    .unwrap_or_else(|| actor.trim());
    let wire = mini_operators::PermissionWire::new(
        canonical_actor,
        "tool",
        "plugin.write",
        true,
        false,
    );
    mini_operators::perm_check_special_gates(&mini_operators::DEFAULT_PERMISSION_POLICY, wire)
        .map(|_| ())
        .map_err(|e| format!("FORBIDDEN_GATE1: {e} (actor={actor})"))
}

fn enforce_gate2_human_ui(actor: &str, channel: &str) -> Result<(), String> {
    let actor_norm = match actor.trim().to_ascii_lowercase().as_str() {
        "human" | "user" | "operator" => "human",
        _ => actor.trim(),
    };
    let chan_norm = match channel.trim().to_ascii_lowercase().as_str() {
        "ui" | "human_ui" | "http_ui" | "http" => "http",
        _ => channel.trim(),
    };
    let wire = mini_operators::PermissionWire::new(
        actor_norm,
        chan_norm,
        "plugin.promote",
        false,
        true,
    );
    mini_operators::perm_check_special_gates(&mini_operators::DEFAULT_PERMISSION_POLICY, wire)
        .map(|_| ())
        .map_err(|e| format!("FORBIDDEN_GATE2: {e} (actor={actor}, channel={channel})"))
}

/// Request payload for `upgrade_inbox` mutations.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitUpgradeRequest {
    pub actor: String,
    pub target_plugin: String,
    pub category: String,
    pub summary: String,
    pub desired_capability: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub auto_promote_low_risk: bool,
}

/// Outcome of an atomic `--ui-only` swap.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSwapReceipt {
    pub ok: bool,
    pub version: String,
    pub active_dir: String,
    pub previous_version: Option<String>,
    pub swapped_at_ms: u64,
}

/// Status of Staged Drain OTA release pointers under `<data_root>/releases/`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtaReleaseStatus {
    pub active_version: Option<String>,
    pub lkg_version: Option<String>,
    pub pending_version: Option<String>,
    pub deadline_ms: Option<u64>,
    pub crash_count: u32,
}

pub struct UpgradeManager {
    data_root: PathBuf,
    inbox_path: PathBuf,
    plugins_dir: PathBuf,
    ui_dir: PathBuf,
    releases_dir: PathBuf,
    max_versions: usize,
}

impl UpgradeManager {
    pub fn new(data_root: PathBuf, max_versions: usize) -> Self {
        let inbox_path = data_root.join("upgrade_inbox.json");
        let plugins_dir = data_root.join("plugins");
        let ui_dir = data_root.join("ui");
        let releases_dir = data_root.join("releases");
        Self {
            data_root,
            inbox_path,
            plugins_dir,
            ui_dir,
            releases_dir,
            max_versions: max_versions.max(2),
        }
    }

    pub fn load_inbox(&self) -> Result<UpgradeInboxState, String> {
        match fs::read_to_string(&self.inbox_path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|e| format!("parse {} failed: {e}", self.inbox_path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UpgradeInboxState::default()),
            Err(e) => Err(format!("read {} failed: {e}", self.inbox_path.display())),
        }
    }

    pub fn save_inbox(&self, state: &UpgradeInboxState) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| format!("serialize upgrade_inbox failed: {e}"))?;
        atomic_write_bytes(&self.inbox_path, &bytes)
    }

    /// Gate 1 write: only `TechMaster` may submit/mutate `upgrade_inbox.json` requests.
    pub fn submit_request(&self, req: SubmitUpgradeRequest) -> Result<UpgradeInboxEntry, String> {
        enforce_gate1_tech_master(&req.actor)?;
        let mut inbox = self.load_inbox()?;
        let ts = now_ms();
        let entry = UpgradeInboxEntry {
            request_id: format!("upg-{}", uuid::Uuid::new_v4().simple()),
            dedup_key: format!("{}::{}", req.target_plugin, req.category),
            target_plugin: req.target_plugin,
            category: req.category,
            summary: req.summary,
            desired_capability: req.desired_capability,
            evidence_refs: req.evidence_refs,
            reporters: vec![req.actor],
            report_count: 1,
            triage_summary: None,
            status: UpgradeStatus::PendingApproval,
            auto_promote_low_risk: req.auto_promote_low_risk,
            worktree_hint: None,
            rehearsal_receipt_id: None,
            reject_reason: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            approved_at_ms: None,
            decided_by: None,
            extra: BTreeMap::new(),
        };
        inbox.requests.push(entry.clone());
        inbox.updated_at_ms = ts;
        self.save_inbox(&inbox)?;
        Ok(entry)
    }

    /// Gate 2 human approval/rejection: strictly `human_ui_only`.
    pub fn decide_request(
        &self,
        request_id: &str,
        actor: &str,
        channel: &str,
        approve: bool,
        reason: Option<String>,
    ) -> Result<UpgradeInboxEntry, String> {
        enforce_gate2_human_ui(actor, channel)?;
        let mut inbox = self.load_inbox()?;
        let ts = now_ms();
        let entry = inbox
            .requests
            .iter_mut()
            .find(|r| r.request_id == request_id)
            .ok_or_else(|| format!("upgrade request not found: {request_id}"))?;
        if approve {
            mini_operators::try_apply_upgrade_event(&mut entry.status, UpgradeEvent::Approve)?;
            entry.approved_at_ms = Some(ts);
            entry.reject_reason = None;
        } else {
            mini_operators::try_apply_upgrade_event(&mut entry.status, UpgradeEvent::Reject)?;
            entry.reject_reason = reason;
        }
        entry.decided_by = Some(actor.to_string());
        entry.updated_at_ms = ts;
        let out = entry.clone();
        inbox.updated_at_ms = ts;
        self.save_inbox(&inbox)?;
        Ok(out)
    }

    /// Stage an immutable plugin version directory under `<data_root>/plugins/<id>/versions/<ver>/`
    /// rejecting overwrites and pruning old unpinned versions (`N=3`).
    pub fn stage_immutable_plugin_dir(
        &self,
        plugin_id: &str,
        version: &str,
        source_dir: Option<&Path>,
        manifest_json: Option<&serde_json::Value>,
    ) -> Result<PathBuf, String> {
        let safe_id = validate_safe_id(plugin_id, "plugin_id")?;
        let safe_ver = validate_safe_id(version, "version")?;
        let slot_dir = self.plugins_dir.join(&safe_id);
        let versions_dir = slot_dir.join("versions");
        let target_dir = versions_dir.join(&safe_ver);
        if target_dir.exists() {
            return Err(format!(
                "immutable plugin version already exists: {}",
                target_dir.display()
            ));
        }
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("create plugin version dir {} failed: {e}", target_dir.display()))?;
        if let Some(src) = source_dir {
            copy_dir_recursive(src, &target_dir)?;
        }
        if let Some(manifest) = manifest_json {
            let bytes = serde_json::to_vec_pretty(manifest).map_err(|e| e.to_string())?;
            atomic_write_bytes(&target_dir.join("plugin.manifest.json"), &bytes)?;
        }
        self.prune_slot_versions(&slot_dir)?;
        Ok(target_dir)
    }

    pub fn prune_slot_versions(&self, slot_dir: &Path) -> Result<(), String> {
        let pins = mini_store::read_slot_pins(slot_dir).map_err(|e| e.to_string())?;
        let pin_refs: Vec<&str> = pins.iter().map(String::as_str).collect();
        mini_store::prune_version_dirs(
            &slot_dir.join("versions"),
            self.max_versions,
            &pin_refs,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Generate a deterministic WAL-derived `RehearsalReceipt` bound to `(plugin_id, version)`.
    pub fn record_rehearsal_receipt(
        &self,
        plugin_id: &str,
        version: &str,
        kind: PluginKind,
        risk_tier: PluginRiskTier,
        deterministic_ok: bool,
        e2e_ok: bool,
        error_count: u32,
        latency_p95_ms: u64,
        summary: String,
    ) -> Result<RehearsalReceipt, String> {
        let ts = now_ms();
        let receipt = RehearsalReceipt {
            receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
            plugin_id: plugin_id.to_string(),
            version: version.to_string(),
            rehearsal_project_id: format!("rehearsal-{plugin_id}"),
            rehearsal_task_id: format!("task-rehearse-{plugin_id}-{ts}"),
            deterministic_checks_passed: deterministic_ok,
            e2e_task_passed: e2e_ok,
            crash_count: 0,
            error_count,
            latency_p95_ms,
            verified_at_ms: ts,
            summary,
            extra: BTreeMap::from([
                ("kind".to_string(), json!(kind)),
                ("riskTier".to_string(), json!(risk_tier)),
            ]),
        };
        let receipt_path = self
            .plugins_dir
            .join(validate_safe_id(plugin_id, "plugin_id")?)
            .join("receipts")
            .join(format!("{}.json", receipt.receipt_id));
        let bytes = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
        atomic_write_bytes(&receipt_path, &bytes)?;
        Ok(receipt)
    }

    /// Atomic `--ui-only` swap: validates `index.html`, stages immutable dir under
    /// `<data_root>/ui/versions/<ver>/`, updates `lkg.ptr` + `active.ptr` without daemon restart.
    pub fn swap_ui_bundle(&self, source_dir: &Path, version: &str) -> Result<UiSwapReceipt, String> {
        let index_path = source_dir.join("index.html");
        if !index_path.is_file() {
            return Err(format!(
                "UI_SWAP_INVALID: missing index.html in {}",
                source_dir.display()
            ));
        }
        let html = fs::read_to_string(&index_path)
            .map_err(|e| format!("read {} failed: {e}", index_path.display()))?;
        if !html.to_ascii_lowercase().contains("<html") && !html.to_ascii_lowercase().contains("<!doctype") {
            return Err("UI_SWAP_INVALID: index.html missing HTML document marker".to_string());
        }
        let safe_ver = validate_safe_id(version, "ui version")?;
        let versions_dir = self.ui_dir.join("versions");
        let dest = versions_dir.join(&safe_ver);
        if dest.exists() {
            return Err(format!("UI version already exists: {}", dest.display()));
        }
        fs::create_dir_all(&dest)
            .map_err(|e| format!("create ui version dir {} failed: {e}", dest.display()))?;
        copy_dir_recursive(source_dir, &dest)?;

        let prev = read_ptr(&self.ui_dir.join("active.ptr"))?;
        if let Some(p) = &prev {
            atomic_write_ptr(&self.ui_dir.join("lkg.ptr"), p)?;
        }
        atomic_write_ptr(&self.ui_dir.join("active.ptr"), &safe_ver)?;
        self.prune_slot_versions(&self.ui_dir)?;

        Ok(UiSwapReceipt {
            ok: true,
            version: safe_ver,
            active_dir: dest.display().to_string(),
            previous_version: prev,
            swapped_at_ms: now_ms(),
        })
    }

    pub fn active_ui_dir(&self) -> Option<PathBuf> {
        let ver = read_ptr(&self.ui_dir.join("active.ptr")).ok().flatten()?;
        let dir = self.ui_dir.join("versions").join(ver);
        dir.is_dir().then_some(dir)
    }

    pub fn ota_status(&self) -> OtaReleaseStatus {
        let active_version = read_ptr(&self.releases_dir.join("active.ptr")).ok().flatten();
        let lkg_version = read_ptr(&self.releases_dir.join("lkg.ptr")).ok().flatten();
        let pending_version = read_ptr(&self.releases_dir.join("pending.ptr")).ok().flatten();
        let deadline_ms = read_ptr(&self.releases_dir.join("deadline.ms"))
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok());
        let crash_count = read_ptr(&self.releases_dir.join("crash_count"))
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        OtaReleaseStatus {
            active_version,
            lkg_version,
            pending_version,
            deadline_ms,
            crash_count,
        }
    }

    pub fn stage_ota_release(&self, version: &str, deadline_ms: u64) -> Result<OtaReleaseStatus, String> {
        mini_rollback::stage_pending(&self.releases_dir, version, deadline_ms)?;
        fs::create_dir_all(self.releases_dir.join("pending")).map_err(|e| e.to_string())?;
        fs::create_dir_all(self.releases_dir.join("lkg")).map_err(|e| e.to_string())?;
        Ok(self.ota_status())
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("create dir {} failed: {e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("read dir {} failed: {e}", src.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("read entry {} failed: {e}", src.display()))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| {
                format!("copy {} -> {} failed: {e}", from.display(), to.display())
            })?;
        }
    }
    Ok(())
}
