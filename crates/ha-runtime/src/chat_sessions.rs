//! Authoritative owner for multi-session & CEO main/sub-session ledger (`sessions/chat-sessions.json`).
//!
//! Policy is driven exclusively by `ha_types::CHAT_SESSION_ROLE_POLICY_TABLE`:
//! - `global:ceo`: unique main session (`"main"`) + optional sub-sessions (`isSubSession=true`).
//!   Omitting `sessionId` ALWAYS resolves back to `"main"`. Main cannot be archived/deleted.
//! - `<project>:explicit` & `<project>:tech_master`: full multi-session support with independent
//!   chat journals, queued prompts, and concurrent execution slots. Omitting `sessionId` resolves
//!   to the last active non-archived session (or `"main"`).

use crate::KernelRuntime;
use ha_types::{
    atomic_fs::atomic_write_str, effective_session_slot_key, is_main_session_id,
    lookup_chat_session_role_policy_by_key, normalize_session_id, project_id_from_agent_key,
    validate_session_id, ChatSessionDefaultEntryMode, ChatSessionRecord, KernelError,
    DEFAULT_MAIN_SESSION_ID,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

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
}

fn ledger_path(data_root: &Path) -> PathBuf {
    data_root.join("sessions").join(CHAT_SESSIONS_FILENAME)
}

fn session_ledger_key(agent_key: &str, session_id: &str) -> String {
    format!("{agent_key}#{session_id}")
}

fn default_session_title(is_main: bool, is_sub_session: bool) -> String {
    if is_main {
        "主会话".to_string()
    } else if is_sub_session {
        "子会话".to_string()
    } else {
        "新会话".to_string()
    }
}

