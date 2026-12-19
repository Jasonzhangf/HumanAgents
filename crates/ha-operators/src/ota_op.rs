use serde::{Deserialize, Serialize};

/// Canonical update trigger modes supported by HumanAgent's multi-machine OTA architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateTriggerMode {
    /// Client/node checks upstream release catalog and pulls/applies updates itself.
    ClientPull,
    /// Primary/CEO pushes a forced upgrade command to a target node or fleet.
    RemoteForce,
}

/// Platform-specific OTA & permission capability policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformUpdatePolicy {
    /// `"macos"` | `"android"` | `"openwrt"` | `"linux-systemd"` | `"linux-generic"` | `"windows"`
    pub platform_family: String,
    /// Whether this platform can apply daemon updates silently without interactive OS approval prompts.
    pub supports_silent_update: bool,
    /// Whether the OS enforces manual user verification (e.g. macOS TCC or Android APK installer).
    pub requires_manual_permission_verification: bool,
    /// Whether runtime directory/binary/service permissions can be reconciled automatically.
    pub supports_auto_permission_grant: bool,
    /// `"launchd"` | `"procd"` | `"systemd-user"` | `"systemd-system"` | `"schtasks"` | `"apk-ota"` | `"direct"`
    pub service_manager: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaDecision {
    SkipUpToDate,
    ApplySilent,
    RequiresManualConsent,
}

pub const OPENWRT_OS_MARKER_TABLE: &[&str] = &["openwrt", "immortalwrt", "lede"];

