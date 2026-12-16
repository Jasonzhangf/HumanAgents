use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    Responses,
    Anthropic,
    #[serde(rename = "codex-responses")]
    CodexResponses,
    #[serde(rename = "openai-chat")]
    OpenAiChat,
}

impl ProviderProtocol {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_SPEC_TABLE, |r| {
            r.wire.eq_ignore_ascii_case(trimmed)
        })
        .expect("unambiguous provider protocol wire")
        .map(|r| r.protocol)
    }

    pub fn as_wire(self) -> &'static str {
        appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_SPEC_TABLE, |r| r.protocol == self)
            .expect("unambiguous provider protocol")
            .expect("registered provider protocol")
            .wire
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderProtocolWireSpec {
    pub wire: &'static str,
    pub protocol: ProviderProtocol,
}

// @table:protocols object=ProviderProtocolWireSpec module=provider
pub const PROVIDER_PROTOCOL_WIRE_SPEC_TABLE: &[ProviderProtocolWireSpec] = &[
    ProviderProtocolWireSpec {
        wire: "anthropic",
        protocol: ProviderProtocol::Anthropic,
    },
    ProviderProtocolWireSpec {
        wire: "responses",
        protocol: ProviderProtocol::Responses,
    },
    ProviderProtocolWireSpec {
        wire: "codex-responses",
        protocol: ProviderProtocol::CodexResponses,
    },
    ProviderProtocolWireSpec {
        wire: "openai-chat",
        protocol: ProviderProtocol::OpenAiChat,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    Turbo,
    ReAuto,
    WorkspaceWrite,
    ReadOnly,
    Unrestricted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedFlagRule {
    pub command: String,
    #[serde(default)]
    pub flags: Vec<String>,
    /// `"any"` blocks whenever command + any flag matches; `"protected_or_wildcard"` blocks when targeting a protected dir or wildcard (`*`, `.`, `..`).
    #[serde(default = "default_flag_scope")]
    pub scope: String,
    pub label: String,
    #[serde(default = "default_true_bool")]
    pub enabled: bool,
}

fn default_flag_scope() -> String {
    "any".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedCommandPattern {
    pub pattern: String,
    pub label: String,
    #[serde(default = "default_true_bool")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafetyGuardConfig {
    #[serde(default = "default_true_bool")]
    pub enabled: bool,
    /// Directories protected against bulk/recursive destructive shell commands (`rm -rf`, `mv`, `rmdir`).
    #[serde(default = "default_protected_dirs")]
    pub protected_dirs: Vec<String>,
    /// System and credential directories locked against direct file writes/edits (`write_file`/`edit_file`) and descendant deletions.
    #[serde(default = "default_write_locked_dirs")]
    pub write_locked_dirs: Vec<String>,
    /// Command + dangerous flag/subcommand combinations blocked by default.
    #[serde(default = "default_blocked_flag_rules")]
    pub blocked_flag_rules: Vec<BlockedFlagRule>,
    /// Regex command-combination patterns blocked by default.
    #[serde(default = "default_blocked_command_patterns")]
    pub blocked_command_patterns: Vec<BlockedCommandPattern>,
    /// Optional regex allowlist overrides explicitly permitted by the user.
    #[serde(default)]
    pub allowed_command_patterns: Vec<String>,
}

pub fn default_protected_dirs() -> Vec<String> {
    vec![
        "/".into(),
        "~".into(),
        "$HOME".into(),
        "/System".into(),
        "/usr".into(),
        "/bin".into(),
        "/sbin".into(),
        "/etc".into(),
        "/var".into(),
        "/Library".into(),
        "~/Desktop".into(),
        "~/Documents".into(),
        "~/Downloads".into(),
        "~/.ssh".into(),
        "~/.gnupg".into(),
        "~/.aws".into(),
    ]
}

pub fn default_write_locked_dirs() -> Vec<String> {
    vec![
        "/System".into(),
        "/usr".into(),
        "/bin".into(),
        "/sbin".into(),
        "/etc".into(),
        "/var".into(),
        "/Library".into(),
        "~/.ssh".into(),
        "~/.gnupg".into(),
        "~/.aws".into(),
    ]
}

pub fn default_blocked_flag_rules() -> Vec<BlockedFlagRule> {
    vec![
        BlockedFlagRule {
            command: "rm".into(),
            flags: vec!["-rf".into(), "-fr".into(), "-r".into(), "-R".into(), "--recursive".into()],
            scope: "protected_or_wildcard".into(),
            label: "递归删除保护目录或通配符 (rm -rf)".into(),
            enabled: true,
        },
        BlockedFlagRule {
            command: "git".into(),
            flags: vec!["push --force".into(), "push -f".into(), "reset --hard".into(), "clean -fd".into(), "clean -fdx".into()],
            scope: "any".into(),
            label: "破坏性 Git 历史/工作区改写".into(),
            enabled: true,
        },
        BlockedFlagRule {
            command: "tmux".into(),
            flags: vec!["kill-server".into(), "kill-session -a".into()],
            scope: "any".into(),
            label: "终止全部 tmux 会话 (tmux kill-server / kill-session -a)".into(),
            enabled: true,
        },
        BlockedFlagRule {
            command: "diskutil".into(),
            flags: vec![
                "eraseDisk".into(),
                "eraseVolume".into(),
                "partitionDisk".into(),
                "zeroDisk".into(),
                "randomDisk".into(),
                "apfs deleteContainer".into(),
            ],
            scope: "any".into(),
            label: "macOS 磁盘格式化/擦除命令 (diskutil erase)".into(),
            enabled: true,
        },
        BlockedFlagRule {
            command: "chmod".into(),
            flags: vec!["-R 777".into(), "-R 000".into()],
            scope: "any".into(),
            label: "递归危险权限修改 (chmod -R)".into(),
            enabled: true,
        },
        BlockedFlagRule {
            command: "tccutil".into(),
            flags: vec!["reset".into()],
            scope: "any".into(),
            label: "系统隐私权限重置 (tccutil reset)".into(),
            enabled: true,
        },
    ]
}

pub fn default_blocked_command_patterns() -> Vec<BlockedCommandPattern> {
    vec![
        BlockedCommandPattern {
            pattern: r"\bsudo\s+rm\b".into(),
            label: "特权删除命令 (sudo rm)".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r"\bfind\b[^\n;|&]*(?:-delete\b|-exec\s+rm\b)".into(),
            label: "批量查找删除 (find -delete / -exec rm)".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r"\bxargs\b[^\n;|&]*\brm\b".into(),
            label: "管道批量删除 (xargs rm)".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r"\b(?:killall|pkill)\b".into(),
            label: "批量终止进程 (killall / pkill)".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r"\b(?:mkfs(?:\.[a-z0-9]+)?|wipefs|fdisk|parted|shred|shutdown|reboot|halt|poweroff)\b".into(),
            label: "高危系统/磁盘格式化命令".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r"\bdd\b[^\n;|&]*\bof=/dev/".into(),
            label: "直接写设备文件 (dd of=/dev/...)".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r"\bchown\s+-R\s+[^\n;|&]+\s+/(?:\s|$)".into(),
            label: "破坏性根目录属主修改 (chown -R /)".into(),
            enabled: true,
        },
        BlockedCommandPattern {
            pattern: r":\(\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;\s*:".into(),
            label: "系统 Fork 炸弹".into(),
            enabled: true,
        },
    ]
}

impl Default for SafetyGuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            protected_dirs: default_protected_dirs(),
            write_locked_dirs: default_write_locked_dirs(),
            blocked_flag_rules: default_blocked_flag_rules(),
            blocked_command_patterns: default_blocked_command_patterns(),
            allowed_command_patterns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxConfig {
    pub mode: SandboxMode,
    pub network: bool,
    /// Role-scoped exemption from outside-workspace path prompts (e.g. Explicit, CEO, Memory, Auditor).
    /// Preserves the active `SandboxMode` (`Turbo`, `ReAuto`, `WorkspaceWrite`, `ReadOnly`) so
    /// `safety_guard` destructive-command rules, critical bulk-delete blocks, and `~/.ssh` locks stay active.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace_path_prompt_exempt: bool,
    #[serde(default)]
    pub allow_env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_allowed_paths: Vec<String>,
    /// Optional directory-level write-scope lock (Stage 4 constrained self-upgrade):
    /// when non-empty, ONLY paths strictly inside these directories are writable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restricted_write_dirs: Vec<String>,
    /// Optional always-read-only protected directories/files (governance rules, contract
    /// fixtures, CI scripts, credentials) that cannot be written even inside workspace_root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readonly_protected_dirs: Vec<String>,
    #[serde(default)]
    pub safety_guard: SafetyGuardConfig,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: SandboxMode::Turbo,
            network: true,
            workspace_path_prompt_exempt: false,
            allow_env_keys: Vec::new(),
            extra_allowed_paths: Vec::new(),
            restricted_write_dirs: Vec::new(),
            readonly_protected_dirs: Vec::new(),
            safety_guard: SafetyGuardConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAttachment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub mime_type: String,
    pub data_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeRecord {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_evidence: Option<ByteChangeEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ByteChangeEvidence {
    pub changed: bool,
}

impl<'de> Deserialize<'de> for ByteChangeEvidence {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            changed: Option<bool>,
            before_sha256: Option<String>,
            after_sha256: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let changed = wire
            .changed
            .unwrap_or_else(|| wire.before_sha256 != wire.after_sha256);
        Ok(Self { changed })
    }
}

impl ByteChangeEvidence {
    pub const fn proves_change(&self) -> bool {
        self.changed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedShellTool {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcommand: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_preview: Option<String>,
    pub display_command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSemantic {
    pub category: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_changes: Vec<FileChangeRecord>,
    #[serde(default)]
    pub permission_blocked: bool,
    /// Capability the sandbox guard refused for this call, when the refusal is a capability
    /// (not a path) denial. Set by the guard itself; downstream layers never re-parse prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_capability: Option<BlockedCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_tool: Option<ParsedShellTool>,
}

/// A capability that the sandbox guard refuses to every agent layer.
///
/// `BulkDelete` marks a request produced by the bulk-delete guard itself, never parsed out of
/// command or tool text. No agent-layer `approval.approve` (Implicit / Explicit Manager / CEO)
/// can grant it: only the human layer decides, and the sandbox guard stays the single
/// enforcement point regardless of the decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedCapability {
    BulkDelete,
}

impl BlockedCapability {
    /// Explanation of what an agent-layer approval does NOT unlock.
    pub fn agent_approval_limitation(&self) -> &'static str {
        match self {
            Self::BulkDelete => {
                "批量删除是人类专属能力：`approval.approve`（Implicit / 显式 Manager / CEO）不会授予删除能力，沙箱守卫始终强制拦截。正确做法是调用 `approval.escalate` 上报人类审批。"
            }
        }
    }

    /// Directive appended when a human resolves such a request, so the task stops retrying a
    /// deletion the sandbox keeps refusing.
    pub fn human_resolution_directive(&self) -> &'static str {
        match self {
            Self::BulkDelete => {
                "人类已处理本次请示：批量删除能力仍由沙箱守卫强制拦截，`approval.approve` 不授予删除能力。请不要再重试该删除命令；保留目标目录，在收口说明中登记为待人类清理。"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub call_id: String,
    pub name: String,
    pub ok: bool,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<ToolSemantic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMessage {
    pub role: MessageRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpointConfig {
    pub protocol: ProviderProtocol,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default = "default_first_response_timeout_ms")]
    pub first_response_timeout_ms: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

fn default_first_response_timeout_ms() -> u64 {
    60_000
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequest {
    pub endpoint: ModelEndpointConfig,
    pub messages: Vec<ModelMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolDefinition>,
    #[serde(default = "default_true")]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelEvent {
    /// Emitted once on the very first streamed output, reasoning, or tool-argument delta (for accurate TTFT).
    FirstToken,
    ReasoningDelta {
        delta: String,
    },
    TextDelta {
        delta: String,
    },
    ToolCall {
        call: ToolCall,
    },
    Completed {
        text: String,
        #[serde(default, rename = "toolCalls")]
        tool_calls: Vec<ToolCall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<ModelUsage>,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum KernelError {
    #[error("CAS epoch conflict for task {task_id}: expected {expected}, actual {actual}")]
    CasConflict {
        task_id: String,
        expected: u64,
        actual: u64,
    },
    #[error("TASK_CLOSE_FORBIDDEN: actor {caller_id} is not authorized to close task {task_id}")]
    TaskCloseForbidden {
        task_id: String,
        caller_id: String,
    },
    /// Inbound request gate rejection (`BUG-0025`): an external (non-trusted) caller tried to
    /// create a task targeting an internal execution role, or supplied a non-canonical target
    /// key. Typed — never string-prefix matched — so `ha-server` maps it to `403 FORBIDDEN`
    /// without parsing human-readable text.
    #[error("INBOUND_ROLE_FORBIDDEN: target {target:?} rejected: {reason}")]
    InboundRoleForbidden { target: String, reason: String },
    #[error("unknown task: {0}")]
    UnknownTask(String),
    #[error("unknown project: {0}")]
    UnknownProject(String),
    #[error("unknown agent: {0}")]
    UnknownAgent(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
}

pub(crate) fn default_true_bool() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_protocol_wire_spec_table_roundtrips_canonical_and_rejects_aliases() {
        for (raw, expected) in [
            ("anthropic", ProviderProtocol::Anthropic),
            ("  ANTHROPIC ", ProviderProtocol::Anthropic),
            ("responses", ProviderProtocol::Responses),
            ("codex-responses", ProviderProtocol::CodexResponses),
            ("openai-chat", ProviderProtocol::OpenAiChat),
            ("OpenAi-Chat", ProviderProtocol::OpenAiChat),
        ] {
            let parsed = ProviderProtocol::parse_wire(raw).expect("canonical wire must parse");
            assert_eq!(parsed, expected);
            assert_eq!(parsed.as_wire(), raw.trim().to_ascii_lowercase());
        }
        for alias in ["openai_chat", "chat-completions", "chat_completions", "codex_responses", ""] {
            assert_eq!(ProviderProtocol::parse_wire(alias), None, "alias `{alias}` must be rejected");
        }
    }
}

