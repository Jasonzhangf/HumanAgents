use std::sync::Arc;
use super::*;

/// Runtime-side IO probe for a standalone Markdown review report.
/// `ha-operators::review_op` stays zero-IO: callers collect this fact first and pass
/// `ReviewReportFileFact` into pure acceptance/receipt gates.
pub(crate) fn probe_review_report_file(
    report_path: Option<&str>,
) -> ha_operators::review_op::ReviewReportFileFact {
    use ha_operators::review_op::{ReviewReportFileFact, MIN_REVIEW_REPORT_BYTES};
    let Some(clean) = parse_gate::first_non_empty(&[report_path.as_deref()]) else {
        return ReviewReportFileFact::MissingPath;
    };
    if !clean.to_ascii_lowercase().ends_with(".md") {
        return ReviewReportFileFact::NotMarkdown {
            path: clean.to_string(),
        };
    }
    let p = std::path::Path::new(clean);
    if !p.is_file() {
        return ReviewReportFileFact::FileMissing {
            path: clean.to_string(),
        };
    }
    match std::fs::read_to_string(p) {
        Ok(body) => {
            let trimmed_len = body.trim().len();
            if trimmed_len < MIN_REVIEW_REPORT_BYTES {
                ReviewReportFileFact::TooShort {
                    path: clean.to_string(),
                    bytes: trimmed_len,
                }
            } else {
                ReviewReportFileFact::Valid {
                    path: clean.to_string(),
                    bytes: trimmed_len,
                }
            }
        }
        Err(e) => ReviewReportFileFact::ReadError {
            path: clean.to_string(),
            error: e.to_string(),
        },
    }
}

/// Runtime-side validator wrapper preserving `Result<String, String>` for
/// `review.write_report` / `turn.end` report creation checks.
pub(crate) fn validate_review_report_file(path: &str) -> Result<String, String> {
    match probe_review_report_file(Some(path)) {
        ha_operators::review_op::ReviewReportFileFact::Valid { path, .. } => Ok(path),
        other => Err(other.describe_failure()),
    }
}
use ha_operators::subjects::s5_terminal_review_plan::{
    assemble_task_review_acceptance_request_pure, build_dispatch_log_event_pure,
    build_task_conclusion_fields, collect_live_delegated_peer_ids_pure,
    collect_live_descendant_ids_pure, has_own_edits_pure, is_outgoing_ticket_still_live_pure,
    is_parent_live_for_conclusion, is_registered_agent_in_keys_pure, is_remote_ticket_receipt,
    requires_review_for_children_pure, resolve_default_conclusion_outcome,
    resolve_root_task_id_pure, s5_cascade_close_children_plan,
    s5_explicit_session_conclusion_plan, s5_ticket_delivery_acceptance_plan,
    snapshot_has_file_changes_pure, CascadeCloseContext, CascadeCloseRequest,
    ExplicitConclusionPlan, ExplicitConclusionPlanContext, ExplicitConclusionPlanRequest,
    DispatchLogEventSpec, TicketAcceptancePlanContext, TicketAcceptancePlanRequest,
    DEFAULT_TERMINAL_REVIEW_POLICY_TABLE,
};
use ha_operators::subjects::s5_turn_settlement::{
    evaluate_ticket_delivery_outcome_pure,
    resolve_ticket_wire_review_policy, s5_ownership_return_settlement,
    validate_resumed_review_return_event, AdmittedOwnershipReturnSettlement,
    OwnershipReturnContext, OwnershipReturnSettlementRequest,
    OwnershipReturnSettlementRequestBody,
};
use pipeline_runtime::ontology::CompositeChip;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct InflightWaitCounts {
    pub(crate) live_descendants: usize,
    pub(crate) live_delegated_peers: usize,
    pub(crate) live_outgoing_tickets: usize,
    pub(crate) pending_timers: usize,
    pub(crate) pending_managed_execs: usize,
}

impl InflightWaitCounts {
    pub(crate) fn has_live_delegation_work(self) -> bool {
        self.live_descendants > 0
            || self.live_delegated_peers > 0
            || self.live_outgoing_tickets > 0
    }

    pub(crate) fn has_any(self) -> bool {
        self.has_live_delegation_work()
            || self.pending_timers > 0
            || self.pending_managed_execs > 0
    }
}

pub(crate) enum TurnFailureAuthority<'a> {
    Running(&'a TaskSnapshot),
    Checkpoint(&'a TaskSnapshot),
}


pub(crate) struct TerminalSummaryInput<'a> {
    pub outcome: &'a str,
    pub summary: &'a str,
    pub detail: &'a str,
    pub process_label: &'a str,
    pub file_changes: &'a [ha_types::FileChangeRecord],
    pub extra_file_changes: &'a [ha_types::FileChangeRecord],
    pub extra_changed_paths: &'a [String],
    pub extra_lookups: &'a [String],
    pub entries: &'a [ha_types::JournalEntry],
}

/// Inputs for returning task ownership to the creator with a review report.
pub struct ReviewReturnReportInput<'a> {
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub outcome: &'a str,
    pub explicit_verdict: Option<&'a str>,
    pub summary_note: &'a str,
    pub report_path: Option<&'a str>,
    pub reviewed_delivery_version: Option<u64>,
}

const COMPACTION_TRANSIENT_ERROR_CODES: &[(&str, bool)] = &[
    ("compaction.model_error", true),
    ("compaction.provider", true),
    ("compaction.timeout", true),
];

/// Classification for failures persisted by the turn loop. Compaction transport
/// failures and reqwest "error sending request" transport messages are transient
/// infrastructure errors even when an older producer omitted the retryable flag.
pub(crate) fn classify_turn_recovery_class(
    code: &str,
    message: &str,
    retryable: bool,
) -> ha_types::ErrorRecoveryClass {
    let norm_code = code.trim().to_ascii_lowercase();
    let norm_msg = message.to_ascii_lowercase();
    if pipeline_runtime::operators::lut::lookup_value(
        COMPACTION_TRANSIENT_ERROR_CODES,
        &norm_code.as_str(),
    )
    .ok()
    .flatten()
    .unwrap_or(false)
        || norm_msg.contains("error sending request")
    {
        return ha_types::ErrorRecoveryClass::RecoverableInfra;
    }
    ha_operators::fsm::error_fsm_op::classify_error_recovery_class(code, message, retryable)
}

impl KernelRuntime {
    pub(crate) fn ticket_delivery_outcome(
        &self,
        rec: &ha_types::TicketRecord,
        explicit: Option<ha_types::DeliveryOutcome>,
    ) -> Result<ha_types::DeliveryOutcome, String> {
        let linked_outcome = rec
            .linked_task_id
            .as_deref()
            .and_then(|task_id| self.read_scheduler().tasks.get(task_id).cloned())
            .filter(|task| !task.archived)
            .and_then(|task| task.delivery_outcome);
        evaluate_ticket_delivery_outcome_pure(rec, linked_outcome, explicit)
    }

    pub(crate) fn is_registered_agent(&self, agent_key: &str) -> bool {
        is_registered_agent_in_keys_pure(agent_key, &self.collect_registered_agent_keys())
    }

