use std::sync::Arc;
use super::*;
use ha_operators::subjects::s11_runtime_projection_plan::{
    advance_task_real_progress_stats, build_chat_message_record,
    normalize_non_waiting_task_owner, plan_task_conclusion_chat_append,
    project_enabled_provider_pool_json, resolve_projected_task_wait_context,
    rewind_shared_main_journal_entries, s11_callchain_stall_and_live_stats_plan,
    s11_chat_journal_fold_and_dedupe_plan, s11_session_rollback_and_rerun_plan,
    select_post_cutoff_child_archives, should_retain_task_after_timeline_cutoff,
    strip_zero_width_and_trim as strip_zero_width_and_trim_pure,
    synthesize_agent_sessions_summary_json, synthesize_scope_status_json,
    synthesize_unified_board_lanes_json, CallChainStallPlanContext, CallChainStallPlanRequest,
    ChatJournalFoldPlanContext, ChatJournalFoldPlanRequest, ProjectedWaitInputs,
    ScopeProjectedTaskRef, SessionRollbackPlanContext, SessionRollbackPlanRequest,
    DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE, DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
};
use ha_types::DEFAULT_CEO_AGENT_KEY;
use pipeline_runtime::ontology::CompositeChip;
use std::path::PathBuf;
use pipeline_runtime::operators::parse_gate;


/// Pre-encoded per-task compact projection cache keyed by `(task_id, snapshot_version, live_stats_epoch)`.
/// Avoids re-serializing hundreds of unchanged tasks on every `/api/tasks` poll.
#[derive(Default)]
pub struct TaskProjectionBytesCache {
    entries: std::sync::Mutex<HashMap<String, CachedTaskProjectionBytes>>,
}

struct CachedTaskProjectionBytes {
    snapshot_version: u64,
    live_stats_epoch: u64,
    bytes: bytes::Bytes,
}

/// Hash the cheap scalar projection inputs; never serialize the full snapshot.
fn projection_snapshot_version(t: &ProjectedTask) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.snapshot.task_id.hash(&mut h);
    t.snapshot.updated_at.hash(&mut h);
    t.snapshot.owner_epoch.hash(&mut h);
    t.snapshot.delivery_version.hash(&mut h);
    t.snapshot.turn_count.hash(&mut h);
    t.snapshot.title.hash(&mut h);
    t.snapshot.current_owner.hash(&mut h);
    t.snapshot.agent_key.hash(&mut h);
    t.snapshot.project_id.hash(&mut h);
    t.snapshot.parent_task_id.hash(&mut h);
    t.snapshot.ticket_id.hash(&mut h);
    t.snapshot.progress_note.hash(&mut h);
    t.snapshot.directive.len().hash(&mut h);
    t.snapshot.output.len().hash(&mut h);
    t.snapshot.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()).hash(&mut h);
    t.snapshot.pending_approval.is_some().hash(&mut h);
    t.snapshot.archived.hash(&mut h);
    t.snapshot.plan_steps.len().hash(&mut h);
    for step in &t.snapshot.plan_steps {
        step.id.hash(&mut h);
        format!("{:?}", step.status).hash(&mut h);
        step.title.hash(&mut h);
    }
    format!("{:?}{:?}", t.snapshot.status, t.snapshot.stage).hash(&mut h);
    format!("{:?}", t.runtime_status).hash(&mut h);
    t.semantic_stage.hash(&mut h);
    t.waiting_on_timer.hash(&mut h);
    t.waiting_on_managed_exec.hash(&mut h);
    t.running_managed_exec_count.hash(&mut h);
    t.last_activity_at.hash(&mut h);
    t.last_execution_at.hash(&mut h);
    format!("{:?}", t.board_lane).hash(&mut h);
    t.available_operations.len().hash(&mut h);
    format!("{:?}", t.audit_advice).hash(&mut h);
    t.target_path.hash(&mut h);
    t.execution_phase.hash(&mut h);
    format!("{:?}", t.tree_effective_status).hash(&mut h);
    t.tree_descendant_count.hash(&mut h);
    t.tree_live_descendant_count.hash(&mut h);
    t.attributed_project_id.hash(&mut h);
    t.attributed_agent_key.hash(&mut h);
    format!("{:?}{:?}", t.stall_diagnosis, t.milestone).hash(&mut h);
    h.finish()
}

fn projection_live_stats_epoch(t: &ProjectedTask) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let s = &t.live_stats;
    s.provider_id.hash(&mut h);
    s.model.hash(&mut h);
    s.model_calls.hash(&mut h);
    s.tool_calls.hash(&mut h);
    s.input_tokens.hash(&mut h);
    s.output_tokens.hash(&mut h);
    s.cached_input_tokens.hash(&mut h);
    s.total_tokens.hash(&mut h);
    s.last_request_latency_ms.hash(&mut h);
    s.total_latency_ms.hash(&mut h);
    s.duration_ms.hash(&mut h);
    format!("{:?}", s).hash(&mut h);
    h.finish()
}

/// Compacts a `TaskSnapshot` for list/snapshot responses while preserving up to 24 active
/// (non-`Removed`) plan steps. Frozen `ha_operators::projection_op::compact_snapshot_for_list`
/// truncates `plan_steps` to 8 *before* filtering `Removed`, which caused SSE/poll oscillation.
pub fn compact_snapshot_for_list_preserving_active_plan(snap: &mut ha_types::TaskSnapshot) {
    let active_plan_steps: Vec<ha_types::PlanStep> = snap
        .plan_steps
        .iter()
        .filter(|s| s.status != ha_types::PlanStepStatus::Removed)
        .take(24)
        .map(|s| ha_types::PlanStep {
            id: s.id.clone(),
            title: s.title.chars().take(120).collect(),
            status: s.status.clone(),
            previous_title: None,
        })
        .collect();
    ha_operators::projection_op::compact_snapshot_for_list(snap);
    snap.checkpoint = None;
    snap.accounted_delivery_sources.clear();
    snap.consumed_delivery_ids.clear();
    snap.goal_patches.clear();
    if snap.prose_updates.len() > 8 {
        let drop_n = snap.prose_updates.len() - 8;
        snap.prose_updates.drain(0..drop_n);
    }
    for u in &mut snap.prose_updates {
        u.text = ha_operators::projection_op::truncate_chars(&u.text, 400);
    }
    snap.changed_files.truncate(32);
    snap.plan_steps = active_plan_steps;
}

/// Inputs for appending a chat message that carries presentation cards.
pub struct ChatPresentationsAppendInput<'a> {
    pub role: &'a str,
    pub content: &'a str,
    pub agent_key: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: &'a [ImageAttachment],
    pub presentations: Option<Value>,
    pub hide_fallback_content: bool,
}

/// Inputs for appending a chat message with delivery id and provider metadata.
pub(crate) struct ChatDeliveryAppendInput<'a> {
    pub role: &'a str,
    pub content: &'a str,
    pub agent_key: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: &'a [ImageAttachment],
    pub delivery_event_id: Option<&'a str>,
    pub provider_id: Option<&'a str>,
}

impl KernelRuntime {
    /// Serialize one compact list projection through the byte cache. Returned `Bytes` are
    /// ref-counted and concatenated directly into list responses without re-encoding.
    pub fn compact_task_projection_json_bytes(&self, mut t: ProjectedTask) -> bytes::Bytes {
        let task_id = t.snapshot.task_id.clone();
        let snapshot_version = projection_snapshot_version(&t);
        let live_stats_epoch = projection_live_stats_epoch(&t);
        if let Ok(cache) = self.projection_caches.task_projection_bytes_cache.entries.lock() {
            if let Some(entry) = cache.get(&task_id) {
                if entry.snapshot_version == snapshot_version
                    && entry.live_stats_epoch == live_stats_epoch
                {
                    return entry.bytes.clone();
                }
            }
        }
        compact_snapshot_for_list_preserving_active_plan(&mut t.snapshot);
        let value = serde_json::to_value(&t)
            .map(|v| ha_operators::projection_op::enrich_task_projection_json(v, &t.snapshot))
            .unwrap_or_else(|_| serde_json::json!({}));
        let encoded = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
        let bytes = bytes::Bytes::from(encoded);
        if let Ok(mut cache) = self.projection_caches.task_projection_bytes_cache.entries.lock() {
            if cache.len() > 4096 {
                cache.clear();
            }
            cache.insert(
                task_id,
                CachedTaskProjectionBytes {
                    snapshot_version,
                    live_stats_epoch,
                    bytes: bytes.clone(),
                },
            );
        }
        bytes
    }
}

/// Live subscription plus ordered reconnect catch-up resolved under the relay ring lock.
pub struct SseResume {
    pub rx: broadcast::Receiver<ha_types::SseFrame>,
    pub replay: Vec<ha_types::SseFrame>,
    pub latest_seq: u64,
    pub gap: Option<ha_types::SseReplayGap>,
}

pub(crate) struct ChatAppendInSession<'a> {
    pub role: &'a str,
    pub content: &'a str,
    pub agent_key: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: &'a [ImageAttachment],
    pub delivery_event_id: Option<&'a str>,
    pub provider_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
}

#[path = "project_center.rs"]
mod project_center;
pub use ha_types::{
    AgentNode, CallChainStallDiagnosis, FoldedChatSnapshot, ProjectNode, TaskConclusionMeta,
    TaskLiveStats, WorkspaceNode, WorkspaceRegistry,
};
pub use project_center::ProjectCenterOptions;

pub const DEFAULT_STALL_SUSPECT_SECS: u64 =
    DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.default_stall_suspect_secs;

#[derive(Debug, Clone)]
pub(crate) struct DeliverableMemoEntry {
    pub(crate) updated_at: String,
    pub(crate) owner_epoch: u64,
    pub(crate) journal_stamp: Option<(u64, u128)>,
    pub(crate) report_stamp: Option<(u64, u128)>,
    pub(crate) chat_stamp: Option<(u64, u128)>,
    pub(crate) deliverable_content: Option<String>,
    pub(crate) full_content_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTask {
    #[serde(flatten)]
    pub snapshot: TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_fire_at: Option<String>,
    #[serde(default)]
    pub waiting_on_timer: bool,
    #[serde(default)]
    pub waiting_on_managed_exec: bool,
    #[serde(default)]
    pub running_managed_exec_count: usize,
    #[serde(default)]
    pub live_stats: TaskLiveStats,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_activity_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_execution_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_diagnosis: Option<CallChainStallDiagnosis>,
    pub board_lane: ha_operators::fsm::BoardLane,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_operations: Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_advice: Option<crate::ApprovalAuditAdvice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_effective_status: Option<TaskStatus>,
    #[serde(default)]
    pub tree_descendant_count: usize,
    #[serde(default)]
    pub tree_live_descendant_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributed_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributed_agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<ha_types::TaskMilestoneProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_checkpoint_compaction_status: Option<ha_types::CheckpointCompactionStatus>,
}

#[derive(Debug, Clone, Copy, Default)]
struct DescendantSummary {
    total: usize,
    live: usize,
    has_waiting_human: bool,
    has_blocked_waiting_human: bool,
    has_live_auditor: bool,
    has_live_reviewer: bool,
    has_rejected_reviewer: bool,
}

impl DescendantSummary {
    #[inline]
    fn fold_child(
        &mut self,
        st: &crate::TaskSchedulerState,
        child: &TaskSnapshot,
        child_sub: DescendantSummary,
    ) {
        let eff = KernelRuntime::effective_task_status_in_state(st, child);
        let is_live = ha_operators::status_projection_op::is_execution_active_task_status(eff);
        let waiting_human = is_human_approval_required_in_state(st, child);
        self.total += 1 + child_sub.total;
        self.live += usize::from(is_live) + child_sub.live;
        self.has_waiting_human |= waiting_human || child_sub.has_waiting_human;
        self.has_blocked_waiting_human |=
            (waiting_human && eff == TaskStatus::Blocked) || child_sub.has_blocked_waiting_human;
        self.has_live_auditor |= (is_live
            && child.subagent_role == Some(ha_types::SubagentRole::Auditor))
            || child_sub.has_live_auditor;
        self.has_live_reviewer |= (is_live
            && child.subagent_role == Some(ha_types::SubagentRole::Reviewer))
            || child_sub.has_live_reviewer;
        self.has_rejected_reviewer |=
            is_rejected_reviewer_task_in_state(st, child) || child_sub.has_rejected_reviewer;
    }
}

fn summarize_descendants_bfs(
    st: &crate::TaskSchedulerState,
    root_id: &str,
    children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
) -> DescendantSummary {
    let mut summary = DescendantSummary::default();
    let mut queue = std::collections::VecDeque::new();
    let mut seen: HashSet<&str> = HashSet::new();
    seen.insert(root_id);
    queue.push_back(root_id);
    while let Some(cur) = queue.pop_front() {
        if let Some(children) = children_by_parent.get(cur) {
            for child in children {
                if seen.insert(child.task_id.as_str()) {
                    summary.fold_child(st, child, DescendantSummary::default());
                    queue.push_back(child.task_id.as_str());
                }
            }
        }
    }
    summary
}

fn compute_descendant_summary_memo<'a>(
    st: &crate::TaskSchedulerState,
    node_id: &'a str,
    children_by_parent: &HashMap<&'a str, Vec<&'a TaskSnapshot>>,
    state: &mut HashMap<&'a str, u8>,
    memo: &mut HashMap<&'a str, Option<DescendantSummary>>,
) -> Option<DescendantSummary> {
    match state.get(node_id).copied() {
        Some(2) => return memo.get(node_id).copied().flatten(),
        Some(1) => return None, // Cycle detected: caller falls back to cycle-safe BFS
        _ => {}
    }
    state.insert(node_id, 1);
    let mut summary = DescendantSummary::default();
    if let Some(children) = children_by_parent.get(node_id) {
        for child in children {
            let cid = child.task_id.as_str();
            let Some(child_sub) =
                compute_descendant_summary_memo(st, cid, children_by_parent, state, memo)
            else {
                state.insert(node_id, 2);
                memo.insert(node_id, None);
                return None;
            };
            summary.fold_child(st, child, child_sub);
        }
    }
    state.insert(node_id, 2);
    memo.insert(node_id, Some(summary));
    Some(summary)
}

