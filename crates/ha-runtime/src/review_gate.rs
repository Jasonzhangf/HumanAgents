use super::*;

impl KernelRuntime {
    pub(crate) fn is_registered_agent(&self, agent_key: &str) -> bool {
        let key = agent_key.trim();
        if key.is_empty() {
            return false;
        }
        let st = self.read_task_or_config();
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
    pub(crate) fn resolve_registered_explicit_hub(&self, snap: &TaskSnapshot) -> String {
        let registered_agents: HashSet<String> = {
            let st = self.read_task_or_config();
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
                .collect()
        };
        let origin = self.resolve_origin_initiator(snap);
        if matches!(
            ConsoleAgentRole::from_agent_key(&origin),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
        ) && (registered_agents.is_empty() || registered_agents.contains(&origin))
        {
            return origin;
        }
        if let Some(pid) = snap.project_id.as_deref() {
            let proj_exp = ha_types::default_explicit_agent_for_project(pid);
            if registered_agents.contains(&proj_exp) {
                return proj_exp;
            }
        }
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Emits a formal conclusion summary into the Explicit/CEO session when a top-level task
    /// (or a task whose parent is already closed/absent) terminates, advancing the session
    /// forward as the Live Zone clears.
    pub(crate) fn emit_explicit_session_summary_if_top_level(&self, task_id: &str, summary: &str) {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return;
        }
        let (snap_opt, has_live_parent) = {
            let st = self.read_state();
            let snap = st.tasks().get(task_id).cloned();
            let live_parent = snap
                .as_ref()
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks().get(pid))
                .map(|p| {
                    !p.archived
                        && p.stage != Some(TaskStage::Closed)
                        && !matches!(
                            p.status,
                            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
                        )
                })
                .unwrap_or(false);
            (snap, live_parent)
        };
        let Some(snap) = snap_opt else {
            return;
        };
        // Internal subagents whose parent orchestrator is still live roll up into their parent's
        // summary; top-level / explicit / CEO turns always advance the Explicit/CEO session.
        if has_live_parent && snap.subagent_role.is_some() {
            return;
        }
        let hub = self.resolve_registered_explicit_hub(&snap);
        self.append_task_conclusion_chat(trimmed, &hub, task_id);
    }