    pub(crate) fn collect_registered_agent_keys_in_state(
        st: &crate::WorkspaceRegistryState,
    ) -> HashSet<String> {
        let mut keys = HashSet::new();
        for p in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            for a in &p.agents {
                keys.insert(a.key.clone());
            }
            let is_global = ha_types::is_global_project(&p.id);
            for row in ha_operators::stats_op::ROLE_USAGE_PROFILE_TABLE {
                if row.role == ha_types::ConsoleAgentRole::Ceo && !is_global {
                    continue;
                }
                keys.insert(ha_types::agent_key_for_project(&p.id, row.role));
            }
        }
        keys
    }

    pub(crate) fn collect_registered_agent_keys(&self) -> HashSet<String> {
        let st = self.read_workspaces();
        Self::collect_registered_agent_keys_in_state(&st)
    }

    pub(crate) fn resolve_registered_explicit_hub_in_state(
        tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
        tickets_by_id: &std::collections::HashMap<&str, &ha_types::TicketRecord>,
        registered_agents: &HashSet<String>,
        snap: &TaskSnapshot,
    ) -> String {
        let origin = match Self::try_resolve_origin_initiator_in_state(tasks, tickets_by_id, snap) {
            Ok(origin) => origin,
            Err(err) => {
                eprintln!(
                    "[ha-runtime][review] failed to resolve origin initiator for explicit hub projection of {}: {err}",
                    snap.task_id
                );
                String::new()
            }
        };
        ha_operators::status_projection_op::resolve_project_scoped_explicit_hub(
            snap.project_id.as_deref(),
            &origin,
            registered_agents,
        )
    }

    pub(crate) fn resolve_registered_explicit_hub(&self, snap: &TaskSnapshot) -> String {
        let tickets = if snap
            .ticket_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            self.list_structured_tickets(None)
        } else {
            Vec::new()
        };
        let tickets_by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> = tickets
            .iter()
            .map(|t| (t.ticket_id.as_str(), t))
            .collect();
        let registered_agents = self.collect_registered_agent_keys();
        let st = self.read_scheduler();
        Self::resolve_registered_explicit_hub_in_state(
            &st.tasks,
            &tickets_by_id,
            &registered_agents,
            snap,
        )
    }

    pub(crate) fn build_task_conclusion_meta(
        &self,
        snap: &TaskSnapshot,
        outcome: &str,
        summary: Option<&str>,
    ) -> crate::projection::TaskConclusionMeta {
        let (task_title, task_outcome, delivery_outcome, conclusion_summary, delegated_steps) = {
            let st = self.read_scheduler();
            build_task_conclusion_fields(snap, st.tasks.values().map(|v| v.as_ref()), outcome, summary)
        };
        crate::projection::TaskConclusionMeta {
            task_title,
            task_outcome,
            delivery_outcome,
            conclusion_summary,
            delegated_steps,
            checkpoint_id: snap.checkpoint.as_ref().map(|c| c.checkpoint_id.clone()),
            owner_epoch: (snap.owner_epoch > 0).then_some(snap.owner_epoch),
        }
    }

    pub(crate) fn emit_explicit_session_summary_if_top_level(&self, task_id: &str, summary: &str) {
        let outcome = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .map(|s| resolve_default_conclusion_outcome(s.status))
            .unwrap_or("succeeded");
        self.emit_explicit_session_conclusion_if_top_level(task_id, outcome, summary, summary);
    }

    pub(crate) fn emit_explicit_session_conclusion_if_top_level(
        &self,
        task_id: &str,
        outcome: &str,
        summary: &str,
        user_delivery: &str,
    ) {
        if user_delivery.trim().is_empty() {
            return;
        }
        let Some(snap) = self.read_scheduler().tasks.get(task_id).cloned() else {
            return;
        };
        let registered_agents = self.collect_registered_agent_keys();
        let origin = match self.try_resolve_origin_initiator(&snap) {
            Ok(origin) => origin,
            Err(err) => {
                eprintln!(
                    "[ha-runtime][review] failed to resolve origin initiator for explicit session conclusion of {}: {err}",
                    snap.task_id
                );
                String::new()
            }
        };
        let has_inflight_delegations = self.has_inflight_delegations(task_id);
        let plan = {
            let st = self.read_scheduler();
            let has_live_parent = is_parent_live_for_conclusion(&snap, &st.tasks);
            let ctx = ExplicitConclusionPlanContext {
                snap: &snap,
                all_tasks: &st.tasks,
                registered_agents: &registered_agents,
                origin_initiator_key: &origin,
                explicit_outcome: Some(outcome),
                summary,
                user_delivery,
            };
            let res = s5_explicit_session_conclusion_plan().run(
                &ctx,
                ExplicitConclusionPlanRequest {
                    has_live_parent,
                    has_inflight_delegations,
                },
            );
            res
        };
        if let Ok(ExplicitConclusionPlan::Emit(payload)) = plan {
            let meta = crate::projection::TaskConclusionMeta {
                task_title: payload.task_title,
                task_outcome: payload.task_outcome,
                delivery_outcome: payload.delivery_outcome,
                conclusion_summary: payload.conclusion_summary,
                delegated_steps: payload.delegated_steps,
                checkpoint_id: snap.checkpoint.as_ref().map(|c| c.checkpoint_id.clone()),
                owner_epoch: (snap.owner_epoch > 0).then_some(snap.owner_epoch),
            };
            self.append_task_conclusion_chat_with_meta(
                &payload.trimmed_user_delivery,
                &payload.target_hub,
                task_id,
                Some(&meta),
            );
        }
    }

    pub(crate) fn ensure_terminal_checkpoint_and_summary(
        &self,
        task_id: &str,
        outcome: &str,
        summary_opt: Option<&str>,
        process_label: &str,
        file_changes: &[ha_types::FileChangeRecord],
    ) {
        let Some(summary) = summary_opt.filter(|s| !s.trim().is_empty()) else {
            return;
        };
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let result = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))
            .and_then(|snap| {
                Self::commit_terminal_summary_with_closeout(
                    &self.store,
                    &snap,
                    TerminalSummaryInput {
                        outcome,
                        summary,
                        detail: summary,
                        process_label,
                        file_changes,
                        extra_file_changes: &[],
                        extra_changed_paths: &[],
                        extra_lookups: &[],
                        entries: &entries,
                    },
                    ha_types::CloseoutMetadata::default(),
                )
            });
        match result {
            Ok(ckpt) => self.emit_explicit_session_summary_if_top_level(task_id, &ckpt.summary),
            Err(err) => self.report_checkpoint_failure(task_id, &err),
        }
    }

    pub(crate) fn commit_terminal_summary(
        journal: &dyn ha_types::JournalSink,
        snap: &TaskSnapshot,
        outcome: &str,
        summary: &str,
        process_label: &str,
        file_changes: &[ha_types::FileChangeRecord],
    ) -> Result<ha_types::CheckpointData, KernelError> {
        Self::commit_terminal_summary_with_detail(
            journal,
            snap,
            outcome,
            summary,
            summary,
            process_label,
            file_changes,
        )
    }

    pub(crate) fn commit_terminal_summary_with_detail(
        journal: &dyn ha_types::JournalSink,
        snap: &TaskSnapshot,
        outcome: &str,
        summary: &str,
        detail: &str,
        process_label: &str,
        file_changes: &[ha_types::FileChangeRecord],
    ) -> Result<ha_types::CheckpointData, KernelError> {
        Self::commit_terminal_summary_with_closeout(
            journal,
            snap,
            TerminalSummaryInput {
                outcome,
                summary,
                detail,
                process_label,
                file_changes,
                extra_file_changes: &[],
                extra_changed_paths: &[],
                extra_lookups: &[],
                entries: &[],
            },
            ha_types::CloseoutMetadata::default(),
        )
    }

    pub(crate) fn commit_terminal_summary_with_closeout(
        journal: &dyn ha_types::JournalSink,
        snap: &TaskSnapshot,
        input: TerminalSummaryInput<'_>,
        closeout: ha_types::CloseoutMetadata,
    ) -> Result<ha_types::CheckpointData, KernelError> {
        Self::commit_terminal_summary_with_closeout_and_tags(
            journal,
            snap,
            input,
            closeout,
            Vec::new(),
        )
    }

    pub(crate) fn commit_terminal_summary_with_closeout_and_tags(
        journal: &dyn ha_types::JournalSink,
        snap: &TaskSnapshot,
        input: TerminalSummaryInput<'_>,
        closeout: ha_types::CloseoutMetadata,
        tags: Vec<String>,
    ) -> Result<ha_types::CheckpointData, KernelError> {
        Self::commit_terminal_summary_with_closeout_tags_and_status(
            journal,
            snap,
            input,
            closeout,
            tags,
            ha_types::CheckpointCompactionStatus::MechanicalOnly,
        )
    }

    pub(crate) fn commit_terminal_summary_with_closeout_tags_and_status(
        journal: &dyn ha_types::JournalSink,
        snap: &TaskSnapshot,
        input: TerminalSummaryInput<'_>,
        closeout: ha_types::CloseoutMetadata,
        tags: Vec<String>,
        compaction_status: ha_types::CheckpointCompactionStatus,
    ) -> Result<ha_types::CheckpointData, KernelError> {
        let effective_detail = if input.detail.trim().is_empty() {
            input.summary
        } else {
            input.detail
        };
        let mut prepared = ha_operators::checkpoint_op::prepare_checkpoint(CommitCheckpointInput {
            outcome: input.outcome.into(),
            summary: input.summary.into(),
            turn_count: snap.turn_count,
            compressed: Some(ha_types::CompressedCheckpoint {
                summary: input.summary.into(),
                purpose: Some(snap.title.clone()),
                process: Some(input.process_label.into()),
                result: Some(effective_detail.into()),
                key_facts: Vec::new(),
                artifacts: Vec::new(),
                file_changes: input.file_changes.to_vec(),
            }),
            recovery_state: None,
        });
        prepared.set_closeout_metadata(closeout);
        if !tags.is_empty() {
            prepared.set_tags(tags);
        }
        ha_operators::checkpoint_op::enrich_checkpoint_with_subtree_evidence(
            &mut prepared,
            snap,
            input.entries,
            ha_types::CheckpointKind::TurnTerminal,
            None,
            input.extra_file_changes,
            input.extra_changed_paths,
            input.extra_lookups,
        );
        prepared.set_compaction_status(compaction_status);
        prepared.commit(journal, &snap.task_id, None)
    }

    /// Collects written `file_changes`, `changed_files` paths, and `task=<child_id>`-tagged
    /// `lookup_history` from `snap` and its descendant children under a short scheduler read lock
    /// so parent checkpoints record delegated artifacts BEFORE `cascade_close_reviewed_children`.
    pub(crate) fn collect_subtree_checkpoint_evidence(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
    ) -> (Vec<ha_types::FileChangeRecord>, Vec<String>, Vec<String>) {
        let mut extra_file_changes: Vec<ha_types::FileChangeRecord> = Vec::new();
        let mut extra_changed_paths: Vec<String> = snap.changed_files.clone();
        let mut extra_lookups: Vec<String> = Vec::new();

        let st = self.read_scheduler();
        let mut queue: std::collections::VecDeque<(String, u64)> =
            std::collections::VecDeque::from([(task_id.to_string(), snap.branch_epoch)]);
        let mut visited: HashSet<String> = HashSet::from([task_id.to_string()]);
        let mut descendants: Vec<Arc<TaskSnapshot>> = Vec::new();
        while let Some((cur_id, cur_branch_epoch)) = queue.pop_front() {
            for child in st.tasks.values() {
                if child.parent_task_id.as_deref() != Some(cur_id.as_str()) {
                    continue;
                }
                if child
                    .parent_branch_epoch
                    .is_some_and(|ep| ep != cur_branch_epoch)
                {
                    continue;
                }
                if visited.insert(child.task_id.clone()) {
                    queue.push_back((child.task_id.clone(), child.branch_epoch));
                    descendants.push(Arc::clone(child));
                }
            }
        }
        drop(st);

        descendants.sort_by(|a, b| a.updated_at.cmp(&b.updated_at));
        for child in descendants {
            extra_changed_paths.extend(child.changed_files.iter().cloned());
            let lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
                &child.checkpoints,
                child.active_checkpoint_id.as_deref(),
            );
            let latest_ckpt = lineage
                .active_spine
                .last()
                .copied()
                .or(child.checkpoint.as_ref());
            if let Some(ckpt) = latest_ckpt {
                if let Some(comp) = ckpt.compressed.as_ref() {
                    extra_file_changes.extend(comp.file_changes.iter().cloned());
                }
                extra_lookups.extend(ha_operators::checkpoint_op::tag_child_lookup_history(
                    &child.task_id,
                    &ckpt.lookup_history,
                ));
            }
        }
        (extra_file_changes, extra_changed_paths, extra_lookups)
    }

    pub fn resolve_root_task_id(&self, task_id: &str) -> String {
        let st = self.read_scheduler();
        resolve_root_task_id_pure(&st.tasks, task_id, &DEFAULT_TERMINAL_REVIEW_POLICY_TABLE)
    }

    pub fn record_dispatch_event(&self, spec: DispatchLogEventSpec<'_>) {
        let ev = build_dispatch_log_event_pure(
            &DEFAULT_TERMINAL_REVIEW_POLICY_TABLE,
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            self.resolve_root_task_id(spec.task_id),
            &spec,
        );
        ha_operators::dispatch_log_op::append_dispatch_event(&self.config.data_root, &ev);
    }

    fn publish_returned_review(
        &self,
        reviewer: &TaskSnapshot,
        receipt: &ha_types::ReviewReceipt,
    ) -> Result<(), KernelError> {
        let parent_tid = receipt
            .reviewed_task_id
            .as_deref()
            .ok_or_else(|| KernelError::Invalid("review handoff missing parent".into()))?;
        // Phase 1: short read-lock precheck
        {
            let st = self.read_scheduler();
            if let Some(parent) = st.tasks.get(parent_tid) {
                if parent.review_receipts.contains(receipt) {
                    return Ok(());
                }
            }
        }
        // Phase 2: lock-free disk / journal / ticket IO
        let (rebuilt_parent, published) = self.store.with_task_journal(parent_tid, |journal| {
            let read_parent = || {
                journal
                    .rebuild_task_snapshot(parent_tid)
                    .ok_or_else(|| KernelError::UnknownTask(parent_tid.into()))
            };
            let parent = read_parent()?;
            if parent.review_receipts.contains(receipt) {
                return Ok::<_, KernelError>((parent, false));
            }
            if let Some(ticket) = &receipt.review_ticket_id {
                self.attach_ticket_review_receipt(ticket, receipt)?;
            }
            if let Some(ticket) = &parent.ticket_id {
                if Some(ticket) != receipt.review_ticket_id.as_ref() {
                    self.attach_ticket_review_receipt(ticket, receipt)?;
                }
            }
            let data = serde_json::from_value(serde_json::to_value(receipt)?)?;
            journal.append(&journal.journal_path(parent_tid), "review.receipt", data)?;
            Ok((read_parent()?, true))
        })??;
        // Phase 3: short write-lock commit + broadcast
        {
            let mut st = self.write_scheduler();
            st.tasks.insert(parent_tid.into(), Arc::new(rebuilt_parent));
        }
        if !published {
            return Ok(());
        }
        self.broadcast_update(
            "task.updated",
            serde_json::json!({ "taskId": parent_tid, "reviewReceiptId": receipt.receipt_id }),
        );
        self.record_dispatch_event(DispatchLogEventSpec {
            task_id: parent_tid,
            ticket_id: receipt.review_ticket_id.as_deref(),
            actor_agent_key: &receipt.reviewer_agent_key,
            subagent_role: Some(ha_types::SubagentRole::Reviewer),
            task_kind: reviewer.task_kind,
            action: "review.receipt",
            status: &receipt.verdict,
            review_receipt_id: Some(&receipt.receipt_id),
            summary: Some(&receipt.summary),
            ..Default::default()
        });
        Ok(())
    }

    pub fn task_requires_plan_and_review(&self, tid: &str) -> Result<bool, String> {
        let task = self.read_scheduler().tasks.get(tid).cloned();
        task.map(|task| self.requires_review_for(&task, false))
            .unwrap_or(Ok(false))
    }

    pub(crate) fn requires_review_for_children<'a, I>(
        task: &TaskSnapshot,
        pending_edits: bool,
        direct_children: I,
    ) -> Result<bool, String>
    where
        I: IntoIterator<Item = &'a TaskSnapshot>,
    {
        requires_review_for_children_pure(task, pending_edits, direct_children)
    }

    fn requires_review_for(&self, task: &TaskSnapshot, pending_edits: bool) -> Result<bool, String> {
        let st = self.read_scheduler();
        let children = st
            .tasks
            .values()
            .filter(|c| c.parent_task_id.as_deref() == Some(task.task_id.as_str()))
            .map(|c| c.as_ref());
        requires_review_for_children_pure(task, pending_edits, children)
    }

    pub(crate) fn snapshot_has_file_changes(snap: &TaskSnapshot) -> bool {
        snapshot_has_file_changes_pure(snap)
    }

    /// Checks whether a 2-hop child delivery is backed by a valid, fresh, independent
    /// `ReviewReceipt` attached to its non-leaf parent coordinator task.
    ///
    /// Clones candidate metadata under a short read lock and performs report-file disk probes
    /// lock-free so scheduler locks are never held across IO.
    pub(crate) fn parent_has_verified_review_for_bug_child(
        &self,
        child: &TaskSnapshot,
        bug_id: &str,
        reopened_at: Option<&str>,
    ) -> bool {
        let Some(parent_tid) = child
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let candidates: Vec<(ha_types::ReviewReceipt, String, u64)> = {
            let st = self.read_scheduler();
            let Some(parent) = st.tasks.get(parent_tid) else {
                return false;
            };
            if parent.subagent_role.is_some() {
                return false;
            }
            parent
                .review_receipts
                .iter()
                .rev()
                .filter(|r| {
                    let reviewer_tid = r.reviewer_task_id.trim();
                    if reviewer_tid == child.task_id.as_str() {
                        return false;
                    }
                    if reopened_at.is_some_and(|reopened| r.issued_at.as_str() <= reopened) {
                        return false;
                    }
                    let reviewer_scope_ok = st
                        .tasks
                        .get(reviewer_tid)
                        .map(|rev| {
                            rev.bug_ids.is_empty()
                                || rev.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(bug_id))
                        })
                        .unwrap_or(true);
                    if !reviewer_scope_ok {
                        return false;
                    }
                    let eval = ha_operators::shared_chips::shared_evaluate_review_receipt_with_policy(
                        r,
                        &parent.task_id,
                        parent.delivery_version,
                        ha_operators::shared_chips::SharedReviewVersionPolicy::CloseoutAllowPriorOk,
                    );
                    !eval.is_self_signed
                        && eval.target_matches
                        && eval.is_approved_verdict
                        && !eval.is_stale_version
                })
                .map(|r| (r.clone(), parent.task_id.clone(), parent.delivery_version))
                .collect()
        };
        candidates
            .into_iter()
            .any(|(r, _, _)| probe_review_report_file(r.report_path.as_deref()).is_valid())
    }

    pub fn evaluate_task_delivery_acceptance(
        &self,
        tid: &str,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        let Some(task) = self.read_scheduler().tasks.get(tid).cloned() else {
            return ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: None,
            };
        };
        self.evaluate_snapshot_delivery(&task, consumer, delivery_outcome, false)
    }

    pub(crate) fn compute_task_review_tier_in_state(
        &self,
        children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
        task: &TaskSnapshot,
    ) -> ha_operators::review_op::ReviewTier {
        use ha_operators::subjects::s5_turn_verification::{
            s5_task_path_review_tier_plan, S5ReviewTierPlanPolicyTable, TaskPathReviewTierRequest,
        };
        s5_task_path_review_tier_plan()
            .run(
                &S5ReviewTierPlanPolicyTable,
                TaskPathReviewTierRequest {
                    task,
                    children_by_parent,
                },
            )
            .expect("S5TaskPathReviewTierPlan must decide every valid task-path request")
            .tier
    }

    pub(crate) fn evaluate_snapshot_delivery_indexed(
        &self,
        (st, children_by_parent, ticket_idx): (
            &crate::TaskSchedulerState,
            &HashMap<&str, Vec<&TaskSnapshot>>,
            &crate::tickets::TicketLedgerIndex,
        ),
        task: &TaskSnapshot,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
        pending_edits: bool,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        use ha_operators::review_op::{
            evaluate_review_receipt_gate_scope,
            DelegatedChildrenAcceptanceFact, EngineeringAcceptanceFailureKind,
            EngineeringDeliveryAcceptanceVerdict, ReceiptVerificationFact, ReviewReceiptGateScope,
            ReviewReceiptGateScopeFacts,
        };

        let tid = task.task_id.as_str();
        let direct_kids = children_by_parent.get(tid).map(Vec::as_slice).unwrap_or(&[]);
        let requires_plan_and_review = match requires_review_for_children_pure(
            task,
            pending_edits,
            direct_kids.iter().copied(),
        ) {
            Ok(required) => required,
            Err(reason) => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                    reason,
                };
            }
        };
        let mut has_live_kids = false;
        let mut any_child_file_changes = false;
        let mut direct_eng_children: Vec<(&TaskSnapshot, Option<ha_types::DeliveryOutcome>)> =
            Vec::new();
        for &c in direct_kids {
            if c.archived {
                continue;
            }
            let eff = Self::effective_task_status_in_state(st, c);
            if c.stage != Some(TaskStage::Closed)
                && eff.is_in_flight()
                && eff != TaskStatus::ReadyForReview
            {
                has_live_kids = true;
            }
            let c_fc = snapshot_has_file_changes_pure(c);
            any_child_file_changes |= c_fc;
            if c.subagent_role.is_none()
                && (c.task_kind.is_some_and(|k| k.requires_plan_and_review()) || c_fc)
            {
                direct_eng_children.push((c, c.delivery_outcome));
            }
        }
        let parent_is_implicit = task
            .parent_task_id
            .as_deref()
            .and_then(|pid| st.tasks.get(pid))
            .and_then(|p| p.agent_key.as_deref())
            .is_some_and(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit);
        let has_live_children_or_delegations =
            has_live_kids || Self::has_live_outgoing_tickets_in_state(st, ticket_idx, tid);

        let scope = match evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
            requires_plan_and_review,
            is_leaf_subagent: task.subagent_role.is_some(),
            parent_is_implicit_orchestrator: parent_is_implicit,
        }) {
            Ok(s) => s,
            Err(reason) => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                    reason,
                };
            }
        };
        let delegation_decision = ha_operators::subjects::s5_turn_verification::s5_review_tier_plan()
            .run(
                &ha_operators::subjects::s5_turn_verification::S5ReviewTierPlanPolicyTable,
                ha_operators::subjects::s5_turn_verification::ReviewTierPlanRequest {
                    mode: ha_operators::subjects::s5_turn_verification::ReviewTierPlanMode::TicketDefault,
                    has_recorded_paths: false,
                    touches_high_risk_surface: false,
                    is_docs_or_config_only: false,
                    changed_file_count_le_3: true,
                    has_mechanical_verification: false,
                    precomputed_tier: ha_operators::review_op::ReviewTier::L1ConsolidatedRoot,
                    delegation: ha_operators::subjects::s5_turn_verification::ReviewTierDelegationFacts {
                        scope_exempt: scope == ReviewReceiptGateScope::Exempt,
                        has_live_children_or_delegations,
                        pending_edits,
                        has_own_edits: has_own_edits_pure(task),
                        has_receipts: !task.review_receipts.is_empty(),
                        has_direct_eng_children: !direct_eng_children.is_empty(),
                    },
                },
            )
            .expect("s5_review_tier_plan must decide every valid delegation-gate request");
        let delegated_children = if delegation_decision.evaluate_delegated_children {
            let mut last_verified = None;
            let mut failed = None;
            for (child_snap, child_delivery_outcome) in &direct_eng_children {
                match self.evaluate_snapshot_delivery_indexed(
                    (st, children_by_parent, ticket_idx),
                    child_snap,
                    consumer,
                    *child_delivery_outcome,
                    false,
                ) {
                    EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } => {
                        if verified_receipt.is_some() {
                            last_verified = verified_receipt;
                        }
                    }
                    EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason } => {
                        failed = Some((kind, reason));
                        break;
                    }
                }
            }
            match failed {
                Some((kind, reason)) => DelegatedChildrenAcceptanceFact::Failed { kind, reason },
                None => DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: last_verified,
                },
            }
        } else {
            DelegatedChildrenAcceptanceFact::NotApplicable
        };

        let task_tkt_kind = task
            .ticket_id
            .as_deref()
            .and_then(|tid_ref| ticket_idx.get(tid_ref))
            .map(|t| t.kind.as_str());
        let latest_receipt = task
            .review_receipts
            .last()
            .filter(|_| !pending_edits)
            .cloned()
            .map(|r| ReceiptVerificationFact {
                report_fact: probe_review_report_file(r.report_path.as_deref()),
                receipt: r,
            });
        let review_tier = if pending_edits {
            ha_operators::review_op::ReviewTier::L1ConsolidatedRoot
        } else {
            self.compute_task_review_tier_in_state(children_by_parent, task)
        };
        match assemble_task_review_acceptance_request_pure(
            task,
            (consumer, delivery_outcome, pending_edits),
            (
                requires_plan_and_review,
                parent_is_implicit,
                has_live_children_or_delegations,
                any_child_file_changes,
            ),
            delegated_children,
            (task_tkt_kind, latest_receipt, review_tier),
        ) {
            Ok(req) => {
            use ha_operators::review_op::{EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceVerdict};
            use ha_operators::subjects::s5_turn_verification::{admitted_review_to_verdict, s5_review_acceptance, DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE};
            use pipeline_runtime::ontology::CompositeChip;
            match s5_review_acceptance().run(&DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE, req) {
                Ok(admitted) => admitted_review_to_verdict(&admitted),
                Err(reason) => EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::MissingReviewGateFacts,
                    reason,
                },
            } },
            Err(verdict) => verdict,
        }
    }

    pub(crate) fn evaluate_snapshot_delivery(
        &self,
        task: &TaskSnapshot,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
        pending_edits: bool,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        let ticket_idx = self.load_ticket_ledger_index();
        let st = self.read_scheduler();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for c in st.tasks.values() {
            if let Some(pid) = c.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(c);
            }
        }
        self.evaluate_snapshot_delivery_indexed(
            (&st, &children_by_parent, &ticket_idx),
            task,
            consumer,
            delivery_outcome,
            pending_edits,
        )
    }

    pub fn evaluate_ticket_delivery_acceptance(
        &self,
        rec: &ha_types::TicketRecord,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        explicit_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        use ha_operators::fsm::DispatchReviewPolicy;
        use ha_operators::review_op::{
            AcceptanceConsumer, EngineeringAcceptanceFailureKind,
            EngineeringDeliveryAcceptanceVerdict, ReviewReportFileFact,
        };

        let remote_receipt = is_remote_ticket_receipt(rec);
        let remote_receipt_project_id = remote_receipt
            .then(|| {
                self.read_cluster()
                    .remote_tickets
                    .get(&rec.ticket_id)
                    .map(|ticket| ticket.project_id.clone())
            })
            .flatten();
        let skip_local_kids_scan = matches!(
            resolve_ticket_wire_review_policy(&rec.kind),
            DispatchReviewPolicy::Exempt
        ) && explicit_outcome.is_none()
            && consumer == AcceptanceConsumer::SystemReconcile;

        let (local_linked_snap, local_linked_has_live_kids) = if remote_receipt {
            (None, false)
        } else {
            let st = self.read_scheduler();
            let snap = rec
                .linked_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|ltid| st.tasks.get(ltid).cloned())
                .filter(|task| !task.archived);
            let live_kids = !skip_local_kids_scan
                && snap.as_ref().is_some_and(|s| {
                    st.tasks.values().any(|c| {
                        !c.archived
                            && c.stage != Some(TaskStage::Closed)
                            && c.parent_task_id.as_deref() == Some(s.task_id.as_str())
                            && Self::effective_task_status_in_state(&st, c).is_in_flight()
                            && Self::effective_task_status_in_state(&st, c)
                                != TaskStatus::ReadyForReview
                    })
                });
            (snap, live_kids)
        };

        let use_linked_receipts = !skip_local_kids_scan
            && !remote_receipt
            && local_linked_snap
                .as_ref()
                .is_some_and(|s| !s.review_receipts.is_empty());
        let parent_confirmed_ticket_receipts: Vec<ha_types::ReviewReceipt> =
            if remote_receipt || use_linked_receipts {
                Vec::new()
            } else {
                rec.review_receipts
                    .iter()
                    .filter(|r| {
                        r.reviewed_task_id
                            .as_deref()
                            .and_then(|id| self.store.rebuild_task_snapshot(id))
                            .is_some_and(|parent| parent.review_receipts.contains(r))
                    })
                    .cloned()
                    .collect()
            };

        let mut preprobed_report_facts: BTreeMap<String, ReviewReportFileFact> = BTreeMap::new();
        if !remote_receipt {
            let candidate_last = if use_linked_receipts {
                local_linked_snap
                    .as_ref()
                    .and_then(|s| s.review_receipts.last())
            } else {
                parent_confirmed_ticket_receipts.last()
            };
            if let Some(clean_path) = candidate_last
                .and_then(|r| r.report_path.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                preprobed_report_facts.insert(
                    clean_path.to_string(),
                    probe_review_report_file(Some(clean_path)),
                );
            }
        }

        let ticket_tier_request =
            |mode, precomputed_tier| ha_operators::subjects::s5_turn_verification::ReviewTierPlanRequest {
                mode,
                has_recorded_paths: false,
                touches_high_risk_surface: false,
                is_docs_or_config_only: false,
                changed_file_count_le_3: true,
                has_mechanical_verification: false,
                precomputed_tier,
                delegation: ha_operators::subjects::s5_turn_verification::ReviewTierDelegationFacts::default(),
            };
        let review_tier = if remote_receipt {
            let request = ticket_tier_request(
                ha_operators::subjects::s5_turn_verification::ReviewTierPlanMode::RemoteReceipt,
                ha_operators::review_op::ReviewTier::L1ConsolidatedRoot,
            );
            ha_operators::subjects::s5_turn_verification::s5_review_tier_plan()
                .run(
                    &ha_operators::subjects::s5_turn_verification::S5ReviewTierPlanPolicyTable,
                    request,
                )
                .expect("review tier chip must handle remote receipt")
                .tier
        } else if let Some(linked) = local_linked_snap.as_ref() {
            let st = self.read_scheduler();
            let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
            for c in st.tasks.values() {
                if let Some(pid) = c.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                    children_by_parent.entry(pid).or_default().push(c);
                }
            }
            let computed = self.compute_task_review_tier_in_state(&children_by_parent, linked);
            let request = ticket_tier_request(
                ha_operators::subjects::s5_turn_verification::ReviewTierPlanMode::TicketLinked,
                computed,
            );
            ha_operators::subjects::s5_turn_verification::s5_review_tier_plan()
                .run(
                    &ha_operators::subjects::s5_turn_verification::S5ReviewTierPlanPolicyTable,
                    request,
                )
                .expect("review tier chip must handle linked ticket")
                .tier
        } else {
            let request = ticket_tier_request(
                ha_operators::subjects::s5_turn_verification::ReviewTierPlanMode::TicketDefault,
                ha_operators::review_op::ReviewTier::L1ConsolidatedRoot,
            );
            ha_operators::subjects::s5_turn_verification::s5_review_tier_plan()
                .run(
                    &ha_operators::subjects::s5_turn_verification::S5ReviewTierPlanPolicyTable,
                    request,
                )
                .expect("review tier chip must handle default ticket")
                .tier
        };
        let ctx = TicketAcceptancePlanContext {
            rec,
            remote_receipt_project_id: remote_receipt_project_id.as_deref(),
            local_linked_snap: local_linked_snap.as_deref(),
            local_linked_has_live_kids,
            parent_confirmed_ticket_receipts: &parent_confirmed_ticket_receipts,
            preprobed_report_facts: &preprobed_report_facts,
            review_tier,
        };
        let verdict = match s5_ticket_delivery_acceptance_plan().run(
            &ctx,
            TicketAcceptancePlanRequest {
                consumer,
                explicit_outcome,
            },
        ) {
            Ok(verdict) => verdict,
            Err(reason) => EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::MissingReviewGateFacts,
                reason,
            },
        };
        verdict
    }
    pub(crate) fn report_turn_failure(&self, task_id: &str, code: &str, message: &str) {
        self.report_turn_failure_with_retryability(task_id, code, message, false);
    }

    pub(crate) fn report_turn_failure_with_retryability(
        &self,
        task_id: &str,
        code: &str,
        message: &str,
        retryable: bool,
    ) {
        let recovery_class = classify_turn_recovery_class(code, message, retryable);
        let retryable = retryable
            || matches!(
                recovery_class,
                ha_types::ErrorRecoveryClass::RecoverableInfra
                    | ha_types::ErrorRecoveryClass::RecoverableWithProviderSwitch
            );
        let failure = BTreeMap::from([
            ("code".into(), json!(code)),
            ("message".into(), json!(message)),
            ("retryable".into(), json!(retryable)),
            ("recoveryClass".into(), json!(recovery_class.as_str())),
        ]);
        if let Err(err) =
            self.store
                .append(&self.store.journal_path(task_id), "task.failed", failure)
        {
            eprintln!("task {task_id}: {message}; task.failed: {err}");
        }
        self.broadcast_update(
            "task.state_anomaly",
            json!({
                "taskId": task_id, "reason": code, "message": message,
            }),
        );
    }

    pub(crate) fn return_failed_turn(&self, task_id: &str, holder: &str, summary: &str) {
        let result = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))
            .and_then(|snap| {
                self.try_return_ownership_to_creator_with_report(ReviewReturnReportInput {
                    task_id: task_id,
                    snap: &snap,
                    holder: holder,
                    outcome: "failed",
                    explicit_verdict: None,
                    summary_note: summary,
                    report_path: None,
                    reviewed_delivery_version: None,
                })
            });
        if let Err(err) = result {
            self.report_turn_failure(task_id, "ownership.return_failed", &err.to_string());
        }
    }

    pub(crate) fn record_authorized_failure(
        &self,
        authority: TurnFailureAuthority<'_>,
        code: &str,
        message: &str,
    ) -> Result<bool, KernelError> {
        use TurnFailureAuthority::*;
        let id = match authority {
            Running(snap) | Checkpoint(snap) => &snap.task_id,
        };
        let recorded: bool = self.store.with_task_journal(id, |journal| {
            match authority {
                Running(snap) => {
                    let current = self.turn_return_snapshot(id, snap)?;
                    if !ha_operators::fsm::turn_tool_policy_op::tool_turn_still_running(&current) {
                        return Ok::<bool, KernelError>(false);
                    }
                }
                Checkpoint(_) => {
                    let current = self
                        .store
                        .rebuild_task_snapshot(id)
                        .ok_or_else(|| KernelError::UnknownTask(id.into()))?;
                    if current.stage == Some(TaskStage::Closed) {
                        return Ok::<bool, KernelError>(false);
                    }
                }
            }
            let failure = BTreeMap::from([
                ("code".into(), json!(code)),
                ("message".into(), json!(message)),
                ("retryable".into(), json!(false)),
            ]);
            journal.append(&journal.journal_path(id), "task.failed", failure)?;
            Ok::<bool, KernelError>(true)
        })??;
        if recorded {
            self.reconcile_plan_steps_on_terminal(id, "failed");
        }
        Ok(recorded)
    }

    pub(crate) fn turn_return_snapshot(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
    ) -> Result<TaskSnapshot, KernelError> {
        let current = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?;
        let cur_id = current.task_id.as_str();
        if snap.task_id != cur_id {
            return Err(KernelError::Invalid(
                "turn snapshot belongs to another task".into(),
            ));
        }
        if current.owner_epoch != snap.owner_epoch {
            let entries = self.store.replay(&self.store.journal_path(cur_id));
            if !ha_operators::cache_slot_op::is_midturn_input_only_epoch_advance(
                snap,
                &current,
                &entries,
            ) {
                return Err(KernelError::CasConflict {
                    task_id: cur_id.into(),
                    expected: snap.owner_epoch,
                    actual: current.owner_epoch,
                });
            }
        }
        if current.current_owner != snap.current_owner {
            return Err(KernelError::Invalid(format!(
                "任务 {cur_id} 的执行权已变更。"
            )));
        }
        Ok(current)
    }

    pub(crate) fn resume_review_return(
        &self,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        verdict: Option<&str>,
        report_path: Option<&str>,
        version: Option<u64>,
    ) -> Result<Option<String>, KernelError> {
        if snap.subagent_role != Some(ha_types::SubagentRole::Reviewer) {
            return Ok(None);
        }
        let id = &snap.task_id;
        let current = self
            .store
            .rebuild_task_snapshot(id)
            .ok_or_else(|| KernelError::UnknownTask(id.clone()))?;
        let events = self.store.replay(&self.store.journal_path(id));
        let Some((target, receipt)) = validate_resumed_review_return_event(
            &current,
            &events,
            holder,
            outcome,
            verdict,
            report_path,
            version,
        )
        .map_err(KernelError::Invalid)?
        else {
            return Ok(None);
        };
        self.publish_returned_review(&current, &receipt)?;
        Ok(Some(target))
    }

    pub fn try_return_ownership_to_creator_with_report(
        &self,
        input: ReviewReturnReportInput<'_>,
    ) -> Result<Option<String>, KernelError> {
        let ReviewReturnReportInput {
            task_id,
            snap,
            holder,
            outcome,
            explicit_verdict,
            summary_note,
            report_path,
            reviewed_delivery_version,
        } = input;
        if task_id == snap.task_id {
            if let Some(target) = self.resume_review_return(
                snap,
                holder,
                outcome,
                explicit_verdict,
                report_path,
                reviewed_delivery_version,
            )? {
                return Ok(Some(target));
            }
        }
        let effective_snap = self.turn_return_snapshot(task_id, snap)?;
        self.return_authorized_turn(
            &effective_snap,
            holder,
            (outcome, explicit_verdict, summary_note),
            (report_path, reviewed_delivery_version),
        )
    }

    pub(crate) fn return_authorized_turn(
        &self,
        effective_snap: &TaskSnapshot,
        holder: &str,
        (outcome, explicit_verdict, summary_note): (&str, Option<&str>, &str),
        (report_path, reviewed_delivery_version): (Option<&str>, Option<u64>),
    ) -> Result<Option<String>, KernelError> {
        let task_id = effective_snap.task_id.as_str();
        if self.complete_memory_independent_review(effective_snap, outcome, summary_note) {
            return Ok(Some("framework-memory-reviewer".to_string()));
        }
        if self.complete_approval_independent_audit(effective_snap, outcome, summary_note)
            || self.complete_memory_reconcile(effective_snap, outcome, summary_note)
        {
            return Ok(None);
        }

        let registered_agents = self.collect_registered_agent_keys();
        let parent_tid = effective_snap
            .parent_task_id
            .as_deref()
            .filter(|s| !s.trim().is_empty());
        let ticket_issuer_key = effective_snap
            .ticket_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|tkt_id| self.get_structured_ticket(tkt_id).map(|rec| rec.from_agent_key));
        let origin = self.try_resolve_origin_initiator(effective_snap)?;
        let parent_already_sources = parent_tid
            .and_then(|pid| {
                self.store
                    .rebuild_task_snapshot(pid)
                    .map(|p| p.accounted_delivery_sources)
                    .or_else(|| {
                        self.read_scheduler()
                            .tasks
                            .get(pid)
                            .map(|p| p.accounted_delivery_sources.clone())
                    })
            })
            .unwrap_or_default();
        let (parent_agent_key, has_open_parent_to_wake, stale_branch_parent, project_has_other_live) = {
            let st = self.read_scheduler();
            let parent_snap = parent_tid.and_then(|pid| st.tasks.get(pid));
            let p_ak = parent_snap.and_then(|p| p.agent_key.clone());
            let stale_branch = parent_snap.is_some_and(|p| {
                effective_snap
                    .parent_branch_epoch
                    .is_some_and(|ep| ep != p.branch_epoch)
            });
            let open_p = !stale_branch
                && parent_snap.is_some_and(|p| {
                    !p.archived && p.stage != Some(TaskStage::Closed) && !p.status.is_terminal()
                });
            let other_live = effective_snap.project_id.as_deref().is_some_and(|pid| {
                st.tasks.values().any(|t| {
                    t.task_id != task_id
                        && !t.archived
                        && t.project_id.as_deref() == Some(pid)
                        && t.stage != Some(TaskStage::Closed)
                        && !t.status.is_terminal()
                })
            });
            (p_ak, open_p, stale_branch, other_live)
        };

        let admitted = {
            let ret_ctx = OwnershipReturnContext {
                effective_snap,
                registered_agents: &registered_agents,
                parent_agent_key: parent_agent_key.as_deref(),
                ticket_issuer_key: ticket_issuer_key.as_deref(),
                origin_initiator_key: &origin,
                parent_accounted_delivery_sources: &parent_already_sources,
                has_open_parent_to_wake,
                project_has_other_live_tasks: project_has_other_live,
            };
            let res = s5_ownership_return_settlement()
                .run(
                    &ret_ctx,
                    OwnershipReturnSettlementRequest(Box::new(
                        OwnershipReturnSettlementRequestBody {
                            holder: holder.to_string(),
                            outcome: outcome.to_string(),
                            explicit_verdict: explicit_verdict.map(ToString::to_string),
                            summary_note: summary_note.to_string(),
                            report_path: report_path.map(ToString::to_string),
                            reviewed_delivery_version,
                        },
                    )),
                )
                .map_err(KernelError::Invalid)?;
            res
        };

        let AdmittedOwnershipReturnSettlement::Execute(plan) = admitted else {
            return Ok(None);
        };

        if !stale_branch_parent {
            if let Some(ref pid) = plan.parent_task_id_for_delivery_sources {
                let unaccounted: Vec<Value> = plan
                    .parent_unaccounted_delivery_sources
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect();
                let mut upd = BTreeMap::new();
                upd.insert("accountedDeliverySources".into(), Value::Array(unaccounted));
                self.store
                    .append(&self.store.journal_path(pid), "task.updated", upd)?;
                let rebuilt_parent = self
                    .store
                    .rebuild_task_snapshot(pid)
                    .ok_or_else(|| KernelError::UnknownTask(pid.clone()))?;
                self.write_scheduler().tasks.insert(pid.clone(), Arc::new(rebuilt_parent));
            }
            if let Some(pid) = parent_tid {
                self.merge_child_changed_files_into_parent(pid, effective_snap)?;
            }
        }

        let target = plan.target_owner.clone();
        self.commit_turn_transition(task_id, |journal| {
            if let Some(ref receipt) = plan.review_receipt {
                ha_operators::task_ops::task_handoff_with_review_op(
                    journal,
                    task_id,
                    &plan.holder,
                    &target,
                    effective_snap.owner_epoch,
                    plan.target_stage,
                    Some(plan.handoff_reason),
                    Some(&plan.summary_note),
                    Some(receipt),
                )
            } else {
                task_handoff_op(
                    journal,
                    task_id,
                    &plan.holder,
                    &target,
                    effective_snap.owner_epoch,
                    plan.target_stage,
                    Some(plan.handoff_reason),
                    Some(&plan.summary_note),
                )
            }
        })?;
        if !stale_branch_parent {
            if let Some(ref receipt) = plan.review_receipt {
                self.publish_returned_review(effective_snap, receipt)?;
            }

            self.record_dispatch_event(DispatchLogEventSpec {
                task_id,
                parent_task_id: effective_snap.parent_task_id.as_deref(),
                ticket_id: effective_snap.ticket_id.as_deref(),
                actor_agent_key: &plan.holder,
                target_agent_key: Some(&target),
                subagent_role: effective_snap.subagent_role,
                task_kind: effective_snap.task_kind,
                action: "ownership.return",
                status: &plan.outcome,
                review_receipt_id: None,
                summary: Some(&plan.summary_note),
            });

            if let Some(card) = plan.final_summary_card {
                let chat_policy =
                    ha_operators::subjects::s11_projection::evaluate_session_chat_persistence(
                        "task_delivery",
                    )
                    .map_err(KernelError::Invalid)?;
                if chat_policy.persist_to_chat {
                    self.append_human_event_chat(
                        &card.target_agent,
                        Some(task_id),
                        card.event_card,
                        &card.clean_summary,
                    );
                }
                if chat_policy.deliver_to_agent_inbox {
                    let subject = format!("任务交付回执 · {} ({})", effective_snap.title, task_id);
                    self.send_agent_comm(&plan.holder, &card.target_agent, &subject, &card.clean_summary)?;
                }
            }
        }

        Ok(Some(target))
    }

    pub(crate) fn merge_child_changed_files_into_parent(
        &self,
        parent_id: &str,
        child_snap: &TaskSnapshot,
    ) -> Result<(), KernelError> {
        if child_snap.changed_files.is_empty() {
            return Ok(());
        }
        let parent_snap = {
            let st = self.read_scheduler();
            st.tasks.get(parent_id).cloned()
        }
        .or_else(|| self.store.rebuild_task_snapshot(parent_id).map(Arc::new));
        let Some(parent_snap) = parent_snap else {
            return Ok(());
        };
        if child_snap
            .parent_branch_epoch
            .is_some_and(|ep| ep != parent_snap.branch_epoch)
        {
            return Ok(());
        }
        let missing: Vec<String> = child_snap
            .changed_files
            .iter()
            .filter(|p| !parent_snap.changed_files.iter().any(|existing| existing == *p))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let mut m = BTreeMap::new();
        m.insert("childTaskId".into(), Value::String(child_snap.task_id.clone()));
        m.insert(
            "paths".into(),
            Value::Array(missing.into_iter().map(Value::String).collect()),
        );
        self.store
            .append(&self.store.journal_path(parent_id), "task.child_changes_merged", m)?;
        if let Some(rebuilt_parent) = self.store.rebuild_task_snapshot(parent_id) {
            self.write_scheduler()
                .tasks
                .insert(parent_id.to_string(), Arc::new(rebuilt_parent));
        }
        Ok(())
    }

    pub(crate) fn collect_live_descendant_ids_in_state(
        st: &crate::TaskSchedulerState,
        parent_task_id: &str,
    ) -> Vec<String> {
        collect_live_descendant_ids_pure(&st.tasks, &st.active, &st.queue, parent_task_id)
    }

    pub(crate) fn live_child_ids(&self, parent_task_id: &str) -> Vec<String> {
        let st = self.read_scheduler();
        let mut ids = Self::collect_live_descendant_ids_in_state(&st, parent_task_id);
        ids.extend(Self::live_delegated_peer_ids_in_state(&st, parent_task_id));
        ids.sort();
        ids.dedup();
        ids
    }

    pub(crate) fn has_live_children(&self, parent_task_id: &str) -> bool {
        !self.live_child_ids(parent_task_id).is_empty()
    }

    pub(crate) fn is_outgoing_ticket_still_live_in_state(
        st: &crate::TaskSchedulerState,
        t: &ha_types::TicketRecord,
    ) -> bool {
        is_outgoing_ticket_still_live_pure(&st.tasks, &st.active, &st.queue, t)
    }

    pub(crate) fn has_live_outgoing_tickets_in_state(
        st: &crate::TaskSchedulerState,
        ticket_idx: &crate::tickets::TicketLedgerIndex,
        from_task_id: &str,
    ) -> bool {
        ticket_idx
            .live_outgoing_by_from_task
            .get(from_task_id)
            .is_some_and(|indices| {
                indices.iter().any(|&i| {
                    ticket_idx
                        .all
                        .get(i)
                        .is_some_and(|t| Self::is_outgoing_ticket_still_live_in_state(st, t))
                })
            })
    }

    pub(crate) fn live_outgoing_ticket_ids(&self, from_task_id: &str) -> Vec<String> {
        let ticket_idx = self.load_ticket_ledger_index();
        let st = self.read_scheduler();
        let mut ids: Vec<String> = ticket_idx
            .live_outgoing_by_from_task
            .get(from_task_id)
            .into_iter()
            .flatten()
            .filter_map(|&i| ticket_idx.all.get(i))
            .filter(|t| Self::is_outgoing_ticket_still_live_in_state(&st, t))
            .map(|t| t.ticket_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn live_delegated_peer_ids_in_state(
        st: &crate::TaskSchedulerState,
        session_task_id: &str,
    ) -> Vec<String> {
        let Some(session) = st.tasks.get(session_task_id) else {
            return Vec::new();
        };
        collect_live_delegated_peer_ids_pure(
            &st.tasks,
            &st.active,
            &st.queue,
            session,
            Self::is_shared_main_session_task(session),
        )
    }

    pub(crate) fn live_outgoing_ticket_count_in_state(
        st: &crate::TaskSchedulerState,
        ticket_idx: &crate::tickets::TicketLedgerIndex,
        from_task_id: &str,
    ) -> usize {
        ticket_idx
            .live_outgoing_by_from_task
            .get(from_task_id)
            .into_iter()
            .flatten()
            .filter_map(|&i| ticket_idx.all.get(i))
            .filter(|t| Self::is_outgoing_ticket_still_live_in_state(st, t))
            .count()
    }

    pub(crate) fn inflight_wait_counts_in_state(
        sched: &crate::TaskSchedulerState,
        exec_pool: &crate::ManagedExecPoolState,
        ticket_idx: &crate::tickets::TicketLedgerIndex,
        task_id: &str,
    ) -> InflightWaitCounts {
        InflightWaitCounts {
            live_descendants: Self::collect_live_descendant_ids_in_state(sched, task_id).len(),
            live_delegated_peers: Self::live_delegated_peer_ids_in_state(sched, task_id).len(),
            live_outgoing_tickets: Self::live_outgoing_ticket_count_in_state(
                sched, ticket_idx, task_id,
            ),
            pending_timers: exec_pool
                .pending_timers
                .values()
                .filter(|tmr| tmr.task_id.as_deref() == Some(task_id))
                .count(),
            pending_managed_execs: Self::pending_managed_exec_count_in_state(exec_pool, task_id),
        }
    }

    pub(crate) fn has_inflight_delegations(&self, task_id: &str) -> bool {
        let ticket_idx = self.load_ticket_ledger_index();
        let sched = self.read_scheduler();
        let exec_pool = self.read_exec_pool();
        Self::inflight_wait_counts_in_state(&sched, &exec_pool, &ticket_idx, task_id).has_any()
    }

    pub(crate) fn cascade_close_reviewed_children(&self, parent_task_id: &str, outcome: &str) {
        let plan = {
            let st = self.read_scheduler();
            let ctx = CascadeCloseContext {
                parent_task_id,
                parent_outcome: outcome,
                tasks: &st.tasks,
                active: &st.active,
                queue: &st.queue,
            };
            let res = s5_cascade_close_children_plan().run(
                &ctx,
                CascadeCloseRequest {
                    parent_outcome_succeeded: outcome == "succeeded",
                },
            );
            res
        };
        let Ok(plan) = plan else {
            return;
        };
        let mut failed_children: HashSet<String> = HashSet::new();
        let mut removed_any_timer = false;
        let mut cancelled_exec_txs = Vec::new();
        let mut cancelled_any_exec = false;
        for dir in plan.directives {
            let child_snap_opt = self.read_scheduler().tasks.get(&dir.child_task_id).cloned();
            if let Some(ref child_snap) = child_snap_opt {
                if child_snap.parent_task_id.is_none()
                    && dir.outcome == "succeeded"
                    && self
                        .admit_task_close(
                            child_snap,
                            false,
                            &dir.outcome,
                            child_snap.delivery_outcome,
                            false,
                        )
                        .is_err()
                {
                    failed_children.insert(dir.child_task_id);
                    continue;
                }
            }
            if !failed_children.is_empty() && self.has_live_children(&dir.child_task_id) {
                failed_children.insert(dir.child_task_id);
                continue;
            }
            if let Ok(closed) = ha_operators::task_ops::task_close_with_delivery_op(
                &self.store,
                &dir.child_task_id,
                "admin",
                &[],
                &dir.outcome,
                Some(dir.summary),
                dir.delivery_outcome,
            ) {
                if let Err(err) = self.merge_child_changed_files_into_parent(parent_task_id, &closed) {
                    eprintln!("[cascade_close] merge child changed_files into {parent_task_id} failed: {err}");
                }
                {
                    let mut st = self.write_scheduler();
                    let mut mailbox = self.write_mailbox();
                    let mut exec_pool = self.write_exec_pool();
                    st.queue.retain(|id| id != &dir.child_task_id);
                    st.pending_requeue.remove(&dir.child_task_id);
                    Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, &dir.child_task_id);
                    removed_any_timer |= Self::cancel_timers_for_task_in_state(&mut exec_pool, &dir.child_task_id);
                    let (exec_txs, exec_changed) = Self::cancel_managed_exec_for_task_in_state(
                        &mut exec_pool,
                        &dir.child_task_id,
                        "父任务关闭级联停止子任务",
                    );
                    cancelled_exec_txs.extend(exec_txs);
                    cancelled_any_exec |= exec_changed;
                    st.tasks.insert(dir.child_task_id.clone(), Arc::new(closed));
                }
                self.reconcile_plan_steps_on_terminal(&dir.child_task_id, &dir.outcome);
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "taskId": dir.child_task_id,
                        "closed": true,
                        "cascadeFromParent": parent_task_id,
                    }),
                );
            } else {
                failed_children.insert(dir.child_task_id);
            }
        }
        for tx in cancelled_exec_txs {
            if let Err(_ignored) = tx.send(true) {}
        }
        if removed_any_timer {
            self.save_pending_timers();
        }
        if cancelled_any_exec {
            self.save_managed_exec_jobs();
        }
    }

    pub(crate) fn project_exists(&self, project_id: &str) -> bool {
        let st = self.read_workspaces();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .any(|p| p.id == project_id)
    }

    pub(crate) fn notify_dag_reevaluation(&self, trigger_task_id: &str, trigger_kind: &str) {
        let summary = {
            let st = self.read_scheduler();
            if st
                .tasks
                .get(trigger_task_id)
                .is_some_and(|s| s.is_design_member())
            {
                return;
            }
            let proj_id = st.tasks.get(trigger_task_id).and_then(|s| s.project_id.clone());
            let scoped: HashMap<String, Arc<TaskSnapshot>> = st
                .tasks
                .iter()
                .filter(|(_, t)| proj_id.is_none() || t.project_id == proj_id)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            ha_operators::dag_sched_op::summarize_dag_state(&scoped, &st.active)
        };
        self.broadcast_update(
            "dag.reevaluated",
            json!({
                "triggerTaskId": trigger_task_id,
                "triggerKind": trigger_kind,
                "dagSummary": summary,
            }),
        );
    }
}

use pipeline_runtime::operators::parse_gate;

#[cfg(test)]
mod compaction_transient_classification {
    use super::classify_turn_recovery_class;
    use ha_types::ErrorRecoveryClass;

    #[test]
    fn compaction_transport_errors_are_recoverable_infra() {
        let msg = "error sending request for url (http://100.66.1.82:10000/v1/responses)";
        assert_eq!(
            classify_turn_recovery_class("compaction.model_error", msg, false),
            ErrorRecoveryClass::RecoverableInfra
        );
        assert_eq!(
            classify_turn_recovery_class("compaction.provider", "resolve failed", false),
            ErrorRecoveryClass::RecoverableInfra
        );
        assert_eq!(
            classify_turn_recovery_class("compaction.timeout", "语义压缩请求超时", false),
            ErrorRecoveryClass::RecoverableInfra
        );
    }
}
