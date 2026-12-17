use serde::{Deserialize, Serialize};
use crate::ImageAttachment;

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
    Queue,
    /// Immediately preempt & steer the active task with plan update.
    #[default]
    Steer,
}

/// How background memory & ERP curation audits are triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAuditTriggerMode {
    /// Run once per day across all projects in background consolidation (default).
    #[default]
    Daily,
    /// Trigger asynchronously in background after each top-level task closes.
    PerTask,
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

/// Priority tier for an item waiting in an Agent's claimable task bar (`agent-inbox.json`).
/// Lower rank value = higher priority (`P0` first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InboxPriority {
    P0,
    P1,
    P2,
    P3,
}

impl InboxPriority {
    pub fn rank(self) -> u8 {
        match self {
            Self::P0 => 0,
            Self::P1 => 1,
            Self::P2 => 2,
            Self::P3 => 3,
        }
    }

    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "p0" | "critical" | "urgent" => Self::P0,
            "p1" | "high" => Self::P1,
            "p3" | "low" => Self::P3,
            _ => Self::P2,
        }
    }
}

/// Semantic category for an Agent's claimable inbox item.
/// `Resource` and `Approval` are dedicated high-priority categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxCategory {
    Resource,
    Approval,
    Task,
    Memory,
    Watchdog,
}

impl InboxCategory {
    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "resource" | "infra" => Self::Resource,
            "approval" | "escalation" => Self::Approval,
            "memory" => Self::Memory,
            "watchdog" | "monitor" => Self::Watchdog,
            _ => Self::Task,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Resource => "资源异常",
            Self::Approval => "审批/请示",
            Self::Task => "业务任务",
            Self::Memory => "记忆整理",
            Self::Watchdog => "看门狗提醒",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxItemStatus {
    Queued,
    Claimed,
    Done,
    Dismissed,
}

/// Persisted claimable item in an Agent's priority task bar (`agent-inbox.json`).
/// Framework enqueues items here WITHOUT mechanically spawning concurrent `create_task` turns;
/// the Agent inspects all pending items sorted by priority and autonomously decides which to claim.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInboxItem {
    pub id: String,
    pub target_agent_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: String,
    pub summary: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_ticket_id: Option<String>,
    pub status: InboxItemStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_by_task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub const DEFAULT_GLOBAL_PROJECT_ID: &str = "global";
pub const DEFAULT_GLOBAL_PROJECT_NAME: &str = "全局总控处理中心";
pub const DEFAULT_CEO_AGENT_KEY: &str = "global:ceo";
pub const LEGACY_GLOBAL_PROJECT_ID: &str = "gp-mvp";

pub fn is_global_project(project_id: &str) -> bool {
    project_id == DEFAULT_GLOBAL_PROJECT_ID || project_id == LEGACY_GLOBAL_PROJECT_ID
}

pub fn canonical_project_id(project_id: &str) -> &str {
    let trimmed = project_id.trim();
    if trimmed.is_empty() || is_global_project(trimmed) {
        DEFAULT_GLOBAL_PROJECT_ID
    } else {
        trimmed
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
        ConsoleAgentRole::Patrol => default_patrol_agent_for_project(pid),
        ConsoleAgentRole::Auditor => format!("{pid}:auditor"),
    }
}

/// Canonical `<projectId>:reviewer` agent key helper (single source of truth).
pub fn reviewer_agent_for_project(project_id: &str) -> String {
    format!("{}:reviewer", canonical_project_id(project_id))
}

pub fn default_patrol_agent_for_project(project_id: &str) -> String {
    format!("{}:patrol", canonical_project_id(project_id))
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

/// Sanitizes an agent key into a safe single directory name segment for per-agent CLI state.
pub fn sanitize_agent_dir_key(agent_key: &str) -> String {
    let cleaned: String = agent_key
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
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
    if agent_key.ends_with(":auditor") {
        return "深度审计 Auditor".to_string();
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
    Patrol,
    Auditor,
}

impl ConsoleAgentRole {
    pub fn from_agent_key(agent_key: &str) -> Self {
        if agent_key.ends_with(":ceo") {
            Self::Ceo
        } else if agent_key.ends_with(":implicit") {
            Self::Implicit
        } else if agent_key.ends_with(":memory") {
            Self::Memory
        } else if agent_key.ends_with(":patrol") {
            Self::Patrol
        } else if agent_key.ends_with(":auditor") {
            Self::Auditor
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConcurrencyConfig {
    pub high_concurrency: bool,
    pub max_concurrency: usize,
}


/// Canonical role segments accepted by [`parse_canonical_agent_key`].
///
/// This is the *strict* counterpart of the suffix-tolerant
/// [`ConsoleAgentRole::from_agent_key`]: that function treats any unknown suffix as
/// `Explicit`, which makes `"proj:`", `"a:b:c"`, `"user"` and `""` all look like valid
/// Explicit agents. Inbound request gates must never inherit that leniency, so the
/// canonical parser rejects anything that is not exactly `<project>:<known-role>`.
pub const CANONICAL_AGENT_ROLE_SEGMENTS: [&str; 6] = ["ceo", "explicit", "implicit", "memory", "patrol", "auditor"];

/// Why a candidate `agent_key` is not a canonical `<project>:<role>` key.
///
/// Carries the offending input so callers can produce a typed rejection without any
/// string-prefix matching on a human message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentKeyParseError {
    /// The raw input that failed validation (surrounding whitespace already trimmed).
    pub raw: String,
    /// What specifically was wrong with it.
    pub reason: AgentKeyParseReason,
}

/// The exact validation failure for a non-canonical `agent_key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKeyParseReason {
    /// Empty or whitespace-only input.
    Empty,
    /// Input contains no `:` separator, so no role segment exists.
    MissingSeparator,
    /// Input has more than one `:` separator (`a:b:c`).
    ExtraSeparator,
    /// The project segment (before `:`) is empty (`":implicit"`).
    EmptyProjectSegment,
    /// The role segment (after `:`) is empty (`"proj:"`).
    EmptyRoleSegment,
    /// The role segment is not one of [`CANONICAL_AGENT_ROLE_SEGMENTS`].
    UnknownRoleSegment,
}

impl std::fmt::Display for AgentKeyParseReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Empty => "agent_key 为空",
            Self::MissingSeparator => "agent_key 缺少 `<project>:<role>` 分隔冒号",
            Self::ExtraSeparator => "agent_key 含多余冒号，不是单一 `<project>:<role>` 形状",
            Self::EmptyProjectSegment => "agent_key 的项目段为空",
            Self::EmptyRoleSegment => "agent_key 的角色段为空",
            Self::UnknownRoleSegment => "agent_key 的角色段不是已登记的 canonical 角色",
        };
        f.write_str(text)
    }
}

impl std::fmt::Display for AgentKeyParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "非 canonical agent_key `{}`：{}", self.raw, self.reason)
    }
}

