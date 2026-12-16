use super::*;

pub(crate) enum TurnFailureAuthority<'a> {
    Running(&'a TaskSnapshot),
    Checkpoint(&'a TaskSnapshot),
}

impl KernelRuntime {
    pub(crate) fn ticket_delivery_outcome(
        &self,
        rec: &ha_types::TicketRecord,
        explicit: Option<ha_types::DeliveryOutcome>,
    ) -> Result<ha_types::DeliveryOutcome, String> {
        // Ticket acceptance is bound to its current execution Task. Historical Tasks can
        // remain attached to the same Ticket after rebinding or reopening; they cannot
        // contribute an outcome to the current delivery.
        let recorded = rec.remote_delivery_outcome.or_else(|| rec.linked_task_id.as_deref()
            .and_then(|task_id| self.read_state().tasks.get(task_id).cloned())
            .filter(|task| !task.archived)
            .and_then(|task| task.delivery_outcome));
        if let (Some(requested), Some(current)) = (explicit, recorded) {
            if (requested == ha_types::DeliveryOutcome::Rejected
                || current == ha_types::DeliveryOutcome::Rejected)
                && requested != current
            {
                return Err(format!(
                    "Ticket {} deliveryOutcome 与当前绑定 Task 的结构化结果不一致",
                    rec.ticket_id
                ));
            }
        }
        if let Some(outcome) = explicit.or(recorded) {
            return Ok(outcome);
        }
        let exempt = ha_operators::fsm::lookup_admission_by_wire_kind(&rec.kind)
            .is_some_and(|row| row.review_policy == ha_operators::fsm::DispatchReviewPolicy::Exempt);
        if exempt {
            return Ok(ha_types::DeliveryOutcome::VerifiedDelivered);
        }
        Err(format!("Ticket {} 缺少结构化 deliveryOutcome，不能凭摘要或 ReviewReceipt 核销", rec.ticket_id))
    }

    pub(crate) fn is_registered_agent(&self, agent_key: &str) -> bool {
        let key = agent_key.trim();
        if key.is_empty() {
            return false;
        }
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut any_registered = false;
        for proj in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            for a in &proj.agents {
                any_registered = true;
                if a.key == key {
                    return true;
                }
            }
        }
        !any_registered
    }

    /// Resolve the registered user-facing Explicit/CEO agent key for a task so that terminal
    /// summaries ALWAYS advance the visible Explicit/CEO session conversation (never falling into
    /// an unregistered orphan key).
    fn collect_registered_agent_keys(&self) -> HashSet<String> {
        let st = self.read_state();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
            .collect()
    }

    pub(crate) fn resolve_registered_explicit_hub(&self, snap: &TaskSnapshot) -> String {
        let registered_agents = self.collect_registered_agent_keys();
        let origin = self.resolve_origin_initiator(snap);
        ha_operators::status_projection_op::resolve_project_scoped_explicit_hub(
            snap.project_id.as_deref(),
            &origin,
            &registered_agents,
        )
    }

    pub(crate) fn build_task_conclusion_meta(
        &self,
        snap: &TaskSnapshot,
        outcome: &str,
        summary: Option<&str>,
    ) -> crate::projection::TaskConclusionMeta {
        let mut children: Vec<TaskSnapshot> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|c| {
                    c.parent_task_id.as_deref() == Some(snap.task_id.as_str())
                        && !c.is_memory_background()
                        && !c.is_design_member()
                        && !c.is_system_diagnostic()
                })
                .cloned()
                .collect()
        };
        children.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.task_id.cmp(&b.task_id)));
        let delegated_steps = children
            .into_iter()
            .map(|c| {
                let agent_key = c
                    .agent_key
                    .as_deref()
                    .or(c.current_owner.as_deref())
                    .unwrap_or("");
                let role_label = match c.subagent_role {
                    Some(ha_types::SubagentRole::Worker) => "Worker",
                    Some(ha_types::SubagentRole::Reviewer) => "Reviewer",
                    Some(ha_types::SubagentRole::Auditor) => "Auditor",
                    None => match ha_types::ConsoleAgentRole::from_agent_key(agent_key) {
                        ha_types::ConsoleAgentRole::Implicit => "隐式执行",
                        ha_types::ConsoleAgentRole::Explicit => "显式协调",
                        ha_types::ConsoleAgentRole::Ceo => "CEO",
                        ha_types::ConsoleAgentRole::Patrol => "巡检",
                        ha_types::ConsoleAgentRole::Auditor => "审计",
                        ha_types::ConsoleAgentRole::Memory => "记忆",
                    },
                };
                let step_outcome = c
                    .checkpoint
                    .as_ref()
                    .map(|ck| ck.outcome.as_str())
                    .unwrap_or_else(|| match c.status {
                        ha_types::TaskStatus::Succeeded => "succeeded",
                        ha_types::TaskStatus::Failed => "failed",
                        ha_types::TaskStatus::Blocked => "blocked",
                        ha_types::TaskStatus::Stopped => "stopped",
                        _ => "running",
                    });
                let step_summary: String = c
                    .checkpoint
                    .as_ref()
                    .map(|ck| ck.summary.trim())
                    .filter(|s| !s.is_empty())
                    .or_else(|| c.progress_note.as_deref().map(str::trim).filter(|s| !s.is_empty()))
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect();
                json!({
                    "taskId": c.task_id,
                    "role": role_label,
                    "agentKey": agent_key,
                    "title": c.title,
                    "status": c.status,
                    "outcome": step_outcome,
                    "summary": step_summary,
                })
            })
            .collect();
        let conclusion_summary = summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.checkpoint
                    .as_ref()
                    .map(|ck| ck.summary.trim())
                    .filter(|s| !s.is_empty())
            })
            .map(ToString::to_string);
        let delivery_outcome = snap.delivery_outcome.and_then(|d| {
            serde_json::to_value(d)
                .ok()
                .and_then(|v| v.as_str().map(ToString::to_string))
        });
        crate::projection::TaskConclusionMeta {
            task_title: snap.title.clone(),
            task_outcome: outcome.trim().to_string(),
            delivery_outcome,
            conclusion_summary,
            delegated_steps,
        }
    }

    /// Emits a formal conclusion summary into the Explicit/CEO session when a top-level task
    /// (or a task whose parent is already closed/absent) terminates, advancing the session
    /// forward as the Live Zone clears.
    pub(crate) fn emit_explicit_session_summary_if_top_level(&self, task_id: &str, summary: &str) {
        let outcome = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .get(task_id)
                .map(|s| match s.status {
                    ha_types::TaskStatus::Failed => "failed",
                    ha_types::TaskStatus::Blocked => "blocked",
                    ha_types::TaskStatus::Stopped => "stopped",
                    _ => "succeeded",
                })
                .unwrap_or("succeeded")
        };
        self.emit_explicit_session_conclusion_if_top_level(task_id, outcome, summary, summary);
    }

    pub(crate) fn emit_explicit_session_conclusion_if_top_level(
        &self,
        task_id: &str,
        outcome: &str,
        summary: &str,
        user_delivery: &str,
    ) {
        let trimmed = user_delivery.trim();
        if trimmed.is_empty() {
            return;
        }
        let (snap_opt, has_live_parent) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let snap = st.tasks.get(task_id).cloned();
            let live_parent = snap
                .as_ref()
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks.get(pid))
                .map(|p| {
                    !p.archived
                        && p.stage != Some(TaskStage::Closed)
                        && !ha_operators::status_projection_op::classify_task_status(p.status)
                            .is_parent_terminal_for_review
                })
                .unwrap_or(false);
            (snap, live_parent)
        };
        let Some(snap) = snap_opt else {
            return;
        };
        // Table-driven Session Chat Purity: only direct user-facing Explicit/CEO task conclusions
        // may enter the Explicit/CEO Session chat. Memory Agent audits, internal Ticket/Implicit
        // lifecycles, and subagent tasks NEVER leak into the user's Session conversation.
        let task_owner_key = snap
            .agent_key
            .as_deref()
            .or(snap.current_owner.as_deref())
            .unwrap_or("");
        let task_role = ha_types::ConsoleAgentRole::from_agent_key(task_owner_key);
        let is_internal_ticket_task = snap.is_internal_ticket_task();
        let chat_source = ha_operators::fsm::classify_task_conclusion_chat_source(
            task_role,
            snap.subagent_role.is_some(),
            has_live_parent,
            is_internal_ticket_task,
        );
        if ha_operators::fsm::evaluate_session_chat_visibility(chat_source)
            != ha_operators::fsm::CrossObjectVerdict::Allow
        {
            return;
        }
        let hub = self.resolve_registered_explicit_hub(&snap);
        let meta = self.build_task_conclusion_meta(&snap, outcome, Some(summary));
        self.append_task_conclusion_chat_with_meta(trimmed, &hub, task_id, Some(&meta));
    }

    /// Non-returning callback used by the archive path.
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
        let result = self.store.rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))
            .and_then(|snap| Self::commit_terminal_summary(
                &self.store, &snap, outcome, summary, process_label, file_changes,
            ));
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
        let effective_detail = if detail.trim().is_empty() {
            summary
        } else {
            detail
        };
        commit_checkpoint(
            journal,
            &snap.task_id,
            CommitCheckpointInput {
                outcome: outcome.into(),
                summary: summary.into(),
                turn_count: snap.turn_count,
                compressed: Some(ha_types::CompressedCheckpoint {
                    summary: summary.into(),
                    purpose: Some(snap.title.clone()),
                    process: Some(process_label.into()),
                    result: Some(effective_detail.into()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: file_changes.to_vec(),
                }),
                recovery_state: None,
            },
        )
    }

    /// Resolve the registered upward receiver for a completed non-explicit task so summaries
    /// NEVER fall into a black hole when `creator_id == holder` or `creator_id` is an unregistered
    /// orphan agent key. Falls back to the project's registered Explicit agent or `global:ceo`.
    fn resolve_registered_return_target(&self, snap: &TaskSnapshot, holder: &str) -> String {
        let registered_agents = self.collect_registered_agent_keys();
        let parent_agent_key = snap.parent_task_id.as_deref().and_then(|pid| {
            self.read_state()
                .tasks
                .get(pid)
                .and_then(|parent| parent.agent_key.clone())
        });
        let ticket_issuer_key = snap
            .ticket_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|tkt_id| self.get_structured_ticket(tkt_id).map(|rec| rec.from_agent_key));
        let origin = self.resolve_origin_initiator(snap);
        let candidates = ha_operators::escalation_op::LineageReturnCandidates {
            parent_agent_key: parent_agent_key.as_deref(),
            ticket_issuer_key: ticket_issuer_key.as_deref(),
            creator_id: snap.creator_id.as_deref(),
            origin_initiator_key: Some(origin.as_str()),
            project_id: snap.project_id.as_deref(),
        };
        ha_operators::escalation_op::resolve_lineage_return_target(
            &candidates,
            holder,
            &registered_agents,
        )
    }

    /// Walks `parent_task_id` chain up to find the root task ID for full concurrent dispatch correlation.
    pub fn resolve_root_task_id(&self, task_id: &str) -> String {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut cur = task_id.to_string();
        for _ in 0..16 {
            let Some(parent) = st
                .tasks
                .get(&cur)
                .and_then(|t| t.parent_task_id.as_deref())
                .filter(|p| !p.trim().is_empty() && *p != cur.as_str())
            else {
                break;
            };
            cur = parent.to_string();
        }
        cur
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_dispatch_event(
        &self,
        task_id: &str,
        parent_task_id: Option<&str>,
        ticket_id: Option<&str>,
        actor_agent_key: &str,
        target_agent_key: Option<&str>,
        subagent_role: Option<ha_types::SubagentRole>,
        task_kind: Option<ha_types::TaskKind>,
        action: &str,
        status: &str,
        review_receipt_id: Option<&str>,
        summary: Option<&str>,
    ) {
        let root_task_id = self.resolve_root_task_id(task_id);
        let role_str = subagent_role.map(|r| match r {
            ha_types::SubagentRole::Worker => "worker".to_string(),
            ha_types::SubagentRole::Reviewer => "reviewer".to_string(),
            ha_types::SubagentRole::Auditor => "auditor".to_string(),
        });
        let kind_str = task_kind.map(|k| match k {
            ha_types::TaskKind::Simple => "simple".to_string(),
            ha_types::TaskKind::Fast => "fast".to_string(),
            ha_types::TaskKind::Search => "search".to_string(),
            ha_types::TaskKind::Coding => "coding".to_string(),
            ha_types::TaskKind::Debug => "debug".to_string(),
            ha_types::TaskKind::Work => "work".to_string(),
        });
        let ev = ha_operators::dispatch_log_op::DispatchLogEvent {
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            root_task_id,
            task_id: task_id.to_string(),
            parent_task_id: parent_task_id.map(ToString::to_string),
            ticket_id: ticket_id.map(ToString::to_string),
            actor_agent_key: actor_agent_key.to_string(),
            target_agent_key: target_agent_key.map(ToString::to_string),
            subagent_role: role_str,
            task_kind: kind_str,
            action: action.to_string(),
            status: status.to_string(),
            review_receipt_id: review_receipt_id.map(ToString::to_string),
            summary: summary.map(|s| s.chars().take(240).collect()),
        };
        ha_operators::dispatch_log_op::append_dispatch_event(&self.config.data_root, &ev);
    }

    /// Publish only the immutable result committed by the reviewer's handoff CAS.
    /// Ticket copies are staged first. The parent journal is the acceptance boundary.
    fn publish_returned_review(
        &self,
        reviewer: &TaskSnapshot,
        receipt: &ha_types::ReviewReceipt,
    ) -> Result<(), KernelError> {
        let parent_tid = receipt.reviewed_task_id.as_deref()
            .ok_or_else(|| KernelError::Invalid("review handoff missing parent".into()))?;
        let mut st = self.write_state();
        let published = self.store.with_task_journal(parent_tid, |journal| {
            let read_parent = || journal.rebuild_task_snapshot(parent_tid)
                .ok_or_else(|| KernelError::UnknownTask(parent_tid.into()));
            let parent = read_parent()?;
            if parent.review_receipts.contains(receipt) {
                st.tasks.insert(parent_tid.into(), parent);
                return Ok::<_, KernelError>(false);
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
            st.tasks.insert(parent_tid.into(), read_parent()?);
            Ok(true)
        })??;
        drop(st);
        if !published {
            return Ok(());
        }
        self.record_dispatch_event(
            parent_tid,
            None,
            receipt.review_ticket_id.as_deref(),
            &receipt.reviewer_agent_key,
            None,
            Some(ha_types::SubagentRole::Reviewer),
            reviewer.task_kind,
            "review.receipt",
            &receipt.verdict,
            Some(&receipt.receipt_id),
            Some(&receipt.summary),
        );
        Ok(())
    }

    /// Table-driven check (`REVIEW_GATE_POLICY_TABLE`): returns `true` ONLY when task `tid`
    /// genuinely requires an independent Reviewer `.md` report receipt before acceptance/close.
    /// Pure read-only / search / simple / fast tasks and Explicit/CEO roots whose children are
    /// exempt (`fast`/`simple`/`search`) return `false`.
    pub fn task_requires_plan_and_review(&self, tid: &str) -> Result<bool, String> {
        let task = self.read_state().tasks.get(tid).cloned();
        task.map(|task| self.requires_review_for(&task, false)).unwrap_or(Ok(false))
    }

    fn has_own_edits(task: &TaskSnapshot) -> bool {
        task.checkpoints.iter().any(|c| c.compressed.as_ref()
            .is_some_and(|cm| !cm.file_changes.is_empty()))
    }

    pub(crate) fn requires_review_for_children<'a, I>(
        task: &TaskSnapshot,
        pending_edits: bool,
        direct_children: I,
    ) -> Result<bool, String>
    where
        I: IntoIterator<Item = &'a TaskSnapshot>,
    {
        let role = task
            .agent_key
            .as_deref()
            .map(ConsoleAgentRole::from_agent_key)
            .unwrap_or(ConsoleAgentRole::Implicit);
        let is_explicit_or_ceo_root = task.parent_task_id.is_none()
            && matches!(role, ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo);
        let skips_gate_by_kind = task
            .task_kind
            .map(|k| k.skips_plan_and_review_gate())
            .unwrap_or(false);
        let requires_gate_by_kind = task
            .task_kind
            .map(|k| k.requires_plan_and_review())
            .unwrap_or(false);
        let has_own_write_scope_or_file_changes =
            pending_edits || !task.write_scope.is_empty() || Self::has_own_edits(task);
        let mut has_non_exempt_engineering_child = false;
        for child in direct_children {
            let classified = ha_operators::review_op::classify_non_exempt_engineering_child(
                child,
                &task.task_id,
                Self::has_own_edits(child),
            )?;
            has_non_exempt_engineering_child |= classified;
        }

        ha_operators::review_op::evaluate_review_gate_requirement(
            ha_operators::review_op::ReviewGateFacts {
                skips_gate_by_kind,
                requires_gate_by_kind,
                is_explicit_or_ceo_root,
                has_own_write_scope_or_file_changes,
                has_non_exempt_engineering_child,
            },
        )
        .map(|requirement| {
            requirement == ha_operators::review_op::ReviewGateRequirement::RequireStandaloneMdReview
        })
    }

    fn requires_review_for(&self, task: &TaskSnapshot, pending_edits: bool) -> Result<bool, String> {
        let st = self.read_state();
        let children = st
            .tasks
            .values()
            .filter(|c| c.parent_task_id.as_deref() == Some(task.task_id.as_str()));
        Self::requires_review_for_children(task, pending_edits, children)
    }

    pub(crate) fn snapshot_has_file_changes(snap: &TaskSnapshot) -> bool {
        snap.delivery_version > 0 || !snap.write_scope.is_empty() || Self::has_own_edits(snap)
    }

    /// Single authoritative runtime entry to the zero-IO pure engineering delivery acceptance
    /// operator (`ha_operators::review_op::adjudicate_engineering_delivery_acceptance`) for a `Task`.
    pub fn evaluate_task_delivery_acceptance(
        &self,
        tid: &str,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        let task = self.read_state().tasks.get(tid).cloned();
        let Some(task) = task else {
            return ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: None,
            };
        };
        self.evaluate_snapshot_delivery(&task, consumer, delivery_outcome, false)
    }

    /// Pre-indexed $O(\text{deg}(tid))$ evaluation sharing the exact same
    /// `adjudicate_engineering_delivery_acceptance` operator without $O(N)$ `st.tasks` scans.
    pub(crate) fn evaluate_snapshot_delivery_indexed(
        st: &crate::RuntimeState,
        children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
        ticket_idx: &crate::tickets::TicketLedgerIndex,
        task: &TaskSnapshot,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
        pending_edits: bool,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        use ha_operators::review_op::{
            evaluate_review_receipt_gate_scope, probe_review_report_file,
            resolve_dispatch_review_policy, summarize_valid_review_round,
            DelegatedChildrenAcceptanceFact, EngineeringDeliveryAcceptanceVerdict,
            ReceiptVerificationFact, ReviewReceiptGateScope, ReviewReceiptGateScopeFacts,
        };
        use ha_operators::subjects::s5_turn_verification::ReviewAcceptanceRequest;

        let tid = task.task_id.as_str();
        let direct_kids = children_by_parent
            .get(tid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let requires_plan_and_review = match Self::requires_review_for_children(
            task,
            pending_edits,
            direct_kids.iter().copied(),
        ) {
            Ok(required) => required,
            Err(reason) => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: ha_operators::review_op::EngineeringAcceptanceFailureKind::DecisionTableMismatch,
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
            let c_fc = Self::snapshot_has_file_changes(c);
            if c_fc {
                any_child_file_changes = true;
            }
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
        let has_live_outgoing_tickets =
            Self::has_live_outgoing_tickets_in_state(st, ticket_idx, tid);
        let has_live_children_or_delegations = has_live_kids || has_live_outgoing_tickets;

        let scope = match evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
            requires_plan_and_review,
            is_leaf_subagent: task.subagent_role.is_some(),
            parent_is_implicit_orchestrator: parent_is_implicit,
        }) {
            Ok(scope) => scope,
            Err(reason) => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: ha_operators::review_op::EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                    reason,
                };
            }
        };
        let delegated_children = if scope != ReviewReceiptGateScope::Exempt
            && !has_live_children_or_delegations
            && !pending_edits
            && !Self::has_own_edits(task)
            && task.review_receipts.is_empty()
            && !direct_eng_children.is_empty()
        {
            let mut last_verified = None;
            let mut failed: Option<(
                ha_operators::review_op::EngineeringAcceptanceFailureKind,
                String,
            )> = None;
            for (child_snap, child_delivery_outcome) in &direct_eng_children {
                match Self::evaluate_snapshot_delivery_indexed(
                    st,
                    children_by_parent,
                    ticket_idx,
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
        let dispatch_review_policy = match resolve_dispatch_review_policy(
            task.canonical_dispatch_kind.as_deref(),
            task.task_kind,
            task_tkt_kind,
        ) {
            Ok(policy) => policy,
            Err(reason) => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: ha_operators::review_op::EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                    reason,
                };
            }
        };
        let has_code_or_file_changes =
            pending_edits || Self::snapshot_has_file_changes(task) || any_child_file_changes;
        let round_summary =
            summarize_valid_review_round(&task.review_receipts, Some(task.task_id.as_str()));
        let latest_receipt = task
            .review_receipts
            .last()
            .filter(|_| !pending_edits)
            .cloned()
            .map(|r| {
                let report_fact = probe_review_report_file(r.report_path.as_deref());
                ReceiptVerificationFact {
                    receipt: r,
                    report_fact,
                }
            });
        let label = format!("任务 `{}`", task.task_id);
        crate::subjects::s5_turn_verification::adjudicate_review_acceptance(
            ReviewAcceptanceRequest {
                consumer,
                subject_label: label,
                target_task_id: Some(task.task_id.clone()),
                requires_engineering_review: scope != ReviewReceiptGateScope::Exempt,
                dispatch_review_policy,
                delivery_outcome,
                has_code_or_file_changes,
                has_live_children_or_delegations,
                current_delivery_version: task.delivery_version,
                rejected_rounds: round_summary.valid_rejection_count,
                latest_receipt,
                delegated_children,
            },
        )
    }

    pub(crate) fn evaluate_snapshot_delivery(
        &self,
        task: &TaskSnapshot,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
        pending_edits: bool,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        let ticket_idx = self.load_ticket_ledger_index();
        let st = self.read_state();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for c in st.tasks.values() {
            if let Some(pid) = c.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(c);
            }
        }
        Self::evaluate_snapshot_delivery_indexed(
            &st,
            &children_by_parent,
            &ticket_idx,
            task,
            consumer,
            delivery_outcome,
            pending_edits,
        )
    }

    /// Single authoritative runtime entry to the zero-IO pure engineering delivery acceptance
    /// operator (`ha_operators::review_op::adjudicate_engineering_delivery_acceptance`) for a `Ticket`.
    pub fn evaluate_ticket_delivery_acceptance(
        &self,
        rec: &ha_types::TicketRecord,
        consumer: ha_operators::review_op::AcceptanceConsumer,
        explicit_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict {
        use ha_operators::fsm::{lookup_admission_by_wire_kind, DispatchReviewPolicy};
        use ha_operators::review_op::{
            probe_review_report_file, summarize_valid_review_round,
            DelegatedChildrenAcceptanceFact, ReceiptVerificationFact,
        };
        use ha_operators::subjects::s5_turn_verification::ReviewAcceptanceRequest;

        let dispatch_review_policy = lookup_admission_by_wire_kind(&rec.kind)
            .map(|r| r.review_policy)
            .unwrap_or_else(|| {
                if ha_operators::fsm::ticket_kind_requires_review(&rec.kind) {
                    DispatchReviewPolicy::RequiredAlways
                } else {
                    DispatchReviewPolicy::Exempt
                }
            });
        let requires_engineering_review =
            !matches!(dispatch_review_policy, DispatchReviewPolicy::Exempt);
        let remote_receipt = rec.remote_report_idempotency_key.is_some()
            && rec.assignee_agent_key.starts_with("remote:");
        let remote_receipt_project_id = remote_receipt.then(|| {
            self.read_cluster()
                .remote_tickets
                .get(&rec.ticket_id)
                .map(|ticket| ticket.project_id.clone())
        }).flatten();

        let (linked_snap, has_live_children_or_delegations) = if !requires_engineering_review
            && explicit_outcome.is_none()
            && consumer == ha_operators::review_op::AcceptanceConsumer::SystemReconcile
        {
            (None, false)
        } else if remote_receipt {
            // `linked_task_id` carries the executor's task identity for remote proof. It belongs
            // to the peer's Journal and may collide with a local Task ID, so never resolve it in
            // the issuer's task graph.
            (None, false)
        } else {
            let st = self.read_state();
            let snap = rec
                .linked_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|ltid| st.tasks.get(ltid).cloned())
                .filter(|task| !task.archived);
            let live_kids = snap.as_ref().is_some_and(|s| {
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

        let effective_outcome = match self.ticket_delivery_outcome(rec, explicit_outcome) {
            Ok(outcome) => Some(outcome),
            Err(reason) => {
                let recorded = rec.remote_delivery_outcome.or_else(|| {
                    linked_snap.as_ref().and_then(|t| t.delivery_outcome)
                });
                let explicit_reject_conflict = matches!(
                    (explicit_outcome, recorded),
                    (Some(r), Some(c))
                        if (r == ha_types::DeliveryOutcome::Rejected
                            || c == ha_types::DeliveryOutcome::Rejected)
                            && r != c
                );
                if explicit_reject_conflict
                    || consumer == ha_operators::review_op::AcceptanceConsumer::SystemReconcile
                {
                    return ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                        kind: ha_operators::review_op::EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                        reason,
                    };
                }
                explicit_outcome.or(recorded)
            }
        };
        let has_code_or_file_changes = linked_snap
            .as_ref()
            .is_some_and(Self::snapshot_has_file_changes);

        // A Ticket may already contain a staged copy when a subsequent write
        // failed. Only a receipt present on its reviewed task is authoritative.
        let confirmed;
        let receipts_source: &[ha_types::ReviewReceipt] = match linked_snap.as_ref() {
            Some(s) if !s.review_receipts.is_empty() => &s.review_receipts,
            _ => {
                confirmed = if remote_receipt {
                    rec.review_receipts.iter().filter(|receipt| {
                        remote_receipt_project_id.as_deref().is_some_and(|project_id| {
                            ha_operators::review_op::adjudicate_remote_engineering_delivery(
                                &rec.kind,
                                project_id,
                                rec.remote_delivery_outcome,
                                rec.remote_delivery_proof.as_ref(),
                                Some(receipt),
                            )
                            .is_ok()
                        })
                    }).cloned().collect::<Vec<_>>()
                } else {
                    rec.review_receipts.iter().filter(|r| {
                        r.reviewed_task_id.as_deref()
                            .and_then(|id| self.store.rebuild_task_snapshot(id))
                            .is_some_and(|parent| parent.review_receipts.contains(r))
                    }).cloned().collect::<Vec<_>>()
                };
                &confirmed
            }
        };
        let remote_task_id = remote_receipt
            .then(|| {
                rec.remote_delivery_proof
                    .as_ref()
                    .map(|proof| proof.task_id.clone())
            })
            .flatten();
        let target_tid = linked_snap
            .as_ref()
            .map(|s| s.task_id.as_str())
            .or(remote_task_id.as_deref());
        let rejected_rounds =
            summarize_valid_review_round(receipts_source, target_tid).valid_rejection_count;
        let latest_receipt = receipts_source.last().cloned().map(|r| {
            // The executor node creates this receipt only after its local turn.end validates the
            // standalone report file. The authenticated cluster report is the proof boundary; the
            // remote path is not readable from this node, so probe it on the sender and preserve
            // the validated fact in the durable remote-report event.
            let report_fact = if remote_receipt {
                rec.remote_delivery_proof
                    .as_ref()
                    .map(|proof| {
                        if r.report_path.as_deref() != Some(proof.review_report_path.as_str()) {
                            ha_operators::review_op::ReviewReportFileFact::PathMismatch {
                                path: proof.review_report_path.clone(),
                                receipt_path: r.report_path.clone().unwrap_or_default(),
                            }
                        } else if proof.review_report_bytes
                            < ha_operators::review_op::MIN_REVIEW_REPORT_BYTES
                        {
                            ha_operators::review_op::ReviewReportFileFact::TooShort {
                                path: proof.review_report_path.clone(),
                                bytes: proof.review_report_bytes,
                            }
                        } else {
                            ha_operators::review_op::ReviewReportFileFact::Valid {
                                path: proof.review_report_path.clone(),
                                bytes: proof.review_report_bytes,
                            }
                        }
                    })
                    .unwrap_or(ha_operators::review_op::ReviewReportFileFact::MissingPath)
            } else {
                probe_review_report_file(r.report_path.as_deref())
            };
            ReceiptVerificationFact {
                receipt: r,
                report_fact,
            }
        });
        let current_delivery_version = linked_snap
            .as_ref()
            .map(|s| s.delivery_version)
            .or_else(|| {
                remote_receipt
                    .then(|| {
                        rec.remote_delivery_proof
                            .as_ref()
                            .map(|proof| proof.delivery_version)
                    })
                    .flatten()
            })
            .unwrap_or(0);
        let label = format!("Ticket `{}`（类型 `{}`）", rec.ticket_id, rec.kind);

        crate::subjects::s5_turn_verification::adjudicate_review_acceptance(
            ReviewAcceptanceRequest {
                consumer,
                subject_label: label,
                target_task_id: target_tid.map(str::to_string),
                requires_engineering_review,
                dispatch_review_policy,
                delivery_outcome: effective_outcome,
                has_code_or_file_changes: has_code_or_file_changes || remote_receipt,
                has_live_children_or_delegations,
                current_delivery_version,
                rejected_rounds,
                latest_receipt: latest_receipt.clone(),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            },
        )
    }

    /// Backwards-compatible wrapper routing directly through `evaluate_task_delivery_acceptance`.
    pub fn check_review_receipt_gate(
        &self,
        tid: &str,
    ) -> Result<Option<ha_types::ReviewReceipt>, String> {
        self.evaluate_task_delivery_acceptance(
            tid,
            ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
            Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        )
        .into_result()
    }

    pub fn return_ownership_to_creator(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
    ) -> Result<String, KernelError> {
        self.try_return_ownership_to_creator_with_report(
            task_id,
            snap,
            holder,
            outcome,
            explicit_verdict,
            summary_note,
            None,
            None,
        )?.ok_or_else(|| KernelError::Invalid(format!("任务 {task_id} 交回未产生实际接收回执。")))
    }

    /// Stream producers have no tool-result channel. Keep the original error
    /// visible even when the journal itself is the failing resource.
    pub(crate) fn report_turn_failure(&self, task_id: &str, code: &str, message: &str) {
        let failure = BTreeMap::from([
            ("code".into(), json!(code)),
            ("message".into(), json!(message)),
            ("retryable".into(), json!(false)),
        ]);
        if let Err(err) = self.store.append(&self.store.journal_path(task_id), "task.failed", failure) {
            eprintln!("task {task_id}: {message}; task.failed: {err}");
        }
        self.broadcast_update("task.state_anomaly", json!({
            "taskId": task_id, "reason": code, "message": message,
        }));
    }

    pub(crate) fn return_failed_turn(&self, task_id: &str, holder: &str, summary: &str) {
        let result = self.store.rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.into()))
            .and_then(|snap| self.try_return_ownership_to_creator_with_report(
                task_id, &snap, holder, "failed", None, summary, None, None,
            ));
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
        self.store.with_task_journal(id, |journal| {
            match authority {
                Running(snap) => {
                    let current = self.turn_return_snapshot(id, snap)?;
                    if !ha_operators::fsm::turn_tool_policy_op::tool_turn_still_running(&current) {
                        return Ok(false);
                    }
                }
                Checkpoint(_) => {
                    let current = self.store.rebuild_task_snapshot(id)
                        .ok_or_else(|| KernelError::UnknownTask(id.into()))?;
                    if current.stage == Some(TaskStage::Closed) {
                        return Ok(false);
                    }
                }
            }
            let failure = BTreeMap::from([
                ("code".into(), json!(code)),
                ("message".into(), json!(message)),
                ("retryable".into(), json!(false)),
            ]);
            journal.append(&journal.journal_path(id), "task.failed", failure)?;
            Ok(true)
        })?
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
            return Err(KernelError::Invalid("turn snapshot belongs to another task".into()));
        }
        if current.owner_epoch != snap.owner_epoch {
            return Err(KernelError::CasConflict {
                task_id: cur_id.into(),
                expected: snap.owner_epoch,
                actual: current.owner_epoch,
            });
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
        let current = self.store.rebuild_task_snapshot(id)
            .ok_or_else(|| KernelError::UnknownTask(id.clone()))?;
        let Some(event) = self.store.replay(&self.store.journal_path(id)).into_iter().rev()
            .take_while(|e| !matches!(e.kind.as_str(), "task.reopened" | "task.started"))
            .find(|e| e.kind == "task.handoff"
                && e.data.get("ownerEpoch").and_then(Value::as_u64) == Some(current.owner_epoch))
        else { return Ok(None) };
        let Some(data) = event.data.get("reviewReceipt") else { return Ok(None) };
        let receipt: ha_types::ReviewReceipt = serde_json::from_value(data.clone())?;
        let target = event.data.get("toOwner").and_then(Value::as_str)
            .ok_or_else(|| KernelError::Invalid("review handoff missing receiver".into()))?;
        if current.current_owner.as_deref() != Some(target)
            || receipt.reviewer_agent_key != holder || receipt.reviewer_task_id != *id
            || receipt.reviewed_task_id != current.parent_task_id
            || receipt.reviewed_delivery_version != version
            || receipt.report_path.as_deref() != report_path
            || Some(receipt.verdict.as_str())
                != ha_operators::review_op::resolve_review_verdict(verdict, outcome)
                    .map_err(KernelError::Invalid)?
            || event.data.get("reason").and_then(Value::as_str) != Some(
                ha_operators::review_op::evaluate_ownership_return_disposition(outcome, current.subagent_role)
                    .map_err(KernelError::Invalid)?.handoff_reason
            )
        {
            return Err(KernelError::Invalid(format!("conflicting review return for {id}")));
        }
        self.publish_returned_review(&current, &receipt)?;
        Ok(Some(target.into()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn try_return_ownership_to_creator_with_report(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
        report_path: Option<&str>,
        reviewed_delivery_version: Option<u64>,
    ) -> Result<Option<String>, KernelError> {
        if task_id == snap.task_id {
            if let Some(target) = self.resume_review_return(
                snap, holder, outcome, explicit_verdict, report_path, reviewed_delivery_version,
            )? {
                return Ok(Some(target));
            }
        }
        let effective_snap = self.turn_return_snapshot(task_id, snap)?;
        self.return_authorized_turn(
            &effective_snap, holder, outcome, explicit_verdict, summary_note, report_path,
            reviewed_delivery_version,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn return_authorized_turn(
        &self,
        effective_snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
        report_path: Option<&str>,
        reviewed_delivery_version: Option<u64>,
    ) -> Result<Option<String>, KernelError> {
        let task_id = effective_snap.task_id.as_str();
        // Memory Approval independent Reviewer callback: record advice, auto-reject only on
        // REJECT when auto mode is enabled (APPROVE always requires human confirmation), and self-close.
        if self.complete_memory_independent_review(effective_snap, outcome, summary_note) {
            return Ok(None);
        }
        // Approval Inbox independent Reviewer callback: record advice and self-close.
        if self.complete_approval_independent_audit(effective_snap, outcome, summary_note) {
            return Ok(None);
        }
        // Memory Ontology Reconciliation Reviewer callback: parse conflicts and self-close.
        if self.complete_memory_reconcile(effective_snap, outcome, summary_note) {
            return Ok(None);
        }
        let holder_role = ConsoleAgentRole::from_agent_key(holder);
        let is_non_explicit = matches!(
            holder_role,
            ConsoleAgentRole::Implicit | ConsoleAgentRole::Memory
        );
        let target = if is_non_explicit {
            self.resolve_registered_return_target(effective_snap, holder)
        } else {
            let Some(creator) = effective_snap.creator_id.as_deref() else {
                return Ok(None);
            };
            if creator.trim().is_empty() || creator == holder || creator == "user" {
                return Ok(None);
            }
            creator.to_string()
        };
        let is_subagent = effective_snap.subagent_role.is_some()
            || effective_snap.parent_task_id.as_deref().is_some_and(|p| !p.trim().is_empty());
        if target.trim().is_empty() || (target == holder && !is_subagent) {
            return Ok(None);
        }
        // Authoritative Delivery Version Law: advance the parent task's `delivery_version` ONLY
        // for newly unaccounted file-modification sources from this child, and propagate disk
        // write errors truthfully (`?`). Returning the same child result twice never double-increments.
        if effective_snap.subagent_role != Some(ha_types::SubagentRole::Reviewer) {
            fn push_unique(dst: &mut Vec<String>, tok: String) {
                if !tok.trim().is_empty() && !dst.iter().any(|x| x == &tok) {
                    dst.push(tok);
                }
            }
            let mut candidate_sources: Vec<String> = Vec::new();
            for src in &effective_snap.accounted_delivery_sources {
                if src.starts_with("self:") {
                    push_unique(&mut candidate_sources, format!("child:{task_id}:{src}"));
                } else {
                    push_unique(&mut candidate_sources, src.clone());
                }
            }
            if !candidate_sources.is_empty() {
                if let Some(parent_tid) = effective_snap
                    .parent_task_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    let parent_already = self
                        .store
                        .rebuild_task_snapshot(parent_tid)
                        .map(|p| p.accounted_delivery_sources)
                        .or_else(|| {
                            self.read_state()
                                .tasks
                                .get(parent_tid)
                                .map(|p| p.accounted_delivery_sources.clone())
                        })
                        .unwrap_or_default();
                    let unaccounted: Vec<Value> = candidate_sources
                        .into_iter()
                        .filter(|tok| !parent_already.iter().any(|x| x == tok))
                        .map(Value::String)
                        .collect();
                    if !unaccounted.is_empty() {
                        let mut upd = BTreeMap::new();
                        upd.insert("accountedDeliverySources".into(), Value::Array(unaccounted));
                        self.store.append(
                            &self.store.journal_path(parent_tid),
                            "task.updated",
                            upd,
                        )?;
                        let rebuilt_parent = self
                            .store
                            .rebuild_task_snapshot(parent_tid)
                            .ok_or_else(|| KernelError::UnknownTask(parent_tid.to_string()))?;
                        self.write_state()
                            .tasks
                            .insert(parent_tid.to_string(), rebuilt_parent);
                    }
                }
            }
        }
        let review = effective_snap.parent_task_id.as_deref()
            .filter(|id| !id.trim().is_empty()
                && effective_snap.subagent_role == Some(ha_types::SubagentRole::Reviewer))
            .map(|parent| ha_operators::review_op::build_review_receipt_versioned(
                effective_snap, holder, Some(parent), reviewed_delivery_version,
                outcome, explicit_verdict, summary_note, report_path,
            ))
            .transpose()
            .map_err(KernelError::Invalid)?
            .flatten();
        let disposition = ha_operators::review_op::evaluate_ownership_return_disposition(
            outcome,
            effective_snap.subagent_role,
        )
        .map_err(KernelError::Invalid)?;
        let target_stage = disposition.target_stage;
        let reason = disposition.handoff_reason;
        self.commit_turn_transition(task_id, |journal| {
            if let Some(receipt) = &review {
                ha_operators::task_ops::task_handoff_with_review_op(
                    journal, task_id, holder, &target, effective_snap.owner_epoch,
                    target_stage, Some(reason), Some(summary_note), Some(receipt),
                )
            } else {
                task_handoff_op(journal, task_id, holder, &target, effective_snap.owner_epoch,
                    target_stage, Some(reason), Some(summary_note))
            }
        })?;
        if let Some(receipt) = &review {
            self.publish_returned_review(effective_snap, receipt)?;
        }

        let snap = effective_snap;
        self.record_dispatch_event(
            task_id,
            snap.parent_task_id.as_deref(),
            snap.ticket_id.as_deref(),
            holder,
            Some(&target),
            snap.subagent_role,
            snap.task_kind,
            "ownership.return",
            outcome,
            None,
            Some(summary_note),
        );

        // Guaranteed Final Summary Presentation Law:
        // When a non-explicit runtime (`:implicit`) finishes and there is NO open parent task
        // left to wake up and synthesize, deliver a clear final summary directly to the receiving
        // user-facing Explicit/CEO agent's chat so the user NEVER faces a silent idle screen.
        let clean_summary = summary_note.trim();
        if is_non_explicit && !clean_summary.is_empty() && holder_role != ConsoleAgentRole::Memory {
            let has_open_parent_to_wake = snap
                .parent_task_id
                .as_deref()
                .and_then(|pid| self.get_task(pid))
                .map(|p| {
                    !p.snapshot.archived
                        && p.snapshot.stage != Some(TaskStage::Closed)
                        && !p.snapshot.status.is_terminal()
                })
                .unwrap_or(false);
            let target_role = ConsoleAgentRole::from_agent_key(&target);
            if !has_open_parent_to_wake
                && matches!(
                    target_role,
                    ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                )
            {
                let card_status = disposition.delivery_card_status;
                let project_has_other_live = snap
                    .project_id
                    .as_deref()
                    .map(|pid| {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.values().any(|t| {
                            t.task_id != task_id
                                && !t.archived
                                && t.project_id.as_deref() == Some(pid)
                                && t.stage != Some(TaskStage::Closed)
                                && !t.status.is_terminal()
                        })
                    })
                    .unwrap_or(false);
                let event_card = json!({
                    "kind": "task_delivery",
                    "status": card_status,
                    "sourceAgent": holder,
                    "taskId": task_id,
                    "taskTitle": snap.title,
                    "ticketId": snap.ticket_id,
                    "projectId": snap.project_id,
                    "projectDone": !project_has_other_live,
                    "summary": clean_summary,
                });
                self.append_human_event_chat(&target, Some(task_id), event_card, clean_summary);
            }
        }

        Ok(Some(target))
    }

    /// Transitive live non-closed descendant collector (`parentTaskId` BFS, cycle-safe).
    /// Note: `IdleYielded` intermediate children (`Succeeded` without `Closed`) and `ReadyForReview`
    /// children are not themselves counted as live unless active/queued, but their subtrees are still
    /// traversed so a live grandchild always blocks premature closure of its ancestors.
    pub(crate) fn collect_live_descendant_ids_in_state(
        st: &crate::RuntimeState,
        parent_task_id: &str,
    ) -> Vec<String> {
        let mut visited: HashSet<String> = HashSet::from([parent_task_id.to_string()]);
        let mut bfs: VecDeque<String> = VecDeque::from([parent_task_id.to_string()]);
        let mut ids: Vec<String> = Vec::new();
        while let Some(pid) = bfs.pop_front() {
            for t in st.tasks.values() {
                if t.archived || t.parent_task_id.as_deref() != Some(pid.as_str()) {
                    continue;
                }
                if !visited.insert(t.task_id.clone()) {
                    continue;
                }
                bfs.push_back(t.task_id.clone());
                let is_live = !matches!(t.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                    && (st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || ha_operators::status_projection_op::classify_task_status(t.status)
                            .is_non_terminal_live_child);
                if is_live {
                    ids.push(t.task_id.clone());
                }
            }
        }
        ids.sort();
        ids
    }

    pub(crate) fn live_child_ids(&self, parent_task_id: &str) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        Self::collect_live_descendant_ids_in_state(&st, parent_task_id)
    }

    pub(crate) fn has_live_children(&self, parent_task_id: &str) -> bool {
        !self.live_child_ids(parent_task_id).is_empty()
    }

    pub(crate) fn is_outgoing_ticket_still_live_in_state(
        st: &crate::RuntimeState,
        t: &ha_types::TicketRecord,
    ) -> bool {
        if !ha_operators::status_projection_op::classify_ticket_status(t.status).is_live_outgoing {
            return false;
        }
        if let Some(ref ltid) = t.linked_task_id {
            if let Some(child) = st.tasks.get(ltid) {
                let still_live = !child.archived
                    && !matches!(
                        child.stage,
                        Some(TaskStage::Closed | TaskStage::ReadyForReview)
                    )
                    && (st.active.contains(ltid)
                        || st.queue.iter().any(|q| q == ltid)
                        || ha_operators::status_projection_op::classify_task_status(child.status)
                            .is_non_terminal_live_child);
                if !still_live {
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn has_live_outgoing_tickets_in_state(
        st: &crate::RuntimeState,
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
        // Load TicketLedgerIndex BEFORE acquiring self.state.read() so we never hold RwLock across disk I/O.
        let ticket_idx = self.load_ticket_ledger_index();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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

    pub(crate) fn live_delegated_peer_ids(&self, session_task_id: &str) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let Some(session) = st.tasks.get(session_task_id) else {
            return Vec::new();
        };
        if !Self::is_shared_main_session_task(session) {
            return Vec::new();
        }
        let session_owner = ha_operators::fsm::effective_runtime_slot(session);
        let session_proj = session
            .project_id
            .as_deref()
            .map(ha_types::canonical_project_id);
        let mut ids: Vec<String> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.task_id != session_task_id
                    && t.parent_task_id.is_none()
                    && t.task_category.is_standard()
                    && t.creator_id.as_deref() == Some(session_owner)
                    && t.project_id.as_deref().map(ha_types::canonical_project_id) == session_proj
                    && !matches!(t.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                    && (st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || ha_operators::status_projection_op::classify_task_status(t.status)
                            .is_non_terminal_live_child)
            })
            .map(|t| t.task_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_inflight_delegations(&self, task_id: &str) -> bool {
        self.has_live_children(task_id)
            || !self.live_delegated_peer_ids(task_id).is_empty()
            || !self.live_outgoing_ticket_ids(task_id).is_empty()
            || self.has_pending_timer(task_id)
    }

    pub(crate) fn cascade_close_reviewed_children(&self, parent_task_id: &str, outcome: &str) {
        use ha_operators::dag_sched_op::{
            evaluate_parent_close_child_settlement, ParentCloseChildSettlementAction,
            ParentCloseChildSettlementFacts,
        };
        let mut descendants: Vec<(usize, String)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut visited: HashSet<String> = HashSet::from([parent_task_id.to_string()]);
            let mut bfs: VecDeque<(usize, String)> = VecDeque::from([(0usize, parent_task_id.to_string())]);
            let mut found = Vec::new();
            while let Some((depth, pid)) = bfs.pop_front() {
                for t in st.tasks.values() {
                    if t.archived || t.parent_task_id.as_deref() != Some(pid.as_str()) {
                        continue;
                    }
                    if !visited.insert(t.task_id.clone()) {
                        continue;
                    }
                    let next_depth = depth + 1;
                    found.push((next_depth, t.task_id.clone()));
                    bfs.push_back((next_depth, t.task_id.clone()));
                }
            }
            found
        };
        // Settle deepest descendants first so intermediate layers re-evaluate cleanly after leaves close.
        descendants.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let parent_outcome_is_succeeded = outcome == "succeeded";
        for (_, cid) in descendants {
            let plan = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                let Some(t) = st.tasks.get(&cid) else {
                    continue;
                };
                let is_active = st.active.contains(&cid) || st.queue.iter().any(|q| q == &cid);
                let has_live_descendants = !Self::collect_live_descendant_ids_in_state(&st, &cid).is_empty();
                let facts = ParentCloseChildSettlementFacts {
                    archived: t.archived,
                    is_closed: t.stage == Some(TaskStage::Closed),
                    is_active,
                    has_live_descendants,
                    parent_outcome_is_succeeded,
                    status: t.status,
                };
                match evaluate_parent_close_child_settlement(facts) {
                    Ok(ParentCloseChildSettlementAction::CloseWithParentOutcome) => Some((
                        outcome.to_string(),
                        if t.status == TaskStatus::ReadyForReview {
                            "父任务已正式关闭，级联收口待验收子任务"
                        } else {
                            "父任务已非成功关闭，级联收口未关闭子任务"
                        },
                    )),
                    Ok(ParentCloseChildSettlementAction::CloseWithOutcome(fixed_out)) => {
                        let summary = if fixed_out == "succeeded" {
                            "父任务已关闭，级联收口已完成子任务"
                        } else {
                            "父任务已关闭，级联收口已终结子任务"
                        };
                        Some((fixed_out.to_string(), summary))
                    }
                    Ok(ParentCloseChildSettlementAction::Skip) | Err(_) => None,
                }
            };
            let Some((child_outcome, summary)) = plan else {
                continue;
            };
            let child_delivery = if child_outcome == "succeeded" {
                None
            } else {
                Some(ha_types::DeliveryOutcome::Rejected)
            };
            if let Ok(closed) = ha_operators::task_ops::task_close_with_delivery_op(
                &self.store,
                &cid,
                "admin",
                &[],
                &child_outcome,
                Some(summary),
                child_delivery,
            ) {
                {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    st.queue.retain(|id| id != &cid);
                    st.pending_requeue.remove(&cid);
                    Self::cancel_coalesced_notification_wake_in_state(&mut st, &cid);
                    st.tasks.insert(cid.clone(), closed);
                }
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": cid, "closed": true, "cascadeFromParent": parent_task_id }),
                );
            }
        }
    }

    /// Non-blocking Manager Advisory for unproductive zero-progress handoff loops.
    /// Normal multi-round collaboration across Explicit <-> Implicit or across projects is NEVER
    /// brutally circuit-broken. Only if >= 6 consecutive handoffs occur between the same pair
    /// with ZERO real progress (`checkpoint`, successful `tool.result`, or `task.input`), return
    /// an advisory prompting the Explicit/CEO Manager to inspect details and stop/close or redirect.
    pub(crate) fn detect_unproductive_handoff_advisory(
        &self,
        task_id: &str,
        from_owner: &str,
        to_owner: &str,
    ) -> Option<String> {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let last_progress_seq = entries
            .iter()
            .rev()
            .find(|e| {
                matches!(
                    e.kind.as_str(),
                    "task.input" | "task.approval_resolved" | "checkpoint"
                ) || (e.kind == "tool.result"
                    && e.data.get("ok").and_then(|v| v.as_bool()) == Some(true)
                    && e.data.get("name").and_then(|v| v.as_str()) != Some("task.handoff"))
            })
            .map(|e| e.seq)
            .unwrap_or(0);
        let mut pair_bounces = 0usize;
        let norm_pair = |a: &str, b: &str| -> (String, String) {
            if a <= b {
                (a.to_string(), b.to_string())
            } else {
                (b.to_string(), a.to_string())
            }
        };
        let target_pair = norm_pair(from_owner, to_owner);
        for e in entries.iter().filter(|e| e.seq > last_progress_seq) {
            if e.kind == "task.handoff" {
                let a = e
                    .data
                    .get("fromOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let b = e.data.get("toOwner").and_then(|v| v.as_str()).unwrap_or("");
                if !a.is_empty() && !b.is_empty() && norm_pair(a, b) == target_pair {
                    pair_bounces += 1;
                }
            }
        }
        if pair_bounces >= 6 {
            Some(format!(
                "Manager 提示：该任务在无新进展（无新 checkpoint/有效工具结果）的情况下已在 {} ↔ {} 之间连续往返 {} 次。请由显式 Manager 自行调用 task.inspect / checkpoint.read 核查细节，并决定调整方案或直接调用 task.close 停止关闭。",
                from_owner, to_owner, pair_bounces
            ))
        } else {
            None
        }
    }

    pub(crate) fn project_exists(&self, project_id: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.workspaces
            .global_projects
            .iter()
            .chain(
                st.workspaces
                    .workspaces
                    .iter()
                    .flat_map(|w| w.projects.iter()),
            )
            .any(|p| p.id == project_id)
    }

    pub(crate) fn notify_dag_reevaluation(&self, trigger_task_id: &str, trigger_kind: &str) {
        {
            let st = self.read_state();
            if st
                .tasks
                .get(trigger_task_id)
                .map(|s| s.is_design_member())
                .unwrap_or(false)
            {
                return;
            }
        }
        let summary = {
            let st = self.read_state();
            let snap = st.tasks.get(trigger_task_id);
            let proj_id = snap.and_then(|s| s.project_id.clone());
            let scoped: HashMap<String, TaskSnapshot> = st
                .tasks
                .iter()
                .filter(|(_, t)| proj_id.is_none() || t.project_id == proj_id)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let summary = ha_operators::dag_sched_op::summarize_dag_state(&scoped, &st.active);
            summary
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

#[cfg(test)]
mod contract_gate_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{BugKind, ToolCall};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn mk_args(v: Value) -> BTreeMap<String, Value> {
        v.as_object()
            .cloned()
            .map(|m| m.into_iter().collect())
            .unwrap_or_default()
    }

    // Receive a real cross-project commitment, then let its local Explicit dispatch execution.
    async fn received_ticket(
        rt: &Arc<KernelRuntime>,
        project: &str,
        kind: &str,
        title: &str,
        bugs: &[String],
    ) -> ha_types::TicketRecord {
        let explicit = ha_types::default_explicit_agent_for_project(project);
        let ticket = rt
            .create_structured_ticket_with_wakeup_opt(
                project,
                kind,
                title,
                title,
                Some(&explicit),
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                bugs,
                None,
                true,
            )
            .unwrap();
        let host = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "接收跨项目委托".into(),
                    directive: title.into(),
                    project_id: Some(project.into()),
                    agent_key: Some(explicit.clone()),
                    creator_id: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let dispatched = rt
            .handle_kernel_tool(
                &host.snapshot.task_id,
                &host.snapshot,
                &explicit,
                &ToolCall {
                    call_id: format!("dispatch-{}", ticket.ticket_id),
                    name: "task.create".into(),
                    arguments: mk_args(
                        json!({"title": title, "directive": title, "taskKind": kind,
                    "ticketId": ticket.ticket_id, "bugIds": bugs}),
                    ),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(dispatched.ok, "{}", dispatched.output);
        rt.get_structured_ticket(&ticket.ticket_id).unwrap()
    }

    #[tokio::test]
    async fn contract_gate_dispatch_classification_and_bug_ids() {
        let dir = std::env::temp_dir().join(format!(
            "ha-contract-dispatch-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("DemoWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式分诊会话".into(),
                    directive: "处理派单".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let exp_tid = exp_task.snapshot.task_id.clone();
        let exp_snap = exp_task.snapshot.clone();
        let origin = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "CEO 跨项目委托会话".into(),
                    directive: "验证派发准入".into(),
                    project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let open_bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "空指针崩溃",
                "复现路径",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let open_feat = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "新增导出按钮",
                "需求说明",
                Some("P2"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let closed_bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "旧历史问题",
                "已关闭",
                Some("P2"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        rt.discard_bug(&closed_bug.bug_id, Some("duplicate"), None, &explicit_key)
            .unwrap();

        // 1) Cross-project ticket.create: lightweight kinds succeed WITHOUT bugIds.
        for kind in ["simple", "fast", "search"] {
            let res = rt
                .handle_kernel_tool(
                    &origin.snapshot.task_id,
                    &origin.snapshot,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &ToolCall {
                        call_id: format!("tkt-{kind}"),
                        name: "ticket.create".into(),
                        arguments: mk_args(json!({
                            "projectId": proj_id,
                            "kind": kind,
                            "title": format!("{kind} inquiry"),
                            "description": "no bug needed",
                            "assigneeAgentKey": explicit_key,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(
                res.ok,
                "ticket.create(kind={kind}) should succeed without bugIds: {}",
                res.output
            );
        }

        // 2) ticket.create: omitted kind, legacy kind="task", or engineering kind without bugIds MUST fail closed
        for bad_args in [
            json!({ "projectId": proj_id, "title": "missing kind", "description": "auto work", "assigneeAgentKey": explicit_key }),
            json!({ "projectId": proj_id, "kind": "task", "title": "task kind", "description": "lightweight task", "assigneeAgentKey": explicit_key }),
            json!({ "projectId": proj_id, "kind": "debug", "title": "debug without upfront bugIds", "description": "missing bugIds", "assigneeAgentKey": explicit_key }),
            json!({ "projectId": proj_id, "kind": "dev", "title": "dev without upfront bugIds", "description": "missing bugIds", "assigneeAgentKey": explicit_key }),
        ] {
            let tickets_before = rt.list_structured_tickets(None);
            let tasks_before = rt.read_state().tasks.len();
            let res = rt
                .handle_kernel_tool(
                    &origin.snapshot.task_id,
                    &origin.snapshot,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &ToolCall {
                        call_id: "tkt-bad-preflight".into(),
                        name: "ticket.create".into(),
                        arguments: mk_args(bad_args),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(
                !res.ok,
                "unclassified/fuzzy/unlinked engineering ticket.create MUST fail: {}",
                res.output
            );
            assert!(res.output.contains("派发"), "{}", res.output);
            assert_eq!(rt.list_structured_tickets(None), tickets_before);
            assert_eq!(rt.read_state().tasks.len(), tasks_before);
        }

        // 3) ticket.create: explicitly passed nonexistent or closed bugIds STILL fail validation
        let invalid_cases = [
            ("bug", json!(["BUG-nonexistent-9999"]), "nonexistent bugId"),
            ("bug", json!([closed_bug.bug_id]), "closed bug ID"),
            (
                "work",
                json!(["BUG-missing-0001"]),
                "work with missing bugId",
            ),
        ];
        for (kind, bugs, label) in invalid_cases {
            let tickets_before = rt.list_structured_tickets(None);
            let tasks_before = rt.read_state().tasks.len();
            let res = rt
                .handle_kernel_tool(
                    &origin.snapshot.task_id,
                    &origin.snapshot,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &ToolCall {
                        call_id: format!("tkt-invalid-{kind}"),
                        name: "ticket.create".into(),
                        arguments: mk_args(json!({
                            "projectId": proj_id,
                            "kind": kind,
                            "title": format!("invalid {label}"),
                            "description": "should fail",
                            "bugIds": bugs,
                            "assigneeAgentKey": explicit_key,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(
                !res.ok,
                "ticket.create({label}) MUST fail explicitly, got: {}",
                res.output
            );
            assert!(res.output.contains("派发"), "{}", res.output);
            assert_eq!(rt.list_structured_tickets(None), tickets_before);
            assert_eq!(rt.read_state().tasks.len(), tasks_before);
        }

        // 4) ticket.create: valid same-project Bug or Feature IDs succeed
        for (kind, bid) in [
            ("debug", open_bug.bug_id.as_str()),
            ("debug", open_feat.bug_id.as_str()),
            ("feature", open_feat.bug_id.as_str()),
            ("feature", open_bug.bug_id.as_str()),
            ("dev", open_bug.bug_id.as_str()),
            ("work", open_feat.bug_id.as_str()),
        ] {
            let res = rt
                .handle_kernel_tool(
                    &origin.snapshot.task_id,
                    &origin.snapshot,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &ToolCall {
                        call_id: format!("tkt-ok-{kind}"),
                        name: "ticket.create".into(),
                        arguments: mk_args(json!({
                            "projectId": proj_id,
                            "kind": kind,
                            "title": format!("valid {kind} dispatch"),
                            "description": "has valid open bugId",
                            "bugIds": [bid],
                            "assigneeAgentKey": explicit_key,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(
                res.ok,
                "ticket.create(kind={kind}, bug={bid}) must succeed: {}",
                res.output
            );
        }

        // 5) top-level task.create / swarm.spawn: omitted taskKind MUST fail; fast succeeds without bugIds; dev without bugIds MUST fail
        let no_kind = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-no-kind".into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(json!({
                        "title": "未分类派发",
                        "directive": "做点什么",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !no_kind.ok,
            "top-level swarm.spawn without taskKind MUST fail: {}",
            no_kind.output
        );

        let fast_ok = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-fast".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "快速改一行文案",
                        "directive": "改 README 拼写",
                        "taskKind": "fast",
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            fast_ok.ok,
            "task.create(taskKind=fast) should succeed without bugIds: {}",
            fast_ok.output
        );

        let dev_no_bug = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-dev-no-bug".into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(json!({
                        "title": "无前置单号开发",
                        "directive": "直接写功能",
                        "role": "lead",
                        "taskKind": "dev",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !dev_no_bug.ok,
            "top-level swarm.spawn(taskKind=dev) without bugIds MUST fail: {}",
            dev_no_bug.output
        );

        // Keep the first leader deferred so fake-provider completion cannot race the duplicate check.
        let first_leader = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "既有唯一执行负责人".into(),
                    directive: "实现导出".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(explicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Work),
                    bug_ids: vec![open_feat.bug_id.clone()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        assert!(!first_leader.snapshot.status.is_terminal());
        let dup_work = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-work-dup-leader".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "同一档案重复派发 Leader",
                        "directive": "应被唯一 Implicit Leader 红线拦截",
                        "taskKind": "work",
                        "bugIds": [open_feat.bug_id],
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            dup_work.ok,
            "duplicate active Implicit Leader on same FEAT must coalesce and reuse live leader: {}",
            dup_work.output
        );
        let dup_parsed: serde_json::Value = serde_json::from_str(&dup_work.output).unwrap();
        assert_eq!(dup_parsed.get("reused").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(
            dup_parsed.get("taskId").and_then(|v| v.as_str()),
            Some(first_leader.snapshot.task_id.as_str())
        );

        let open_feat2 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "新增导入按钮",
                "独立需求档案",
                Some("P2"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let work_ok = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-work-ok".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "有单号工程任务",
                        "directive": "实现导入按钮",
                        "taskKind": "work",
                        "bugIds": [open_feat2.bug_id],
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            work_ok.ok,
            "task.create(taskKind=work) with valid open FEAT must succeed: {}",
            work_ok.output
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn contract_gate_unforgeable_standalone_md_review_and_ticket_trace() {
        let dir = std::env::temp_dir().join(format!(
            "ha-contract-review-md-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-rev");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("RevWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式会话".into(),
                    directive: "派发 debug 任务".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "状态未同步",
                "复现",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();

        let ticket = received_ticket(
            &rt,
            &proj_id,
            "debug",
            "修复状态同步 Bug",
            &[bug.bug_id.clone()],
        )
        .await;
        let root_ticket_id = ticket.ticket_id;
        let imp_tid = ticket.linked_task_id.unwrap();
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;

        // 1) Non-reviewer (executor) attempting to forge `review.write_report` MUST FAIL
        let forged_rep = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "forge-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "content": "# Fake Review\n\nI reviewed my own code and it looks fine."
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !forged_rep.ok,
            "non-reviewer MUST NOT be allowed to call review.write_report"
        );

        // 2) Attempting `ticket.resolve` or `turn.end(succeeded)` BEFORE any ReviewReceipt MUST FAIL
        let early_resolve = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "early-resolve".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "resolution": "声称已修完但未做 review",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !early_resolve.ok,
            "ticket.resolve before review MUST be rejected"
        );

        let early_resolve = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "early-resolve".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "summary": "试图无 review 直接在结案出口收口",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !early_resolve.ok,
            "ticket.resolve on debug ticket before review MUST be rejected at exit gate"
        );

        // 3) Spawn independent Reviewer #1 (gets review sub-ticket `<root>.1`)
        let rev1_create = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "spawn-rev1".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "独立审查第一轮",
                        "directive": "审查根因修复与测试证据",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev1_create.ok,
            "spawning reviewer #1 must succeed: {}",
            rev1_create.output
        );
        let rev1_json: Value = serde_json::from_str(&rev1_create.output).unwrap();
        let rev1_tid = rev1_json["taskId"].as_str().unwrap().to_string();
        let rev1_snap = rt.get_task(&rev1_tid).unwrap().snapshot;
        assert!(
            rev1_snap.ticket_id.is_none(),
            "reviewer must NOT mint or bind an internal Review Ticket under Contract 1"
        );

        // 3a) Reviewer #1 inline-only turn.end MUST be rejected
        let inline_fail = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-inline".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "rejected",
                        "summary": "内联打回不写 md",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !inline_fail.ok,
            "inline-only reviewer turn.end MUST be rejected"
        );

        // Passing an unrelated .md BEFORE calling review.write_report MUST fail closed
        let fake_file = proj_dir.join("README.md");
        std::fs::write(
            &fake_file,
            "# Not a real review report content exceeding 30 bytes\n",
        )
        .unwrap();
        let spoof_fail = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-spoof".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": fake_file.display().to_string(),
                        "summary": "试图用 README.md 冒充审查报告",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !spoof_fail.ok,
            "turn.end without review.write_report MUST fail even when unrelated reportPath is provided"
        );

        // 3b) Reviewer #1 writes standalone `.md` report and submits `verdict="rejected"`
        let rev1_md = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "title": "第一轮独立审查报告（打回）",
                        "content": "# 第一轮审查\n\n- Gate 1 失败：边界条件空值未覆盖，缺少负向单测。\n- 结论：rejected\n",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev1_md.ok,
            "reviewer #1 review.write_report must succeed: {}",
            rev1_md.output
        );
        let rev1_report_path = serde_json::from_str::<Value>(&rev1_md.output).unwrap()
            ["reportPath"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(std::path::Path::new(&rev1_report_path).is_file());

        // TurnEnd automatically resolves genuine reportPath from journal even if model omits reportPath
        let rev1_end = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "rejected",
                        "summary": "第一轮审查打回：缺少空值边界单测",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev1_end.ok,
            "reviewer #1 turn.end(rejected) must succeed: {}",
            rev1_end.output
        );
        let _ = rt.close_task_by_actor(&rev1_tid, &implicit_key, Some("已收到打回意见"));

        // Verify root Ticket now carries Reviewer #1's unforgeable rejected receipt!
        let root_tkt_after_rev1 = rt
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == root_ticket_id)
            .expect("root ticket must exist");
        assert_eq!(root_tkt_after_rev1.review_receipts.len(), 1);
        assert_eq!(root_tkt_after_rev1.review_receipts[0].verdict, "rejected");
        assert!(
            root_tkt_after_rev1.review_receipts[0]
                .review_ticket_id
                .is_none(),
            "new intra-project ReviewReceipt must not depend on reviewTicketId"
        );
        assert_eq!(
            root_tkt_after_rev1.review_receipts[0].reviewer_task_id,
            rev1_tid
        );
        assert_eq!(
            root_tkt_after_rev1.review_receipts[0]
                .report_path
                .as_deref(),
            Some(rev1_report_path.as_str())
        );

        // Parent still CANNOT resolve or close after rejected receipt
        let imp_snap_after_rev1 = rt.get_task(&imp_tid).unwrap().snapshot;
        let still_blocked = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_after_rev1,
                &implicit_key,
                &ToolCall {
                    call_id: "blocked-after-rej".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "resolution": "强行结案",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !still_blocked.ok,
            "ticket.resolve MUST fail when latest review verdict is rejected"
        );

        // 4) Spawn independent Reviewer #2 -> writes standalone `.md` report -> `verdict="ok"`
        let rev2_create = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_after_rev1,
                &implicit_key,
                &ToolCall {
                    call_id: "spawn-rev2".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "独立审查第二轮",
                        "directive": "复核修复后的边界单测与根因",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev2_create.ok,
            "spawning reviewer #2 must succeed: {}",
            rev2_create.output
        );
        let rev2_tid = serde_json::from_str::<Value>(&rev2_create.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let rev2_snap = rt.get_task(&rev2_tid).unwrap().snapshot;
        assert!(
            rev2_snap.ticket_id.is_none(),
            "reviewer #2 must NOT mint or bind an internal Review Ticket under Contract 1"
        );

        let rev2_md = rt
            .handle_kernel_tool(
                &rev2_tid,
                &rev2_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev2-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "title": "第二轮独立审查报告（通过）",
                        "content": "# 第二轮审查\n\n- Gate 1 通过：空值边界单测已补充并通过。\n- Gate 2 通过：严格符合计划范围。\n- 结论：ok\n",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev2_md.ok);
        let rev2_report_path = serde_json::from_str::<Value>(&rev2_md.output).unwrap()
            ["reportPath"]
            .as_str()
            .unwrap()
            .to_string();

        let rev2_end = rt
            .handle_kernel_tool(
                &rev2_tid,
                &rev2_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev2-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": rev2_report_path,
                        "summary": "第二轮独立审查通过，所有边界与计划项核验无误",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev2_end.ok,
            "reviewer #2 turn.end(ok) must succeed: {}",
            rev2_end.output
        );
        let _ = rt.close_task_by_actor(&rev2_tid, &implicit_key, Some("二审通过"));

        // Verify root Ticket now carries BOTH receipts (rejected -> ok) with review ticket IDs and `.md` paths
        let root_tkt_final = rt
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == root_ticket_id)
            .expect("root ticket must exist");
        assert_eq!(root_tkt_final.review_receipts.len(), 2);
        assert_eq!(root_tkt_final.review_receipts[0].verdict, "rejected");
        assert_eq!(root_tkt_final.review_receipts[1].verdict, "ok");
        assert!(root_tkt_final.review_receipts[1].review_ticket_id.is_none());
        assert_eq!(root_tkt_final.review_receipts[1].reviewer_task_id, rev2_tid);
        assert_eq!(
            root_tkt_final.review_receipts[1].report_path.as_deref(),
            Some(rev2_report_path.as_str())
        );

        // 5) Now `ticket.resolve` and `turn.end(succeeded)` MUST SUCCEED!
        let imp_snap_final = rt.get_task(&imp_tid).unwrap().snapshot;
        let resolved = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_final,
                &implicit_key,
                &ToolCall {
                    call_id: "valid-resolve".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "deliveryOutcome": "verified_delivered",
                        "resolution": "已修复并通过独立审查（见二审独立 .md 报告）",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(resolved.ok, "ticket.resolve after verified ok ReviewReceipt + .md MUST succeed: {}", resolved.output);
        let after_resolution = rt.store.rebuild_task_snapshot(&imp_tid).unwrap();
        assert_eq!(after_resolution.stage, imp_snap_final.stage);
        assert_eq!(after_resolution.owner_epoch, imp_snap_final.owner_epoch);
        assert_eq!(after_resolution.current_owner, imp_snap_final.current_owner);

        let final_end = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_final,
                &implicit_key,
                &ToolCall {
                    call_id: "valid-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "修复完成并通过独立审查",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(final_end.ok, "turn.end(succeeded) after verified ok ReviewReceipt + .md MUST succeed: {}", final_end.output);
        let returned = rt.store.rebuild_task_snapshot(&imp_tid).unwrap();
        assert_eq!(returned.stage, Some(ha_types::TaskStage::ReadyForReview));
        assert_eq!(returned.owner_epoch, after_resolution.owner_epoch + 1);
        assert_eq!(returned.checkpoints.len(), after_resolution.checkpoints.len() + 1);
        assert_eq!(rt.get_structured_ticket(&root_ticket_id).unwrap().status, ha_types::TicketStatus::Resolved);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn contract_gate_migration_grandfathers_legacy_ticket_dispatch_and_guides_delivery_review(
    ) {
        let dir = std::env::temp_dir().join(format!(
            "ha-contract-migration-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-mig");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("MigWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Simulate a pre-migration legacy open Ticket (`kind = "task"`, empty `bug_ids`) already in `tickets.jsonl`
        let legacy_tkt = rt
            .create_structured_ticket(
                &proj_id,
                "simple",
                "迁移前遗留工单",
                "升级前已建单但无 bugIds",
                Some(&explicit_key),
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
            )
            .unwrap();
        rt.seed_legacy_ticket_kind_for_test(&legacy_tkt.ticket_id, "task");
        let legacy_tkt = rt.get_structured_ticket(&legacy_tkt.ticket_id).unwrap();
        assert_eq!(legacy_tkt.kind, "task");
        assert!(legacy_tkt.bug_ids.is_empty());

        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式迁移续办会话".into(),
                    directive: "续办存量工单".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        // 1) Coupled Bug-Ticket-Task FSM law: Debug engineering task MUST NOT run under lightweight kind=task ticket
        let debug_on_legacy = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-continue-debug-allow".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "续办迁移前工单",
                        "directive": "继续完成修复并验证",
                        "taskKind": "debug",
                        "ticketId": legacy_tkt.ticket_id,
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !debug_on_legacy.ok && debug_on_legacy.output.contains("三层类别耦合拒绝"),
            "debug task under lightweight kind=task ticket without bugIds MUST fail closed: {}",
            debug_on_legacy.output
        );

        // Lightweight `fast` continuation under legacy `kind=task` ticket is allowed
        let cont_res = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-continue".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "续办迁移前工单",
                        "directive": "继续完成轻量核查",
                        "taskKind": "fast",
                        "ticketId": legacy_tkt.ticket_id,
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            cont_res.ok,
            "legacy open kind=task ticket MUST allow fast continuation: {}",
            cont_res.output
        );
        let _fast_imp_tid = serde_json::from_str::<Value>(&cont_res.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();

        // 2) Brand-new debug dispatch without upfront bugIds MUST fail closed
        let fresh_fail = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-fresh-fail".into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(json!({
                        "title": "新建无前置单号排障",
                        "directive": "缺少 bugId",
                        "role": "lead",
                        "taskKind": "debug",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !fresh_fail.ok,
            "brand-new debug dispatch without upfront bugIds MUST fail: {}",
            fresh_fail.output
        );

        // 3) At formal delivery exit (`ticket.resolve`), a debug Ticket hits the ERP gate with actionable guidance
        let mig_bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "迁移门禁回归",
                "复现",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let bug_tkt = received_ticket(
            &rt,
            &proj_id,
            "bug",
            "迁移门禁回归工单",
            &[mig_bug.bug_id.clone()],
        )
        .await;
        let imp_tid = bug_tkt
            .linked_task_id
            .clone()
            .expect("bug ticket must bind implicit task");
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let early_resolve = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-early-resolve".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": bug_tkt.ticket_id,
                        "deliveryOutcome": "verified_delivered",
                        "summary": "在途任务试图未经独立审查直接正式结案",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !early_resolve.ok,
            "ticket.resolve without independent .md review must be rejected"
        );
        assert!(
            early_resolve.output.contains("[ERP 验收门禁拒绝]")
                && early_resolve.output.contains("review.write_report")
                && early_resolve
                    .output
                    .contains("internal-collaboration-ticket"),
            "ERP rejection must clearly guide the agent to next steps, got: {}",
            early_resolve.output
        );

        // 4) Agent follows ERP guidance -> dispatches Reviewer -> writes standalone `.md` -> delivery succeeds!
        let rev_create = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-spawn-rev".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "存量任务交付前独立审查",
                        "directive": "核验修复并写入独立 .md 报告",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev_create.ok,
            "spawning reviewer must succeed: {}",
            rev_create.output
        );
        let rev_tid = serde_json::from_str::<Value>(&rev_create.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let rev_snap = rt.get_task(&rev_tid).unwrap().snapshot;

        let rev_md = rt
            .handle_kernel_tool(
                &rev_tid,
                &rev_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-rev-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "title": "迁移在途任务审查报告",
                        "content": "# 存量任务独立审查\n\n- Gate 1 通过：根因已修复，测试通过。\n- Gate 2 通过：符合任务范围。\n- 结论：ok\n",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_md.ok);
        let rep_path = serde_json::from_str::<Value>(&rev_md.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();

        let rev_end = rt
            .handle_kernel_tool(
                &rev_tid,
                &rev_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-rev-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": rep_path,
                        "summary": "存量任务独立审查通过",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            rev_end.ok,
            "reviewer turn.end must succeed: {}",
            rev_end.output
        );
        let _ = rt.close_task_by_actor(&rev_tid, &implicit_key, Some("审查通过"));

        let imp_snap_final = rt.get_task(&imp_tid).unwrap().snapshot;
        let final_end = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_final,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-final-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "已按 ERP 门禁补齐独立审查报告并交付",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            final_end.ok,
            "delivery after proactive review must succeed: {}",
            final_end.output
        );

        // Verify bug Ticket now carries the unforgeable ReviewReceipt trace
        let updated_bug_tkt = rt
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == bug_tkt.ticket_id)
            .unwrap();
        assert_eq!(updated_bug_tkt.review_receipts.len(), 1);
        assert_eq!(updated_bug_tkt.review_receipts[0].verdict, "ok");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug0110_worker_on_engineering_ticket_skips_subticket_and_fail_closes_lightweight() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bug0110-subticket-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-bug0110");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("bug0110-ws", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Create TWO open bugs on one engineering Ticket (`kind="bug"`) so single-bug lookup
        // (`bug_ids.len() == 1`) does NOT match — reproducing the exact `proj-8fc7dfb8` 0024 path.
        let b1 = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "根因一",
                "复现一",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let b2 = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "根因二",
                "复现二",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let eng_tkt = received_ticket(
            &rt,
            &proj_id,
            "bug",
            "工程缺陷工单 0024",
            &[b1.bug_id.clone(), b2.bug_id.clone()],
        )
        .await;
        let imp_tid = eng_tkt
            .linked_task_id
            .clone()
            .expect("engineering ticket must bind implicit task");
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let tickets_before = rt.list_structured_tickets(Some(&proj_id)).len();

        // 1) Implicit spawns a Worker WITHOUT explicit `ticketId`: MUST bind directly to `eng_tkt`
        //    and MUST NOT mint any `kind="subticket"` ticket.
        let worker_res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "bug0110-worker-ok".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "实施根因修复",
                        "directive": "在隔离 worktree 中实施修复",
                        "subagentRole": "worker",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            worker_res.ok,
            "worker under engineering ticket must succeed without subticket coupling error: {}",
            worker_res.output
        );
        let worker_tid = serde_json::from_str::<Value>(&worker_res.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let worker_snap = rt.get_task(&worker_tid).unwrap().snapshot;
        assert!(
            worker_snap.ticket_id.is_none(),
            "internal worker subagent must NEVER bind or inherit parent Ticket under Contract 1"
        );
        assert_eq!(
            worker_snap.bug_ids,
            vec![b1.bug_id.clone(), b2.bug_id.clone()],
            "internal worker subagent must inherit parent archive bug_ids directly"
        );
        let tickets_after_ok = rt.list_structured_tickets(Some(&proj_id));
        assert_eq!(
            tickets_after_ok.len(),
            tickets_before,
            "must NOT mint any orphan subticket when binding engineering worker"
        );
        let refreshed_eng_tkt = tickets_after_ok
            .iter()
            .find(|t| t.ticket_id == eng_tkt.ticket_id)
            .unwrap();
        assert_eq!(
            refreshed_eng_tkt.linked_task_id.as_deref(),
            Some(imp_tid.as_str()),
            "leaf worker binding must not clobber parent implicit task's linked_task_id"
        );

        // 2) Fail-closed on lightweight ticket: engineering `taskKind="debug"` under a `fast` ticket
        //    MUST be rejected BEFORE minting any subticket.
        let fast_tkt = received_ticket(&rt, &proj_id, "fast", "轻量工单", &[]).await;
        let fast_tid = fast_tkt.linked_task_id.clone().unwrap();
        let fast_snap = rt.get_task(&fast_tid).unwrap().snapshot;
        let tickets_before_reject = rt.list_structured_tickets(Some(&proj_id)).len();

        let auto_subtkt = rt
            .handle_kernel_tool(
                &fast_tid,
                &fast_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "bug0110-lightweight-mint-subticket".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "轻量父票下自动升格派生工程子票 Worker",
                        "directive": "自动绑定子票追踪",
                        "subagentRole": "worker",
                        "taskKind": "debug",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !auto_subtkt.ok && auto_subtkt.output.contains("三层类别耦合拒绝"),
            "engineering worker under lightweight parent ticket without bugIds MUST fail closed: {}",
            auto_subtkt.output
        );
        assert_eq!(
            rt.list_structured_tickets(Some(&proj_id)).len(),
            tickets_before_reject,
            "fail-closed rejection must NOT mint any orphan subticket"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug0110_lease_holder_stays_implicit_after_handoff_and_blocks_non_writer_write_scope() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bug0110-lease-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-lease");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("lease-ws", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let auditor_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Auditor);
        let memory_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);

        // 1) Read-only roles (`Reviewer`, `Auditor`, `Memory`) with non-empty `writeScope`
        //    MUST still be rejected fail-closed at task creation, while writable roles (`Explicit`, `CEO`)
        //    can pass or omit `writeScope` as soft coordination metadata.
        for (agent_key, sub_role) in [
            (implicit_key.clone(), Some(ha_types::SubagentRole::Reviewer)),
            (implicit_key.clone(), Some(ha_types::SubagentRole::Auditor)),
            (auditor_key, None),
            (memory_key, None),
        ] {
            let err = rt
                .create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: "非法写域角色".into(),
                        directive: "尝试持写域".into(),
                        project_id: Some(proj_id.clone()),
                        agent_key: Some(agent_key),
                        subagent_role: sub_role,
                        write_scope: vec!["src/main.rs".into()],
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .expect_err("non-writer role with write_scope must be rejected");
            assert!(
                err.to_string().contains("写域一致性拒绝"),
                "unexpected error: {err}"
            );
        }
        for agent_key in [explicit_key.clone(), ha_types::DEFAULT_CEO_AGENT_KEY.to_string()] {
            rt.create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "可写角色软写域".into(),
                    directive: "允许携带 writeScope".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(agent_key),
                    write_scope: vec!["src/main.rs".into()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("writable role with writeScope must be allowed");
        }

        // 2) Implicit task handed off to Explicit (`current_owner = explicit`, `agent_key = implicit`):
        //    when re-executed, the lease MUST be acquired by `implicit`, NEVER `explicit`.
        let imp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "隐式写域任务".into(),
                    directive: "执行修复".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    write_scope: vec!["src/lib.rs".into()],
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = imp_task.snapshot.task_id.clone();

        // Simulate handoff to explicit (`ready_for_review`), leaving `current_owner = explicit`
        // while `agent_key` remains `implicit`.
        let _ = ha_operators::task_ops::task_handoff_op(
            &rt.store,
            &tid,
            &implicit_key,
            &explicit_key,
            imp_task.snapshot.owner_epoch,
            ha_types::TaskStage::ReadyForReview,
            Some("等待复核"),
            None,
        )
        .unwrap();
        let handed_snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert_eq!(
            handed_snap.agent_key.as_deref(),
            Some(implicit_key.as_str())
        );
        assert_eq!(
            handed_snap.current_owner.as_deref(),
            Some(explicit_key.as_str())
        );
        {
            rt.write_state()
                .tasks
                .insert(tid.clone(), handed_snap.clone());
        }

        let auth = ha_operators::fsm::resolve_execution_holder_authority(&handed_snap)
            .expect("execution holder resolver must pick implicit agent_key");
        assert_eq!(auth.holder, implicit_key.as_str());

        // Wake & execute in fake mode -> verify journal `task.started` holder is `implicit_key`.
        rt.wake_task_with_input(&tid, "继续执行修复", "resume_after_handoff", None)
            .unwrap();
        for _ in 0..40 {
            let entries = rt.store.replay(&rt.store.journal_path(&tid));
            if entries.iter().filter(|e| e.kind == "task.started").count() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let entries = rt.store.replay(&rt.store.journal_path(&tid));
        let start_entry = entries
            .iter()
            .rev()
            .find(|e| e.kind == "task.started")
            .expect("task.started must be recorded");
        assert_eq!(
            start_entry.data.get("holder").and_then(|v| v.as_str()),
            Some(implicit_key.as_str()),
            "execution holder MUST be implicit, never explicit"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sese_gates_prevent_empty_target_perm007_readonly_perm003_multibug_gate002_and_2round_review_deadlock(
    ) {
        let dir = std::env::temp_dir().join(format!(
            "ha-sese-dispatch-gates-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-sese");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("SeseWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Create Explicit Main Session that happens to hold a lightweight `fast` ticket first
        let fast_tkt = rt
            .create_structured_ticket(
                &proj_id,
                "fast",
                "前置轻量咨询单",
                "轻量问答",
                Some(&explicit_key),
                "user",
                None,
            )
            .unwrap();
        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "分诊与派发".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some(fast_tkt.ticket_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        // Trap 3 regression: Explicit dispatches an engineering task with 2 validated open bugs
        // and NO pre-existing engineering ticket (even while Explicit carries an unrelated `fast` ticketId).
        let b1 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "空串 toAgentKey 误判跨项目",
                "复现 1",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let b2 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "二审熔断与 turn.end 死锁",
                "复现 2",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();

        let eng_dispatch = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "sese-mint-eng".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "修复派发与熔断死锁",
                        "directive": "完成两项缺陷根因修复",
                        "taskKind": "debug",
                        "bugIds": [b1.bug_id, b2.bug_id],
                        "toAgentKey": "",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            eng_dispatch.ok,
            "same-project engineering task.create with validated open bugIds and empty toAgentKey must succeed without HA-ERR-GATE-002 or HA-ERR-PERM-007: {}",
            eng_dispatch.output
        );
        let eng_val: Value = serde_json::from_str(&eng_dispatch.output).unwrap();
        let ticketless_imp_tid = eng_val["snapshot"]["taskId"]
            .as_str()
            .or_else(|| eng_val["taskId"].as_str())
            .unwrap()
            .to_string();
        let ticketless_imp_snap = rt.get_task(&ticketless_imp_tid).unwrap().snapshot;
        assert_eq!(
            ticketless_imp_snap.agent_key.as_deref(),
            Some(implicit_key.as_str())
        );
        assert!(
            ticketless_imp_snap.ticket_id.is_none(),
            "same-project internal task.create must NOT auto-mint a Ticket under Contract 1"
        );
        assert_eq!(
            ticketless_imp_snap.bug_ids,
            vec![b1.bug_id.clone(), b2.bug_id.clone()]
        );

        let closed = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "finish-ticketless-probe".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({"taskId":ticketless_imp_tid, "outcome":"failed",
                    "summary":"结束独立的同项目准入样本"})),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(closed.ok, "{}", closed.output);
        let minted_tkt = received_ticket(
            &rt,
            &proj_id,
            "debug",
            "修复派发与熔断死锁",
            &[b1.bug_id.clone(), b2.bug_id.clone()],
        )
        .await;
        let minted_tkt_id = minted_tkt.ticket_id.clone();
        assert!(
            ha_operators::fsm::ticket_kind_requires_review(&minted_tkt.kind),
            "minted ticket kind `{}` must be an engineering kind requiring review",
            minted_tkt.kind
        );
        let imp_tid = minted_tkt
            .linked_task_id
            .clone()
            .expect("must bind implicit task");
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;

        // Trap 1 & Trap 5 regression: Implicit spawns `Auditor` (readonly) with `toAgentKey: ""` and `.ha-scratch/...` writeScope,
        // and spawns `Worker` with `toAgentKey: "   "` — neither hits HA-ERR-PERM-007 or HA-ERR-PERM-003!
        let auditor_res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-auditor-empty-target".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "只读审计检查",
                        "directive": "输出最小改动审计",
                        "subagentRole": "auditor",
                        "toAgentKey": "",
                        "writeScope": [".ha-scratch/plan-demo.md"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            auditor_res.ok,
            "Auditor with empty toAgentKey and scratch writeScope must succeed cleanly: {}",
            auditor_res.output
        );
        let auditor_val: Value = serde_json::from_str(&auditor_res.output).unwrap();
        assert_eq!(
            auditor_val["writeScopeStrippedForReadonlyRole"],
            json!(true)
        );
        let auditor_tid = auditor_val["snapshot"]["taskId"]
            .as_str()
            .or_else(|| auditor_val["taskId"].as_str())
            .unwrap()
            .to_string();
        assert!(rt
            .get_task(&auditor_tid)
            .unwrap()
            .snapshot
            .write_scope
            .is_empty());
        let _ = rt.close_task_by_actor(&auditor_tid, &implicit_key, Some("审计完成"));

        let worker_res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-worker-whitespace-target".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "执行代码修改",
                        "directive": "实施修复",
                        "subagentRole": "worker",
                        "toAgentKey": "   ",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            worker_res.ok,
            "Worker with whitespace toAgentKey must normalize to caller project without HA-ERR-PERM-007: {}",
            worker_res.output
        );
        let worker_val: Value = serde_json::from_str(&worker_res.output).unwrap();
        let worker_tid = worker_val["snapshot"]["taskId"]
            .as_str()
            .or_else(|| worker_val["taskId"].as_str())
            .unwrap()
            .to_string();
        let _ = rt.close_task_by_actor(&worker_tid, &implicit_key, Some("修改完成"));

        // Trap 2 regression: 2 rounds of Reviewer `verdict="rejected"` -> breaker trips ->
        // `ticket.resolve` stays blocked (with 10-round breaker guidance), AND `turn.end(outcome="succeeded")`
        // 4) Run MAX_REVIEW_REJECT_ROUNDS (10) rejected Review rounds.
        //    Rounds < 10 (including round 3 after 2 rejections!) MUST succeed; reaching round 10
        //    trips the circuit breaker across all surfaces (blocking an 11th Reviewer spawn or
        //    unapproved `ticket.resolve`), while `turn.end(outcome="succeeded", ...)` cleanly
        //    escalates as `failed` back to Explicit instead of deadlocking on HA-ERR-GATE-006!
        for round in 1..=ha_types::MAX_REVIEW_REJECT_ROUNDS {
            let cur_imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
            let rev_create = rt
                .handle_kernel_tool(
                    &imp_tid,
                    &cur_imp_snap,
                    &implicit_key,
                    &ToolCall {
                        call_id: format!("sese-rev-{round}"),
                        name: "task.create".into(),
                        arguments: mk_args(json!({
                            "title": format!("独立审查第 {round} 轮"),
                            "directive": "核验交付",
                            "subagentRole": "reviewer",
                            "toAgentKey": "",
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(
                rev_create.ok,
                "round {round} reviewer create failed: {}",
                rev_create.output
            );
            let rev_val: Value = serde_json::from_str(&rev_create.output).unwrap();
            let rev_tid = rev_val["snapshot"]["taskId"]
                .as_str()
                .or_else(|| rev_val["taskId"].as_str())
                .unwrap()
                .to_string();
            let rev_snap = rt.get_task(&rev_tid).unwrap().snapshot;
            let md_res = rt
                .handle_kernel_tool(
                    &rev_tid,
                    &rev_snap,
                    &implicit_key,
                    &ToolCall {
                        call_id: format!("sese-rev-md-{round}"),
                        name: "review.write_report".into(),
                        arguments: mk_args(json!({
                            "title": format!("第 {round} 轮打回报告"),
                            "content": format!("# 第 {round} 轮独立审查\n\n- Gate 1 未收敛：核心架构边界仍存在分歧（第 {round} 轮）。\n- 结论：rejected\n"),
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(md_res.ok);
            let rp = serde_json::from_str::<Value>(&md_res.output).unwrap()["reportPath"]
                .as_str()
                .unwrap()
                .to_string();
            let end_res = rt
                .handle_kernel_tool(
                    &rev_tid,
                    &rev_snap,
                    &implicit_key,
                    &ToolCall {
                        call_id: format!("sese-rev-end-{round}"),
                        name: "turn.end".into(),
                        arguments: mk_args(json!({
                            "outcome": "succeeded",
                            "verdict": "rejected",
                            "reportPath": rp,
                            "summary": format!("第 {round} 轮独立审查打回"),
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(end_res.ok);
        }

        let imp_after_max_rejs = rt.get_task(&imp_tid).unwrap().snapshot;
        // Spawning an (MAX_REVIEW_REJECT_ROUNDS + 1)-th Reviewer is blocked by the 10-round breaker
        let rev_next_blocked = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_after_max_rejs,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-rev-next-blocked".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "企图第 11 轮审查",
                        "directive": "继续原地自旋",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!rev_next_blocked.ok && rev_next_blocked.output.contains("熔断"));

        // `ticket.resolve` MUST still be blocked (unapproved code cannot mark Ticket Resolved),
        // and its error message must cite the 10-round breaker rather than asking for another Reviewer.
        let resolve_blocked = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_after_max_rejs,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-resolve-blocked".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": minted_tkt_id,
                        "deliveryOutcome": "verified_delivered",
                        "resolution": "试图绕过连续打回强行结案",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !resolve_blocked.ok && resolve_blocked.output.contains("熔断上限"),
            "ticket.resolve after {} rejected reviews must fail with breaker guidance: {}",
            ha_types::MAX_REVIEW_REJECT_ROUNDS,
            resolve_blocked.output
        );

        // `turn.end(outcome="succeeded", ...)` MUST NOT deadlock on HA-ERR-GATE-006:
        // It returns the failure to Explicit without exercising ticket authority.
        let turn_end_escalated = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_after_max_rejs,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-turn-end-escalate".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "十轮审查对边界范围存在分歧，整理最小方案交显式 Agent 裁决",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            turn_end_escalated.ok,
            "turn.end after {} review breaker must escalate cleanly instead of deadlocking: {}",
            ha_types::MAX_REVIEW_REJECT_ROUNDS,
            turn_end_escalated.output
        );
        let end_val: Value = serde_json::from_str(&turn_end_escalated.output).unwrap();
        assert_eq!(end_val["outcome"], json!("failed"));
        assert_eq!(end_val["reviewCircuitBreakerEscalated"], json!(true));
        let tkt_after_escalate = rt.get_structured_ticket(&minted_tkt_id).unwrap();
        assert_eq!(tkt_after_escalate.status, ha_types::TicketStatus::InProgress);
        assert!(!rt.get_bug(&b1.bug_id).unwrap().status.is_closed_like());
        let rejected = rt.resolve_or_reject_ticket(
            &minted_tkt_id, &implicit_key, true, "十轮审查未通过，退回发起方裁决",
        ).unwrap();
        assert_eq!(
            rejected.status,
            ha_types::TicketStatus::Rejected,
            "only the explicit ticket decision may reject unapproved work"
        );
        assert!(
            !rt.get_bug(&b1.bug_id).unwrap().status.is_closed_like(),
            "linked Bug must remain open/unclosed for Explicit arbitration"
        );

        // Trap 4 regression: terminal Ticket `ticket.update(status="in_progress")` fails with real tool guidance
        // (zero nonexistent `ticket.reopen`), while `ticket.update(status="open")` reopens cleanly via TICKET_TRANSITIONS!
        let bad_revert = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "sese-tkt-bad-revert".into(),
                    name: "ticket.update".into(),
                    arguments: mk_args(json!({
                        "ticketId": minted_tkt_id,
                        "status": "in_progress",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !bad_revert.ok
                && bad_revert.output.contains("HA-ERR-GATE-007")
                && !bad_revert.output.contains("ticket.reopen"),
            "terminal -> in_progress rejection must carry HA-ERR-GATE-007 without nonexistent ticket.reopen: {}",
            bad_revert.output
        );
        let reopen_ok = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "sese-tkt-reopen-open".into(),
                    name: "ticket.update".into(),
                    arguments: mk_args(json!({
                        "ticketId": minted_tkt_id,
                        "status": "open",
                        "note": "显式裁决后重开返工",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            reopen_ok.ok,
            "ticket.update(status=\"open\") on terminal ticket must succeed via TICKET_TRANSITIONS: {}",
            reopen_ok.output
        );
        assert_eq!(
            rt.get_structured_ticket(&minted_tkt_id).unwrap().status,
            ha_types::TicketStatus::Open
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ticket_resolution_uses_current_execution_and_persists_that_delivery_outcome() {
        let dir = std::env::temp_dir().join(format!(
            "ha-ticket-current-delivery-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("DeliveryWS", dir.to_str().unwrap());
        let project = ws.projects[0].id.clone();
        let ticket = received_ticket(&rt, &project, "simple", "Current delivery", &[]).await;
        let current_task_id = ticket.linked_task_id.clone().unwrap();
        let historical = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Archived previous execution".into(),
                    directive: "Historical attempt".into(),
                    project_id: Some(project.clone()),
                    ticket_id: Some(ticket.ticket_id.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        {
            let mut state = rt.state.write().unwrap_or_else(|e| e.into_inner());
            state
                .tasks
                .get_mut(&current_task_id)
                .unwrap()
                .delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
            let archived = state.tasks.get_mut(&historical.task_id).unwrap();
            archived.archived = true;
            archived.delivery_outcome = Some(ha_types::DeliveryOutcome::Rejected);
            archived.updated_at = "9999-12-31T23:59:59Z".into();
        }

        assert_eq!(
            rt.ticket_delivery_outcome(&ticket, None).unwrap(),
            ha_types::DeliveryOutcome::VerifiedDelivered,
            "Ticket delivery must come from the current linked execution, not the newer archived attempt"
        );
        assert!(
            rt.ticket_delivery_outcome(&ticket, Some(ha_types::DeliveryOutcome::Rejected))
                .is_err(),
            "an explicit outcome that conflicts with the current linked execution must fail"
        );

        let host_id = rt
            .list_tasks(Some(&project))
            .into_iter()
            .find(|task| {
                task.snapshot.agent_key.as_deref() == Some(ticket.assignee_agent_key.as_str())
            })
            .map(|task| task.snapshot.task_id)
            .unwrap();
        let host = rt.get_task(&host_id).unwrap().snapshot;
        let resolved = rt
            .handle_kernel_tool(
                &host_id,
                &host,
                &ticket.assignee_agent_key,
                &ToolCall {
                    call_id: "resolve-current-delivery".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": ticket.ticket_id,
                        "resolution": "Current linked execution verified",
                        "deliveryOutcome": "verified_delivered",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(resolved.ok, "{}", resolved.output);
        let persisted = rt
            .list_structured_tickets(Some(&project))
            .into_iter()
            .find(|item| item.ticket_id == ticket.ticket_id)
            .unwrap();
        assert_eq!(persisted.status, ha_types::TicketStatus::Resolved);
        let journal = std::fs::read_to_string(rt.tickets_journal_path_for_test()).unwrap();
        let resolution_event = journal
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| {
                event["kind"] == "ticket.resolved" && event["data"]["ticketId"] == ticket.ticket_id
            })
            .unwrap();
        assert_eq!(
            resolution_event["data"]["deliveryOutcome"], "verified_delivered",
            "the selected delivery fact must persist with the resolved Ticket"
        );

        drop(rt);
        let resumed_cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let resumed = KernelRuntime::new(resumed_cfg, false);
        let recovered = resumed
            .list_structured_tickets(Some(&project))
            .into_iter()
            .find(|item| item.ticket_id == ticket.ticket_id)
            .unwrap();
        assert_eq!(recovered.status, ha_types::TicketStatus::Resolved);
        assert_eq!(
            recovered.resolution.as_deref(),
            Some("Current linked execution verified")
        );
        drop(resumed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unified_acceptance_parent_only_children_and_two_rejections_then_pass_and_version_bump() {
        let dir = std::env::temp_dir().join(format!(
            "ha-review-unify-gate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace("review-unify", ws_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let bug = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "Review unification bug",
                "desc",
                Some("P1"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();

        // 1) Parent task (Explicit) with NO own edits/receipts and ticketless engineering child (Implicit).
        let parent = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Parent orchestrator".into(),
                    directive: "Coordinate child delivery".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit_key.clone()),
                    bug_ids: vec![bug.bug_id.clone()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Ticketless engineering child".into(),
                    directive: "Implement fix".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Debug),
                    bug_ids: vec![bug.bug_id.clone()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let report_path = dir.join("child-review-ok.md");
        std::fs::write(
            &report_path,
            "# Independent Review Report\n\n- Verified diff and ran focused blackbox tests.\n- Verdict: ok.\n",
        )
        .unwrap();

        // Seed 2 rejected rounds followed by a human-coordinated PASS at delivery_version = 2!
        {
            let mut st = rt.write_state();
            let c = st.tasks.get_mut(&child.snapshot.task_id).unwrap();
            c.status = ha_types::TaskStatus::ReadyForReview;
            c.stage = Some(ha_types::TaskStage::ReadyForReview);
            c.delivery_version = 2;
            c.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
            for idx in 1..=2u64 {
                c.review_receipts.push(ha_types::ReviewReceipt {
                    receipt_id: format!("rev-rej-{idx}"),
                    review_ticket_id: None,
                    reviewer_task_id: format!("task-rev-{idx}"),
                    reviewed_task_id: Some(child.snapshot.task_id.clone()),
                    reviewed_delivery_version: Some(idx),
                    reviewer_agent_key: implicit_key.clone(),
                    reviewer_provider: None,
                    reviewer_model: None,
                    verdict: "rejected".into(),
                    summary: "needs rework".into(),
                    report_path: Some(report_path.display().to_string()),
                    issued_at: "2026-12-13T00:00:00Z".into(),
                });
            }
            c.review_receipts.push(ha_types::ReviewReceipt {
                receipt_id: "rev-ok-3".into(),
                review_ticket_id: None,
                reviewer_task_id: "task-rev-3".into(),
                reviewed_task_id: Some(child.snapshot.task_id.clone()),
                reviewed_delivery_version: Some(2),
                reviewer_agent_key: implicit_key.clone(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "ok".into(),
                summary: "coordinated pass".into(),
                report_path: Some(report_path.display().to_string()),
                issued_at: "2026-12-13T00:01:00Z".into(),
            });
        }

        // Child passes acceptance (2 rejections then PASS does NOT stay tripped).
        let child_ok = rt.evaluate_task_delivery_acceptance(
            &child.snapshot.task_id,
            ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
            Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        );
        assert!(child_ok.is_allowed(), "2 rejections then PASS must allow acceptance: {child_ok:?}");

        // Parent with `InvestigatedOnly` derives `verified_delivered` on interactive TaskCloseSucceeded
        // when delegated engineering children passed, while SystemReconcile stays strict.
        let parent_inv = rt.evaluate_task_delivery_acceptance(
            &parent.snapshot.task_id,
            ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
            Some(ha_types::DeliveryOutcome::InvestigatedOnly),
        );
        assert!(
            matches!(
                parent_inv,
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow { .. }
            ),
            "interactive TaskCloseSucceeded should derive verified delivery from passed children: {parent_inv:?}"
        );
        let parent_reconcile_inv = rt.evaluate_task_delivery_acceptance(
            &parent.snapshot.task_id,
            ha_operators::review_op::AcceptanceConsumer::SystemReconcile,
            Some(ha_types::DeliveryOutcome::InvestigatedOnly),
        );
        assert!(
            matches!(
                parent_reconcile_inv,
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: ha_operators::review_op::EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                    ..
                }
            ),
            "SystemReconcile with InvestigatedOnly must not auto-resolve via child pass: {parent_reconcile_inv:?}"
        );

        // Parent with `VerifiedDelivered` passes via unified operator (carrying child's verified receipt).
        let parent_ok = rt.evaluate_task_delivery_acceptance(
            &parent.snapshot.task_id,
            ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
            Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        );
        assert!(
            matches!(
                parent_ok,
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt: Some(_),
                }
            ),
            "parent-only-children verified delivery must pass via unified table: {parent_ok:?}"
        );

        // Bumping child's `delivery_version` invalidates the old v2 receipt for BOTH child and parent!
        {
            let mut st = rt.write_state();
            st.tasks.get_mut(&child.snapshot.task_id).unwrap().delivery_version = 3;
        }
        let parent_stale = rt.evaluate_task_delivery_acceptance(
            &parent.snapshot.task_id,
            ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
            Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        );
        assert!(
            matches!(
                parent_stale,
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: ha_operators::review_op::EngineeringAcceptanceFailureKind::StaleDeliveryVersion,
                    ..
                }
            ),
            "version bump on child must invalidate parent-only-children delivery: {parent_stale:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
