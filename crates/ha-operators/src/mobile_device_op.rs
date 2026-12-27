// @chip:circuit-pure
//! Pure zero-IO Mobile Device Controlled Security & VirtualDisplay PDP operator.
//!
//! Implements Sections 5 & 6 of `docs/architecture/android-dual-mode-mobile-architecture.md`:
//! - `MOBILE_SENSITIVE_PACKAGE_TABLE`: classifies payment/banking, lockscreen/keyguard,
//!   factory-reset/admin, OTP/permission dialog, and standard Android packages.
//! - `MOBILE_CONTROLLED_SECURITY_TABLE`: enforces `DailyDriver` vs `SpareUnattended` policy
//!   (hard-denies payment/banking/lockscreen/factory-reset/device-admin-wipe in BOTH modes,
//!   pauses OTP/permission dialogs for HITL confirm, allows standard VScreen ops with PiP
//!   indicator in `DailyDriver` or unattended in `SpareUnattended`).
//! - `VSCREEN_CONFLICT_POLICY_TABLE`: pauses mutating VirtualDisplay actions when Display 0
//!   shows the same package or when user takeover is active.
//! - `vscreen_request_json`: stateless HTTP helper targeting loopback `127.0.0.1:10087`
//!   with `X-HA-VScreen-Token`, or remote peer `/api/vscreen/*` with `X-HA-Cluster-Secret`.
//!
//! Zero `std::fs` / `std::process` calls in this module (enforced by `ha-operators/build.rs` G7).

