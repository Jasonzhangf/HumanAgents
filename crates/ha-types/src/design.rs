use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MIN_DESIGN_PARTICIPANTS: usize = 3;
pub const DEFAULT_DESIGN_ROUND_BUDGET: u32 = 6;
pub const MAX_DESIGN_ROUND_BUDGET_INCREMENT: u32 = 50;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignParticipant {
    pub id: String,
    pub name: String,
    pub provider_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DesignVerdict {
    Approve,
    Revise,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignReviewEntry {
    pub round: u32,
    pub reviewer_id: String,
    pub reviewer_name: String,
    pub provider_id: String,
    pub model: String,
    pub verdict: DesignVerdict,
    pub pros: String,
    pub cons: String,
    pub alternative_proposal: String,
    pub raw_markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignHumanMessage {
    pub id: String,
    pub round: u32,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DesignRoundStatus {
    Authoring,
    Reviewing,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignRound {
    pub round: u32,
    pub author_id: String,
    pub author_name: String,
    pub author_provider_id: String,
    pub author_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_task_id: Option<String>,
    pub draft_markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_preview: Option<String>,
    #[serde(default)]
    pub diff_added: usize,
    #[serde(default)]
    pub diff_removed: usize,
    #[serde(default)]
    pub reviews: Vec<DesignReviewEntry>,
    pub unanimous_approved: bool,
    pub status: DesignRoundStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DesignSessionStatus {
    Ready,
    Running,
    PausedForHuman,
    Approved,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignSession {
    pub design_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    pub title: String,
    pub goal: String,
    pub participants: Vec<DesignParticipant>,
    pub current_round: u32,
    pub round_budget: u32,
    pub status: DesignSessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_ticket_holder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seed_docs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    #[serde(default)]
    pub rounds: Vec<DesignRound>,
    #[serde(default)]
    pub human_messages: Vec<DesignHumanMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_design_markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_design_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_bug_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_bug_kind: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub participant_conversations: BTreeMap<String, String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignCreateInput {
    pub project_id: String,
    #[serde(default)]
    pub title: Option<String>,
    pub goal: String,
    pub participants: Vec<DesignParticipant>,
    #[serde(default)]
    pub round_budget: Option<u32>,
    #[serde(default)]
    pub auto_start: Option<bool>,
    #[serde(default)]
    pub seed_docs: Vec<String>,
}