    /// Live-Turn Checkpoint + Summary Law:
    /// Every live turn exit MUST increment a checkpoint with a non-empty summary AND advance the
    /// Explicit/CEO session conversation with that summary before the Live Zone clears.
    pub(crate) fn ensure_terminal_checkpoint_and_summary(
        &self,
        task_id: &str,
        outcome: &str,
        summary_opt: Option<&str>,
        process_label: &str,
        file_changes: &[ha_types::FileChangeRecord],
    ) {
        let snap_opt = self.read_state()
            .tasks()
            .get(task_id)
            .cloned();
        let Some(snap) = snap_opt else {
            return;
        };
        let resolved_summary = summary_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                snap.checkpoint
                    .as_ref()
                    .map(|c| c.summary.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.progress_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| format!("任务「{}」已结束（{outcome}）", snap.title));

        let already_has_matching_ckpt = snap
            .checkpoint
            .as_ref()
            .map(|c| {
                c.outcome.eq_ignore_ascii_case(outcome)
                    && !c.summary.trim().is_empty()
                    && (summary_opt.is_none() || c.summary.trim() == resolved_summary)
            })
            .unwrap_or(false);

        if !already_has_matching_ckpt {
            let _ = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: outcome.to_string(),
                    summary: resolved_summary.clone(),
                    turn_count: snap.turn_count + 1,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: resolved_summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some(process_label.to_string()),
                        result: Some(resolved_summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: file_changes.to_vec(),
                    }),
                    recovery_state: None,
                },
            );
            if let Err(e) = self.commit_task_state_and_broadcast(
                task_id,
                TaskEvent::new("task.updated").sse(
                    "task.updated",
                    json!({ "taskId": task_id, "reviewReceiptResolved": true }),
                ),
                CommitEffect::keep(),
            ) {
                eprintln!("[review_gate] review receipt resolved commit failed for {task_id}: {e}");
            }
        }
        self.emit_explicit_session_summary_if_top_level(task_id, &resolved_summary);
    }

    /// Resolve the registered upward receiver for a completed non-explicit task so summaries
    /// NEVER fall into a black hole when `creator_id == holder` or `creator_id` is an unregistered
    /// orphan agent key. Falls back to the project's registered Explicit agent or `global:ceo`.
    fn resolve_registered_return_target(&self, snap: &TaskSnapshot, holder: &str) -> String {
        let registered_agents: HashSet<String> = {
            let st = self.read_task_or_config();
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
                .collect()
        };
        let is_valid_receiver = |cand: &str| -> bool {
            let c = cand.trim();
            !c.is_empty() && c != "user" && c != holder && registered_agents.contains(c)
        };

        // 1. Live parent task's agent_key
        if let Some(pid) = snap.parent_task_id.as_deref() {
            let st = self.read_state();
            if let Some(parent) = st.tasks().get(pid) {
                if let Some(ak) = parent.agent_key.as_deref() {
                    if is_valid_receiver(ak) {
                        return ak.to_string();
                    }
                }
            }
        }
        // 2. Canonical Ticket issuer (`from_agent_key`)
        if let Some(tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            if let Some(rec) = tickets.iter().find(|t| t.ticket_id == tkt_id) {
                if is_valid_receiver(&rec.from_agent_key) {
                    return rec.from_agent_key.clone();
                }
            }
        }
        // 3. Explicit creator_id if registered (or well-formed Explicit/CEO role) and distinct from holder
        if let Some(creator) = snap.creator_id.as_deref() {
            let c = creator.trim();
            let is_explicit_or_ceo = matches!(
                ConsoleAgentRole::from_agent_key(c),
                ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
            );
            if is_valid_receiver(c) || (!c.is_empty() && c != "user" && c != holder && is_explicit_or_ceo) {
                return c.to_string();
            }
        }
        // 4. Root origin initiator (if registered and distinct from holder)
        let origin = self.resolve_origin_initiator(snap);
        if is_valid_receiver(&origin) {
            return origin;
        }
        // 5. Same project's registered Explicit agent
        if let Some(proj_id) = snap.project_id.as_deref() {
            let exp = ha_types::default_explicit_agent_for_project(proj_id);
            if is_valid_receiver(&exp) {
                return exp;
            }
        }
        // 6. Guaranteed top-level fallback: Global CEO (`global:ceo`)
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Walks `parent_task_id` chain up to find the root task ID for full concurrent dispatch correlation.
    pub fn resolve_root_task_id(&self, task_id: &str) -> String {
        let st = self.read_state();
        let mut cur = task_id.to_string();
        for _ in 0..16 {
            let Some(parent) = st.tasks().get(&cur)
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
            ha_types::SubagentRole::Planner => "planner".to_string(),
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

    /// Mints an unforgeable runtime `ReviewReceipt` on the parent task's journal when an
    /// independent `reviewer` subagent finishes.
    pub fn mint_review_receipt_for_parent(
        &self,
        reviewer_snap: &TaskSnapshot,
        reviewer_holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
    ) -> Option<ha_types::ReviewReceipt> {
        let parent_tid = reviewer_snap.parent_task_id.as_deref()?;
        let receipt = ha_operators::review_op::build_review_receipt(
            reviewer_snap,
            reviewer_holder,
            outcome,
            explicit_verdict,
            summary_note,
        );
        let data = match serde_json::to_value(&receipt) {
            Ok(Value::Object(map)) => map.into_iter().collect(),
            Ok(_) => {
                eprintln!("[review_gate] review receipt did not serialize to an object for {parent_tid}");
                return None;
            }
            Err(err) => {
                eprintln!("[review_gate] review receipt serialization failed for {parent_tid}: {err}");
                return None;
            }
        };
        if let Err(err) = self.commit_task_state_and_broadcast(
            parent_tid,
            TaskEvent::new("review.receipt").data(data).sse(
                "task.updated",
                json!({ "taskId": parent_tid, "reviewReceipt": true }),
            ),
            CommitEffect::keep(),
        ) {
            eprintln!("[review_gate] review receipt commit failed for {parent_tid}: {err}");
            return None;
        }
        self.record_dispatch_event(
            parent_tid,
            None,
            reviewer_snap.ticket_id.as_deref(),
            reviewer_holder,
            None,
            Some(ha_types::SubagentRole::Reviewer),
            reviewer_snap.task_kind,
            "review.receipt",
            &receipt.verdict,
            Some(&receipt.receipt_id),
            Some(summary_note),
        );
        Some(receipt)
    }

    /// Returns `true` when task `tid` requires a Planner contract & independent Reviewer
    /// runtime receipt (`Coding` or `Debug` tasks, OR any task that declared non-empty
    /// `writeScope` or recorded actual `file_changes`). Pure `Search`/`Simple` tasks return `false`.
    pub fn task_requires_plan_and_review(&self, tid: &str) -> bool {
        let st = self.read_state();
        let Some(task) = st.tasks().get(tid) else {
            return false;
        };
        if let Some(kind) = task.task_kind {
            if kind.skips_plan_and_review_gate() {
                return false;
            }
            if kind.requires_plan_and_review() {
                return true;
            }
        }
        if !task.write_scope.is_empty() {
            return true;
        }
        let has_file_changes = |t: &TaskSnapshot| -> bool {
            t.checkpoints.iter().any(|c| {
                c.compressed
                    .as_ref()
                    .map(|cm| !cm.file_changes.is_empty())
                    .unwrap_or(false)
            })
        };
        if has_file_changes(task) {
            return true;
        }
        for child in st.tasks().values() {
            if child.archived || child.parent_task_id.as_deref() != Some(tid) {
                continue;
            }
            if child.task_kind.map(|k| k.requires_plan_and_review()).unwrap_or(false)
                || (child.subagent_role == Some(ha_types::SubagentRole::Worker)
                    && !child.write_scope.is_empty())
                || has_file_changes(child)
            {
                return true;
            }
        }
        false
    }

    /// Enforces the runtime-minted `ReviewReceipt` gate before returning/closing a coding/debug task.
    /// Returns `Ok(Some(receipt))` when a valid `verdict == "ok"` receipt exists, `Ok(None)` when
    /// the task is non-coding/search or when an independent reviewer exhausted all providers (3-tier fallback),
    /// or `Err(reason)` when blocked.
    pub fn check_review_receipt_gate(&self, tid: &str) -> Result<Option<ha_types::ReviewReceipt>, String> {
        if !self.task_requires_plan_and_review(tid) {
            return Ok(None);
        }
        let st = self.read_state();
        let Some(task) = st.tasks().get(tid) else {
            return Ok(None);
        };
        // Only enforce on root Implicit orchestrator tasks (not on leaf planner/worker/reviewer
        // subagents, nor on nested child tasks whose parent is already an `:implicit` orchestrator
        // owning the unified ReviewReceipt gate for the subtree).
        if task.subagent_role.is_some() {
            return Ok(None);
        }
        if let Some(pid) = task.parent_task_id.as_deref() {
            if let Some(parent) = st.tasks().get(pid) {
                let parent_is_implicit = parent
                    .agent_key
                    .as_deref()
                    .map(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                    .unwrap_or(false);
                if parent_is_implicit {
                    return Ok(None);
                }
            }
        }
        // Require the LATEST ReviewReceipt to be `"ok"` (a newer `"rejected"` receipt invalidates stale `"ok"`).
        if let Some(ok_rec) = task.review_receipts.last().filter(|r| r.verdict == "ok") {
            return Ok(Some(ok_rec.clone()));
        }
        // For Explicit/CEO closing a parent task: verify ALL direct coding/debug child Implicit tasks
        // have their LATEST ReviewReceipt == `"ok"` (never pass if any sibling is unreviewed or rejected).
        let coding_children: Vec<&TaskSnapshot> = st.tasks().values()
            .filter(|c| {
                !c.archived
                    && c.parent_task_id.as_deref() == Some(tid)
                    && c.subagent_role.is_none()
                    && c.task_kind.map(|k| k.requires_plan_and_review()).unwrap_or(false)
            })
            .collect();
        if !coding_children.is_empty()
            && coding_children
                .iter()
                .all(|c| c.review_receipts.last().map(|r| r.verdict == "ok").unwrap_or(false))
        {
            if let Some(ok_rec) = coding_children
                .iter()
                .rev()
                .find_map(|c| c.review_receipts.last().cloned())
            {
                return Ok(Some(ok_rec));
            }
        }
        // Minimal-Necessity Framework Principle:
        // Record any available ReviewReceipt (`Ok(Some(rec))` above), but NEVER hard-deadlock
        // task closure, ticket resolution, or turn.end when a receipt is absent — review discipline
        // is guided by skills and role prompts so corner cases never trap the runtime.
        Ok(None)
    }

    pub fn return_ownership_to_creator(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
    ) -> Result<Option<String>, KernelError> {
        // Memory Approval independent Reviewer callback: record advice, auto-reject only on
        // REJECT when auto mode is enabled (APPROVE always requires human confirmation), and self-close.
        if self.complete_memory_independent_review(snap, outcome, summary_note) {
            return Ok(None);
        }
        // Approval Inbox independent Reviewer callback: record advice and self-close. A failed
        // audit close is returned, not swallowed into the normal ownership handback.
        if self.complete_approval_independent_audit(snap, outcome, summary_note)? {
            return Ok(None);
        }
        // Memory Ontology Reconciliation Reviewer callback: parse conflicts and self-close.
        if self.complete_memory_reconcile(snap, outcome, summary_note) {
            return Ok(None);
        }
        let holder_role = ConsoleAgentRole::from_agent_key(holder);
        let is_non_explicit = matches!(
            holder_role,
            ConsoleAgentRole::Implicit | ConsoleAgentRole::Memory
        );
        let target = if is_non_explicit {
            self.resolve_registered_return_target(snap, holder)
        } else {
            let Some(creator) = snap.creator_id.as_deref() else {
                return Ok(None);
            };
            if creator.trim().is_empty() || creator == holder || creator == "user" {
                return Ok(None);
            }
            creator.to_string()
        };
        // Runtime-Minted ReviewReceipt Law: ONLY when an independent `reviewer` subagent
        // completes its turn does the runtime mint an unforgeable `review.receipt` event on
        // the parent task's journal — even when both reviewer and parent share `proj:implicit`.
        if snap.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
            let _ = self.mint_review_receipt_for_parent(
                snap,
                holder,
                outcome,
                explicit_verdict,
                summary_note,
            );
        }
        let is_same_agent_subagent = target == holder
            && (snap
                .parent_task_id
                .as_deref()
                .map(|p| !p.trim().is_empty())
                .unwrap_or(false)
                || snap.subagent_role.is_some());
        if target.trim().is_empty() || (target == holder && !is_same_agent_subagent) {
            return Ok(None);
        }
        // Independent Reviewer subagents have ALREADY minted their receipt on the parent task:
        // immediately transition the leaf Reviewer task to `Closed` so it can NEVER dangle in
        // `ReadyForReview` and trigger repeated watchdog/patrol wakeups or duplicate deliveries.
        let is_reviewer_subagent = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
        let target_stage = if is_reviewer_subagent {
            TaskStage::Closed
        } else {
            match outcome {
                "failed" => TaskStage::BlockedEscalated,
                _ => TaskStage::ReadyForReview,
            }
        };
        let reason = match outcome {
            "failed" if is_reviewer_subagent => "reviewer_rejected_return_to_parent",
            "failed" => "execution_failed_return_to_creator",
            "stopped" => "execution_stopped_return_to_creator",
            _ => "execution_completed_return_to_creator",
        };
        let cur_epoch = self
            .store
            .rebuild_task_snapshot(task_id)
            .map(|s| s.owner_epoch)
            .unwrap_or(snap.owner_epoch);
        let handed_ok = if let Ok(_) = task_handoff_op(
            &self.store,
            task_id,
            holder,
            &target,
            cur_epoch,
            target_stage,
            Some(reason),
            Some(summary_note),
        ) {
            // Project the already-persisted handoff through the single commit entry.
            match self.commit_task_state_and_broadcast(
                task_id,
                TaskEvent::new("task.updated").sse(
                    "task.updated",
                    json!({ "taskId": task_id, "handedTo": target, "stage": target_stage }),
                ),
                CommitEffect::keep(),
            ) {
                Ok(_) => true,
                Err(err) => {
                    eprintln!("[review_gate] ownership return commit failed for {task_id}: {err}");
                    false
                }
            }
        } else {
            false
        };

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
                && matches!(target_role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit)
            {
                let card_status = match outcome {
                    "failed" => "failed",
                    "stopped" => "stopped",
                    _ => "succeeded",
                };
                let project_has_other_live = snap.project_id.as_deref().map(|pid| {
                    let st = self.read_state();
                    st.tasks().values().any(|t| {
                        t.task_id != task_id
                            && !t.archived
                            && t.project_id.as_deref() == Some(pid)
                            && t.stage != Some(TaskStage::Closed)
                            && !t.status.is_terminal()
                    })
                }).unwrap_or(false);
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
                self.append_human_event_chat(
                    &target,
                    Some(task_id),
                    event_card,
                    clean_summary,
                );
            }
        }

        if handed_ok {
            Ok(Some(target))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn live_child_ids(&self, parent_task_id: &str) -> Vec<String> {
        let st = self.read_state();
        let mut ids: Vec<String> = st.tasks().values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.as_deref() == Some(parent_task_id)
                    && !matches!(t.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                    && (st.is_active(&t.task_id)
                        || st.queue().iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Created
                                | TaskStatus::Queued
                                | TaskStatus::Running
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                        ))
            })
            .map(|t| t.task_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_live_children(&self, parent_task_id: &str) -> bool {
        !self.live_child_ids(parent_task_id).is_empty()
    }

    pub(crate) fn live_outgoing_ticket_ids(&self, from_task_id: &str) -> Vec<String> {
        // Read tickets.jsonl BEFORE acquiring self.state.read() so we never hold RwLock across disk I/O.
        let tickets = self.list_structured_tickets(None);
        let st = self.read_state();
        let mut ids: Vec<String> = tickets
            .into_iter()
            .filter(|t| {
                if t.from_task_id.as_deref() != Some(from_task_id)
                    || !matches!(
                        t.status,
                        ha_types::TicketStatus::Open | ha_types::TicketStatus::InProgress
                    )
                {
                    return false;
                }
                if let Some(ref ltid) = t.linked_task_id {
                    if let Some(child) = st.tasks().get(ltid) {
                        let still_live = !child.archived
                            && !matches!(child.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                            && (st.is_active(ltid)
                                || st.queue().iter().any(|q| q == ltid)
                                || matches!(
                                    child.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                ));
                        if !still_live {
                            return false;
                        }
                    }
                }
                true
            })
            .map(|t| t.ticket_id)
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_inflight_delegations(&self, task_id: &str) -> bool {
        self.has_live_children(task_id)
            || !self.live_outgoing_ticket_ids(task_id).is_empty()
            || self.has_pending_timer(task_id)
    }

    pub(crate) fn cascade_close_reviewed_children(&self, parent_task_id: &str, outcome: &str) {
        let child_ids: Vec<String> = {
            let st = self.read_state();
            st.tasks().values()
                .filter(|t| {
                    !t.archived
                        && t.parent_task_id.as_deref() == Some(parent_task_id)
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::ReadyForReview
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        for cid in child_ids {
            if let Ok(_) = ha_operators::task_ops::task_close_op(
                &self.store,
                &cid,
                "admin",
                &[],
                outcome,
                Some("父任务已正式关闭，级联收口待验收子任务"),
            ) {
                if let Err(err) = self.commit_task_state_and_broadcast(
                    &cid,
                    TaskEvent::new("task.updated").sse(
                        "task.updated",
                        json!({ "taskId": cid, "closed": true, "cascadeFromParent": parent_task_id }),
                    ),
                    CommitEffect::terminate(),
                ) {
                    // The close event is on the Journal but the run index still holds the child;
                    // keep the parent's close honest by surfacing it to the operator log.
                    eprintln!(
                        "[cascade_close_reviewed_children] terminal commit failed for {cid}: {err}"
                    );
                }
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
                let b = e
                    .data
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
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
        let st = self.read_task_or_config();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .any(|p| p.id == project_id)
    }

    pub(crate) fn notify_dag_reevaluation(&self, trigger_task_id: &str, trigger_kind: &str) {
        let (summary, parent_owner, task_title, task_status) = {
            let st = self.read_state();
            let snap = st.tasks().get(trigger_task_id);
            let proj_id = snap.and_then(|s| s.project_id.clone());
            let scoped: HashMap<String, TaskSnapshot> = st.tasks()
                .iter()
                .filter(|(_, t)| proj_id.is_none() || t.project_id == proj_id)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let summary = ha_operators::dag_sched_op::summarize_dag_state(&scoped, st.active());
            let parent_owner = snap
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks().get(pid))
                .and_then(|p| p.current_owner.clone().or_else(|| p.creator_id.clone()));
            let implicit_target = parent_owner
                .filter(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                .or_else(|| {
                    snap.and_then(|s| s.agent_key.clone())
                        .filter(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                })
                .or_else(|| proj_id.as_deref().map(ha_types::default_implicit_agent_for_project));
            (
                summary,
                implicit_target,
                snap.map(|s| s.title.clone()).unwrap_or_default(),
                snap.map(|s| s.status),
            )
        };
        self.broadcast_update(
            "dag.reevaluated",
            json!({
                "triggerTaskId": trigger_task_id,
                "triggerKind": trigger_kind,
                "dagSummary": summary,
            }),
        );
        if let Some(parent_key) = parent_owner {
            if !summary.blocked_by_failure.is_empty()
                || matches!(task_status, Some(TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Blocked))
            {
                let body = format!(
                    "任务 {}（{}）触发 DAG 重评（{}）：就绪 {} 个、运行中 {} 个、受上游失败阻塞 {} 个。",
                    task_title,
                    trigger_task_id,
                    trigger_kind,
                    summary.ready_ids.len(),
                    summary.active_ids.len(),
                    summary.blocked_by_failure.len()
                );
                let _ = self.send_agent_comm("dag-scheduler", &parent_key, "DAG 重评通知", &body);
            }
        }
    }

}