impl std::error::Error for AgentKeyParseError {}

/// A fully validated `<project>:<role>` agent key.
///
/// The only way to obtain this type is [`parse_canonical_agent_key`], so any function that
/// takes a `CanonicalAgentKey` may assume the key is non-empty, single-separator, and
/// carries a registered role — no downstream re-validation or fallback is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalAgentKey {
    /// Project segment, already canonicalized through [`canonical_project_id`]
    /// (so the legacy `gp-mvp` alias resolves to `global`).
    pub project_id: String,
    /// Role declared by the input segment.
    pub role: ConsoleAgentRole,
    /// The canonical rendering `"<project_id>:<role_segment>"`.
    pub canonical: String,
    /// True when `project_id` is the global pseudo-project.
    pub is_global: bool,
}

impl CanonicalAgentKey {
    /// Whether this key addresses the given role.
    pub fn has_role(&self, role: ConsoleAgentRole) -> bool {
        self.role == role
    }

    /// Whether this key is a user-facing (Explicit / CEO) agent, i.e. one an external
    /// request boundary may legitimately target.
    pub fn is_user_facing(&self) -> bool {
        matches!(
            self.role,
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit | ConsoleAgentRole::Auditor
        )
    }
}

/// Strictly parse a canonical `<project>:<role>` agent key, failing closed on every malformed
/// shape (`BUG-0025`).
///
/// Rules (each covered by a unit test below):
/// 1. Input is trimmed; an empty result is rejected as [`AgentKeyParseReason::Empty`].
/// 2. Exactly one `:` must be present — zero is `MissingSeparator`, two or more is
///    `ExtraSeparator`. `"user"`, `"proj"`, `"a:b:c"` are all rejected.
/// 3. Both segments must be non-empty — `":implicit"` / `"proj:"` are rejected.
/// 4. The role segment must be one of [`CANONICAL_AGENT_ROLE_SEGMENTS`]; anything else is
///    `UnknownRoleSegment`. Unknown roles are **not** silently coerced to `Explicit` the way
///    [`ConsoleAgentRole::from_agent_key`] does.
///
/// The returned project segment is passed through [`canonical_project_id`], so `gp-mvp:ceo`
/// resolves to `global:ceo` — the alias is normalized, not rejected.
pub fn parse_canonical_agent_key(raw: &str) -> Result<CanonicalAgentKey, AgentKeyParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AgentKeyParseError {
            raw: trimmed.to_string(),
            reason: AgentKeyParseReason::Empty,
        });
    }
    let reject = |reason: AgentKeyParseReason| AgentKeyParseError {
        raw: trimmed.to_string(),
        reason,
    };
    let (project_raw, role_raw) = match trimmed.split_once(':') {
        Some(pair) => pair,
        None => return Err(reject(AgentKeyParseReason::MissingSeparator)),
    };
    // A second separator means the input is not a single `<project>:<role>` shape.
    if role_raw.contains(':') {
        return Err(reject(AgentKeyParseReason::ExtraSeparator));
    }
    if project_raw.is_empty() {
        return Err(reject(AgentKeyParseReason::EmptyProjectSegment));
    }
    if role_raw.is_empty() {
        return Err(reject(AgentKeyParseReason::EmptyRoleSegment));
    }
    let role = match role_raw {
        "ceo" => ConsoleAgentRole::Ceo,
        "explicit" => ConsoleAgentRole::Explicit,
        "implicit" => ConsoleAgentRole::Implicit,
        "memory" => ConsoleAgentRole::Memory,
        "patrol" => ConsoleAgentRole::Patrol,
        "auditor" => ConsoleAgentRole::Auditor,
        _ => return Err(reject(AgentKeyParseReason::UnknownRoleSegment)),
    };
    let project_id = canonical_project_id(project_raw).to_string();
    let canonical = format!("{project_id}:{role_raw}");
    Ok(CanonicalAgentKey {
        is_global: is_global_project(project_raw),
        project_id,
        role,
        canonical,
    })
}


