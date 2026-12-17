use crate::KernelRuntime;
use ha_operators::project_center_op::{
    evaluate_swarm_board_wake, evaluate_swarm_model_switch, SwarmBoardWakeAction,
    SwarmBoardWakeFacts, SwarmModelSwitchAction, SwarmModelSwitchFacts,
};
use ha_types::{KernelError, SubagentRole, TaskSnapshot, TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

fn sanitize_board_token(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn parse_board_mentions(text: &str) -> Vec<String> {
    let mut mentions = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':') {
                    end += 1;
                } else {
                    break;
                }
            }
            if end > start {
                let token = text[start..end].to_ascii_lowercase();
                if !mentions.iter().any(|existing| existing == &token) {
                    mentions.push(token);
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    mentions
}

pub(crate) fn parse_board_screenshots(text: &str) -> Vec<Value> {
    let mut shots = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', ' ']).trim();
        let Some((head, rest)) = trimmed.split_once(':') else {
            continue;
        };
        if !head.trim().eq_ignore_ascii_case("screenshot") {
            continue;
        }
        let (raw_path, raw_caption) = rest
            .split_once('|')
            .map(|(p, c)| (p.trim(), c.trim()))
            .unwrap_or((rest.trim(), ""));
        if raw_path.is_empty() {
            continue;
        }
        shots.push(json!({
            "path": raw_path,
            "caption": raw_caption,
        }));
    }
    shots
}

fn role_tag_for_member(t: &TaskSnapshot, root_task_id: &str) -> &'static str {
    if t.task_id == root_task_id {
        "leader"
    } else {
        match t.subagent_role {
            Some(SubagentRole::Worker) => "worker",
            Some(SubagentRole::Reviewer) => "reviewer",
            Some(SubagentRole::Auditor) => "auditor",
            None => "lead",
        }
    }
}

fn task_matches_mention_list(t: &TaskSnapshot, root_task_id: &str, mentions: &[String]) -> bool {
    let id_low = t.task_id.to_ascii_lowercase();
    let role_tag = role_tag_for_member(t, root_task_id);
    let agent_low = t
        .agent_key
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    mentions.iter().any(|m| {
        m == &id_low
            || m == role_tag
            || (role_tag == "leader" && (m == "coordinator" || m == "implicit"))
            || (!agent_low.is_empty() && m == &agent_low)
    })
}

