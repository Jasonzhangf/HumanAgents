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
        ConsoleAgentRole::Patrol => default_patrol_agent_for_project(pid),
    }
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
    Patrol,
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

