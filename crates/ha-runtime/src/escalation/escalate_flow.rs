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

    /// Walk up the persisted Ticket lineage (`ticket_id` -> `parent_ticket_id` -> root `from_agent_key`)
    /// and `parent_task_id` chain, then resolve the root initiator strictly via
    /// `ORIGIN_INITIATOR_RESOLUTION_TABLE` (`appsdk_table_engine`). Returns `Err` when persisted
    /// responsibility facts are missing; never guesses from `tkt-ceo-` prefixes and never fabricates
    /// human approval.
    pub fn try_resolve_origin_initiator(&self, snap: &TaskSnapshot) -> Result<String, KernelError> {
        let root_ticket_issuer: Option<String> = snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|start_tkt_id| {
                let tickets = self.list_structured_tickets(None);
                let by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> =
                    tickets.iter().map(|t| (t.ticket_id.as_str(), t)).collect();
                let mut cur_id = start_tkt_id;
                let mut root_from: Option<String> = None;
                let mut seen = HashSet::new();
                while seen.insert(cur_id.to_string()) {
                    if let Some(rec) = by_id.get(cur_id) {
                        root_from = Some(rec.from_agent_key.clone());
                        if let Some(parent_tkt) = rec.parent_ticket_id.as_deref() {
                            cur_id = parent_tkt;
                            continue;
                        }
                    }
                    break;
                }
                root_from
            });

        let root_task: TaskSnapshot = {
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
            cur.clone()
        };

        ha_operators::escalation_op::resolve_origin_initiator_from_facts(
            ha_operators::escalation_op::OriginInitiatorFacts {
                root_ticket_issuer: root_ticket_issuer.as_deref(),
                root_task_creator: root_task.creator_id.as_deref(),
                root_task_manager: root_task.manager_id.as_deref(),
                root_task_agent_key: root_task.agent_key.as_deref(),
                root_task_current_owner: root_task.current_owner.as_deref(),
                root_task_project_id: root_task.project_id.as_deref(),
            },
        )
        .map(|(_, agent)| agent)
        .map_err(KernelError::Invalid)
    }

    /// Backwards-compatible projection wrapper over `try_resolve_origin_initiator`.
    /// Callers performing authoritative escalation MUST call `try_resolve_origin_initiator` /
    /// `try_build_escalation_chain` directly so missing responsibility facts fail explicitly.
    pub fn resolve_origin_initiator(&self, snap: &TaskSnapshot) -> String {
        self.try_resolve_origin_initiator(snap).unwrap_or_default()
    }

    /// Build layered upward escalation chain strictly from persisted responsibility facts.
    /// Fails explicitly when origin responsibility facts are missing (never fabricates human approval).
    pub fn try_build_escalation_chain(
        &self,
        snap: &TaskSnapshot,
        requested_by: &str,
        kind: &ApprovalKind,
    ) -> Result<(Vec<String>, String, String, bool), KernelError> {
        let origin = self.try_resolve_origin_initiator(snap)?;
        let (chain, current_approver, requires_human) = build_escalation_chain_for_origin(
            requested_by,
            snap.project_id.as_deref(),
            &origin,
            kind,
        );
        Ok((chain, origin, current_approver, requires_human))
    }

    /// Build layered upward escalation chain from requester -> parent layer(s) -> origin initiator -> human.
    pub fn build_escalation_chain(
        &self,
        snap: &TaskSnapshot,
        requested_by: &str,
        kind: &ApprovalKind,
    ) -> (Vec<String>, String, String, bool) {
        match self.try_build_escalation_chain(snap, requested_by, kind) {
            Ok(res) => res,
            Err(_) => (Vec::new(), String::new(), String::new(), false),
        }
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
                        match self.try_build_escalation_chain(snap, requested_by, &kind) {
                            Ok(resolved) => resolved,
                            Err(err) => {
                                ctx.outcome = Some(Err(err));
                                return Ok(Some(EscalationTriageBranch::Rejected));
                            }
                        };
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

    pub(crate) fn waive_failed_depends_on(&self, _task_id: &str, _reason: &str) -> Vec<String> {
        // A correction or approval does not change the upstream task's persisted outcome.
        // Failed dependencies remain attached and are handled by queue admission as failures.
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn non_prefix_escalation_resolves_from_persisted_facts_and_rejects_missing_facts() {
        let dir = std::env::temp_dir().join(format!(
            "ha-escalation-non-prefix-{}",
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
        let ws = rt.create_workspace("esc-proj", ws_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        let base_snap = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Base snapshot template".into(),
                    directive: "test".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // 1) Unpersisted `tkt-ceo-fake` with NO persisted responsibility facts MUST FAIL explicitly
        //    (never guess `global:ceo` from `tkt-ceo-` prefix and never fabricate human approval!).
        let mut orphan_snap = base_snap.clone();
        orphan_snap.task_id = "task-orphan-prefix".into();
        orphan_snap.ticket_id = Some("tkt-ceo-fake-9999".into());
        orphan_snap.creator_id = Some("user".into());
        orphan_snap.manager_id = None;
        orphan_snap.agent_key = None;
        orphan_snap.current_owner = None;
        let err = rt
            .try_resolve_origin_initiator(&orphan_snap)
            .expect_err("unpersisted tkt-ceo- prefix must NOT guess global:ceo");
        assert!(err.to_string().contains("缺少持久化责任归属事实"), "{err}");
        assert!(
            rt.try_build_escalation_chain(&orphan_snap, &explicit_key, &ApprovalKind::Feedback)
                .is_err(),
            "missing responsibility facts must fail escalation explicitly without fabricating human approval"
        );

        // 2) Persisted Ticket with non-`tkt-ceo-` ID (`tkt-custom-0001`) whose `from_agent_key` is
        //    `global:ceo` MUST resolve to `global:ceo` from persisted facts!
        let tickets_path = dir.join("tickets.jsonl");
        let mut tkt_ceo_data = BTreeMap::new();
        tkt_ceo_data.insert("ticketId".into(), json!("tkt-custom-0001"));
        tkt_ceo_data.insert("projectId".into(), json!(proj_id));
        tkt_ceo_data.insert("kind".into(), json!("simple"));
        tkt_ceo_data.insert("title".into(), json!("CEO non-prefix ticket"));
        tkt_ceo_data.insert("description".into(), json!("desc"));
        tkt_ceo_data.insert("status".into(), json!("open"));
        tkt_ceo_data.insert("fromAgentKey".into(), json!(DEFAULT_CEO_AGENT_KEY));
        tkt_ceo_data.insert("assigneeAgentKey".into(), json!(explicit_key));
        tkt_ceo_data.insert("createdAt".into(), json!("2026-12-13T00:00:00Z"));
        tkt_ceo_data.insert("updatedAt".into(), json!("2026-12-13T00:00:00Z"));
        rt.store
            .append(&tickets_path, "ticket.created", tkt_ceo_data)
            .unwrap();

        let mut snap_custom_ceo = base_snap.clone();
        snap_custom_ceo.task_id = "task-custom-ceo".into();
        snap_custom_ceo.ticket_id = Some("tkt-custom-0001".into());
        assert_eq!(
            rt.try_resolve_origin_initiator(&snap_custom_ceo).unwrap(),
            DEFAULT_CEO_AGENT_KEY
        );

        // 3) Persisted Ticket with `tkt-ceo-` prefix whose persisted `from_agent_key` is `alpha:explicit`
        //    MUST resolve to `alpha:explicit` (never overridden by prefix guessing!).
        let mut tkt_alpha_data = BTreeMap::new();
        tkt_alpha_data.insert("ticketId".into(), json!("tkt-ceo-override-0002"));
        tkt_alpha_data.insert("projectId".into(), json!(proj_id));
        tkt_alpha_data.insert("kind".into(), json!("simple"));
        tkt_alpha_data.insert("title".into(), json!("Alpha ticket with misleading prefix"));
        tkt_alpha_data.insert("description".into(), json!("desc"));
        tkt_alpha_data.insert("status".into(), json!("open"));
        tkt_alpha_data.insert("fromAgentKey".into(), json!("alpha:explicit"));
        tkt_alpha_data.insert("assigneeAgentKey".into(), json!(explicit_key));
        tkt_alpha_data.insert("createdAt".into(), json!("2026-12-13T00:00:00Z"));
        tkt_alpha_data.insert("updatedAt".into(), json!("2026-12-13T00:00:00Z"));
        rt.store
            .append(&tickets_path, "ticket.created", tkt_alpha_data)
            .unwrap();

        let mut snap_misleading = base_snap;
        snap_misleading.task_id = "task-misleading-prefix".into();
        snap_misleading.ticket_id = Some("tkt-ceo-override-0002".into());
        assert_eq!(
            rt.try_resolve_origin_initiator(&snap_misleading).unwrap(),
            "alpha:explicit"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
