use super::*;
pub(crate) use ha_operators::escalation_op::normalize_manager_approver;
use std::sync::Arc;

/// Inputs for escalating a blocked task with explicit options.
pub struct EscalateBlockedOptionsInput<'a> {
    pub task_id: &'a str,
    pub kind: ApprovalKind,
    pub reason: &'a str,
    pub options: &'a [String],
    pub requested_by: &'a str,
    pub multi_select: bool,
    pub capability: Option<ha_types::BlockedCapability>,
}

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
            let st = self.read_scheduler();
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
    pub fn resolve_ticket_issuer(&self, snap: &TaskSnapshot) -> Result<String, KernelError> {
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
            let st = self.read_scheduler();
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
        let caller_proj = snap
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && !ha_types::is_global_project(p))
            .or_else(|| {
                snap.agent_key
                    .as_deref()
                    .map(ha_types::project_id_from_agent_key)
                    .filter(|p| !p.is_empty() && !ha_types::is_global_project(p))
            });
        if let Some(proj) = caller_proj {
            if !fast.is_empty()
                && !ha_types::is_ceo_agent(&fast)
                && ha_types::canonical_project_id(ha_types::project_id_from_agent_key(&fast))
                    == ha_types::canonical_project_id(proj)
            {
                return Ok(fast);
            }
            return Ok(ha_types::default_explicit_agent_for_project(proj));
        }
        if !fast.is_empty() {
            Ok(fast)
        } else {
            self.try_resolve_origin_initiator(snap)
        }
    }

    /// Pure in-state variant of `try_resolve_origin_initiator` that walks `parent_ticket_id`
    /// and `parent_task_id` without acquiring `self.state` or reloading `tickets.jsonl`.
    pub(crate) fn try_resolve_origin_initiator_in_state(
        tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
        tickets_by_id: &std::collections::HashMap<&str, &ha_types::TicketRecord>,
        snap: &TaskSnapshot,
    ) -> Result<String, KernelError> {
        let root_ticket_issuer: Option<String> = snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|start_tkt_id| {
                let mut cur_id = start_tkt_id;
                let mut root_from: Option<String> = None;
                let mut seen = HashSet::new();
                while seen.insert(cur_id.to_string()) {
                    if let Some(rec) = tickets_by_id.get(cur_id) {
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

        let root_task: &TaskSnapshot = ha_types::task_ancestry_root_ref(tasks, snap, 32);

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

    /// Walk up the persisted Ticket lineage (`ticket_id` -> `parent_ticket_id` -> root `from_agent_key`)
    /// and `parent_task_id` chain, then resolve the root initiator strictly via
    /// `ORIGIN_INITIATOR_RESOLUTION_TABLE` (`appsdk_table_engine`). Returns `Err` when persisted
    /// responsibility facts are missing; never guesses from `tkt-ceo-` prefixes and never fabricates
    /// human approval.
    pub fn try_resolve_origin_initiator(&self, snap: &TaskSnapshot) -> Result<String, KernelError> {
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
        let st = self.read_scheduler();
        Self::try_resolve_origin_initiator_in_state(&st.tasks, &tickets_by_id, snap)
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
        self.escalate_task_blocked_with_options_ex(EscalateBlockedOptionsInput {
            task_id: task_id,
            kind: kind,
            reason: reason,
            options: options,
            requested_by: requested_by,
            multi_select: false,
            capability: None,
        })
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
            (ApprovalKind::Feedback, reason, options),
            requested_by,
            (false, None, true),
        )
    }

    pub fn escalate_task_blocked_with_options_ex(
        self: &Arc<Self>,
        input: EscalateBlockedOptionsInput<'_>,
    ) -> Result<ProjectedTask, KernelError> {
        let EscalateBlockedOptionsInput {
            task_id,
            kind,
            reason,
            options,
            requested_by,
            multi_select,
            capability,
        } = input;
        self.escalate_task_blocked_internal(
            task_id,
            (kind, reason, options),
            requested_by,
            (multi_select, capability, false),
        )
    }

    /// Single escalation body adjudicated by `S6_ESCALATION_TRIAGE` (`subjects::s6_escalation_intake`)
    /// and persisted to the task journal while parking any active turn.
    fn escalate_task_blocked_internal(
        self: &Arc<Self>,
        task_id: &str,
        (kind, reason, options): (ApprovalKind, &str, &[String]),
        requested_by: &str,
        (multi_select, capability, agent_only): (
            bool,
            Option<ha_types::BlockedCapability>,
            bool,
        ),
    ) -> Result<ProjectedTask, KernelError> {
        let Some(snap) = self.read_scheduler().tasks.get(task_id).cloned() else {
            return Err(KernelError::UnknownTask(task_id.to_string()));
        };
        let admitted = self.admit_escalation_triage(
            &snap,
            kind,
            (reason, options, requested_by),
            (multi_select, agent_only),
            capability,
        )?;

        let mut m = BTreeMap::new();
        m.insert(
            "reason".into(),
            Value::String(admitted.approval().reason.clone()),
        );
        m.insert(
            "question".into(),
            Value::String(admitted.approval().reason.clone()),
        );
        m.insert(
            "askedBy".into(),
            Value::String(admitted.approval().requested_by.clone()),
        );
        m.insert(
            "proxyAgent".into(),
            Value::String(admitted.current_approver().to_string()),
        );
        if admitted.multi_select() {
            m.insert("multiSelect".into(), Value::Bool(true));
        }
        if !admitted.normalized_options().is_empty() {
            let opt_vals: Vec<Value> = admitted
                .normalized_options()
                .iter()
                .map(|s| json!({ "label": s }))
                .collect();
            if !opt_vals.is_empty() {
                m.insert("options".into(), Value::Array(opt_vals));
            }
        }
        if let Ok(v) = serde_json::to_value(admitted.approval()) {
            m.insert("approval".into(), v);
        }
        self.store
            .append(&self.store.journal_path(task_id), admitted.event_kind(), m)?;

        let tx_opt = {
            let mut st = self.write_scheduler();
            st.active.remove(task_id);
            st.queue.retain(|id| id != task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = tx_opt {
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
        }

        let opts_suffix = if !admitted.normalized_options().is_empty() {
            format!("\n可选操作：{}", admitted.normalized_options().join(" / "))
        } else {
            String::new()
        };
        let requester_label = ha_types::display_name_for_agent_key(&admitted.approval().requested_by);
        let approver_label = if admitted.current_approver() == "human" {
            "人类用户".to_string()
        } else {
            ha_types::display_name_for_agent_key(admitted.current_approver())
        };
        let notice = ha_operators::escalation_op::format_approval_notice(
            admitted.requires_human(),
            &admitted.approval().kind,
            &requester_label,
            &approver_label,
            &snap.title,
            task_id,
            &admitted.approval().reason,
            &opts_suffix,
        );
        let has_live_implicit_parent = agent_only
            && snap.subagent_role.is_some()
            && snap.parent_task_id.as_deref().is_some_and(|pid| {
                let st = self.read_scheduler();
                st.tasks.get(pid).is_some_and(|p| {
                    !p.archived
                        && !p.status.is_terminal()
                        && Self::effective_task_status_in_state(&st, p) != TaskStatus::Blocked
                        && p.agent_key
                            .as_deref()
                            .is_some_and(ha_operators::fsm::is_implicit_agent_key)
                })
            });
        let mut outcome_override: Option<Result<ProjectedTask, KernelError>> = None;
        if admitted.notify_internal_approver() {
            if has_live_implicit_parent {
                // The live implicit parent adjudicates this child ask directly. Keep the durable
                // Approval inbox item visible to the explicit owner, but do not wake/queue a
                // duplicate Task item on the single-slot explicit session.
                if let Err(err) = self.enqueue_approval_triage_inbox(
                    &snap,
                    admitted.current_approver(),
                    &admitted.approval().requested_by,
                    &admitted.approval().reason,
                ) {
                    eprintln!("[ha-runtime][escalation] enqueue_approval_triage_inbox failed for {task_id}: {err}");
                }
            } else {
                if let Err(err) = self.send_agent_comm(
                    &admitted.approval().requested_by,
                    admitted.current_approver(),
                    "下游请示待显式自主裁决",
                    &notice,
                ) {
                    eprintln!("[ha-runtime][escalation] send_agent_comm failed for {task_id}: {err}");
                }
                if let Err(err) = self.wake_manager_for_approval_triage(
                    &snap,
                    &admitted.approval().approval_id,
                    admitted.current_approver(),
                    &admitted.approval().requested_by,
                    &admitted.approval().reason,
                    &opts_suffix,
                ) {
                    outcome_override = Some(Err(err));
                }
            }
        }
        if admitted.notify_human_permission_owner() {
            if let Err(err) = self.send_agent_comm(
                &admitted.approval().requested_by,
                admitted.current_approver(),
                "任务受阻交回待确认",
                &notice,
            ) {
                eprintln!("[ha-runtime][escalation] send_agent_comm failed for {task_id}: {err}");
            }
        }
        if admitted.requires_human() {
            self.append_human_ask_chat_deduped(
                task_id,
                &snap,
                admitted.approval(),
                admitted.normalized_options(),
            );
        }
        self.broadcast_update(
            "task.escalation",
            json!({
                "taskId": task_id,
                "originInitiator": admitted.origin_initiator(),
                "currentApprover": admitted.current_approver(),
                "approval": admitted.approval(),
            }),
        );
        if let Some(res) = outcome_override {
            return res;
        }
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    fn append_human_ask_chat_deduped(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        approval: &ha_types::PendingApproval,
        options: &[String],
    ) {
        let target_agent = snap
            .agent_key
            .as_deref()
            .filter(|k| !ha_operators::runtime_wire_op::is_empty_or_human_principal_key(k))
            .or_else(|| {
                (!ha_operators::runtime_wire_op::is_empty_or_human_principal_key(
                    &approval.requested_by,
                ))
                .then_some(approval.requested_by.as_str())
            })
            .unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let delivery_event_id = format!("ask_user:{}:{}", task_id, approval.approval_id);
        let sid = self.resolve_task_session_id(Some(task_id));
        let recent = self.read_chat_history_for_session(Some(target_agent), sid.as_deref());
        let question = approval.reason.trim();
        let already = recent.iter().rev().take(12).any(|m| {
            m.data.get("deliveryEventId").and_then(Value::as_str)
                == Some(delivery_event_id.as_str())
                || (m.data.get("role").and_then(Value::as_str) == Some("assistant")
                    && m.data.get("taskId").and_then(Value::as_str) == Some(task_id)
                    && m.data
                        .get("content")
                        .and_then(Value::as_str)
                        .is_some_and(|c| !question.is_empty() && c.contains(question)))
        });
        if already {
            return;
        }
        let mut msg = format!("需要你确认：{question}");
        if !options.is_empty() {
            msg.push_str(&format!("\n选项：{}", options.join(" / ")));
        }
        if let Err(err) = self.append_chat_with_delivery_id_and_provider_in_session(
            crate::projection::ChatAppendInSession {
                role: "assistant",
                content: &msg,
                agent_key: Some(target_agent),
                task_id: Some(task_id),
                images: &[],
                delivery_event_id: Some(&delivery_event_id),
                provider_id: None,
                session_id: sid.as_deref(),
            },
        ) {
            eprintln!("[ha-runtime][escalation] append_human_ask_chat failed for {task_id}: {err}");
        }
    }

    fn enqueue_approval_triage_inbox(
        &self,
        snap: &TaskSnapshot,
        manager_key: &str,
        requested_by: &str,
        reason: &str,
    ) -> Result<Option<(String, Option<String>)>, KernelError> {
        let effective_manager_key =
            normalize_manager_approver(manager_key, snap.project_id.as_deref());
        if effective_manager_key == "human" {
            return Ok(None);
        }
        let target_tag = format!("[{}]", snap.task_id);
        let already_adjudicating = {
            let st = self.read_scheduler();
            st.tasks.values().any(|t| {
                t.task_id != snap.task_id
                    && ha_operators::task_ops::is_task_active_or_scheduled(t)
                    && t.title.contains(&target_tag)
            })
        };
        if already_adjudicating {
            return Ok(None);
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
        Ok(Some((effective_manager_key, target_proj)))
    }

    pub(crate) fn wake_manager_for_approval_triage(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        approval_id: &str,
        manager_key: &str,
        requested_by: &str,
        reason: &str,
        opts_suffix: &str,
    ) -> Result<(), KernelError> {
        let sandbox_mode = self.read_config().sandbox_mode;
        let mode_policy = ha_operators::fsm::lookup_sandbox_mode_policy(sandbox_mode);
        let mode_hint = ha_operators::escalation_op::lookup_sandbox_triage_mode_hint(
            mode_policy.explicit_auto_approves_necessary_ops,
            mode_policy.non_critical_paths_writable,
        );
        let directive = format!(
            "[下游请示 · 显式 Manager 自主裁决]\n下游 `{requested_by}` 对任务「{}」（`{}`）发起请示/审批：\n{reason}{opts_suffix}\n\n{mode_hint}\n\n可执行工具：\n- 批准并继续：`escalate.op(action=\"approve\", taskId=\"{}\", note=\"...\", grantWriteScope=[\"可选新增写域路径\"])`\n- 拒绝并关闭：`escalate.op(action=\"reject\", taskId=\"{}\", note=\"...\")`\n- 确实超权需人类拍板：`escalate.op(action=\"escalate\", taskId=\"{}\", note=\"...\")`",
            snap.title, snap.task_id, snap.task_id, snap.task_id, snap.task_id
        );

        let Some((effective_manager_key, target_proj)) =
            self.enqueue_approval_triage_inbox(snap, manager_key, requested_by, reason)?
        else {
            return Ok(());
        };
        let delivery_event_id = format!("approval_triage:{}:{}", snap.task_id, approval_id);
        // The durable P0 Approval inbox item is already enqueued above; do not park a duplicate
        // P1 Task inbox item when the target explicit session is waiting on human approval.
        if self.wake_idle_ticket_holder_for_delivery_ex_preferred(
            &effective_manager_key,
            target_proj.as_deref(),
            &format!("approval_triage:{}", snap.task_id),
            &directive,
            Some(&delivery_event_id),
            false,
            snap.origin_task_id.as_deref(),
        ) {
            self.drain_queue();
        }
        Ok(())
    }
}


impl KernelRuntime {
    fn admit_escalation_triage(
        &self,
        snap: &ha_types::TaskSnapshot,
        kind: ha_types::ApprovalKind,
        (reason, options, requested_by): (&str, &[String], &str),
        (multi_select, agent_only): (bool, bool),
        capability: Option<ha_types::BlockedCapability>,
    ) -> Result<ha_types::AdmittedEscalationTriage, ha_types::KernelError> {
        use ha_operators::subjects::s6_escalation_intake::{
            s6_escalation_triage, EscalationChainFacts, EscalationTriageContext,
            EscalationTriageRequest,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let resolved_chain = self
            .try_build_escalation_chain(snap, requested_by, &kind)
            .map(|(chain, origin_initiator, raw_approver, _)| EscalationChainFacts {
                chain,
                origin_initiator,
                raw_approver,
            })
            .map_err(|e| e.to_string());
        let approval_id = format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let created_at = chrono::Utc::now().to_rfc3339();
        let ctx = EscalationTriageContext {
            task: snap,
            resolved_chain,
            approval_id: &approval_id,
            created_at: &created_at,
        };
        let res = s6_escalation_triage()
            .run(
                &ctx,
                EscalationTriageRequest {
                    kind,
                    reason,
                    options,
                    requested_by,
                    multi_select,
                    capability,
                    agent_only,
                },
            )
            .map_err(ha_types::KernelError::Invalid);
        res
    }
}