fn entry_matches_member(
    entry: &ha_types::JournalEntry,
    t: &TaskSnapshot,
    root_task_id: &str,
) -> bool {
    let from_tid = entry
        .data
        .get("fromTaskId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if from_tid == t.task_id {
        return false;
    }
    let mentions: Vec<String> = entry
        .data
        .get("mentions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let is_all = mentions.iter().any(|m| m == "all");
    let wake_any = t.wake_on_board.as_deref() == Some("any");
    is_all || wake_any || task_matches_mention_list(t, root_task_id, &mentions)
}

impl KernelRuntime {
    pub(crate) fn swarm_board_path(&self, root_task_id: &str) -> PathBuf {
        self.config
            .data_root
            .join("swarm-boards")
            .join(format!("{}.jsonl", sanitize_board_token(root_task_id)))
    }

    pub fn resolve_swarm_root_task_id(&self, task_id: &str) -> String {
        let mut cur = task_id.trim().to_string();
        if cur.is_empty() {
            return cur;
        }
        let mut seen = HashSet::new();
        seen.insert(cur.clone());
        let st = self.read_state();
        for _ in 0..32 {
            let parent = st
                .tasks
                .get(&cur)
                .and_then(|t| t.parent_task_id.clone())
                .or_else(|| {
                    self.store
                        .rebuild_task_snapshot(&cur)
                        .and_then(|t| t.parent_task_id)
                });
            let Some(pid) = parent.filter(|s| !s.trim().is_empty()) else {
                break;
            };
            if !seen.insert(pid.clone()) {
                break;
            }
            cur = pid;
        }
        cur
    }

    pub fn collect_swarm_member_tasks(&self, root_task_id: &str) -> Vec<TaskSnapshot> {
        let st = self.read_state();
        let mut members: Vec<TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| !t.archived && (t.task_id == root_task_id || self.is_task_under_root(&st.tasks, t, root_task_id)))
            .cloned()
            .collect();
        members.sort_by(|a, b| {
            let a_root = a.task_id == root_task_id;
            let b_root = b.task_id == root_task_id;
            b_root
                .cmp(&a_root)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        members
    }

    fn is_task_under_root(
        &self,
        tasks: &std::collections::HashMap<String, TaskSnapshot>,
        task: &TaskSnapshot,
        root_task_id: &str,
    ) -> bool {
        let mut cur = task.parent_task_id.as_deref();
        let mut hops = 0;
        while let Some(pid) = cur {
            if pid == root_task_id {
                return true;
            }
            hops += 1;
            if hops >= 32 {
                break;
            }
            cur = tasks.get(pid).and_then(|p| p.parent_task_id.as_deref());
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_swarm_board_message(
        self: &Arc<Self>,
        root_task_id: &str,
        from_task_id: Option<&str>,
        from_name: &str,
        from_role: &str,
        kind: &str,
        text: &str,
        explicit_mentions: &[String],
    ) -> Result<Value, KernelError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("消息内容不能为空".into()));
        }
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let project_id = self
            .get_task(&clean_root)
            .and_then(|t| t.snapshot.project_id)
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());

        let mut mentions = parse_board_mentions(trimmed);
        for raw_m in explicit_mentions {
            let clean = raw_m.trim().trim_start_matches('@').to_ascii_lowercase();
            if !clean.is_empty() && !mentions.iter().any(|x| x == &clean) {
                mentions.push(clean);
            }
        }
        let screenshots = parse_board_screenshots(trimmed);

        let mut data = BTreeMap::new();
        data.insert("rootTaskId".into(), Value::String(clean_root.clone()));
        data.insert("projectId".into(), Value::String(project_id.clone()));
        if let Some(ftid) = from_task_id.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("fromTaskId".into(), Value::String(ftid.to_string()));
        }
        data.insert("fromName".into(), Value::String(from_name.to_string()));
        data.insert("fromRole".into(), Value::String(from_role.to_string()));
        data.insert("kind".into(), Value::String(kind.to_string()));
        data.insert("text".into(), Value::String(trimmed.to_string()));
        data.insert(
            "mentions".into(),
            Value::Array(mentions.iter().cloned().map(Value::String).collect()),
        );
        if !screenshots.is_empty() {
            data.insert("screenshots".into(), Value::Array(screenshots.clone()));
        }

        let entry = self
            .store
            .append(&self.swarm_board_path(&clean_root), "swarm.board_message", data)?;

        let members = self.collect_swarm_member_tasks(&clean_root);
        let active_set = {
            let st = self.read_state();
            st.active.clone()
        };
        let is_broadcast_all = mentions.iter().any(|m| m == "all");
        let mut woken_task_ids = Vec::new();
        let mut queued_task_ids = Vec::new();
        let mut cursor_updates: Vec<(String, u64)> = Vec::new();

        for member in &members {
            let is_self_author = from_task_id.is_some_and(|fid| fid == member.task_id);
            let is_closed = member.archived
                || member.stage == Some(TaskStage::Closed)
                || member.status == TaskStatus::Failed;
            let is_actively_running = active_set.contains(&member.task_id);
            let is_explicitly_mentioned =
                task_matches_mention_list(member, &clean_root, &mentions);
            let wake_on_any = member.wake_on_board.as_deref() == Some("any");

            let action = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_self_author,
                is_closed,
                is_actively_running,
                is_explicitly_mentioned,
                is_broadcast_all,
                wake_on_any,
            })
            .map_err(KernelError::Invalid)?;

            if action == SwarmBoardWakeAction::Ignore {
                continue;
            }
            let ev_id = format!("board:{}:{}:{}", clean_root, entry.seq, member.task_id);
            let wake_msg = Self::format_board_entries_digest(std::slice::from_ref(&entry));
            match action {
                SwarmBoardWakeAction::Ignore => {}
                SwarmBoardWakeAction::DeferRequeueIfRunning => {
                    if let Ok(Some(_)) = self.record_task_input_with_event_id(
                        &member.task_id,
                        &wake_msg,
                        "swarm_board",
                        None,
                        &[],
                        false,
                        Some(&ev_id),
                    ) {
                        let _deferred = self.defer_requeue_if_active(&member.task_id);
                        match self.append_task_board_cursor_journal(&member.task_id, entry.seq) {
                            Ok(true) => cursor_updates.push((member.task_id.clone(), entry.seq)),
                            Ok(false) => {}
                            Err(err) => eprintln!("[swarm-board] record_task_board_cursor {}: {err}", member.task_id),
                        }
                        queued_task_ids.push(member.task_id.clone());
                    }
                }
                SwarmBoardWakeAction::DeliverMentionWake | SwarmBoardWakeAction::DeliverAnyWake => {
                    if let Ok(true) = self.wake_task_with_correlated_input(
                        &member.task_id,
                        &wake_msg,
                        "swarm_board_mention",
                        Some(&format!("收到 Swarm Board #{} @提及", entry.seq)),
                        "swarm_board",
                        Some(&ev_id),
                    ) {
                        match self.append_task_board_cursor_journal(&member.task_id, entry.seq) {
                            Ok(true) => cursor_updates.push((member.task_id.clone(), entry.seq)),
                            Ok(false) => {}
                            Err(err) => eprintln!("[swarm-board] record_task_board_cursor {}: {err}", member.task_id),
                        }
                        woken_task_ids.push(member.task_id.clone());
                    }
                }
            }
        }

        if let Some(ftid) = from_task_id.map(str::trim).filter(|s| !s.is_empty()) {
            match self.append_task_board_cursor_journal(ftid, entry.seq) {
                Ok(true) => cursor_updates.push((ftid.to_string(), entry.seq)),
                Ok(false) => {}
                Err(err) => eprintln!("[swarm-board] record_task_board_cursor sender {ftid}: {err}"),
            }
        }
        if !cursor_updates.is_empty() {
            let mut st = self.write_state();
            for (tid, seq) in cursor_updates {
                if let Some(snap) = st.tasks.get_mut(&tid) {
                    snap.last_board_seq = Some(snap.last_board_seq.map_or(seq, |prev| prev.max(seq)));
                }
            }
        }

        self.bump_tasks_version();
        self.broadcast_update(
            "swarm.board_message",
            json!({
                "rootTaskId": clean_root,
                "projectId": project_id,
                "seq": entry.seq,
                "fromTaskId": from_task_id,
                "fromName": from_name,
                "fromRole": from_role,
                "kind": kind,
                "mentions": mentions,
            }),
        );

        Ok(json!({
            "ok": true,
            "rootTaskId": clean_root,
            "projectId": project_id,
            "seq": entry.seq,
            "ts": entry.ts,
            "kind": kind,
            "mentions": mentions,
            "screenshots": screenshots,
            "wokenTaskIds": woken_task_ids,
            "queuedTaskIds": queued_task_ids,
        }))
    }

    fn append_task_board_cursor_journal(
        &self,
        task_id: &str,
        board_seq: u64,
    ) -> Result<bool, KernelError> {
        let jpath = self.store.journal_path(task_id);
        if !jpath.exists() {
            return Ok(false);
        }
        let mut upd = BTreeMap::new();
        upd.insert("lastBoardSeq".into(), Value::from(board_seq));
        self.store.append(&jpath, "task.updated", upd)?;
        Ok(true)
    }

    pub(crate) fn record_task_board_cursor(
        &self,
        task_id: &str,
        board_seq: u64,
    ) -> Result<(), KernelError> {
        if self.append_task_board_cursor_journal(task_id, board_seq)? {
            let mut st = self.write_state();
            if let Some(snap) = st.tasks.get_mut(task_id) {
                snap.last_board_seq =
                    Some(snap.last_board_seq.map_or(board_seq, |prev| prev.max(board_seq)));
            }
        }
        Ok(())
    }

    pub fn read_swarm_board(
        &self,
        root_task_id: &str,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: usize,
        include_roster: bool,
    ) -> Value {
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let all_entries = self.store.replay(&self.swarm_board_path(&clean_root));
        let head_seq = all_entries.last().map(|e| e.seq).unwrap_or(0);
        let bounded_limit = limit.clamp(1, 100);

        let selected: Vec<&ha_types::JournalEntry> = if let Some(exact_seqs) = seqs.filter(|s| !s.is_empty()) {
            all_entries
                .iter()
                .filter(|e| exact_seqs.contains(&e.seq))
                .collect()
        } else if let Some(cursor) = since {
            all_entries
                .iter()
                .filter(|e| e.seq > cursor)
                .take(bounded_limit)
                .collect()
        } else {
            let start = all_entries.len().saturating_sub(bounded_limit);
            all_entries[start..].iter().collect()
        };

        let messages: Vec<Value> = selected
            .into_iter()
            .map(|e| {
                json!({
                    "seq": e.seq,
                    "ts": e.ts,
                    "fromTaskId": e.data.get("fromTaskId").cloned().unwrap_or(Value::Null),
                    "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                    "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
                    "kind": e.data.get("kind").cloned().unwrap_or_else(|| json!("progress")),
                    "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                    "mentions": e.data.get("mentions").cloned().unwrap_or_else(|| json!([])),
                    "screenshots": e.data.get("screenshots").cloned().unwrap_or_else(|| json!([])),
                })
            })
            .collect();

        let mut screenshots = Vec::new();
        for e in &all_entries {
            if let Some(arr) = e.data.get("screenshots").and_then(Value::as_array) {
                for shot in arr {
                    screenshots.push(json!({
                        "seq": e.seq,
                        "ts": e.ts,
                        "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("member")),
                        "path": shot.get("path").cloned().unwrap_or_else(|| json!("")),
                        "caption": shot.get("caption").cloned().unwrap_or_else(|| json!("")),
                    }));
                }
            }
        }

        let mut out = json!({
            "ok": true,
            "rootTaskId": clean_root,
            "headSeq": head_seq,
            "totalMessages": all_entries.len(),
            "messages": messages,
            "screenshots": screenshots,
        });

        if include_roster {
            let members = self.collect_swarm_member_tasks(&clean_root);
            let st = self.read_state();
            let roster: Vec<Value> = members
                .into_iter()
                .map(|m| {
                    let eff_status = Self::effective_task_status_in_state(&st, &m);
                    let active = st.active.contains(&m.task_id);
                    let state_str = if m.stage == Some(TaskStage::Closed) || m.archived {
                        "closed"
                    } else if active || eff_status == TaskStatus::Queued || eff_status == TaskStatus::Running {
                        "working"
                    } else if matches!(eff_status, TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview) {
                        "waiting"
                    } else {
                        "stopped"
                    };
                    let last_post = all_entries.iter().rev().find(|e| {
                        e.data.get("fromTaskId").and_then(Value::as_str) == Some(m.task_id.as_str())
                    });
                    json!({
                        "taskId": m.task_id,
                        "title": m.title,
                        "role": role_tag_for_member(&m, &clean_root),
                        "agentKey": m.agent_key,
                        "state": state_str,
                        "status": eff_status,
                        "providerId": m.provider_id,
                        "model": m.model_override,
                        "parkedOn": m.waiting_question.clone().or(m.progress_note.clone()),
                        "lastBoardSeq": m.last_board_seq,
                        "wakeOnBoard": m.wake_on_board.clone().unwrap_or_else(|| "mentions".into()),
                        "lastPostSeq": last_post.map(|e| e.seq),
                    })
                })
                .collect();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("roster".into(), Value::Array(roster));
            }
        }
        out
    }

    pub fn unseen_matching_board_messages(
        &self,
        root_task_id: &str,
        member: &TaskSnapshot,
        since_seq: u64,
    ) -> Vec<ha_types::JournalEntry> {
        let entries = self.store.replay(&self.swarm_board_path(root_task_id));
        entries
            .into_iter()
            .filter(|e| e.seq > since_seq && entry_matches_member(e, member, root_task_id))
            .collect()
    }

    pub fn format_board_entries_digest(entries: &[ha_types::JournalEntry]) -> String {
        entries
            .iter()
            .map(|e| {
                let title = ["fromName", "fromRole", "kind"].into_iter()
                    .filter_map(|key| e.data.get(key)?.as_str()?.lines().next())
                    .collect::<Vec<_>>().join(" · ").chars()
                    .take(ha_operators::context_op::layers::INBOX_TITLE_CHARS)
                    .collect::<String>();
                format!("{title} · {}", Self::board_notice(e.seq))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub(crate) fn board_notice(seq: u64) -> String {
        format!("Swarm Board #{seq} · swarm.board(seqs=[{seq}])")
    }

    pub fn switch_task_model(
        self: &Arc<Self>,
        task_id: &str,
        actor: &str,
        provider_id: Option<&str>,
        model_override: Option<&str>,
        reason: Option<&str>,
        resume: bool,
    ) -> Result<Value, KernelError> {
        let existing = self
            .get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        let snap = &existing.snapshot;
        let clean_pid = provider_id.map(str::trim).filter(|s| !s.is_empty());
        let clean_model = model_override.map(str::trim).filter(|s| !s.is_empty());

        let is_closed = snap.archived || snap.stage == Some(TaskStage::Closed);
        let eff_status = {
            let st = self.read_state();
            Self::effective_task_status_in_state(&st, snap)
        };
        match evaluate_swarm_model_switch(SwarmModelSwitchFacts {
            status: eff_status,
            is_closed,
            has_target_provider_or_model: clean_pid.is_some() || clean_model.is_some(),
        })
        .map_err(KernelError::Invalid)?
        {
            SwarmModelSwitchAction::Allow => {}
            SwarmModelSwitchAction::Deny { reason: deny } => {
                return Err(KernelError::Invalid(deny.to_string()));
            }
        }

        if let Some(pid) = clean_pid {
            let exists_in_pool = {
                let st = self.read_state();
                let canon = ha_config::canonical_provider_id(pid);
                st.provider_pool.contains_key(pid) || st.provider_pool.contains_key(canon)
            };
            if !exists_in_pool && self.config.provider_mode != "fake" {
                return Err(KernelError::Invalid(format!(
                    "未在 Provider 池中找到 `{pid}`"
                )));
            }
        }

        let clean_reason = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("按切换策略调整执行模型");
        let mut data = BTreeMap::new();
        if let Some(pid) = clean_pid {
            data.insert("providerId".into(), Value::String(pid.to_string()));
        }
        if let Some(m) = clean_model {
            data.insert("modelOverride".into(), Value::String(m.to_string()));
        }
        data.insert("reason".into(), Value::String(clean_reason.to_string()));
        data.insert("switchedBy".into(), Value::String(actor.to_string()));

        self.store
            .append(&self.store.journal_path(task_id), "task.model_switched", data)?;
        let rebuilt = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        self.write_state()
            .tasks
            .insert(task_id.to_string(), rebuilt.clone());
        self.bump_tasks_version();
        self.broadcast_update(
            "task.model_switched",
            json!({
                "taskId": task_id,
                "providerId": rebuilt.provider_id,
                "modelOverride": rebuilt.model_override,
                "reason": clean_reason,
            }),
        );

        let root_id = self.resolve_swarm_root_task_id(task_id);
        if self.swarm_board_path(&root_id).exists() || task_id != root_id {
            if let Err(err) = self.post_swarm_board_message(
                &root_id,
                Some(task_id),
                actor,
                "coordinator",
                "note",
                &format!(
                    "已将 @{} 切换至 provider={} model={}（原因：{}）",
                    task_id,
                    rebuilt.provider_id.as_deref().unwrap_or("default"),
                    rebuilt.model_override.as_deref().unwrap_or("default"),
                    clean_reason
                ),
                &[],
            ) {
                eprintln!("[swarm-board] post switch_task_model note {task_id}: {err}");
            }
        }

        let mut resumed = false;
        if resume {
            let msg = format!(
                "[模型热切换通知] 已保留原有对话并切换执行配置（provider={} model={}，原因：{}），请从上次中断处继续完成。",
                rebuilt.provider_id.as_deref().unwrap_or("default"),
                rebuilt.model_override.as_deref().unwrap_or("default"),
                clean_reason
            );
            resumed = self.wake_task_with_correlated_input(
                task_id,
                &msg,
                "swarm_model_switched",
                Some("已切换模型并恢复执行"),
                "swarm_model_switch",
                None,
            )?;
        }

        Ok(json!({
            "ok": true,
            "taskId": task_id,
            "providerId": rebuilt.provider_id,
            "modelOverride": rebuilt.model_override,
            "reason": clean_reason,
            "resumed": resumed,
            "snapshot": rebuilt,
        }))
    }

    pub fn resolve_project_swarm_root_task_id(&self, project_id: &str) -> Option<String> {
        let canon = ha_types::canonical_project_id(project_id);
        let st = self.read_state();
        let mut roots: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.is_none()
                    && !Self::is_shared_main_session_task(t)
                    && ha_types::canonical_project_id(
                        t.project_id
                            .as_deref()
                            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                    ) == canon
            })
            .collect();
        if roots.is_empty() {
            roots = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.parent_task_id.is_none()
                        && ha_types::canonical_project_id(
                            t.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        ) == canon
                })
                .collect();
        }
        roots.sort_by(|a, b| {
            let a_active = a.stage != Some(TaskStage::Closed)
                && matches!(
                    a.status,
                    TaskStatus::Created
                        | TaskStatus::Queued
                        | TaskStatus::Running
                        | TaskStatus::Waiting
                        | TaskStatus::Blocked
                        | TaskStatus::ReadyForReview
                );
            let b_active = b.stage != Some(TaskStage::Closed)
                && matches!(
                    b.status,
                    TaskStatus::Created
                        | TaskStatus::Queued
                        | TaskStatus::Running
                        | TaskStatus::Waiting
                        | TaskStatus::Blocked
                        | TaskStatus::ReadyForReview
                );
            b_active
                .cmp(&a_active)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        roots.first().map(|t| t.task_id.clone())
    }

    pub fn post_project_swarm_board_message(
        self: &Arc<Self>,
        project_id: &str,
        root_task_id: Option<&str>,
        text: &str,
        explicit_mentions: &[String],
    ) -> Result<Value, KernelError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid(
                "向 Swarm Board 发送消息时 text 不能为空".into(),
            ));
        }
        let target_root = match root_task_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(rid) => rid.to_string(),
            None => self.resolve_project_swarm_root_task_id(project_id).ok_or_else(|| {
                KernelError::Invalid(format!(
                    "项目 `{project_id}` 暂无可关联的 Swarm 根任务，请先派发任务或指定 rootTaskId"
                ))
            })?,
        };
        let root_proj = self
            .get_task(&target_root)
            .ok_or_else(|| KernelError::UnknownTask(target_root.clone()))?
            .snapshot
            .project_id
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
        if ha_types::canonical_project_id(&root_proj) != ha_types::canonical_project_id(project_id) {
            return Err(KernelError::Invalid(format!(
                "Swarm 根任务 `{target_root}` 不属于项目 `{project_id}`"
            )));
        }
        self.post_swarm_board_message(
            &target_root,
            None,
            "用户控制台",
            "human",
            "status",
            trimmed,
            explicit_mentions,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;

    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn swarm_board_mentions_screenshots_cursors_and_hot_model_switch_work_end_to_end() {
        let dir = TestRoot(
            std::env::temp_dir().join(format!("ha-swarm-board-{}", uuid::Uuid::new_v4().simple())),
        );
        std::fs::create_dir_all(&dir.0).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("swarm-board-test", dir.0.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

        let leader = rt
            .create_task(
                TaskCreateInput {
                    title: "Leader Goal".into(),
                    directive: "Coordinate workers".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    task_kind: Some(ha_types::TaskKind::Simple),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker A".into(),
                    directive: "Implement UI".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(ha_types::TaskKind::Simple),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let post1 = rt
            .post_swarm_board_message(
                &leader.task_id,
                Some(&leader.task_id),
                "Leader",
                "leader",
                "brief",
                &format!("@{} implement layout and attach screenshot", worker.task_id),
                &[],
            )
            .unwrap();
        assert_eq!(post1["seq"], 1);
        assert!(post1["wokenTaskIds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == &worker.task_id));

        let post2 = rt
            .post_swarm_board_message(
                &leader.task_id,
                Some(&worker.task_id),
                "Worker A",
                "worker",
                "progress",
                "@leader layout done.\nScreenshot: /tmp/shot-1.png | Layout fixed in both themes",
                &[],
            )
            .unwrap();
        assert_eq!(post2["seq"], 2);
        assert_eq!(post2["screenshots"].as_array().unwrap().len(), 1);
        assert!(post2["wokenTaskIds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == &leader.task_id));

        let since_1 = rt.read_swarm_board(&leader.task_id, Some(1), None, 20, true);
        assert_eq!(since_1["headSeq"], 2);
        assert_eq!(since_1["messages"].as_array().unwrap().len(), 1);
        assert_eq!(since_1["messages"][0]["seq"], 2);
        assert_eq!(since_1["screenshots"].as_array().unwrap().len(), 1);
        assert_eq!(since_1["roster"].as_array().unwrap().len(), 2);

        let exact_1 = rt.read_swarm_board(&leader.task_id, None, Some(&[1]), 20, false);
        assert_eq!(exact_1["messages"].as_array().unwrap().len(), 1);
        assert_eq!(exact_1["messages"][0]["seq"], 1);

        // Running task must be rejected by SWARM_MODEL_SWITCH_TABLE
        let running_err = rt
            .switch_task_model(
                &leader.task_id,
                &implicit,
                Some("rcc-anthropic"),
                Some("claude-test"),
                Some("should block running"),
                false,
            )
            .unwrap_err();
        assert!(running_err.to_string().contains("正在运行中的任务不允许热切模型"));

        // Non-running member verifies hot model switch preserves journal and updates provider/model cleanly
        let idle_member = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Idle Member".into(),
                    directive: "wait for model switch".into(),
                    project_id: Some("proj-sb".into()),
                    parent_task_id: Some(leader.task_id.clone()),
                    agent_key: Some(implicit.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let switched = rt
            .switch_task_model(
                &idle_member.task_id,
                &implicit,
                Some("rcc-anthropic"),
                Some("claude-test"),
                Some("quota fallback"),
                false,
            )
            .unwrap();
        assert_eq!(switched["providerId"], "rcc-anthropic");
        assert_eq!(switched["modelOverride"], "claude-test");
        let after_snap = rt.get_task(&idle_member.task_id).unwrap().snapshot;
        assert_eq!(after_snap.provider_id.as_deref(), Some("rcc-anthropic"));
        assert_eq!(after_snap.model_override.as_deref(), Some("claude-test"));
    }
}
