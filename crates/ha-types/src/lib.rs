use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Authoritative three-state runtime status for agents and task runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRuntimeStatus {
    Idle,
    Busy,
    Offline,
}

/// How user input sent to a busy Explicit/CEO agent is handled by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BusyInputMode {
    /// Queue below the composer (editable, mergeable, cancellable, promotable to steer).
    #[default]
    Queue,
    /// Immediately preempt & steer the active task with plan update.
    Steer,
}

/// Unified inter-agent dispatch delivery mode (`parallel` | `queue` | `steer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    /// Launch a concurrent runtime when slots & writeScope permit.
    #[default]
    Parallel,
    /// Queue behind the target task/agent (editable in-place before execution starts).
    Queue,
    /// Preempt & steer the target running task immediately.
    Steer,
}

/// Persisted user prompt waiting in an Explicit/CEO agent's composer queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedPromptItem {
    pub id: String,
    pub agent_key: String,
    pub text: String,
    #[serde(default)]
    pub images: Vec<ImageAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub const DEFAULT_GLOBAL_PROJECT_ID: &str = "global";
pub const DEFAULT_GLOBAL_PROJECT_NAME: &str = "全局总控处理中心";
pub const DEFAULT_CEO_AGENT_KEY: &str = "global:ceo";
pub const DEFAULT_GLOBAL_IMPLICIT_AGENT_KEY: &str = "global:implicit";
pub const LEGACY_GLOBAL_PROJECT_ID: &str = "gp-mvp";

pub fn is_global_project(project_id: &str) -> bool {
    project_id == DEFAULT_GLOBAL_PROJECT_ID || project_id == LEGACY_GLOBAL_PROJECT_ID
}

pub fn canonical_project_id(project_id: &str) -> &str {
    if is_global_project(project_id) {
        DEFAULT_GLOBAL_PROJECT_ID
    } else {
        project_id
    }
}

pub fn is_ceo_agent(agent_key: &str) -> bool {
    ConsoleAgentRole::from_agent_key(agent_key) == ConsoleAgentRole::Ceo
}

pub fn project_id_from_agent_key(agent_key: &str) -> &str {
    canonical_project_id(agent_key.split(':').next().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID))
}

pub fn agent_key_for_project(project_id: &str, role: ConsoleAgentRole) -> String {
    let pid = canonical_project_id(project_id);
    match role {
        ConsoleAgentRole::Ceo => DEFAULT_CEO_AGENT_KEY.to_string(),
        ConsoleAgentRole::Explicit => default_explicit_agent_for_project(pid),
        ConsoleAgentRole::Implicit => format!("{pid}:implicit"),
        ConsoleAgentRole::Memory => format!("{pid}:memory"),
    }
}

pub fn sibling_agent_key(agent_key: &str, target_role: ConsoleAgentRole) -> String {
    let proj = project_id_from_agent_key(agent_key);
    if is_global_project(proj) && target_role == ConsoleAgentRole::Explicit {
        return DEFAULT_CEO_AGENT_KEY.to_string();
    }
    agent_key_for_project(proj, target_role)
}

pub fn default_explicit_agent_for_project(project_id: &str) -> String {
    if is_global_project(project_id) {
        DEFAULT_CEO_AGENT_KEY.to_string()
    } else {
        format!("{project_id}:explicit")
    }
}

pub fn default_implicit_agent_for_project(project_id: &str) -> String {
    let pid = canonical_project_id(project_id);
    format!("{pid}:implicit")
}