/// Pure classifier for OpenWrt environment markers (`/etc/openwrt_release`, `/etc/os-release`, or `procd`).
pub fn is_openwrt_os_release(
    os_release_text: Option<&str>,
    has_openwrt_release_file: bool,
    has_procd: bool,
) -> bool {
    if has_openwrt_release_file || has_procd {
        return true;
    }
    let Some(raw) = os_release_text else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    appsdk_table_engine::decide(&(OPENWRT_OS_MARKER_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let m = *__r; lower.contains(m) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformOtaPolicyRow {
    pub id: &'static str,
    pub os_aliases: &'static [&'static str],
    pub is_openwrt: Option<bool>,
    pub has_systemd: Option<bool>,
    pub is_root: Option<bool>,
    pub platform_family: &'static str,
    pub supports_silent_update: bool,
    pub requires_manual_permission_verification: bool,
    pub supports_auto_permission_grant: bool,
    pub service_manager: &'static str,
}

// @table:decisions object=PlatformOtaPolicy module=ota_op
pub const PLATFORM_OTA_POLICY_TABLE: &[PlatformOtaPolicyRow] = &[
    PlatformOtaPolicyRow {
        id: "macos_launchd",
        os_aliases: &["macos", "darwin"],
        is_openwrt: None,
        has_systemd: None,
        is_root: None,
        platform_family: "macos",
        supports_silent_update: false,
        requires_manual_permission_verification: true,
        supports_auto_permission_grant: false,
        service_manager: "launchd",
    },
    PlatformOtaPolicyRow {
        id: "android_apk_ota",
        os_aliases: &["android"],
        is_openwrt: None,
        has_systemd: None,
        is_root: None,
        platform_family: "android",
        supports_silent_update: false,
        requires_manual_permission_verification: true,
        supports_auto_permission_grant: false,
        service_manager: "apk-ota",
    },
    PlatformOtaPolicyRow {
        id: "openwrt_direct",
        os_aliases: &["openwrt"],
        is_openwrt: None,
        has_systemd: None,
        is_root: None,
        platform_family: "openwrt",
        supports_silent_update: true,
        requires_manual_permission_verification: false,
        supports_auto_permission_grant: true,
        service_manager: "procd",
    },
    PlatformOtaPolicyRow {
        id: "linux_openwrt_procd",
        os_aliases: &["linux"],
        is_openwrt: Some(true),
        has_systemd: None,
        is_root: None,
        platform_family: "openwrt",
        supports_silent_update: true,
        requires_manual_permission_verification: false,
        supports_auto_permission_grant: true,
        service_manager: "procd",
    },
    PlatformOtaPolicyRow {
        id: "linux_systemd_system",
        os_aliases: &["linux"],
        is_openwrt: Some(false),
        has_systemd: Some(true),
        is_root: Some(true),
        platform_family: "linux-systemd",
        supports_silent_update: true,
        requires_manual_permission_verification: false,
        supports_auto_permission_grant: true,
        service_manager: "systemd-system",
    },
    PlatformOtaPolicyRow {
        id: "linux_systemd_user",
        os_aliases: &["linux"],
        is_openwrt: Some(false),
        has_systemd: Some(true),
        is_root: Some(false),
        platform_family: "linux-systemd",
        supports_silent_update: true,
        requires_manual_permission_verification: false,
        supports_auto_permission_grant: true,
        service_manager: "systemd-user",
    },
    PlatformOtaPolicyRow {
        id: "linux_generic_direct",
        os_aliases: &["linux"],
        is_openwrt: Some(false),
        has_systemd: Some(false),
        is_root: None,
        platform_family: "linux-generic",
        supports_silent_update: true,
        requires_manual_permission_verification: false,
        supports_auto_permission_grant: true,
        service_manager: "direct",
    },
    PlatformOtaPolicyRow {
        id: "windows_schtasks",
        os_aliases: &["windows"],
        is_openwrt: None,
        has_systemd: None,
        is_root: None,
        platform_family: "windows",
        supports_silent_update: true,
        requires_manual_permission_verification: false,
        supports_auto_permission_grant: true,
        service_manager: "schtasks",
    },
];

/// Pure table-driven platform OTA policy resolver (`PLATFORM_OTA_POLICY_TABLE`).
pub fn resolve_platform_update_policy(
    os: &str,
    is_openwrt: bool,
    has_systemd: bool,
    is_root: bool,
) -> PlatformUpdatePolicy {
    let norm = os.trim().to_ascii_lowercase();
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    if let Some(row) = appsdk_table_engine::find_rule(PLATFORM_OTA_POLICY_TABLE, |r| {
        r.os_aliases.contains(&norm.as_str())
            && m(r.is_openwrt, is_openwrt)
            && m(r.has_systemd, has_systemd)
            && m(r.is_root, is_root)
    })
    .expect("PLATFORM_OTA_POLICY_TABLE rules must be disjoint")
    {
        return PlatformUpdatePolicy {
            platform_family: row.platform_family.to_string(),
            supports_silent_update: row.supports_silent_update,
            requires_manual_permission_verification: row.requires_manual_permission_verification,
            supports_auto_permission_grant: row.supports_auto_permission_grant,
            service_manager: row.service_manager.to_string(),
        };
    }
    PlatformUpdatePolicy {
        platform_family: if norm.is_empty() {
            "unknown".to_string()
        } else {
            norm
        },
        supports_silent_update: false,
        requires_manual_permission_verification: true,
        supports_auto_permission_grant: false,
        service_manager: "direct".to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaDecisionRule {
    pub force: Option<bool>,
    pub is_same_version: Option<bool>,
    pub supports_silent_update: Option<bool>,
    pub decision: OtaDecision,
}

// @table:decisions object=OtaApplyDecision module=ota_op
pub const OTA_DECISION_TABLE: &[OtaDecisionRule] = &[
    OtaDecisionRule {
        force: Some(false),
        is_same_version: Some(true),
        supports_silent_update: None,
        decision: OtaDecision::SkipUpToDate,
    },
    OtaDecisionRule {
        force: Some(true),
        is_same_version: None,
        supports_silent_update: None,
        decision: OtaDecision::ApplySilent,
    },
    OtaDecisionRule {
        force: Some(false),
        is_same_version: Some(false),
        supports_silent_update: Some(true),
        decision: OtaDecision::ApplySilent,
    },
    OtaDecisionRule {
        force: Some(false),
        is_same_version: Some(false),
        supports_silent_update: Some(false),
        decision: OtaDecision::RequiresManualConsent,
    },
];

/// Evaluates whether an update should be applied silently, skipped as up-to-date, or held for manual consent.
pub fn evaluate_ota_decision(
    current_version: &str,
    available_version: Option<&str>,
    _mode: UpdateTriggerMode,
    force: bool,
    policy: &PlatformUpdatePolicy,
) -> OtaDecision {
    let cur = current_version.trim();
    let is_same_version = available_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|av| av == cur);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(OTA_DECISION_TABLE, |r| {
        m(r.force, force)
            && m(r.is_same_version, is_same_version)
            && m(r.supports_silent_update, policy.supports_silent_update)
    })
    .expect("OTA_DECISION_TABLE rules must be disjoint")
    .expect("OTA_DECISION_TABLE must be exhaustive")
    .decision
}

/// Renders an OpenWrt `procd` init script (`/etc/init.d/humanagent`) with automatic crash respawn.
pub fn render_openwrt_init_script(
    bin_path: &str,
    data_root: &str,
    ui_root: &str,
    port: u16,
) -> String {
    format!(
        r#"#!/bin/sh /etc/rc.common
START=95
STOP=10
USE_PROCD=1

start_service() {{
    procd_open_instance
    procd_set_param command "{bin_path}" serve --port {port} --data-root "{data_root}" --ui-root "{ui_root}"
    procd_set_param respawn 3600 5 0
    procd_set_param stdout 1
    procd_set_param stderr 1
    procd_close_instance
}}
"#
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaPolicy {
    pub lkg_min_uptime_secs: u64,
    pub lkg_min_ok_requests: u64,
    pub lkg_max_backups: usize,
    pub disaster_crash_window_secs: u64,
    pub disaster_crash_threshold: usize,
}

// @table:decisions object=OtaPolicy module=ota_op
pub const OTA_POLICY_TABLE: &[OtaPolicy] = &[OtaPolicy {
    lkg_min_uptime_secs: 86_400,
    lkg_min_ok_requests: 1_000,
    lkg_max_backups: 2,
    disaster_crash_window_secs: 300,
    disaster_crash_threshold: 30,
}];

pub const LKG_MIN_UPTIME_SECS: u64 = OTA_POLICY_TABLE[0].lkg_min_uptime_secs;
pub const LKG_MIN_OK_REQUESTS: u64 = OTA_POLICY_TABLE[0].lkg_min_ok_requests;
pub const LKG_MAX_BACKUPS: usize = OTA_POLICY_TABLE[0].lkg_max_backups;
pub const DISASTER_CRASH_WINDOW_SECS: u64 = OTA_POLICY_TABLE[0].disaster_crash_window_secs;
pub const DISASTER_CRASH_THRESHOLD: usize = OTA_POLICY_TABLE[0].disaster_crash_threshold;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LkgBackupEntry {
    pub release_id: String,
    pub version: String,
    pub binary_path: String,
    pub promoted_at: String,
    /// `"uptime_24h"` | `"ok_requests_1000"` | `"manual"`
    pub reason: String,
    pub uptime_secs: u64,
    pub ok_requests: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DisasterRollbackState {
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_binary_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_lkg_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_lkg_binary_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LkgEligibility {
    pub eligible: bool,
    pub reason: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LkgPromotionRule {
    pub has_release_id: Option<bool>,
    pub is_already_latest_lkg: Option<bool>,
    pub meets_uptime_threshold: Option<bool>,
    pub meets_request_threshold: Option<bool>,
    pub eligibility: LkgEligibility,
}

// @table:decisions object=LkgPromotionEligibility module=ota_op
pub const LKG_PROMOTION_TABLE: &[LkgPromotionRule] = &[
    LkgPromotionRule {
        has_release_id: Some(false),
        is_already_latest_lkg: None,
        meets_uptime_threshold: None,
        meets_request_threshold: None,
        eligibility: LkgEligibility {
            eligible: false,
            reason: None,
        },
    },
    LkgPromotionRule {
        has_release_id: Some(true),
        is_already_latest_lkg: Some(true),
        meets_uptime_threshold: None,
        meets_request_threshold: None,
        eligibility: LkgEligibility {
            eligible: false,
            reason: None,
        },
    },
    LkgPromotionRule {
        has_release_id: Some(true),
        is_already_latest_lkg: Some(false),
        meets_uptime_threshold: Some(true),
        meets_request_threshold: None,
        eligibility: LkgEligibility {
            eligible: true,
            reason: Some("uptime_24h"),
        },
    },
    LkgPromotionRule {
        has_release_id: Some(true),
        is_already_latest_lkg: Some(false),
        meets_uptime_threshold: Some(false),
        meets_request_threshold: Some(true),
        eligibility: LkgEligibility {
            eligible: true,
            reason: Some("ok_requests_1000"),
        },
    },
    LkgPromotionRule {
        has_release_id: Some(true),
        is_already_latest_lkg: Some(false),
        meets_uptime_threshold: Some(false),
        meets_request_threshold: Some(false),
        eligibility: LkgEligibility {
            eligible: false,
            reason: None,
        },
    },
];

/// Evaluates whether the currently running release qualifies for automatic LKG backup promotion
/// strictly via `LKG_PROMOTION_TABLE`.
pub fn evaluate_lkg_promotion(
    uptime_secs: u64,
    ok_requests: u64,
    current_release_id: &str,
    existing_lkg: &[LkgBackupEntry],
) -> LkgEligibility {
    let cur = current_release_id.trim();
    let has_release_id = !cur.is_empty();
    let is_already_latest_lkg =
        has_release_id && existing_lkg.first().map(|e| e.release_id.as_str()) == Some(cur);
    let meets_uptime = uptime_secs >= LKG_MIN_UPTIME_SECS;
    let meets_reqs = ok_requests >= LKG_MIN_OK_REQUESTS;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(LKG_PROMOTION_TABLE, |r| {
        m(r.has_release_id, has_release_id)
            && m(r.is_already_latest_lkg, is_already_latest_lkg)
            && m(r.meets_uptime_threshold, meets_uptime)
            && m(r.meets_request_threshold, meets_reqs)
    })
    .expect("LKG_PROMOTION_TABLE rules must be disjoint")
    .expect("LKG_PROMOTION_TABLE must be exhaustive")
    .eligibility
}

/// Inserts a verified LKG backup at the front (newest first), deduplicates by `release_id`,
/// keeps at most `max_backups` (default 2), and returns evicted entries for disk cleanup.
pub fn insert_lkg_backup_bounded(
    lkg: &mut Vec<LkgBackupEntry>,
    entry: LkgBackupEntry,
    max_backups: usize,
) -> Vec<LkgBackupEntry> {
    let cap = max_backups.max(1);
    lkg.retain(|e| e.release_id != entry.release_id);
    lkg.insert(0, entry);
    if lkg.len() > cap {
        lkg.split_off(cap)
    } else {
        Vec::new()
    }
}

/// Selects the primary disaster-recovery LKG target: prefers the newest verified LKG version
/// that differs from `current_release_id`; if `current_release_id` is already the newest LKG,
/// falls back to the 2nd verified LKG version.
pub fn select_disaster_recovery_target<'a>(
    current_release_id: Option<&str>,
    lkg: &'a [LkgBackupEntry],
) -> Option<&'a LkgBackupEntry> {
    let cur = current_release_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(c) = cur {
        lkg.iter().find(|e| e.release_id != c).or_else(|| lkg.first())
    } else {
        lkg.first()
    }
}

/// Evaluates whether recent startup timestamps within `window_secs` indicate a system-level
/// crash-loop disaster (>= `threshold` starts within the window).
pub fn is_startup_crash_loop_disaster(
    recent_start_epochs_secs: &[u64],
    now_secs: u64,
    window_secs: u64,
    threshold: usize,
) -> bool {
    let cutoff = now_secs.saturating_sub(window_secs);
    recent_start_epochs_secs
        .iter()
        .filter(|&&ts| ts >= cutoff)
        .count()
        >= threshold
}

/// Network transport classification used to gate background OTA downloads (WiFi / wired only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkTransportKind {
    WifiOrWired,
    CellularOrMetered,
    Offline,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaAutoDownloadGateRow {
    pub transport: NetworkTransportKind,
    pub allow_auto_download: bool,
}

// @table:decisions object=OtaAutoDownloadGate module=ota_op
pub const OTA_AUTO_DOWNLOAD_GATE_TABLE: &[OtaAutoDownloadGateRow] = &[
    OtaAutoDownloadGateRow {
        transport: NetworkTransportKind::WifiOrWired,
        allow_auto_download: true,
    },
    OtaAutoDownloadGateRow {
        transport: NetworkTransportKind::CellularOrMetered,
        allow_auto_download: false,
    },
    OtaAutoDownloadGateRow {
        transport: NetworkTransportKind::Offline,
        allow_auto_download: false,
    },
    OtaAutoDownloadGateRow {
        transport: NetworkTransportKind::Unknown,
        allow_auto_download: false,
    },
];

/// Staged OTA release waiting on disk for the user to choose when to click "Restart to Update".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingReleaseEntry {
    pub release_id: String,
    pub version: String,
    pub binary_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_dir: Option<String>,
    pub staged_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// `"local_stage"` | `"wifi_auto_download"` | `"manual_pull"`
    pub source: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<u64>,
}

/// Upstream artifact catalog candidate considered by the OTA auto-downloader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactReleaseCandidate {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<u64>,
    pub download_url: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

pub fn parse_version_rank(raw: &str) -> (u64, u64, u64) {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next().unwrap_or("");
    let mut parts = core.split('.');
    let major = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    (major, minor, patch)
}

/// Pure table-driven gate (`OTA_AUTO_DOWNLOAD_GATE_TABLE`): background OTA download runs ONLY
/// on unmetered WiFi / wired networks and ONLY when a strictly newer candidate exists.
pub fn should_auto_download_ota(network: NetworkTransportKind, has_newer_candidate: bool) -> bool {
    has_newer_candidate
        && appsdk_table_engine::find_rule(OTA_AUTO_DOWNLOAD_GATE_TABLE, |r| {
            r.transport == network
        })
        .expect("OTA_AUTO_DOWNLOAD_GATE_TABLE must have unique transports")
        .is_some_and(|r| r.allow_auto_download)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CandidateFilterRule {
    version_empty: Option<bool>,
    same_running_release_id: Option<bool>,
    already_staged_in_pending: Option<bool>,
    older_than_pending: Option<bool>,
    older_than_running: Option<bool>,
    same_version_and_id_as_running: Option<bool>,
    accept: bool,
}

// @table:decisions object=OtaCandidateEligibility module=ota_op
const OTA_CANDIDATE_ELIGIBILITY_TABLE: &[CandidateFilterRule] = &[
    CandidateFilterRule {
        version_empty: Some(true),
        same_running_release_id: None,
        already_staged_in_pending: None,
        older_than_pending: None,
        older_than_running: None,
        same_version_and_id_as_running: None,
        accept: false,
    },
    CandidateFilterRule {
        version_empty: Some(false),
        same_running_release_id: Some(true),
        already_staged_in_pending: None,
        older_than_pending: None,
        older_than_running: None,
        same_version_and_id_as_running: None,
        accept: false,
    },
    CandidateFilterRule {
        version_empty: Some(false),
        same_running_release_id: Some(false),
        already_staged_in_pending: Some(true),
        older_than_pending: None,
        older_than_running: None,
        same_version_and_id_as_running: None,
        accept: false,
    },
    CandidateFilterRule {
        version_empty: Some(false),
        same_running_release_id: Some(false),
        already_staged_in_pending: Some(false),
        older_than_pending: Some(true),
        older_than_running: None,
        same_version_and_id_as_running: None,
        accept: false,
    },
    CandidateFilterRule {
        version_empty: Some(false),
        same_running_release_id: Some(false),
        already_staged_in_pending: Some(false),
        older_than_pending: Some(false),
        older_than_running: Some(true),
        same_version_and_id_as_running: None,
        accept: false,
    },
    CandidateFilterRule {
        version_empty: Some(false),
        same_running_release_id: Some(false),
        already_staged_in_pending: Some(false),
        older_than_pending: Some(false),
        older_than_running: Some(false),
        same_version_and_id_as_running: Some(true),
        accept: false,
    },
    CandidateFilterRule {
        version_empty: Some(false),
        same_running_release_id: Some(false),
        already_staged_in_pending: Some(false),
        older_than_pending: Some(false),
        older_than_running: Some(false),
        same_version_and_id_as_running: Some(false),
        accept: true,
    },
];

/// Pure table-driven selector (`OTA_CANDIDATE_ELIGIBILITY_TABLE`): picks the single latest
/// candidate and filters out already-running, already-staged, or older releases.
pub fn select_latest_artifact_candidate<'a>(
    candidates: &'a [ArtifactReleaseCandidate],
    current_version: &str,
    current_release_id: Option<&str>,
    pending_release: Option<&PendingReleaseEntry>,
) -> Option<&'a ArtifactReleaseCandidate> {
    let best = candidates.iter().max_by(|a, b| {
        parse_version_rank(&a.version)
            .cmp(&parse_version_rank(&b.version))
            .then_with(|| a.published_at.unwrap_or(0).cmp(&b.published_at.unwrap_or(0)))
            .then_with(|| a.version.cmp(&b.version))
    })?;

    let best_ver = best.version.trim();
    let cand_rid = best
        .release_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cur_rid = current_release_id.map(str::trim).filter(|s| !s.is_empty());
    let same_running_release_id =
        matches!((cand_rid, cur_rid), (Some(cr), Some(rr)) if cr == rr);

    let (already_staged_in_pending, older_than_pending) = match pending_release {
        Some(pending) => {
            let same_rid = cand_rid.is_some_and(|r| r == pending.release_id.trim());
            let same_ver_and_pub = best_ver == pending.version.trim()
                && best.published_at.unwrap_or(0) <= pending.published_at.unwrap_or(0);
            let older = parse_version_rank(best_ver) < parse_version_rank(&pending.version);
            (same_rid || same_ver_and_pub, older)
        }
        None => (false, false),
    };

    let cur_ver = current_version.trim();
    let older_than_running = parse_version_rank(best_ver) < parse_version_rank(cur_ver);
    let same_version_and_id_as_running = !best_ver.is_empty()
        && (best_ver == cur_ver
            || cur_rid.is_some_and(|r| r.starts_with(&format!("rel-{best_ver}-"))));

    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let accepted = appsdk_table_engine::find_rule(OTA_CANDIDATE_ELIGIBILITY_TABLE, |r| {
        m(r.version_empty, best_ver.is_empty())
            && m(r.same_running_release_id, same_running_release_id)
            && m(r.already_staged_in_pending, already_staged_in_pending)
            && m(r.older_than_pending, older_than_pending)
            && m(r.older_than_running, older_than_running)
            && m(
                r.same_version_and_id_as_running,
                same_version_and_id_as_running,
            )
    })
    .ok()
    .flatten()
    .is_some_and(|r| r.accept);

    accepted.then_some(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openwrt_and_linux_support_silent_update_and_auto_permissions() {
        let openwrt = resolve_platform_update_policy("linux", true, false, true);
        assert_eq!(openwrt.platform_family, "openwrt");
        assert!(openwrt.supports_silent_update);
        assert!(!openwrt.requires_manual_permission_verification);
        assert!(openwrt.supports_auto_permission_grant);
        assert_eq!(openwrt.service_manager, "procd");

        let linux = resolve_platform_update_policy("linux", false, true, false);
        assert_eq!(linux.platform_family, "linux-systemd");
        assert!(linux.supports_silent_update);
        assert!(linux.supports_auto_permission_grant);
        assert_eq!(linux.service_manager, "systemd-user");
    }

    #[test]
    fn macos_and_android_require_manual_permission_verification() {
        let mac = resolve_platform_update_policy("macos", false, false, false);
        assert!(!mac.supports_silent_update);
        assert!(mac.requires_manual_permission_verification);
        assert!(!mac.supports_auto_permission_grant);

        let android = resolve_platform_update_policy("android", false, false, false);
        assert!(!android.supports_silent_update);
        assert!(android.requires_manual_permission_verification);
        assert!(!android.supports_auto_permission_grant);
    }

    #[test]
    fn ota_decision_handles_up_to_date_silent_and_remote_force() {
        let linux = resolve_platform_update_policy("linux", false, true, true);
        let mac = resolve_platform_update_policy("macos", false, false, false);

        assert_eq!(
            evaluate_ota_decision("0.2.0", Some("0.2.0"), UpdateTriggerMode::ClientPull, false, &linux),
            OtaDecision::SkipUpToDate
        );
        assert_eq!(
            evaluate_ota_decision("0.2.0", Some("0.2.1"), UpdateTriggerMode::ClientPull, false, &linux),
            OtaDecision::ApplySilent
        );
        assert_eq!(
            evaluate_ota_decision("0.2.0", Some("0.2.1"), UpdateTriggerMode::ClientPull, false, &mac),
            OtaDecision::RequiresManualConsent
        );
        assert_eq!(
            evaluate_ota_decision("0.2.0", Some("0.2.0"), UpdateTriggerMode::RemoteForce, true, &mac),
            OtaDecision::ApplySilent
        );
    }

    #[test]
    fn detects_openwrt_and_renders_procd_init_script() {
        assert!(is_openwrt_os_release(Some("NAME=\"OpenWrt\""), false, false));
        assert!(is_openwrt_os_release(None, true, false));
        assert!(!is_openwrt_os_release(Some("NAME=\"Ubuntu\""), false, false));

        let script = render_openwrt_init_script(
            "/root/.humanagent/releases/current",
            "/root/.humanagent",
            "/root/.humanagent/ui",
            10086,
        );
        assert!(script.contains("USE_PROCD=1"));
        assert!(script.contains("procd_set_param respawn"));
        assert!(script.contains("--port 10086"));
    }

    #[test]
    fn lkg_promotes_after_24h_or_1000_ok_requests_and_retains_latest_2() {
        let mut lkg = Vec::new();
        assert!(!evaluate_lkg_promotion(3600, 500, "rel-1", &lkg).eligible);

        let e_uptime = evaluate_lkg_promotion(86_400, 10, "rel-1", &lkg);
        assert!(e_uptime.eligible);
        assert_eq!(e_uptime.reason, Some("uptime_24h"));

        let e_reqs = evaluate_lkg_promotion(120, 1_000, "rel-1", &lkg);
        assert!(e_reqs.eligible);
        assert_eq!(e_reqs.reason, Some("ok_requests_1000"));

        let mk = |id: &str| LkgBackupEntry {
            release_id: id.into(),
            version: id.into(),
            binary_path: format!("/tmp/lkg/{id}/humanagent-rs"),
            promoted_at: "100".into(),
            reason: "ok_requests_1000".into(),
            uptime_secs: 600,
            ok_requests: 1000,
        };
        assert!(insert_lkg_backup_bounded(&mut lkg, mk("rel-1"), LKG_MAX_BACKUPS).is_empty());
        // Already newest LKG -> not re-promoted
        assert!(!evaluate_lkg_promotion(90_000, 2000, "rel-1", &lkg).eligible);

        assert!(insert_lkg_backup_bounded(&mut lkg, mk("rel-2"), LKG_MAX_BACKUPS).is_empty());
        assert_eq!(lkg.len(), 2);
        assert_eq!(lkg[0].release_id, "rel-2");
        assert_eq!(lkg[1].release_id, "rel-1");

        // Adding rel-3 evicts rel-1 and keeps strictly latest 2 (rel-3, rel-2)
        let evicted = insert_lkg_backup_bounded(&mut lkg, mk("rel-3"), LKG_MAX_BACKUPS);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].release_id, "rel-1");
        assert_eq!(lkg.len(), 2);
        assert_eq!(lkg[0].release_id, "rel-3");
        assert_eq!(lkg[1].release_id, "rel-2");

        // Disaster recovery picks newest LKG when current is a newer broken release
        assert_eq!(
            select_disaster_recovery_target(Some("rel-4-broken"), &lkg).map(|e| e.release_id.as_str()),
            Some("rel-3")
        );
        // When current IS rel-3, disaster recovery falls back to 2nd LKG (rel-2)
        assert_eq!(
            select_disaster_recovery_target(Some("rel-3"), &lkg).map(|e| e.release_id.as_str()),
            Some("rel-2")
        );

        let starts_29: Vec<u64> = (0..29).map(|i| 1000 + i * 3).collect();
        let starts_30: Vec<u64> = (0..30).map(|i| 1000 + i * 3).collect();
        assert!(!is_startup_crash_loop_disaster(&starts_29, 1100, DISASTER_CRASH_WINDOW_SECS, DISASTER_CRASH_THRESHOLD));
        assert!(is_startup_crash_loop_disaster(&starts_30, 1100, DISASTER_CRASH_WINDOW_SECS, DISASTER_CRASH_THRESHOLD));
    }

    #[test]
    fn wifi_gate_and_latest_version_candidate_selection() {
        assert!(should_auto_download_ota(NetworkTransportKind::WifiOrWired, true));
        assert!(!should_auto_download_ota(NetworkTransportKind::CellularOrMetered, true));
        assert!(!should_auto_download_ota(NetworkTransportKind::Offline, true));
        assert!(!should_auto_download_ota(NetworkTransportKind::Unknown, true));
        assert!(!should_auto_download_ota(NetworkTransportKind::WifiOrWired, false));

        let cands = vec![
            ArtifactReleaseCandidate {
                version: "0.1.44".into(),
                release_id: Some("rel-0.1.44".into()),
                published_at: Some(100),
                download_url: "http://host/v44".into(),
                size_bytes: 1000,
                notes: None,
            },
            ArtifactReleaseCandidate {
                version: "0.1.46".into(),
                release_id: Some("rel-0.1.46".into()),
                published_at: Some(300),
                download_url: "http://host/v46".into(),
                size_bytes: 1000,
                notes: Some("latest".into()),
            },
            ArtifactReleaseCandidate {
                version: "0.1.45".into(),
                release_id: Some("rel-0.1.45".into()),
                published_at: Some(200),
                download_url: "http://host/v45".into(),
                size_bytes: 1000,
                notes: None,
            },
        ];

        // Among multiple versions, strictly selects the latest (0.1.46).
        let picked = select_latest_artifact_candidate(&cands, "0.1.43", Some("rel-0.1.43"), None)
            .expect("must pick latest candidate");
        assert_eq!(picked.version, "0.1.46");

        // When older 0.1.45 is already staged pending, supersedes with latest 0.1.46.
        let pending_45 = PendingReleaseEntry {
            release_id: "rel-0.1.45".into(),
            version: "0.1.45".into(),
            binary_path: "/tmp/p45".into(),
            ui_dir: None,
            staged_at: "200".into(),
            notes: None,
            source: "wifi_auto_download".into(),
            size_bytes: 1000,
            published_at: Some(200),
        };
        let supersede = select_latest_artifact_candidate(
            &cands,
            "0.1.43",
            Some("rel-0.1.43"),
            Some(&pending_45),
        )
        .expect("must supersede older pending release with latest");
        assert_eq!(supersede.version, "0.1.46");

        // When 0.1.46 is already staged pending, returns None (no duplicate download).
        let pending_46 = PendingReleaseEntry {
            release_id: "rel-0.1.46".into(),
            version: "0.1.46".into(),
            binary_path: "/tmp/p46".into(),
            ui_dir: None,
            staged_at: "300".into(),
            notes: None,
            source: "wifi_auto_download".into(),
            size_bytes: 1000,
            published_at: Some(300),
        };
        assert!(select_latest_artifact_candidate(
            &cands,
            "0.1.43",
            Some("rel-0.1.43"),
            Some(&pending_46),
        )
        .is_none());

        // Regression: artifact catalog IDs (`art-<ver>-<ts>`) differ from installed `rel-<ver>-<ts>-<uid>`.
        // Once running `0.1.0-68b9c45d5`, the same commit artifact MUST NOT be re-selected forever.
        let commit_cands = vec![ArtifactReleaseCandidate {
            version: "0.1.0-68b9c45d5".into(),
            release_id: Some("art-0.1.0-68b9c45d5-1797254065".into()),
            published_at: Some(1797254065),
            download_url: "http://host/api/daemon/releases/download/darwin/aarch64".into(),
            size_bytes: 1000,
            notes: None,
        }];
        assert!(select_latest_artifact_candidate(
            &commit_cands,
            "0.1.0-68b9c45d5",
            Some("rel-0.1.0-68b9c45d5-1797254061-2e1c47"),
            None,
        )
        .is_none());

        // A genuinely newer commit version on the same base semver IS still selected.
        let newer_commit = vec![ArtifactReleaseCandidate {
            version: "0.1.0-abc123456".into(),
            release_id: Some("art-0.1.0-abc123456-1797259999".into()),
            published_at: Some(1797259999),
            download_url: "http://host/api/daemon/releases/download/darwin/aarch64".into(),
            size_bytes: 1000,
            notes: None,
        }];
        assert_eq!(
            select_latest_artifact_candidate(
                &newer_commit,
                "0.1.0-68b9c45d5",
                Some("rel-0.1.0-68b9c45d5-1797254061-2e1c47"),
                None,
            )
            .map(|c| c.version.as_str()),
            Some("0.1.0-abc123456")
        );
    }

    #[test]
    fn ota_tables_are_exhaustive_across_all_boolean_combinations() {
        for force in [false, true] {
            for same_ver in [false, true] {
                for silent in [false, true] {
                    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
                    assert!(
                        OTA_DECISION_TABLE.iter().any(|r| {
                            m(r.force, force)
                                && m(r.is_same_version, same_ver)
                                && m(r.supports_silent_update, silent)
                        }),
                        "unmatched OTA_DECISION_TABLE tuple: ({force}, {same_ver}, {silent})"
                    );
                }
            }
        }
        for net in [
            NetworkTransportKind::WifiOrWired,
            NetworkTransportKind::CellularOrMetered,
            NetworkTransportKind::Offline,
            NetworkTransportKind::Unknown,
        ] {
            assert!(OTA_AUTO_DOWNLOAD_GATE_TABLE.iter().any(|r| r.transport == net));
        }
    }
}

#[cfg(test)]
mod wave3_ota_cartesian_uniqueness_tests {
    use super::*;

    #[test]
    fn ota_tables_are_complete_and_disjoint_over_all_states() {
        for os in ["macos", "darwin", "android", "openwrt", "linux", "windows", "freebsd"] {
            for is_openwrt in [false, true] {
                for has_systemd in [false, true] {
                    for is_root in [false, true] {
                        let policy =
                            resolve_platform_update_policy(os, is_openwrt, has_systemd, is_root);
                        for force in [false, true] {
                            for av in [None, Some("1.0.0"), Some("1.0.1")] {
                                let _ = evaluate_ota_decision(
                                    "1.0.0",
                                    av,
                                    UpdateTriggerMode::ClientPull,
                                    force,
                                    &policy,
                                );
                            }
                        }
                    }
                }
            }
        }
        let sample_lkg = vec![LkgBackupEntry {
            release_id: "r1".into(),
            version: "1.0.0".into(),
            binary_path: "/tmp/b".into(),
            promoted_at: "2026-12-16T00:00:00Z".into(),
            reason: "manual".into(),
            uptime_secs: 100,
            ok_requests: 10,
        }];
        for rel in ["", "r1", "r2"] {
            for up in [0, LKG_MIN_UPTIME_SECS] {
                for reqs in [0, LKG_MIN_OK_REQUESTS] {
                    let _ = evaluate_lkg_promotion(up, reqs, rel, &sample_lkg);
                }
            }
        }
    }
}
