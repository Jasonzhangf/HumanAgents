use serde::{Deserialize, Serialize};
use pipeline_runtime::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::parse_gate;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacOsSelfRestartPolicyRow {
    pub id: &'static str,
    pub under_launchd: bool,
    pub has_launchd_plist: Option<bool>,
    pub kickstart_launchd: bool,
    pub exit_self: bool,
    pub exit_delay_ms: u64,
    pub platform_tag: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacOsSelfRestartPlan {
    pub kickstart_launchd: bool,
    pub exit_self: bool,
    pub exit_delay_ms: u64,
    pub platform_tag: &'static str,
}

// @table:decisions object=MacOsSelfRestartPlan module=ota_op
pub const MACOS_SELF_RESTART_POLICY_TABLE: &[MacOsSelfRestartPolicyRow] = &[
    MacOsSelfRestartPolicyRow {
        id: "launchd_keepalive",
        under_launchd: true,
        has_launchd_plist: None,
        kickstart_launchd: false,
        exit_self: true,
        exit_delay_ms: 350,
        platform_tag: "macos-launchd-keepalive-exit",
    },
    MacOsSelfRestartPolicyRow {
        id: "external_with_launchd_plist",
        under_launchd: false,
        has_launchd_plist: Some(true),
        kickstart_launchd: true,
        exit_self: true,
        exit_delay_ms: 350,
        platform_tag: "macos-external-handover-exit",
    },
    MacOsSelfRestartPolicyRow {
        id: "standalone_without_launchd",
        under_launchd: false,
        has_launchd_plist: Some(false),
        kickstart_launchd: false,
        exit_self: true,
        exit_delay_ms: 350,
        platform_tag: "macos-standalone-exit",
    },
];

/// Resolves macOS self-restart handover behavior. Every rule exits the current process so a
/// daemon that entered `restarting_freeze` can never stay alive and deadlock scheduling.
pub fn resolve_macos_self_restart_plan(
    under_launchd: bool,
    has_launchd_plist: bool,
) -> MacOsSelfRestartPlan {
    let row = appsdk_table_engine::find_rule(MACOS_SELF_RESTART_POLICY_TABLE, |r| {
        r.under_launchd == under_launchd
            && r.has_launchd_plist.is_none_or(|p| p == has_launchd_plist)
    })
    .expect("MACOS_SELF_RESTART_POLICY_TABLE rules must be disjoint")
    .expect("MACOS_SELF_RESTART_POLICY_TABLE must be exhaustive");
    MacOsSelfRestartPlan {
        kickstart_launchd: row.kickstart_launchd,
        exit_self: row.exit_self,
        exit_delay_ms: row.exit_delay_ms,
        platform_tag: row.platform_tag,
    }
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
    pub post_upgrade_watchdog_window_secs: u64,
    pub post_upgrade_watchdog_crash_threshold: usize,
    pub state_snapshot_max_keep: usize,
}

// @table:decisions object=OtaPolicy module=ota_op
pub const OTA_POLICY_TABLE: &[OtaPolicy] = &[OtaPolicy {
    lkg_min_uptime_secs: 86_400,
    lkg_min_ok_requests: 1_000,
    lkg_max_backups: 2,
    disaster_crash_window_secs: 300,
    disaster_crash_threshold: 30,
    post_upgrade_watchdog_window_secs: 90,
    post_upgrade_watchdog_crash_threshold: 3,
    state_snapshot_max_keep: 5,
}];

pub const LKG_MIN_UPTIME_SECS: u64 = OTA_POLICY_TABLE[0].lkg_min_uptime_secs;
pub const LKG_MIN_OK_REQUESTS: u64 = OTA_POLICY_TABLE[0].lkg_min_ok_requests;
pub const LKG_MAX_BACKUPS: usize = OTA_POLICY_TABLE[0].lkg_max_backups;
pub const DISASTER_CRASH_WINDOW_SECS: u64 = OTA_POLICY_TABLE[0].disaster_crash_window_secs;
pub const DISASTER_CRASH_THRESHOLD: usize = OTA_POLICY_TABLE[0].disaster_crash_threshold;
pub const POST_UPGRADE_WATCHDOG_WINDOW_SECS: u64 =
    OTA_POLICY_TABLE[0].post_upgrade_watchdog_window_secs;
pub const POST_UPGRADE_WATCHDOG_CRASH_THRESHOLD: usize =
    OTA_POLICY_TABLE[0].post_upgrade_watchdog_crash_threshold;
pub const STATE_SNAPSHOT_MAX_KEEP: usize = OTA_POLICY_TABLE[0].state_snapshot_max_keep;

/// Relative control-plane file paths captured atomically into `releases/state-snapshots/<release_id>/`
/// before release activation. Append-only task WALs (`tasks/`) are strictly excluded.
pub const CONTROL_PLANE_SNAPSHOT_FILES: &[&str] = &[
    "config.toml",
    "workspaces.json",
    "node.json",
    "plugins/state.json",
    "overrides/state.json",
    "evolution/tech_master/state.json",
    "bugs.jsonl",
    "tickets.jsonl",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSnapshotFileEntry {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSnapshotManifest {
    pub release_id: String,
    pub created_at: String,
    #[serde(default)]
    pub files: Vec<StateSnapshotFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostUpgradeWatchdogState {
    pub release_id: String,
    pub armed_at_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_release_id: Option<String>,
    #[serde(default)]
    pub crash_timestamps: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostUpgradeWatchdogDecision {
    Ignore,
    KeepArmed,
    TriggerRollback,
}

// @table:decisions object=PostUpgradeWatchdogDecision module=ota_op
/// Flag order: `[armed, rollback_already_active, has_rollback_target, crash_threshold_reached]`
pub const POST_UPGRADE_WATCHDOG_TABLE: &[FlagRow<PostUpgradeWatchdogDecision, 4>] = &[
    FlagRow { when: [NOT, ANY, ANY, ANY], out: PostUpgradeWatchdogDecision::Ignore },
    FlagRow { when: [IS, IS, ANY, ANY], out: PostUpgradeWatchdogDecision::Ignore },
    FlagRow { when: [IS, NOT, NOT, ANY], out: PostUpgradeWatchdogDecision::KeepArmed },
    FlagRow { when: [IS, NOT, IS, IS], out: PostUpgradeWatchdogDecision::TriggerRollback },
    FlagRow { when: [IS, NOT, IS, NOT], out: PostUpgradeWatchdogDecision::KeepArmed },
];

/// Evaluates whether an armed post-upgrade boot watchdog should trigger real auto-rollback
/// strictly via `POST_UPGRADE_WATCHDOG_TABLE`.
pub fn evaluate_post_upgrade_watchdog(
    state: Option<&PostUpgradeWatchdogState>,
    now_secs: u64,
    has_rollback_target: bool,
    rollback_already_active: bool,
) -> PostUpgradeWatchdogDecision {
    let (armed, crash_threshold_reached) = match state {
        Some(s) => (
            true,
            is_startup_crash_loop_disaster(
                &s.crash_timestamps,
                now_secs,
                POST_UPGRADE_WATCHDOG_WINDOW_SECS,
                POST_UPGRADE_WATCHDOG_CRASH_THRESHOLD,
            ),
        ),
        None => (false, false),
    };
    FlagRowPolicy {
        rules: POST_UPGRADE_WATCHDOG_TABLE,
    }
    .decide([
        armed,
        rollback_already_active,
        has_rollback_target,
        crash_threshold_reached,
    ])
    .expect("POST_UPGRADE_WATCHDOG_TABLE must be disjoint and exhaustive")
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins_lock_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_snapshot_dir: Option<String>,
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
    pub from_ui_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_lkg_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_lkg_binary_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_lkg_ui_dir: Option<String>,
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
    let cur = parse_gate::first_non_empty(&[current_release_id.as_deref()]);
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

// @table:decisions object=OtaAutoDownloadGate module=ota_op
pub const OTA_AUTO_DOWNLOAD_GATE_TABLE: &[(NetworkTransportKind, bool)] = &[
    (NetworkTransportKind::WifiOrWired, true),
    (NetworkTransportKind::CellularOrMetered, false),
    (NetworkTransportKind::Offline, false),
    (NetworkTransportKind::Unknown, false),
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
    pipeline_runtime::operators::parse_gate::parse_semver_core(raw).unwrap_or((0, 0, 0))
}

/// Pure table-driven gate (`OTA_AUTO_DOWNLOAD_GATE_TABLE`): background OTA download runs ONLY
/// on unmetered WiFi / wired networks and ONLY when a strictly newer candidate exists.
pub fn should_auto_download_ota(network: NetworkTransportKind, has_newer_candidate: bool) -> bool {
    has_newer_candidate
        && appsdk_table_engine::find_rule(OTA_AUTO_DOWNLOAD_GATE_TABLE, |r| {
            r.0 == network
        })
        .expect("OTA_AUTO_DOWNLOAD_GATE_TABLE must have unique transports")
        .is_some_and(|r| r.1)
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
    let cur_rid = parse_gate::first_non_empty(&[current_release_id.as_deref()]);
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

    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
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
    fn post_upgrade_watchdog_table_decisions() {
        assert_eq!(POST_UPGRADE_WATCHDOG_WINDOW_SECS, 90);
        assert_eq!(POST_UPGRADE_WATCHDOG_CRASH_THRESHOLD, 3);
        assert_eq!(STATE_SNAPSHOT_MAX_KEEP, 5);

        assert_eq!(
            evaluate_post_upgrade_watchdog(None, 1_000, true, false),
            PostUpgradeWatchdogDecision::Ignore
        );

        let two_crashes = PostUpgradeWatchdogState {
            release_id: "rel-v2".into(),
            armed_at_epoch: 950,
            previous_release_id: Some("rel-v1".into()),
            crash_timestamps: vec![980, 1_000],
        };
        assert_eq!(
            evaluate_post_upgrade_watchdog(Some(&two_crashes), 1_000, true, false),
            PostUpgradeWatchdogDecision::KeepArmed
        );

        let three_crashes_in_window = PostUpgradeWatchdogState {
            release_id: "rel-v2".into(),
            armed_at_epoch: 900,
            previous_release_id: Some("rel-v1".into()),
            crash_timestamps: vec![920, 960, 1_000],
        };
        assert_eq!(
            evaluate_post_upgrade_watchdog(Some(&three_crashes_in_window), 1_000, true, false),
            PostUpgradeWatchdogDecision::TriggerRollback
        );
        assert_eq!(
            evaluate_post_upgrade_watchdog(Some(&three_crashes_in_window), 1_000, false, false),
            PostUpgradeWatchdogDecision::KeepArmed
        );
        assert_eq!(
            evaluate_post_upgrade_watchdog(Some(&three_crashes_in_window), 1_000, true, true),
            PostUpgradeWatchdogDecision::Ignore
        );

        let at_window_boundary = PostUpgradeWatchdogState {
            release_id: "rel-v2".into(),
            armed_at_epoch: 800,
            previous_release_id: Some("rel-v1".into()),
            crash_timestamps: vec![910, 960, 1_000],
        };
        assert_eq!(
            evaluate_post_upgrade_watchdog(Some(&at_window_boundary), 1_000, true, false),
            PostUpgradeWatchdogDecision::TriggerRollback
        );
        let outside_window = PostUpgradeWatchdogState {
            release_id: "rel-v2".into(),
            armed_at_epoch: 800,
            previous_release_id: Some("rel-v1".into()),
            crash_timestamps: vec![909, 960, 1_000],
        };
        assert_eq!(
            evaluate_post_upgrade_watchdog(Some(&outside_window), 1_000, true, false),
            PostUpgradeWatchdogDecision::KeepArmed
        );
    }

    #[test]
    fn lkg_backup_entry_serde_is_backward_compatible() {
        let legacy = r#"{
            "releaseId": "rel-0.1.0",
            "version": "0.1.0",
            "binaryPath": "/data/releases/lkg/rel-0.1.0/humanagent-rs",
            "promotedAt": "1700000000",
            "reason": "uptime_24h",
            "uptimeSecs": 86400,
            "okRequests": 1200
        }"#;
        let parsed: LkgBackupEntry = serde_json::from_str(legacy).expect("parse legacy LKG");
        assert!(parsed.ui_dir.is_none());
        assert!(parsed.plugins_lock_path.is_none());
        assert!(parsed.state_snapshot_dir.is_none());
        let reserialized = serde_json::to_value(&parsed).expect("serialize LKG");
        assert!(reserialized.get("uiDir").is_none());
        assert!(reserialized.get("pluginsLockPath").is_none());
        assert!(reserialized.get("stateSnapshotDir").is_none());
    }

    #[test]
    fn control_plane_snapshot_list_excludes_task_wals() {
        assert_eq!(
            CONTROL_PLANE_SNAPSHOT_FILES,
            &[
                "config.toml",
                "workspaces.json",
                "node.json",
                "plugins/state.json",
                "overrides/state.json",
                "evolution/tech_master/state.json",
                "bugs.jsonl",
                "tickets.jsonl",
            ]
        );
        assert!(CONTROL_PLANE_SNAPSHOT_FILES
            .iter()
            .all(|p| !p.starts_with("tasks/")));
    }

    #[test]
    fn macos_self_restart_policy_always_exits_and_hands_over_when_plist_exists() {
        let under = resolve_macos_self_restart_plan(true, true);
        assert_eq!(under.platform_tag, "macos-launchd-keepalive-exit");
        assert!(!under.kickstart_launchd);
        assert!(under.exit_self);

        let under_no_plist = resolve_macos_self_restart_plan(true, false);
        assert_eq!(under_no_plist.platform_tag, "macos-launchd-keepalive-exit");
        assert!(!under_no_plist.kickstart_launchd);
        assert!(under_no_plist.exit_self);

        let external = resolve_macos_self_restart_plan(false, true);
        assert_eq!(external.platform_tag, "macos-external-handover-exit");
        assert!(external.kickstart_launchd);
        assert!(external.exit_self);

        let standalone = resolve_macos_self_restart_plan(false, false);
        assert_eq!(standalone.platform_tag, "macos-standalone-exit");
        assert!(!standalone.kickstart_launchd);
        assert!(standalone.exit_self);

        for row in MACOS_SELF_RESTART_POLICY_TABLE {
            assert!(row.exit_self, "every macOS self-restart row must exit self: {}", row.id);
        }
    }
}