#[cfg(test)]
mod canonical_agent_key_tests {
    use super::*;

    /// Every malformed shape must be rejected — never coerced into `Explicit` the way
    /// `ConsoleAgentRole::from_agent_key` does.
    #[test]
    fn parse_rejects_every_malformed_shape() {
        let cases: &[(&str, AgentKeyParseReason)] = &[
            ("", AgentKeyParseReason::Empty),
            ("   ", AgentKeyParseReason::Empty),
            ("\t\n", AgentKeyParseReason::Empty),
            ("user", AgentKeyParseReason::MissingSeparator),
            ("proj", AgentKeyParseReason::MissingSeparator),
            (":implicit", AgentKeyParseReason::EmptyProjectSegment),
            ("proj:", AgentKeyParseReason::EmptyRoleSegment),
            ("a:b:c", AgentKeyParseReason::ExtraSeparator),
            ("proj::", AgentKeyParseReason::ExtraSeparator),
            ("proj:unknown", AgentKeyParseReason::UnknownRoleSegment),
            ("proj:Explicit", AgentKeyParseReason::UnknownRoleSegment),
            ("proj: auditor", AgentKeyParseReason::UnknownRoleSegment),
            ("proj:explicit!", AgentKeyParseReason::UnknownRoleSegment),
        ];
        for (input, expected) in cases {
            match parse_canonical_agent_key(input) {
                Ok(parsed) => panic!("input {input:?} must be rejected, got {parsed:?}"),
                Err(err) => {
                    assert_eq!(
                        err.reason, *expected,
                        "input {input:?} rejected for the wrong reason: {err}"
                    );
                    assert_eq!(err.raw, input.trim(), "error must echo the trimmed input");
                }
            }
        }
    }