pub fn display_name_for_agent_key(agent_key: &str) -> String {
    if agent_key.is_empty() {
        return "默认执行器".to_string();
    }
    if agent_key == "user" {
        return "用户（待回复）".to_string();
    }
    if agent_key.ends_with(":explicit") {
        return "显式 Agent".to_string();
    }
    if agent_key.ends_with(":implicit") {
        return "隐式编排 Agent".to_string();
    }
    if agent_key.ends_with(":memory") {
        return "记忆 Agent".to_string();
    }
    if agent_key.ends_with(":ceo") {
        return "CEO".to_string();
    }
    agent_key.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsoleAgentRole {
    Ceo,
    Explicit,
    Implicit,
    Memory,
}

impl ConsoleAgentRole {
    pub fn from_agent_key(agent_key: &str) -> Self {
        if agent_key.ends_with(":ceo") {
            Self::Ceo
        } else if agent_key.ends_with(":implicit") {
            Self::Implicit
        } else if agent_key.ends_with(":memory") {
            Self::Memory
        } else {
            Self::Explicit
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainRole {
    Interaction,
    Orchestration,
    Execution,
    Review,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRole {
    Planner,
    Reviewer,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    Responses,
    Anthropic,
    #[serde(rename = "codex-responses")]
    CodexResponses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    Turbo,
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
    #[serde(default)]
    pub allow_env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_allowed_paths: Vec<String>,
    #[serde(default)]
    pub safety_guard: SafetyGuardConfig,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: SandboxMode::Turbo,
            network: true,
            allow_env_keys: Vec::new(),
            extra_allowed_paths: Vec::new(),
            safety_guard: SafetyGuardConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Created,
    Queued,
    Running,
    Waiting,
    Blocked,
    ReadyForReview,
    Succeeded,
    Stopped,
    Failed,
}

impl TaskStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Stopped | Self::Failed)
    }

    pub fn is_inflight_child(self) -> bool {
        matches!(
            self,
            Self::Created | Self::Queued | Self::Running | Self::Waiting | Self::Blocked
        )
    }

    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Created
                | Self::Queued
                | Self::Running
                | Self::Waiting
                | Self::Blocked
                | Self::ReadyForReview
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStage {
    Dispatching,
    Executing,
    WaitingUser,
    BlockedEscalated,
    ReadyForReview,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskAuthorityRole {
    Creator,
    ProjectCreator,
    Manager,
    Executor,
    Reviewer,
    Admin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskParticipant {
    pub actor_id: String,
    pub role: TaskAuthorityRole,
    pub joined_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLease {
    pub run_id: String,
    pub holder: String,
    pub pid: u32,
    pub acquired_at: String,
    pub turn_count_at_start: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConcurrencyConfig {
    pub high_concurrency: bool,
    pub max_concurrency: usize,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_change: Option<FileChangeRecord>,
    #[serde(default)]
    pub permission_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_tool: Option<ParsedShellTool>,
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_headers: BTreeMap<String, String>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressedCheckpoint {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default)]
    pub key_facts: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_changes: Vec<FileChangeRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointData {
    pub checkpoint_id: String,
    pub outcome: String,
    /// Concise <= 50-char semantic title summarizing the goal and what was done.
    #[serde(default)]
    pub title: String,
    /// Condensed summary (goal / process / result).
    pub summary: String,
    /// Full expandable detail (evidence, full output, diff context).
    #[serde(default)]
    pub detail: String,
    /// ISO-8601 timestamp for timeline sorting and date-based pruning.
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub turn_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed: Option<CompressedCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_state: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexCompressionTrigger {
    Checkpoint100,
    Context80pct,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeRange {
    pub start: String,
    pub end: String,
}

/// Hierarchical session/task compression index layer (created every 100 checkpoints or >=80% context).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointIndexLayer {
    pub index_id: String,
    pub created_at: String,
    pub trigger: IndexCompressionTrigger,
    pub count: usize,
    pub from_checkpoint_id: String,
    pub to_checkpoint_id: String,
    pub checkpoint_ids: Vec<String>,
    pub time_range: TimeRange,
    pub summary: String,
    pub source_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub seq: u64,
    pub ts: String,
    pub kind: String,
    pub data: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskErrorInfo {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTargetScope {
    UserPreference,
    GlobalMemory,
    ProjectMemory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryApprovalStatus {
    Pending,
    Approved,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReviewAdvice {
    pub status: String,
    pub verdict: String,
    pub reason: String,
    #[serde(default)]
    pub auto_rejected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_task_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub id: String,
    pub scope: MemoryTargetScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<String>,
    pub title: String,
    pub content: String,
    pub target_file: String,
    pub status: MemoryApprovalStatus,
    pub approved: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_advice: Option<MemoryReviewAdvice>,
    #[serde(default)]
    pub is_meta_reflection: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Done,
    Edited,
    Removed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub status: PlanStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketStatus {
    Open,
    Triaged,
    InProgress,
    Resolved,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugKind {
    Bug,
    Feature,
}

impl BugKind {
    pub fn parse_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "feature" | "feat" | "req" | "requirement" | "enhancement" => Self::Feature,
            _ => Self::Bug,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Feature => "feature",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugStatus {
    Open,
    InProgress,
    Reopened,
    Resolved,
    Closed,
}

impl BugStatus {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "in_progress" | "in-progress" | "fixing" => Some(Self::InProgress),
            "reopened" | "reopen" => Some(Self::Reopened),
            "resolved" | "fixed" => Some(Self::Resolved),
            "closed" | "done" => Some(Self::Closed),
            _ => None,
        }
    }

    pub fn is_closed_like(&self) -> bool {
        matches!(self, Self::Resolved | Self::Closed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugRecord {
    pub bug_id: String,
    pub project_id: String,
    pub kind: BugKind,
    pub title: String,
    pub description: String,
    pub status: BugStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub reopen_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_ticket_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default)]
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTicketOrigin {
    pub node_id: String,
    pub from_agent_key: String,
    pub origin_ticket_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketRecord {
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_ticket_id: Option<String>,
    pub project_id: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub status: TicketStatus,
    pub assignee_agent_key: String,
    pub from_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_origin: Option<RemoteTicketOrigin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bug_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskOption {
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAsk {
    pub question: String,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    Permission,
    Feedback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApproval {
    pub approval_id: String,
    pub kind: ApprovalKind,
    pub reason: String,
    pub requested_by: String,
    pub origin_initiator: String,
    pub current_approver: String,
    #[serde(default)]
    pub escalation_chain: Vec<String>,
    #[serde(default)]
    pub requires_human: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailedAttempt {
    #[serde(rename = "checkpointId")]
    pub checkpoint_id: String,
    #[serde(default, rename = "parentCheckpointId", skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
}

pub const MAX_SUBTASK_DEPTH: usize = 2;
pub const MAX_REVIEW_REJECT_ROUNDS: usize = 2;

pub fn normalize_bug_severity(raw: Option<&str>) -> String {
    match raw.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("P0") | Some("CRITICAL") | Some("S0") => "P0".to_string(),
        Some("P1") | Some("HIGH") | Some("S1") => "P1".to_string(),
        Some("P2") | Some("MEDIUM") | Some("S2") => "P2".to_string(),
        Some("P3") | Some("LOW") | Some("S3") => "P3".to_string(),
        _ => "P2".to_string(),
    }
}

pub fn is_blocking_bug_severity(severity: Option<&str>) -> bool {
    matches!(normalize_bug_severity(severity).as_str(), "P0" | "P1")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Simple,
    #[serde(alias = "small", alias = "minor", alias = "quick")]
    Fast,
    #[serde(alias = "research")]
    Search,
    Coding,
    Debug,
}

impl TaskKind {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "simple" => Some(Self::Simple),
            "fast" | "small" | "minor" | "quick" => Some(Self::Fast),
            "search" | "research" | "readonly" | "audit" => Some(Self::Search),
            "coding" | "code" | "implement" | "refactor" | "feature" => Some(Self::Coding),
            "debug" | "fix" | "bugfix" => Some(Self::Debug),
            _ => None,
        }
    }

    pub fn requires_plan_and_review(self) -> bool {
        matches!(self, Self::Coding | Self::Debug)
    }

    pub fn skips_plan_and_review_gate(self) -> bool {
        matches!(self, Self::Simple | Self::Fast)
    }
}

/// Runtime-minted, unforgeable receipt issued ONLY when an independent `reviewer`
/// subagent finishes its turn. Required before closing/returning coding/debug tickets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReceipt {
    pub receipt_id: String,
    pub reviewer_task_id: String,
    pub reviewer_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_model: Option<String>,
    pub verdict: String,
    pub summary: String,
    pub issued_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub task_id: String,
    pub title: String,
    pub directive: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_agent: Option<String>,
    pub owner_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<TaskStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_lease: Option<TaskLease>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<TaskParticipant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub requires_creator_close: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_role: Option<SubagentRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<TaskKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    pub status: TaskStatus,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub turn_count: u64,
    #[serde(default)]
    pub retry_count: u64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<CheckpointData>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<CheckpointData>,
    #[serde(default, rename = "failedAttempts", skip_serializing_if = "Vec::is_empty")]
    pub failed_attempts: Vec<FailedAttempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<TaskErrorInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ask: Option<PendingAsk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_approval: Option<PendingApproval>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_steps: Vec<PlanStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_receipts: Vec<ReviewReceipt>,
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

/// Abstract journal sink so `ha-operators` remains decoupled from `ha-store`'s concrete implementation.
pub trait JournalSink: Send + Sync {
    fn journal_path(&self, task_id: &str) -> std::path::PathBuf;
    fn append(
        &self,
        path: &std::path::Path,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError>;
    fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot>;
    fn cas_task_transition_box(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolScheduleKind {
    Interval,
    Daily,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSchedule {
    pub kind: PatrolScheduleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u64>,
    /// Daily trigger time in 24h `HH:MM` format (evaluated in `timezone`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_of_day: Option<String>,
    /// Optional ISO weekday filter (1 = Monday .. 7 = Sunday). Empty means every day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weekdays: Vec<u8>,
    /// IANA timezone (e.g. `Asia/Shanghai`, `America/Los_Angeles`, `UTC`) or fixed offset (`+08:00`, `-08:00`).
    #[serde(default = "default_patrol_timezone")]
    pub timezone: String,
}

fn default_patrol_timezone() -> String {
    "Asia/Shanghai".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolJob {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub check_prompt: String,
    pub schedule: PatrolSchedule,
    /// Agent key to deliver discovered issues to (defaults to `<projectId>:explicit`, or `global:ceo` for global).
    pub deliver_to_agent_key: String,
    #[serde(default)]
    pub created_by_agent: String,
    #[serde(default = "default_true_bool")]
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_task_id: Option<String>,
    #[serde(default)]
    pub run_count: u64,
}

fn default_true_bool() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_status_serializes_exact_three_states() {
        assert_eq!(serde_json::to_string(&AgentRuntimeStatus::Idle).unwrap(), "\"idle\"");
        assert_eq!(serde_json::to_string(&AgentRuntimeStatus::Busy).unwrap(), "\"busy\"");
        assert_eq!(serde_json::to_string(&AgentRuntimeStatus::Offline).unwrap(), "\"offline\"");
    }

    #[test]
    fn image_attachment_roundtrips_camel_case() {
        let img = ImageAttachment {
            id: Some("img-1".into()),
            name: Some("screen.png".into()),
            mime_type: "image/png".into(),
            data_url: "data:image/png;base64,AA==".into(),
            size_bytes: Some(2),
        };
        let raw = serde_json::to_string(&img).unwrap();
        assert!(raw.contains("\"mimeType\":\"image/png\""));
        assert!(raw.contains("\"dataUrl\":\"data:image/png;base64,AA==\""));
        let back: ImageAttachment = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, img);
    }
}
