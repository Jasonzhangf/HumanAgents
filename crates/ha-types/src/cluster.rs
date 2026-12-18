use serde::{Deserialize, Serialize};
use crate::provider::default_true_bool;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTargetScope {
    UserPreference,
    GlobalMemory,
    ProjectMemory,
    ErpSkill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_skill: Option<String>,
    pub target_file: String,
    pub status: MemoryApprovalStatus,
    pub approved: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_advice: Option<MemoryReviewAdvice>,
    #[serde(default)]
    pub is_meta_reflection: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReconcileConflict {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    pub rule_source: String,
    pub rule_summary: String,
    pub reality_summary: String,
    #[serde(default = "default_reconcile_severity")]
    pub severity: String,
    #[serde(default = "default_reconcile_suggestion")]
    pub suggestion: String,
    #[serde(default = "default_reconcile_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_bug_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_task_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

fn default_reconcile_severity() -> String {
    "medium".to_string()
}

fn default_reconcile_suggestion() -> String {
    "uncertain".to_string()
}

fn default_reconcile_status() -> String {
    "open".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReconcileRun {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_task_id: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub checked_count: usize,
    #[serde(default)]
    pub conflict_count: usize,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTicketOrigin {
    pub node_id: String,
    pub from_agent_key: String,
    pub origin_ticket_id: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolCheckStatus {
    Ok,
    Degraded,
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolCheckState {
    pub status: PatrolCheckStatus,
    pub state_summary: String,
    #[serde(default)]
    pub last_delta: String,
    #[serde(default)]
    pub next_check_focus: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolActionItem {
    pub action_id: String,
    pub issue_found: String,
    pub remediation_plan: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub tracking_id: String,
    /// `open | in_progress | blocked | verified_closed`
    pub status: String,
    #[serde(default)]
    pub next_check_item: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolDeltaEntry {
    pub checked_at: String,
    pub changed: bool,
    /// `ok | changed | degraded | failed | stopped`
    pub outcome: String,
    #[serde(default)]
    pub delta_summary: String,
    #[serde(default)]
    pub memory_written: bool,
    #[serde(default)]
    pub action_item_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolJob {
    pub id: String,
    pub project_id: String,
    /// Optional explicit list of target project IDs sequentially inspected by `global:patrol`.
    /// When empty on a global patrol job (`project_id == "global"`), sweeps all registered projects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_project_ids: Vec<String>,
    pub title: String,
    pub description: String,
    pub check_prompt: String,
    pub schedule: PatrolSchedule,
    /// Track-1 zero-token consolidated script command (`"builtin:host-cluster-health"` or shell script).
    /// When set, routine ticks execute this script directly without waking any LLM unless exit != 0 or `"status": "alert"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_command: Option<String>,
    /// Optional script execution timeout in seconds (defaults to 120s, clamped 5..600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_timeout_secs: Option<u64>,
    /// Track-2 low-frequency active `global:patrol` sweep cadence (every N rounds when `script_command` is set; default 12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_sweep_every_n_rounds: Option<u32>,
    /// Monotonic round counter used by `PATROL_EXECUTION_TRACK_TABLE` to alternate Track-1 script vs Track-2 active sweep.
    #[serde(default)]
    pub script_round_cursor: u32,
    /// Sequential project cursor used when `global:patrol` sweeps project-by-project.
    #[serde(default)]
    pub project_sweep_cursor: usize,
    /// True once a patrol job is created under global governance or triaged by `global:ceo`.
    /// Pre-existing project-scoped jobs deserialize as `false` so startup triggers a one-time CEO triage notice.
    #[serde(default)]
    pub legacy_scope_triaged: bool,
    /// Fixed global patrol receiving address (`global:patrol`).
    #[serde(default)]
    pub inbox_address: String,
    /// Agent key to deliver discovered issues to (defaults to `<projectId>:explicit`, or `global:ceo` for global).
    pub deliver_to_agent_key: String,
    /// Dedicated execution agent key (`global:patrol`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_agent_key: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_changed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_delta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playbook_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_last_task_id: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_state: Option<PatrolCheckState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_items: Vec<PatrolActionItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delta_log: Vec<PatrolDeltaEntry>,
}

