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

/// Pure classifier for OpenWrt environment markers (`/etc/openwrt_release`, `/etc/os-release`, or `procd`).
pub fn is_openwrt_os_release(os_release_text: Option<&str>, has_openwrt_release_file: bool, has_procd: bool) -> bool {
    if has_openwrt_release_file || has_procd {
        return true;
    }
    if let Some(raw) = os_release_text {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("openwrt") || lower.contains("immortalwrt") || lower.contains("lede") {
            return true;
        }
    }
    false
}

/// Pure policy resolver:
/// - Linux (systemd/generic) and OpenWrt (procd) support silent OTA updates and automatic permission reconciliation.
/// - macOS (TCC) and Android (APK installer) require OS-enforced manual verification for permissions/installs.
pub fn resolve_platform_update_policy(
    os: &str,
    is_openwrt: bool,
    has_systemd: bool,
    is_root: bool,
) -> PlatformUpdatePolicy {
    let norm = os.trim().to_ascii_lowercase();
    match norm.as_str() {
        "macos" | "darwin" => PlatformUpdatePolicy {
            platform_family: "macos".into(),
            supports_silent_update: false,
            requires_manual_permission_verification: true,
            supports_auto_permission_grant: false,
            service_manager: "launchd".into(),
        },
        "android" => PlatformUpdatePolicy {
            platform_family: "android".into(),
            supports_silent_update: false,
            requires_manual_permission_verification: true,
            supports_auto_permission_grant: false,
            service_manager: "apk-ota".into(),
        },
        "openwrt" => PlatformUpdatePolicy {
            platform_family: "openwrt".into(),
            supports_silent_update: true,
            requires_manual_permission_verification: false,
            supports_auto_permission_grant: true,
            service_manager: "procd".into(),
        },
        "linux" => {
            if is_openwrt {
                PlatformUpdatePolicy {
                    platform_family: "openwrt".into(),
                    supports_silent_update: true,
                    requires_manual_permission_verification: false,
                    supports_auto_permission_grant: true,
                    service_manager: "procd".into(),
                }
            } else if has_systemd {
                PlatformUpdatePolicy {
                    platform_family: "linux-systemd".into(),
                    supports_silent_update: true,
                    requires_manual_permission_verification: false,
                    supports_auto_permission_grant: true,
                    service_manager: if is_root {
                        "systemd-system".into()
                    } else {
                        "systemd-user".into()
                    },
                }
            } else {
                PlatformUpdatePolicy {
                    platform_family: "linux-generic".into(),
                    supports_silent_update: true,
                    requires_manual_permission_verification: false,
                    supports_auto_permission_grant: true,
                    service_manager: "direct".into(),
                }
            }
        }
        "windows" => PlatformUpdatePolicy {
            platform_family: "windows".into(),
            supports_silent_update: true,
            requires_manual_permission_verification: false,
            supports_auto_permission_grant: true,
            service_manager: "schtasks".into(),
        },
        other => PlatformUpdatePolicy {
            platform_family: if other.is_empty() {
                "unknown".into()
            } else {
                other.to_string()
            },
            supports_silent_update: false,
            requires_manual_permission_verification: true,
            supports_auto_permission_grant: false,
            service_manager: "direct".into(),
        },
    }
}

/// Evaluates whether an update should be applied silently, skipped as up-to-date, or held for manual consent.
pub fn evaluate_ota_decision(
    current_version: &str,
    available_version: Option<&str>,
    mode: UpdateTriggerMode,
    force: bool,
    policy: &PlatformUpdatePolicy,
) -> OtaDecision {
    let cur = current_version.trim();
    let avail = available_version.map(str::trim).filter(|s| !s.is_empty());
    if !force {
        if let Some(av) = avail {
            if av == cur {
                return OtaDecision::SkipUpToDate;
            }
        }
    }
    match mode {
        UpdateTriggerMode::RemoteForce => {
            if force || policy.supports_silent_update {
                OtaDecision::ApplySilent
            } else {
                OtaDecision::RequiresManualConsent
            }
        }
        UpdateTriggerMode::ClientPull => {
            if force || policy.supports_silent_update {
                OtaDecision::ApplySilent
            } else {
                OtaDecision::RequiresManualConsent
            }
        }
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
}