fn is_placeholder_title(title: &str) -> bool {
    matches!(
        title.trim(),
        "" | "主会话" | "子会话" | "新会话" | "默认会话"
    )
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

pub(crate) fn load_chat_session_ledger(data_root: &Path) -> ChatSessionLedger {
    let path = ledger_path(data_root);
    let Ok(raw) = fs::read_to_string(&path) else {
        return ChatSessionLedger::default();
    };
    serde_json::from_str::<ChatSessionLedger>(&raw).unwrap_or_default()
}

fn save_chat_session_ledger(data_root: &Path, ledger: &ChatSessionLedger) -> Result<(), KernelError> {
    let path = ledger_path(data_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(KernelError::Io)?;
    }
    let body = serde_json::to_string_pretty(ledger)
        .map_err(|e| KernelError::Invalid(format!("serialize chat-sessions.json failed: {e}")))?;
    atomic_write_str(&path, &body)
        .map_err(|e| KernelError::Io(std::io::Error::other(format!("save chat-sessions.json failed: {e}"))))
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

    pub fn resolve_effective_session_id(
        &self,
        agent_key: &str,
        requested_session_id: Option<&str>,
    ) -> String {
        if let Some(raw) = requested_session_id.map(str::trim).filter(|s| !s.is_empty()) {
            return normalize_session_id(Some(raw));
        }
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        if policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain {
            return DEFAULT_MAIN_SESSION_ID.to_string();
        }
        let ledger = self
            .chat_sessions
            .read()
            .unwrap_or_else(|e| e.into_inner());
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
            let ledger = self.chat_sessions.read().unwrap_or_else(|e| e.into_inner());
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
            ChatSessionRecord {
                session_id: sid.clone(),
                agent_key: agent_key.to_string(),
                project_id: project_id_from_agent_key(agent_key).to_string(),
                role: policy.role_segment.to_string(),
                is_main: false,
                is_sub_session: is_sub,
                title: default_session_title(false, is_sub),
                created_at: now.clone(),
                updated_at: now,
                last_message_preview: None,
                message_count: 0,
                archived: false,
            }
        };
        {
            let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
            ledger.sessions.entry(key).or_insert_with(|| rec.clone());
            save_chat_session_ledger(&self.config.data_root, &ledger)?;
        }
        Ok(rec)
    }

    fn live_session_slots_for_agent(&self, agent_key: &str) -> HashSet<String> {
        let st = self.read_state();
        st.tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.status.is_live()
                    && (t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key))
            })
            .map(|t| normalize_session_id(t.session_id.as_deref()))
            .collect()
    }

    pub fn session_record_to_json(&self, rec: &ChatSessionRecord, live_slots: &HashSet<String>) -> Value {
        let mut v = serde_json::to_value(rec).unwrap_or_else(|_| json!({}));
        if let Some(obj) = v.as_object_mut() {
            obj.insert("hasLiveTask".into(), Value::Bool(live_slots.contains(&rec.session_id)));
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
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let main_path = self.chat_path_for_session(Some(agent_key), Some(DEFAULT_MAIN_SESSION_ID));
        let main_key = session_ledger_key(agent_key, DEFAULT_MAIN_SESSION_ID);
        let should_hydrate_main = {
            let ledger = self.chat_sessions.read().unwrap_or_else(|e| e.into_inner());
            !ledger.sessions.contains_key(&main_key)
                && (main_path.is_file() || policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain)
        };
        if should_hydrate_main {
            let rec = self.build_main_record_from_disk(agent_key);
            let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
            ledger.sessions.entry(main_key).or_insert(rec);
            if let Err(err) = save_chat_session_ledger(&self.config.data_root, &ledger) {
                eprintln!("[ha-runtime][chat_sessions] hydrate main save failed: {err}");
            }
        }
        let ledger = self.chat_sessions.read().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<ChatSessionRecord> = ledger
            .sessions
            .values()
            .filter(|rec| rec.agent_key == agent_key && (include_archived || !rec.archived))
            .cloned()
            .collect();
        if items.is_empty() {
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
        if let Some(ak) = agent_key.map(str::trim).filter(|s| !s.is_empty()) {
            let active_sid = self.resolve_effective_session_id(ak, None);
            let sessions = self.list_sessions_json_for_agent(ak, include_archived, limit);
            return json!({
                "ok": true,
                "agentKey": ak,
                "activeSessionId": active_sid,
                "sessionPolicy": Self::session_policy_json(ak),
                "sessions": sessions,
            });
        }
        let pid_filter = project_id.map(str::trim).filter(|s| !s.is_empty());
        let mut agent_keys: Vec<String> = {
            let ledger = self.chat_sessions.read().unwrap_or_else(|e| e.into_inner());
            let mut set: HashSet<String> = ledger
                .sessions
                .values()
                .filter(|r| pid_filter.is_none_or(|p| r.project_id == p))
                .map(|r| r.agent_key.clone())
                .collect();
            if pid_filter.is_none_or(ha_types::is_global_project) {
                set.insert(ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            }
            let mut list: Vec<String> = set.into_iter().collect();
            list.sort();
            list
        };
        // Ensure registered project explicit/tech_master roles are represented when scoped to a project.
        if let Some(pid) = pid_filter {
            if !ha_types::is_global_project(pid) {
                let exp = format!("{pid}:explicit");
                let tm = format!("{pid}:tech_master");
                if !agent_keys.contains(&exp) {
                    agent_keys.push(exp);
                }
                if !agent_keys.contains(&tm) {
                    agent_keys.push(tm);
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
                        "非 CEO 角色不支持子会话，请直接新建独立会话。".into(),
                    ));
                }
                true
            }
            Some(false) => {
                if !policy.allow_create_new {
                    return Err(KernelError::Invalid(
                        "CEO 保持唯一主会话，请使用子会话（/side）或重置当前会话（/new）。".into(),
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
                        "角色 `{}` 不支持多会话创建",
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

        let sid = match explicit_session_id.map(str::trim).filter(|s| !s.is_empty()) {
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

        {
            let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
            ledger
                .sessions
                .insert(session_ledger_key(agent_key, &sid), rec.clone());
            // CEO default entry MUST stay `"main"`; only MultiSession roles update last active default.
            if policy.default_entry == ChatSessionDefaultEntryMode::LastActiveOrMain {
                ledger
                    .last_active_by_agent
                    .insert(agent_key.to_string(), sid.clone());
            }
            save_chat_session_ledger(&self.config.data_root, &ledger)?;
        }

        self.broadcast_update(
            "session.updated",
            json!({
                "agentKey": agent_key,
                "sessionId": sid,
                "action": "created",
                "isSubSession": is_sub_session,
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
            let ledger = self.chat_sessions.read().unwrap_or_else(|e| e.into_inner());
            ledger
                .sessions
                .get(&key)
                .filter(|r| !r.archived)
                .cloned()
                .ok_or_else(|| KernelError::Invalid(format!("未找到活跃会话 `{sid}`")))?
        };
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        if policy.default_entry == ChatSessionDefaultEntryMode::LastActiveOrMain {
            let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
            ledger
                .last_active_by_agent
                .insert(agent_key.to_string(), rec.session_id.clone());
            save_chat_session_ledger(&self.config.data_root, &ledger)?;
        }
        Ok(rec)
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
        let updated = {
            let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
            let rec = ledger
                .sessions
                .get_mut(&key)
                .ok_or_else(|| KernelError::Invalid(format!("未找到会话 `{sid}`")))?;
            rec.title = clean_title;
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            let cloned = rec.clone();
            save_chat_session_ledger(&self.config.data_root, &ledger)?;
            cloned
        };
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
        let key = session_ledger_key(agent_key, &sid);
        let next_active_sid = {
            let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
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
                        ledger.last_active_by_agent.insert(agent_key.to_string(), next.clone());
                    }
                    None => {
                        ledger.last_active_by_agent.remove(agent_key);
                    }
                }
            }
            save_chat_session_ledger(&self.config.data_root, &ledger)?;
            if policy.default_entry == ChatSessionDefaultEntryMode::AlwaysMain {
                DEFAULT_MAIN_SESSION_ID.to_string()
            } else {
                ledger
                    .last_active_by_agent
                    .get(agent_key)
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_MAIN_SESSION_ID.to_string())
            }
        };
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
            "nextSessionId": next_active_sid,
        }))
    }

    pub(crate) fn touch_session_on_message(
        &self,
        agent_key: &str,
        session_id: &str,
        role: &str,
        content: &str,
    ) {
        let sid = normalize_session_id(Some(session_id));
        let key = session_ledger_key(agent_key, &sid);
        let policy = lookup_chat_session_role_policy_by_key(agent_key);
        let now = chrono::Utc::now().to_rfc3339();
        let preview = sanitize_single_line(content, MAX_PREVIEW_CHARS);
        let auto_title = if role == "user" {
            let t = sanitize_single_line(content, MAX_TITLE_CHARS);
            (!t.is_empty()).then_some(t)
        } else {
            None
        };
        let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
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
        rec.archived = false;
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
        if role == "user" && policy.default_entry == ChatSessionDefaultEntryMode::LastActiveOrMain {
            ledger
                .last_active_by_agent
                .insert(agent_key.to_string(), sid);
        }
        if let Err(err) = save_chat_session_ledger(&self.config.data_root, &ledger) {
            eprintln!("[ha-runtime][chat_sessions] touch_session_on_message save failed: {err}");
        }
    }

    pub(crate) fn reset_session_metadata(&self, agent_key: &str, session_id: &str) {
        let sid = normalize_session_id(Some(session_id));
        let key = session_ledger_key(agent_key, &sid);
        let mut ledger = self.chat_sessions.write().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = ledger.sessions.get_mut(&key) {
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            rec.message_count = 0;
            rec.last_message_preview = None;
            if let Err(err) = save_chat_session_ledger(&self.config.data_root, &ledger) {
                eprintln!("[ha-runtime][chat_sessions] reset_session_metadata save failed: {err}");
            }
        }
    }

    pub(crate) fn resolve_task_session_id(&self, task_id: Option<&str>) -> Option<String> {
        let tid = task_id.map(str::trim).filter(|s| !s.is_empty())?;
        let st = self.read_state();
        st.tasks
            .get(tid)
            .and_then(|t| t.session_id.clone())
    }
}
