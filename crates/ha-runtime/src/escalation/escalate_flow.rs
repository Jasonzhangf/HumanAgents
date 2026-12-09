use crate::CreateTrustLevel;
use super::*;

/// Normalizes any internal approver/initiator candidate to a real Manager agent (`<projectId>:explicit`
/// or `global:ceo`). Synthetic actors (`auto-dispatch`, `framework-monitor`, `user`) and non-manager
/// roles (`:implicit`, `:reviewer`, `:planner`, `:worker`, `:auditor`, `:memory`, `:patrol`) NEVER
/// hold approval tools and would otherwise silently drop escalation wakeups into a black hole.
pub(crate) fn normalize_manager_approver(candidate: &str, project_id: Option<&str>) -> String {
    let c = candidate.trim();
    if c == "human" {
        return "human".to_string();
    }
    if c.contains(':') && !c.starts_with("framework-") {
        let role = ha_types::ConsoleAgentRole::from_agent_key(c);
        if matches!(
            role,
            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
        ) {
            return c.to_string();
        }
        let pid = ha_types::project_id_from_agent_key(c);
        if !pid.is_empty() && !ha_types::is_global_project(pid) {
            return default_explicit_agent_for_project(pid);
        }
    }
    if let Some(pid) = project_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && !ha_types::is_global_project(p))
    {
        return default_explicit_agent_for_project(pid);
    }
    DEFAULT_CEO_AGENT_KEY.to_string()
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
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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

    /// Resolve the SOLE legal target for an Implicit Agent's `ask.agent` call:
    /// the immediate upstream agent that dispatched/issued this ticket or task (never `user`).
    pub fn resolve_ticket_issuer(&self, snap: &TaskSnapshot) -> String {
        if let Some(tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            if let Some(rec) = tickets.iter().find(|t| t.ticket_id == tkt_id) {
                let from = rec.from_agent_key.trim();
                if !from.is_empty() && from != "user" {
                    return from.to_string();
                }
            }
        }
        if let Some(parent_id) = snap.parent_task_id.as_deref() {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(parent) = st.tasks.get(parent_id) {
                if let Some(ak) = parent
                    .agent_key
                    .as_deref()
                    .or(parent.current_owner.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "user")
                {
                    return ak.to_string();
                }
            }
        }
        if let Some(creator) = snap
            .creator_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "user")
        {
            return creator.to_string();
        }
        self.resolve_origin_initiator(snap)
    }

    /// Walk up the Ticket lineage (`ticket_id` -> `parent_ticket_id` -> root `from_agent_key`)
    /// and `parent_task_id` chain to find the true root user-facing Explicit/CEO Agent:
    /// - If the ticket originated from CEO (`gp-mvp:ceo`), ALL user interaction & approval routes to CEO.
    /// - If the ticket originated from a project's Explicit Agent, ALL user interaction routes to that Explicit Agent.
    /// - Non-explicit agents (`:implicit` / `:memory`) NEVER interact directly with the user.
    pub fn resolve_origin_initiator(&self, snap: &TaskSnapshot) -> String {
        let normalize_to_explicit = |agent: &str| -> String {
            let trimmed = agent.trim();
            if trimmed.is_empty() || trimmed == "user" {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
            if ha_types::is_ceo_agent(trimmed) {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
            match ha_types::ConsoleAgentRole::from_agent_key(trimmed) {
                ha_types::ConsoleAgentRole::Ceo => DEFAULT_CEO_AGENT_KEY.to_string(),
                ha_types::ConsoleAgentRole::Explicit
                | ha_types::ConsoleAgentRole::Patrol
                | ha_types::ConsoleAgentRole::Auditor => trimmed.to_string(),
                ha_types::ConsoleAgentRole::Implicit | ha_types::ConsoleAgentRole::Memory => {
                    let pid = ha_types::project_id_from_agent_key(trimmed);
                    if pid.is_empty() || is_global_project(pid) {
                        DEFAULT_CEO_AGENT_KEY.to_string()
                    } else {
                        default_explicit_agent_for_project(pid)
                    }
                }
            }
        };

        // 1) First check hierarchical Ticket lineage (works seamlessly across cross-project boundaries!)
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
                    return normalize_to_explicit(from_k);
                }
            }
            if start_tkt_id.starts_with("tkt-ceo-") {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
        }

        // 2) Fallback: walk `parent_task_id` chain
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

    /// Escalate a blocked or waiting task up the initiation chain so the initiator & human can see and act on it.
    pub fn escalate_task_blocked(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        requested_by: &str,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_with_options(task_id, kind, reason, &[], requested_by)
    }

    /// Escalate a blocked or waiting task with optional clickable user-choice options (for `ask.user`).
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

    /// Escalate a blocked task together with the structured capability the sandbox guard refused.
    ///
    /// A capability request (`BlockedCapability::BulkDelete`) is human-only: no agent-layer
    /// `approval.approve` can grant it, so routing it to the Manager produces exactly the
    /// "approve → retry → re-block" loop this exists to remove. The request therefore goes
    /// straight to the human layer. The capability comes from the guard's own
    /// `ToolSemantic::blocked_capability` field, never from re-parsing refusal prose, so an agent
    /// cannot fabricate it — and even a fabricated capability could only route a request to the
    /// human sooner, never grant a deletion (`approval.approve` grants nothing here).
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

    /// Strictly Agent-to-Agent escalation used by `ask.agent`: NEVER sets `requires_human = true`,
    /// NEVER emits `task.waiting` on `"user"`, and always routes upward to the next authoritative
    /// Agent (`global:ceo` for Explicit; `<project>:explicit` for Implicit/subagents).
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

    /// Single escalation body: the one place that decides approver routing and emits the
    /// `task.blocked` / `task.waiting` event with its pending approval.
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
        let snap = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;

        let my_role = ha_types::ConsoleAgentRole::from_agent_key(requested_by);
        // Single authoritative FSM gate (`TaskOp::AskUser` / `TaskOp::AskAgent`):
        // rejects escalation on archived/closed/terminal tasks and enforces role boundaries.
        if capability.is_none() {
            let ask_op = if agent_only {
                ha_operators::fsm::TaskOp::AskAgent
            } else if matches!(
                my_role,
                ha_types::ConsoleAgentRole::Explicit
                    | ha_types::ConsoleAgentRole::Ceo
                    | ha_types::ConsoleAgentRole::Auditor
            ) {
                ha_operators::fsm::TaskOp::AskUser
            } else {
                ha_operators::fsm::TaskOp::AskAgent
            };
            if let Err(reason) = ha_operators::fsm::evaluate_task_transition(
                &snap,
                ask_op,
                &ha_operators::fsm::TaskOpContext {
                    caller_role: Some(my_role),
                    ..Default::default()
                },
            ) {
                return Err(KernelError::Invalid(reason));
            }
        }
        // Do NOT block a new task's escalation just because another (possibly stale/expired)
        // task in the same lineage still holds a pending approval. Each task escalates cleanly
        // to its own authoritative approver without deadlocking sibling/new tasks.

        let (chain, origin_initiator, raw_approver, _raw_requires_human) =
            self.build_escalation_chain(&snap, requested_by, &kind);
        // Hard Invariant: ONLY Explicit Agent or CEO (via `ask.user`, never `ask.agent`) may wait on the human user.
        let requester_is_user_facing = !agent_only
            && matches!(
                my_role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            );
        let (current_approver, requires_human) = if agent_only {
            let candidate_next = if raw_approver == requested_by || raw_approver == "human" {
                if my_role == ha_types::ConsoleAgentRole::Explicit {
                    ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                } else {
                    ha_types::sibling_agent_key(
                        requested_by,
                        ha_types::ConsoleAgentRole::Explicit,
                    )
                }
            } else {
                raw_approver
            };
            let mut next_agent =
                normalize_manager_approver(&candidate_next, snap.project_id.as_deref());
            if next_agent == requested_by {
                next_agent = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
            }
            (next_agent, false)
        } else {
            match capability {
                // Deliberate, single exception to the invariant: a human-only capability has no
                // agent-layer granter, so the human layer IS the authoritative approver.
                Some(_) => ("human".to_string(), true),
                None => {
                    // When an Explicit Agent or CEO explicitly calls `ask.user` (`!agent_only`),
                    // they have already diagnosed that human input / unblocking is required:
                    // route directly to `"human"` regardless of whether the task originated from
                    // a CEO Ticket or direct user chat.
                    if requester_is_user_facing {
                        ("human".to_string(), true)
                    } else {
                        let mut mgr = normalize_manager_approver(
                            &raw_approver,
                            snap.project_id.as_deref(),
                        );
                        if mgr == requested_by {
                            mgr = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
                        }
                        (mgr, false)
                    }
                }
            }
        };

        let approval = PendingApproval {
            approval_id: format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            kind: kind.clone(),
            reason: reason.to_string(),
            requested_by: requested_by.to_string(),
            origin_initiator: origin_initiator.clone(),
            current_approver: current_approver.clone(),
            escalation_chain: chain,
            requires_human,
            blocked_capability: capability,
            created_at: chrono::Utc::now().to_rfc3339(),
        };

        let normalized_options = normalize_approval_options(&kind, options);

        let mut m = BTreeMap::new();
        m.insert("reason".into(), Value::String(reason.to_string()));
        m.insert("question".into(), Value::String(reason.to_string()));
        m.insert("askedBy".into(), Value::String(requested_by.to_string()));
        m.insert("proxyAgent".into(), Value::String(current_approver.clone()));
        if multi_select {
            m.insert("multiSelect".into(), Value::Bool(true));
        }
        if !normalized_options.is_empty() {
            let opt_vals: Vec<Value> = normalized_options
                .iter()
                .map(|s| json!({ "label": s }))
                .collect();
            if !opt_vals.is_empty() {
                m.insert("options".into(), Value::Array(opt_vals));
            }
        }
        if let Ok(v) = serde_json::to_value(&approval) {
            m.insert("approval".into(), v);
        }

        let event_kind = if !requires_human {
            "task.blocked"
        } else {
            match kind {
                ApprovalKind::Permission => "task.blocked",
                ApprovalKind::Feedback => "task.waiting",
            }
        };
        self.store
            .append(&self.store.journal_path(task_id), event_kind, m)?;

        let tx_opt = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(task_id);
            st.queue.retain(|id| id != task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send(true);
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(task_id.to_string(), rebuilt);
        }

        let opts_suffix = if !normalized_options.is_empty() {
            format!("\n可选操作：{}", normalized_options.join(" / "))
        } else {
            String::new()
        };
        let requester_label = ha_types::display_name_for_agent_key(requested_by);
        let approver_label = if current_approver == "human" {
            "人类用户".to_string()
        } else {
            ha_types::display_name_for_agent_key(&current_approver)
        };
        let notice = if !requires_human {
            match kind {
                ApprovalKind::Permission => format!(
                    "[Agent 内部权限申请 · 非人工] {requester_label} → {approver_label}：任务「{}」({task_id}) 请求授权：{reason}{opts_suffix}",
                    snap.title
                ),
                ApprovalKind::Feedback => format!(
                    "[Agent 内部裁决 · 非人工] {requester_label} → {approver_label}：任务「{}」({task_id}) 请求确认：{reason}{opts_suffix}",
                    snap.title
                ),
            }
        } else {
            match kind {
                ApprovalKind::Permission => format!(
                    "[需人类审批] {requester_label} → {approver_label}：任务「{}」({task_id}) 权限受阻待审批：{reason}{opts_suffix}",
                    snap.title
                ),
                ApprovalKind::Feedback => format!(
                    "[需人类确认] {requester_label} → {approver_label}：任务「{}」({task_id}) 等待确认：{reason}{opts_suffix}",
                    snap.title
                ),
            }
        };
        if !requires_human {
            // Explicit-First Triage: route strictly to Explicit/CEO inbox & wakeup task —
            // never dump internal routing chatter into the human chat stream.
            // Note: when requires_human == true, the live task card (pendingAsk/pendingApproval)
            // and Approval Inbox are the single source of truth; do NOT duplicate stale
            // "等待确认/验收" plain-text bubbles into chat that persist after the task closes.
            let _ = self.send_agent_comm(
                requested_by,
                &current_approver,
                "下游请示待显式自主裁决",
                &notice,
            );
            self.wake_manager_for_approval_triage(
                &snap,
                &current_approver,
                requested_by,
                reason,
                &opts_suffix,
            );
        }
        if requires_human && kind == ApprovalKind::Permission && current_approver != "human" {
            let _ = self.send_agent_comm(
                requested_by,
                &current_approver,
                "任务受阻交回待确认",
                &notice,
            );
        }
        self.broadcast_update(
            "task.escalation",
            json!({
                "taskId": task_id,
                "originInitiator": origin_initiator,
                "currentApprover": current_approver,
                "approval": approval,
            }),
        );
        Ok(self.get_task(task_id).unwrap())
    }

    /// Wake the Explicit Agent / CEO (`manager_key`) by spawning a dedicated, trackable
    /// adjudication task (deduped strictly by `[snap.task_id]`) so downstream `permission.request`
    /// and `ask.agent` escalations are NEVER silently dropped or swallowed inside another task's journal.
    pub(crate) fn wake_manager_for_approval_triage(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        manager_key: &str,
        requested_by: &str,
        reason: &str,
        opts_suffix: &str,
    ) {
        let is_turbo = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.sandbox_mode == ha_types::SandboxMode::Turbo
        };
        let mode_hint = if is_turbo {
            "自主裁决铁律（不等、不问、裁后知会用户）：\n1. 所有只读事项一律不问，直接放行；\n2. 所有代码编写、编辑与项目内工程动作（编辑、构建、测试、git commit/push/PR、关闭任务与工单、清理自有已合并 worktree）一律不问用户：请直接核查是否符合项目架构与整体设计目标——符合则立刻 `approval.approve` 批准推进，不符合则立刻 `approval.reject` 拒绝打回整改；\n3. 裁决完成后直接落地并关闭本裁决任务（必要时带 `preserveTicket=true`），随后由 CEO 简洁知会用户裁决进度（用户如需调整会再回复纠偏），严禁停下来等用户确认；\n4. 仅当涉及非常危险、会产生严重不可逆后果且你无法承担后果的操作（如危及宿主机系统的批量/递归删除、危险系统目录操作或真实生产高危变更）时，才调用 `approval.escalate` 上报人类审批（注意：`approval.approve` 不会授予批量/递归删除能力）。"
        } else {
            "自主裁决铁律（不等、不问、裁后知会用户）：所有只读事项一律不问；代码编辑与项目内工程事项按是否符合架构与整体设计目标直接自主批准（`approval.approve`）或拒绝（`approval.reject`），做完后知会用户进度；仅当涉及非常危险、会产生严重不可逆后果（如批量/递归删除或系统级高危破坏）且你无法承担后果时，才调用 `approval.escalate` 交给人类。"
        };
        let directive = format!(
            "[下游请示 · 显式 Manager 自主裁决]\n下游 `{requested_by}` 对任务「{}」（`{}`）发起请示/审批：\n{reason}{opts_suffix}\n\n{mode_hint}\n\n可执行工具：\n- 批准并继续：`approval.approve(taskId=\"{}\", note=\"...\")`\n- 拒绝并关闭：`approval.reject(taskId=\"{}\", note=\"...\")`\n- 确实超权需人类拍板：`approval.escalate(taskId=\"{}\", note=\"...\")`",
            snap.title, snap.task_id, snap.task_id, snap.task_id, snap.task_id
        );

        let effective_manager_key =
            normalize_manager_approver(manager_key, snap.project_id.as_deref());
        if effective_manager_key == "human" {
            return;
        }
        let target_tag = format!("[{}]", snap.task_id);
        let already_adjudicating = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
            return;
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
        // Always enqueue into the manager's dedicated high-priority `Approval` (`P0`) inbox category.
        if let Err(e) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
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
        }) {
            eprintln!(
                "[ha-runtime] wake_manager_for_approval_triage inbox enqueue failed for {} manager={}: {e}",
                snap.task_id, effective_manager_key
            );
            return;
        }
        // Avoid unbounded concurrent adjudication task creation: if the manager already has a live
        // running/queued task in memory, let it pick up this P0 approval from its Priority Inbox
        // without spawning another concurrent `create_task`.
        let manager_busy = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks.values().any(|t| {
                !t.archived
                    && t.task_id != snap.task_id
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.agent_key.as_deref() == Some(effective_manager_key.as_str())
                    && matches!(
                        Self::effective_task_status_in_state(&st, t),
                        TaskStatus::Running | TaskStatus::Queued
                    )
            })
        };
        if manager_busy {
            return;
        }
        let target_cwd = target_proj
            .as_deref()
            .and_then(|pid| self.find_project_cwd(pid))
            .or_else(|| snap.workspace_cwd.clone());
        // Never bind the underlying business `ticket_id` to an adjudication task, so the
        // manager can autonomously adjudicate and close this task without mutating the business Ticket.
        let _ = self.create_task(
            crate::TaskCreateInput {
                title: format!("自主裁决请示 [{}]：{}", snap.task_id, snap.title),
                directive,
                workspace_cwd: target_cwd,
                project_id: target_proj,
                agent_key: Some(effective_manager_key),
                creator_id: Some(requested_by.to_string()),
                provider_id: None,
                parent_task_id: None,
                subagent_role: None,
                write_scope: Vec::new(),
                depends_on: Vec::new(),
                ticket_id: None,
                images: Vec::new(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        );
    }

    /// Prunes any `depends_on` entries whose upstream task is already `Failed` or `Stopped`
    /// once a human or authorized approver explicitly approves/continues or steers the task.
    /// Without this waiver, `drain_queue()` would immediately re-escalate the task back to
    /// `Waiting` on the same millisecond.
    pub(crate) fn waive_failed_depends_on(&self, task_id: &str, reason: &str) -> Vec<String> {
        let (failed_deps, remaining_deps) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
                    .map(|d| matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped))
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
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(task_id.to_string(), rebuilt);
        }
        failed_deps
    }
}