fn resolve_descendant_summary<'a>(
    st: &crate::TaskSchedulerState,
    node_id: &'a str,
    children_by_parent: &HashMap<&'a str, Vec<&'a TaskSnapshot>>,
    state: &mut HashMap<&'a str, u8>,
    memo: &mut HashMap<&'a str, Option<DescendantSummary>>,
) -> DescendantSummary {
    if !children_by_parent.contains_key(node_id) {
        return DescendantSummary::default();
    }
    compute_descendant_summary_memo(st, node_id, children_by_parent, state, memo)
        .unwrap_or_else(|| summarize_descendants_bfs(st, node_id, children_by_parent))
}

fn is_human_approval_required_in_state(st: &crate::TaskSchedulerState, snap: &TaskSnapshot) -> bool {
    let eff = KernelRuntime::effective_task_status_in_state(st, snap);
    ha_operators::subjects::s11_runtime_projection_plan::is_human_approval_required_pure(eff, snap)
}

fn has_rejected_review_receipt(snap: &TaskSnapshot) -> bool {
    snap.review_receipts
        .iter()
        .any(|r| r.verdict.eq_ignore_ascii_case("rejected"))
}

fn is_rejected_reviewer_task_in_state(st: &crate::TaskSchedulerState, snap: &TaskSnapshot) -> bool {
    if !matches!(
        snap.subagent_role,
        Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
    ) {
        return false;
    }
    has_rejected_review_receipt(snap)
        || KernelRuntime::effective_task_status_in_state(st, snap) == TaskStatus::Failed
}

fn resolve_projected_execution_phase(
    st: &crate::TaskSchedulerState,
    snap: &TaskSnapshot,
    desc_summary: &DescendantSummary,
    children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
) -> &'static str {
    let is_worker = snap.subagent_role == Some(ha_types::SubagentRole::Worker);
    let parent_rejected = is_worker
        && snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| st.tasks.get(pid))
            .map(|v| v.as_ref())
            .is_some_and(has_rejected_review_receipt);
    let prior_sibling_rejected = is_worker
        && snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| children_by_parent.get(pid))
            .is_some_and(|siblings| {
                siblings.iter().any(|s| {
                    s.task_id != snap.task_id
                        && is_rejected_reviewer_task_in_state(st, s)
                        && (snap.created_at.is_empty()
                            || s.created_at.is_empty()
                            || s.created_at <= snap.created_at)
                })
            });
    ha_operators::subjects::s11_runtime_projection_plan::resolve_projected_execution_phase_pure(
        snap.subagent_role,
        (desc_summary.has_live_auditor, desc_summary.has_live_reviewer),
        (
            parent_rejected,
            prior_sibling_rejected,
            has_rejected_review_receipt(snap),
            desc_summary.has_rejected_reviewer,
        ),
    )
}

impl KernelRuntime {
    /// Project historical and live inputs through the same source rules as model assembly.
    /// Only the response copy receives display fields. Journal evidence stays intact.
    pub fn project_task_journal_tail(
        &self,
        task_id: &str,
        max_entries: usize,
    ) -> Result<Vec<ha_types::JournalEntry>, ha_types::KernelError> {
        let mut entries = self.read_task_journal_tail(task_id, max_entries);
        for entry in entries.iter_mut().filter(|entry| entry.kind == "task.input") {
            let source = crate::turn_loop::task_input_spec(entry)?;
            entry.data.insert("source".into(), json!(source.source));
            entry
                .data
                .insert("isHumanOrigin".into(), json!(source.is_human_origin));
            entry
                .data
                .insert("uiTagLabel".into(), json!(source.ui_tag_label));
        }
        Ok(entries)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<ha_types::SseFrame> {
        self.relay_handles.event_tx.subscribe()
    }

    /// Process-lifetime identity emitted in SSE handshakes so reconnecting clients detect restarts.
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    pub fn sse_latest_seq(&self) -> u64 {
        self.relay_handles
            .replay_ring
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest_seq()
    }

    /// Emit one typed runtime event, pre-encoding its JSON payload exactly once into an immutable
    /// `SseFrame` and appending it to the ordered replay ring before broadcasting.
    pub fn broadcast_update_typed<T: Serialize>(
        &self,
        kind: &'static str,
        scope: ha_types::EventScope,
        payload: &T,
    ) {
        if ha_config::should_event_bump_tasks_version(kind) {
            self.bump_tasks_version();
        }
        let mut ring = self
            .relay_handles
            .replay_ring
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let seq = ring.allocate_seq();
        let frame = match ha_types::SseFrame::encode(seq, kind, scope, payload) {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("[sse] failed to encode `{kind}` event seq={seq}: {err}");
                return;
            }
        };
        ring.push(frame.clone());
        if self.relay_handles.event_tx.receiver_count() > 0 {
            drop(self.relay_handles.event_tx.send(frame));
        }
    }

    pub fn broadcast_update(&self, kind: &str, payload: Value) {
        let row = ha_config::lookup_runtime_event(kind);
        debug_assert!(
            row.is_some(),
            "unregistered runtime event `{kind}` missing from ha_config::RUNTIME_EVENTS_TABLE"
        );
        let static_kind = row.map(|r| r.event).unwrap_or("unknown");
        let bumps_version = row.is_some_and(|r| r.bumps_tasks_version);
        let payload = if bumps_version || static_kind == "task.model_switched" {
            self.enrich_task_updated_payload(payload, bumps_version)
        } else {
            payload
        };
        let project_id = payload
            .get("projectId")
            .or_else(|| payload.get("project_id"))
            .and_then(Value::as_str);
        let agent_key = payload
            .get("agentKey")
            .or_else(|| payload.get("agent_key"))
            .and_then(Value::as_str);
        let scope = ha_types::EventScope::from_project_agent(project_id, agent_key);
        self.broadcast_update_typed(static_kind, scope, &payload);
    }

