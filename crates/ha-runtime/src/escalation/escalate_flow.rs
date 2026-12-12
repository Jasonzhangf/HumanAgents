use super::*;
pub(crate) use ha_operators::escalation_op::normalize_manager_approver;

impl KernelRuntime {
    /// Resolve the canonical root lineage key & title for a task (root `ticket_id` if present
    /// on the task, any ancestor, or embedded `tkt-...` tag in title; otherwise root ancestor
    /// `task_id` via `parent_task_id` chain). Used both to group multi-item approvals under ONE
    /// Ticket in the Approval Inbox and to enforce single-chain deduplication.
    pub fn resolve_lineage_root_key(&self, snap: &TaskSnapshot) -> (String, String) {
        let mut discovered_tkt = snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.split('.').next().unwrap_or(s).to_string())
            .or_else(|| extract_ticket_id_from_text(&snap.title));

        let (root_task_id, root_task_title) = {
            let st = self.read_state();
            let mut cur = snap;
            let mut visited = HashSet::new();
            visited.insert(cur.task_id.clone());
            while let Some(pid) = cur.parent_task_id.as_deref() {
                if !visited.insert(pid.to_string()) {
                    break;
                }
                if let Some(parent) = st.tasks.get(pid) {
                    if discovered_tkt.is_none() {
                        discovered_tkt = parent
                            .ticket_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| s.split('.').next().unwrap_or(s).to_string())
                            .or_else(|| extract_ticket_id_from_text(&parent.title));
                    }
                    cur = parent;
                } else {
                    break;
                }
            }
            (cur.task_id.clone(), cur.title.clone())
        };

        if let Some(start_tkt_id) = discovered_tkt {
            let tickets = self.list_structured_tickets(None);
            let by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> =
                tickets.iter().map(|t| (t.ticket_id.as_str(), t)).collect();
            let mut cur_id: &str = start_tkt_id.as_str();
            let mut root_id = start_tkt_id.clone();
            let mut root_title = clean_ticket_display_title(&root_task_title);
            let mut seen = HashSet::new();
            while seen.insert(cur_id.to_string()) {
                if let Some(rec) = by_id.get(cur_id) {
                    root_id = rec.ticket_id.clone();
                    root_title = clean_ticket_display_title(&rec.title);
                    if let Some(parent_tkt) = rec.parent_ticket_id.as_deref() {
                        cur_id = parent_tkt;
                        continue;
                    }
                }
                break;
            }
            return (root_id, root_title);
        }
        (root_task_id, clean_ticket_display_title(&root_task_title))
    }

    /// Resolve the sole legal target for an Implicit Agent's `ask.agent` call via
    /// `ha_operators::escalation_op::resolve_ticket_issuer_target`.
    pub fn resolve_ticket_issuer(&self, snap: &TaskSnapshot) -> String {
        let ticket_from = snap
            .ticket_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|tkt_id| {
                self.list_structured_tickets(None)
                    .into_iter()
                    .find(|t| t.ticket_id == tkt_id)
                    .map(|rec| rec.from_agent_key)
            });
        let parent_agent = snap.parent_task_id.as_deref().and_then(|parent_id| {
            let st = self.read_state();
            st.tasks.get(parent_id).and_then(|parent| {
                parent
                    .agent_key
                    .clone()
                    .or_else(|| parent.current_owner.clone())
            })
        });
        let fast = ha_operators::escalation_op::resolve_ticket_issuer_target(
            ticket_from.as_deref(),
            parent_agent.as_deref(),
            snap.creator_id.as_deref(),
            "",
        );
        if !fast.is_empty() {
            fast
        } else {
            self.resolve_origin_initiator(snap)
        }
    }

    /// Walk up the Ticket lineage (`ticket_id` -> `parent_ticket_id` -> root `from_agent_key`)
    /// and `parent_task_id` chain to find the true root user-facing Explicit/CEO Agent.
    pub fn resolve_origin_initiator(&self, snap: &TaskSnapshot) -> String {
        if let Some(start_tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            let by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> =
                tickets.iter().map(|t| (t.ticket_id.as_str(), t)).collect();
            let mut cur_id = start_tkt_id;
            let mut root_from: Option<&str> = None;
            let mut seen = HashSet::new();
            while seen.insert(cur_id.to_string()) {
                if let Some(rec) = by_id.get(cur_id) {
                    root_from = Some(rec.from_agent_key.as_str());
                    if let Some(parent_tkt) = rec.parent_ticket_id.as_deref() {
                        cur_id = parent_tkt;
                        continue;
                    }
                }
                break;
            }
            if let Some(from_k) = root_from {
                if !from_k.trim().is_empty() && from_k != "user" {
                    return ha_operators::escalation_op::normalize_origin_to_explicit_hub(from_k);
                }
            }
            if start_tkt_id.starts_with("tkt-ceo-") {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
        }

        let st = self.read_state();
        let mut cur = snap;
        let mut visited = HashSet::new();
        visited.insert(cur.task_id.clone());
        while let Some(pid) = cur.parent_task_id.as_deref() {
            if !visited.insert(pid.to_string()) {
                break;
            }
            if let Some(parent) = st.tasks.get(pid) {
                cur = parent;
            } else {
                break;
            }
        }
        for candidate in [
            cur.creator_id.as_deref(),
            cur.manager_id.as_deref(),
            cur.agent_key.as_deref(),
            cur.current_owner.as_deref(),
        ] {
            if let Some(c) = candidate {
                let c = c.trim();
                if !c.is_empty()
                    && c != "user"
                    && c != "auto-dispatch"
                    && !c.starts_with("framework-")
                {
                    let normalized = normalize_manager_approver(c, cur.project_id.as_deref());
                    if normalized != "human" {
                        return normalized;
                    }
                }
            }
        }
        if let Some(proj) = cur.project_id.as_deref() {
            return default_explicit_agent_for_project(proj);
        }
        DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Build layered upward escalation chain from requester -> parent layer(s) -> origin initiator -> human.
    pub fn build_escalation_chain(
        &self,
        snap: &TaskSnapshot,
        requested_by: &str,
        kind: &ApprovalKind,
    ) -> (Vec<String>, String, String, bool) {
        let origin = self.resolve_origin_initiator(snap);
        let (chain, current_approver, requires_human) = build_escalation_chain_for_origin(
            requested_by,
            snap.project_id.as_deref(),
            &origin,
            kind,
        );
        (chain, origin, current_approver, requires_human)
    }

    pub fn escalate_task_blocked(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        requested_by: &str,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_with_options(task_id, kind, reason, &[], requested_by)
    }

    pub fn escalate_task_blocked_with_options(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        options: &[String],
        requested_by: &str,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_with_options_ex(
            task_id, kind, reason, options, requested_by, false, None,
        )
    }

    pub fn escalate_task_blocked_with_capability(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        options: &[String],
        requested_by: &str,
        capability: Option<ha_types::BlockedCapability>,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_with_options_ex(
            task_id, kind, reason, options, requested_by, false, capability,
        )
    }

    pub fn escalate_task_agent_ask(
        self: &Arc<Self>,
        task_id: &str,
        reason: &str,
        options: &[String],
        requested_by: &str,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_internal(
            task_id,
            ApprovalKind::Feedback,
            reason,
            options,
            requested_by,
            false,
            None,
            true,
        )
    }

    pub fn escalate_task_blocked_with_options_ex(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        options: &[String],
        requested_by: &str,
        multi_select: bool,
        capability: Option<ha_types::BlockedCapability>,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_internal(
            task_id,
            kind,
            reason,
            options,
            requested_by,
            multi_select,
            capability,
            false,
        )
    }

    /// Single escalation body executed strictly by walking `ESCALATION_TRIAGE_DAG` (SESE DAG)
    /// and consulting `ESCALATION_APPROVER_DECISION_TABLE`.
    #[allow(clippy::too_many_arguments)]
    fn escalate_task_blocked_internal(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        options: &[String],
        requested_by: &str,
        multi_select: bool,
        capability: Option<ha_types::BlockedCapability>,
        agent_only: bool,
    ) -> Result<ProjectedTask, KernelError> {
        use ha_operators::fsm::{
            evaluate_task_transition, execute_dag_sync, lookup_approval_kind_event,
            EscalationTriageBranch, EscalationTriageNode, TaskOp, TaskOpContext,
            ESCALATION_TRIAGE_DAG,
        };

        struct EscalationCtx {
            snap: Option<TaskSnapshot>,
            origin_initiator: String,
            current_approver: String,
            requires_human: bool,
            approval: Option<PendingApproval>,
            normalized_options: Vec<String>,
            outcome: Option<Result<ProjectedTask, KernelError>>,
        }

        let my_role = ha_types::ConsoleAgentRole::from_agent_key(requested_by);
        let mut ctx = EscalationCtx {
            snap: None,
            origin_initiator: String::new(),
            current_approver: String::new(),
            requires_human: false,
            approval: None,
            normalized_options: Vec::new(),
            outcome: None,
        };

        execute_dag_sync(&ESCALATION_TRIAGE_DAG, &mut ctx, |node, ctx| {
            Ok::<_, String>(match node {
                EscalationTriageNode::ValidateEscalationTransition => {
                    let Some(snap) = self.read_state().tasks.get(task_id).cloned() else {
                        ctx.outcome = Some(Err(KernelError::UnknownTask(task_id.to_string())));
                        return Ok(Some(EscalationTriageBranch::Rejected));
                    };
                    if capability.is_none() {
                        let ask_op = if agent_only {
                            TaskOp::AskAgent
                        } else if matches!(
                            my_role,
                            ha_types::ConsoleAgentRole::Explicit
                                | ha_types::ConsoleAgentRole::Ceo
                                | ha_types::ConsoleAgentRole::Auditor
                        ) {
                            TaskOp::AskUser
                        } else {
                            TaskOp::AskAgent
                        };
                        if let Err(err_reason) = evaluate_task_transition(
                            &snap,
                            ask_op,
                            &TaskOpContext {
                                caller_role: Some(my_role),
                                ..Default::default()
                            },
                        ) {
                            ctx.outcome = Some(Err(KernelError::Invalid(err_reason)));
                            return Ok(Some(EscalationTriageBranch::Rejected));
                        }
                    }
                    ctx.snap = Some(snap);
                    Some(EscalationTriageBranch::Next)
                }
                EscalationTriageNode::ResolveApproverAndChain => {
                    let snap = ctx.snap.as_ref().expect("snap set in ValidateEscalationTransition");
                    let (chain, origin_initiator, raw_approver, _raw_requires_human) =
                        self.build_escalation_chain(snap, requested_by, &kind);
                    let (current_approver, requires_human) =
                        ha_operators::escalation_op::resolve_escalation_approver_decision(
                            requested_by,
                            my_role,
                            snap.project_id.as_deref(),
                            &raw_approver,
                            agent_only,
                            capability.is_some(),
                        );
                    ctx.approval = Some(PendingApproval {
                        approval_id: format!(
                            "apr-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        ),
                        kind: kind.clone(),
                        reason: reason.to_string(),
                        requested_by: requested_by.to_string(),
                        origin_initiator: origin_initiator.clone(),
                        current_approver: current_approver.clone(),
                        escalation_chain: chain,
                        requires_human,
                        blocked_capability: capability,
                        created_at: chrono::Utc::now().to_rfc3339(),
                    });
                    ctx.origin_initiator = origin_initiator;
                    ctx.current_approver = current_approver;
                    ctx.requires_human = requires_human;
                    ctx.normalized_options = normalize_approval_options(&kind, options);
                    Some(EscalationTriageBranch::Next)
                }
                EscalationTriageNode::AppendJournalAndParkActiveTurn => {
                    let approval = ctx
                        .approval
                        .as_ref()
                        .expect("approval set in ResolveApproverAndChain");
                    let mut m = BTreeMap::new();
                    m.insert("reason".into(), Value::String(reason.to_string()));
                    m.insert("question".into(), Value::String(reason.to_string()));
                    m.insert("askedBy".into(), Value::String(requested_by.to_string()));
                    m.insert(
                        "proxyAgent".into(),
                        Value::String(ctx.current_approver.clone()),
                    );
                    if multi_select {
                        m.insert("multiSelect".into(), Value::Bool(true));
                    }
                    if !ctx.normalized_options.is_empty() {
                        let opt_vals: Vec<Value> = ctx
                            .normalized_options
                            .iter()
                            .map(|s| json!({ "label": s }))
                            .collect();
                        if !opt_vals.is_empty() {
                            m.insert("options".into(), Value::Array(opt_vals));
                        }
                    }
                    if let Ok(v) = serde_json::to_value(approval) {
                        m.insert("approval".into(), v);
                    }
                    let kind_event = lookup_approval_kind_event(kind.clone());
                    let event_kind = if ctx.requires_human {
                        kind_event.event_kind_on_human
                    } else {
                        kind_event.event_kind_on_agent
                    };
                    if let Err(e) =
                        self.store
                            .append(&self.store.journal_path(task_id), event_kind, m)
                    {
                        ctx.outcome = Some(Err(e));
                        return Ok(Some(EscalationTriageBranch::Rejected));
                    }
                    let tx_opt = {
                        let mut st = self.write_state();
                        st.active.remove(task_id);
                        st.queue.retain(|id| id != task_id);
                        st.abort_txs.remove(task_id)
                    };
                    if let Some(tx) = tx_opt {
                        let _ = tx.send(true);
                    }
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                        self.write_state().tasks.insert(task_id.to_string(), rebuilt);
                    }
                    Some(EscalationTriageBranch::Next)
                }
                EscalationTriageNode::DispatchApproverNotification => {
                    let snap = ctx.snap.as_ref().expect("snap set");
                    let approval = ctx.approval.as_ref().expect("approval set");
                    let opts_suffix = if !ctx.normalized_options.is_empty() {
                        format!("\n可选操作：{}", ctx.normalized_options.join(" / "))
                    } else {
                        String::new()
                    };
                    let requester_label = ha_types::display_name_for_agent_key(requested_by);
                    let approver_label = if ctx.current_approver == "human" {
                        "人类用户".to_string()
                    } else {
                        ha_types::display_name_for_agent_key(&ctx.current_approver)
                    };
                    let notice = ha_operators::escalation_op::format_approval_notice(
                        ctx.requires_human,
                        &kind,
                        &requester_label,
                        &approver_label,
                        &snap.title,
                        task_id,
                        reason,
                        &opts_suffix,
                    );
                    if !ctx.requires_human {
                        let _ = self.send_agent_comm(
                            requested_by,
                            &ctx.current_approver,
                            "下游请示待显式自主裁决",
                            &notice,
                        );
                        if let Err(err) = self.wake_manager_for_approval_triage(
                            snap,
                            &ctx.current_approver,
                            requested_by,
                            reason,
                            &opts_suffix,
                        ) {
                            ctx.outcome = Some(Err(err));
                            return Ok(Some(EscalationTriageBranch::Next));
                        }
                    }
                    if ctx.requires_human
                        && kind == ApprovalKind::Permission
                        && ctx.current_approver != "human"
                    {
                        let _ = self.send_agent_comm(
                            requested_by,
                            &ctx.current_approver,
                            "任务受阻交回待确认",
                            &notice,
                        );
                    }
                    self.broadcast_update(
                        "task.escalation",
                        json!({
                            "taskId": task_id,
                            "originInitiator": ctx.origin_initiator,
                            "currentApprover": ctx.current_approver,
                            "approval": approval,
                        }),
                    );
                    if ctx.outcome.is_none() {
                        ctx.outcome = Some(
                            self.get_task(task_id)
                                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string())),
                        );
                    }
                    Some(EscalationTriageBranch::Next)
                }
                EscalationTriageNode::FinalizeEscalation => None,
            })
        })
        .expect("ESCALATION_TRIAGE_DAG must execute cleanly as validated SESE");

        ctx.outcome
            .expect("ESCALATION_TRIAGE_DAG exit must populate outcome")
    }

    pub(crate) fn wake_manager_for_approval_triage(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        manager_key: &str,
        requested_by: &str,
        reason: &str,
        opts_suffix: &str,
    ) -> Result<(), KernelError> {
        let sandbox_mode = self.read_state().sandbox_mode;
        let mode_policy = ha_operators::fsm::lookup_sandbox_mode_policy(sandbox_mode);
        let mode_hint = ha_operators::escalation_op::lookup_sandbox_triage_mode_hint(
            mode_policy.explicit_auto_approves_necessary_ops,
            mode_policy.non_critical_paths_writable,
        );
        let directive = format!(
            "[下游请示 · 显式 Manager 自主裁决]\n下游 `{requested_by}` 对任务「{}」（`{}`）发起请示/审批：\n{reason}{opts_suffix}\n\n{mode_hint}\n\n可执行工具：\n- 批准并继续：`approval.approve(taskId=\"{}\", note=\"...\")`\n- 拒绝并关闭：`approval.reject(taskId=\"{}\", note=\"...\")`\n- 确实超权需人类拍板：`approval.escalate(taskId=\"{}\", note=\"...\")`",
            snap.title, snap.task_id, snap.task_id, snap.task_id, snap.task_id
        );

        let effective_manager_key =
            normalize_manager_approver(manager_key, snap.project_id.as_deref());
        if effective_manager_key == "human" {
            return Ok(());
        }
        let target_tag = format!("[{}]", snap.task_id);
        let already_adjudicating = {
            let st = self.read_state();
            st.tasks.values().any(|t| {
                !t.archived
                    && t.task_id != snap.task_id
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && matches!(
                        t.status,
                        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                    )
                    && t.title.contains(&target_tag)
            })
        };
        if already_adjudicating {
            return Ok(());
        }
        let target_proj = if effective_manager_key == DEFAULT_CEO_AGENT_KEY {
            Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string())
        } else {
            let p = ha_types::project_id_from_agent_key(&effective_manager_key);
            if p.is_empty() {
                snap.project_id.clone()
            } else {
                Some(p.to_string())
            }
        };
        self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: effective_manager_key.clone(),
            project_id: target_proj.clone(),
            category: ha_types::InboxCategory::Approval,
            priority: ha_types::InboxPriority::P0,
            title: format!("自主裁决请示 [{}]：{}", snap.task_id, snap.title),
            summary: reason.chars().take(240).collect(),
            source: requested_by.to_string(),
            dedupe_key: Some(format!("approval:{}", snap.task_id)),
            ref_task_id: Some(snap.task_id.clone()),
            ref_ticket_id: snap.ticket_id.clone(),
        })?;
        if self.wake_idle_ticket_holder(
            &effective_manager_key,
            target_proj.as_deref(),
            &format!("approval_triage:{}", snap.task_id),
            &directive,
        ) {
            self.drain_queue();
        }
        Ok(())
    }

    pub(crate) fn waive_failed_depends_on(&self, task_id: &str, reason: &str) -> Vec<String> {
        let (failed_deps, remaining_deps) = {
            let st = self.read_state();
            let Some(snap) = st.tasks.get(task_id) else {
                return Vec::new();
            };
            if snap.depends_on.is_empty() {
                return Vec::new();
            }
            let mut failed = Vec::new();
            let mut remaining = Vec::new();
            for dep_id in &snap.depends_on {
                let is_failed = st
                    .tasks
                    .get(dep_id)
                    .map(|d| {
                        ha_operators::status_projection_op::classify_task_status(d.status)
                            .is_abnormal_child_alert
                    })
                    .unwrap_or(false);
                if is_failed {
                    failed.push(dep_id.clone());
                } else {
                    remaining.push(dep_id.clone());
                }
            }
            (failed, remaining)
        };
        if failed_deps.is_empty() {
            return Vec::new();
        }
        let mut upd = BTreeMap::new();
        upd.insert(
            "dependsOn".into(),
            Value::Array(remaining_deps.into_iter().map(Value::String).collect()),
        );
        upd.insert(
            "progressNote".into(),
            Value::String(format!(
                "已豁免失败/停止的上游依赖（{}）：{}",
                failed_deps.join(", "),
                reason.chars().take(100).collect::<String>()
            )),
        );
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.updated", upd);
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
        }
        failed_deps
    }
}
