use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    default_explicit_agent_for_project, project_id_from_agent_key, ConsoleAgentRole, KernelError,
    TaskStage, TicketRecord, TicketStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

impl KernelRuntime {
    pub(crate) fn tickets_journal_path(&self) -> PathBuf {
        self.config.data_root.join("tickets.jsonl")
    }

    pub fn list_structured_tickets(&self, project_id: Option<&str>) -> Vec<TicketRecord> {
        let entries = self.store.replay(&self.tickets_journal_path());
        let mut by_id: HashMap<String, TicketRecord> = HashMap::new();
        for e in entries {
            let d = &e.data;
            let str_f = |k: &str| d.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
            match e.kind.as_str() {
                "ticket.created" => {
                    let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
                    if let Ok(rec) = serde_json::from_value::<TicketRecord>(obj) {
                        by_id.insert(rec.ticket_id.clone(), rec);
                    }
                }
                "ticket.updated" => {
                    if let Some(tid) = str_f("ticketId") {
                        if let Some(rec) = by_id.get_mut(&tid) {
                            if let Some(st) = d
                                .get("status")
                                .and_then(|v| serde_json::from_value::<TicketStatus>(v.clone()).ok())
                            {
                                rec.status = st;
                            }
                            if let Some(lt) = str_f("linkedTaskId") {
                                rec.linked_task_id = Some(lt);
                            }
                            if let Some(note) = str_f("note") {
                                rec.resolution = Some(note);
                            }
                            rec.updated_at = e.ts;
                        }
                    }
                }
                "ticket.resolved" => {
                    if let Some(tid) = str_f("ticketId") {
                        if let Some(rec) = by_id.get_mut(&tid) {
                            rec.status = TicketStatus::Resolved;
                            if let Some(res) = str_f("summary").or_else(|| str_f("resolution")) {
                                rec.summary = Some(res.clone());
                                rec.resolution = Some(res);
                            }
                            rec.updated_at = e.ts;
                        }
                    }
                }
                "ticket.rejected" => {
                    if let Some(tid) = str_f("ticketId") {
                        if let Some(rec) = by_id.get_mut(&tid) {
                            rec.status = TicketStatus::Rejected;
                            if let Some(res) = str_f("summary")
                                .or_else(|| str_f("reason"))
                                .or_else(|| str_f("resolution"))
                            {
                                rec.summary = Some(res.clone());
                                rec.resolution = Some(res);
                            }
                            rec.updated_at = e.ts;
                        }
                    }
                }
                _ => {}
            }
        }
        let mut out: Vec<TicketRecord> = by_id
            .into_values()
            .filter(|t| project_id.map(|p| t.project_id == p).unwrap_or(true))
            .collect();
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        out
    }

    /// Generates the next monotonically increasing root ticket ID with origin prefix:
    /// - From CEO: `tkt-ceo-0001`, `tkt-ceo-0002`, ...
    /// - From a Project: `tkt-<projectId>-0001`, `tkt-<projectId>-0002`, ...
    /// - From External / Remote: `tkt-ext-0001`, `tkt-ext-0002`, ...
    pub fn next_root_ticket_id(&self, from_agent_key: &str) -> String {
        let origin_seg = if ha_types::is_ceo_agent(from_agent_key) {
            "ceo".to_string()
        } else if from_agent_key.starts_with("ext:")
            || from_agent_key.starts_with("remote:")
            || from_agent_key.eq_ignore_ascii_case("external")
        {
            "ext".to_string()
        } else {
            let proj = project_id_from_agent_key(from_agent_key);
            if proj.is_empty() {
                "ext".to_string()
            } else if ha_types::is_global_project(proj) {
                "ceo".to_string()
            } else {
                proj.to_string()
            }
        };
        let prefix = format!("tkt-{origin_seg}-");
        let existing = self.list_structured_tickets(None);
        let mut max_seq: usize = 0;
        for t in existing {
            if t.parent_ticket_id.is_none() {
                if let Some(rest) = t.ticket_id.strip_prefix(&prefix) {
                    if !rest.contains('.') {
                        if let Ok(n) = rest.parse::<usize>() {
                            if n > max_seq {
                                max_seq = n;
                            }
                        }
                    }
                }
            }
        }
        format!("{prefix}{:04}", max_seq + 1)
    }