    /// Single canonical task-lifecycle SSE envelope: every broadcast registered with
    /// `bumps_tasks_version = true` (plus `task.model_switched`) is enriched in one choke point
    /// with the authoritative projected `task` snapshot, exact monotonic `tasksVersion`, and
    /// `projection` (`AuthoritativeStatusProjection` from `S11_BOARD_PROJECTION`) so UI updates
    /// worker counts in real time from a single authoritative source.
    fn enrich_task_updated_payload(&self, mut payload: Value, bumps_version: bool) -> Value {
        // Projection takes workspace/scheduler/exec read locks; probe non-blockingly and drop
        // each guard immediately so callers holding any write lock degrade without deadlocking.
        if self.workspaces_state.try_read().is_err()
            || self.scheduler_state.try_read().is_err()
            || self.exec_pool_state.try_read().is_err()
        {
            return payload;
        }
        let Some(obj) = payload.as_object_mut() else {
            return payload;
        };
        if let Some(tid) = obj
            .get("taskId")
            .or_else(|| obj.get("task_id"))
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            if !obj.contains_key("task") {
                if let Some(mut projected) = self.get_task(&tid) {
                    compact_snapshot_for_list_preserving_active_plan(&mut projected.snapshot);
                    projected.snapshot.prose_updates.clear();
                    if let Ok(task_val) = serde_json::to_value(&projected) {
                        obj.insert("task".into(), task_val);
                    }
                }
            }
        }
        let next_tasks_version = if bumps_version {
            self.tasks_version().saturating_add(1)
        } else {
            self.tasks_version()
        };
        if !obj.contains_key("tasksVersion") {
            // `broadcast_update_typed` bumps `tasks_version` exactly once for events registered
            // with `bumps_tasks_version = true`, so the envelope carries the exact watermark the
            // subsequent HTTP snapshot will report.
            obj.insert("tasksVersion".into(), Value::from(next_tasks_version));
        }
        if !obj.contains_key("projection") {
            let proj = self.authoritative_status_projection();
            let tasks_ver = obj
                .get("tasksVersion")
                .and_then(Value::as_u64)
                .unwrap_or(next_tasks_version);
            if let Ok(mut proj_val) = serde_json::to_value(&proj) {
                if let Some(proj_obj) = proj_val.as_object_mut() {
                    proj_obj.insert("tasksVersion".into(), Value::from(tasks_ver));
                }
                obj.insert("projection".into(), proj_val);
            }
        }
        payload
    }

    /// Single producer for effective model-route switches: all call sites (single-task switch,
    /// live routing epoch sync, stream failover switch) emit the same `task.model_switched` event
    /// and the `broadcast_update` choke point attaches the authoritative inline `ProjectedTask`
    /// plus the monotonic `tasksVersion`.
    pub(crate) fn emit_task_model_switched(&self, task_id: &str, mut payload: Value) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("taskId".into(), Value::String(task_id.to_string()));
        }
        self.broadcast_update("task.model_switched", payload);
    }

    /// Subscribe to live frames and resolve ordered catch-up for a reconnect cursor.
    ///
    /// The subscription is opened before reading the ring: any frame that races into both
    /// the ring and the broadcast receiver is deduplicated by sequence on the stream side.
    pub fn resume_sse_frames(&self, since_seq: Option<u64>) -> SseResume {
        let rx = self.subscribe_events();
        let ring = self
            .relay_handles
            .replay_ring
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let latest_seq = ring.latest_seq();
        let (replay, gap) = match since_seq {
            None => (Vec::new(), None),
            Some(since) => match ring.replay_since(since) {
                ha_types::SseReplayOutcome::Replay { frames, .. } => (frames, None),
                ha_types::SseReplayOutcome::Gap(gap) => (Vec::new(), Some(gap)),
            },
        };
        SseResume {
            rx,
            replay,
            latest_seq,
            gap,
        }
    }

    /// Single Authoritative In-Memory Execution Truth (唯一内存态运行状态出口).
    pub(crate) fn effective_task_status_in_state(
        st: &crate::TaskSchedulerState,
        t: &TaskSnapshot,
    ) -> TaskStatus {
        ha_operators::status_projection_op::resolve_effective_task_status(
            t.status,
            st.active.contains(&t.task_id),
            st.queue.iter().any(|id| id == &t.task_id),
        )
    }


    pub(crate) fn delivery_blocked_reason(&self, task: &TaskSnapshot) -> Option<String> {
        if task.archived || task.stage == Some(TaskStage::Closed) {
            return None;
        }
        self.evaluate_task_delivery_acceptance(
            &task.task_id,
            ha_operators::review_op::AcceptanceConsumer::AvailableOperations,
            task.delivery_outcome,
        )
        .into_result()
        .err()
    }

    pub(crate) fn project_task_owned(&self, effective: TaskSnapshot) -> ProjectedTask {
        self.project_tasks_batch(vec![effective])
            .into_iter()
            .next()
            .expect("project_tasks_batch preserves input length")
    }

    /// Single-pass $O(N)$ batch task projection: acquires locks in canonical order
    /// (`workspaces -> scheduler -> exec_pool -> provider -> task_live_stats`),
    /// loads `TicketLedgerIndex` ONCE, and memoizes descendant tree aggregations in $O(N)$ across
    /// the entire batch without per-task BFS allocations.
    pub(crate) fn project_tasks_batch(&self, snaps: Vec<TaskSnapshot>) -> Vec<ProjectedTask> {
        if snaps.is_empty() {
            return Vec::new();
        }
        let now_unix_ms = chrono::Utc::now().timestamp_millis();
        let ticket_idx = self.load_ticket_ledger_index();
        let ws_st = self.read_workspaces();
        let st = self.read_scheduler();
        let exec_pool = self.read_exec_pool();
        let prov = self.read_provider();
        let stats_map = self
            .task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut earliest_timer_by_task: HashMap<&str, &TimerScheduleRecord> = HashMap::new();
        for tmr in exec_pool.pending_timers.values() {
            let Some(tid) = tmr.task_id.as_deref() else {
                continue;
            };
            earliest_timer_by_task
                .entry(tid)
                .and_modify(|cur| {
                    if tmr.fire_at < cur.fire_at {
                        *cur = tmr;
                    }
                })
                .or_insert(tmr);
        }
        let timer_task_ids: HashSet<&str> = earliest_timer_by_task.keys().copied().collect();
        let mut running_exec_label_by_task: HashMap<&str, String> = HashMap::new();
        for job in exec_pool.managed_exec_jobs.values() {
            if !Self::is_managed_exec_pending(job) {
                continue;
            }
            let label = job
                .purpose
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| job.command.trim());
            if !label.is_empty() {
                running_exec_label_by_task
                    .entry(job.task_id.as_str())
                    .or_insert_with(|| parse_gate::truncate_chars(label, 72, "…").0);
            }
        }
        let managed_exec_counts = Self::pending_managed_exec_task_counts_in_state(&exec_pool);
        let mut known_project_ids: HashSet<String> = HashSet::new();
        let mut known_agent_keys: HashSet<String> = HashSet::new();
        for p in &ws_st.workspaces.global_projects {
            known_project_ids.insert(p.id.clone());
            for a in &p.agents {
                known_agent_keys.insert(a.key.clone());
            }
        }
        for w in &ws_st.workspaces.workspaces {
            for p in &w.projects {
                known_project_ids.insert(p.id.clone());
                for a in &p.agents {
                    known_agent_keys.insert(a.key.clone());
                }
            }
        }
        let mut live_children_flags: HashMap<&str, (bool, bool)> = HashMap::new();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> =
            HashMap::with_capacity(st.tasks.len() / 2);
        for child in st.tasks.values() {
            if child.archived {
                continue;
            }
            let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            children_by_parent.entry(pid).or_default().push(child);
            if matches!(
                Self::effective_task_status_in_state(&st, child),
                TaskStatus::Created
                    | TaskStatus::Queued
                    | TaskStatus::Running
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            ) {
                let entry = live_children_flags.entry(pid).or_insert((false, false));
                entry.0 = true;
                entry.1 |= child.subagent_role == Some(ha_types::SubagentRole::Reviewer);
            }
        }

        let mut desc_visit_state: HashMap<&str, u8> =
            HashMap::with_capacity(children_by_parent.len());
        let mut desc_memo: HashMap<&str, Option<DescendantSummary>> =
            HashMap::with_capacity(children_by_parent.len());
        for &parent_id in children_by_parent.keys() {
            let _ignored = compute_descendant_summary_memo(
                &st,
                parent_id,
                &children_by_parent,
                &mut desc_visit_state,
                &mut desc_memo,
            );
        }

        snaps
            .into_iter()
            .map(|mut effective| {
                let eff = Self::effective_task_status_in_state(&st, &effective);
                effective.status = eff;
                let is_active = eff == TaskStatus::Running;
                let is_queued = eff == TaskStatus::Queued;
                let running_managed_exec_count = managed_exec_counts
                    .get(&effective.task_id)
                    .copied()
                    .unwrap_or(0);
                let waiting_on_timer =
                    !is_active && timer_task_ids.contains(effective.task_id.as_str());
                let waiting_on_managed_exec = !is_active && running_managed_exec_count > 0;
                let audit_advice = st.approval_audits.get(&effective.task_id).cloned();
                normalize_non_waiting_task_owner(&mut effective);
                let is_hold_state = matches!(
                    effective.status,
                    TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
                );
                let runtime_status =
                    ha_operators::subjects::s11_projection::project_task_runtime_status(
                        is_active,
                        waiting_on_timer || waiting_on_managed_exec,
                        is_queued,
                        is_hold_state,
                    )
                    .expect("TASK_RUNTIME_STATUS_PROJECTION_TABLE covers all combinations");
                let eff_routing =
                    self.effective_provider_routing_for_project_in_state(
                        &ws_st,
                        &prov,
                        effective.project_id.as_deref(),
                    );
                let tmw_override_map = (effective.parent_task_id.is_some()
                    && ha_operators::runtime_wire_op::is_tech_master_lineage_overridable_role_key(
                        ha_operators::provider_routing_op::role_routing_key_for_task(&effective),
                    )
                    && crate::provider_router::is_task_under_tech_master_lineage_in_map(
                        &st.tasks,
                        &effective,
                    ))
                .then(|| {
                    eff_routing
                        .subagent_defaults
                        .get("tech_master_worker")
                        .map(|tmw| {
                            let mut cloned = eff_routing.subagent_defaults.clone();
                            cloned.insert("worker".to_string(), tmw.clone());
                            cloned.insert("implicit".to_string(), tmw.clone());
                            cloned
                        })
                })
                .flatten();
                let ctx_subagent_defaults = tmw_override_map
                    .as_ref()
                    .unwrap_or(&eff_routing.subagent_defaults);
                let ctx = CallChainStallPlanContext {
                    tasks: &st.tasks,
                    active: &st.active,
                    queue: &st.queue,
                    stats_map: &stats_map,
                    timer_task_ids: &timer_task_ids,
                    children_by_parent: &children_by_parent,
                    snap: &effective,
                    subagent_defaults: ctx_subagent_defaults,
                    provider_pool: &prov.provider_pool,
                    default_provider_id: eff_routing.default_provider.as_deref(),
                    default_model_id: eff_routing.default_model.as_deref(),
                    fallback_endpoint_model: &self.config.default_endpoint.model,
                };
                let stall_out = s11_callchain_stall_and_live_stats_plan()
                    .run(
                        &ctx,
                        CallChainStallPlanRequest {
                            waiting_on_timer: waiting_on_timer || waiting_on_managed_exec,
                            threshold_secs: DEFAULT_STALL_SUSPECT_SECS,
                            now_unix_ms,
                        },
                    )
                    .expect("S11CallChainStallAndLiveStatsPlan is infallible");
                let (has_live_subtasks, has_live_reviewer) = live_children_flags
                    .get(effective.task_id.as_str())
                    .copied()
                    .unwrap_or((false, false));
                let live_peer_ids = Self::live_delegated_peer_ids_in_state(&st, &effective.task_id);
                let has_live_delegated_peer = !live_peer_ids.is_empty();
                let live_tickets: Vec<&ha_types::TicketRecord> = ticket_idx
                    .live_outgoing_by_from_task
                    .get(effective.task_id.as_str())
                    .into_iter()
                    .flatten()
                    .filter_map(|&i| ticket_idx.all.get(i))
                    .filter(|t| Self::is_outgoing_ticket_still_live_in_state(&st, t))
                    .collect();
                let has_live_outgoing_ticket = !live_tickets.is_empty();
                let earliest_timer = earliest_timer_by_task.get(effective.task_id.as_str()).copied();
                let timer_summary = earliest_timer.and_then(|tmr| {
                    let r = tmr.reason.trim();
                    if !r.is_empty() {
                        Some(r)
                    } else {
                        tmr.title.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    }
                });
                let live_child_titles = |reviewer_only: bool| -> Option<String> {
                    let kids = children_by_parent.get(effective.task_id.as_str())?;
                    let matching: Vec<&&TaskSnapshot> = kids
                        .iter()
                        .filter(|child| {
                            matches!(
                                Self::effective_task_status_in_state(&st, child),
                                TaskStatus::Created
                                    | TaskStatus::Queued
                                    | TaskStatus::Running
                                    | TaskStatus::Waiting
                                    | TaskStatus::Blocked
                            ) && (!reviewer_only
                                || child.subagent_role == Some(ha_types::SubagentRole::Reviewer))
                        })
                        .collect();
                    let first = matching.first()?;
                    let title = parse_gate::truncate_chars(first.title.trim(), 56, "…").0;
                    if matching.len() > 1 {
                        Some(format!("{title} 等 {} 项", matching.len()))
                    } else {
                        Some(title)
                    }
                };
                let live_child_summary = has_live_subtasks
                    .then(|| live_child_titles(false))
                    .flatten();
                let live_reviewer_summary = has_live_reviewer
                    .then(|| live_child_titles(true))
                    .flatten();
                let delegated_peer_summary = live_peer_ids.first().and_then(|pid| {
                    let peer = st.tasks.get(pid)?;
                    let peer_eff = Self::effective_task_status_in_state(&st, peer);
                    let peer_stage = if peer_eff == TaskStatus::Running {
                        "执行中"
                    } else if earliest_timer_by_task.contains_key(pid.as_str()) {
                        "等待定时唤醒"
                    } else if managed_exec_counts.get(pid).copied().unwrap_or(0) > 0 {
                        "等待后台命令"
                    } else if peer_eff == TaskStatus::Waiting {
                        "等待中"
                    } else if peer_eff == TaskStatus::Blocked {
                        "受阻待协调"
                    } else if peer_eff == TaskStatus::Queued {
                        "排队中"
                    } else {
                        "处理中"
                    };
                    let title = parse_gate::truncate_chars(peer.title.trim(), 52, "…").0;
                    if live_peer_ids.len() > 1 {
                        Some(format!("{title}（{peer_stage}）等 {} 项", live_peer_ids.len()))
                    } else {
                        Some(format!("{title}（{peer_stage}）"))
                    }
                });
                let outgoing_ticket_summary = live_tickets.first().map(|tkt| {
                    let title = parse_gate::truncate_chars(tkt.title.trim(), 48, "…").0;
                    if live_tickets.len() > 1 {
                        Some(format!("{} {title} 等 {} 个工单", tkt.ticket_id, live_tickets.len()))
                    } else {
                        Some(format!("{} {title}", tkt.ticket_id))
                    }
                }).flatten();
                let is_paused = Self::is_task_inference_paused_in_state(&st, &effective);
                let engineering_delivery_blocked_reason =
                    if effective.archived || effective.stage == Some(TaskStage::Closed) {
                        None
                    } else {
                        self.evaluate_snapshot_delivery_indexed(
                            (&st, &children_by_parent, &ticket_idx),
                            &effective,
                            ha_operators::review_op::AcceptanceConsumer::AvailableOperations,
                            effective.delivery_outcome,
                            false,
                        )
                        .into_result()
                        .err()
                    };
                let wait_ctx = resolve_projected_task_wait_context(
                    &effective,
                    ProjectedWaitInputs {
                        waiting_on_timer,
                        timer_fire_at: earliest_timer.map(|tmr| tmr.fire_at.as_str()),
                        timer_summary,
                        pending_managed_exec_count: if is_active { 0 } else { running_managed_exec_count },
                        managed_exec_summary: running_exec_label_by_task
                            .get(effective.task_id.as_str())
                            .map(String::as_str),
                        has_live_subtasks,
                        has_live_reviewer,
                        live_child_summary: live_child_summary.as_deref(),
                        live_reviewer_summary: live_reviewer_summary.as_deref(),
                        has_live_delegated_peer,
                        delegated_peer_summary: delegated_peer_summary.as_deref(),
                        has_live_outgoing_ticket,
                        outgoing_ticket_summary: outgoing_ticket_summary.as_deref(),
                    },
                );
                let semantic_stage = wait_ctx.semantic_stage;
                let wait_detail = wait_ctx.wait_detail;
                let wait_fire_at = wait_ctx.wait_fire_at;
                let is_agent_issued = effective
                    .creator_id
                    .as_deref()
                    .map(|c| !c.trim().is_empty() && c != "user")
                    .unwrap_or(false);
                let board_lane = ha_operators::fsm::classify_board_lane(&effective);
                let available_operations = ha_operators::fsm::enabled_task_operations(
                    &effective,
                    &ha_operators::fsm::TaskOpContext {
                        is_agent_issued,
                        has_live_subtasks: has_live_subtasks || has_live_delegated_peer,
                        waiting_on_timer,
                        waiting_on_managed_exec,
                        is_paused,
                        caller_role: None,
                        approval_channel: None,
                        engineering_delivery_blocked_reason,
                    },
                );
                let desc_summary = if let Some(parent_key) = children_by_parent
                    .get_key_value(effective.task_id.as_str())
                    .map(|(&k, _)| k)
                {
                    resolve_descendant_summary(
                        &st,
                        parent_key,
                        &children_by_parent,
                        &mut desc_visit_state,
                        &mut desc_memo,
                    )
                } else {
                    DescendantSummary::default()
                };
                let tree_descendant_count = desc_summary.total;
                let tree_live_descendant_count = desc_summary.live;
                let tree_effective_status =
                    ha_operators::subjects::s11_runtime_projection_plan::tree_effective_task_status(
                        effective.status,
                        tree_live_descendant_count,
                        is_human_approval_required_in_state(&st, &effective),
                        desc_summary.has_waiting_human,
                        effective.status == TaskStatus::Blocked,
                        desc_summary.has_blocked_waiting_human,
                    );
                let execution_phase = resolve_projected_execution_phase(
                    &st,
                    &effective,
                    &desc_summary,
                    &children_by_parent,
                )
                .to_string();
                let target_path = effective
                    .pending_approval
                    .as_ref()
                    .filter(|a| a.kind == ha_types::ApprovalKind::Permission)
                    .and_then(|a| ha_operators::tool_ops::extract_outside_workspace_path(&a.reason));
                let (mut attributed_project_id, mut attributed_agent_key) =
                    ha_operators::status_projection_op::attribute_task_scope(
                        &effective,
                        &known_project_ids,
                        &known_agent_keys,
                    );
                if ha_types::is_global_project(&attributed_project_id) {
                    let owning_pid =
                        Self::resolve_task_owning_project_in_state(&ws_st, &st, &effective, None);
                    if !ha_types::is_global_project(&owning_pid)
                        && known_project_ids.contains(&owning_pid)
                    {
                        attributed_project_id = owning_pid.clone();
                        let same_proj_explicit = ha_types::agent_key_for_project(
                            &owning_pid,
                            ha_types::ConsoleAgentRole::Explicit,
                        );
                        if known_agent_keys.contains(&same_proj_explicit) {
                            attributed_agent_key = same_proj_explicit;
                        }
                    }
                }
                let milestone = ha_operators::subjects::s11_session_live_projection::s11_subagent_milestone_plan()
                    .run(
                        &ha_operators::subjects::s11_session_live_projection::SubagentMilestonePlanContext {
                            snap: &effective,
                            live_stats: &stall_out.live_stats,
                            stall_diagnosis: stall_out.stall_diagnosis.as_ref(),
                            semantic_stage: &semantic_stage,
                        },
                        ha_operators::subjects::s11_session_live_projection::SubagentMilestonePlanRequest {
                            has_live_reviewer,
                            waiting_on_timer: waiting_on_timer || waiting_on_managed_exec,
                            has_live_descendants: tree_live_descendant_count > 0,
                            runtime_busy: runtime_status == ha_types::AgentRuntimeStatus::Busy,
                            summary_max_chars: 260,
                        },
                    )
                    .ok();
                let active_checkpoint_compaction_status = effective
                    .active_checkpoint_id
                    .as_deref()
                    .and_then(|cid| effective.checkpoints.iter().rev().find(|c| c.checkpoint_id == cid))
                    .or_else(|| effective.checkpoint.as_ref())
                    .map(|c| c.compaction_status);
                ProjectedTask {
                    snapshot: effective,
                    runtime_status,
                    semantic_stage,
                    wait_detail,
                    wait_fire_at,
                    waiting_on_timer,
                    waiting_on_managed_exec,
                    running_managed_exec_count: if is_active { 0 } else { running_managed_exec_count },
                    live_stats: stall_out.live_stats,
                    last_activity_at: stall_out.last_activity_at,
                    last_execution_at: stall_out.last_execution_at,
                    stall_diagnosis: stall_out.stall_diagnosis,
                    board_lane,
                    available_operations,
                    audit_advice,
                    target_path,
                    execution_phase: Some(execution_phase),
                    tree_effective_status: Some(tree_effective_status),
                    tree_descendant_count,
                    tree_live_descendant_count,
                    attributed_project_id: Some(attributed_project_id),
                    attributed_agent_key: Some(attributed_agent_key),
                    milestone,
                    active_checkpoint_compaction_status,
                }
            })
            .collect()
    }

    pub fn record_task_live_tool_step(
        &self,
        task_id: &str,
        event_kind: &str,
        succeeded: Option<bool>,
        event_ts: &str,
        step: ha_types::LiveToolStep,
        formatted_label: &str,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, succeeded);
        let is_execution_activity = ha_operators::fsm::is_execution_activity_event(event_kind);
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            ha_operators::subjects::s11_session_live_projection::advance_task_live_tool_step(
                entry,
                step,
                3,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
                formatted_label,
            );
            advance_task_real_progress_stats(
                entry,
                is_progress,
                is_execution_activity,
                event_ts,
                None,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
            );
            entry.last_activity_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
    }

    pub(crate) fn record_task_real_progress(
        &self,
        task_id: &str,
        event_kind: &str,
        succeeded: Option<bool>,
        event_ts: &str,
        step_label: Option<&str>,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, succeeded);
        let is_execution_activity = ha_operators::fsm::is_execution_activity_event(event_kind);
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            advance_task_real_progress_stats(
                entry,
                is_progress,
                is_execution_activity,
                event_ts,
                step_label,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
            );
            entry.last_activity_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
    }

    pub(crate) fn record_task_execution_activity(
        &self,
        task_id: &str,
        event_kind: &str,
        event_ts: &str,
        step_label: Option<&str>,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, None);
        let is_execution_activity = ha_operators::fsm::is_execution_activity_event(event_kind);
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            advance_task_real_progress_stats(
                entry,
                is_progress,
                is_execution_activity,
                event_ts,
                step_label,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
            );
            entry.last_execution_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
    }

    pub(crate) fn attach_live_activity_fields(&self, task_id: &str, payload: &mut Value) {
        if let Some(ls) = self.snapshot_task_live_stats(task_id) {
            if let Some(ref ts) = ls.last_activity_at {
                payload["lastActivityAt"] = Value::String(ts.clone());
            }
            if let Some(ref ts) = ls.last_execution_at {
                payload["lastExecutionAt"] = Value::String(ts.clone());
            }
            payload["liveStats"] = json!(ls);
        }
    }

    pub(crate) fn snapshot_task_live_stats(&self, task_id: &str) -> Option<TaskLiveStats> {
        self.task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
            .cloned()
    }

    pub(crate) fn note_task_live_step_label(&self, task_id: &str, step_label: &str) {
        let trimmed = step_label.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        entry.last_step_label = Some(
            trimmed
                .chars()
                .take(DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars)
                .collect(),
        );
    }

    fn update_task_live_endpoint(
        &self,
        task_id: &str,
        provider_id: &str,
        model: &str,
        on_model_update: impl FnOnce(&mut TaskLiveStats),
    ) {
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        if !provider_id.trim().is_empty() {
            entry.provider_id = Some(provider_id.trim().to_string());
        }
        if !model.trim().is_empty() {
            entry.model = Some(model.trim().to_string());
            on_model_update(entry);
        }
    }

    pub(crate) fn note_task_live_endpoint(&self, task_id: &str, provider_id: &str, model: &str) {
        self.update_task_live_endpoint(task_id, provider_id, model, |entry| {
            entry.last_step_label = Some(format!("等待模型推理（{}）", model.trim()));
        });
    }

    pub(crate) fn refresh_task_live_endpoint_for_routing(
        &self,
        task_id: &str,
        provider_id: &str,
        model: &str,
    ) {
        self.update_task_live_endpoint(task_id, provider_id, model, |_| {});
    }

    pub(crate) fn note_task_live_tool_calls(&self, task_id: &str, count: u64) {
        if count == 0 {
            return;
        }
        {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            entry.tool_calls = entry.tool_calls.saturating_add(count);
        }
        self.bump_tasks_version();
    }

    pub fn compute_callchain_activity_and_stall_at(
        &self,
        snap: &TaskSnapshot,
        waiting_on_timer: bool,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> (String, Option<CallChainStallDiagnosis>) {
        let ws_st = self.read_workspaces();
        let st = self.read_scheduler();
        let exec_pool = self.read_exec_pool();
        let prov = self.read_provider();
        let stats_map = self
            .task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut timer_task_ids: HashSet<&str> = exec_pool
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.as_deref())
            .collect();
        for job in exec_pool.managed_exec_jobs.values() {
            if Self::is_managed_exec_pending(job) {
                timer_task_ids.insert(job.task_id.as_str());
            }
        }
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for child in st.tasks.values() {
            if let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(child);
            }
        }
        let eff_routing = self
            .effective_provider_routing_for_project_in_state(&ws_st, &prov, snap.project_id.as_deref());
        let tmw_override_map = (snap.parent_task_id.is_some()
            && ha_operators::runtime_wire_op::is_tech_master_lineage_overridable_role_key(
                ha_operators::provider_routing_op::role_routing_key_for_task(snap),
            )
            && crate::provider_router::is_task_under_tech_master_lineage_in_map(
                &st.tasks,
                snap,
            ))
        .then(|| {
            eff_routing
                .subagent_defaults
                .get("tech_master_worker")
                .map(|tmw| {
                    let mut cloned = eff_routing.subagent_defaults.clone();
                    cloned.insert("worker".to_string(), tmw.clone());
                    cloned.insert("implicit".to_string(), tmw.clone());
                    cloned
                })
        })
        .flatten();
        let ctx_subagent_defaults = tmw_override_map
            .as_ref()
            .unwrap_or(&eff_routing.subagent_defaults);
        let ctx = CallChainStallPlanContext {
            tasks: &st.tasks,
            active: &st.active,
            queue: &st.queue,
            stats_map: &stats_map,
            timer_task_ids: &timer_task_ids,
            children_by_parent: &children_by_parent,
            snap,
            subagent_defaults: ctx_subagent_defaults,
            provider_pool: &prov.provider_pool,
            default_provider_id: eff_routing.default_provider.as_deref(),
            default_model_id: eff_routing.default_model.as_deref(),
            fallback_endpoint_model: &self.config.default_endpoint.model,
        };
        let out = s11_callchain_stall_and_live_stats_plan()
            .run(
                &ctx,
                CallChainStallPlanRequest {
                    waiting_on_timer,
                    threshold_secs,
                    now_unix_ms: now.timestamp_millis(),
                },
            )
            .expect("S11CallChainStallAndLiveStatsPlan is infallible");
        (out.last_activity_at, out.stall_diagnosis)
    }

    /// Builds runtime metadata without iterating or projecting any task list (`O(1)`).
    pub fn runtime_status_without_tasks(&self) -> Value {
        let def = &self.config.default_endpoint;
        let (active_count, queued_count, default_id, providers) = {
            let (active_count, queued_count) = {
                let sched = self.read_scheduler();
                (sched.active.len(), sched.queue.len())
            };
            let st = self.read_provider();
            let mut oauth_map = HashMap::new();
            for e in st.provider_pool.values() {
                if e.enabled
                    && ha_operators::runtime_policy_tables::resolve_provider_discovery_kind(&e.kind)
                        == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::CodexOAuth
                {
                    oauth_map.insert(e.id.clone(), self.codex_oauth_status(&e.id).authorized);
                }
            }
            let (def_id, list) = project_enabled_provider_pool_json(
                &st.provider_pool,
                st.default_provider_id.as_deref(),
                def.protocol,
                &def.model,
                &oauth_map,
            );
            (active_count, queued_count, def_id, list)
        };
        let boot_ready = self.is_boot_recovery_ready();
        json!({
            "ok": true,
            "engine": "rust",
            "bootReady": boot_ready,
            "booting": !boot_ready,
            "uptimeMs": self.started_at.elapsed().as_millis() as u64,
            "activeCount": active_count,
            "queuedCount": queued_count,
            "maxConcurrent": self.config.max_concurrent_tasks,
            "maxConcurrentTasks": self.config.max_concurrent_tasks,
            "contextWindowTokens": self.config.context_window_tokens,
            "sandboxMode": self.config.sandbox.mode,
            "playgroundDir": self.playground_dir().display().to_string(),
            "saveSuccessLogs": self.save_success_logs_enabled(),
            "busyInputMode": self.busy_input_mode(),
            "memoryAuditTriggerMode": self.memory_audit_trigger_mode(),
            "defaultProvider": default_id,
            "defaultModel": def.model,
            "providers": providers,
            "startupGate": self.get_startup_inference_gate(),
            "pauseState": self.get_inference_pause_state(),
            "restartingFreeze": self.is_restarting_freeze(),
            "topology": self.get_runtime_topology(),
            "patrolJobs": self.project_patrol_jobs_for_overview(None),
            "pendingTimers": self
                .list_pending_timers(None, None)
                .into_iter()
                .map(|t| {
                    let project_id = t
                        .project_id
                        .clone()
                        .unwrap_or_else(|| ha_types::project_id_from_agent_key(&t.holder_agent).to_string());
                    json!({
                        "timerId": t.timer_id,
                        "projectId": project_id,
                        "holderAgent": t.holder_agent,
                        "title": t.title,
                        "recurring": t.recurring,
                        "fireAt": t.fire_at,
                    })
                })
                .collect::<Vec<_>>(),
        })
    }

    pub fn runtime_status(&self) -> Value {
        let mut status = self.runtime_status_without_tasks();
        let tasks: Vec<ProjectedTask> = self
            .list_tasks(None)
            .into_iter()
            .map(|mut pt| {
                compact_snapshot_for_list_preserving_active_plan(&mut pt.snapshot);
                pt
            })
            .collect();
        if let Some(obj) = status.as_object_mut() {
            obj.insert("tasks".into(), json!(tasks));
        }
        status
    }

    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let effective_caller = if caller_agent_key.trim().is_empty() {
            DEFAULT_CEO_AGENT_KEY
        } else {
            caller_agent_key.trim()
        };
        let (ctx, req) = self.build_board_projection_inputs(
            ha_types::BoardProjectionMode::ScopeStatus,
            effective_caller,
            project_id,
            None,
            false,
            false,
        );
        let admitted = pipeline_runtime::ontology::CompositeChip::run(&ha_operators::subjects::s11_projection::s11_board_projection(), &ctx, req)
            .expect("ScopeStatus projection admission must succeed for non-empty caller");
        let scoped_project_id = admitted.scoped_project().map(|p| p.as_str());
        let tasks = self.list_tasks(scoped_project_id);
        self.render_scope_status_from_admitted(caller_agent_key, &admitted, &tasks)
    }

    fn render_scope_status_from_admitted(
        &self,
        caller_agent_key: &str,
        admitted: &ha_types::AdmittedBoardProjection,
        tasks: &[ProjectedTask],
    ) -> Value {
        let scoped_project_id = admitted.scoped_project().map(|p| p.as_str());
        let (global_busy, active_snapshot, qset, proj_meta, workspaces_snapshot) = {
            let (meta, workspaces_snapshot) = {
                let ws_st = self.read_workspaces();
                let meta = scoped_project_id.and_then(|pid| {
                    ws_st
                        .workspaces
                        .global_projects
                        .iter()
                        .chain(ws_st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                        .find(|p| p.id == pid)
                        .map(|p| json!({ "id": p.id, "name": p.name, "cwd": p.cwd }))
                });
                (meta, ws_st.workspaces.workspaces.clone())
            };
            let st = self.read_scheduler();
            (
                st.active.len(),
                st.active.clone(),
                st.queue.iter().cloned().collect::<HashSet<String>>(),
                meta,
                workspaces_snapshot,
            )
        };
        let effective_global_max = self.effective_max_concurrency().max(2);
        let available_slots = effective_global_max.saturating_sub(global_busy);
        let scoped: HashMap<String, Arc<TaskSnapshot>> = tasks
            .iter()
            .map(|t| (t.snapshot.task_id.clone(), Arc::new(t.snapshot.clone())))
            .collect();
        let scoped_active: HashSet<String> = active_snapshot
            .iter()
            .filter(|id| scoped.contains_key(*id))
            .cloned()
            .collect();
        let scoped_qset: HashSet<String> = qset
            .iter()
            .filter(|id| scoped.contains_key(*id))
            .cloned()
            .collect();
        let dag_summary =
            json!(ha_operators::dag_sched_op::summarize_dag_state(&scoped, &scoped_active));
        let diagnosis = json!(ha_operators::dag_sched_op::diagnose_manager_scope(
            &scoped,
            &scoped_active,
            &scoped_qset,
            available_slots,
        ));
        let refs: Vec<ScopeProjectedTaskRef<'_>> = tasks
            .iter()
            .map(|t| ScopeProjectedTaskRef {
                snapshot: &t.snapshot,
                runtime_status: t.runtime_status,
                semantic_stage: &t.semantic_stage,
                last_activity_at: &t.last_activity_at,
                last_execution_at: &t.last_execution_at,
                available_operations_json: Value::Null,
            })
            .collect();
        let mut out = synthesize_scope_status_json(
            (caller_agent_key, admitted),
            &refs,
            (proj_meta, &workspaces_snapshot),
            (dag_summary, diagnosis),
            (
                self.config.max_concurrent_tasks,
                effective_global_max,
                global_busy,
                self.config.context_window_tokens,
            ),
            &DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE,
        );
        if let Some(pid) = scoped_project_id {
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "projectConcurrency".into(),
                    self.compute_project_swarm_slots_json(pid),
                );
            }
        }
        out
    }

    pub fn unified_state_snapshot(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        self.unified_state_snapshot_opts(caller_agent_key, project_id, true)
    }

    pub fn unified_state_snapshot_opts(
        &self,
        caller_agent_key: &str,
        project_id: Option<&str>,
        include_tickets: bool,
    ) -> Value {
        let effective_caller = if caller_agent_key.trim().is_empty() {
            DEFAULT_CEO_AGENT_KEY
        } else {
            caller_agent_key.trim()
        };
        let (ctx, req) = self.build_board_projection_inputs(
            ha_types::BoardProjectionMode::UnifiedStateSnapshot,
            effective_caller,
            project_id,
            None,
            include_tickets,
            false,
        );
        let admitted = pipeline_runtime::ontology::CompositeChip::run(&ha_operators::subjects::s11_projection::s11_board_projection(), &ctx, req)
            .expect("UnifiedStateSnapshot projection admission must succeed");
        let scoped_project_id = admitted.scoped_project().map(|p| p.as_str());
        let s11_by_id: HashMap<&str, &ha_types::ProjectedTaskBoardFacts> = admitted
            .projected_tasks()
            .iter()
            .map(|f| (f.task_id.as_str(), f))
            .collect();
        let tasks = self.list_tasks(scoped_project_id);
        let scope = self.render_scope_status_from_admitted(caller_agent_key, &admitted, &tasks);
        let tickets: Vec<Value> = if admitted.include_tickets() {
            let raw_tickets = self.list_structured_tickets(scoped_project_id);
            let live_task_ids: HashSet<String> = tasks
                .iter()
                .filter(|t| {
                    s11_by_id
                        .get(t.snapshot.task_id.as_str())
                        .is_some_and(|f| f.is_in_flight)
                })
                .map(|t| t.snapshot.task_id.clone())
                .collect();
            raw_tickets
                .iter()
                .map(|t| self.project_ticket_with_ops(t, &live_task_ids))
                .collect()
        } else {
            Vec::new()
        };
        let approvals = self.list_pending_approvals_for_agent(Some(caller_agent_key));
        let refs: Vec<ScopeProjectedTaskRef<'_>> = tasks
            .iter()
            .map(|t| ScopeProjectedTaskRef {
                snapshot: &t.snapshot,
                runtime_status: t.runtime_status,
                semantic_stage: &t.semantic_stage,
                last_activity_at: &t.last_activity_at,
                last_execution_at: &t.last_execution_at,
                available_operations_json: json!(t.available_operations),
            })
            .collect();
        let lanes = synthesize_unified_board_lanes_json(
            &admitted,
            &refs,
            &DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE,
        );
        json!({
            "projectId": scoped_project_id,
            "agentKey": caller_agent_key,
            "scope": scope,
            "board": Value::Object(lanes),
            "tickets": tickets,
            "approvals": approvals,
            "tasks": tasks,
        })
    }

    pub fn list_agent_sessions_summary(
        &self,
        caller_agent_key: &str,
        project_id: Option<&str>,
    ) -> Value {
        let chat_count = self.read_chat_history(Some(caller_agent_key)).len();
        let agent_tasks = self.list_tasks_for_agent(Some(caller_agent_key));
        let error_slots: Vec<Value> = agent_tasks
            .iter()
            .flat_map(|t| {
                ha_operators::checkpoint_tree_op::project_abandoned_branches_json(
                    &t.snapshot.checkpoints,
                )
                .into_iter()
                .map(|mut item| {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("taskId".into(), json!(t.snapshot.task_id));
                    }
                    item
                })
            })
            .collect();
        let snaps: Vec<&TaskSnapshot> = agent_tasks.iter().map(|t| &t.snapshot).collect();
        synthesize_agent_sessions_summary_json(
            caller_agent_key,
            project_id,
            chat_count,
            error_slots,
            &snaps,
            json!(agent_tasks),
            &DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE,
        )
    }

    pub(crate) fn chat_path_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
    ) -> PathBuf {
        let key = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let sid = ha_types::normalize_session_id(session_id);
        if ha_types::is_main_session_id(&sid) {
            self.config.data_root.join("chat").join(format!("{safe}.jsonl"))
        } else {
            let safe_sid: String = sid
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            self.config
                .data_root
                .join("chat")
                .join(format!("{safe}__{safe_sid}.jsonl"))
        }
    }

    pub(crate) fn chat_path(&self, agent_key: Option<&str>) -> PathBuf {
        self.chat_path_for_session(agent_key, None)
    }

    pub(crate) fn strip_zero_width_and_trim(content: &str) -> String {
        strip_zero_width_and_trim_pure(content)
    }

    pub fn append_chat_with_presentations(&self, input: ChatPresentationsAppendInput<'_>) {
        let ChatPresentationsAppendInput {
            role,
            content,
            agent_key,
            task_id,
            images,
            presentations,
            hide_fallback_content,
        } = input;
        let has_presentations = presentations
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let seed_content = if has_presentations && content.trim().is_empty() {
            " "
        } else {
            content
        };
        let Some(mut m) = build_chat_message_record(
            role,
            seed_content,
            task_id,
            images,
            None,
            None,
        ) else {
            return;
        };
        if has_presentations {
            if let Some(p) = presentations {
                m.insert("presentations".into(), p);
            }
            if hide_fallback_content {
                m.insert("hideFallbackContent".into(), Value::Bool(true));
            }
        }
        let resolved_sid = self.resolve_task_session_id(task_id);
        if let Err(err) = self.store.append(
            &self.chat_path_for_session(agent_key, resolved_sid.as_deref()),
            "chat.message",
            m,
        ) {
            eprintln!("[ha-runtime][chat] failed to append presentation message: {err}");
            return;
        }
        let sid_norm = ha_types::normalize_session_id(resolved_sid.as_deref());
        if let Some(ak) = agent_key {
            self.touch_session_on_message(ak, &sid_norm, role, seed_content);
        }
        self.broadcast_update(
            "chat.message",
            json!({ "role": role, "agentKey": agent_key, "sessionId": sid_norm, "taskId": task_id }),
        );
    }

    pub fn append_chat(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ImageAttachment],
    ) {
        if let Err(err) =
            self.append_chat_with_delivery_id(role, content, agent_key, task_id, images, None)
        {
            eprintln!("[ha-runtime][projection] append_chat failed: {err}");
        }
    }

    pub(crate) fn append_chat_with_delivery_id(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ImageAttachment],
        delivery_event_id: Option<&str>,
    ) -> Result<(), KernelError> {
        self.append_chat_with_delivery_id_and_provider(ChatDeliveryAppendInput {
            role: role,
            content: content,
            agent_key: agent_key,
            task_id: task_id,
            images: images,
            delivery_event_id: delivery_event_id,
            provider_id: None,
        })
    }

    pub(crate) fn append_chat_with_delivery_id_and_provider(
        &self,
        input: ChatDeliveryAppendInput<'_>,
    ) -> Result<(), KernelError> {
        let ChatDeliveryAppendInput {
            role,
            content,
            agent_key,
            task_id,
            images,
            delivery_event_id,
            provider_id,
        } = input;
        let inferred_sid = self.resolve_task_session_id(task_id);
        self.append_chat_with_delivery_id_and_provider_in_session(ChatAppendInSession {
            role,
            content,
            agent_key,
            task_id,
            images,
            delivery_event_id,
            provider_id,
            session_id: inferred_sid.as_deref(),
        })
    }

    pub(crate) fn append_chat_with_delivery_id_and_provider_in_session(
        &self,
        req: ChatAppendInSession<'_>,
    ) -> Result<(), KernelError> {
        let ChatAppendInSession {
            role,
            content,
            agent_key,
            task_id,
            images,
            delivery_event_id,
            provider_id,
            session_id,
        } = req;
        let Some(m) = build_chat_message_record(
            role,
            content,
            task_id,
            images,
            delivery_event_id,
            provider_id,
        ) else {
            return Ok(());
        };
        let eff_ak = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let sid_norm = if ha_types::is_sole_main_session_agent_key(eff_ak) {
            ha_types::DEFAULT_MAIN_SESSION_ID.to_string()
        } else {
            ha_types::normalize_session_id(session_id)
        };
        self.store.append(
            &self.chat_path_for_session(Some(eff_ak), Some(&sid_norm)),
            "chat.message",
            m,
        )?;
        self.touch_session_on_message(eff_ak, &sid_norm, role, content);
        self.broadcast_update(
            "chat.message",
            json!({
                "role": role,
                "agentKey": eff_ak,
                "sessionId": sid_norm,
                "taskId": task_id,
            }),
        );
        Ok(())
    }

    pub fn append_human_event_chat(
        &self,
        agent_key: &str,
        task_id: Option<&str>,
        event_card: Value,
        summary_text: &str,
    ) {
        if agent_key.trim().is_empty() {
            return;
        }
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String("system".to_string()));
        m.insert("audience".into(), Value::String("human".to_string()));
        m.insert("content".into(), Value::String(summary_text.to_string()));
        m.insert("eventCard".into(), event_card);
        if let Some(tid) = task_id {
            m.insert("taskId".into(), Value::String(tid.to_string()));
        }
        let resolved_sid = self.resolve_task_session_id(task_id);
        let sid_norm = ha_types::normalize_session_id(resolved_sid.as_deref());
        if let Err(err) = self.store.append(
            &self.chat_path_for_session(Some(agent_key), Some(&sid_norm)),
            "chat.message",
            m,
        ) {
            eprintln!(
                "[ha-runtime][projection] failed to append human event chat.message for {agent_key} ({task_id:?}): {err}"
            );
        }
        self.touch_session_on_message(agent_key, &sid_norm, "system", summary_text);
        self.broadcast_update(
            "chat.message",
            json!({
                "role": "system",
                "audience": "human",
                "agentKey": agent_key,
                "sessionId": sid_norm,
                "taskId": task_id
            }),
        );
    }

    pub fn append_task_conclusion_chat_with_meta(
        &self,
        content: &str,
        agent_key: &str,
        task_id: &str,
        meta: Option<&TaskConclusionMeta>,
    ) {
        let resolved_sid = self.resolve_task_session_id(Some(task_id));
        let sid_norm = ha_types::normalize_session_id(resolved_sid.as_deref());
        let mut broadcast_payload = {
            // Serialize read -> dedupe -> append so concurrent deadline_guard and finalize_turn
            // paths cannot both pass dedupe and emit duplicate conclusion cards.
            let _guard = self
                .conclusion_chat_append_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let history = self.read_chat_history_for_session(Some(agent_key), Some(&sid_norm));
            let Some((record, payload)) =
                plan_task_conclusion_chat_append(content, agent_key, task_id, meta, &history)
            else {
                return;
            };
            if let Err(err) = self.store.append(
                &self.chat_path_for_session(Some(agent_key), Some(&sid_norm)),
                "chat.message",
                record,
            ) {
                eprintln!(
                    "[ha-runtime][projection] failed to append task conclusion chat.message for {agent_key}/{task_id}: {err}"
                );
            }
            payload
        };
        self.touch_session_on_message(agent_key, &sid_norm, "assistant", content);
        if let Some(obj) = broadcast_payload.as_object_mut() {
            obj.insert("sessionId".into(), Value::String(sid_norm));
        }
        self.broadcast_update("chat.message", broadcast_payload);
    }

    pub fn fold_effective_chat_entries(
        entries: Vec<ha_types::JournalEntry>,
    ) -> Vec<ha_types::JournalEntry> {
        ha_operators::subjects::s11_runtime_projection_plan::fold_effective_chat_entries(entries)
    }

    pub fn load_folded_chat_snapshot_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
    ) -> Arc<FoldedChatSnapshot> {
        let path = self.chat_path_for_session(agent_key, session_id);
        let Some(stamp) = ha_store::file_stamp(&path) else {
            return Arc::new(FoldedChatSnapshot::default());
        };
        {
            let guard = self
                .projection_caches
                .chat_cache
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((cached_stamp, snap)) = guard.get(&path) {
                if *cached_stamp == stamp {
                    return Arc::clone(snap);
                }
            }
        }
        const CHAT_TAIL_FAST_MAX_BYTES: u64 = 512 * 1024;
        const CHAT_TAIL_FAST_MAX_ENTRIES: usize = 256;
        let file_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let fast_folded = if file_len > CHAT_TAIL_FAST_MAX_BYTES {
            let tail_raw = self.store.replay_tail(
                &path,
                CHAT_TAIL_FAST_MAX_ENTRIES,
                CHAT_TAIL_FAST_MAX_BYTES,
            );
            let has_rollback = tail_raw.iter().any(|e| e.kind == "chat.rollback");
            let has_reset_boundary = tail_raw.iter().any(|e| {
                ha_operators::runtime_wire_op::is_chat_reset_boundary_journal_kind(e.kind.as_str())
            });
            if !tail_raw.is_empty() && !has_rollback {
                let ctx = ChatJournalFoldPlanContext {
                    raw_entries: &tail_raw,
                    policy: &DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
                };
                let mut candidate = s11_chat_journal_fold_and_dedupe_plan()
                    .run(
                        &ctx,
                        ChatJournalFoldPlanRequest {
                            before_seq_cutoff: None,
                            apply_tail_window: true,
                        },
                    )
                    .expect("S11ChatJournalFoldAndDedupePlan is infallible");
                if !candidate.tail_entries.is_empty() {
                    if !has_reset_boundary {
                        candidate.total_effective_len = candidate.total_effective_len.max(
                            DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.folded_tail_window + 1,
                        );
                    }
                    Some(candidate)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let folded = match fast_folded {
            Some(f) => f,
            None => {
                let raw = self.store.replay(&path);
                let ctx = ChatJournalFoldPlanContext {
                    raw_entries: &raw,
                    policy: &DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
                };
                let out = s11_chat_journal_fold_and_dedupe_plan()
                    .run(
                        &ctx,
                        ChatJournalFoldPlanRequest {
                            before_seq_cutoff: None,
                            apply_tail_window: true,
                        },
                    )
                    .expect("S11ChatJournalFoldAndDedupePlan is infallible");
                out
            }
        };
        let snap = Arc::new(folded);
        {
            let mut guard = self
                .projection_caches
                .chat_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let chat_cache_cap = if self.power_mode_config().enabled {
                32
            } else {
                DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.chat_cache_capacity
            };
            if guard.len() >= chat_cache_cap && !guard.contains_key(&path) {
                guard.clear();
            }
            guard.insert(path, (stamp, Arc::clone(&snap)));
        }
        snap
    }

    pub fn read_chat_history(&self, agent_key: Option<&str>) -> Vec<ha_types::JournalEntry> {
        self.read_chat_history_for_session(agent_key, None)
    }

    pub fn read_chat_history_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
    ) -> Vec<ha_types::JournalEntry> {
        self.load_folded_chat_snapshot_for_session(agent_key, session_id)
            .tail_entries
            .clone()
    }

    pub fn read_chat_history_before_seq_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
        before_seq: u64,
    ) -> Vec<ha_types::JournalEntry> {
        let snap = self.load_folded_chat_snapshot_for_session(agent_key, session_id);
        if snap.total_effective_len <= DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.folded_tail_window
        {
            return snap
                .tail_entries
                .iter()
                .filter(|e| e.seq < before_seq)
                .cloned()
                .collect();
        }
        let raw = self.store.replay(&self.chat_path_for_session(agent_key, session_id));
        let ctx = ChatJournalFoldPlanContext {
            raw_entries: &raw,
            policy: &DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
        };
        let out = s11_chat_journal_fold_and_dedupe_plan()
            .run(
                &ctx,
                ChatJournalFoldPlanRequest {
                    before_seq_cutoff: Some(before_seq),
                    apply_tail_window: true,
                },
            )
            .expect("S11ChatJournalFoldAndDedupePlan is infallible")
            .tail_entries;
        out
    }

    pub fn latest_session_boundary_ts_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
    ) -> Option<String> {
        self.load_folded_chat_snapshot_for_session(agent_key, session_id)
            .session_boundary_ts
            .clone()
    }

    pub fn latest_chat_timeline_cutoff_ts_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
    ) -> Option<String> {
        self.load_folded_chat_snapshot_for_session(agent_key, session_id)
            .timeline_cutoff_ts
            .clone()
    }

    pub fn retain_tasks_for_chat_timeline_in_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
        tasks: &mut Vec<ProjectedTask>,
    ) -> Option<String> {
        let target_sid = ha_types::normalize_session_id(session_id);
        let merge_sole_main = agent_key.is_some_and(ha_types::is_sole_main_session_agent_key)
            && ha_types::is_main_session_id(&target_sid);
        if !merge_sole_main {
            tasks.retain(|pt| {
                ha_types::normalize_session_id(pt.snapshot.session_id.as_deref()) == target_sid
            });
        }
        let cutoff = self.latest_chat_timeline_cutoff_ts_for_session(agent_key, Some(&target_sid))?;
        tasks.retain(|pt| should_retain_task_after_timeline_cutoff(&pt.snapshot, &cutoff));
        Some(cutoff)
    }

    fn rewrite_chat_journal_where_in_session<F>(
        &self,
        agent_key: &str,
        session_id: Option<&str>,
        keep: F,
    ) -> bool
    where
        F: Fn(&ha_types::JournalEntry) -> bool,
    {
        let path = self.chat_path_for_session(Some(agent_key), session_id);
        self.store
            .update_atomic(&path, |entries| entries.into_iter().filter(keep).collect())
            .is_ok()
    }

    pub fn remove_chat_seq_in_session(
        &self,
        agent_key: &str,
        session_id: Option<&str>,
        seq: u64,
    ) -> bool {
        self.rewrite_chat_journal_where_in_session(agent_key, session_id, |e| e.seq != seq)
    }


    pub fn fork_chat_from_seq_in_session(
        &self,
        agent_key: &str,
        session_id: Option<&str>,
        seq: u64,
    ) -> bool {
        self.rewrite_chat_journal_where_in_session(agent_key, session_id, |e| e.seq <= seq)
    }
    pub async fn commit_rollback_session_before_seq_in_session(
        self: &Arc<Self>,
        agent_key: &str,
        session_id: Option<&str>,
        seq: u64,
        target_entry: &ha_types::JournalEntry,
    ) -> Result<Value, ha_types::KernelError> {
        if seq == 0 {
            return Err(ha_types::KernelError::Invalid("seq 必须大于 0".into()));
        }
        let eff_sid = ha_types::normalize_session_id(session_id);
        let chat_path = self.chat_path_for_session(Some(agent_key), Some(&eff_sid));
        let entries = Self::fold_effective_chat_entries(self.store.replay(&chat_path));

        let stop_res = self
            .stop_session_cascade(agent_key, &eff_sid, "session-rerun-rollback")
            .await;
        if stop_res.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(ha_types::KernelError::Invalid(format!(
                "回退前停止当前任务失败：{}",
                stop_res
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("未知错误")
            )));
        }

        let owned_tasks: Vec<(String, String, bool)> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.agent_key.as_deref() == Some(agent_key)
                        && ha_types::normalize_session_id(t.session_id.as_deref()) == eff_sid
                })
                .map(|t| {
                    (
                        t.task_id.clone(),
                        t.created_at.clone(),
                        Self::is_shared_main_session_task(t),
                    )
                })
                .collect()
        };

        let plan = {
            let st = self.read_scheduler();
            let ctx = SessionRollbackPlanContext {
                effective_entries: &entries,
                prevalidated_target: Some(target_entry),
                explicit_input: None,
                explicit_provider_id: None,
                explicit_images: &[],
                all_tasks: &st.tasks,
                owned_tasks: &owned_tasks,
            };
            let res = s11_session_rollback_and_rerun_plan()
                .run(
                    &ctx,
                    SessionRollbackPlanRequest {
                        seq,
                        require_user_role: false,
                    },
                )
                .map_err(ha_types::KernelError::Invalid)?;
            res
        };

        let mut rollback_data = BTreeMap::new();
        rollback_data.insert("beforeSeq".into(), Value::from(seq));
        rollback_data.insert("cutoffTs".into(), Value::String(plan.cutoff_ts.clone()));
        self.store
            .append(&chat_path, "chat.rollback", rollback_data)?;

        for (tid, _, _) in &owned_tasks {
            self.clear_live_turn_context(tid);
        }

        let mut to_archive: Vec<String> = plan.initial_archive_task_ids.clone();
        let mut archived_task_ids: HashSet<String> = to_archive.iter().cloned().collect();
        let mut rewound_task_ids: Vec<String> = Vec::new();
        let mirror_window_ms = DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.mirrored_input_window_ms;

        let live_rewind_ids: Vec<String> = {
            let st = self.read_scheduler();
            plan.shared_main_rewind_task_ids
                .iter()
                .filter(|tid| {
                    st.tasks.get(tid.as_str()).is_some_and(|s| {
                        let card = ha_operators::shared_chips::shared_task_card_summary(s);
                        !card.lifecycle.is_terminal && s.stage != Some(ha_types::TaskStage::Closed)
                    })
                })
                .cloned()
                .collect()
        };
        if !live_rewind_ids.is_empty() {
            self.stop_task_set_internal(&live_rewind_ids, "session-rerun-rollback", true, true)
                .await?;
        }

        for tid in plan.shared_main_rewind_task_ids {
            let jpath = self.store.journal_path(&tid);
            let cutoff_ref = &plan.cutoff_ts;
            let content_ref = &plan.target_content;
            let kept_entries = self.store.update_atomic(&jpath, |jentries| {
                rewind_shared_main_journal_entries(
                    jentries,
                    cutoff_ref,
                    content_ref,
                    mirror_window_ms,
                )
            })?;
            if !kept_entries.iter().any(|e| e.kind == "task.created") {
                to_archive.push(tid.clone());
                archived_task_ids.insert(tid);
                continue;
            }
            if let Some(mut rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                if matches!(
                    rebuilt.status,
                    ha_types::TaskStatus::Running | ha_types::TaskStatus::Queued
                ) {
                    let mut stop_data = BTreeMap::new();
                    stop_data.insert(
                        "reason".into(),
                        Value::String("session-rerun-rollback-settle".into()),
                    );
                    self.store.append(&jpath, "task.stopped", stop_data)?;
                    if let Some(settled) = self.store.rebuild_task_snapshot(&tid) {
                        rebuilt = settled;
                    }
                }
                let mut st = self.write_scheduler();
                st.tasks.insert(tid.clone(), Arc::new(rebuilt));
                st.active.remove(&tid);
                st.queue.retain(|q| q != &tid);
                st.pending_requeue.remove(&tid);
            }
            rewound_task_ids.push(tid);
        }

        let rewound_set: HashSet<String> = rewound_task_ids.iter().cloned().collect();
        let child_to_archive = {
            let st = self.read_scheduler();
            select_post_cutoff_child_archives(
                &st.tasks,
                agent_key,
                &plan.cutoff_ts,
                &archived_task_ids,
                &rewound_set,
            )
        };
        for cid in child_to_archive {
            self.clear_live_turn_context(&cid);
            if archived_task_ids.insert(cid.clone()) {
                to_archive.push(cid);
            }
        }

        if !to_archive.is_empty() {
            let need_stop: Vec<String> = {
                let st = self.read_scheduler();
                to_archive
                    .iter()
                    .filter(|tid| {
                        st.tasks.get(tid.as_str()).is_some_and(|s| {
                            let card = ha_operators::shared_chips::shared_task_card_summary(s);
                            !card.lifecycle.is_terminal
                                && s.stage != Some(ha_types::TaskStage::Closed)
                        })
                    })
                    .cloned()
                    .collect()
            };
            if !need_stop.is_empty() {
                self.stop_task_set_internal(&need_stop, "session-rerun-rollback", true, true)
                    .await?;
            }
            for tid in &to_archive {
                self.clear_live_turn_context(tid);
                self.set_task_archived(tid, true)?;
            }
        }

        self.bump_tasks_version();
        self.broadcast_update(
            "chat.message",
            json!({
                "agentKey": agent_key,
                "sessionId": eff_sid,
                "rollbackBeforeSeq": seq,
            }),
        );
        Ok(json!({
            "ok": true,
            "agentKey": agent_key,
            "sessionId": eff_sid,
            "rolledBackBeforeSeq": seq,
            "keptMessages": plan.kept_count,
            "rewoundTaskIds": rewound_task_ids,
            "archivedTaskIds": archived_task_ids.into_iter().collect::<Vec<_>>(),
        }))
    }

    pub async fn rerun_session_from_seq_in_session(
        self: &Arc<Self>,
        agent_key: &str,
        session_id: Option<&str>,
        seq: u64,
        input: &str,
        provider_id: Option<&str>,
        images: Vec<ImageAttachment>,
        interactive_mode: Option<ha_types::InteractiveMode>,
    ) -> Result<Value, ha_types::KernelError> {
        let eff_sid = ha_types::normalize_session_id(session_id);
        let chat_path = self.chat_path_for_session(Some(agent_key), Some(&eff_sid));
        let effective_entries = Self::fold_effective_chat_entries(self.store.replay(&chat_path));
        let pre_plan = {
            let st = self.read_scheduler();
            let ctx = SessionRollbackPlanContext {
                effective_entries: &effective_entries,
                prevalidated_target: None,
                explicit_input: Some(input),
                explicit_provider_id: provider_id,
                explicit_images: &images,
                all_tasks: &st.tasks,
                owned_tasks: &[],
            };
            let res = s11_session_rollback_and_rerun_plan()
                .run(
                    &ctx,
                    SessionRollbackPlanRequest {
                        seq,
                        require_user_role: true,
                    },
                )
                .map_err(ha_types::KernelError::Invalid)?;
            res
        };
        let trimmed = pre_plan
            .trimmed_rerun_input
            .as_deref()
            .unwrap_or_else(|| input.trim());

        let rollback = self
            .commit_rollback_session_before_seq_in_session(
                agent_key,
                Some(&eff_sid),
                seq,
                &pre_plan.target_entry,
            )
            .await?;

        let prepared = self
            .prepare_chat_intake_in_session(crate::intake::PrepareChatIntakeRequest {
                text: trimmed,
                agent_key: Some(agent_key),
                session_id: Some(&eff_sid),
                task_id: None,
                images: pre_plan.inherited_images,
                provider_id: pre_plan.inherited_provider.as_deref(),
                model_override: None,
                mode: None,
                interactive_mode,
                delivery_event_id: None,
                cutoff: Some((seq, pre_plan.target_entry.ts.as_str())),
                confirm_transfer_ingress: false,
            })
            .await?;

        let mut result = self.execute_chat_intake(prepared).await?;
        if let Some(obj) = result.as_object_mut() {
            obj.insert("rollback".into(), rollback);
            obj.insert("rolledBackBeforeSeq".into(), Value::from(seq));
        }
        Ok(result)
    }

    pub fn load_recent_error_samples(
        &self,
        limit: usize,
    ) -> Vec<ha_operators::error_sample_op::ErrorSampleIndexEntry> {
        ha_operators::error_sample_op::load_recent_error_samples(self.data_root(), limit)
    }

    pub fn load_dispatch_events(
        &self,
        root_task_id: Option<&str>,
        limit: usize,
    ) -> Vec<ha_operators::dispatch_log_op::DispatchLogEvent> {
        ha_operators::dispatch_log_op::load_dispatch_events(self.data_root(), root_task_id, limit)
    }

    pub fn inspect_workspace_instructions(
        &self,
        cwd: Option<&str>,
    ) -> ha_operators::context_op::WorkspaceInstructionsBreakdown {
        ha_operators::context_op::inspect_workspace_instructions(cwd)
    }

    pub fn inspect_workspace_instructions_for_role(
        &self,
        role: ha_types::ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        cwd: Option<&str>,
    ) -> ha_operators::context_op::WorkspaceInstructionsBreakdown {
        let profile = ha_config::prompt_profile(role, subagent_role);
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        let raw_scan = self.load_cached_workspace_instructions_scan(cwd);
        ha_operators::context_op::inspect_workspace_instructions_from_scan(
            ha_operators::context_op::ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            profile.id,
            &raw_scan,
            routed_skills,
        )
        .expect("static role workspace instruction policy lookup must succeed")
    }

    pub fn authoritative_status_projection(
        &self,
    ) -> ha_operators::status_projection_op::AuthoritativeStatusProjection {
        let (ctx, req) = self.build_board_projection_inputs(
            ha_types::BoardProjectionMode::AuthoritativeStatus,
            "",
            None,
            None,
            false,
            false,
        );
        pipeline_runtime::ontology::CompositeChip::run(
            &ha_operators::subjects::s11_projection::s11_board_projection(),
            &ctx,
            req,
        )
        .expect("AuthoritativeStatus projection admission must succeed")
        .into_authoritative_status()
    }
}