    /// The lenient `from_agent_key` maps every malformed shape above onto some role; the strict
    /// parser must disagree on `user` / `proj` / `a:b:c` / `""`, which proves the gate does not
    /// inherit the lenient fallback.
    #[test]
    fn parse_is_strict_where_from_agent_key_is_lenient() {
        for input in ["user", "proj", "a:b:c", "", ":implicit", "proj:"] {
            assert!(
                parse_canonical_agent_key(input).is_err(),
                "{input:?} must be rejected by the strict parser"
            );
        }
        // Sanity: the lenient helper really does accept them, i.e. this is a real gap.
        assert_eq!(ConsoleAgentRole::from_agent_key("user"), ConsoleAgentRole::Explicit);
        assert_eq!(ConsoleAgentRole::from_agent_key("proj"), ConsoleAgentRole::Explicit);
    }

    /// Every registered role segment parses to its exact variant (no suffix guessing).
    #[test]
    fn parse_accepts_every_registered_role() {
        let cases = [
            ("proj-a:ceo", ConsoleAgentRole::Ceo),
            ("proj-a:explicit", ConsoleAgentRole::Explicit),
            ("proj-a:implicit", ConsoleAgentRole::Implicit),
            ("proj-a:memory", ConsoleAgentRole::Memory),
            ("proj-a:patrol", ConsoleAgentRole::Patrol),
        ];
        for (input, role) in cases {
            let parsed = parse_canonical_agent_key(input).expect("registered role must parse");
            assert_eq!(parsed.role, role);
            assert_eq!(parsed.project_id, "proj-a");
            assert_eq!(parsed.canonical, input);
            assert!(!parsed.is_global);
            assert_eq!(parsed.has_role(role), true);
        }
    }

    /// Surrounding whitespace is trimmed rather than rejected, so a stray newline from an HTTP
    /// body cannot slip an invalid key through.
    #[test]
    fn parse_trims_surrounding_whitespace() {
        let parsed = parse_canonical_agent_key("  proj-a:implicit\n").expect("trimmed key parses");
        assert_eq!(parsed.canonical, "proj-a:implicit");
        assert_eq!(parsed.project_id, "proj-a");
    }

    /// The legacy global alias is normalized (not rejected), and `is_global` reports it.
    #[test]
    fn parse_normalizes_global_aliases() {
        let legacy = parse_canonical_agent_key("gp-mvp:ceo").expect("legacy alias parses");
        assert!(legacy.is_global);
        assert_eq!(legacy.project_id, DEFAULT_GLOBAL_PROJECT_ID);
        assert_eq!(legacy.canonical, "global:ceo");
        assert!(legacy.has_role(ConsoleAgentRole::Ceo));

        let modern = parse_canonical_agent_key("global:ceo").expect("modern alias parses");
        assert_eq!(modern.canonical, legacy.canonical);
    }

    /// `is_user_facing` is the single predicate an inbound request gate needs: only Explicit,
    /// CEO, and Auditor are directly addressable by users; internal execution agents never are.
    #[test]
    fn parse_marks_only_explicit_ceo_and_auditor_as_user_facing() {
        for role in CANONICAL_AGENT_ROLE_SEGMENTS {
            let key = format!("proj-a:{role}");
            let parsed = parse_canonical_agent_key(&key).expect("registered role parses");
            let expected = matches!(role, "ceo" | "explicit" | "auditor");
            assert_eq!(
                parsed.is_user_facing(),
                expected,
                "{key} user-facing mismatch"
            );
        }
    }

    #[test]
    fn canonical_project_id_and_agent_key_never_emit_empty_project_prefix() {
        assert_eq!(canonical_project_id(""), DEFAULT_GLOBAL_PROJECT_ID);
        assert_eq!(canonical_project_id("   "), DEFAULT_GLOBAL_PROJECT_ID);
        assert_eq!(
            agent_key_for_project("", ConsoleAgentRole::Implicit),
            "global:implicit"
        );
        assert_eq!(
            agent_key_for_project("  ", ConsoleAgentRole::Explicit),
            DEFAULT_CEO_AGENT_KEY
        );
    }
}
