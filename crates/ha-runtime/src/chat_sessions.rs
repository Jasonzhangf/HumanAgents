//! Authoritative owner for multi-session & CEO main/sub-session ledger (`sessions/chat-sessions.json`).
//!
//! Policy is driven exclusively by `ha_types::CHAT_SESSION_ROLE_POLICY_TABLE`:
//! - `global:ceo`: unique main session (`"main"`) + optional sub-sessions (`isSubSession=true`).
//!   Omitting `sessionId` ALWAYS resolves back to `"main"`. Main cannot be archived/deleted.
//! - `<project>:explicit`: full multi-session support with independent
//!   chat journals, queued prompts, and concurrent execution slots. Omitting `sessionId` resolves
//!   to the last active non-archived session (or `"main"`).

use crate::KernelRuntime;
use ha_types::{
    atomic_fs::atomic_write_str_creating_parent, effective_session_slot_key, is_main_session_id,
    is_sole_main_session_agent_key, is_sole_main_session_policy, is_user_facing_session_agent_key,
    lookup_chat_session_role_policy_by_key, normalize_session_id, project_id_from_agent_key,
    validate_session_id, ChatSessionDefaultEntryMode, ChatSessionRecord, KernelError,
    DEFAULT_MAIN_SESSION_ID,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use pipeline_runtime::operators::parse_gate;

const CHAT_SESSIONS_FILENAME: &str = "chat-sessions.json";
const MAX_TITLE_CHARS: usize = 36;
const MAX_PREVIEW_CHARS: usize = 72;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatSessionLedger {
    #[serde(default)]
    pub sessions: BTreeMap<String, ChatSessionRecord>,
    #[serde(default)]
    pub last_active_by_agent: BTreeMap<String, String>,
    /// Single External Ingress ownership per transferable multi-session agent key
    /// (`<project>:explicit`, `<project>:tech_master`). External role-addressed deliveries
    /// (`comm.send`, wakeups) route EXCLUSIVELY to this session.
    #[serde(default)]
    pub external_ingress_by_agent: BTreeMap<String, String>,
}

fn ledger_path(data_root: &Path) -> PathBuf {
    data_root.join("sessions").join(CHAT_SESSIONS_FILENAME)
}

fn session_ledger_key(agent_key: &str, session_id: &str) -> String {
    format!("{agent_key}#{session_id}")
}

fn default_session_title(is_main: bool, is_sub_session: bool) -> String {
    ha_operators::runtime_policy_tables::default_chat_session_title(is_main, is_sub_session).to_string()
}

fn is_placeholder_title(title: &str) -> bool {
    ha_operators::runtime_policy_tables::is_placeholder_chat_session_title(title)
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for ch in collapsed.chars().take(max_chars) {
        out.push(ch);
    }
    out.trim().to_string()
}

fn find_case_insensitive_char_range(haystack: &str, needle_lower: &str) -> Option<(usize, usize)> {
    if needle_lower.is_empty() {
        return None;
    }
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let hay_lower_chars: Vec<(usize, char)> = haystack
        .chars()
        .enumerate()
        .flat_map(|(idx, ch)| ch.to_lowercase().map(move |lc| (idx, lc)))
        .collect();
    if needle_chars.len() > hay_lower_chars.len() {
        return None;
    }
    for start in 0..=(hay_lower_chars.len() - needle_chars.len()) {
        if (0..needle_chars.len()).all(|k| hay_lower_chars[start + k].1 == needle_chars[k]) {
            let char_start = hay_lower_chars[start].0;
            let char_end = hay_lower_chars[start + needle_chars.len() - 1].0 + 1;
            return Some((char_start, char_end));
        }
    }
    None
}

fn extract_body_snippet(content: &str, query_lower: &str, radius_chars: usize) -> Option<String> {
    if query_lower.is_empty() {
        return None;
    }
    let single = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if !single.to_lowercase().contains(query_lower) {
        return None;
    }
    let (match_start, match_end) = find_case_insensitive_char_range(&single, query_lower)?;
    let chars: Vec<char> = single.chars().collect();
    let total = chars.len();
    let win_start = match_start.saturating_sub(radius_chars);
    let win_end = match_end.saturating_add(radius_chars).min(total);
    let mut snippet = String::new();
    if win_start > 0 {
        snippet.push('…');
    }
    for ch in &chars[win_start..win_end] {
        snippet.push(*ch);
    }
    if win_end < total {
        snippet.push('…');
    }
    Some(snippet)
}

/// Single authoritative owner for the `sessions/chat-sessions.json` ledger.
///
/// All mutations are copy-on-write and atomically persisted before becoming visible in memory:
/// a failed mutation or failed disk write never leaves in-memory session state ahead of disk.
pub(crate) struct ChatSessionStore {
    path: PathBuf,
    ledger: RwLock<ChatSessionLedger>,
}

impl ChatSessionStore {
    pub(crate) fn load(data_root: &Path) -> Self {
        let path = ledger_path(data_root);
        let ledger = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<ChatSessionLedger>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            ledger: RwLock::new(ledger),
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, ChatSessionLedger> {
        self.ledger.read().unwrap_or_else(|e| e.into_inner())
    }

    fn persist(&self, ledger: &ChatSessionLedger) -> Result<(), KernelError> {
        let body = serde_json::to_string_pretty(ledger)
            .map_err(|e| KernelError::Invalid(format!("serialize chat-sessions.json failed: {e}")))?;
        atomic_write_str_creating_parent(&self.path, &body).map_err(|e| {
            KernelError::Io(std::io::Error::other(format!(
                "save chat-sessions.json failed: {e}"
            )))
        })
    }

    fn update<F, R>(&self, mutate: F) -> Result<R, KernelError>
    where
        F: FnOnce(&mut ChatSessionLedger) -> Result<R, KernelError>,
    {
        let mut guard = self.ledger.write().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.clone();
        let out = mutate(&mut next)?;
        self.persist(&next)?;
        *guard = next;
        Ok(out)
    }

    fn update_best_effort<F, R>(&self, label: &str, mutate: F)
    where
        F: FnOnce(&mut ChatSessionLedger) -> Result<R, KernelError>,
    {
        if let Err(err) = self.update(mutate) {
            eprintln!("[ha-runtime][chat_sessions] {label} save failed: {err}");
        }
    }
}

fn summarize_legacy_journal(entries: &[ha_types::JournalEntry]) -> (Option<String>, Option<String>, usize, Option<String>, Option<String>) {
    let mut first_user: Option<String> = None;
    let mut last_preview: Option<String> = None;
    let mut count = 0usize;
    let mut first_ts: Option<String> = None;
    let mut last_ts: Option<String> = None;
    for e in entries {
        if first_ts.is_none() && !e.ts.trim().is_empty() {
            first_ts = Some(e.ts.clone());
        }
        if !e.ts.trim().is_empty() {
            last_ts = Some(e.ts.clone());
        }
        if e.kind == "chat.message" {
            let role = e.data.get("role").and_then(Value::as_str).unwrap_or("");
            let content = e
                .data
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                continue;
            }
            count += 1;
            if first_user.is_none() && role == "user" {
                let title = sanitize_single_line(content, MAX_TITLE_CHARS);
                if !title.is_empty() {
                    first_user = Some(title);
                }
            }
            let preview = sanitize_single_line(content, MAX_PREVIEW_CHARS);
            if !preview.is_empty() {
                last_preview = Some(preview);
            }
        }
    }
    (first_user, last_preview, count, first_ts, last_ts)
}

impl KernelRuntime {
    pub(crate) fn session_policy_json(agent_key: &str) -> Value {
        let p = lookup_chat_session_role_policy_by_key(agent_key);
        serde_json::to_value(p).unwrap_or_else(|_| json!({}))
    }

    fn resolve_external_ingress_in_ledger(
        ledger: &ChatSessionLedger,
        agent_key: &str,
    ) -> String {
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        if !policy.transferable_single_ingress {
            return DEFAULT_MAIN_SESSION_ID.to_string();
        }
        if let Some(ingress) = ledger.external_ingress_by_agent.get(agent_key) {
            let key = session_ledger_key(agent_key, ingress);
            match ledger.sessions.get(&key) {
                Some(rec) if !rec.archived => return ingress.clone(),
                None if is_main_session_id(ingress) => return DEFAULT_MAIN_SESSION_ID.to_string(),
                _ => {}
            }
        }
        if let Some(last) = ledger.last_active_by_agent.get(agent_key) {
            let key = session_ledger_key(agent_key, last);
            if let Some(rec) = ledger.sessions.get(&key) {
                if !rec.archived {
                    return last.clone();
                }
            }
        }
        ledger
            .sessions
            .values()
            .filter(|rec| rec.agent_key == agent_key && !rec.archived)
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.session_id.cmp(&b.session_id)))
            .map(|rec| rec.session_id.clone())
            .unwrap_or_else(|| DEFAULT_MAIN_SESSION_ID.to_string())
    }

    pub fn resolve_external_ingress_session_id(&self, agent_key: &str) -> String {
        let ledger = self.chat_sessions.read();
        Self::resolve_external_ingress_in_ledger(&ledger, agent_key)
    }

    pub(crate) fn ingress_transfer_prompt_payload(
        &self,
        agent_key: &str,
        target_session_id: &str,
    ) -> (bool, Value) {
        let ledger = self.chat_sessions.read();
        let cur_sid = Self::resolve_external_ingress_in_ledger(&ledger, agent_key);
        let cur_key = session_ledger_key(agent_key, &cur_sid);
        let cur_rec = ledger.sessions.get(&cur_key);
        let cur_exists_active = cur_rec.is_some_and(|r| !r.archived)
            || (is_main_session_id(&cur_sid)
                && self
                    .chat_path_for_session(Some(agent_key), Some(DEFAULT_MAIN_SESSION_ID))
                    .is_file());
        let has_other_active_ingress = cur_sid != target_session_id && cur_exists_active;
        let cur_title = cur_rec
            .map(|r| r.title.clone())
            .unwrap_or_else(|| default_session_title(is_main_session_id(&cur_sid), false));
        let target_key = session_ledger_key(agent_key, target_session_id);
        let target_title = ledger
            .sessions
            .get(&target_key)
            .map(|r| r.title.clone())
            .unwrap_or_else(|| default_session_title(is_main_session_id(target_session_id), false));
        let payload = json!({
            "ok": true,
            "requiresIngressTransferConfirmation": true,
            "agentKey": agent_key,
            "targetSessionId": target_session_id,
            "targetTitle": target_title,
            "currentIngressSessionId": cur_sid,
            "currentIngressTitle": cur_title,
        });
        (has_other_active_ingress, payload)
    }

    pub fn resolve_effective_session_id(
        &self,
        agent_key: &str,
        requested_session_id: Option<&str>,
    ) -> String {
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        // Single-session interactive roles (CEO / project explicit / tech_master) have one
        // canonical active session. Stale client requests carrying an old sub-session id must
        // never split follow-up deliveries away from that unique main session.
        if policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain {
            return DEFAULT_MAIN_SESSION_ID.to_string();
        }
        if let Some(raw) = parse_gate::first_non_empty(&[requested_session_id.as_deref()]) {
            let sid = normalize_session_id(Some(raw));
            if policy.mode == ha_types::ChatSessionRolePolicyMode::SingleActive {
                let known_record = self
                    .chat_sessions
                    .read()
                    .sessions
                    .contains_key(&session_ledger_key(agent_key, &sid));
                let legacy_main_exists = is_main_session_id(&sid)
                    && self
                        .chat_path_for_session(Some(agent_key), Some(&sid))
                        .exists();
                if known_record || legacy_main_exists {
                    return sid;
                }
                // Unknown/stale client session id (for example a deleted session) must not
                // split traffic or create a phantom session record; focus the active ingress.
                return self.resolve_external_ingress_session_id(agent_key);
            }
            return sid;
        }
        self.resolve_external_ingress_session_id(agent_key)
    }

    /// Archives every legacy non-main session ledger record owned by an interactive role
    /// (CEO / project explicit / tech_master). Historical chat journals stay on disk; only the
    /// ledger record is hidden so old `tkt-*` / `sess-*` entries never masquerade as active
    /// sessions under the single-session policy.
    pub(crate) fn archive_legacy_interactive_session_records(&self) {
        let mut stale: Vec<(String, String)> = Vec::new();
        {
            let ledger = self.chat_sessions.read();
            for rec in ledger.sessions.values() {
                let policy = lookup_chat_session_role_policy_by_key(&rec.agent_key);
                let stale_single_active = policy.mode
                    == ha_types::ChatSessionRolePolicyMode::SingleActive
                    && rec.session_id
                        != Self::resolve_external_ingress_in_ledger(&ledger, &rec.agent_key);
                if !rec.archived
                    && (!is_user_facing_session_agent_key(&rec.agent_key)
                        || stale_single_active
                        || (!is_main_session_id(&rec.session_id)
                            && crate::session_task_tags::is_interactive_role(&rec.agent_key)
                            && policy.mode != ha_types::ChatSessionRolePolicyMode::SingleActive))
                {
                    stale.push((rec.agent_key.clone(), rec.session_id.clone()));
                }
            }
        }
        if stale.is_empty() {
            return;
        }
        self.chat_sessions
            .update_best_effort("archive legacy non-main interactive sessions", |ledger| {
                for (agent_key, sid) in &stale {
                    let key = session_ledger_key(agent_key, sid);
                    if let Some(rec) = ledger.sessions.get_mut(&key) {
                        rec.archived = true;
                    }
                    if ledger.last_active_by_agent.get(agent_key).map(String::as_str)
                        == Some(sid.as_str())
                    {
                        ledger
                            .last_active_by_agent
                            .insert(agent_key.clone(), DEFAULT_MAIN_SESSION_ID.to_string());
                    }
                    if ledger.external_ingress_by_agent.get(agent_key).map(String::as_str)
                        == Some(sid.as_str())
                    {
                        ledger.external_ingress_by_agent.remove(agent_key);
                    }
                }
                Ok(())
            });
    }

    fn build_main_record_from_disk(&self, agent_key: &str) -> ChatSessionRecord {
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let now = chrono::Utc::now().to_rfc3339();
        let path = self.chat_path_for_session(Some(agent_key), Some(DEFAULT_MAIN_SESSION_ID));
        let (first_user, last_preview, count, first_ts, last_ts) = if path.is_file() {
            let raw = self.store.replay(&path);
            let folded = Self::fold_effective_chat_entries(raw);
            summarize_legacy_journal(&folded)
        } else {
            (None, None, 0, None, None)
        };
        let title = first_user
            .filter(|_| policy.mode != ha_types::ChatSessionRolePolicyMode::SingleMainWithSubs)
            .unwrap_or_else(|| "主会话".to_string());
        ChatSessionRecord {
            session_id: DEFAULT_MAIN_SESSION_ID.to_string(),
            agent_key: agent_key.to_string(),
            project_id: project_id_from_agent_key(agent_key).to_string(),
            role: policy.role_segment.to_string(),
            is_main: true,
            is_sub_session: false,
            title,
            created_at: first_ts.unwrap_or_else(|| now.clone()),
            updated_at: last_ts.unwrap_or(now),
            last_message_preview: last_preview,
            message_count: count,
            archived: false,
        }
    }

    pub fn ensure_session_record(
        &self,
        agent_key: &str,
        session_id: &str,
    ) -> Result<ChatSessionRecord, KernelError> {
        let sid = normalize_session_id(Some(session_id));
        let key = session_ledger_key(agent_key, &sid);
        {
            let ledger = self.chat_sessions.read();
            if let Some(existing) = ledger.sessions.get(&key) {
                return Ok(existing.clone());
            }
        }
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let rec = if is_main_session_id(&sid) {
            self.build_main_record_from_disk(agent_key)
        } else {
            let now = chrono::Utc::now().to_rfc3339();
            let is_sub = policy.allow_create_sub;
            ChatSessionRecord { session_id: sid.clone(), agent_key: agent_key.to_string(), project_id: project_id_from_agent_key(agent_key).to_string(), role: policy.role_segment.to_string(), is_main: false, is_sub_session: is_sub, title: default_session_title(false, is_sub), created_at: now.clone(), updated_at: now, last_message_preview: None, message_count: 0, archived: false, }
        };
        self.chat_sessions.update(|ledger| {
            let inserted = ledger
                .sessions
                .entry(key)
                .or_insert_with(|| rec.clone())
                .clone();
            Ok(inserted)
        })
    }

    fn live_session_slots_for_agent(&self, agent_key: &str) -> HashSet<String> {
        let sole_main = is_sole_main_session_agent_key(agent_key);
        let st = self.read_scheduler();
        st.tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && (st.active.contains(&t.task_id) || t.status == ha_types::TaskStatus::Running)
                    && (t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key))
            })
            .map(|t| {
                if sole_main {
                    DEFAULT_MAIN_SESSION_ID.to_string()
                } else {
                    normalize_session_id(t.session_id.as_deref())
                }
            })
            .collect()
    }

    pub fn session_record_to_json(&self, rec: &ChatSessionRecord, live_slots: &HashSet<String>) -> Value {
        let ingress_sid = self.resolve_external_ingress_session_id(&rec.agent_key);
        let accepts_external_ingress = !rec.archived && rec.session_id == ingress_sid;
        let mut v = serde_json::to_value(rec).unwrap_or_else(|_| json!({}));
        if let Some(obj) = v.as_object_mut() {
            obj.insert("hasLiveTask".into(), Value::Bool(live_slots.contains(&rec.session_id)));
            obj.insert("acceptsExternalIngress".into(), Value::Bool(accepts_external_ingress));
            obj.insert(
                "slotKey".into(),
                Value::String(effective_session_slot_key(&rec.agent_key, Some(&rec.session_id))),
            );
        }
        v
    }

    pub fn list_sessions_for_agent(
        &self,
        agent_key: &str,
        include_archived: bool,
        limit: Option<usize>,
    ) -> Vec<ChatSessionRecord> {
        if !is_user_facing_session_agent_key(agent_key) {
            return Vec::new();
        }
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let main_path = self.chat_path_for_session(Some(agent_key), Some(DEFAULT_MAIN_SESSION_ID));
        let main_key = session_ledger_key(agent_key, DEFAULT_MAIN_SESSION_ID);
        let should_hydrate_main = {
            let ledger = self.chat_sessions.read();
            !ledger.sessions.contains_key(&main_key)
                && (main_path.is_file() || policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain)
        };
        if should_hydrate_main {
            let rec = self.build_main_record_from_disk(agent_key);
            self.chat_sessions.update_best_effort("hydrate main", |ledger| {
                ledger.sessions.entry(main_key).or_insert(rec);
                Ok(())
            });
        }
        let ledger = self.chat_sessions.read();
        let has_any_ledger_record = ledger.sessions.values().any(|rec| rec.agent_key == agent_key);
        let mut items: Vec<ChatSessionRecord> = ledger
            .sessions
            .values()
            .filter(|rec| rec.agent_key == agent_key && (include_archived || !rec.archived))
            .cloned()
            .collect();
        if items.is_empty() && !has_any_ledger_record {
            items.push(self.build_main_record_from_disk(agent_key));
        }
        if policy.mode == ha_types::ChatSessionRolePolicyMode::SingleMainWithSubs {
            items.sort_by(|a, b| {
                b.is_main
                    .cmp(&a.is_main)
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
                    .then_with(|| b.session_id.cmp(&a.session_id))
            });
        } else {
            items.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.is_main.cmp(&a.is_main))
                    .then_with(|| b.session_id.cmp(&a.session_id))
            });
        }
        if let Some(lim) = limit {
            items.truncate(lim.max(1));
        }
        items
    }

    pub fn list_sessions_json_for_agent(
        &self,
        agent_key: &str,
        include_archived: bool,
        limit: Option<usize>,
    ) -> Vec<Value> {
        let live = self.live_session_slots_for_agent(agent_key);
        self.list_sessions_for_agent(agent_key, include_archived, limit)
            .into_iter()
            .map(|r| self.session_record_to_json(&r, &live))
            .collect()
    }

    pub fn list_sessions_json_for_scope(
        &self,
        agent_key: Option<&str>,
        project_id: Option<&str>,
        include_archived: bool,
        limit: Option<usize>,
    ) -> Value {
        if let Some(ak) = parse_gate::first_non_empty(&[agent_key.as_deref()]) {
            let active_sid = self.resolve_effective_session_id(ak, None);
            let ingress_sid = self.resolve_external_ingress_session_id(ak);
            let sessions = self.list_sessions_json_for_agent(ak, include_archived, limit);
            return json!({
                "ok": true,
                "agentKey": ak,
                "activeSessionId": active_sid,
                "externalIngressSessionId": ingress_sid,
                "sessionPolicy": Self::session_policy_json(ak),
                "sessions": sessions,
            });
        }
        let pid_filter = parse_gate::first_non_empty(&[project_id.as_deref()]);
        let self_tm_key = self.self_source_tech_master_agent_key();
        let mut agent_keys: Vec<String> = {
            let ledger = self.chat_sessions.read();
            let mut set: HashSet<String> = ledger
                .sessions
                .values()
                .filter(|r| pid_filter.is_none_or(|p| r.project_id == p))
                .filter(|r| is_user_facing_session_agent_key(&r.agent_key))
                .filter(|r| {
                    !ha_types::ConsoleAgentRole::is_retired_standalone_agent_key(&r.agent_key)
                        || self_tm_key.as_deref() == Some(r.agent_key.as_str())
                })
                .map(|r| r.agent_key.clone())
                .collect();
            if pid_filter.is_none_or(ha_types::is_global_project) {
                set.insert(ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            }
            let mut list: Vec<String> = set.into_iter().collect();
            list.sort();
            list
        };
        // Ensure the registered project interactive agent is represented when scoped to a project.
        if let Some(pid) = pid_filter {
            if !ha_types::is_global_project(pid) {
                let exp = format!("{pid}:explicit");
                if !agent_keys.contains(&exp) {
                    agent_keys.push(exp);
                }
                if self_tm_key.as_deref() == Some(format!("{pid}:tech_master").as_str()) {
                    let tm = format!("{pid}:tech_master");
                    if !agent_keys.contains(&tm) {
                        agent_keys.push(tm);
                    }
                }
            }
        }
        let mut by_agent = serde_json::Map::new();
        let mut flat: Vec<Value> = Vec::new();
        for ak in &agent_keys {
            let live = self.live_session_slots_for_agent(ak);
            let recs = self.list_sessions_for_agent(ak, include_archived, limit);
            let vals: Vec<Value> = recs
                .iter()
                .map(|r| self.session_record_to_json(r, &live))
                .collect();
            flat.extend(vals.clone());
            by_agent.insert(ak.clone(), Value::Array(vals));
        }
        json!({
            "ok": true,
            "sessions": flat,
            "byAgent": by_agent,
        })
    }

    pub(crate) fn create_chat_session_with_id(
        &self,
        agent_key: &str,
        explicit_session_id: Option<&str>,
        title: Option<&str>,
        is_sub_session_override: Option<bool>,
    ) -> Result<ChatSessionRecord, KernelError> {
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let is_sub_session = match is_sub_session_override {
            Some(true) => {
                if !policy.allow_create_sub {
                    return Err(KernelError::Invalid(
                        "当前角色为唯一活跃交互会话，不支持拆出旁路子会话；请用 /new 新建独立会话。".into(),
                    ));
                }
                true
            }
            Some(false) => {
                if !policy.allow_create_new {
                    return Err(KernelError::Invalid(
                        "当前角色保持唯一活跃会话（main），不支持新建会话；请在当前主会话继续或用 /clear 清空。".into(),
                    ));
                }
                false
            }
            None => {
                if policy.allow_create_sub {
                    true
                } else if policy.allow_create_new {
                    false
                } else {
                    return Err(KernelError::Invalid(format!(
                        "角色 `{}` 保持唯一活跃会话（main），不支持创建新会话或子会话；请直接用 /clear 清空当前主会话。",
                        policy.role_segment
                    )));
                }
            }
        };

        // Ensure legacy main session record is hydrated before creating a new sibling session
        // so historical messages remain visible in the session list.
        if self
            .chat_path_for_session(Some(agent_key), Some(DEFAULT_MAIN_SESSION_ID))
            .is_file()
            || policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain
        {
            drop(self.ensure_session_record(agent_key, DEFAULT_MAIN_SESSION_ID)?);
        }

        let sid = match parse_gate::first_non_empty(&[explicit_session_id.as_deref()]) {
            Some(raw) => validate_session_id(raw)?,
            None => format!("sess-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        };
        if is_main_session_id(&sid) {
            return Err(KernelError::Invalid("不能新建保留的主会话 ID `main`".into()));
        }

        let now = chrono::Utc::now().to_rfc3339();
        let clean_title = title
            .map(|t| sanitize_single_line(t, MAX_TITLE_CHARS))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| default_session_title(false, is_sub_session));

        let rec = ChatSessionRecord {
            session_id: sid.clone(),
            agent_key: agent_key.to_string(),
            project_id: project_id_from_agent_key(agent_key).to_string(),
            role: policy.role_segment.to_string(),
            is_main: false,
            is_sub_session,
            title: clean_title.clone(),
            created_at: now.clone(),
            updated_at: now,
            last_message_preview: None,
            message_count: 0,
            archived: false,
        };

        let kind_label = if is_sub_session { "子会话" } else { "新会话" };
        let content = format!("{kind_label}已开启：{clean_title}（{sid}）");
        let mut entry = BTreeMap::new();
        entry.insert("role".into(), Value::String("system".into()));
        entry.insert("isSessionBoundary".into(), Value::Bool(true));
        entry.insert("sessionId".into(), Value::String(sid.clone()));
        entry.insert("isSubSession".into(), Value::Bool(is_sub_session));
        entry.insert("sessionTitle".into(), Value::String(clean_title));
        entry.insert("content".into(), Value::String(content));
        self.store.append(
            &self.chat_path_for_session(Some(agent_key), Some(&sid)),
            "chat.session_new",
            entry,
        )?;

        let prev_ingress_sid = self.chat_sessions.update(|ledger| {
            let prev = Self::resolve_external_ingress_in_ledger(ledger, agent_key);
            ledger
                .sessions
                .insert(session_ledger_key(agent_key, &sid), rec.clone());
            // Transferable single-active roles automatically transfer their sole External
            // Ingress right to the freshly created session; `/new` archives the previous
            // active session explicitly after this returns.
            if policy.transferable_single_ingress {
                ledger
                    .external_ingress_by_agent
                    .insert(agent_key.to_string(), sid.clone());
            }
            if policy.default_entry == ChatSessionDefaultEntryMode::LastActiveOrMain {
                ledger
                    .last_active_by_agent
                    .insert(agent_key.to_string(), sid.clone());
            }
            Ok(prev)
        })?;

        let ingress_after = if policy.transferable_single_ingress {
            sid.clone()
        } else {
            prev_ingress_sid.clone()
        };
        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "created",
                "isSubSession": is_sub_session,
                "externalIngressSessionId": ingress_after,
                "previousIngressSessionId": (policy.transferable_single_ingress && prev_ingress_sid != sid).then_some(prev_ingress_sid),
            }),
        );
        Ok(rec)
    }

    pub fn create_chat_session(
        &self,
        agent_key: &str,
        title: Option<&str>,
        kind: Option<&str>,
    ) -> Result<ChatSessionRecord, KernelError> {
        let is_sub_override = match kind.map(str::trim).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("sub") | Some("side") => Some(true),
            Some("new") | Some("session") => Some(false),
            _ => None,
        };
        self.create_chat_session_with_id(agent_key, None, title, is_sub_override)
    }

    /// Read-only session selection for browsing current or historical/archived sessions.
    /// Does NOT silently steal External Ingress ownership; use `revive_chat_session` to transfer.
    pub fn select_chat_session(
        &self,
        agent_key: &str,
        session_id: &str,
    ) -> Result<ChatSessionRecord, KernelError> {
        let sid = validate_session_id(session_id)?;
        let rec = if is_main_session_id(&sid) {
            self.ensure_session_record(agent_key, DEFAULT_MAIN_SESSION_ID)?
        } else {
            let key = session_ledger_key(agent_key, &sid);
            let ledger = self.chat_sessions.read();
            ledger
                .sessions
                .get(&key)
                .cloned()
                .ok_or_else(|| KernelError::Invalid(format!("未找到会话 `{sid}`")))?
        };
        Ok(rec)
    }

    /// Revive an old or archived session and transfer the role's sole External Ingress right.
    /// When another active session currently holds External Ingress and `confirm_transfer_ingress`
    /// is false, returns a structured confirmation prompt without mutating state.
    pub fn revive_chat_session(
        &self,
        agent_key: &str,
        session_id: &str,
        confirm_transfer_ingress: bool,
    ) -> Result<Value, KernelError> {
        let sid = validate_session_id(session_id)?;
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        if policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain
            && !is_main_session_id(&sid)
            && !policy.allow_create_sub
        {
            return Err(KernelError::Invalid(
                "当前角色保持唯一活跃会话（main），历史旁路子会话仅可查阅，不能恢复为活跃会话。".into(),
            ));
        }
        if is_main_session_id(&sid) {
            drop(self.ensure_session_record(agent_key, DEFAULT_MAIN_SESSION_ID)?);
        }
        let key = session_ledger_key(agent_key, &sid);
        let (target_exists, current_ingress_sid, has_other_active_ingress, prompt_payload) = {
            let ledger = self.chat_sessions.read();
            let exists = ledger.sessions.contains_key(&key);
            let cur_sid = Self::resolve_external_ingress_in_ledger(&ledger, agent_key);
            let cur_rec = ledger.sessions.get(&session_ledger_key(agent_key, &cur_sid));
            let cur_exists_active = cur_rec.is_some_and(|r| !r.archived)
                || (is_main_session_id(&cur_sid)
                    && self
                        .chat_path_for_session(Some(agent_key), Some(DEFAULT_MAIN_SESSION_ID))
                        .is_file());
            let has_other = cur_sid != sid && cur_exists_active;
            let cur_title = cur_rec
                .map(|r| r.title.clone())
                .unwrap_or_else(|| default_session_title(is_main_session_id(&cur_sid), false));
            let target_title = ledger
                .sessions
                .get(&key)
                .map(|r| r.title.clone())
                .unwrap_or_else(|| default_session_title(is_main_session_id(&sid), false));
            let payload = json!({
                "ok": true,
                "requiresIngressTransferConfirmation": true,
                "agentKey": agent_key,
                "targetSessionId": sid,
                "targetTitle": target_title,
                "currentIngressSessionId": cur_sid,
                "currentIngressTitle": cur_title,
            });
            (exists, cur_sid, has_other, payload)
        };
        if !target_exists {
            return Err(KernelError::Invalid(format!("未找到会话 `{sid}`")));
        }

        let decision = ha_operators::fsm::evaluate_session_ingress_revive(
            ha_operators::fsm::SessionIngressReviveFacts {
                role_uses_transferable_ingress: policy.transferable_single_ingress,
                target_is_current_ingress: current_ingress_sid == sid,
                has_other_active_ingress,
                confirm_transfer_ingress,
            },
        );
        if decision == ha_operators::fsm::SessionIngressReviveDecision::PromptTransferConfirmation {
            return Ok(prompt_payload);
        }

        let transferred =
            decision == ha_operators::fsm::SessionIngressReviveDecision::TransferIngressAndRevive;
        let prev_ingress_opt = (transferred || (policy.transferable_single_ingress && current_ingress_sid != sid))
            .then_some(current_ingress_sid.clone());
        let updated_rec = self.chat_sessions.update(|ledger| {
            let rec = ledger
                .sessions
                .get_mut(&key)
                .ok_or_else(|| KernelError::Invalid(format!("未找到会话 `{sid}`")))?;
            rec.archived = false;
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            let cloned = rec.clone();
            if policy.transferable_single_ingress {
                ledger
                    .external_ingress_by_agent
                    .insert(agent_key.to_string(), sid.clone());
                ledger
                    .last_active_by_agent
                    .insert(agent_key.to_string(), sid.clone());
            }
            Ok(cloned)
        })?;
        let ingress_after = self.resolve_external_ingress_session_id(agent_key);
        let sessions = self.list_sessions_json_for_agent(agent_key, true, Some(30));
        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "revived",
                "transferredExternalIngress": transferred,
                "externalIngressSessionId": ingress_after,
                "previousIngressSessionId": prev_ingress_opt,
            }),
        );
        Ok(json!({
            "ok": true,
            "revived": true,
            "transferredExternalIngress": transferred,
            "sessionId": sid,
            "externalIngressSessionId": ingress_after,
            "previousIngressSessionId": prev_ingress_opt,
            "session": updated_rec,
            "sessions": sessions,
        }))
    }

    pub fn rename_chat_session(
        &self,
        agent_key: &str,
        session_id: &str,
        title: &str,
    ) -> Result<ChatSessionRecord, KernelError> {
        let sid = validate_session_id(session_id)?;
        let clean_title = sanitize_single_line(title, MAX_TITLE_CHARS);
        if clean_title.is_empty() {
            return Err(KernelError::Invalid("会话标题不能为空".into()));
        }
        if is_main_session_id(&sid) {
            drop(self.ensure_session_record(agent_key, DEFAULT_MAIN_SESSION_ID)?);
        }
        let key = session_ledger_key(agent_key, &sid);
        let updated = self.chat_sessions.update(|ledger| {
            let rec = ledger
                .sessions
                .get_mut(&key)
                .ok_or_else(|| KernelError::Invalid(format!("未找到会话 `{sid}`")))?;
            rec.title = clean_title;
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            Ok(rec.clone())
        })?;
        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "renamed",
                "title": updated.title,
            }),
        );
        Ok(updated)
    }

    pub async fn archive_chat_session(
        self: &std::sync::Arc<Self>,
        agent_key: &str,
        session_id: &str,
    ) -> Result<Value, KernelError> {
        let sid = validate_session_id(session_id)?;
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        if is_main_session_id(&sid) && !policy.allow_archive_main {
            return Err(KernelError::Invalid(
                "CEO 主会话不可删除或归档，请使用 /new 重置或 /clear 清空。".into(),
            ));
        }
        if is_main_session_id(&sid) {
            drop(self.ensure_session_record(agent_key, DEFAULT_MAIN_SESSION_ID)?);
        }
        drop(
            self.stop_session_cascade(agent_key, &sid, "session-archived")
                .await,
        );
        if let Err(err) = self.clear_queued_prompts_for_session(agent_key, &sid) {
            eprintln!("[ha-runtime][chat_sessions] clear_queued_prompts_for_session failed: {err}");
        }
        // Archive all tasks belonging to this session plus their descendant tasks so archived
        // sessions disappear from every normal UI surface while remaining searchable/restorable.
        let (session_task_ids, extra_stoppable_ids): (Vec<String>, Vec<String>) = {
            let target_sid = ha_types::normalize_session_id(Some(&sid));
            let st = self.read_scheduler();
            let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
            let mut children_by_parent: std::collections::HashMap<&str, Vec<&str>> =
                std::collections::HashMap::new();
            for t in st.tasks.values() {
                if let Some(pid) = t.parent_task_id.as_deref() {
                    children_by_parent
                        .entry(pid)
                        .or_default()
                        .push(t.task_id.as_str());
                }
                if !t.archived
                    && (t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key))
                    && ha_types::normalize_session_id(t.session_id.as_deref()) == target_sid
                    && visited.insert(t.task_id.clone())
                {
                    queue.push_back(t.task_id.clone());
                }
            }
            let mut all_ids = Vec::new();
            let mut stoppable = Vec::new();
            while let Some(tid) = queue.pop_front() {
                if let Some(t) = st.tasks.get(&tid) {
                    if !t.archived {
                        all_ids.push(tid.clone());
                        if ha_operators::fsm::evaluate_task_transition(
                            t,
                            ha_operators::fsm::TaskOp::Stop,
                            &ha_operators::fsm::TaskOpContext::default(),
                        )
                        .is_ok()
                        {
                            stoppable.push(tid.clone());
                        }
                    }
                }
                if let Some(children) = children_by_parent.get(tid.as_str()) {
                    for &cid in children {
                        if visited.insert(cid.to_string()) {
                            queue.push_back(cid.to_string());
                        }
                    }
                }
            }
            (all_ids, stoppable)
        };
        if !extra_stoppable_ids.is_empty() {
            if let Err(err) = self
                .stop_task_set_internal(&extra_stoppable_ids, "session-archived", true, true)
                .await
            {
                eprintln!("[ha-runtime][chat_sessions] stop extra session descendants failed: {err}");
            }
        }
        let mut archived_task_ids = Vec::new();
        for tid in &session_task_ids {
            match self.set_task_archived(tid, true) {
                Ok(_) => archived_task_ids.push(tid.clone()),
                Err(err) => {
                    eprintln!("[ha-runtime][chat_sessions] set_task_archived({tid}) failed: {err}");
                }
            }
        }
        let key = session_ledger_key(agent_key, &sid);
        let next_active_sid = self.chat_sessions.update(|ledger| {
            let rec = ledger
                .sessions
                .get_mut(&key)
                .ok_or_else(|| KernelError::Invalid(format!("未找到会话 `{sid}`")))?;
            rec.archived = true;
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            if ledger.last_active_by_agent.get(agent_key).map(String::as_str) == Some(sid.as_str()) {
                let replacement = ledger
                    .sessions
                    .values()
                    .filter(|r| r.agent_key == agent_key && !r.archived)
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .map(|r| r.session_id.clone());
                match replacement {
                    Some(next) => {
                        ledger.last_active_by_agent.insert(agent_key.to_string(), next);
                    }
                    None => {
                        ledger.last_active_by_agent.remove(agent_key);
                    }
                }
            }
            if ledger.external_ingress_by_agent.get(agent_key).map(String::as_str) == Some(sid.as_str()) {
                let replacement = ledger
                    .sessions
                    .values()
                    .filter(|r| r.agent_key == agent_key && !r.archived)
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .map(|r| r.session_id.clone());
                match replacement {
                    Some(next) => {
                        ledger.external_ingress_by_agent.insert(agent_key.to_string(), next);
                    }
                    None => {
                        ledger.external_ingress_by_agent.remove(agent_key);
                    }
                }
            }
            if policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain {
                Ok(DEFAULT_MAIN_SESSION_ID.to_string())
            } else {
                Ok(ledger
                    .last_active_by_agent
                    .get(agent_key)
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_MAIN_SESSION_ID.to_string()))
            }
        })?;
        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "archived",
                "nextSessionId": next_active_sid,
            }),
        );
        Ok(json!({
            "ok": true,
            "agentKey": agent_key,
            "archivedSessionId": sid,
            "archivedTaskIds": archived_task_ids,
            "nextSessionId": next_active_sid,
        }))
    }

    /// Permanently delete a chat session record and its chat journal file on disk.
    /// CEO main session stays protected by `CHAT_SESSION_ROLE_POLICY_TABLE`.
    pub async fn delete_chat_session(
        self: &std::sync::Arc<Self>,
        agent_key: &str,
        session_id: &str,
    ) -> Result<Value, KernelError> {
        let sid = validate_session_id(session_id)?;
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        if is_main_session_id(&sid) && !policy.allow_archive_main {
            return Err(KernelError::Invalid(
                "CEO 主会话不可删除或归档，请使用 /new 重置或 /clear 清空。".into(),
            ));
        }
        drop(
            self.stop_session_cascade(agent_key, &sid, "session-deleted")
                .await,
        );
        if let Err(err) = self.clear_queued_prompts_for_session(agent_key, &sid) {
            eprintln!("[ha-runtime][chat_sessions] clear_queued_prompts_for_session failed: {err}");
        }
        let chat_path = self.chat_path_for_session(Some(agent_key), Some(&sid));
        let had_file = chat_path.is_file();
        if had_file {
            ha_store::remove_file_if_exists(&chat_path)?;
        }
        let key = session_ledger_key(agent_key, &sid);
        let next_active_sid = self.chat_sessions.update(|ledger| {
            let removed = ledger.sessions.remove(&key);
            if removed.is_none() && !had_file {
                return Err(KernelError::Invalid(format!("未找到会话 `{sid}`")));
            }
            if ledger.last_active_by_agent.get(agent_key).map(String::as_str) == Some(sid.as_str()) {
                let replacement = ledger
                    .sessions
                    .values()
                    .filter(|r| r.agent_key == agent_key && !r.archived)
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .map(|r| r.session_id.clone());
                match replacement {
                    Some(next) => {
                        ledger.last_active_by_agent.insert(agent_key.to_string(), next);
                    }
                    None => {
                        ledger.last_active_by_agent.remove(agent_key);
                    }
                }
            }
            if ledger
                .external_ingress_by_agent
                .get(agent_key)
                .map(String::as_str)
                == Some(sid.as_str())
            {
                let replacement = ledger
                    .sessions
                    .values()
                    .filter(|r| r.agent_key == agent_key && !r.archived)
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .map(|r| r.session_id.clone());
                match replacement {
                    Some(next) => {
                        ledger
                            .external_ingress_by_agent
                            .insert(agent_key.to_string(), next);
                    }
                    None => {
                        ledger.external_ingress_by_agent.remove(agent_key);
                    }
                }
            }
            if policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain {
                Ok(DEFAULT_MAIN_SESSION_ID.to_string())
            } else {
                Ok(ledger
                    .last_active_by_agent
                    .get(agent_key)
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_MAIN_SESSION_ID.to_string()))
            }
        })?;
        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "deleted",
                "nextSessionId": next_active_sid,
            }),
        );
        Ok(json!({
            "ok": true,
            "agentKey": agent_key,
            "deletedSessionId": sid,
            "nextSessionId": next_active_sid,
        }))
    }

    fn repoint_agent_session_pointers_locked(
        ledger: &mut ChatSessionLedger,
        agent_key: &str,
        archived_sid: &str,
    ) {
        if ledger.last_active_by_agent.get(agent_key).map(String::as_str) == Some(archived_sid) {
            let replacement = ledger
                .sessions
                .values()
                .filter(|r| r.agent_key == agent_key && !r.archived)
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|r| r.session_id.clone());
            match replacement {
                Some(next) => {
                    ledger.last_active_by_agent.insert(agent_key.to_string(), next);
                }
                None => {
                    ledger.last_active_by_agent.remove(agent_key);
                }
            }
        }
        if ledger
            .external_ingress_by_agent
            .get(agent_key)
            .map(String::as_str)
            == Some(archived_sid)
        {
            let replacement = ledger
                .sessions
                .values()
                .filter(|r| r.agent_key == agent_key && !r.archived)
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|r| r.session_id.clone());
            match replacement {
                Some(next) => {
                    ledger
                        .external_ingress_by_agent
                        .insert(agent_key.to_string(), next);
                }
                None => {
                    ledger.external_ingress_by_agent.remove(agent_key);
                }
            }
        }
    }

    /// Auto-archive dedicated `#tkt-*` sub-sessions once the ticket settles (resolved/rejected).
    pub(crate) fn archive_ticket_sub_sessions_if_settled(&self, project_id: &str, ticket_id: &str) {
        let sid = ha_types::ticket_session_id(ticket_id);
        let targets = [
            ha_types::default_explicit_agent_for_project(project_id),
            ha_types::agent_key_for_project(project_id, ha_types::ConsoleAgentRole::Implicit),
        ];
        let mut archived_events: Vec<(String, String)> = Vec::new();
        self.chat_sessions.update_best_effort("archive_ticket_sub_sessions", |ledger| {
            let now = chrono::Utc::now().to_rfc3339();
            for ak in &targets {
                let key = session_ledger_key(ak, &sid);
                let mut changed = false;
                if let Some(rec) = ledger.sessions.get_mut(&key) {
                    if !rec.archived {
                        rec.archived = true;
                        rec.updated_at = now.clone();
                        changed = true;
                    }
                }
                if changed {
                    Self::repoint_agent_session_pointers_locked(ledger, ak, &sid);
                    archived_events.push((ak.clone(), sid.clone()));
                }
            }
            Ok(())
        });
        for (ak, archived_sid) in archived_events {
            self.broadcast_update(
                "session.updated",
                json!({
                    "agentKey": ak,
                    "sessionId": archived_sid,
                    "action": "archived",
                    "reason": "ticket_settled",
                }),
            );
        }
    }

    /// Archives settled `#tkt-*` sub-sessions and stale 0-message sub-sessions older than 10 minutes.
    pub(crate) fn reconcile_stale_sub_sessions(
        &self,
        tickets: &[ha_types::TicketRecord],
        live_session_slots: &HashSet<String>,
    ) -> usize {
        let active_ticket_sids: HashSet<String> = tickets
            .iter()
            .filter(|t| !ha_operators::fsm::is_ticket_terminal(t.status))
            .map(|t| ha_types::ticket_session_id(&t.ticket_id))
            .collect();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let stale_cutoff_ms = now_ms - 10 * 60 * 1000;
        let now_rfc = chrono::Utc::now().to_rfc3339();
        let mut archived_events: Vec<(String, String, &'static str)> = Vec::new();
        self.chat_sessions.update_best_effort("reconcile_stale_sub_sessions", |ledger| {
            let keys: Vec<String> = ledger.sessions.keys().cloned().collect();
            for key in keys {
                let reason = match ledger.sessions.get(&key) {
                    Some(rec) if !rec.archived && !rec.is_main => {
                        let slot = effective_session_slot_key(&rec.agent_key, Some(&rec.session_id));
                        if live_session_slots.contains(&slot) {
                            None
                        } else if rec.session_id.starts_with("tkt-")
                            && !active_ticket_sids.contains(&rec.session_id)
                        {
                            Some("ticket_settled_reconcile")
                        } else if rec.is_sub_session && rec.message_count == 0 {
                            let updated_ms = chrono::DateTime::parse_from_rfc3339(&rec.updated_at)
                                .ok()
                                .map(|dt| dt.timestamp_millis())
                                .unwrap_or(0);
                            (updated_ms <= stale_cutoff_ms).then_some("empty_sub_session_reconcile")
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(reason) = reason {
                    let (ak, sid) = if let Some(rec) = ledger.sessions.get_mut(&key) {
                        rec.archived = true;
                        rec.updated_at = now_rfc.clone();
                        (rec.agent_key.clone(), rec.session_id.clone())
                    } else {
                        continue;
                    };
                    Self::repoint_agent_session_pointers_locked(ledger, &ak, &sid);
                    archived_events.push((ak, sid, reason));
                }
            }
            Ok(())
        });
        let count = archived_events.len();
        for (ak, sid, reason) in archived_events {
            self.broadcast_update(
                "session.updated",
                json!({
                    "agentKey": ak,
                    "sessionId": sid,
                    "action": "archived",
                    "reason": reason,
                }),
            );
        }
        count
    }

    /// Restore (unarchive) an archived session back into the active sidebar list.
    /// Preserves the single External Ingress owner unless none exists for this agent.
    pub fn restore_chat_session(
        &self,
        agent_key: &str,
        session_id: &str,
    ) -> Result<Value, KernelError> {
        let sid = validate_session_id(session_id)?;
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let key = session_ledger_key(agent_key, &sid);
        let updated_rec = self.chat_sessions.update(|ledger| {
            let rec = ledger
                .sessions
                .get_mut(&key)
                .ok_or_else(|| KernelError::Invalid(format!("未找到会话 `{sid}`")))?;
            rec.archived = false;
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            let cloned = rec.clone();
            if policy.transferable_single_ingress {
                let has_active_ingress = ledger
                    .external_ingress_by_agent
                    .get(agent_key)
                    .and_then(|cur_sid| {
                        ledger
                            .sessions
                            .get(&session_ledger_key(agent_key, cur_sid))
                            .map(|r| !r.archived)
                    })
                    .unwrap_or(false);
                if !has_active_ingress {
                    ledger
                        .external_ingress_by_agent
                        .insert(agent_key.to_string(), sid.clone());
                }
            }
            Ok(cloned)
        })?;
        let live_slots = self.live_session_slots_for_agent(agent_key);
        let sessions_json = self.list_sessions_json_for_agent(agent_key, true, Some(50));
        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "restored",
            }),
        );
        Ok(json!({
            "ok": true,
            "agentKey": agent_key,
            "sessionId": sid,
            "restoredSessionId": sid,
            "session": self.session_record_to_json(&updated_rec, &live_slots),
            "sessions": sessions_json,
        }))
    }

    pub(crate) fn touch_session_on_message(
        &self,
        agent_key: &str,
        session_id: &str,
        role: &str,
        content: &str,
    ) {
        if !is_user_facing_session_agent_key(agent_key) {
            return;
        }
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let sid = if is_sole_main_session_policy(policy) {
            DEFAULT_MAIN_SESSION_ID.to_string()
        } else {
            normalize_session_id(Some(session_id))
        };
        let key = session_ledger_key(agent_key, &sid);
        let now = chrono::Utc::now().to_rfc3339();
        let preview = sanitize_single_line(content, MAX_PREVIEW_CHARS);
        let auto_title = if role == "user" {
            let t = sanitize_single_line(content, MAX_TITLE_CHARS);
            (!t.is_empty()).then_some(t)
        } else {
            None
        };
        self.chat_sessions.update_best_effort("touch_session_on_message", |ledger| {
            let is_other_non_ingress = policy.transferable_single_ingress
                && ledger
                    .external_ingress_by_agent
                    .get(agent_key)
                    .is_some_and(|cur| cur != &sid);
            let is_main = is_main_session_id(&sid);
            let is_sub = !is_main && policy.allow_create_sub;
            let rec = ledger.sessions.entry(key).or_insert_with(|| ChatSessionRecord {
                session_id: sid.clone(),
                agent_key: agent_key.to_string(),
                project_id: project_id_from_agent_key(agent_key).to_string(),
                role: policy.role_segment.to_string(),
                is_main,
                is_sub_session: is_sub,
                title: default_session_title(is_main, is_sub),
                created_at: now.clone(),
                updated_at: now.clone(),
                last_message_preview: None,
                message_count: 0,
                archived: false,
            });
            if !is_other_non_ingress {
                rec.archived = false;
            }
            rec.updated_at = now;
            rec.message_count = rec.message_count.saturating_add(1);
            if !preview.is_empty() {
                rec.last_message_preview = Some(preview);
            }
            if let Some(t) = auto_title {
                if is_placeholder_title(&rec.title)
                    && !(is_main && policy.mode == ha_types::ChatSessionRolePolicyMode::SingleMainWithSubs)
                {
                    rec.title = t;
                }
            }
            if role == "user"
                && policy.default_entry == ChatSessionDefaultEntryMode::LastActiveOrMain
                && !is_other_non_ingress
            {
                ledger
                    .last_active_by_agent
                    .insert(agent_key.to_string(), sid);
            }
            Ok(())
        });
    }

    pub(crate) fn reset_session_metadata(&self, agent_key: &str, session_id: &str) {
        let sid = normalize_session_id(Some(session_id));
        let key = session_ledger_key(agent_key, &sid);
        self.chat_sessions.update_best_effort("reset_session_metadata", |ledger| {
            if let Some(rec) = ledger.sessions.get_mut(&key) {
                rec.updated_at = chrono::Utc::now().to_rfc3339();
                rec.message_count = 0;
                rec.last_message_preview = None;
            }
            Ok(())
        });
    }

    pub(crate) fn resolve_task_session_id(&self, task_id: Option<&str>) -> Option<String> {
        let tid = parse_gate::first_non_empty(&[task_id.as_deref()])?;
        let st = self.read_scheduler();
        let snap = st.tasks.get(tid)?;
        if snap
            .agent_key
            .as_deref()
            .is_some_and(is_sole_main_session_agent_key)
        {
            return Some(DEFAULT_MAIN_SESSION_ID.to_string());
        }
        snap.session_id.clone()
    }

    fn find_body_hit_snippet(
        &self,
        agent_key: &str,
        session_id: &str,
        query_lower: &str,
    ) -> Option<String> {
        let snap = self.load_folded_chat_snapshot_for_session(Some(agent_key), Some(session_id));
        let full_entries;
        let entries: &[ha_types::JournalEntry] = if snap.total_effective_len > snap.tail_entries.len() {
            let path = self.chat_path_for_session(Some(agent_key), Some(session_id));
            let raw = self.store.replay(&path);
            full_entries = Self::fold_effective_chat_entries(raw);
            &full_entries
        } else {
            &snap.tail_entries
        };
        for entry in entries.iter().rev() {
            if entry.kind != "chat.message" {
                continue;
            }
            let Some(content) = entry.data.get("content").and_then(Value::as_str) else {
                continue;
            };
            if let Some(snippet) = extract_body_snippet(content, query_lower, 36) {
                return Some(snippet);
            }
        }
        None
    }

    pub fn search_chat_sessions(
        &self,
        query: &str,
        project_id: Option<&str>,
        state_filter: &str,
        include_body: bool,
        limit: usize,
    ) -> Value {
        let q_trimmed = query.trim();
        let q_lower = q_trimmed.to_lowercase();
        let pid_filter = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
        let normalized_state = match state_filter.trim().to_ascii_lowercase().as_str() {
            "active" => "active",
            "history" => "history",
            _ => "all",
        };
        let clamped_limit = limit.clamp(1, 200);

        let records: Vec<ChatSessionRecord> = {
            let ledger = self.chat_sessions.read();
            ledger
                .sessions
                .values()
                .filter(|rec| is_user_facing_session_agent_key(&rec.agent_key))
                .filter(|rec| pid_filter.is_none_or(|p| rec.project_id == p))
                .cloned()
                .collect()
        };

        struct SearchHit {
            exact_title: bool,
            title_match: bool,
            updated_at: String,
            agent_key: String,
            session_id: String,
            payload: Value,
        }

        let mut live_cache: HashMap<String, HashSet<String>> = HashMap::new();
        let mut hits: Vec<SearchHit> = Vec::new();

        for rec in records {
            let live_slots = live_cache
                .entry(rec.agent_key.clone())
                .or_insert_with(|| self.live_session_slots_for_agent(&rec.agent_key));
            let has_live_task = live_slots.contains(&rec.session_id);
            let is_active = !rec.archived && has_live_task;
            match normalized_state {
                "active" if !is_active => continue,
                "history" if is_active => continue,
                _ => {}
            }

            let title_lower = rec.title.to_lowercase();
            let preview_lower = rec
                .last_message_preview
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            let exact_title = !q_lower.is_empty() && title_lower == q_lower;
            let title_match = !q_lower.is_empty() && title_lower.contains(&q_lower);
            let preview_match = !q_lower.is_empty() && preview_lower.contains(&q_lower);
            let meta_matched = q_lower.is_empty()
                || title_match
                || preview_match
                || rec.project_id.to_lowercase().contains(&q_lower)
                || rec.agent_key.to_lowercase().contains(&q_lower);

            let (matched_in_body, snippet) = if meta_matched {
                let snip = if preview_match {
                    rec.last_message_preview
                        .as_deref()
                        .and_then(|p| extract_body_snippet(p, &q_lower, 36))
                        .or_else(|| rec.last_message_preview.clone())
                } else {
                    rec.last_message_preview.clone()
                };
                (false, snip)
            } else if include_body && !q_lower.is_empty() {
                match self.find_body_hit_snippet(&rec.agent_key, &rec.session_id, &q_lower) {
                    Some(snip) => (true, Some(snip)),
                    None => continue,
                }
            } else {
                continue;
            };

            hits.push(SearchHit {
                exact_title,
                title_match,
                updated_at: rec.updated_at.clone(),
                agent_key: rec.agent_key.clone(),
                session_id: rec.session_id.clone(),
                payload: json!({
                    "sessionId": rec.session_id,
                    "agentKey": rec.agent_key,
                    "projectId": rec.project_id,
                    "title": rec.title,
                    "archived": rec.archived,
                    "hasLiveTask": has_live_task,
                    "updatedAt": rec.updated_at,
                    "preview": rec.last_message_preview,
                    "snippet": snippet,
                    "matchedInBody": matched_in_body,
                }),
            });
        }

        hits.sort_by(|a, b| {
            b.exact_title
                .cmp(&a.exact_title)
                .then_with(|| b.title_match.cmp(&a.title_match))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.agent_key.cmp(&b.agent_key))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });

        let total = hits.len();
        hits.truncate(clamped_limit);
        let hit_values: Vec<Value> = hits.into_iter().map(|h| h.payload).collect();

        json!({
            "ok": true,
            "query": q_trimmed,
            "scope": pid_filter.unwrap_or("all"),
            "state": normalized_state,
            "includeBody": include_body,
            "total": total,
            "hits": hit_values,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn make_test_runtime(name: &str) -> (std::sync::Arc<KernelRuntime>, tempfile::TempDir) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("ha-chat-search-{name}-"))
            .tempdir_in(ha_types::test_tmp_root())
            .expect("create chat search test tempdir");
        let dir = tmp.path().to_path_buf();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        (rt, tmp)
    }

    fn seed_session(
        rt: &KernelRuntime,
        agent_key: &str,
        session_id: &str,
        title: &str,
        preview: Option<&str>,
        updated_at: &str,
        archived: bool,
    ) {
        let rec = ChatSessionRecord {
            session_id: session_id.to_string(),
            agent_key: agent_key.to_string(),
            project_id: project_id_from_agent_key(agent_key).to_string(),
            role: "explicit".to_string(),
            is_main: is_main_session_id(session_id),
            is_sub_session: false,
            title: title.to_string(),
            created_at: updated_at.to_string(),
            updated_at: updated_at.to_string(),
            last_message_preview: preview.map(ToString::to_string),
            message_count: 1,
            archived,
        };
        rt.chat_sessions
            .update(|ledger| {
                ledger
                    .sessions
                    .insert(session_ledger_key(agent_key, session_id), rec);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn chat_session_store_commits_copy_on_write_only_after_atomic_persist() {
        let (rt, _tmp) = make_test_runtime("store-atomic");
        seed_session(
            &rt,
            "proj-atomic:explicit",
            "s-keep",
            "Keep",
            Some("preview"),
            "2026-12-29T00:00:00Z",
            false,
        );
        let key = session_ledger_key("proj-atomic:explicit", "s-keep");
        let failed = rt.chat_sessions.update::<_, ()>(|ledger| {
            ledger.sessions.clear();
            Err(KernelError::Invalid("simulated mutation failure".into()))
        });
        assert!(failed.is_err());
        assert!(rt.chat_sessions.read().sessions.contains_key(&key));
        let reloaded = ChatSessionStore::load(&rt.config.data_root);
        assert_eq!(
            reloaded.read().sessions.get(&key).map(|r| r.title.as_str()),
            Some("Keep")
        );
    }

    fn append_chat_msg(rt: &KernelRuntime, agent_key: &str, session_id: &str, role: &str, content: &str) {
        let mut data = BTreeMap::new();
        data.insert("role".into(), Value::String(role.into()));
        data.insert("content".into(), Value::String(content.into()));
        rt.store
            .append(
                &rt.chat_path_for_session(Some(agent_key), Some(session_id)),
                "chat.message",
                data,
            )
            .unwrap();
    }

    #[test]
    fn search_covers_multi_project_single_project_and_over_12_archived_sessions() {
        let (rt, _tmp) = make_test_runtime("multi-archived");

        for i in 0..18 {
            let sid = format!("arch-{i:02}");
            let proj = if i < 12 { "proj-alpha" } else { "proj-beta" };
            let ak = format!("{proj}:explicit");
            let ts = format!("2026-12-01T10:{i:02}:00Z");
            seed_session(
                &rt,
                &ak,
                &sid,
                &format!("Sprint Audit {i:02}"),
                Some("contains needle token"),
                &ts,
                true,
            );
        }

        // All projects returns all 18 archived sessions (no 12-item cap)
        let all_res = rt.search_chat_sessions("NEEDLE", None, "all", false, 50);
        assert_eq!(all_res["ok"], true);
        assert_eq!(all_res["scope"], "all");
        assert_eq!(all_res["state"], "all");
        assert_eq!(all_res["total"], 18);
        assert_eq!(all_res["hits"].as_array().unwrap().len(), 18);

        // Explicit "all" project behaves identically; limit truncates hits while preserving total
        let limited = rt.search_chat_sessions("needle", Some("all"), "history", false, 5);
        assert_eq!(limited["total"], 18);
        assert_eq!(limited["hits"].as_array().unwrap().len(), 5);
        assert_eq!(limited["hits"][0]["sessionId"], "arch-17");

        // Single-project filter scopes to proj-alpha only (12 hits)
        let alpha = rt.search_chat_sessions("audit", Some("proj-alpha"), "all", false, 50);
        assert_eq!(alpha["scope"], "proj-alpha");
        assert_eq!(alpha["total"], 12);
        assert!(alpha["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["projectId"] == "proj-alpha"));

        // No live tasks exist, so state="active" returns 0
        let active = rt.search_chat_sessions("needle", None, "active", false, 50);
        assert_eq!(active["state"], "active");
        assert_eq!(active["total"], 0);

    }

    #[test]
    fn search_respects_include_body_with_utf8_safe_snippet_and_full_history() {
        let (rt, _tmp) = make_test_runtime("body-utf8");
        let ak = "proj-utf8:explicit";
        let sid = "sess-deep";

        seed_session(
            &rt,
            ak,
            sid,
            "常规会话标题",
            Some("只是普通预览文本"),
            "2026-12-10T08:00:00Z",
            true,
        );

        // Put target UTF-8 phrase at the beginning (older than the 200-message tail window)
        let prefix = "前置多字节中文文本".repeat(8);
        let suffix = "后续表情🚀和中文收尾说明".repeat(8);
        append_chat_msg(
            &rt,
            ak,
            sid,
            "user",
            &format!("{prefix}\n核心关键词 Alpha-令牌-99\n{suffix}"),
        );
        for i in 0..210 {
            append_chat_msg(&rt, ak, sid, "assistant", &format!("filler message {i}"));
        }

        // include_body=false MUST skip body-only matches
        let skip = rt.search_chat_sessions("alpha-令牌-99", Some("proj-utf8"), "all", false, 20);
        assert_eq!(skip["includeBody"], false);
        assert_eq!(skip["total"], 0);
        assert!(skip["hits"].as_array().unwrap().is_empty());

        // include_body=true finds the message even beyond the 200-entry tail window
        let hit = rt.search_chat_sessions("alpha-令牌-99", Some("proj-utf8"), "all", true, 20);
        assert_eq!(hit["includeBody"], true);
        assert_eq!(hit["total"], 1);
        let row = &hit["hits"][0];
        assert_eq!(row["sessionId"], sid);
        assert_eq!(row["matchedInBody"], true);
        let snippet = row["snippet"].as_str().expect("body snippet must be string");
        assert!(snippet.contains("Alpha-令牌-99"), "snippet={snippet}");
        assert!(!snippet.contains('\n'), "snippet must be single-line: {snippet}");
        assert!(snippet.starts_with('…') && snippet.ends_with('…'), "snippet={snippet}");

    }

    #[test]
    fn search_orders_exact_title_before_partial_title_and_updated_at_desc() {
        let (rt, _tmp) = make_test_runtime("sort");
        seed_session(&rt, "p1:explicit", "s-body", "Other", Some("deploy"), "2026-12-20T00:00:00Z", false);
        seed_session(&rt, "p1:explicit", "s-sub-new", "Deploy checklist", None, "2026-12-19T00:00:00Z", false);
        seed_session(&rt, "p1:explicit", "s-sub-old", "Deploy notes", None, "2026-12-18T00:00:00Z", false);
        seed_session(&rt, "p1:explicit", "s-exact", "deploy", None, "2026-12-01T00:00:00Z", false);

        let res = rt.search_chat_sessions("Deploy", None, "all", false, 10);
        let ids: Vec<&str> = res["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["sessionId"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["s-exact", "s-sub-new", "s-sub-old", "s-body"]);

    }

    #[tokio::test]
    async fn archive_search_restore_and_delete_chat_session_lifecycle() {
        let (rt, _tmp) = make_test_runtime("lifecycle");
        let ak = "proj-life:explicit";
        seed_session(&rt, ak, "s-keep", "Active Ingress", Some("current"), "2026-12-27T01:00:00Z", false);
        seed_session(&rt, ak, "s-arch", "Archived Target", Some("secret needle"), "2026-12-26T01:00:00Z", false);
        append_chat_msg(&rt, ak, "s-arch", "user", "hello archived body");
        rt.chat_sessions
            .update(|ledger| {
                ledger.external_ingress_by_agent.insert(ak.to_string(), "s-keep".to_string());
                ledger.last_active_by_agent.insert(ak.to_string(), "s-keep".to_string());
                Ok(())
            })
            .unwrap();

        let arch = rt.archive_chat_session(ak, "s-arch").await.unwrap();
        assert_eq!(arch["archivedSessionId"], "s-arch");

        // Excluded from default active list
        let active_ids: Vec<String> = rt
            .list_sessions_for_agent(ak, false, Some(20))
            .into_iter()
            .map(|r| r.session_id)
            .collect();
        assert!(!active_ids.contains(&"s-arch".to_string()));

        // Still discoverable via search with archived=true
        let search = rt.search_chat_sessions("Archived Target", Some("proj-life"), "all", false, 20);
        assert_eq!(search["total"], 1);
        assert_eq!(search["hits"][0]["sessionId"], "s-arch");
        assert_eq!(search["hits"][0]["archived"], true);

        // Restore brings it back without taking over the active external ingress.
        let restored = rt.restore_chat_session(ak, "s-arch").unwrap();
        assert_eq!(restored["restoredSessionId"], "s-arch");
        assert_eq!(rt.resolve_external_ingress_session_id(ak), "s-keep");
        let after_restore_ids: Vec<String> = rt
            .list_sessions_for_agent(ak, false, Some(20))
            .into_iter()
            .map(|r| r.session_id)
            .collect();
        assert!(after_restore_ids.contains(&"s-arch".to_string()));

        // Delete permanently removes ledger record and chat jsonl file
        let chat_file = rt.chat_path_for_session(Some(ak), Some("s-arch"));
        assert!(chat_file.is_file());
        let del = rt.delete_chat_session(ak, "s-arch").await.unwrap();
        assert_eq!(del["deletedSessionId"], "s-arch");
        assert!(!chat_file.is_file());
        let search_after = rt.search_chat_sessions("Archived Target", Some("proj-life"), "all", false, 20);
        assert_eq!(search_after["total"], 0);
        let all_after_ids: Vec<String> = rt
            .list_sessions_for_agent(ak, true, Some(20))
            .into_iter()
            .map(|r| r.session_id)
            .collect();
        assert!(!all_after_ids.contains(&"s-arch".to_string()));

        // CEO main session is deletable now that `/new` can create a fresh real session.
        append_chat_msg(&rt, "global:ceo", "main", "user", "ceo main message");
        let ceo_del = rt
            .delete_chat_session("global:ceo", "main")
            .await
            .expect("CEO main deletion must succeed");
        assert_eq!(ceo_del["deletedSessionId"], "main");
    }

    #[test]
    fn legacy_ticket_sub_session_still_auto_archives_when_settled() {
        let (rt, _tmp) = make_test_runtime("legacy-tkt-archive");
        let pid = "proj-legacy";
        let ak = "proj-legacy:explicit";
        let ticket_id = "tkt-proj-other-0001";
        let sid = ha_types::ticket_session_id(ticket_id);
        seed_session(&rt, ak, "main", "主会话", Some("human"), "2026-12-28T01:00:00Z", false);
        seed_session(&rt, ak, &sid, "[来自 Other] Legacy", Some("ticket"), "2026-12-28T02:00:00Z", false);
        rt.chat_sessions
            .update(|ledger| {
                ledger.external_ingress_by_agent.insert(ak.to_string(), sid.clone());
                ledger.last_active_by_agent.insert(ak.to_string(), sid.clone());
                Ok(())
            })
            .unwrap();

        rt.archive_ticket_sub_sessions_if_settled(pid, ticket_id);

        assert!(
            !rt.list_sessions_for_agent(ak, false, Some(20))
                .iter()
                .any(|s| s.session_id == sid),
            "settled legacy ticket sub-session must be auto-archived"
        );
        assert!(
            rt.list_sessions_for_agent(ak, true, Some(20))
                .iter()
                .any(|s| s.session_id == sid && s.archived),
            "settled legacy ticket sub-session must remain readable as archived history"
        );
        assert_eq!(rt.resolve_external_ingress_session_id(ak), "main");
    }

    #[tokio::test]
    async fn project_main_session_can_be_archived_restored_and_not_resurrected() {
        let (rt, _tmp) = make_test_runtime("archive-main");
        for ak in ["proj-arch:explicit", "proj-arch:tech_master"] {
            append_chat_msg(&rt, ak, "main", "user", "主会话消息");
            let active_before = rt.list_sessions_for_agent(ak, false, Some(20));
            assert!(active_before.iter().any(|s| s.session_id == "main"));

            let arch = rt
                .archive_chat_session(ak, "main")
                .await
                .expect("archiving project main session must succeed");
            assert_eq!(arch["archivedSessionId"], "main");

            // Must NOT synthesize/resurrect main when sole session is archived.
            let active_after = rt.list_sessions_for_agent(ak, false, Some(20));
            assert!(
                active_after.is_empty(),
                "archived sole main session must stay hidden for {ak}: {active_after:?}"
            );

            // Must remain in include_archived=true and search.
            let all_after = rt.list_sessions_for_agent(ak, true, Some(20));
            assert!(all_after.iter().any(|s| s.session_id == "main" && s.archived));
            let search = rt.search_chat_sessions("主会话消息", Some("proj-arch"), "all", true, 20);
            assert!(
                search["hits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|h| h["agentKey"] == ak && h["sessionId"] == "main" && h["archived"] == true),
                "archived main must remain searchable: {search}"
            );

            // Restore brings main back.
            let restored = rt.restore_chat_session(ak, "main").expect("restore main");
            assert_eq!(restored["restoredSessionId"], "main");
            let after_restore = rt.list_sessions_for_agent(ak, false, Some(20));
            assert!(after_restore.iter().any(|s| s.session_id == "main" && !s.archived));

            // Archive again, then a new message wakes it back up.
            rt.archive_chat_session(ak, "main").await.unwrap();
            rt.touch_session_on_message(ak, "main", "user", "重新唤醒");
            let after_msg = rt.list_sessions_for_agent(ak, false, Some(20));
            assert!(after_msg.iter().any(|s| s.session_id == "main" && !s.archived));
        }

        // CEO main session is archivable/restorable now that `/new` allocates a fresh session.
        let ceo_arch = rt
            .archive_chat_session("global:ceo", "main")
            .await
            .expect("CEO main archiving must succeed");
        assert_eq!(ceo_arch["archivedSessionId"], "main");
        let ceo_restored = rt
            .restore_chat_session("global:ceo", "main")
            .expect("CEO main restore must succeed");
        assert_eq!(ceo_restored["restoredSessionId"], "main");
    }

    #[test]
    fn live_session_slots_exclude_waiting_and_idle_tasks() {
        let (rt, _tmp) = make_test_runtime("live-slots-running-only");
        let now = chrono::Utc::now().to_rfc3339();
        let waiting_task = ha_types::TaskSnapshot {
            task_id: "task-wait-1".into(),
            title: "等待中工单".into(),
            directive: "d".into(),
            project_id: Some("proj-wait".into()),
            agent_key: Some("proj-wait:explicit".into()),
            current_owner: Some("proj-wait:explicit".into()),
            session_id: Some("tkt-ceo-0041".into()),
            status: ha_types::TaskStatus::Waiting,
            stage: Some(ha_types::TaskStage::Executing),
            created_at: now.clone(),
            updated_at: now.clone(),
            ..serde_json::from_value(serde_json::json!({
                "taskId": "task-wait-1",
                "title": "等待中工单",
                "directive": "d",
                "ownerEpoch": 1,
                "status": "waiting",
                "createdAt": now,
                "updatedAt": now
            }))
            .unwrap()
        };
        let running_task = ha_types::TaskSnapshot {
            task_id: "task-run-1".into(),
            title: "执行中任务".into(),
            directive: "d".into(),
            project_id: Some("proj-wait".into()),
            agent_key: Some("proj-wait:explicit".into()),
            current_owner: Some("proj-wait:explicit".into()),
            session_id: Some("sess-active".into()),
            status: ha_types::TaskStatus::Running,
            stage: Some(ha_types::TaskStage::Executing),
            created_at: now.clone(),
            updated_at: now.clone(),
            ..serde_json::from_value(serde_json::json!({
                "taskId": "task-run-1",
                "title": "执行中任务",
                "directive": "d",
                "ownerEpoch": 1,
                "status": "running",
                "createdAt": now,
                "updatedAt": now
            }))
            .unwrap()
        };
        {
            let mut st = rt.write_scheduler();
            st.tasks.insert(waiting_task.task_id.clone(), waiting_task.into());
            st.tasks.insert(running_task.task_id.clone(), running_task.into());
        }
        let slots = rt.live_session_slots_for_agent("proj-wait:explicit");
        assert!(
            !slots.contains("tkt-ceo-0041"),
            "waiting/idle task must NOT mark session as hasLiveTask: {slots:?}"
        );
        assert!(
            slots.contains("sess-active"),
            "running task must mark its own active session as hasLiveTask: {slots:?}"
        );
        assert!(
            !slots.contains("main"),
            "single-active session must not alias every running task onto a hardcoded main slot: {slots:?}"
        );
    }

    #[tokio::test]
    async fn archiving_chat_session_also_archives_its_tasks_and_descendants() {
        let (rt, _tmp) = make_test_runtime("archive-session-tasks");
        let ak = "proj-arch-t:explicit";
        let sid = "sess-arch-1";
        seed_session(&rt, ak, sid, "To Archive", Some("msg"), "2026-12-28T01:00:00Z", false);
        let now = chrono::Utc::now().to_rfc3339();
        let mut root_fields = std::collections::BTreeMap::new();
        root_fields.insert("taskId".into(), json!("task-root-arch"));
        root_fields.insert("title".into(), json!("根任务"));
        root_fields.insert("directive".into(), json!("d"));
        root_fields.insert("projectId".into(), json!("proj-arch-t"));
        root_fields.insert("agentKey".into(), json!(ak));
        root_fields.insert("currentOwner".into(), json!(ak));
        root_fields.insert("sessionId".into(), json!(sid));
        rt.store
            .append(&rt.store.journal_path("task-root-arch"), "task.created", root_fields)
            .unwrap();
        let mut wait_fields = std::collections::BTreeMap::new();
        wait_fields.insert("question".into(), json!("pending confirmation"));
        rt.store
            .append(&rt.store.journal_path("task-root-arch"), "task.waiting", wait_fields)
            .unwrap();

        let mut child_fields = std::collections::BTreeMap::new();
        child_fields.insert("taskId".into(), json!("task-child-arch"));
        child_fields.insert("title".into(), json!("子任务"));
        child_fields.insert("directive".into(), json!("d"));
        child_fields.insert("projectId".into(), json!("proj-arch-t"));
        child_fields.insert("agentKey".into(), json!("proj-arch-t:implicit"));
        child_fields.insert("currentOwner".into(), json!("proj-arch-t:implicit"));
        child_fields.insert("parentTaskId".into(), json!("task-root-arch"));
        child_fields.insert("sessionId".into(), json!(sid));
        rt.store
            .append(&rt.store.journal_path("task-child-arch"), "task.created", child_fields)
            .unwrap();
        rt.store
            .append(
                &rt.store.journal_path("task-child-arch"),
                "task.succeeded",
                std::collections::BTreeMap::new(),
            )
            .unwrap();
        rt.store
            .append(
                &rt.store.journal_path("task-child-arch"),
                "task.closed",
                std::collections::BTreeMap::new(),
            )
            .unwrap();

        let root_snap = rt.store.rebuild_task_snapshot("task-root-arch").unwrap();
        let child_snap = rt.store.rebuild_task_snapshot("task-child-arch").unwrap();
        {
            let mut st = rt.write_scheduler();
            st.tasks.insert(root_snap.task_id.clone(), root_snap.into());
            st.tasks.insert(child_snap.task_id.clone(), child_snap.into());
        }

        let res = rt.archive_chat_session(ak, sid).await.expect("archive session");
        let archived_ids = res["archivedTaskIds"].as_array().expect("archivedTaskIds array");
        assert!(archived_ids.iter().any(|v| v == "task-root-arch"), "res={res}");
        assert!(archived_ids.iter().any(|v| v == "task-child-arch"), "res={res}");

        let st = rt.read_scheduler();
        assert!(
            st.tasks.get("task-root-arch").expect("root stays in store").archived,
            "archiving session must archive its root task"
        );
        assert!(
            st.tasks.get("task-child-arch").expect("child stays in store").archived,
            "archiving session must archive descendant tasks"
        );
    }
}