impl KernelRuntime {
    pub(crate) fn build_board_projection_inputs(
        &self,
    mode: ha_types::BoardProjectionMode,
    caller_agent_key: &str,
    project_id: Option<&str>,
    opts: Option<&ProjectCenterOptions<'_>>,
    include_tickets: bool,
    boot_check: bool,
) -> (ha_types::BoardProjectionContext, ha_types::BoardProjectionRequest) {
    use ha_types::{ActiveIntakeProjectionInput, BoardProjectionContext, BoardProjectionMode, BoardProjectionRequest, DesignSessionStatus, TaskSnapshot};
        let tasks_version = self.tasks_version();
    let (
        known_project_ids,
        known_agent_keys,
        active_task_ids,
        queued_task_ids,
        pending_timer_task_ids,
        pending_managed_exec_task_counts,
        active_intakes,
        tasks,
    ) = {
        let ws_st = self.read_workspaces();
        let st = self.read_scheduler();
        let exec_pool = self.read_exec_pool();
        let mut known_projects = Vec::new();
        let mut known_agents = Vec::new();
        let mut scoped_proj_cwd: Option<String> = None;
        let target_pid = parse_gate::first_non_empty(&[project_id.as_deref()]);

        for p in &ws_st.workspaces.global_projects {
            if Some(p.id.as_str()) == target_pid {
                scoped_proj_cwd = Some(p.cwd.clone());
            }
            known_projects.push(p.id.clone());
            for a in &p.agents {
                known_agents.push(a.key.clone());
            }
        }
        for w in &ws_st.workspaces.workspaces {
            for p in &w.projects {
                if Some(p.id.as_str()) == target_pid {
                    let cwd = if p.cwd.trim().is_empty() {
                        w.cwd.clone()
                    } else {
                        p.cwd.clone()
                    };
                    scoped_proj_cwd = Some(cwd);
                }
                known_projects.push(p.id.clone());
                for a in &p.agents {
                    known_agents.push(a.key.clone());
                }
            }
        }

        let active_ids: Vec<String> = st.active.iter().cloned().collect();
        let queued_ids: Vec<String> = st.queue.iter().cloned().collect();
        let timer_ids: Vec<String> = exec_pool
            .pending_timers
            .values()
            .filter_map(|t| t.task_id.clone())
            .collect();
        let pending_managed_exec_task_counts =
            Self::pending_managed_exec_task_counts_in_state(&exec_pool);
        let intakes: Vec<ActiveIntakeProjectionInput> = st
            .active_intakes
            .values()
            .map(|intake| ActiveIntakeProjectionInput {
                project_id: intake.project_id.clone(),
                agent_key: intake.agent_key.clone(),
            })
            .collect();

        let is_global_project_center = mode == BoardProjectionMode::ProjectCenter
            && !boot_check
            && target_pid.is_some_and(ha_types::is_global_project);

        let normalize_snap_owner = |snap: &Arc<TaskSnapshot>| -> TaskSnapshot {
            let mut cloned = snap.as_ref().clone();
            let raw_pid = cloned.project_id.as_deref().map(str::trim).unwrap_or("");
            if raw_pid.is_empty() || ha_types::is_global_project(raw_pid) {
                let owning_pid =
                    Self::resolve_task_owning_project_in_state(&ws_st, &st, snap.as_ref(), None);
                if !ha_types::is_global_project(&owning_pid) {
                    cloned.project_id = Some(owning_pid);
                }
            }
            cloned
        };
        let snaps: Vec<TaskSnapshot> = if mode == BoardProjectionMode::ProjectCenter {
            if is_global_project_center {
                st.tasks.values().map(normalize_snap_owner).collect()
            } else if let Some(pid) = target_pid {
                let prefix = format!("{pid}:");
                let cwd_opt = scoped_proj_cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                st.tasks
                    .values()
                    .filter(|snap| {
                        KernelRuntime::task_matches_project_in_state(
                            snap,
                            Some(pid),
                            Some(prefix.as_str()),
                            cwd_opt,
                        ) || Self::resolve_task_owning_project_in_state(&ws_st, &st, snap, None)
                            == pid
                    })
                    .map(normalize_snap_owner)
                    .collect()
            } else {
                st.tasks.values().map(normalize_snap_owner).collect()
            }
        } else {
            st.tasks.values().map(normalize_snap_owner).collect()
        };

        (
            known_projects,
            known_agents,
            active_ids,
            queued_ids,
            timer_ids,
            pending_managed_exec_task_counts,
            intakes,
            snaps,
        )
    };

    let tickets = if include_tickets {
        self.list_structured_tickets(project_id)
    } else {
        Vec::new()
    };
    let design_paused_count = if mode == BoardProjectionMode::ProjectCenter && !boot_check {
        project_id
            .map(|pid| {
                let filter_pid = (!ha_types::is_global_project(pid)).then_some(pid);
                self.list_design_sessions(filter_pid)
                    .into_iter()
                    .filter(|d| d.status == DesignSessionStatus::PausedForHuman)
                    .count()
            })
            .unwrap_or(0)
    } else {
        0
    };

    let ctx = BoardProjectionContext {
        tasks_version,
        known_project_ids,
        known_agent_keys,
        active_task_ids,
        queued_task_ids,
        pending_timer_task_ids,
        pending_managed_exec_task_counts,
        active_intakes,
        tasks,
        tickets,
        design_paused_count,
        caller_agent_key: caller_agent_key.to_string(),
        project_id: project_id.map(ToString::to_string),
        root_task_id: opts.and_then(|o| o.root_task_id.map(ToString::to_string)),
        viewer_agent_key: opts.and_then(|o| o.viewer_agent_key.map(ToString::to_string)),
        section: opts.and_then(|o| o.section.map(ToString::to_string)),
    };
    let req = BoardProjectionRequest {
        mode,
        boot_check,
        include_tickets,
        history_limit: opts
            .and_then(|o| o.history_limit)
            .map(|n| n.min(u32::MAX as usize) as u32),
        history_offset: opts
            .map(|o| o.history_offset.min(u32::MAX as usize) as u32)
            .unwrap_or(0),
        done_limit: opts
            .and_then(|o| o.done_limit)
            .map(|n| n.min(u32::MAX as usize) as u32),
        done_offset: opts
            .map(|o| o.done_offset.min(u32::MAX as usize) as u32)
            .unwrap_or(0),
        deliverables_limit: opts
            .and_then(|o| o.deliverables_limit)
            .map(|n| n.min(u32::MAX as usize) as u32),
    };
    (ctx, req)
}
}