use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::{arith, cmp, logic, lut, mux, parse_gate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub const MOBILE_DEVICE_SECURITY_FILENAME: &str = "mobile-device-security.json";
pub const VSCREEN_TOKEN_FILENAME: &str = "vscreen-token";
pub const VSCREEN_DEFAULT_LOOPBACK_URL: &str = "http://127.0.0.1:10087";
pub const VSCREEN_HEADER_TOKEN: &str = "X-HA-VScreen-Token";
pub const VSCREEN_HEADER_CLUSTER_SECRET: &str = "X-HA-Cluster-Secret";
pub const VSCREEN_DEFAULT_TIMEOUT_MS: u64 = 15_000;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileSecurityMode {
    #[default]
    DailyDriver,
    SpareUnattended,
}

const MOBILE_SECURITY_MODE_LABELS: &[(MobileSecurityMode, &str)] = &[
    (MobileSecurityMode::DailyDriver, "daily_driver"),
    (MobileSecurityMode::SpareUnattended, "spare_unattended"),
];

impl MobileSecurityMode {
    pub fn as_str(self) -> &'static str {
        lut::lookup_value(MOBILE_SECURITY_MODE_LABELS, &self)
            .expect("MOBILE_SECURITY_MODE_LABELS must stay unique")
            .expect("MOBILE_SECURITY_MODE_LABELS must cover all MobileSecurityMode variants")
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VScreenChannelPreference {
    #[default]
    Auto,
    Root,
    ShizukuAdb,
    Accessibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitivePackageClass {
    PaymentOrBanking,
    LockscreenOrKeyguard,
    FactoryResetOrAdmin,
    OtpOrPermissionDialog,
    Standard,
}

const SENSITIVE_PACKAGE_CLASS_LABELS: &[(SensitivePackageClass, &str)] = &[
    (SensitivePackageClass::PaymentOrBanking, "payment_or_banking"),
    (SensitivePackageClass::LockscreenOrKeyguard, "lockscreen_or_keyguard"),
    (SensitivePackageClass::FactoryResetOrAdmin, "factory_reset_or_admin"),
    (SensitivePackageClass::OtpOrPermissionDialog, "otp_or_permission_dialog"),
    (SensitivePackageClass::Standard, "standard"),
];

impl SensitivePackageClass {
    pub fn as_str(self) -> &'static str {
        lut::lookup_value(SENSITIVE_PACKAGE_CLASS_LABELS, &self)
            .expect("SENSITIVE_PACKAGE_CLASS_LABELS must stay unique")
            .expect("SENSITIVE_PACKAGE_CLASS_LABELS must cover all SensitivePackageClass variants")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileActionClass {
    ReadStatus,
    ObserveTree,
    ObserveScreenshot,
    VScreenCreate,
    VScreenLaunch,
    VScreenAct,
    VScreenDestroy,
    DeviceAdminWipe,
}

const READ_ONLY_MOBILE_ACTIONS: &[(MobileActionClass, ())] = &[
    (MobileActionClass::ReadStatus, ()),
    (MobileActionClass::ObserveTree, ()),
    (MobileActionClass::ObserveScreenshot, ()),
];

const MUTATING_DISPLAY_ACTIONS: &[(MobileActionClass, ())] = &[
    (MobileActionClass::VScreenCreate, ()),
    (MobileActionClass::VScreenLaunch, ()),
    (MobileActionClass::VScreenAct, ()),
];

impl MobileActionClass {
    pub fn is_read_only(self) -> bool {
        lut::contains_key(READ_ONLY_MOBILE_ACTIONS, &self).unwrap_or(false)
    }

    pub fn is_mutating_display(self) -> bool {
        lut::contains_key(MUTATING_DISPLAY_ACTIONS, &self).unwrap_or(false)
    }

    pub fn is_pip_tracked(self) -> bool {
        lut::contains_key(MUTATING_DISPLAY_ACTIONS, &self).unwrap_or(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VScreenConflictState {
    Clear,
    Display0SamePackage,
    UserTakeoverActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobilePolicyDecision {
    Allow,
    AllowWithPip,
    PauseNotify,
    PauseHitl,
    Deny,
}

const MOBILE_POLICY_DECISION_LABELS: &[(MobilePolicyDecision, &str)] = &[
    (MobilePolicyDecision::Allow, "allow"),
    (MobilePolicyDecision::AllowWithPip, "allow_with_pip"),
    (MobilePolicyDecision::PauseNotify, "pause_notify"),
    (MobilePolicyDecision::PauseHitl, "pause_hitl"),
    (MobilePolicyDecision::Deny, "deny"),
];

impl MobilePolicyDecision {
    pub fn as_str(self) -> &'static str {
        lut::lookup_value(MOBILE_POLICY_DECISION_LABELS, &self)
            .expect("MOBILE_POLICY_DECISION_LABELS must stay unique")
            .expect("MOBILE_POLICY_DECISION_LABELS must cover all MobilePolicyDecision variants")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileDeviceSecurityConfig {
    #[serde(default)]
    pub security_mode: MobileSecurityMode,
    #[serde(default = "default_true")]
    pub allow_remote_control: bool,
    #[serde(default)]
    pub preferred_channel: VScreenChannelPreference,
    #[serde(default)]
    pub extra_blocked_packages: Vec<String>,
}

impl Default for MobileDeviceSecurityConfig {
    fn default() -> Self {
        Self {
            security_mode: MobileSecurityMode::DailyDriver,
            allow_remote_control: true,
            preferred_channel: VScreenChannelPreference::Auto,
            extra_blocked_packages: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensitivePackageRuleRow {
    pub hit_factory_reset: bool,
    pub hit_lockscreen: bool,
    pub hit_payment: bool,
    pub hit_otp_or_perm: bool,
    pub class: SensitivePackageClass,
    pub exact_targets: &'static [&'static str],
    pub prefix_targets: &'static [&'static str],
    pub contains_targets: &'static [&'static str],
    pub reason: &'static str,
}

// @table:decisions object=MobileSensitivePackage module=mobile_device_op
pub const MOBILE_SENSITIVE_PACKAGE_TABLE: &[SensitivePackageRuleRow] = &[
    // Priority 1: Factory reset / device admin wipe (highest severity)
    SensitivePackageRuleRow {
        hit_factory_reset: true,
        hit_lockscreen: false,
        hit_payment: false,
        hit_otp_or_perm: false,
        class: SensitivePackageClass::FactoryResetOrAdmin,
        exact_targets: &[
            "com.android.settings/.settings$factoryresetactivity",
            "com.android.settings/.factoryreset",
            "com.android.settings/.masterclear",
            "com.android.settings/.deviceadminadd",
            "com.android.settings/.applications.deviceadminsettings",
            "com.android.managedprovisioning",
            "com.google.android.apps.work.clouddpc",
        ],
        prefix_targets: &[
            "com.android.settings/.masterclear",
            "com.android.settings/.settings$factoryreset",
            "com.android.settings/.deviceadmin",
            "com.android.managedprovisioning.",
        ],
        contains_targets: &[
            "factoryreset",
            "factory_reset",
            "masterclear",
            "master_clear",
            "deviceadmin",
            "device_admin",
            "wipedata",
            "wipe_data",
            "erasealldata",
        ],
        reason: "factory_reset_or_admin_package",
    },
    // Priority 2: Lockscreen / keyguard / biometric credentials
    SensitivePackageRuleRow {
        hit_factory_reset: false,
        hit_lockscreen: true,
        hit_payment: false,
        hit_otp_or_perm: false,
        class: SensitivePackageClass::LockscreenOrKeyguard,
        exact_targets: &[
            "com.android.systemui.keyguard",
            "com.android.systemui/.keyguard",
            "com.android.settings/.password",
            "com.android.settings/.password.confirmdevicecredentialactivity",
            "com.android.settings/.biometric.biometricenrollactivity",
            "com.android.keyguard",
        ],
        prefix_targets: &[
            "com.android.systemui.keyguard",
            "com.android.systemui/.keyguard",
            "com.android.settings/.password",
            "com.android.settings/.biometric",
            "com.android.settings/.chooselock",
            "com.android.keyguard.",
        ],
        contains_targets: &[
            "keyguard",
            "lockscreen",
            "lock_screen",
            "biometricprompt",
            "confirmdevicecredential",
            "unlockpattern",
        ],
        reason: "lockscreen_or_keyguard_package",
    },
    // Priority 3: Payment / banking / digital wallets
    SensitivePackageRuleRow {
        hit_factory_reset: false,
        hit_lockscreen: false,
        hit_payment: true,
        hit_otp_or_perm: false,
        class: SensitivePackageClass::PaymentOrBanking,
        exact_targets: &[
            "com.eg.android.alipaygphone",
            "com.tencent.mm/.plugin.wallet",
            "com.google.android.apps.walletnfcrel",
            "com.google.android.apps.nbu.paisa.user",
            "com.unionpay",
            "com.icbc",
            "com.chinamworld.main",
            "com.chinamworld.bocmbci",
            "com.android.bankabc",
            "com.cmbchina.ccd.pluto.cmbactivity",
            "com.pingan.paces.ccms",
            "com.paypal.android.p2pmobile",
            "com.venmo",
            "com.squareup.cash",
            "com.stripe.android.dashboard",
            "com.samsung.android.spay",
            "com.huawei.wallet",
        ],
        prefix_targets: &[
            "com.eg.android.alipay",
            "com.tencent.mm/.plugin.wallet",
            "com.tencent.mm/.plugin.offline",
            "com.tencent.mm/.plugin.luckymoney",
            "com.tencent.mm/.plugin.remittance",
            "com.google.android.apps.wallet",
            "com.unionpay.",
            "com.icbc.",
            "com.cmbchina.",
            "com.chinamworld.",
            "com.android.bankabc.",
            "com.samsung.android.spay",
            "com.huawei.wallet",
            "com.mipay.",
            "com.paypal.",
        ],
        contains_targets: &[
            "alipay",
            "unionpay",
            "wallet",
            "paypal",
            "venmo",
            "cmbchina",
            "chinamworld",
            "bankabc",
            "banking",
            "ebank",
            "mybank",
            "mobilebank",
            "payment",
            "offlinepay",
            "remittance",
            "luckymoney",
            "cashapp",
        ],
        reason: "payment_or_banking_package",
    },
    // Priority 4: OTP / system permission / package installer dialogs
    SensitivePackageRuleRow {
        hit_factory_reset: false,
        hit_lockscreen: false,
        hit_payment: false,
        hit_otp_or_perm: true,
        class: SensitivePackageClass::OtpOrPermissionDialog,
        exact_targets: &[
            "com.android.permissioncontroller",
            "com.google.android.permissioncontroller",
            "com.android.packageinstaller",
            "com.google.android.packageinstaller",
            "com.android.settings/.applications.specialaccess",
        ],
        prefix_targets: &[
            "com.android.permissioncontroller",
            "com.google.android.permissioncontroller",
            "com.android.packageinstaller",
            "com.google.android.packageinstaller",
            "com.android.settings/.applications.specialaccess",
        ],
        contains_targets: &[
            "permissioncontroller",
            "grantpermissions",
            "packageinstaller",
            "otpdialog",
            "otp_verify",
            "smsverify",
            "twofactor",
            "verificationcode",
        ],
        reason: "otp_or_permission_dialog",
    },
    // Default: standard application
    SensitivePackageRuleRow {
        hit_factory_reset: false,
        hit_lockscreen: false,
        hit_payment: false,
        hit_otp_or_perm: false,
        class: SensitivePackageClass::Standard,
        exact_targets: &[],
        prefix_targets: &[],
        contains_targets: &[],
        reason: "standard_package",
    },
];

fn matches_row_patterns(row: &SensitivePackageRuleRow, pkg_lower: &str, combined_lower: &str) -> bool {
    row.exact_targets
        .iter()
        .any(|p| pkg_lower == *p || combined_lower == *p)
        || row
            .prefix_targets
            .iter()
            .any(|p| pkg_lower.starts_with(p) || combined_lower.starts_with(p))
        || row
            .contains_targets
            .iter()
            .any(|p| pkg_lower.contains(p) || combined_lower.contains(p))
}

// Priority truth table: [hit_factory_reset, hit_lockscreen, hit_payment, hit_otp_or_perm]
// @table:decisions object=SensitivePackagePriority module=mobile_device_op
pub const SENSITIVE_PACKAGE_PRIORITY_TABLE: &[FlagRow<SensitivePackageClass, 4>] = &[
    FlagRow { when: [IS, ANY, ANY, ANY], out: SensitivePackageClass::FactoryResetOrAdmin },
    FlagRow { when: [NOT, IS, ANY, ANY], out: SensitivePackageClass::LockscreenOrKeyguard },
    FlagRow { when: [NOT, NOT, IS, ANY], out: SensitivePackageClass::PaymentOrBanking },
    FlagRow { when: [NOT, NOT, NOT, IS], out: SensitivePackageClass::OtpOrPermissionDialog },
    FlagRow { when: [NOT, NOT, NOT, NOT], out: SensitivePackageClass::Standard },
];

fn matches_extra_blocked(pkg_lower: &str, combined_lower: &str, extras: &[String]) -> bool {
    extras.iter().any(|raw| {
        let pat = raw.trim().to_ascii_lowercase();
        logic::and(
            logic::not(pat.is_empty()),
            logic::or(
                logic::or(cmp::eq(pkg_lower, pat.as_str()), cmp::eq(combined_lower, pat.as_str())),
                logic::or3(
                    pkg_lower.starts_with(&format!("{pat}/")),
                    pkg_lower.starts_with(&format!("{pat}.")),
                    combined_lower.starts_with(&format!("{pat}/")),
                ),
            ),
        )
    })
}

/// Validates and normalizes `MobileDeviceSecurityConfig` before persistence.
/// Rejects blank entries or entries containing whitespace/control characters (Fail-Closed).
pub fn validate_mobile_device_security_config(
    cfg: &MobileDeviceSecurityConfig,
) -> Result<MobileDeviceSecurityConfig, String> {
    let normalized = cfg.extra_blocked_packages.iter().try_fold(
        Vec::with_capacity(cfg.extra_blocked_packages.len()),
        |mut acc: Vec<String>, raw| {
            let trimmed = raw.trim();
            logic::not(trimmed.is_empty())
                .then_some(())
                .ok_or_else(|| "extraBlockedPackages entries must not be empty".to_string())?;
            logic::not(trimmed.chars().any(|c| logic::or(c.is_whitespace(), c.is_control())))
                .then_some(())
                .ok_or_else(|| {
                    format!(
                        "extraBlockedPackages entry must not contain whitespace or control chars: {trimmed}"
                    )
                })?;
            logic::not(acc.iter().any(|e| e.eq_ignore_ascii_case(trimmed)))
                .then(|| acc.push(trimmed.to_string()));
            Ok::<Vec<String>, String>(acc)
        },
    )?;
    Ok(MobileDeviceSecurityConfig {
        security_mode: cfg.security_mode,
        allow_remote_control: cfg.allow_remote_control,
        preferred_channel: cfg.preferred_channel,
        extra_blocked_packages: normalized,
    })
}

/// Classifies an Android package (and optional activity) against `MOBILE_SENSITIVE_PACKAGE_TABLE`
/// and optional user-configured `extra_blocked_packages`.
pub fn classify_sensitive_package(
    package_name: Option<&str>,
    activity: Option<&str>,
    extra_blocked_packages: &[String],
) -> SensitivePackageClass {
    let pkg = package_name.map(str::trim).unwrap_or("");
    let act = activity.map(str::trim).unwrap_or("");
    let both_empty = logic::and(pkg.is_empty(), act.is_empty());
    mux::mux2_lazy(
        both_empty,
        (pkg, act, extra_blocked_packages),
        |_| SensitivePackageClass::Standard,
        |(pkg, act, extras)| {
            let pkg_lower = pkg.to_ascii_lowercase();
            let act_lower = act.to_ascii_lowercase();
            let combined_lower = mux::mux2_lazy(
                act_lower.is_empty(),
                (&pkg_lower, &act_lower),
                |(p, _)| (*p).clone(),
                |(p, a)| {
                    mux::mux2_lazy(
                        logic::or(a.contains('/'), p.is_empty()),
                        (p, a),
                        |(_, a)| (*a).clone(),
                        |(p, a)| format!("{p}/{a}"),
                    )
                },
            );

            mux::mux2_lazy(
                matches_extra_blocked(&pkg_lower, &combined_lower, extras),
                (&pkg_lower, &combined_lower),
                |_| SensitivePackageClass::PaymentOrBanking,
                |(pkg_l, comb_l)| {
                    let hit_for = |cls: SensitivePackageClass| {
                        appsdk_table_engine::find_rule(MOBILE_SENSITIVE_PACKAGE_TABLE, |r| {
                            cmp::eq(r.class, cls)
                        })
                        .ok()
                        .flatten()
                        .is_some_and(|r| matches_row_patterns(r, pkg_l, comb_l))
                    };
                    FlagRowPolicy {
                        rules: SENSITIVE_PACKAGE_PRIORITY_TABLE,
                    }
                    .decide([
                        hit_for(SensitivePackageClass::FactoryResetOrAdmin),
                        hit_for(SensitivePackageClass::LockscreenOrKeyguard),
                        hit_for(SensitivePackageClass::PaymentOrBanking),
                        hit_for(SensitivePackageClass::OtpOrPermissionDialog),
                    ])
                    .unwrap_or(SensitivePackageClass::FactoryResetOrAdmin) // Fail-Closed
                },
            )
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MobileSecurityPolicyRow {
    pub hard_deny_action_wipe: Option<bool>,
    pub hard_deny_package: Option<bool>,
    pub remote_blocked: Option<bool>,
    pub package_class: Option<SensitivePackageClass>,
    pub read_only_status: Option<bool>,
    pub pip_tracked_action: Option<bool>,
    pub mode: Option<MobileSecurityMode>,
    pub human_confirmed: Option<bool>,
    pub decision: MobilePolicyDecision,
    pub allowed: bool,
    pub requires_human: bool,
    pub pip_indicator: bool,
    pub reason: &'static str,
}

// @table:decisions object=MobileControlledSecurity module=mobile_device_op
pub const MOBILE_CONTROLLED_SECURITY_TABLE: &[MobileSecurityPolicyRow] = &[
    // Hard-deny 1: DeviceAdminWipe is always blocked in BOTH modes (even with human_confirmed)
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(true),
        hard_deny_package: None,
        remote_blocked: None,
        package_class: None,
        read_only_status: None,
        pip_tracked_action: None,
        mode: None,
        human_confirmed: None,
        decision: MobilePolicyDecision::Deny,
        allowed: false,
        requires_human: false,
        pip_indicator: false,
        reason: "hard_deny_device_admin_wipe",
    },
    // Hard-deny 2: Payment/banking/lockscreen/factory-reset are always blocked in BOTH modes
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(true),
        remote_blocked: None,
        package_class: None,
        read_only_status: None,
        pip_tracked_action: None,
        mode: None,
        human_confirmed: None,
        decision: MobilePolicyDecision::Deny,
        allowed: false,
        requires_human: false,
        pip_indicator: false,
        reason: "hard_deny_sensitive_package",
    },
    // Remote control disabled for inbound peer callers (non-hard-deny ops)
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(true),
        package_class: None,
        read_only_status: None,
        pip_tracked_action: None,
        mode: None,
        human_confirmed: None,
        decision: MobilePolicyDecision::Deny,
        allowed: false,
        requires_human: false,
        pip_indicator: false,
        reason: "remote_control_disabled",
    },
    // OTP / permission dialog: ReadStatus is allowed, non-status without confirm pauses
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::OtpOrPermissionDialog),
        read_only_status: Some(true),
        pip_tracked_action: None,
        mode: None,
        human_confirmed: None,
        decision: MobilePolicyDecision::Allow,
        allowed: true,
        requires_human: false,
        pip_indicator: false,
        reason: "read_status_allowed",
    },
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::OtpOrPermissionDialog),
        read_only_status: Some(false),
        pip_tracked_action: None,
        mode: Some(MobileSecurityMode::DailyDriver),
        human_confirmed: Some(false),
        decision: MobilePolicyDecision::PauseHitl,
        allowed: false,
        requires_human: true,
        pip_indicator: true,
        reason: "otp_or_permission_pause_hitl",
    },
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::OtpOrPermissionDialog),
        read_only_status: Some(false),
        pip_tracked_action: None,
        mode: Some(MobileSecurityMode::SpareUnattended),
        human_confirmed: Some(false),
        decision: MobilePolicyDecision::PauseNotify,
        allowed: false,
        requires_human: true,
        pip_indicator: false,
        reason: "otp_or_permission_pause_notify",
    },
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::OtpOrPermissionDialog),
        read_only_status: Some(false),
        pip_tracked_action: None,
        mode: Some(MobileSecurityMode::DailyDriver),
        human_confirmed: Some(true),
        decision: MobilePolicyDecision::AllowWithPip,
        allowed: true,
        requires_human: false,
        pip_indicator: true,
        reason: "otp_or_permission_confirmed_pip",
    },
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::OtpOrPermissionDialog),
        read_only_status: Some(false),
        pip_tracked_action: None,
        mode: Some(MobileSecurityMode::SpareUnattended),
        human_confirmed: Some(true),
        decision: MobilePolicyDecision::Allow,
        allowed: true,
        requires_human: false,
        pip_indicator: false,
        reason: "otp_or_permission_confirmed",
    },
    // Standard package: DailyDriver PiP-tracked actions (create/launch/act) show PiP indicator
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::Standard),
        read_only_status: None,
        pip_tracked_action: Some(true),
        mode: Some(MobileSecurityMode::DailyDriver),
        human_confirmed: None,
        decision: MobilePolicyDecision::AllowWithPip,
        allowed: true,
        requires_human: false,
        pip_indicator: true,
        reason: "daily_driver_pip_allowed",
    },
    // Standard package: SpareUnattended PiP-tracked actions run unattended
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::Standard),
        read_only_status: None,
        pip_tracked_action: Some(true),
        mode: Some(MobileSecurityMode::SpareUnattended),
        human_confirmed: None,
        decision: MobilePolicyDecision::Allow,
        allowed: true,
        requires_human: false,
        pip_indicator: false,
        reason: "spare_unattended_allowed",
    },
    // Standard package: read-only status/observe & destroy allowed in both modes
    MobileSecurityPolicyRow {
        hard_deny_action_wipe: Some(false),
        hard_deny_package: Some(false),
        remote_blocked: Some(false),
        package_class: Some(SensitivePackageClass::Standard),
        read_only_status: None,
        pip_tracked_action: Some(false),
        mode: None,
        human_confirmed: None,
        decision: MobilePolicyDecision::Allow,
        allowed: true,
        requires_human: false,
        pip_indicator: false,
        reason: "standard_non_pip_allowed",
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSecurityVerdict {
    pub decision: MobilePolicyDecision,
    pub allowed: bool,
    pub requires_human: bool,
    pub pip_indicator: bool,
    pub package_class: SensitivePackageClass,
    pub reason: String,
}

/// Evaluates `MOBILE_CONTROLLED_SECURITY_TABLE` (pure zero-IO PDP).
pub fn evaluate_mobile_security(
    mode: MobileSecurityMode,
    action: MobileActionClass,
    package_class: SensitivePackageClass,
    is_remote_caller: bool,
    allow_remote_control: bool,
    human_confirmed: bool,
) -> MobileSecurityVerdict {
    let hard_deny_action_wipe = cmp::eq(action, MobileActionClass::DeviceAdminWipe);
    let hard_deny_package = logic::or3(
        cmp::eq(package_class, SensitivePackageClass::PaymentOrBanking),
        cmp::eq(package_class, SensitivePackageClass::LockscreenOrKeyguard),
        cmp::eq(package_class, SensitivePackageClass::FactoryResetOrAdmin),
    );
    let remote_blocked = logic::and(is_remote_caller, logic::not(allow_remote_control));
    let read_only_status = cmp::eq(action, MobileActionClass::ReadStatus);
    let pip_tracked_action = action.is_pip_tracked();

    let row = appsdk_table_engine::find_rule(MOBILE_CONTROLLED_SECURITY_TABLE, |r| {
        r.hard_deny_action_wipe
            .is_none_or(|v| cmp::eq(v, hard_deny_action_wipe))
            && r.hard_deny_package
                .is_none_or(|v| cmp::eq(v, hard_deny_package))
            && r.remote_blocked.is_none_or(|v| cmp::eq(v, remote_blocked))
            && r.package_class.is_none_or(|v| cmp::eq(v, package_class))
            && r.read_only_status
                .is_none_or(|v| cmp::eq(v, read_only_status))
            && r.pip_tracked_action
                .is_none_or(|v| cmp::eq(v, pip_tracked_action))
            && r.mode.is_none_or(|v| cmp::eq(v, mode))
            && r.human_confirmed.is_none_or(|v| cmp::eq(v, human_confirmed))
    });

    row.map_or_else(
        |code| MobileSecurityVerdict {
            decision: MobilePolicyDecision::Deny,
            allowed: false,
            requires_human: false,
            pip_indicator: false,
            package_class,
            reason: format!("mobile_security_table_error:{code}"),
        },
        |opt| {
            opt.map_or_else(
                || MobileSecurityVerdict {
                    decision: MobilePolicyDecision::Deny,
                    allowed: false,
                    requires_human: false,
                    pip_indicator: false,
                    package_class,
                    reason: "mobile_security_no_match".to_string(),
                },
                |rule| MobileSecurityVerdict {
                    decision: rule.decision,
                    allowed: rule.allowed,
                    requires_human: rule.requires_human,
                    pip_indicator: rule.pip_indicator,
                    package_class,
                    reason: mux::mux2_lazy(
                        hard_deny_package,
                        rule.reason,
                        |reason| format!("{reason}:{}", package_class.as_str()),
                        str::to_string,
                    ),
                },
            )
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VScreenConflictPolicyRow {
    pub conflict_state: VScreenConflictState,
    pub is_mutating: bool,
    pub decision: MobilePolicyDecision,
    pub conflict_paused: bool,
    pub should_proceed: bool,
    pub notify_user: bool,
    pub reason: &'static str,
}

// @table:decisions object=VScreenConflictPolicy module=mobile_device_op
pub const VSCREEN_CONFLICT_POLICY_TABLE: &[VScreenConflictPolicyRow] = &[
    VScreenConflictPolicyRow {
        conflict_state: VScreenConflictState::Clear,
        is_mutating: false,
        decision: MobilePolicyDecision::Allow,
        conflict_paused: false,
        should_proceed: true,
        notify_user: false,
        reason: "conflict_clear",
    },
    VScreenConflictPolicyRow {
        conflict_state: VScreenConflictState::Clear,
        is_mutating: true,
        decision: MobilePolicyDecision::Allow,
        conflict_paused: false,
        should_proceed: true,
        notify_user: false,
        reason: "conflict_clear",
    },
    VScreenConflictPolicyRow {
        conflict_state: VScreenConflictState::Display0SamePackage,
        is_mutating: false,
        decision: MobilePolicyDecision::Allow,
        conflict_paused: false,
        should_proceed: true,
        notify_user: false,
        reason: "display0_conflict_readonly_allowed",
    },
    VScreenConflictPolicyRow {
        conflict_state: VScreenConflictState::Display0SamePackage,
        is_mutating: true,
        decision: MobilePolicyDecision::PauseNotify,
        conflict_paused: true,
        should_proceed: false,
        notify_user: true,
        reason: "display0_same_package_conflict",
    },
    VScreenConflictPolicyRow {
        conflict_state: VScreenConflictState::UserTakeoverActive,
        is_mutating: false,
        decision: MobilePolicyDecision::Allow,
        conflict_paused: false,
        should_proceed: true,
        notify_user: false,
        reason: "user_takeover_readonly_allowed",
    },
    VScreenConflictPolicyRow {
        conflict_state: VScreenConflictState::UserTakeoverActive,
        is_mutating: true,
        decision: MobilePolicyDecision::PauseNotify,
        conflict_paused: true,
        should_proceed: false,
        notify_user: true,
        reason: "user_takeover_active",
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VScreenConflictVerdict {
    pub decision: MobilePolicyDecision,
    pub conflict_paused: bool,
    pub should_proceed: bool,
    pub notify_user: bool,
    pub reason: String,
}

// Flags: [user_takeover_active, same_package]
// @table:decisions object=VScreenConflictStateDetect module=mobile_device_op
const VSCREEN_CONFLICT_DETECT_TABLE: &[FlagRow<VScreenConflictState, 2>] = &[
    FlagRow { when: [IS, ANY], out: VScreenConflictState::UserTakeoverActive },
    FlagRow { when: [NOT, IS], out: VScreenConflictState::Display0SamePackage },
    FlagRow { when: [NOT, NOT], out: VScreenConflictState::Clear },
];

/// Derives `VScreenConflictState` from Display 0 foreground package, target package, and takeover flag.
pub fn detect_vscreen_conflict_state(
    display0_package: Option<&str>,
    target_package: Option<&str>,
    user_takeover_active: bool,
) -> VScreenConflictState {
    let d0 = display0_package.map(str::trim).unwrap_or("");
    let target = target_package.map(str::trim).unwrap_or("");
    let same_package = logic::and3(
        logic::not(d0.is_empty()),
        logic::not(target.is_empty()),
        d0.eq_ignore_ascii_case(target),
    );
    FlagRowPolicy {
        rules: VSCREEN_CONFLICT_DETECT_TABLE,
    }
    .decide([user_takeover_active, same_package])
    .expect("VSCREEN_CONFLICT_DETECT_TABLE must be exhaustive and disjoint")
}

/// Evaluates `VSCREEN_CONFLICT_POLICY_TABLE` (pure zero-IO PDP).
pub fn evaluate_vscreen_conflict(
    conflict_state: VScreenConflictState,
    action: MobileActionClass,
) -> VScreenConflictVerdict {
    let is_mutating = action.is_mutating_display();
    let row = appsdk_table_engine::find_rule(VSCREEN_CONFLICT_POLICY_TABLE, |r| {
        logic::and(cmp::eq(r.conflict_state, conflict_state), cmp::eq(r.is_mutating, is_mutating))
    });
    row.map_or_else(
        |code| VScreenConflictVerdict {
            decision: MobilePolicyDecision::PauseNotify,
            conflict_paused: true,
            should_proceed: false,
            notify_user: true,
            reason: format!("vscreen_conflict_table_error:{code}"),
        },
        |opt| {
            opt.map_or_else(
                || VScreenConflictVerdict {
                    decision: MobilePolicyDecision::PauseNotify,
                    conflict_paused: true,
                    should_proceed: false,
                    notify_user: true,
                    reason: "vscreen_conflict_no_match".to_string(),
                },
                |rule| VScreenConflictVerdict {
                    decision: rule.decision,
                    conflict_paused: rule.conflict_paused,
                    should_proceed: rule.should_proceed,
                    notify_user: rule.notify_user,
                    reason: rule.reason.to_string(),
                },
            )
        },
    )
}

/// Request descriptor for `vscreen_request_json` (loopback `127.0.0.1:10087` or remote peer).
pub struct VScreenHttpRequest<'a> {
    pub base_url: &'a str,
    pub method: reqwest::Method,
    pub path: &'a str,
    pub token: Option<&'a str>,
    pub cluster_secret: Option<&'a str>,
    pub bearer_token: Option<&'a str>,
    pub source_node_id: Option<&'a str>,
    pub body: Option<&'a Value>,
    pub timeout_ms: u64,
}

fn sanitize_header_value(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|s| logic::and(logic::not(s.is_empty()), logic::not(s.contains(['\r', '\n']))))
}

/// Builds the full URL after validating scheme and path boundaries (Fail-Closed).
pub fn build_vscreen_url(base_url: &str, path: &str) -> Result<String, String> {
    let base = base_url.trim().trim_end_matches('/');
    let valid_scheme = logic::or(base.starts_with("http://"), base.starts_with("https://"));
    valid_scheme
        .then_some(())
        .ok_or_else(|| format!("vscreen base_url must use http:// or https://: {base}"))?;
    logic::not(base.contains(['\r', '\n', ' ']))
        .then_some(())
        .ok_or_else(|| "vscreen base_url contains invalid control characters".to_string())?;
    path.starts_with('/')
        .then_some(())
        .ok_or_else(|| format!("vscreen path must start with '/': {path}"))?;
    Ok(format!("{base}{path}"))
}

/// Stateless JSON HTTP helper targeting local `http://127.0.0.1:10087/vscreen/...`
/// (with `X-HA-VScreen-Token`) or remote peer `<peer>/api/vscreen/...`
/// (with `X-HA-Cluster-Secret`).
pub async fn vscreen_request_json(
    client: &reqwest::Client,
    req: &VScreenHttpRequest<'_>,
) -> Result<(u16, Value), String> {
    let url = build_vscreen_url(req.base_url, req.path)?;
    let timeout_ms = mux::mux2(
        cmp::eq(req.timeout_ms, 0),
        VSCREEN_DEFAULT_TIMEOUT_MS,
        req.timeout_ms.clamp(500, 60_000),
    );
    let headers = [
        (VSCREEN_HEADER_TOKEN, sanitize_header_value(req.token)),
        (
            VSCREEN_HEADER_CLUSTER_SECRET,
            sanitize_header_value(req.cluster_secret),
        ),
        ("X-HA-Node-Id", sanitize_header_value(req.source_node_id)),
    ];
    let builder = headers.into_iter().fold(
        client
            .request(req.method.clone(), &url)
            .timeout(Duration::from_millis(timeout_ms)),
        |b, (name, opt_val)| opt_val.into_iter().fold(b, |b, v| b.header(name, v)),
    );
    let builder = sanitize_header_value(req.bearer_token)
        .into_iter()
        .fold(builder, |b, tok| b.bearer_auth(tok));
    let builder = req
        .body
        .into_iter()
        .fold(builder, |b, body| b.json(body));

    let resp = builder
        .send()
        .await
        .map_err(|e| format!("vscreen request failed ({url}): {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("vscreen response read failed ({url}): {e}"))?;
    let parsed = mux::mux2_lazy(
        text.trim().is_empty(),
        (status, text.as_str()),
        |(st, _)| json!({ "ok": (200..300).contains(&st) }),
        |(_, t)| {
            serde_json::from_str::<Value>(t)
                .unwrap_or_else(|_| json!({ "ok": false, "error": t.trim() }))
        },
    );
    Ok((status, parsed))
}

pub const ANDROID_BRIDGE_DEFAULT_LOOPBACK_URL: &str = "http://127.0.0.1:10088";
pub const ANDROID_BRIDGE_TOKEN_FILENAME: &str = "android-bridge-token";
pub const ANDROID_BRIDGE_TOKEN_HEADER: &str = "X-HA-Android-Bridge-Token";

// @table:protocols object=A11yActionClass module=mobile_device_op dir=lookup
pub const A11Y_ACTION_CLASS_TABLE: &[(&str, MobileActionClass)] = &[
    ("observe_tree", MobileActionClass::ObserveTree),
    ("find_elements", MobileActionClass::ObserveTree),
    ("extract_text", MobileActionClass::ObserveTree),
    ("windows", MobileActionClass::ObserveTree),
    ("screenshot", MobileActionClass::ObserveScreenshot),
    ("launch_app", MobileActionClass::VScreenLaunch),
    ("click", MobileActionClass::VScreenAct),
    ("long_click", MobileActionClass::VScreenAct),
    ("double_click", MobileActionClass::VScreenAct),
    ("swipe", MobileActionClass::VScreenAct),
    ("pinch", MobileActionClass::VScreenAct),
    ("set_text", MobileActionClass::VScreenAct),
    ("global_action", MobileActionClass::VScreenAct),
    ("wait_for_package", MobileActionClass::VScreenAct),
];

/// Classifies an Accessibility action through `A11Y_ACTION_CLASS_TABLE` (Fail-Closed).
pub fn classify_a11y_action(action: &str) -> Result<MobileActionClass, String> {
    let key = action.trim().to_ascii_lowercase();
    logic::not(key.is_empty())
        .then_some(())
        .ok_or_else(|| "a11y action must not be empty".to_string())?;
    lut::lookup_value(A11Y_ACTION_CLASS_TABLE, &key.as_str())
        .map_err(|code| format!("a11y action table error: {code}"))?
        .ok_or_else(|| format!("unsupported a11y action: {key}"))
}

// @table:protocols id=mobile_device_op.a11y_global_action_aliases direction=req_in protocol=a11y_global_action_alias
pub const A11Y_GLOBAL_ACTION_ALIAS_TABLE: &[(&str, &str)] = &[
    ("back", "back"),
    ("keycode_back", "back"),
    ("4", "back"),
    ("home", "home"),
    ("keycode_home", "home"),
    ("3", "home"),
    ("recents", "recents"),
    ("app_switch", "recents"),
    ("keycode_app_switch", "recents"),
    ("187", "recents"),
    ("notifications", "notifications"),
    ("quick_settings", "quick_settings"),
    ("power_dialog", "power_dialog"),
    ("power", "power_dialog"),
    ("keycode_power", "power_dialog"),
    ("26", "power_dialog"),
    ("lock_screen", "lock_screen"),
    ("sleep", "lock_screen"),
    ("keycode_sleep", "lock_screen"),
    ("223", "lock_screen"),
    ("take_screenshot", "take_screenshot"),
    ("volume_up", "volume_up"),
    ("keycode_volume_up", "volume_up"),
    ("24", "volume_up"),
    ("volume_down", "volume_down"),
    ("keycode_volume_down", "volume_down"),
    ("25", "volume_down"),
    ("menu", "menu"),
    ("keycode_menu", "menu"),
    ("82", "menu"),
];

/// Resolves a global-action alias or Android keycode strictly via `A11Y_GLOBAL_ACTION_ALIAS_TABLE` (Fail-Closed).
pub fn resolve_a11y_global_action_alias(raw: &str) -> Result<&'static str, String> {
    let key = raw.trim().to_ascii_lowercase();
    logic::not(key.is_empty())
        .then_some(())
        .ok_or_else(|| "global action alias must not be empty".to_string())?;
    lut::lookup_value(A11Y_GLOBAL_ACTION_ALIAS_TABLE, &key.as_str())
        .map_err(|code| format!("global action alias table error: {code}"))?
        .ok_or_else(|| format!("unsupported globalAction/keycode: {key}"))
}

/// Resolves a JSON string or integer keycode through `A11Y_GLOBAL_ACTION_ALIAS_TABLE`.
pub fn resolve_a11y_global_action_value(raw: &Value) -> Result<&'static str, String> {
    let text = raw
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| raw.as_str().map(str::to_string))
        .ok_or_else(|| "globalAction/keycode must be string or non-negative integer".to_string())?;
    resolve_a11y_global_action_alias(&text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionParamBoundsRow {
    pub action: &'static str,
    pub param: &'static str,
    pub default_value: u64,
    pub min_value: u64,
    pub max_value: u64,
}

// @table:config id=mobile_device_op.a11y_action_defaults
pub const A11Y_ACTION_DEFAULTS_TABLE: &[ActionParamBoundsRow] = &[
    ActionParamBoundsRow { action: "observe_tree", param: "maxNodes", default_value: 250, min_value: 10, max_value: 600 },
    ActionParamBoundsRow { action: "find_elements", param: "maxResults", default_value: 50, min_value: 1, max_value: 200 },
    ActionParamBoundsRow { action: "extract_text", param: "maxChars", default_value: 16_000, min_value: 200, max_value: 64_000 },
    ActionParamBoundsRow { action: "screenshot", param: "maxWidth", default_value: 720, min_value: 240, max_value: 1_440 },
    ActionParamBoundsRow { action: "screenshot", param: "quality", default_value: 75, min_value: 30, max_value: 95 },
    ActionParamBoundsRow { action: "swipe", param: "durationMs", default_value: 300, min_value: 50, max_value: 5_000 },
    ActionParamBoundsRow { action: "pinch", param: "durationMs", default_value: 400, min_value: 100, max_value: 3_000 },
    ActionParamBoundsRow { action: "wait_for_package", param: "timeoutMs", default_value: 8_000, min_value: 200, max_value: 30_000 },
    ActionParamBoundsRow { action: "wait_for_package", param: "pollIntervalMs", default_value: 150, min_value: 50, max_value: 2_000 },
];

// @table:config id=mobile_device_op.vscreen_action_defaults
pub const VSCREEN_ACTION_DEFAULTS_TABLE: &[ActionParamBoundsRow] = &[
    ActionParamBoundsRow { action: "launch", param: "settleDelayMs", default_value: 700, min_value: 0, max_value: 10_000 },
    ActionParamBoundsRow { action: "observe", param: "maxNodes", default_value: 400, min_value: 10, max_value: 600 },
    ActionParamBoundsRow { action: "observe", param: "maxWidth", default_value: 720, min_value: 160, max_value: 1_440 },
    ActionParamBoundsRow { action: "observe", param: "quality", default_value: 75, min_value: 20, max_value: 95 },
    ActionParamBoundsRow { action: "swipe", param: "durationMs", default_value: 300, min_value: 50, max_value: 5_000 },
];

/// Looks up and clamps a parameter using an `ActionParamBoundsRow` table (Fail-Closed on negative numbers).
pub fn resolve_clamped_param_from_table(
    table: &[ActionParamBoundsRow],
    action: &str,
    param: &str,
    raw: Option<&Value>,
) -> Result<u64, String> {
    let row = appsdk_table_engine::find_rule(table, |r| {
        logic::and(cmp::eq(r.action, action), cmp::eq(r.param, param))
    })
    .map_err(|code| format!("action defaults table error: {code}"))?
    .ok_or_else(|| format!("missing defaults row for ({action}, {param})"))?;
    let present = raw.filter(|v| logic::not(v.is_null()));
    present.map_or(Ok(row.default_value), |v| {
        v.as_u64()
            .map(|n| arith::clamp_u64(n, row.min_value, row.max_value))
            .ok_or_else(|| format!("invalid non-negative integer for {action}.{param}"))
    })
}

/// Returns normalized `(action, params)` defaults for a VScreen request before dispatching to port 10087.
pub fn normalize_vscreen_action_params(
    action: MobileActionClass,
    body: &Value,
) -> Result<Value, String> {
    let mut out = body.clone();
    let is_launch = cmp::eq(action, MobileActionClass::VScreenLaunch);
    let is_observe = logic::or(
        cmp::eq(action, MobileActionClass::ObserveTree),
        cmp::eq(action, MobileActionClass::ObserveScreenshot),
    );
    let is_swipe = logic::and(
        cmp::eq(action, MobileActionClass::VScreenAct),
        body.get("action")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("swipe")),
    );
    let apply_obj = |v: &mut Value, k: &str, val: u64| {
        v.as_object_mut().into_iter().for_each(|obj| {
            obj.insert(k.to_string(), json!(val));
        });
    };
    is_launch
        .then(|| {
            resolve_clamped_param_from_table(
                VSCREEN_ACTION_DEFAULTS_TABLE,
                "launch",
                "settleDelayMs",
                out.get("settleDelayMs"),
            )
            .map(|v| apply_obj(&mut out, "settleDelayMs", v))
        })
        .transpose()?;
    is_observe
        .then(|| {
            let max_nodes = resolve_clamped_param_from_table(
                VSCREEN_ACTION_DEFAULTS_TABLE,
                "observe",
                "maxNodes",
                out.get("maxNodes"),
            )?;
            let max_width = resolve_clamped_param_from_table(
                VSCREEN_ACTION_DEFAULTS_TABLE,
                "observe",
                "maxWidth",
                out.get("maxWidth"),
            )?;
            let quality = resolve_clamped_param_from_table(
                VSCREEN_ACTION_DEFAULTS_TABLE,
                "observe",
                "quality",
                out.get("quality"),
            )?;
            apply_obj(&mut out, "maxNodes", max_nodes);
            apply_obj(&mut out, "maxWidth", max_width);
            apply_obj(&mut out, "quality", quality);
            Ok::<(), String>(())
        })
        .transpose()?;
    is_swipe
        .then(|| {
            let args_dur = out.get("args").and_then(|a| a.get("durationMs"));
            let dur = resolve_clamped_param_from_table(
                VSCREEN_ACTION_DEFAULTS_TABLE,
                "swipe",
                "durationMs",
                args_dur,
            )?;
            out.as_object_mut()
                .and_then(|o| o.get_mut("args"))
                .and_then(Value::as_object_mut)
                .into_iter()
                .for_each(|args| {
                    args.insert("durationMs".to_string(), json!(dur));
                });
            Ok::<(), String>(())
        })
        .transpose()?;
    Ok(out)
}

/// Normalizes an Accessibility action payload against `A11Y_ACTION_DEFAULTS_TABLE` and
/// `A11Y_GLOBAL_ACTION_ALIAS_TABLE` (Fail-Closed on negative numbers or unknown globalAction).
pub fn normalize_a11y_action_params(raw_action: &str, body: &Value) -> Result<Value, String> {
    let action_key = raw_action.trim().to_ascii_lowercase();
    let mut out = body.clone();
    let apply_table_params = |target: &mut Value, act: &str| -> Result<(), String> {
        A11Y_ACTION_DEFAULTS_TABLE
            .iter()
            .filter(|r| cmp::eq(r.action, act))
            .try_for_each(|row| {
                let val = resolve_clamped_param_from_table(
                    A11Y_ACTION_DEFAULTS_TABLE,
                    act,
                    row.param,
                    target.get(row.param),
                )?;
                target.as_object_mut().into_iter().for_each(|obj| {
                    obj.insert(row.param.to_string(), json!(val));
                });
                Ok(())
            })
    };
    apply_table_params(&mut out, &action_key)?;
    let is_global = cmp::eq(action_key.as_str(), "global_action");
    is_global
        .then(|| {
            let key_val = out
                .get("globalAction")
                .or_else(|| out.get("key"))
                .or_else(|| out.get("keycode"))
                .ok_or_else(|| "globalAction is required".to_string())?;
            let canonical = resolve_a11y_global_action_value(key_val)?;
            out.as_object_mut().into_iter().for_each(|obj| {
                obj.insert("globalAction".to_string(), json!(canonical));
            });
            Ok::<(), String>(())
        })
        .transpose()?;
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AndroidSearchEngineRow {
    pub engine: &'static str,
    pub display_name: &'static str,
    pub url_template: &'static str,
}

// @table:config object=AndroidSearchEngine module=mobile_device_op
pub const ANDROID_SEARCH_ENGINE_TABLE: &[AndroidSearchEngineRow] = &[
    AndroidSearchEngineRow { engine: "bing", display_name: "Bing", url_template: "https://www.bing.com/search?q={q}" },
    AndroidSearchEngineRow { engine: "duckduckgo", display_name: "DuckDuckGo", url_template: "https://duckduckgo.com/?q={q}" },
    AndroidSearchEngineRow { engine: "baidu", display_name: "Baidu", url_template: "https://www.baidu.com/s?wd={q}" },
    AndroidSearchEngineRow { engine: "google", display_name: "Google", url_template: "https://www.google.com/search?q={q}" },
];

/// Resolves an Android on-device WebView search engine preset (defaults to `bing`).
pub fn resolve_android_search_engine(engine: Option<&str>) -> Result<(&'static str, &'static str), String> {
    let key = parse_gate::first_non_empty_or(&[engine], "bing").to_ascii_lowercase();
    appsdk_table_engine::find_rule(ANDROID_SEARCH_ENGINE_TABLE, |r| cmp::eq(r.engine, key.as_str()))
        .map_err(|code| format!("search engine table error: {code}"))?
        .map(|row| (row.engine, row.url_template))
        .ok_or_else(|| format!("unsupported search engine '{key}'; use bing|duckduckgo|baidu|google"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_package_classification_covers_required_packages_and_extras() {
        let cases = [
            ("com.eg.android.AlipayGphone", None, SensitivePackageClass::PaymentOrBanking),
            ("com.tencent.mm", Some(".plugin.wallet"), SensitivePackageClass::PaymentOrBanking),
            ("com.tencent.mm", Some("com.tencent.mm/.plugin.wallet.ui.WalletUI"), SensitivePackageClass::PaymentOrBanking),
            ("com.tencent.mm", Some(".ui.LauncherUI"), SensitivePackageClass::Standard),
            ("com.google.android.apps.walletnfcrel", None, SensitivePackageClass::PaymentOrBanking),
            ("com.example.mybank.app", None, SensitivePackageClass::PaymentOrBanking),
            ("com.android.systemui.keyguard", None, SensitivePackageClass::LockscreenOrKeyguard),
            ("com.android.systemui", Some(".keyguard"), SensitivePackageClass::LockscreenOrKeyguard),
            ("com.android.systemui", None, SensitivePackageClass::Standard),
            ("com.android.settings", Some(".Settings$FactoryResetActivity"), SensitivePackageClass::FactoryResetOrAdmin),
            ("com.android.settings", None, SensitivePackageClass::Standard),
            ("com.android.permissioncontroller", None, SensitivePackageClass::OtpOrPermissionDialog),
            ("com.google.android.permissioncontroller", Some(".GrantPermissionsActivity"), SensitivePackageClass::OtpOrPermissionDialog),
            ("com.example.smsverify.app", None, SensitivePackageClass::OtpOrPermissionDialog),
            ("com.android.chrome", None, SensitivePackageClass::Standard),
            ("com.example.calculator", None, SensitivePackageClass::Standard),
        ];
        for (pkg, act, expected) in cases {
            assert_eq!(
                classify_sensitive_package(Some(pkg), act, &[]),
                expected,
                "pkg={pkg} act={act:?}"
            );
        }

        let extras = vec!["com.corp.internal.payroll".to_string()];
        assert_eq!(
            classify_sensitive_package(Some("com.corp.internal.payroll"), None, &extras),
            SensitivePackageClass::PaymentOrBanking
        );
        assert_eq!(
            classify_sensitive_package(Some("com.corp.internal.payroll.ui"), None, &extras),
            SensitivePackageClass::PaymentOrBanking
        );
    }

    #[test]
    fn sensitive_package_table_is_conflict_free_across_all_16_flags() {
        for hf in [false, true] {
            for hl in [false, true] {
                for hp in [false, true] {
                    for ho in [false, true] {
                        let count = [hf, hl, hp, ho].into_iter().filter(|b| *b).count();
                        let res = appsdk_table_engine::find_rule(
                            MOBILE_SENSITIVE_PACKAGE_TABLE,
                            |r| {
                                r.hit_factory_reset == hf
                                    && r.hit_lockscreen == hl
                                    && r.hit_payment == hp
                                    && r.hit_otp_or_perm == ho
                            },
                        );
                        if count <= 1 {
                            assert!(matches!(res, Ok(Some(_))), "expected unique row for ({hf},{hl},{hp},{ho}), got {res:?}");
                        } else {
                            assert!(matches!(res, Ok(None)));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn controlled_security_table_is_conflict_free_and_hard_denies_in_both_modes() {
        let modes = [
            MobileSecurityMode::DailyDriver,
            MobileSecurityMode::SpareUnattended,
        ];
        let actions = [
            MobileActionClass::ReadStatus,
            MobileActionClass::ObserveTree,
            MobileActionClass::ObserveScreenshot,
            MobileActionClass::VScreenCreate,
            MobileActionClass::VScreenLaunch,
            MobileActionClass::VScreenAct,
            MobileActionClass::VScreenDestroy,
            MobileActionClass::DeviceAdminWipe,
        ];
        let classes = [
            SensitivePackageClass::PaymentOrBanking,
            SensitivePackageClass::LockscreenOrKeyguard,
            SensitivePackageClass::FactoryResetOrAdmin,
            SensitivePackageClass::OtpOrPermissionDialog,
            SensitivePackageClass::Standard,
        ];

        for mode in modes {
            for action in actions {
                for cls in classes {
                    for is_remote in [false, true] {
                        for allow_remote in [false, true] {
                            for confirmed in [false, true] {
                                let hard_deny_wipe =
                                    matches!(action, MobileActionClass::DeviceAdminWipe);
                                let hard_deny_pkg = matches!(
                                    cls,
                                    SensitivePackageClass::PaymentOrBanking
                                        | SensitivePackageClass::LockscreenOrKeyguard
                                        | SensitivePackageClass::FactoryResetOrAdmin
                                );
                                let remote_blocked = is_remote && !allow_remote;
                                let read_only_status =
                                    matches!(action, MobileActionClass::ReadStatus);
                                let pip_tracked = action.is_pip_tracked();
                                let res = appsdk_table_engine::find_rule(
                                    MOBILE_CONTROLLED_SECURITY_TABLE,
                                    |r| {
                                        r.hard_deny_action_wipe
                                            .is_none_or(|v| v == hard_deny_wipe)
                                            && r.hard_deny_package
                                                .is_none_or(|v| v == hard_deny_pkg)
                                            && r.remote_blocked.is_none_or(|v| v == remote_blocked)
                                            && r.package_class.is_none_or(|v| v == cls)
                                            && r.read_only_status
                                                .is_none_or(|v| v == read_only_status)
                                            && r.pip_tracked_action
                                                .is_none_or(|v| v == pip_tracked)
                                            && r.mode.is_none_or(|v| v == mode)
                                            && r.human_confirmed.is_none_or(|v| v == confirmed)
                                    },
                                );
                                assert!(
                                    matches!(res, Ok(Some(_))),
                                    "expected unique rule for ({mode:?},{action:?},{cls:?},remote={is_remote},allow={allow_remote},confirmed={confirmed}), got {res:?}"
                                );

                                let verdict = evaluate_mobile_security(
                                    mode,
                                    action,
                                    cls,
                                    is_remote,
                                    allow_remote,
                                    confirmed,
                                );
                                if hard_deny_wipe || hard_deny_pkg {
                                    assert_eq!(verdict.decision, MobilePolicyDecision::Deny);
                                    assert!(!verdict.allowed);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn controlled_security_mode_semantics_match_spec() {
        // DailyDriver standard launch -> AllowWithPip
        let d = evaluate_mobile_security(
            MobileSecurityMode::DailyDriver,
            MobileActionClass::VScreenLaunch,
            SensitivePackageClass::Standard,
            true,
            true,
            false,
        );
        assert_eq!(d.decision, MobilePolicyDecision::AllowWithPip);
        assert!(d.allowed && d.pip_indicator);

        // SpareUnattended standard launch -> Allow unattended
        let s = evaluate_mobile_security(
            MobileSecurityMode::SpareUnattended,
            MobileActionClass::VScreenLaunch,
            SensitivePackageClass::Standard,
            true,
            true,
            false,
        );
        assert_eq!(s.decision, MobilePolicyDecision::Allow);
        assert!(s.allowed && !s.pip_indicator);

        // OTP/permission without confirm pauses in both modes
        let otp_d = evaluate_mobile_security(
            MobileSecurityMode::DailyDriver,
            MobileActionClass::VScreenAct,
            SensitivePackageClass::OtpOrPermissionDialog,
            false,
            true,
            false,
        );
        assert_eq!(otp_d.decision, MobilePolicyDecision::PauseHitl);
        assert!(!otp_d.allowed && otp_d.requires_human);

        let otp_s = evaluate_mobile_security(
            MobileSecurityMode::SpareUnattended,
            MobileActionClass::VScreenAct,
            SensitivePackageClass::OtpOrPermissionDialog,
            true,
            true,
            false,
        );
        assert_eq!(otp_s.decision, MobilePolicyDecision::PauseNotify);
        assert!(!otp_s.allowed && otp_s.requires_human);

        // Remote disabled blocks inbound remote caller but allows local
        let blocked = evaluate_mobile_security(
            MobileSecurityMode::SpareUnattended,
            MobileActionClass::ObserveTree,
            SensitivePackageClass::Standard,
            true,
            false,
            false,
        );
        assert_eq!(blocked.decision, MobilePolicyDecision::Deny);
        assert_eq!(blocked.reason, "remote_control_disabled");
    }

    #[test]
    fn vscreen_conflict_table_is_conflict_free_and_pauses_mutating_ops() {
        for state in [
            VScreenConflictState::Clear,
            VScreenConflictState::Display0SamePackage,
            VScreenConflictState::UserTakeoverActive,
        ] {
            for is_mutating in [false, true] {
                let res = appsdk_table_engine::find_rule(VSCREEN_CONFLICT_POLICY_TABLE, |r| {
                    r.conflict_state == state && r.is_mutating == is_mutating
                });
                assert!(matches!(res, Ok(Some(_))), "expected unique row for ({state:?},{is_mutating})");
            }
        }

        assert_eq!(
            detect_vscreen_conflict_state(Some("com.android.chrome"), Some("com.android.chrome"), false),
            VScreenConflictState::Display0SamePackage
        );
        assert_eq!(
            detect_vscreen_conflict_state(Some("com.android.chrome"), Some("com.android.settings"), true),
            VScreenConflictState::UserTakeoverActive
        );
        assert_eq!(
            detect_vscreen_conflict_state(Some("com.android.chrome"), Some("com.android.settings"), false),
            VScreenConflictState::Clear
        );

        let paused = evaluate_vscreen_conflict(
            VScreenConflictState::Display0SamePackage,
            MobileActionClass::VScreenAct,
        );
        assert!(paused.conflict_paused && !paused.should_proceed && paused.notify_user);

        let ro_ok = evaluate_vscreen_conflict(
            VScreenConflictState::Display0SamePackage,
            MobileActionClass::ObserveTree,
        );
        assert!(!ro_ok.conflict_paused && ro_ok.should_proceed);
    }

    #[test]
    fn config_validation_and_url_builder_and_serde() {
        let cfg = MobileDeviceSecurityConfig::default();
        assert_eq!(cfg.security_mode, MobileSecurityMode::DailyDriver);
        assert!(cfg.allow_remote_control);
        let json = serde_json::to_value(&cfg).expect("serialize");
        assert_eq!(json["securityMode"], "daily_driver");
        assert_eq!(json["preferredChannel"], "auto");
        assert_eq!(json["allowRemoteControl"], true);

        let valid = validate_mobile_device_security_config(&MobileDeviceSecurityConfig {
            extra_blocked_packages: vec![
                " com.example.bank ".to_string(),
                "com.example.bank".to_string(),
            ],
            ..Default::default()
        })
        .expect("valid");
        assert_eq!(valid.extra_blocked_packages, vec!["com.example.bank"]);
        assert!(validate_mobile_device_security_config(&MobileDeviceSecurityConfig {
            extra_blocked_packages: vec!["bad pkg".to_string()],
            ..Default::default()
        })
        .is_err());

        assert_eq!(
            build_vscreen_url("http://127.0.0.1:10087/", "/vscreen/health").unwrap(),
            "http://127.0.0.1:10087/vscreen/health"
        );
        assert!(build_vscreen_url("ftp://127.0.0.1:10087", "/vscreen/health").is_err());
        assert!(build_vscreen_url("http://127.0.0.1:10087", "vscreen/health").is_err());
    }

    #[test]
    fn a11y_action_classification_and_search_engines_are_fail_closed() {
        assert_eq!(classify_a11y_action("observe_tree").unwrap(), MobileActionClass::ObserveTree);
        assert_eq!(classify_a11y_action("find_elements").unwrap(), MobileActionClass::ObserveTree);
        assert_eq!(classify_a11y_action("extract_text").unwrap(), MobileActionClass::ObserveTree);
        assert_eq!(classify_a11y_action("screenshot").unwrap(), MobileActionClass::ObserveScreenshot);
        assert_eq!(classify_a11y_action("launch_app").unwrap(), MobileActionClass::VScreenLaunch);
        assert_eq!(classify_a11y_action("click").unwrap(), MobileActionClass::VScreenAct);
        assert_eq!(classify_a11y_action("set_text").unwrap(), MobileActionClass::VScreenAct);
        assert_eq!(classify_a11y_action("global_action").unwrap(), MobileActionClass::VScreenAct);
        assert!(classify_a11y_action("rm_rf").is_err());
        assert!(classify_a11y_action("").is_err());

        assert_eq!(resolve_android_search_engine(None).unwrap().0, "bing");
        assert_eq!(resolve_android_search_engine(Some("duckduckgo")).unwrap().0, "duckduckgo");
        assert_eq!(resolve_android_search_engine(Some("BAIDU")).unwrap().0, "baidu");
        assert_eq!(resolve_android_search_engine(Some("google")).unwrap().0, "google");
        assert!(resolve_android_search_engine(Some("unknown_engine")).is_err());
    }

    #[test]
    fn a11y_global_action_aliases_and_action_defaults_are_table_driven_and_fail_closed() {
        assert_eq!(resolve_a11y_global_action_alias("app_switch").unwrap(), "recents");
        assert_eq!(resolve_a11y_global_action_alias("187").unwrap(), "recents");
        assert_eq!(resolve_a11y_global_action_alias("KEYCODE_HOME").unwrap(), "home");
        assert_eq!(resolve_a11y_global_action_alias("223").unwrap(), "lock_screen");
        assert!(resolve_a11y_global_action_alias("unknown_action").is_err());
        assert_eq!(resolve_a11y_global_action_value(&json!(26)).unwrap(), "power_dialog");
        assert!(resolve_a11y_global_action_value(&json!(-5)).is_err());

        let vs_obs = normalize_vscreen_action_params(
            MobileActionClass::ObserveScreenshot,
            &json!({ "displayId": 2, "maxWidth": 9999, "quality": 5 }),
        )
        .unwrap();
        assert_eq!(vs_obs["maxNodes"], 400);
        assert_eq!(vs_obs["maxWidth"], 1440);
        assert_eq!(vs_obs["quality"], 20);

        let vs_launch = normalize_vscreen_action_params(
            MobileActionClass::VScreenLaunch,
            &json!({ "displayId": 2, "packageName": "com.android.chrome" }),
        )
        .unwrap();
        assert_eq!(vs_launch["settleDelayMs"], 700);

        let vs_swipe = normalize_vscreen_action_params(
            MobileActionClass::VScreenAct,
            &json!({ "displayId": 2, "action": "swipe", "args": { "x": 10, "y": 20, "x2": 10, "y2": 200, "durationMs": 99999 } }),
        )
        .unwrap();
        assert_eq!(vs_swipe["args"]["durationMs"], 5000);

        assert!(normalize_vscreen_action_params(
            MobileActionClass::ObserveScreenshot,
            &json!({ "displayId": 2, "maxWidth": -10 }),
        )
        .is_err());

        let a11y_global = normalize_a11y_action_params(
            "global_action",
            &json!({ "action": "global_action", "globalAction": "app_switch" }),
        )
        .unwrap();
        assert_eq!(a11y_global["globalAction"], "recents");

        let a11y_wait = normalize_a11y_action_params(
            "wait_for_package",
            &json!({ "action": "wait_for_package", "packageName": "com.android.settings", "timeoutMs": 50000 }),
        )
        .unwrap();
        assert_eq!(a11y_wait["timeoutMs"], 30000);
        assert_eq!(a11y_wait["pollIntervalMs"], 150);

        assert!(normalize_a11y_action_params(
            "global_action",
            &json!({ "action": "global_action", "globalAction": "bogus" }),
        )
        .is_err());
    }
}
