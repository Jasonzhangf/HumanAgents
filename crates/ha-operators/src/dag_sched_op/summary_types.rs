use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagBottleneck {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub downstream_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagFailureBlock {
    pub task_id: String,
    pub title: String,
    pub failed_deps: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagSummary {
    pub ready_ids: Vec<String>,
    pub active_ids: Vec<String>,
    pub bottlenecks: Vec<DagBottleneck>,
    pub blocked_by_failure: Vec<DagFailureBlock>,
}