#[cfg(test)]
mod plan_compaction_tests {
    use super::*;

    fn sample_projected_task(plan_steps: Vec<ha_types::PlanStep>) -> ProjectedTask {
        let mut snap: ha_types::TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-plan-compact",
            "title": "Plan compaction check",
            "directive": "verify active plan steps preserved",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z"
        }))
        .expect("task snapshot json");
        snap.plan_steps = plan_steps;
        ProjectedTask {
            snapshot: snap,
            runtime_status: AgentRuntimeStatus::Busy,
            semantic_stage: String::new(),
            wait_detail: None,
            wait_fire_at: None,
            waiting_on_timer: false,
            waiting_on_managed_exec: false,
            running_managed_exec_count: 0,
            last_activity_at: String::new(),
            last_execution_at: String::new(),
            board_lane: ha_operators::fsm::BoardLane::Running,
            live_stats: ha_types::TaskLiveStats::default(),
            available_operations: Vec::new(),
            audit_advice: None,
            target_path: None,
            execution_phase: None,
            tree_effective_status: None,
            tree_descendant_count: 0,
            tree_live_descendant_count: 0,
            attributed_project_id: None,
            attributed_agent_key: None,
            stall_diagnosis: None,
            milestone: None,
            active_checkpoint_compaction_status: None,
        }
    }

    #[test]
    fn compact_snapshot_preserves_active_plan_steps_and_invalidates_cache() {
        let mut steps = Vec::new();
        for i in 0..4 {
            steps.push(ha_types::PlanStep {
                id: format!("old-{i}"),
                title: format!("Removed {i}"),
                status: ha_types::PlanStepStatus::Removed,
                previous_title: None,
            });
        }
        for i in 0..10 {
            steps.push(ha_types::PlanStep {
                id: format!("cur-{i}"),
                title: format!("Active {i}"),
                status: if i < 2 {
                    ha_types::PlanStepStatus::Done
                } else {
                    ha_types::PlanStepStatus::Pending
                },
                previous_title: None,
            });
        }
        let mut pt = sample_projected_task(steps);
        let v1 = projection_snapshot_version(&pt);
        pt.snapshot.plan_steps[6].status = ha_types::PlanStepStatus::InProgress;
        let v2 = projection_snapshot_version(&pt);
        assert_ne!(v1, v2, "plan step change must invalidate cached projection bytes");

        compact_snapshot_for_list_preserving_active_plan(&mut pt.snapshot);
        assert_eq!(pt.snapshot.plan_steps.len(), 10);
        assert!(pt
            .snapshot
            .plan_steps
            .iter()
            .all(|s| s.status != ha_types::PlanStepStatus::Removed));
        assert_eq!(pt.snapshot.plan_steps[0].id, "cur-0");
        assert_eq!(pt.snapshot.plan_steps[9].id, "cur-9");
    }

    #[tokio::test]
    async fn projection_lock_order_has_no_task_live_stats_scheduler_deadlock() {
        let base = if std::path::Path::new("/Volumes/extension/tmp/humanagent").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = base.join(format!(
            "ha-proj-lock-order-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = std::sync::Arc::new(KernelRuntime::new(cfg, false));
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "lock-order check".into(),
                    directive: "noop".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("global:ceo".into()),
                    agent_key: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let snap = created.snapshot;
        let tid = snap.task_id.clone();

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let mut handles = Vec::new();
        for role in 0..4 {
            let rt_t = std::sync::Arc::clone(&rt);
            let snap_t = snap.clone();
            let tid_t = tid.clone();
            let tx = done_tx.clone();
            handles.push(std::thread::spawn(move || {
                let now = chrono::Utc::now();
                let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                for _ in 0..200 {
                    match role {
                        0 => {
                            let _ = rt_t.project_tasks_batch(vec![snap_t.clone()]);
                        }
                        1 => {
                            let _ = rt_t.compute_callchain_activity_and_stall_at(
                                &snap_t, false, 60, now,
                            );
                        }
                        2 => {
                            let _ = rt_t.record_task_real_progress(
                                &tid_t,
                                "tool.result",
                                Some(true),
                                &ts,
                                Some("step"),
                            );
                        }
                        _ => {
                            let mut st = rt_t.write_scheduler();
                            if let Some(s) = st.tasks.get_mut(&tid_t) {
                                let s = std::sync::Arc::make_mut(s);
                                s.last_board_seq = Some(s.last_board_seq.unwrap_or(0) + 1);
                            }
                        }
                    }
                }
                let _ = tx.send(role);
            }));
        }
        drop(done_tx);

        for _ in 0..4 {
            done_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("4-thread projection/scheduler/task_live_stats lock cycle must not deadlock");
        }
        for h in handles {
            h.join().unwrap();
        }
        drop(rt);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn compact_snapshot_for_list_strips_heavy_internal_blobs() {
        let dir = std::path::Path::new(ha_types::test_tmp_root()).join(format!(
            "ha-proj-compact-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let mut snap = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Compact check".into(),
                    directive: "check".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("global:ceo".into()),
                    agent_key: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        snap.checkpoint = Some(ha_types::CheckpointData {
            checkpoint_id: "ckpt-1".into(),
            ..Default::default()
        });
        snap.accounted_delivery_sources.push("src-1".into());
        snap.consumed_delivery_ids.push("del-1".into());
        snap.goal_patches.push(ha_types::GoalPatchEntry {
            patch_seq: 1,
            mode: ha_types::GoalPatchMode::default(),
            text: "patch".into(),
            ts: "2026-12-31T00:00:00Z".into(),
            delivery_event_id: None,
            goal_id: None,
            goal_status: None,
            linked_task_ids: Vec::new(),
        });
        compact_snapshot_for_list_preserving_active_plan(&mut snap);
        assert!(snap.checkpoint.is_none());
        assert!(snap.accounted_delivery_sources.is_empty());
        assert!(snap.consumed_delivery_ids.is_empty());
        assert!(snap.goal_patches.is_empty());
        drop(rt);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn broadcast_task_updated_compacts_heavy_snapshot_fields() {
        let dir = std::env::temp_dir().join(format!(
            "ha-proj-sse-compact-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let mut snap = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Heavy SSE task".into(),
                    directive: "d".repeat(500),
                    project_id: Some("global".into()),
                    creator_id: Some("global:ceo".into()),
                    agent_key: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = snap.task_id.clone();
        snap.output = "x".repeat(40_000);
        snap.checkpoints.push(ha_types::CheckpointData {
            checkpoint_id: "ckpt-heavy".into(),
            ..Default::default()
        });
        snap.images.push(ha_types::ImageAttachment {
            id: Some("img-1".into()),
            name: Some("shot.png".into()),
            mime_type: "image/png".into(),
            data_url: format!("data:image/png;base64,{}", "A".repeat(60_000)),
            local_path: None,
            size_bytes: Some(45_000),
        });
        for i in 0..12 {
            snap.prose_updates.push(ha_types::TaskProseUpdate {
                seq: i,
                ts: "2026-12-31T00:00:00Z".into(),
                text: format!("prose-{i}-{}", "p".repeat(1_000)),
                turn_count: 1,
            });
        }
        snap.plan_steps.push(ha_types::PlanStep {
            id: "s1".into(),
            title: "Keep active plan step".into(),
            status: ha_types::PlanStepStatus::InProgress,
            previous_title: None,
        });
        rt.cache_task_snapshot(&tid, snap);

        let mut rx = rt.subscribe_events();
        rt.broadcast_update("task.updated", json!({ "taskId": tid }));
        let frame = rx.try_recv().expect("task.updated frame broadcast");
        assert!(
            frame.json_bytes.len() < 16 * 1024,
            "expected compact SSE frame (<16KB), got {} bytes",
            frame.json_bytes.len()
        );
        let payload: Value = serde_json::from_slice(&frame.json_bytes).unwrap();
        let task = &payload["data"]["task"];
        assert_eq!(task["taskId"].as_str(), Some(tid.as_str()));
        assert!(task["status"].is_string());
        assert_eq!(task["planSteps"].as_array().map(|a| a.len()), Some(1));
        assert!(payload["data"]["projection"].is_object());
        assert!(task.get("checkpoints").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)));
        assert!(task.get("images").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)));
        assert!(task.get("proseUpdates").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)));
        drop(rt);
        let _ = std::fs::remove_dir_all(dir);
    }
}
