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
                            if let Some(res) = str_f("resolution") {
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
                            if let Some(res) = str_f("reason").or_else(|| str_f("resolution")) {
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
        let assignee = requested_assignee
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| default_explicit_agent_for_project(target_proj));
        if is_cross_project
            && ConsoleAgentRole::from_agent_key(&assignee) == ConsoleAgentRole::Implicit
        {
            let explicit_key = default_explicit_agent_for_project(target_proj);
            return Err(KernelError::Invalid(format!(
                "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{explicit_key}），禁止直接指派给对方隐式 Agent（{assignee}）。"
            )));
        }

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let ticket_id = format!("tkt-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut rec = TicketRecord {
            ticket_id: ticket_id.clone(),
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
            resolution: None,
            created_at: now.clone(),
            updated_at: now,
        };

        // Wake target project's Explicit Agent to triage & dispatch internally when cross-project
        if is_cross_project {
            let target_explicit = default_explicit_agent_for_project(target_proj);
            let target_cwd = self.find_project_cwd(target_proj);
            let triage_directive = format!(
                "[跨项目 Ticket 挂单 {ticket_id} · 来自 {from_agent_key}]\n类型：{kind}\n标题：{title}\n详情：{description}\n\n请作为项目「{target_proj}」的显式 Agent 评估此 Ticket：\n1. 调用 ticket.update(ticketId=\"{ticket_id}\", status=\"in_progress\") 接单，并按需拆解派发给本项目内部隐式 Agent 执行；\n2. 完成后调用 ticket.resolve(ticketId=\"{ticket_id}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{ticket_id}\", reason=\"...\") 回传结案结果给发起方。"
            );
            if let Ok(triage_task) = self.create_task(
                TaskCreateInput {
                    title: format!("Ticket [{ticket_id}] {title}"),
                    directive: triage_directive,
                    project_id: Some(target_proj.to_string()),
                    // Do NOT bind cross-project `parent_task_id` to originator's task;
                    // cross-project tickets wake the originator strictly on ticket.resolve / ticket.reject.
                    parent_task_id: None,
                    creator_id: Some(from_agent_key.to_string()),
                    initial_owner: Some(target_explicit.clone()),
                    agent_key: Some(target_explicit),
                    workspace_cwd: target_cwd,
                    ..Default::default()
                },
                true,
            ) {
                rec.linked_task_id = Some(triage_task.snapshot.task_id);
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

        let summary_line = format!("[{ticket_id}][{kind}] {title} — {description} (from {from_agent_key})");
        let _ = self.add_project_board_item(&assignee, &summary_line, true);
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
        data.insert(
            if rejected { "reason" } else { "resolution" }.into(),
            Value::String(resolution.to_string()),
        );
        self.store
            .append(&self.tickets_journal_path(), kind, data)?;
        let updated = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .unwrap_or(existing);

        // Notify and wake the originating project/task with structured callback
        let verb = if rejected { "已退回" } else { "已解决" };
        let cb_msg = format!(
            "[跨项目 Ticket 结案回执 {ticket_id} · {verb}]\n项目「{}」处理人 {} 回复：\n{}",
            updated.project_id, actor, resolution
        );
        let _ = self.send_agent_comm(
            actor,
            &updated.from_agent_key,
            &format!("Ticket {ticket_id} {verb}"),
            &cb_msg,
        );
        self.append_chat(
            "assistant",
            &cb_msg,
            Some(&updated.from_agent_key),
            updated.from_task_id.as_deref(),
            &[],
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
            let cb_directive = format!(
                "{cb_msg}\n\n请核对上述跨项目 Ticket 结案回执，向用户汇报最终结果并完成收口（调用 task.close 或 ask.user）。"
            );
            let _ = self.create_task(
                TaskCreateInput {
                    title: format!("Ticket 结案回调 [{ticket_id}] {}", updated.title),
                    directive: cb_directive,
                    project_id: Some(origin_proj),
                    parent_task_id: None,
                    creator_id: Some("user".into()),
                    initial_owner: Some(updated.from_agent_key.clone()),
                    agent_key: Some(updated.from_agent_key.clone()),
                    workspace_cwd: origin_cwd,
                    ..Default::default()
                },
                true,
            );
        }
        self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        Ok(updated)
    }
}