    /// Generates the next hierarchical sub-ticket ID (`<parent>.1`, `<parent>.2`, ...)
    /// under an existing parent ticket ID so every sub-agent dispatch follows `ticket.subticket` coding.
    pub fn next_sub_ticket_id(&self, parent_ticket_id: &str) -> String {
        let prefix = format!("{parent_ticket_id}.");
        let existing = self.list_structured_tickets(None);
        let mut max_seq: usize = 0;
        for t in existing {
            if t.parent_ticket_id.as_deref() == Some(parent_ticket_id) {
                if let Some(rest) = t.ticket_id.strip_prefix(&prefix) {
                    if let Ok(n) = rest.parse::<usize>() {
                        if n > max_seq {
                            max_seq = n;
                        }
                    }
                }
            }
        }
        format!("{parent_ticket_id}.{}", max_seq + 1)
    }

    /// Mints an internal hierarchical ticket/sub-ticket bound to a `task.create` dispatch
    /// (`tkt-<8hex>` for root Explicit/CEO -> Implicit dispatch; `<parent>.N` for Implicit -> Sub-Agent).
    pub fn mint_dispatch_ticket(
        &self,
        project_id: &str,
        parent_ticket_id: Option<&str>,
        title: &str,
        description: &str,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        assignee_agent_key: &str,
        linked_task_id: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        self.mint_dispatch_ticket_with_bugs(
            project_id,
            parent_ticket_id,
            title,
            description,
            from_agent_key,
            from_task_id,
            assignee_agent_key,
            linked_task_id,
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mint_dispatch_ticket_with_bugs(
        &self,
        project_id: &str,
        parent_ticket_id: Option<&str>,
        title: &str,
        description: &str,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        assignee_agent_key: &str,
        linked_task_id: Option<&str>,
        bug_ids: &[String],
    ) -> Result<TicketRecord, KernelError> {
        let normalized_bug_ids: Vec<String> = bug_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let alloc_lock = self.tickets_journal_path().with_extension("alloc.lock");
        let rec = self.store.with_path_lock(&alloc_lock, || -> Result<TicketRecord, KernelError> {
            let ticket_id = match parent_ticket_id.filter(|s| !s.trim().is_empty()) {
                Some(pt) => self.next_sub_ticket_id(pt),
                None => self.next_root_ticket_id(from_agent_key),
            };
            let caller_proj = project_id_from_agent_key(from_agent_key);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let rec = TicketRecord {
                ticket_id: ticket_id.clone(),
                parent_ticket_id: parent_ticket_id.map(ToString::to_string),
                project_id: project_id.to_string(),
                kind: if parent_ticket_id.is_some() {
                    "subticket".into()
                } else {
                    "task".into()
                },
                title: title.to_string(),
                description: description.to_string(),
                status: TicketStatus::InProgress,
                assignee_agent_key: assignee_agent_key.to_string(),
                from_agent_key: from_agent_key.to_string(),
                from_project_id: if caller_proj.is_empty() {
                    None
                } else {
                    Some(caller_proj.to_string())
                },
                from_task_id: from_task_id.map(ToString::to_string),
                linked_task_id: linked_task_id.map(ToString::to_string),
                remote_origin: None,
                bug_ids: normalized_bug_ids.clone(),
                summary: None,
                resolution: None,
                created_at: now.clone(),
                updated_at: now,
            };
            let obj = serde_json::to_value(&rec)?;
            let data: BTreeMap<String, Value> = obj
                .as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default();
            self.store
                .append(&self.tickets_journal_path(), "ticket.created", data)?;
            Ok(rec)
        })?;
        let ticket_id = rec.ticket_id.clone();
        for bid in &normalized_bug_ids {
            if let Some(existing_bug) = self.get_bug(bid) {
                let next_status = match existing_bug.status {
                    ha_types::BugStatus::Open | ha_types::BugStatus::Reopened => {
                        Some(ha_types::BugStatus::InProgress)
                    }
                    _ => None,
                };
                let _ = self.update_bug(
                    &existing_bug.bug_id,
                    next_status,
                    None,
                    None,
                    None,
                    Some(&ticket_id),
                    from_agent_key,
                );
            }
        }
        self.broadcast_update("ticket.created", json!({ "ticket": rec }));
        Ok(rec)
    }

    pub fn create_structured_ticket(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        self.create_structured_ticket_with_bugs(
            target_proj,
            kind,
            title,
            description,
            requested_assignee,
            from_agent_key,
            from_task_id,
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_structured_ticket_with_bugs(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        bug_ids: &[String],
    ) -> Result<TicketRecord, KernelError> {
        self.create_structured_ticket_full(
            target_proj,
            kind,
            title,
            description,
            requested_assignee,
            from_agent_key,
            from_task_id,
            bug_ids,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_structured_ticket_full(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        bug_ids: &[String],
        remote_origin: Option<ha_types::RemoteTicketOrigin>,
    ) -> Result<TicketRecord, KernelError> {
        let normalized_bug_ids: Vec<String> = bug_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        for bid in &normalized_bug_ids {
            if self.get_bug(bid).is_none() {
                return Err(KernelError::Invalid(format!(
                    "未知的 Bug/Feature ID：{bid}。请先调用 bug.search 核查或 bug.create 建单后再传入 bugIds。"
                )));
            }
        }
        let bug_context_block = self.format_bugs_context_for_ticket(&normalized_bug_ids);
        let inherited_parent_ticket = from_task_id
            .and_then(|tid| self.get_task(tid))
            .and_then(|t| t.snapshot.ticket_id);
        if !self.project_exists(target_proj) {
            return Err(KernelError::Invalid(format!(
                "目标项目不存在：{target_proj}，无法创建 Ticket"
            )));
        }
        let norm_tkt_title = title.trim().to_lowercase();
        if !norm_tkt_title.is_empty() {
            if let Some(existing) = self.list_structured_tickets(Some(target_proj)).into_iter().find(|t| {
                matches!(
                    t.status,
                    ha_types::TicketStatus::Open | ha_types::TicketStatus::InProgress
                ) && t.title.trim().to_lowercase() == norm_tkt_title
            }) {
                return Err(KernelError::Invalid(format!(
                    "防重复派发拦截：项目「{target_proj}」已存在相同标题的在途 Ticket（{}：「{}」）。一个任务严禁派发两次，请复用并推进现有 Ticket。",
                    existing.ticket_id, existing.title
                )));
            }
        }
        let caller_proj = project_id_from_agent_key(from_agent_key);
        let is_cross_project = !target_proj.is_empty() && target_proj != caller_proj;
        let default_target = if !is_cross_project
            && matches!(
                ConsoleAgentRole::from_agent_key(from_agent_key),
                ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo | ConsoleAgentRole::Patrol
            )
        {
            ha_types::default_implicit_agent_for_project(target_proj)
        } else {
            default_explicit_agent_for_project(target_proj)
        };
        let assignee = requested_assignee
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or(default_target);
        let derived_task_kind = match kind.trim().to_ascii_lowercase().as_str() {
            "bug" => Some(ha_types::TaskKind::Debug),
            "feature" | "task" => Some(ha_types::TaskKind::Coding),
            "fast" | "small" | "minor" | "simple" => Some(ha_types::TaskKind::Fast),
            "discussion" => Some(ha_types::TaskKind::Search),
            _ => None,
        };
        if is_cross_project
            && ConsoleAgentRole::from_agent_key(&assignee) == ConsoleAgentRole::Implicit
        {
            let explicit_key = default_explicit_agent_for_project(target_proj);
            return Err(KernelError::Invalid(format!(
                "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{explicit_key}），禁止直接指派给对方隐式 Agent（{assignee}）。"
            )));
        }

        // Prevent cross-project meta-task recursion from nesting inside an active business ticket tree.
        let effective_parent_ticket = if is_cross_project
            && ConsoleAgentRole::from_agent_key(from_agent_key) != ConsoleAgentRole::Ceo
        {
            None
        } else {
            inherited_parent_ticket
        };
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let ticket_id = match effective_parent_ticket.as_deref() {
            Some(pt) if !pt.trim().is_empty() => self.next_sub_ticket_id(pt),
            _ => self.next_root_ticket_id(from_agent_key),
        };
        let mut rec = TicketRecord {
            ticket_id: ticket_id.clone(),
            parent_ticket_id: effective_parent_ticket,
            project_id: target_proj.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            description: description.to_string(),
            status: TicketStatus::Open,
            assignee_agent_key: assignee.clone(),
            from_agent_key: from_agent_key.to_string(),
            from_project_id: if caller_proj.is_empty() {
                None
            } else {
                Some(caller_proj.to_string())
            },
            from_task_id: from_task_id.map(ToString::to_string),
            linked_task_id: None,
            remote_origin,
            bug_ids: normalized_bug_ids.clone(),
            summary: None,
            resolution: None,
            created_at: now.clone(),
            updated_at: now,
        };

        // Wake target agent:
        // 1) Cross-project tickets always wake target project's Explicit Agent to triage internally.
        // 2) Same-project tickets assigned to another agent (e.g. Explicit -> Implicit) MUST also
        //    create & auto-run a bound task so dispatched tickets never stall as silent open records.
        //    If the requested assignee is unregistered/orphan, fall back to target project's Explicit
        //    Agent so Explicit can inspect and re-dispatch to Implicit.
        let target_cwd = self.find_project_cwd(target_proj);
        if is_cross_project {
            let target_explicit = default_explicit_agent_for_project(target_proj);
            let triage_directive = format!(
                "[跨项目 Ticket 挂单 {ticket_id} · 来自 {from_agent_key}]\n类型：{kind}\n标题：{title}\n详情：{description}{bug_context_block}\n\n请作为项目「{target_proj}」的显式 Agent 评估此 Ticket：\n1. 调用 ticket.update(ticketId=\"{ticket_id}\", status=\"in_progress\") 接单，并按需拆解派发给本项目内部隐式 Agent 执行；\n2. 完成后调用 ticket.resolve(ticketId=\"{ticket_id}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{ticket_id}\", reason=\"...\") 回传结案结果给发起方。"
            );
            if let Ok(triage_task) = self.create_task(
                TaskCreateInput {
                    title: format!("Ticket [{ticket_id}] {title}"),
                    directive: triage_directive,
                    project_id: Some(target_proj.to_string()),
                    // Do NOT bind cross-project `parent_task_id` to originator's task;
                    // cross-project tickets wake the originator strictly on ticket.resolve / ticket.reject.
                    parent_task_id: None,
                    ticket_id: Some(ticket_id.clone()),
                    creator_id: Some(from_agent_key.to_string()),
                    initial_owner: Some(target_explicit.clone()),
                    agent_key: Some(target_explicit),
                    workspace_cwd: target_cwd,
                    task_kind: derived_task_kind,
                    ..Default::default()
                },
                true,
            CreateTrustLevel::Internal,
            ) {
                rec.linked_task_id = Some(triage_task.snapshot.task_id);
            }
        } else if assignee != from_agent_key {
            let target_explicit = default_explicit_agent_for_project(target_proj);
            let assignee_registered = self.is_registered_agent(&assignee);
            let (exec_owner, exec_directive) = if assignee_registered {
                (
                    assignee.clone(),
                    format!(
                        "[项目内 Ticket 派发 {ticket_id} · 来自 {from_agent_key}]\n类型：{kind}\n标题：{title}\n详情：{description}{bug_context_block}\n\n请按工单要求执行并交付。完成后调用 ticket.resolve(ticketId=\"{ticket_id}\", resolution=\"...\") 或 turn.end 回传结果与实测证据。"
                    ),
                )
            } else {
                (
                    target_explicit.clone(),
                    format!(
                        "[孤儿 Ticket 兜底回流 {ticket_id} · 原指派目标 {assignee} 未注册]\n来源：{from_agent_key}\n类型：{kind}\n标题：{title}\n详情：{description}{bug_context_block}\n\n原指派目标（{assignee}）不是已注册 Agent，框架已自动兜底回流给本项目显式 Agent（{target_explicit}）。请核查后重新派发给本项目隐式 Agent 执行，或调用 ticket.reject 关闭。"
                    ),
                )
            };
            if let Ok(exec_task) = self.create_task(
                TaskCreateInput {
                    title: format!("Ticket [{ticket_id}] {title}"),
                    directive: exec_directive,
                    project_id: Some(target_proj.to_string()),
                    parent_task_id: None,
                    ticket_id: Some(ticket_id.clone()),
                    creator_id: Some(from_agent_key.to_string()),
                    initial_owner: Some(exec_owner.clone()),
                    agent_key: Some(exec_owner),
                    workspace_cwd: target_cwd,
                    task_kind: derived_task_kind,
                    ..Default::default()
                },
                true,
            CreateTrustLevel::Internal,
            ) {
                rec.linked_task_id = Some(exec_task.snapshot.task_id);
            }
        }

        let obj = serde_json::to_value(&rec)?;
        let data: BTreeMap<String, Value> = obj
            .as_object()
            .cloned()
            .map(|m| m.into_iter().collect())
            .unwrap_or_default();
        self.store
            .append(&self.tickets_journal_path(), "ticket.created", data)?;

        // Auto-link referenced Bug/Feature records to this Ticket and advance Open/Reopened -> InProgress.
        for bid in &normalized_bug_ids {
            if let Some(existing_bug) = self.get_bug(bid) {
                let next_status = match existing_bug.status {
                    ha_types::BugStatus::Open | ha_types::BugStatus::Reopened => {
                        Some(ha_types::BugStatus::InProgress)
                    }
                    _ => None,
                };
                let _ = self.update_bug(
                    &existing_bug.bug_id,
                    next_status,
                    None,
                    None,
                    None,
                    Some(&ticket_id),
                    from_agent_key,
                );
            }
        }

        let notice = format!(
            "收到新 Ticket {ticket_id} [{kind}]：{title}（发起人：{from_agent_key}）\n{description}"
        );
        let _ = self.send_agent_comm(from_agent_key, &assignee, &format!("新 Ticket {ticket_id}"), &notice);
        self.append_chat("system", &notice, Some(&assignee), from_task_id, &[]);
        self.broadcast_update("ticket.created", json!({ "ticket": rec }));
        Ok(rec)
    }

    pub fn update_structured_ticket(
        &self,
        ticket_id: &str,
        actor: &str,
        status: Option<TicketStatus>,
        linked_task_id: Option<&str>,
        note: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        let existing = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown ticket: {ticket_id}")))?;
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String(ticket_id.to_string()));
        data.insert("actor".into(), Value::String(actor.to_string()));
        if let Some(st) = status {
            if let Ok(v) = serde_json::to_value(st) {
                data.insert("status".into(), v);
            }
        }
        if let Some(lt) = linked_task_id {
            data.insert("linkedTaskId".into(), Value::String(lt.to_string()));
        }
        if let Some(n) = note {
            data.insert("note".into(), Value::String(n.to_string()));
        }
        self.store
            .append(&self.tickets_journal_path(), "ticket.updated", data)?;
        let updated = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .unwrap_or(existing);
        self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        Ok(updated)
    }

    pub fn resolve_or_reject_ticket(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
    ) -> Result<TicketRecord, KernelError> {
        let trimmed_res = resolution.trim();
        if trimmed_res.is_empty() {
            return Err(KernelError::Invalid(
                "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。".to_string(),
            ));
        }
        let existing = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown ticket: {ticket_id}")))?;
        let kind = if rejected {
            "ticket.rejected"
        } else {
            "ticket.resolved"
        };
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String(ticket_id.to_string()));
        data.insert("actor".into(), Value::String(actor.to_string()));
        data.insert("summary".into(), Value::String(trimmed_res.to_string()));
        data.insert(
            if rejected { "reason" } else { "resolution" }.into(),
            Value::String(trimmed_res.to_string()),
        );
        self.store
            .append(&self.tickets_journal_path(), kind, data)?;
        let updated = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .unwrap_or(existing);

        // When a Ticket carrying Bug/Feature IDs resolves/rejects, update linked Bugs ONLY when
        // no other Open/InProgress tickets still reference the same Bug (multi-ticket safety).
        if !updated.bug_ids.is_empty() {
            let live_task_ids: std::collections::HashSet<String> = self
                .list_tasks(None)
                .into_iter()
                .filter(|t| {
                    matches!(
                        t.snapshot.status,
                        ha_types::TaskStatus::Created
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Waiting
                            | ha_types::TaskStatus::Blocked
                    )
                })
                .map(|t| t.snapshot.task_id)
                .collect();
            let remaining_open_tickets = self.list_structured_tickets(None);
            for bid in &updated.bug_ids {
                // Only count another Open/InProgress ticket as active if its linked task is actually live;
                // zombie sibling tickets with no live task must NOT block resolving the Bug.
                let has_other_active = remaining_open_tickets.iter().any(|t| {
                    t.ticket_id != ticket_id
                        && matches!(t.status, TicketStatus::Open | TicketStatus::InProgress)
                        && t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(bid))
                        && t.linked_task_id
                            .as_deref()
                            .map(|tid| live_task_ids.contains(tid))
                            .unwrap_or(false)
                });
                if !rejected {
                    let next_status = if has_other_active {
                        None
                    } else {
                        Some(ha_types::BugStatus::Resolved)
                    };
                    let bug_resolution = if has_other_active {
                        None
                    } else {
                        Some(trimmed_res)
                    };
                    let _ = self.update_bug(
                        bid,
                        next_status,
                        Some(&format!("Ticket {ticket_id} 已解决")),
                        None,
                        bug_resolution,
                        Some(ticket_id),
                        actor,
                    );
                } else if !has_other_active {
                    if let Some(existing_bug) = self.get_bug(bid) {
                        let revert_status = if existing_bug.reopen_count > 0 {
                            ha_types::BugStatus::Reopened
                        } else {
                            ha_types::BugStatus::Open
                        };
                        let _ = self.update_bug(
                            bid,
                            Some(revert_status),
                            Some(&format!("Ticket {ticket_id} 已退回：{trimmed_res}")),
                            None,
                            None,
                            Some(ticket_id),
                            actor,
                        );
                    }
                }
            }
        }

        // Cross-machine return callback: use structured `remote_origin` (never string-splitting
        // colon-delimited agent keys) and return immediately so we never spawn bogus local orphan tasks.
        if let Some(ref ro) = updated.remote_origin {
            if !ro.node_id.is_empty()
                && !ro.origin_ticket_id.is_empty()
                && tokio::runtime::Handle::try_current().is_ok()
            {
                let rt_clone = Arc::clone(self);
                let dev_owned = ro.node_id.clone();
                let env_type = if rejected { "ticket.rejected" } else { "ticket.resolved" };
                let payload = json!({
                    "originTicketId": ro.origin_ticket_id,
                    "remoteTicketId": ticket_id,
                    "summary": trimmed_res,
                    "rejected": rejected,
                });
                tokio::spawn(async move {
                    let _ = rt_clone
                        .send_remote_envelope(&dev_owned, env_type, payload, "durable_queue")
                        .await;
                });
            }
            self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
            return Ok(updated);
        }

        // Notify and wake the originating project/task with structured callback.
        // Strict Issuer-Only Display Law: do NOT write downstream ticket returns directly as
        // "assistant" into the user's chat; deliver to the issuer via comm + task.input so the
        // ticket holder (Explicit/CEO) synthesizes and presents the final summary to the user.
        let verb = if rejected { "已退回" } else { "已解决" };
        let cb_msg = format!(
            "[Ticket 结案回执 {ticket_id} · {verb}]\n项目「{}」处理人 {} 返回 summary：\n{}",
            updated.project_id, actor, trimmed_res
        );
        let _ = self.send_agent_comm(
            actor,
            &updated.from_agent_key,
            &format!("Ticket {ticket_id} {verb}"),
            &cb_msg,
        );
        if let Some(ref linked_tid) = updated.linked_task_id {
            let should_close_triage = self
                .get_task(linked_tid)
                .map(|t| !t.snapshot.archived && t.snapshot.stage != Some(TaskStage::Closed))
                .unwrap_or(false);
            if should_close_triage {
                let outcome = if rejected { "stopped" } else { "succeeded" };
                let close_summary = format!("Ticket {ticket_id} {verb}：{resolution}");
                if let Ok(closed_snap) = ha_operators::task_ops::task_close_op(
                    &self.store,
                    linked_tid,
                    actor,
                    &[ha_types::TaskAuthorityRole::Admin],
                    outcome,
                    Some(&close_summary),
                ) {
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        st.tasks.insert(linked_tid.clone(), closed_snap.clone());
                        st.queue.retain(|id| id != linked_tid);
                    }
                    if !rejected {
                        let _ = self.activate_memory_agent_for_closed_task(&closed_snap, outcome);
                    }
                    self.broadcast_update(
                        "task.updated",
                        json!({ "taskId": linked_tid, "closed": true, "outcome": outcome }),
                    );
                }
            }
        }
        let mut woke_origin = false;
        if let Some(ref origin_tid) = updated.from_task_id {
            let should_wake = self
                .get_task(origin_tid)
                .map(|t| !t.snapshot.archived && t.snapshot.stage != Some(TaskStage::Closed))
                .unwrap_or(false);
            if should_wake {
                let mut inp = BTreeMap::new();
                inp.insert("text".into(), Value::String(cb_msg.clone()));
                let _ = self
                    .store
                    .append(&self.store.journal_path(origin_tid), "task.input", inp);
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(origin_tid) {
                    self.state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .insert(origin_tid.clone(), rebuilt);
                }
                let _ = self.enqueue(origin_tid);
                woke_origin = true;
            }
        }
        // Fallback wakeup: if originating task was already closed or absent, spawn a callback task
        // on the originating agent so ticket resolution NEVER drops into a black hole.
        if !woke_origin
            && !updated.from_agent_key.trim().is_empty()
            && updated.from_agent_key != "user"
            && updated.from_agent_key != actor
        {
            let origin_proj = updated
                .from_project_id
                .clone()
                .unwrap_or_else(|| {
                    let p = ha_types::project_id_from_agent_key(&updated.from_agent_key);
                    if p.is_empty() {
                        ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
                    } else {
                        p.to_string()
                    }
                });
            let origin_cwd = self.find_project_cwd(&origin_proj);
            let callback_target = if self.is_registered_agent(&updated.from_agent_key) {
                updated.from_agent_key.clone()
            } else {
                default_explicit_agent_for_project(&origin_proj)
            };
            let cb_directive = if callback_target != updated.from_agent_key {
                format!(
                    "{cb_msg}\n\n[孤儿回执兜底] 原发起方（{}）已不可达，框架已回流给显式 Agent（{}）。请核对结果，若仍需隐式 Agent 继续处理请重新派发，否则向用户汇报并调用 task.close 收口。",
                    updated.from_agent_key, callback_target
                )
            } else {
                format!(
                    "{cb_msg}\n\n请核对上述 Ticket 结案回执，向用户汇报最终结果并完成收口（调用 task.close 或 ask.user）。"
                )
            };
            let _ = self.create_task(
                TaskCreateInput {
                    title: format!("Ticket 结案回调 [{ticket_id}] {}", updated.title),
                    directive: cb_directive,
                    project_id: Some(origin_proj),
                    parent_task_id: None,
                    creator_id: Some("user".into()),
                    initial_owner: Some(callback_target.clone()),
                    agent_key: Some(callback_target),
                    workspace_cwd: origin_cwd,
                    ..Default::default()
                },
                true,
            CreateTrustLevel::Internal,
            );
        }
        self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        Ok(updated)
    }
}
