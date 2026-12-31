use crate::KernelRuntime;
use crate::RecordTaskInput;
use ha_operators::project_center_op::{
    evaluate_swarm_board_wake, evaluate_swarm_model_switch, is_board_interrupt_kind,
    SwarmBoardWakeAction, SwarmBoardWakeFacts, SwarmModelSwitchAction, SwarmModelSwitchFacts,
};
use ha_types::{KernelError, TaskSnapshot, TaskStage, TaskStatus};
use pipeline_runtime::operators::parse_gate;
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

fn strip_code_spans_for_mentions(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 < bytes.len() && bytes[i] == b'`' && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
            i += 3;
            while i < bytes.len() {
                if i + 2 < bytes.len()
                    && bytes[i] == b'`'
                    && bytes[i + 1] == b'`'
                    && bytes[i + 2] == b'`'
                {
                    i += 3;
                    break;
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if bytes[i] == b'`' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'`' && bytes[i] != b'\n' {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_valid_board_mention_token(token: &str) -> bool {
    if ha_operators::runtime_wire_op::is_swarm_board_role_mention_token(token) {
        return true;
    }
    if token.starts_with("task-") && token.len() > 5 {
        return true;
    }
    if token.contains(':') && token.len() > 3 {
        return true;
    }
    for prefix in ["w", "lead", "reviewer", "auditor"] {
        if let Some(rest) = token.strip_prefix(prefix) {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn parse_board_mentions(text: &str) -> Vec<String> {
    let scrubbed = strip_code_spans_for_mentions(text);
    let mut mentions = Vec::new();
    let bytes = scrubbed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let preceded_by_word = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || matches!(bytes[i - 1], b'.' | b'_' | b'-' | b'/'));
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
            if !preceded_by_word && end > start {
                let token = scrubbed[start..end].to_ascii_lowercase();
                if is_valid_board_mention_token(&token)
                    && !mentions.iter().any(|existing| existing == &token)
                {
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
        return if t.is_tech_master_mode() { "tech_master" } else { "leader" };
    }
    ha_operators::runtime_policy_tables::swarm_member_role_tag(t.policy_subagent_role())
}

pub(crate) fn assign_swarm_member_aliases(
    members: &[TaskSnapshot],
    root_task_id: &str,
) -> BTreeMap<String, String> {
    let lead_total = members
        .iter()
        .filter(|m| {
            m.task_id != root_task_id
                && ha_operators::runtime_wire_op::is_swarm_lead_role_tag(role_tag_for_member(
                    m,
                    root_task_id,
                ))
        })
        .count();
    let reviewer_total = members
        .iter()
        .filter(|m| m.task_id != root_task_id && role_tag_for_member(m, root_task_id) == "reviewer")
        .count();
    let auditor_total = members
        .iter()
        .filter(|m| m.task_id != root_task_id && role_tag_for_member(m, root_task_id) == "auditor")
        .count();
    let mut lead_idx = 0usize;
    let mut worker_idx = 0usize;
    let mut reviewer_idx = 0usize;
    let mut auditor_idx = 0usize;
    let mut map = BTreeMap::new();
    for m in members {
        if m.task_id == root_task_id {
            map.insert(m.task_id.clone(), "leader".to_string());
            continue;
        }
        let alias = match ha_operators::runtime_wire_op::classify_swarm_member_alias_bucket(
            role_tag_for_member(m, root_task_id),
        ) {
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Lead => {
                lead_idx += 1;
                if lead_total <= 1 {
                    "lead".to_string()
                } else {
                    format!("lead{lead_idx}")
                }
            }
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Reviewer => {
                reviewer_idx += 1;
                if reviewer_total <= 1 {
                    "reviewer".to_string()
                } else {
                    format!("reviewer{reviewer_idx}")
                }
            }
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Auditor => {
                auditor_idx += 1;
                if auditor_total <= 1 {
                    "auditor".to_string()
                } else {
                    format!("auditor{auditor_idx}")
                }
            }
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Worker => {
                worker_idx += 1;
                format!("w{worker_idx}")
            }
        };
        map.insert(m.task_id.clone(), alias);
    }
    map
}

fn task_matches_mention_list(
    t: &TaskSnapshot,
    root_task_id: &str,
    alias_opt: Option<&str>,
    mentions: &[String],
) -> bool {
    let id_low = t.task_id.to_ascii_lowercase();
    let role_tag = role_tag_for_member(t, root_task_id);
    let agent_low = t
        .agent_key
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let is_leader_like = t.task_id == root_task_id || role_tag == "leader" || role_tag == "lead";
    mentions.iter().any(|m| {
        m == &id_low
            || alias_opt.is_some_and(|a| m.eq_ignore_ascii_case(a))
            || m == role_tag
            || (is_leader_like
                && ha_operators::runtime_wire_op::is_swarm_board_leader_like_mention(m.as_str()))
            || (!agent_low.is_empty() && m == &agent_low)
    })
}

fn entry_matches_member(
    entry: &ha_types::JournalEntry,
    t: &TaskSnapshot,
    root_task_id: &str,
    alias_opt: Option<&str>,
) -> bool {
    let from_tid = entry
        .data
        .get("fromTaskId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if from_tid == t.task_id {
        return false;
    }
    let kind = entry
        .data
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("progress");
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
    let direct_mention = task_matches_mention_list(t, root_task_id, alias_opt, &mentions);
    let is_all = mentions.iter().any(|m| m == "all");
    let wake_any = t.wake_on_board.as_deref() == Some("any");
    direct_mention || (is_board_interrupt_kind(kind) && (is_all || wake_any))
}

impl KernelRuntime {
    pub(crate) fn swarm_board_path(&self, root_task_id: &str) -> PathBuf {
        self.config
            .data_root
            .join("swarm-boards")
            .join(format!("{}.jsonl", sanitize_board_token(root_task_id)))
    }

    pub fn resolve_swarm_root_task_id(&self, task_id: &str) -> String {
        let trimmed = task_id.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let st = self.read_scheduler();
        let mut cur = ha_types::task_ancestry_root(&st.tasks, trimmed, 32);
        if st.tasks.contains_key(&cur) {
            return cur;
        }
        let mut seen = HashSet::from([cur.clone()]);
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
            cur = ha_types::task_ancestry_root(&st.tasks, &pid, 32);
        }
        cur
    }

    pub fn collect_swarm_member_tasks(&self, root_task_id: &str) -> Vec<TaskSnapshot> {
        let st = self.read_scheduler();
        let mut members: Vec<TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| !t.archived && (t.task_id == root_task_id || self.is_task_under_root(&st.tasks, t, root_task_id)))
            .map(|v| v.as_ref().clone())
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
        tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
        task: &TaskSnapshot,
        root_task_id: &str,
    ) -> bool {
        ha_types::task_has_ancestor(tasks, task, root_task_id, 32)
    }

    pub fn post_swarm_board_message(
        self: &Arc<Self>,
        root_task_id: &str,
        (from_task_id, from_name, from_role): (Option<&str>, &str, &str),
        (kind, text): (&str, &str),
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
        if let Some(ftid) = parse_gate::first_non_empty(&[from_task_id.as_deref()]) {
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
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let active_set = {
            let st = self.read_scheduler();
            st.active.clone()
        };
        let is_interrupt_kind = is_board_interrupt_kind(kind);
        let is_broadcast_all = mentions.iter().any(|m| m == "all");
        let mut woken_task_ids = Vec::new();
        let mut queued_task_ids = Vec::new();
        let mut escalated_closed_mentions = Vec::new();
        let mut cursor_updates: Vec<(String, u64)> = Vec::new();

        for member in &members {
            let is_self_author = from_task_id.is_some_and(|fid| fid == member.task_id);
            let is_closed = member.archived
                || member.stage == Some(TaskStage::Closed)
                || member.status.is_terminal();
            let is_actively_running = active_set.contains(&member.task_id);
            let member_alias = aliases.get(&member.task_id).map(String::as_str);
            let is_explicitly_mentioned =
                task_matches_mention_list(member, &clean_root, member_alias, &mentions);
            let wake_on_any = member.wake_on_board.as_deref() == Some("any");

            let action = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind,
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
                SwarmBoardWakeAction::EscalateClosedMentionToLeader => {
                    let closed_alias = member_alias.unwrap_or(member.task_id.as_str());
                    if from_task_id != Some(clean_root.as_str()) {
                        if let Some(leader) = members.iter().find(|m| m.task_id == clean_root) {
                            let leader_closed = leader.archived
                                || leader.stage == Some(TaskStage::Closed)
                                || leader.status.is_terminal();
                            if !leader_closed {
                                let fb_ev_id = format!(
                                    "board:{}:{}:closed-fallback:{}",
                                    clean_root, entry.seq, member.task_id
                                );
                                let fb_msg = format!(
                                    "[Swarm Board 终态成员提及回退] 消息 #{} 提及的 @{}（`{}`）已处于终态关闭，框架已自动回退由 @leader（`{}`）协调接管：\n{}",
                                    entry.seq, closed_alias, member.task_id, clean_root, trimmed
                                );
                                if active_set.contains(&clean_root) {
                                    if let Ok(Some(_)) = self.record_task_input_with_event_id(
                                        RecordTaskInput {
                                            task_id: &clean_root,
                                            text: &fb_msg,
                                            source: "swarm_board",
                                            raw_user_text: None,
                                            images: &[],
                                            use_directive_field: false,
                                            delivery_event_id: Some(&fb_ev_id),
                                        },
                                    ) {
                                        let _deferred = self.defer_requeue_if_active(&clean_root);
                                        if !queued_task_ids.iter().any(|x| x == &clean_root) {
                                            queued_task_ids.push(clean_root.clone());
                                        }
                                    }
                                } else if let Ok(true) = self.wake_task_with_correlated_input(
                                    &clean_root,
                                    &fb_msg,
                                    "swarm_board_closed_mention_fallback",
                                    Some(&format!(
                                        "Swarm Board #{} @{} 已终态，回退 @leader 协调",
                                        entry.seq, closed_alias
                                    )),
                                    "swarm_board",
                                    Some(&fb_ev_id),
                                ) {
                                    if !woken_task_ids.iter().any(|x| x == &clean_root) {
                                        woken_task_ids.push(clean_root.clone());
                                    }
                                }
                                escalated_closed_mentions.push(json!({
                                    "mentionedTaskId": member.task_id,
                                    "alias": format!("@{closed_alias}"),
                                    "escalatedToLeaderTaskId": clean_root,
                                }));
                            }
                        }
                    }
                }
                SwarmBoardWakeAction::DeferRequeueIfRunning => {
                    if let Ok(Some(_)) = self.record_task_input_with_event_id(RecordTaskInput {
                        task_id: &member.task_id,
                        text: &wake_msg,
                        source: "swarm_board",
                        raw_user_text: None,
                        images: &[],
                        use_directive_field: false,
                        delivery_event_id: Some(&ev_id),
                    }) {
                        let _deferred = self.defer_requeue_if_active(&member.task_id);
                        match self.append_task_board_cursor_journal(&member.task_id, entry.seq) {
                            Ok(true) => cursor_updates.push((member.task_id.clone(), entry.seq)),
                            Ok(false) => {}
                            Err(err) => eprintln!(
                                "[swarm-board] record_task_board_cursor {}: {err}",
                                member.task_id
                            ),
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

        if let Some(ftid) = parse_gate::first_non_empty(&[from_task_id.as_deref()]) {
            match self.append_task_board_cursor_journal(ftid, entry.seq) {
                Ok(true) => cursor_updates.push((ftid.to_string(), entry.seq)),
                Ok(false) => {}
                Err(err) => eprintln!("[swarm-board] record_task_board_cursor sender {ftid}: {err}"),
            }
        }
        if !cursor_updates.is_empty() {
            let mut st = self.write_scheduler();
            for (tid, seq) in cursor_updates {
                if let Some(snap) = st.tasks.get_mut(&tid) {
                    let snap = Arc::make_mut(snap);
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
            "escalatedClosedMentions": escalated_closed_mentions,
        }))
    }

    pub fn post_swarm_division_of_labor_roster(
        self: &Arc<Self>,
        root_task_id: &str,
        author_task_id: &str,
        author_name: &str,
        author_role: &str,
        header_label: &str,
    ) {
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        if clean_root.is_empty() {
            return;
        }
        let members = self.collect_swarm_member_tasks(&clean_root);
        if members.len() <= 1 {
            return;
        }
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let mut lines = vec![format!("[{header_label}] 当前 Swarm 分工花名册（可直接 @别名 实时协同）：")];
        for m in &members {
            let alias = aliases
                .get(&m.task_id)
                .map(String::as_str)
                .unwrap_or(m.task_id.as_str());
            let role_tag = role_tag_for_member(m, &clean_root);
            let scope_str = if m.write_scope.is_empty() {
                "workspace".to_string()
            } else {
                m.write_scope.join(",")
            };
            lines.push(format!(
                "- `@{alias}` (`{}` | role={role_tag} | scope={scope_str}): {}",
                m.task_id, m.title
            ));
        }
        let text = lines.join("\n");
        if let Err(err) = self.post_swarm_board_message(
            &clean_root,
            (Some(author_task_id), author_name, author_role),
            ("note", &text),
            &[],
        ) {
            eprintln!("[swarm-board] post division-of-labor roster {clean_root}: {err}");
        }
    }

    pub(crate) fn build_swarm_board_delta_tail(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
    ) -> Option<(u64, String)> {
        let clean_root = self.resolve_swarm_root_task_id(task_id);
        if clean_root.is_empty() {
            return None;
        }
        let board_path = self.swarm_board_path(&clean_root);
        if task_id == clean_root && !board_path.exists() {
            return None;
        }
        let all_entries = self.store.replay(&board_path);
        let head_seq = all_entries.last().map(|e| e.seq).unwrap_or(0);
        let seen_seq = snap.last_board_seq.unwrap_or(0);
        if head_seq == 0 || head_seq <= seen_seq {
            return None;
        }
        let members = self.collect_swarm_member_tasks(&clean_root);
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let roster_summary: Vec<String> = members
            .iter()
            .filter(|m| !m.archived)
            .map(|m| {
                let alias = aliases
                    .get(&m.task_id)
                    .map(String::as_str)
                    .unwrap_or(m.task_id.as_str());
                let scope_part = if m.write_scope.is_empty() {
                    String::new()
                } else {
                    format!(" scope={}", m.write_scope.join(","))
                };
                format!("@{alias}({}:{:?}{scope_part})", m.task_id, m.status)
            })
            .collect();
        let unseen: Vec<&ha_types::JournalEntry> = all_entries
            .iter()
            .filter(|e| e.seq > seen_seq)
            .collect();
        let tail_start = unseen.len().saturating_sub(8);
        let mut lines = vec![format!(
            "<swarm-board-delta rootTaskId=\"{clean_root}\" sinceSeq=\"{seen_seq}\" headSeq=\"{head_seq}\">",
        )];
        if !roster_summary.is_empty() {
            lines.push(format!("Active Roster: {}", roster_summary.join(" | ")));
        }
        for e in &unseen[tail_start..] {
            let from_tid = e.data.get("fromTaskId").and_then(Value::as_str).unwrap_or("");
            let from_alias = aliases
                .get(from_tid)
                .map(|a| format!("@{a}"))
                .or_else(|| {
                    e.data
                        .get("fromName")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| "member".to_string());
            let kind = e.data.get("kind").and_then(Value::as_str).unwrap_or("note");
            let raw_text = e.data.get("text").and_then(Value::as_str).unwrap_or("");
            let collapsed = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
            let clipped = parse_gate::truncate_chars(&collapsed, 300, "...").0;
            lines.push(format!("- [#{seq} {from_alias} · {kind}] {clipped}", seq = e.seq));
        }
        lines.push("</swarm-board-delta>".to_string());
        Some((head_seq, lines.join("\n")))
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
            let mut st = self.write_scheduler();
            if let Some(snap) = st.tasks.get_mut(task_id) {
                let snap = Arc::make_mut(snap);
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
        self.read_swarm_board_filtered(
            root_task_id,
            since,
            seqs,
            limit,
            include_roster,
            None,
            None,
        )
    }

    pub fn read_swarm_board_filtered(
        &self,
        root_task_id: &str,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: usize,
        include_roster: bool,
        kind_filter: Option<&str>,
        from_task_id_filter: Option<&str>,
    ) -> Value {
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let all_entries = self.store.replay(&self.swarm_board_path(&clean_root));
        let head_seq = all_entries.last().map(|e| e.seq).unwrap_or(0);
        let bounded_limit = limit.clamp(1, 100);
        let norm_kind = kind_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let norm_from = from_task_id_filter
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut latest_notes_by_task: serde_json::Map<String, Value> = serde_json::Map::new();
        for e in &all_entries {
            let k = e
                .data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("progress")
                .trim()
                .to_ascii_lowercase();
            if k != "note" && k != "progress" {
                continue;
            }
            let Some(ftid) = e
                .data
                .get("fromTaskId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let entry_val = json!({
                "seq": e.seq,
                "ts": e.ts,
                "kind": k,
                "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
            });
            latest_notes_by_task.insert(ftid.to_string(), entry_val);
        }

        let filtered: Vec<&ha_types::JournalEntry> = all_entries
            .iter()
            .filter(|e| {
                if let Some(ref want_kind) = norm_kind {
                    let got = e
                        .data
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("progress")
                        .trim()
                        .to_ascii_lowercase();
                    if got != *want_kind {
                        return false;
                    }
                }
                if let Some(want_from) = norm_from {
                    let got = e
                        .data
                        .get("fromTaskId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if got != want_from {
                        return false;
                    }
                }
                true
            })
            .collect();

        let selected: Vec<&ha_types::JournalEntry> = if let Some(exact_seqs) = seqs.filter(|s| !s.is_empty()) {
            filtered
                .into_iter()
                .filter(|e| exact_seqs.contains(&e.seq))
                .collect()
        } else if let Some(cursor) = since {
            filtered
                .into_iter()
                .filter(|e| e.seq > cursor)
                .take(bounded_limit)
                .collect()
        } else {
            let start = filtered.len().saturating_sub(bounded_limit);
            filtered[start..].to_vec()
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
            "latestNotesByTask": Value::Object(latest_notes_by_task.clone()),
        });

        if include_roster {
            let members = self.collect_swarm_member_tasks(&clean_root);
            let aliases = assign_swarm_member_aliases(&members, &clean_root);
            let st = self.read_scheduler();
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
                    let latest_note = latest_notes_by_task
                        .get(&m.task_id)
                        .cloned()
                        .unwrap_or(Value::Null);
                    let alias_tag = aliases
                        .get(&m.task_id)
                        .map(|a| format!("@{a}"))
                        .unwrap_or_else(|| format!("@{}", m.task_id));
                    json!({
                        "taskId": m.task_id,
                        "alias": alias_tag,
                        "title": m.title,
                        "role": role_tag_for_member(&m, &clean_root),
                        "writeScope": m.write_scope,
                        "agentKey": m.agent_key,
                        "state": state_str,
                        "status": eff_status,
                        "providerId": m.provider_id,
                        "model": m.model_override,
                        "parkedOn": m.waiting_question.clone().or(m.progress_note.clone()),
                        "lastBoardSeq": m.last_board_seq,
                        "wakeOnBoard": m.wake_on_board.clone().unwrap_or_else(|| "mentions".into()),
                        "lastPostSeq": last_post.map(|e| e.seq),
                        "latestNote": latest_note,
                    })
                })
                .collect();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("roster".into(), Value::Array(roster));
            }
        }
        out
    }

    pub fn read_project_swarm_board_filtered(
        &self,
        project_id: &str,
        root_task_id: Option<&str>,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: usize,
        include_roster: bool,
        kind_filter: Option<&str>,
        from_task_id_filter: Option<&str>,
    ) -> Value {
        let explicit_root = root_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let resolved_root = explicit_root
            .clone()
            .or_else(|| self.resolve_project_swarm_root_task_id(project_id));
        let Some(primary_root) = resolved_root else {
            return json!({
                "ok": true,
                "rootTaskId": Value::Null,
                "headSeq": 0,
                "totalMessages": 0,
                "messages": [],
                "screenshots": [],
                "roster": [],
                "latestNotesByTask": {},
            });
        };
        let mut out = self.read_swarm_board_filtered(
            &primary_root,
            since,
            seqs,
            limit,
            include_roster,
            kind_filter,
            from_task_id_filter,
        );
        if explicit_root.is_none() {
            let canon = ha_types::canonical_project_id(project_id);
            let mut extra_roots: Vec<String> = {
                let st = self.read_scheduler();
                let mut candidates: Vec<(String, String)> = st
                    .tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && t.parent_task_id.is_none()
                            && t.task_id != primary_root
                            && ha_types::canonical_project_id(
                                t.project_id
                                    .as_deref()
                                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                            ) == canon
                    })
                    .map(|t| (t.updated_at.clone(), t.task_id.clone()))
                    .collect();
                candidates.sort_by(|a, b| b.0.cmp(&a.0));
                candidates.into_iter().take(16).map(|(_, id)| id).collect()
            };
            extra_roots.retain(|rid| self.swarm_board_path(rid).exists());
            if let Some(merged_notes) = out
                .get_mut("latestNotesByTask")
                .and_then(Value::as_object_mut)
            {
                for rid in extra_roots {
                    let entries = self.store.replay(&self.swarm_board_path(&rid));
                    for e in entries {
                        let k = e
                            .data
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("progress")
                            .trim()
                            .to_ascii_lowercase();
                        if k != "note" && k != "progress" {
                            continue;
                        }
                        let Some(ftid) = e
                            .data
                            .get("fromTaskId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let replace = match merged_notes.get(ftid) {
                            None => true,
                            Some(prev) => {
                                let prev_ts = prev.get("ts").and_then(Value::as_str).unwrap_or("");
                                let prev_seq = prev.get("seq").and_then(Value::as_u64).unwrap_or(0);
                                e.ts.as_str() > prev_ts || (e.ts.as_str() == prev_ts && e.seq > prev_seq)
                            }
                        };
                        if replace {
                            merged_notes.insert(
                                ftid.to_string(),
                                json!({
                                    "seq": e.seq,
                                    "ts": e.ts,
                                    "kind": k,
                                    "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                                    "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                                    "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
                                }),
                            );
                        }
                    }
                }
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
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let members = self.collect_swarm_member_tasks(&clean_root);
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let alias_opt = aliases.get(&member.task_id).map(String::as_str);
        let entries = self.store.replay(&self.swarm_board_path(&clean_root));
        entries
            .into_iter()
            .filter(|e| e.seq > since_seq && entry_matches_member(e, member, &clean_root, alias_opt))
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
        let clean_pid = parse_gate::first_non_empty(&[provider_id.as_deref()]);
        let clean_model = parse_gate::first_non_empty(&[model_override.as_deref()]);

        let is_closed = snap.archived || snap.stage == Some(TaskStage::Closed);
        let eff_status = {
            let st = self.read_scheduler();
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
                let st = self.read_provider();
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
        data.insert(
            "overrideSource".into(),
            Value::String("explicit_task".to_string()),
        );

        self.store
            .append(&self.store.journal_path(task_id), "task.model_switched", data)?;
        let rebuilt = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        self.write_scheduler()
            .tasks
            .insert(task_id.to_string(), Arc::new(rebuilt.clone()));
        self.bump_tasks_version();
        self.bump_provider_routing_epoch();
        self.emit_task_model_switched(
            task_id,
            json!({
                "providerId": rebuilt.provider_id,
                "modelOverride": rebuilt.model_override,
                "reason": clean_reason,
            }),
        );

        let root_id = self.resolve_swarm_root_task_id(task_id);
        if self.swarm_board_path(&root_id).exists() || task_id != root_id {
            if let Err(err) = self.post_swarm_board_message(
                &root_id,
                (Some(task_id), actor, "coordinator"),
                (
                    "note",
                    &format!(
                        "已将 @{} 切换至 provider={} model={}（原因：{}）",
                        task_id,
                        rebuilt.provider_id.as_deref().unwrap_or("default"),
                        rebuilt.model_override.as_deref().unwrap_or("default"),
                        clean_reason
                    ),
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
        let st = self.read_scheduler();
        let mut roots: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.is_none()
                    && !ha_operators::shared_chips::shared_main_session_classifier(t)
                    && ha_types::canonical_project_id(
                        t.project_id
                            .as_deref()
                            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                    ) == canon
            })
            .map(|v| v.as_ref())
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
                .map(|v| v.as_ref())
                .collect();
        }
        roots.sort_by(|a, b| {
            let a_active = a.stage != Some(TaskStage::Closed) && a.status.is_live();
            let b_active = b.stage != Some(TaskStage::Closed) && b.status.is_live();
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
        let target_root = match parse_gate::first_non_empty(&[root_task_id.as_deref()]) {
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
            (None, "用户控制台", "human"),
            ("status", trimmed),
            explicit_mentions,
        )
    }
}
