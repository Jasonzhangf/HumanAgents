//! Pure table-driven daemon permission catalog and activation plan.
//!
//! The runtime/service layer only probes OS facts and executes the returned
//! activation plan; all permission metadata, status fallback, restart-delta
//! policy, settings URLs and activation messages live in the tables below.

#[derive(Debug, Clone, Copy)]
pub struct DaemonPermissionSpec {
    pub id: &'static str,
    pub platform: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub required: bool,
    pub pending_status: &'static str,
    pub needs_restart_when_newly_granted: bool,
    pub reason: &'static str,
    pub action_hint: &'static str,
    pub settings_url: &'static str,
    pub can_activate: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct DaemonPermissionSignal {
    pub id: &'static str,
    pub granted: bool,
    pub in_process_granted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonPermissionPlanItem {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub required: bool,
    pub status: &'static str,
    pub needs_restart: bool,
    pub reason: &'static str,
    pub action_hint: &'static str,
    pub settings_url: Option<&'static str>,
    pub can_activate: bool,
}

// @table:decisions object=DaemonPermission module=daemon_permission_op
pub const DAEMON_PERMISSION_CATALOG_TABLE: &[DaemonPermissionSpec] = &[
    DaemonPermissionSpec {
        id: "full_disk_access",
        platform: "macos",
        name: "完全磁盘访问权限",
        category: "system_permission",
        required: true,
        pending_status: "needs_approval",
        needs_restart_when_newly_granted: true,
        reason: "后台守护进程读写项目目录、外接磁盘和配置文件时不再触发权限拦截。",
        action_hint: "点击「去激活」将同时打开「完全磁盘访问权限」与访达中的 HumanAgent 应用，将其拖入列表并开启开关后点击重启生效。",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
        can_activate: true,
    },
    DaemonPermissionSpec {
        id: "files_and_folders",
        platform: "macos",
        name: "桌面与文稿目录访问",
        category: "system_permission",
        required: true,
        pending_status: "needs_approval",
        needs_restart_when_newly_granted: true,
        reason: "允许任务读写桌面、文稿与工作区中的项目源码和文档。",
        action_hint: "点击「去激活」将直接触发系统目录授权弹窗并自动注册到「文件和文件夹」列表。",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
        can_activate: true,
    },
    DaemonPermissionSpec {
        id: "accessibility",
        platform: "macos",
        name: "辅助功能权限",
        category: "system_permission",
        required: false,
        pending_status: "needs_approval",
        needs_restart_when_newly_granted: true,
        reason: "用于桌面窗口控制、终端自动化与界面交互操作，提前开启避免执行中途中断。",
        action_hint: "点击「去激活」将自动把 HumanAgent 注册进「辅助功能」列表并弹出系统授权提示，勾选开关后自动变为已授权。",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        can_activate: true,
    },
    DaemonPermissionSpec {
        id: "automation",
        platform: "macos",
        name: "应用自动化控制",
        category: "system_permission",
        required: false,
        pending_status: "needs_approval",
        needs_restart_when_newly_granted: true,
        reason: "允许守护进程通过系统事件协同终端、访达或浏览器完成本地任务。",
        action_hint: "点击「去激活」将直接弹出系统自动化授权框并自动写入「自动化」列表，点击「允许」后自动变为已授权。",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation",
        can_activate: true,
    },
    DaemonPermissionSpec {
        id: "screen_recording",
        platform: "macos",
        name: "屏幕录制与截图权限",
        category: "system_permission",
        required: false,
        pending_status: "needs_approval",
        needs_restart_when_newly_granted: true,
        reason: "用于前端验收、界面截图取证与视觉排障。",
        action_hint: "点击「去激活」将自动把 HumanAgent 注册进「录屏与系统录音」列表并弹出系统提示，勾选后点击重启生效。",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        can_activate: true,
    },
    DaemonPermissionSpec {
        id: "files_and_folders",
        platform: "other",
        name: "本地工作区读写权限",
        category: "system_permission",
        required: true,
        pending_status: "needs_approval",
        needs_restart_when_newly_granted: false,
        reason: "允许守护进程读写当前用户主目录与项目工作区。",
        action_hint: "请确认运行守护进程的系统用户对工作区目录具备读写权限。",
        settings_url: "",
        can_activate: false,
    },
    DaemonPermissionSpec {
        id: "zterm_daemon",
        platform: "any",
        name: "跨机器通信通道（ZTerm）",
        category: "runtime_service",
        required: false,
        pending_status: "unavailable",
        needs_restart_when_newly_granted: false,
        reason: "用于多机心跳、底层状态同步与跨机器任务派发。",
        action_hint: "请确保本机已安装并登录 ZTerm Daemon（~/.zterm/daemon-runtime.json）。",
        settings_url: "",
        can_activate: false,
    },
    DaemonPermissionSpec {
        id: "rcc_provider",
        platform: "any",
        name: "模型服务配置（~/.rcc）",
        category: "runtime_service",
        required: true,
        pending_status: "unavailable",
        needs_restart_when_newly_granted: false,
        reason: "为后台 Agent 推理提供可用的模型路由配置。",
        action_hint: "请确认 ~/.rcc 已完成初始化配置。",
        settings_url: "",
        can_activate: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonPermissionActivationSpec {
    pub id: &'static str,
    pub tcc_request: &'static str,
    pub settings_url: &'static str,
    pub open_settings_always: bool,
    pub open_settings_if_not_already: bool,
    pub reveal_binary: bool,
    pub message_template: &'static str,
}

// @table:decisions object=DaemonPermissionActivation module=daemon_permission_op
pub const DAEMON_PERMISSION_ACTIVATION_TABLE: &[DaemonPermissionActivationSpec] = &[
    DaemonPermissionActivationSpec {
        id: "reveal_binary",
        tcc_request: "none",
        settings_url: "",
        open_settings_always: false,
        open_settings_if_not_already: false,
        reveal_binary: true,
        message_template: "已在访达中定位：{target}",
    },
    DaemonPermissionActivationSpec {
        id: "accessibility",
        tcc_request: "accessibility",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        open_settings_always: false,
        open_settings_if_not_already: true,
        reveal_binary: false,
        message_template: "已向 macOS 注册 HumanAgent 到「辅助功能」列表并触发系统授权提示，请开启开关（本面板将自动实时检测生效）。",
    },
    DaemonPermissionActivationSpec {
        id: "screen_recording",
        tcc_request: "screen_recording",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        open_settings_always: false,
        open_settings_if_not_already: true,
        reveal_binary: false,
        message_template: "已向 macOS 注册 HumanAgent 到「录屏与系统录音」列表并弹出系统提示；开启开关后点击「重启守护进程生效」。",
    },
    DaemonPermissionActivationSpec {
        id: "automation",
        tcc_request: "automation",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation",
        open_settings_always: true,
        open_settings_if_not_already: false,
        reveal_binary: false,
        message_template: "已触发 macOS「自动化」系统授权弹窗并打开设置页，请在弹窗中点击「允许」（本面板将自动实时检测生效）。",
    },
    DaemonPermissionActivationSpec {
        id: "files_and_folders",
        tcc_request: "none",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
        open_settings_always: true,
        open_settings_if_not_already: false,
        reveal_binary: false,
        message_template: "已打开 macOS「文件和文件夹」设置页，可按需为实际工作区所在目录开启权限（不再主动探测无关系统目录）。",
    },
    DaemonPermissionActivationSpec {
        id: "full_disk_access",
        tcc_request: "none",
        settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
        open_settings_always: true,
        open_settings_if_not_already: false,
        reveal_binary: true,
        message_template: "已打开「完全磁盘访问权限」并定位 {target}（苹果限制应用无法自动加入该项，请直接将 HumanAgent 拖入列表并开启开关，随后点击「重启守护进程生效」）。",
    },
];

fn platform_key(platform: &str) -> &'static str {
    if platform == "macos" {
        "macos"
    } else {
        "other"
    }
}

pub fn resolve_daemon_permission_spec(
    platform: &str,
    id: &str,
) -> Option<&'static DaemonPermissionSpec> {
    let platform_key = platform_key(platform);
    appsdk_table_engine::find_rule(DAEMON_PERMISSION_CATALOG_TABLE, |row| {
        row.id == id && (row.platform == platform_key || row.platform == "any")
    })
    .expect("DAEMON_PERMISSION_CATALOG_TABLE rules must be disjoint")
}

pub fn plan_daemon_permissions(
    platform: &str,
    signals: &[DaemonPermissionSignal],
) -> Vec<DaemonPermissionPlanItem> {
    let platform_key = platform_key(platform);
    DAEMON_PERMISSION_CATALOG_TABLE
        .iter()
        .filter(|row| row.platform == platform_key || row.platform == "any")
        .map(|row| {
            let signal = signals.iter().find(|signal| signal.id == row.id);
            let granted = signal.is_some_and(|signal| signal.granted);
            let in_process_granted = signal.is_some_and(|signal| signal.in_process_granted);
            DaemonPermissionPlanItem {
                id: row.id,
                name: row.name,
                category: row.category,
                required: row.required,
                status: if granted { "granted" } else { row.pending_status },
                needs_restart: row.needs_restart_when_newly_granted && granted && !in_process_granted,
                reason: row.reason,
                action_hint: row.action_hint,
                settings_url: (!row.settings_url.is_empty()).then_some(row.settings_url),
                can_activate: row.can_activate,
            }
        })
        .collect()
}

pub fn resolve_daemon_permission_activation(
    id: &str,
) -> Option<&'static DaemonPermissionActivationSpec> {
    appsdk_table_engine::find_rule(DAEMON_PERMISSION_ACTIVATION_TABLE, |row| row.id == id)
        .expect("DAEMON_PERMISSION_ACTIVATION_TABLE rules must be disjoint")
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonAutoPermissionDirSpec {
    pub subdir: &'static str,
    pub mode: u32,
}

// @table:decisions object=DaemonAutoPermissionDir module=daemon_permission_op
const DAEMON_AUTO_PERMISSION_DIR_TABLE: &[DaemonAutoPermissionDirSpec] = &[
    DaemonAutoPermissionDirSpec { subdir: "releases", mode: 0o755 },
    DaemonAutoPermissionDirSpec { subdir: "logs", mode: 0o755 },
    DaemonAutoPermissionDirSpec { subdir: "tasks", mode: 0o755 },
    DaemonAutoPermissionDirSpec { subdir: "workspace", mode: 0o755 },
    DaemonAutoPermissionDirSpec { subdir: "security", mode: 0o700 },
];

pub fn daemon_auto_permission_dirs() -> &'static [DaemonAutoPermissionDirSpec] {
    DAEMON_AUTO_PERMISSION_DIR_TABLE
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosForbiddenSigningIdentityRule {
    pub raw: &'static str,
}

// @table:decisions object=MacosSigningExplicitInput module=daemon_permission_op
const MACOS_FORBIDDEN_SIGNING_IDENTITIES_TABLE: &[MacosForbiddenSigningIdentityRule] = &[
    MacosForbiddenSigningIdentityRule { raw: "-" },
    MacosForbiddenSigningIdentityRule { raw: "adhoc" },
    MacosForbiddenSigningIdentityRule { raw: "ad-hoc" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosSigningIdentityTierRule {
    pub prefix: &'static str,
    pub priority: u8,
}

// @table:decisions object=MacosSigningIdentityPriority module=daemon_permission_op
const MACOS_SIGNING_IDENTITY_PRIORITY_TABLE: &[MacosSigningIdentityTierRule] = &[
    MacosSigningIdentityTierRule {
        prefix: "Developer ID Application:",
        priority: 1,
    },
    MacosSigningIdentityTierRule {
        prefix: "Apple Development:",
        priority: 2,
    },
    MacosSigningIdentityTierRule {
        prefix: "Mac Developer:",
        priority: 3,
    },
    MacosSigningIdentityTierRule {
        prefix: "Apple Distribution:",
        priority: 4,
    },
    MacosSigningIdentityTierRule {
        prefix: "",
        priority: 9,
    },
];

fn is_forbidden_signing_identity(candidate: &str) -> bool {
    let lower = candidate.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(MACOS_FORBIDDEN_SIGNING_IDENTITIES_TABLE, |row| {
        row.raw == lower
    })
    .expect("MACOS_FORBIDDEN_SIGNING_IDENTITIES_TABLE rules must be disjoint")
    .is_some()
}

fn score_signing_identity_label(label: &str) -> u8 {
    let specific = appsdk_table_engine::find_rule(MACOS_SIGNING_IDENTITY_PRIORITY_TABLE, |row| {
        !row.prefix.is_empty() && label.starts_with(row.prefix)
    })
    .expect("MACOS_SIGNING_IDENTITY_PRIORITY_TABLE rules must be disjoint");
    if let Some(row) = specific {
        return row.priority;
    }
    appsdk_table_engine::find_rule(MACOS_SIGNING_IDENTITY_PRIORITY_TABLE, |row| {
        row.prefix.is_empty()
    })
    .expect("MACOS_SIGNING_IDENTITY_PRIORITY_TABLE fallback must be unique")
    .map(|row| row.priority)
    .unwrap_or(9)
}

fn parse_security_identity_line(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.contains("CSSMERR_") || trimmed.contains("REVOKED") {
        return None;
    }
    let after_idx = trimmed.split_once(')')?.1.trim();
    let (sha1, rest) = after_idx.split_once(' ')?;
    if sha1.len() != 40 || !sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let q_start = rest.find('"')?;
    let q_end = rest[q_start + 1..].find('"')?;
    let label = rest[q_start + 1..q_start + 1 + q_end].trim();
    if label.is_empty() {
        return None;
    }
    Some((sha1, label))
}

/// Resolves a valid, non-ad-hoc macOS codesigning identity.
/// Rejects `-` / `adhoc` / `ad-hoc` explicitly and never falls back to ad-hoc.
pub fn resolve_macos_signing_identity(
    explicit: Option<&str>,
    security_find_identity_stdout: &str,
) -> Result<String, String> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        if is_forbidden_signing_identity(raw) {
            return Err(
                "严禁使用 ad-hoc（'-'）签名安装 HumanAgent，请使用有效的 Apple Development / Developer ID 证书。"
                    .to_string(),
            );
        }
        return Ok(raw.to_string());
    }

    let mut best: Option<(u8, String)> = None;
    for line in security_find_identity_stdout.lines() {
        let Some((sha1, label)) = parse_security_identity_line(line) else {
            continue;
        };
        let priority = score_signing_identity_label(label);
        if best.as_ref().is_none_or(|(best_p, _)| priority < *best_p) {
            best = Some((priority, sha1.to_ascii_uppercase()));
        }
    }

    best.map(|(_, sha1)| sha1).ok_or_else(|| {
        "未在 macOS 钥匙串中找到可用的非 ad-hoc 代码签名证书（请安装并解锁 Apple Development 或 Developer ID Application 证书，或设置 HUMANAGENT_MAC_SIGN_IDENTITY）。"
            .to_string()
    })
}

/// Verifies `codesign -dv --verbose=2` output is NOT ad-hoc signed.
pub fn validate_macos_codesign_verify_output(codesign_dv_output: &str) -> Result<(), String> {
    let lower = codesign_dv_output.to_ascii_lowercase();
    if lower.contains("signature=adhoc") {
        return Err(
            "校验失败：签名结果为 ad-hoc（Signature=adhoc），HumanAgent 严禁 ad-hoc 安装。".to_string(),
        );
    }
    if !lower.contains("authority=") {
        return Err(
            "校验失败：codesign -dv 输出缺少 Authority= 证书链，拒绝接受非证书签名。".to_string(),
        );
    }
    Ok(())
}

pub const MACOS_DAEMON_JIT_ENTITLEMENTS_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.cs.allow-jit</key>
  <true/>
  <key>com.apple.security.cs.allow-unsigned-executable-memory</key>
  <true/>
</dict>
</plist>
"#;

pub fn render_macos_daemon_jit_entitlements_plist() -> &'static str {
    MACOS_DAEMON_JIT_ENTITLEMENTS_PLIST
}

pub fn validate_macos_daemon_entitlements_output(entitlements_output: &str) -> Result<(), String> {
    let lower = entitlements_output.to_ascii_lowercase();
    if !lower.contains("com.apple.security.cs.allow-jit") {
        return Err(
            "校验失败：Hardened Runtime 守护进程缺少 com.apple.security.cs.allow-jit 权限，wasmtime JIT 将触发 SIGKILL (CODESIGNING Invalid Page)。".to_string(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_identity_policy_rejects_adhoc_and_ranks_apple_certs() {
        for bad in ["-", "adhoc", "ad-hoc", "ADHOC", " Ad-Hoc "] {
            let err = resolve_macos_signing_identity(Some(bad), "").unwrap_err();
            assert!(err.contains("ad-hoc"), "expected ad-hoc rejection for {bad}: {err}");
        }

        let sample = r#"
  1) 68A9727C718D0F91D0F1AB3BF580A9C98333CF21 "ZTerm Local Code Signing"
  2) 46132DEF70D4C4C52D3E1D983FD58EA1943402F6 "Apple Development: 2094423@qq.com (KP5U6FRSFY)"
     2 valid identities found
"#;
        assert_eq!(
            resolve_macos_signing_identity(None, sample).unwrap(),
            "46132DEF70D4C4C52D3E1D983FD58EA1943402F6"
        );

        let with_dev_id = format!(
            "{sample}\n  3) 1111111111111111111111111111111111111111 \"Developer ID Application: Example Corp (ABCDE12345)\""
        );
        assert_eq!(
            resolve_macos_signing_identity(None, &with_dev_id).unwrap(),
            "1111111111111111111111111111111111111111"
        );

        assert!(resolve_macos_signing_identity(None, "0 valid identities found").is_err());
        assert!(validate_macos_codesign_verify_output("Signature=adhoc\nTeamIdentifier=not set").is_err());
        assert!(validate_macos_codesign_verify_output(
            "Authority=Apple Development: 2094423@qq.com (KP5U6FRSFY)\nTeamIdentifier=7UH9F8D28A"
        )
        .is_ok());
        assert!(validate_macos_codesign_verify_output("Identifier=ai.humanagent.daemon").is_err());
    }

    #[test]
    fn daemon_jit_entitlements_plist_contains_and_validates_allow_jit() {
        let plist = render_macos_daemon_jit_entitlements_plist();
        assert!(plist.contains("com.apple.security.cs.allow-jit"));
        assert!(plist.contains("com.apple.security.cs.allow-unsigned-executable-memory"));
        assert!(validate_macos_daemon_entitlements_output(plist).is_ok());
        assert!(validate_macos_daemon_entitlements_output("").is_err());
        assert!(validate_macos_daemon_entitlements_output("<dict></dict>").is_err());
    }
}
