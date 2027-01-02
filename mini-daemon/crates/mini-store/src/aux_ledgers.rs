//! Real `~/.humanagent` auxiliary durable ledgers using shared generic load/save helpers
//! (zero duplicate boilerplate). Includes `tool-idempotency.jsonl` Reconcile-Before-Act WAL.

use crate::atomic::{atomic_write_json, read_json_optional, validate_safe_segment};
use crate::error::{StoreError, StoreResult};
use crate::wal::{append_line_durable, read_last_seq_from_tail, read_tail_string, JsonlReplay, JsonlStore};
use chrono::Utc;
use mini_config::entities::{BoardEntry, DesignSession, WorkspaceRecord};
use mini_config::provider_config::{
    AgentInboxMessage, ChatSessionLedger, ChatSessionRecord, ClusterStatusRecord, LearnedPermissionEntry,
    ManagedExecJob, McpEventSubscription, McpServerConfig, ModelMessage, PatrolJobRecord,
    QueuedChatItem, ToolIdempotencyRecord, VaultSecretEntry,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Bounded O(1) tail page returned by `JsonlStore::read_chat_history_tail`.
#[derive(Debug, Clone, Default)]
pub struct ChatHistoryTailPage {
    pub messages: Vec<Value>,
    pub oldest_seq: u64,
    pub latest_seq: u64,
    pub has_more_before: bool,
    pub incremental: bool,
}

fn normalize_chat_line_to_envelope(val: Value, fallback_seq: u64) -> Option<Value> {
    let Value::Object(mut map) = val else {
        return None;
    };
    if map.get("data").is_some_and(Value::is_object) && map.get("kind").is_some() {
        let seq = map
            .get("seq")
            .and_then(Value::as_u64)
            .unwrap_or(fallback_seq);
        map.insert("seq".to_string(), json!(seq));
        return Some(Value::Object(map));
    }
    let role = map.get("role")?.as_str()?.to_string();
    let content = map
        .get("content")
        .or_else(|| map.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ts = map
        .remove("ts")
        .or_else(|| map.remove("timestamp"))
        .unwrap_or_else(|| json!(""));
    let seq = map
        .remove("seq")
        .and_then(|v| v.as_u64())
        .unwrap_or(fallback_seq);
    map.insert("role".to_string(), json!(role));
    map.insert("content".to_string(), json!(content));
    Some(json!({
        "seq": seq,
        "ts": ts,
        "kind": "chat.message",
        "data": Value::Object(map),
    }))
}

fn sanitize_board_scope(scope_key: &str) -> String {
    let clean: String = scope_key
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    const INVALID_SEGMENTS: &[&str] = &["", ".", ".."];
    if INVALID_SEGMENTS.contains(&clean.as_str()) {
        "default".to_string()
    } else {
        clean
    }
}

fn legacy_board_matches_scope(entry: &BoardEntry, scope_key: &str) -> bool {
    if !entry.scope.is_empty() {
        return entry.scope == scope_key;
    }
    let proj = scope_key.strip_prefix("project:").unwrap_or(scope_key);
    if scope_key == "global" {
        return true;
    }
    entry.root_task_id == proj
        || entry
            .extra
            .get("projectId")
            .and_then(|v| v.as_str())
            .is_some_and(|p| p == proj)
        || entry
            .author_agent_key
            .split(':')
            .next()
            .is_some_and(|p| p == proj)
}

fn collect_jsonl_stems(dir: &Path, out: &mut BTreeSet<String>) -> StoreResult<()> {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(StoreError::io(dir, e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| StoreError::io(dir, e))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if !stem.is_empty() && !stem.starts_with('.') {
                    out.insert(stem.to_string());
                }
            }
        }
    }
    Ok(())
}

fn sanitize_path_key(raw: &str) -> StoreResult<String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(StoreError::InvalidId {
            label: "path_key",
            value: raw.to_string(),
        });
    }
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    validate_safe_segment("path_key", &clean)?;
    Ok(clean)
}

impl JsonlStore {
    // ---- Auxiliary durable file paths matching real `~/.humanagent` ----

    pub fn workspaces_json_path(&self) -> PathBuf { self.root_dir.join("workspaces.json") }
    pub fn chat_sessions_path(&self) -> PathBuf { self.root_dir.join("sessions").join("chat-sessions.json") }
    pub fn chat_dir(&self) -> PathBuf { self.root_dir.join("chat") }
    pub fn agent_inbox_path(&self) -> PathBuf { self.root_dir.join("agent-inbox.json") }
    pub fn chat_queues_path(&self) -> PathBuf { self.root_dir.join("chat-queues.json") }
    pub fn designs_dir(&self) -> PathBuf { self.root_dir.join("designs") }
    pub fn managed_exec_jobs_path(&self) -> PathBuf { self.root_dir.join("managed-exec-jobs.json") }
    pub fn inference_pause_path(&self) -> PathBuf { self.root_dir.join("inference-pause.json") }
    pub fn startup_gate_path(&self) -> PathBuf { self.root_dir.join("startup-inference-gate.json") }
    pub fn mcp_config_path(&self) -> PathBuf { self.root_dir.join("mcp.json") }
    pub fn mcp_servers_legacy_path(&self) -> PathBuf { self.root_dir.join("mcp-servers.json") }
    pub fn mcp_subscriptions_path(&self) -> PathBuf { self.root_dir.join("mcp-subscriptions.json") }
    pub fn mcp_subscriptions_legacy_path(&self) -> PathBuf { self.root_dir.join("mcp-event-subscriptions.json") }
    pub fn patrol_jobs_path(&self) -> PathBuf { self.root_dir.join("patrol-jobs.json") }
    pub fn cluster_state_path(&self) -> PathBuf { self.root_dir.join("cluster-state.json") }
    pub fn vault_path(&self) -> PathBuf { self.root_dir.join("vault.json") }
    pub fn vault_legacy_path(&self) -> PathBuf { self.root_dir.join("security").join("machine-vault.json") }
    pub fn learned_permissions_path(&self) -> PathBuf { self.root_dir.join("learned-permissions.json") }
    pub fn tool_idempotency_path(&self) -> PathBuf { self.root_dir.join("tool-idempotency.jsonl") }

    /// Legacy-compatible flat chat WAL path:
    /// - Main session: `chat/<agent_sanitized>.jsonl` (e.g. `chat/proj-4c3a9f85_tech_master.jsonl`)
    /// - Non-main session: `chat/<agent_sanitized>__<session_sanitized>.jsonl`
    pub fn chat_history_path(&self, agent_key: &str, session_id: &str) -> StoreResult<PathBuf> {
        let agent = sanitize_path_key(agent_key)?;
        let sid = session_id.trim();
        if sid.is_empty() || sid == "main" {
            return Ok(self.chat_dir().join(format!("{agent}.jsonl")));
        }
        let session = sanitize_path_key(sid)?;
        Ok(self.chat_dir().join(format!("{agent}__{session}.jsonl")))
    }

    fn legacy_nested_chat_history_path(&self, agent_key: &str, session_id: &str) -> StoreResult<PathBuf> {
        let agent = sanitize_path_key(agent_key)?;
        let sid = if session_id.trim().is_empty() { "main" } else { session_id.trim() };
        let session = sanitize_path_key(sid)?;
        Ok(self.chat_dir().join(agent).join(format!("{session}.jsonl")))
    }

    // ---- Shared generic JSON state-file helpers ----

    pub fn load_json_or_default<T: DeserializeOwned + Default>(&self, path: &Path) -> StoreResult<T> {
        Ok(read_json_optional(path)?.unwrap_or_default())
    }

    pub fn load_json_with_fallback<T: DeserializeOwned + Default>(
        &self,
        primary: &Path,
        fallback: &Path,
    ) -> StoreResult<T> {
        match read_json_optional(primary)? {
            Some(v) => Ok(v),
            None => self.load_json_or_default(fallback),
        }
    }

    pub fn save_json_locked<T: Serialize>(&self, path: &Path, value: &T) -> StoreResult<()> {
        self.with_path_lock(path, || atomic_write_json(path, value))
    }

    // ---- Real auxiliary ledgers (ultra-thin single-line delegations) ----

    pub fn load_workspaces_registry_json(&self) -> StoreResult<Value> {
        let Some(val) = read_json_optional::<Value>(&self.workspaces_json_path())? else {
            return Ok(serde_json::json!({ "globalProjects": [], "workspaces": [] }));
        };
        match val {
            Value::Object(mut m) => {
                m.entry("globalProjects".to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                m.entry("workspaces".to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                Ok(Value::Object(m))
            }
            Value::Array(arr) => Ok(serde_json::json!({ "globalProjects": [], "workspaces": arr })),
            _ => Ok(serde_json::json!({ "globalProjects": [], "workspaces": [] })),
        }
    }

    pub fn load_workspaces_json(&self) -> StoreResult<Vec<WorkspaceRecord>> {
        let reg = self.load_workspaces_registry_json()?;
        let Some(list) = reg.get("workspaces").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for v in list {
            // Support both legacy `{ id, name, cwd, projects: [...] }` and flat `WorkspaceRecord`.
            if let Ok(rec) = serde_json::from_value::<WorkspaceRecord>(v.clone()) {
                out.push(rec);
            } else if let Some(obj) = v.as_object() {
                let id = obj
                    .get("id")
                    .or_else(|| obj.get("projectId"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() {
                    const WORKSPACE_KNOWN_FIELDS: &[&str] =
                        &["id", "projectId", "name", "cwd", "path", "createdAt"];
                    let extra = obj
                        .iter()
                        .filter(|(k, _)| !WORKSPACE_KNOWN_FIELDS.contains(&k.as_str()))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    out.push(WorkspaceRecord {
                        project_id: id.clone(),
                        name: obj.get("name").and_then(Value::as_str).unwrap_or(&id).to_string(),
                        path: obj
                            .get("cwd")
                            .or_else(|| obj.get("path"))
                            .and_then(Value::as_str)
                            .unwrap_or(".")
                            .to_string(),
                        created_at: obj
                            .get("createdAt")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        extra,
                    });
                }
            }
        }
        Ok(out)
    }
    pub fn save_workspaces_json(&self, items: &[WorkspaceRecord]) -> StoreResult<()> { self.save_json_locked(&self.workspaces_json_path(), &items) }

    pub fn load_chat_sessions(&self) -> StoreResult<ChatSessionLedger> { self.load_json_or_default(&self.chat_sessions_path()) }
    pub fn save_chat_sessions(&self, ledger: &ChatSessionLedger) -> StoreResult<()> { self.save_json_locked(&self.chat_sessions_path(), ledger) }

    /// Atomically update or create a chat session record's title (clamped to <= 50 Unicode chars)
    /// under a single path lock, isolating each `(agent_key, session_id)` via composite key.
    pub fn upsert_chat_session_title_locked(
        &self,
        agent_key: &str,
        session_id: &str,
        project_id: &str,
        role: &str,
        raw_title: &str,
        ts: &str,
    ) -> StoreResult<ChatSessionRecord> {
        let sid = if session_id.trim().is_empty() {
            "main"
        } else {
            session_id.trim()
        };
        let bounded: String = raw_title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(50)
            .collect();
        let path = self.chat_sessions_path();
        self.with_path_lock(&path, || {
            let mut ledger: ChatSessionLedger =
                read_json_optional(&path)?.unwrap_or_default();
            let existing_key = ledger.sessions.iter().find_map(|(k, rec)| {
                if rec.agent_key == agent_key
                    && Self::canonical_sidebar_session_id(k, agent_key, &rec.session_id).as_deref()
                        == Some(sid)
                {
                    Some(k.clone())
                } else {
                    None
                }
            });
            let record = if let Some(key) = existing_key {
                let Some(rec) = ledger.sessions.get_mut(&key) else {
                    return Err(StoreError::NotFound {
                        kind: "chat_session".to_string(),
                        id: key,
                    });
                };
                rec.title = bounded.clone();
                rec.updated_at = ts.to_string();
                rec.clone()
            } else {
                let composite = format!("{agent_key}#{sid}");
                let rec = ChatSessionRecord {
                    session_id: sid.to_string(),
                    agent_key: agent_key.to_string(),
                    project_id: project_id.to_string(),
                    role: role.to_string(),
                    is_main: sid == "main",
                    is_sub_session: sid != "main",
                    title: bounded,
                    created_at: ts.to_string(),
                    updated_at: ts.to_string(),
                    last_message_preview: None,
                    message_count: 0,
                    archived: false,
                    extra: BTreeMap::new(),
                };
                ledger.sessions.insert(composite, rec.clone());
                rec
            };
            ledger
                .last_active_by_agent
                .insert(agent_key.to_string(), sid.to_string());
            atomic_write_json(&path, &ledger)?;
            Ok(record)
        })
    }

    pub fn append_chat_message(&self, agent_key: &str, session_id: &str, msg: &ModelMessage) -> StoreResult<()> {
        self.append_jsonl_record(&self.chat_history_path(agent_key, session_id)?, msg)
    }

    /// Append a legacy-compatible `chat.message` WAL envelope using O(1) tail `seq` lookup.
    pub fn append_chat_message_envelope(
        &self,
        agent_key: &str,
        session_id: &str,
        role: &str,
        content: &str,
        task_id: Option<&str>,
    ) -> StoreResult<Value> {
        let path = self.chat_history_path(agent_key, session_id)?;
        self.with_path_lock(&path, || {
            let next_seq = read_last_seq_from_tail(&path)?.saturating_add(1);
            let mut data = serde_json::Map::new();
            data.insert("role".to_string(), json!(role));
            data.insert("content".to_string(), json!(content));
            if let Some(tid) = task_id.filter(|s| !s.is_empty()) {
                data.insert("taskId".to_string(), json!(tid));
            }
            let env = json!({
                "seq": next_seq,
                "ts": Utc::now().to_rfc3339(),
                "kind": "chat.message",
                "data": Value::Object(data),
            });
            let mut line = serde_json::to_vec(&env).map_err(|e| StoreError::json(&path, e))?;
            line.push(b'\n');
            append_line_durable(&path, &line)?;
            Ok(env)
        })
    }

    /// O(1) tail-only reader for legacy `chat/<agent>.jsonl` / `chat/<agent>__<session>.jsonl`
    /// (falls back to nested `chat/<agent>/<session>.jsonl` only if flat file does not exist).
    pub fn read_chat_history_tail(
        &self,
        agent_key: &str,
        session_id: &str,
        limit: usize,
        before_seq: Option<u64>,
        since_seq: Option<u64>,
        max_tail_bytes: u64,
    ) -> StoreResult<ChatHistoryTailPage> {
        let primary = self.chat_history_path(agent_key, session_id)?;
        let path = if primary.is_file() {
            primary
        } else {
            let nested = self.legacy_nested_chat_history_path(agent_key, session_id)?;
            if nested.is_file() { nested } else { primary }
        };
        if !path.is_file() {
            return Ok(ChatHistoryTailPage::default());
        }
        let (tail_text, _total_bytes, byte_truncated) = read_tail_string(&path, max_tail_bytes)?;
        let mut envelopes = Vec::new();
        for (idx, raw) in tail_text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if let Some(env) = normalize_chat_line_to_envelope(val, (idx + 1) as u64) {
                    envelopes.push(env);
                }
            }
        }
        let latest_seq = envelopes
            .iter()
            .filter_map(|e| e.get("seq").and_then(Value::as_u64))
            .max()
            .unwrap_or(0);
        let lim = limit.clamp(1, 200);
        let mut incremental = false;
        let selected: Vec<Value> = if let Some(before) = before_seq {
            let mut filtered: Vec<Value> = envelopes
                .into_iter()
                .filter(|e| e.get("seq").and_then(Value::as_u64).unwrap_or(0) < before)
                .collect();
            let start = filtered.len().saturating_sub(lim);
            filtered.split_off(start)
        } else if let Some(since) = since_seq.filter(|s| *s > 0 && *s <= latest_seq) {
            incremental = true;
            envelopes
                .into_iter()
                .filter(|e| e.get("seq").and_then(Value::as_u64).unwrap_or(0) > since)
                .collect()
        } else {
            let start = envelopes.len().saturating_sub(lim);
            envelopes.split_off(start)
        };
        let oldest_seq = selected
            .first()
            .and_then(|e| e.get("seq").and_then(Value::as_u64))
            .unwrap_or(0);
        let has_more_before = !incremental && (byte_truncated || oldest_seq > 1);
        Ok(ChatHistoryTailPage {
            messages: selected,
            oldest_seq,
            latest_seq,
            has_more_before,
            incremental,
        })
    }

    /// Normalize a session map key/record into its canonical bare `sessionId`,
    /// rejecting empty IDs and internal `task-*` chat logs.
    fn canonical_sidebar_session_id(map_key: &str, agent_key: &str, raw_sid: &str) -> Option<String> {
        let trimmed = raw_sid.trim();
        let prefix = format!("{agent_key}#");
        let sid = if !trimmed.is_empty() {
            trimmed
        } else {
            map_key.strip_prefix(&prefix).unwrap_or(map_key).trim()
        };
        if sid.is_empty() || sid.starts_with("task-") {
            return None;
        }
        Some(sid.to_string())
    }

    fn prefer_session_value(existing: &Value, candidate: &Value) -> bool {
        let e_arch = existing.get("archived").and_then(Value::as_bool).unwrap_or(false);
        let c_arch = candidate.get("archived").and_then(Value::as_bool).unwrap_or(false);
        let e_ts = existing.get("updatedAt").and_then(Value::as_str).unwrap_or("");
        let c_ts = candidate.get("updatedAt").and_then(Value::as_str).unwrap_or("");
        match c_ts.cmp(e_ts) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => e_arch && !c_arch,
        }
    }

    /// Sort sidebar sessions deterministically: non-archived first, `isMain` first,
    /// newest `updatedAt` first, then `sessionId` descending.
    pub fn sort_sidebar_sessions(items: &mut [Value]) {
        items.sort_by(|a, b| {
            let a_arch = a.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let b_arch = b.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let a_main = a.get("isMain").and_then(Value::as_bool).unwrap_or(false);
            let b_main = b.get("isMain").and_then(Value::as_bool).unwrap_or(false);
            let a_ts = a.get("updatedAt").and_then(Value::as_str).unwrap_or("");
            let b_ts = b.get("updatedAt").and_then(Value::as_str).unwrap_or("");
            let a_sid = a.get("sessionId").and_then(Value::as_str).unwrap_or("");
            let b_sid = b.get("sessionId").and_then(Value::as_str).unwrap_or("");
            a_arch
                .cmp(&b_arch)
                .then_with(|| b_main.cmp(&a_main))
                .then_with(|| b_ts.cmp(a_ts))
                .then_with(|| b_sid.cmp(a_sid))
        });
    }

    /// List chat sessions for `agent_key`, merging `chat-sessions.json` with existing
    /// `chat/<agent>.jsonl` and non-task `chat/<agent>__*.jsonl` files on disk,
    /// strictly deduplicated by bare `sessionId`.
    pub fn list_chat_sessions_for_agent(&self, agent_key: &str) -> Vec<Value> {
        let mut by_id: BTreeMap<String, Value> = BTreeMap::new();
        if let Ok(ledger) = self.load_chat_sessions() {
            for (map_key, mut rec) in ledger.sessions {
                if rec.agent_key != agent_key {
                    continue;
                }
                let Some(sid) =
                    Self::canonical_sidebar_session_id(&map_key, agent_key, &rec.session_id)
                else {
                    continue;
                };
                rec.session_id = sid.clone();
                if let Ok(v) = serde_json::to_value(rec) {
                    let replace = by_id
                        .get(&sid)
                        .is_none_or(|existing| Self::prefer_session_value(existing, &v));
                    if replace {
                        by_id.insert(sid, v);
                    }
                }
            }
        }
        if let Ok(agent_clean) = sanitize_path_key(agent_key) {
            let main_name = format!("{agent_clean}.jsonl");
            let prefix = format!("{agent_clean}__");
            if let Ok(entries) = fs::read_dir(self.chat_dir()) {
                for entry in entries.flatten() {
                    let fname = entry.file_name().to_string_lossy().to_string();
                    if fname == main_name {
                        by_id.entry("main".to_string()).or_insert_with(|| {
                            json!({
                                "sessionId": "main",
                                "agentKey": agent_key,
                                "title": "主会话",
                                "isMain": true,
                                "archived": false,
                            })
                        });
                    } else if let Some(rest) = fname.strip_prefix(&prefix) {
                        if let Some(sid) = rest
                            .strip_suffix(".jsonl")
                            .filter(|s| !s.is_empty() && !s.starts_with("task-"))
                        {
                            by_id.entry(sid.to_string()).or_insert_with(|| {
                                json!({
                                    "sessionId": sid,
                                    "agentKey": agent_key,
                                    "title": sid,
                                    "isMain": false,
                                    "archived": false,
                                })
                            });
                        }
                    }
                }
            }
        }
        let mut out: Vec<Value> = by_id.into_values().collect();
        Self::sort_sidebar_sessions(&mut out);
        out
    }

    pub fn read_chat_history(&self, agent_key: &str, session_id: &str) -> StoreResult<JsonlReplay<ModelMessage>> {
        self.read_jsonl_records(&self.chat_history_path(agent_key, session_id)?)
    }

    pub fn load_agent_inbox(&self) -> StoreResult<Vec<AgentInboxMessage>> { self.load_json_or_default(&self.agent_inbox_path()) }
    pub fn save_agent_inbox(&self, items: &[AgentInboxMessage]) -> StoreResult<()> { self.save_json_locked(&self.agent_inbox_path(), &items) }

    /// Atomically load, mutate, and persist `agent-inbox.json` under a single path lock.
    pub fn update_agent_inbox_locked<F, R>(&self, f: F) -> StoreResult<R>
    where
        F: FnOnce(&mut Vec<AgentInboxMessage>) -> R,
    {
        let path = self.agent_inbox_path();
        self.with_path_lock(&path, || {
            let mut items: Vec<AgentInboxMessage> = read_json_optional(&path)?.unwrap_or_default();
            let out = f(&mut items);
            atomic_write_json(&path, &items)?;
            Ok(out)
        })
    }

    /// Atomically load, mutate, and persist `runtime-settings.json` under a single path lock.
    pub fn update_runtime_settings_locked<F>(&self, f: F) -> StoreResult<Value>
    where
        F: FnOnce(&mut serde_json::Map<String, Value>),
    {
        let path = self.runtime_settings_path();
        self.with_path_lock(&path, || {
            let mut obj = read_json_optional::<Value>(&path)?
                .and_then(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                })
                .unwrap_or_default();
            f(&mut obj);
            let val = Value::Object(obj);
            atomic_write_json(&path, &val)?;
            Ok(val)
        })
    }

    pub fn load_chat_queues(&self) -> StoreResult<BTreeMap<String, Vec<QueuedChatItem>>> {
        self.load_json_or_default(&self.chat_queues_path())
    }
    pub fn save_chat_queues(&self, queues: &BTreeMap<String, Vec<QueuedChatItem>>) -> StoreResult<()> {
        self.save_json_locked(&self.chat_queues_path(), queues)
    }

    pub fn load_design_file(&self, design_id: &str) -> StoreResult<Option<DesignSession>> {
        validate_safe_segment("design_id", design_id)?;
        read_json_optional(&self.designs_dir().join(format!("{design_id}.json")))
    }
    pub fn save_design_file(&self, design: &DesignSession) -> StoreResult<()> {
        validate_safe_segment("design_id", &design.design_id)?;
        self.save_json_locked(&self.designs_dir().join(format!("{}.json", design.design_id)), design)
    }
    pub fn list_design_files(&self) -> StoreResult<Vec<DesignSession>> {
        let dir = self.designs_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StoreError::io(&dir, e)),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| StoreError::io(&dir, e))?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Some(d) = read_json_optional::<DesignSession>(&path)? {
                    out.push(d);
                }
            }
        }
        out.sort_by(|a, b| a.design_id.cmp(&b.design_id));
        Ok(out)
    }

    pub fn load_managed_exec_jobs(&self) -> StoreResult<Vec<ManagedExecJob>> { self.load_json_or_default(&self.managed_exec_jobs_path()) }
    pub fn save_managed_exec_jobs(&self, items: &[ManagedExecJob]) -> StoreResult<()> { self.save_json_locked(&self.managed_exec_jobs_path(), &items) }

    pub fn load_inference_pause(&self) -> StoreResult<Option<Value>> { read_json_optional(&self.inference_pause_path()) }
    pub fn save_inference_pause(&self, val: &Value) -> StoreResult<()> { self.save_json_locked(&self.inference_pause_path(), val) }

    pub fn load_startup_gate(&self) -> StoreResult<Option<Value>> { read_json_optional(&self.startup_gate_path()) }
    pub fn save_startup_gate(&self, val: &Value) -> StoreResult<()> { self.save_json_locked(&self.startup_gate_path(), val) }
    pub fn remove_startup_gate(&self) -> StoreResult<()> {
        let path = self.startup_gate_path();
        self.with_path_lock(&path, || match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(StoreError::io(&path, e)),
        })
    }

    /// Collect all task IDs referenced by `inference-pause.json` and `startup-inference-gate.json`
    /// so hot boot and `active-tasks-index.json` never drop paused or startup-gated tasks.
    pub fn collect_protected_pause_and_gate_task_ids(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let push_val = |v: &Value, dst: &mut BTreeSet<String>| {
            if let Some(arr) = v.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        dst.insert(s.to_string());
                    }
                }
            } else if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                dst.insert(s.to_string());
            }
        };
        if let Ok(Some(pause)) = self.load_inference_pause() {
            if let Some(v) = pause.get("globalFrozenTaskIds") {
                push_val(v, &mut ids);
            }
            for map_key in ["pausedProjects", "pausedAgents"] {
                if let Some(obj) = pause.get(map_key).and_then(Value::as_object) {
                    for val in obj.values() {
                        push_val(val, &mut ids);
                    }
                }
            }
        }
        if let Ok(Some(gate)) = self.load_startup_gate() {
            if let Some(v) = gate.get("pendingTaskIds") {
                push_val(v, &mut ids);
            }
        }
        ids
    }

    pub fn load_mcp_configs(&self) -> StoreResult<Vec<McpServerConfig>> { self.load_json_with_fallback(&self.mcp_config_path(), &self.mcp_servers_legacy_path()) }
    pub fn save_mcp_configs(&self, items: &[McpServerConfig]) -> StoreResult<()> { self.save_json_locked(&self.mcp_config_path(), &items) }

    pub fn load_mcp_subscriptions(&self) -> StoreResult<Vec<McpEventSubscription>> { self.load_json_with_fallback(&self.mcp_subscriptions_path(), &self.mcp_subscriptions_legacy_path()) }
    pub fn save_mcp_subscriptions(&self, items: &[McpEventSubscription]) -> StoreResult<()> { self.save_json_locked(&self.mcp_subscriptions_path(), &items) }

    pub fn load_patrol_jobs(&self) -> StoreResult<Vec<PatrolJobRecord>> { self.load_json_or_default(&self.patrol_jobs_path()) }
    pub fn save_patrol_jobs(&self, items: &[PatrolJobRecord]) -> StoreResult<()> { self.save_json_locked(&self.patrol_jobs_path(), &items) }

    pub fn load_cluster_state(&self) -> StoreResult<ClusterStatusRecord> { self.load_json_or_default(&self.cluster_state_path()) }
    pub fn save_cluster_state(&self, state: &ClusterStatusRecord) -> StoreResult<()> { self.save_json_locked(&self.cluster_state_path(), state) }

    pub fn load_vault(&self) -> StoreResult<Vec<VaultSecretEntry>> { self.load_json_with_fallback(&self.vault_path(), &self.vault_legacy_path()) }
    pub fn save_vault(&self, items: &[VaultSecretEntry]) -> StoreResult<()> { self.save_json_locked(&self.vault_path(), &items) }

    pub fn load_learned_permissions(&self) -> StoreResult<Vec<LearnedPermissionEntry>> { self.load_json_or_default(&self.learned_permissions_path()) }
    pub fn save_learned_permissions(&self, items: &[LearnedPermissionEntry]) -> StoreResult<()> { self.save_json_locked(&self.learned_permissions_path(), &items) }

    /// Look up the latest WAL idempotency record for `tool_call_id` (bounded tail + cache).
    pub fn find_tool_idempotency(&self, tool_call_id: &str) -> StoreResult<Option<ToolIdempotencyRecord>> {
        self.find_tool_idempotency_bounded(tool_call_id)
    }

    /// Append a `tool_call_id` idempotency record to `tool-idempotency.jsonl` (rotates at 2 MB).
    pub fn record_tool_idempotency(&self, rec: &ToolIdempotencyRecord) -> StoreResult<()> {
        self.record_tool_idempotency_with_limit(rec, crate::idempotency::TOOL_IDEMPOTENCY_MAX_BYTES)
    }

    // ---- Unified scoped board JSONL storage (`board/<scope>.jsonl` + legacy fallback) ----

    pub fn scoped_board_dir(&self) -> PathBuf {
        self.root_dir.join("board")
    }

    pub fn legacy_swarm_boards_dir(&self) -> PathBuf {
        self.root_dir.join("swarm-boards")
    }

    pub fn scoped_board_path(&self, scope_key: &str) -> PathBuf {
        self.scoped_board_dir()
            .join(format!("{}.jsonl", sanitize_board_scope(scope_key)))
    }

    fn read_scoped_board_unlocked(&self, scope_key: &str) -> StoreResult<Vec<BoardEntry>> {
        let mut by_id: BTreeMap<String, BoardEntry> = BTreeMap::new();
        let mut anonymous: Vec<BoardEntry> = Vec::new();
        let mut ingest = |entries: Vec<BoardEntry>| {
            for entry in entries {
                if entry.entry_id.is_empty() {
                    anonymous.push(entry);
                } else {
                    by_id.insert(entry.entry_id.clone(), entry);
                }
            }
        };

        // 1. Legacy `board.jsonl` fallback filtered to scope.
        let legacy_flat = self.read_jsonl_records::<BoardEntry>(&self.board_path())?;
        ingest(
            legacy_flat
                .records
                .into_iter()
                .filter(|e| legacy_board_matches_scope(e, scope_key))
                .collect(),
        );

        // 2. Legacy `swarm-boards/<proj>.jsonl` fallback.
        let legacy_proj = scope_key.strip_prefix("project:").unwrap_or(scope_key);
        let legacy_swarm_path = self
            .legacy_swarm_boards_dir()
            .join(format!("{}.jsonl", sanitize_board_scope(legacy_proj)));
        ingest(self.read_jsonl_records::<BoardEntry>(&legacy_swarm_path)?.records);

        // 3. Authoritative `board/<scope>.jsonl` wins on matching `entry_id`.
        ingest(
            self.read_jsonl_records::<BoardEntry>(&self.scoped_board_path(scope_key))?
                .records,
        );

        let mut merged: Vec<BoardEntry> = by_id.into_values().chain(anonymous).collect();
        merged.sort_by(|a, b| {
            a.seq
                .cmp(&b.seq)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.entry_id.cmp(&b.entry_id))
        });
        Ok(merged)
    }

    /// Append a board entry to `board/<scope_sanitized>.jsonl` with per-board monotonic `seq`.
    pub fn append_scoped_board_entry(
        &self,
        scope_key: &str,
        mut entry: BoardEntry,
    ) -> StoreResult<BoardEntry> {
        let path = self.scoped_board_path(scope_key);
        let written = self.with_path_lock(&path, || {
            if entry.scope.is_empty() {
                entry.scope = scope_key.to_string();
            }
            if entry.seq == 0 {
                let existing = self.read_scoped_board_unlocked(scope_key)?;
                let max_seq = existing.iter().map(|e| e.seq).max().unwrap_or(0);
                entry.seq = max_seq.saturating_add(1);
            }
            let mut line = serde_json::to_vec(&entry).map_err(|e| StoreError::json(&path, e))?;
            line.push(b'\n');
            append_line_durable(&path, &line)?;
            Ok(entry)
        })?;
        self.update_snapshot_board_push(written.clone());
        Ok(written)
    }

    /// Read scoped board entries merging legacy `swarm-boards/` and `board.jsonl` fallbacks, sorted by `seq`.
    pub fn read_scoped_board(&self, scope_key: &str) -> StoreResult<Vec<BoardEntry>> {
        let path = self.scoped_board_path(scope_key);
        self.with_path_lock(&path, || self.read_scoped_board_unlocked(scope_key))
    }

    /// List unique scoped board keys across `board/*.jsonl` and legacy `swarm-boards/*.jsonl`.
    pub fn list_scoped_board_keys(&self) -> StoreResult<Vec<String>> {
        let mut keys = BTreeSet::new();
        collect_jsonl_stems(&self.scoped_board_dir(), &mut keys)?;
        collect_jsonl_stems(&self.legacy_swarm_boards_dir(), &mut keys)?;
        Ok(keys.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_workspaces_json_serializes_without_duplicate_name_field() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "ws-dup-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).expect("mkdir");
        let store = JsonlStore::new(&root);
        let ws_json = serde_json::json!({
            "globalProjects": [],
            "workspaces": [
                {
                    "id": "ws-1",
                    "name": "Alpha Workspace",
                    "cwd": "/tmp/alpha",
                    "projects": []
                }
            ]
        });
        fs::write(
            store.workspaces_json_path(),
            serde_json::to_vec(&ws_json).expect("json"),
        )
        .expect("write workspaces.json");
        let records = store.load_workspaces_json().expect("load");
        assert_eq!(records.len(), 1);
        let encoded = serde_json::to_string(&records[0]).expect("encode");
        assert_eq!(encoded.matches("\"name\"").count(), 1, "encoded={encoded}");
        assert!(!records[0].extra.contains_key("name"));
        assert!(!records[0].extra.contains_key("id"));
        // Verify JSONL roundtrip succeeds cleanly.
        let parsed: WorkspaceRecord = serde_json::from_str(&encoded).expect("roundtrip");
        assert_eq!(parsed.name, "Alpha Workspace");
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn legacy_flat_chat_tail_read_and_session_discovery_handle_large_files() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "chat-tail-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(root.join("chat")).expect("mkdir chat");
        let store = JsonlStore::new(&root);
        let main_path = store.chat_history_path("proj-4c3a9f85:tech_master", "main").expect("main path");
        assert_eq!(main_path, root.join("chat").join("proj-4c3a9f85_tech_master.jsonl"));
        let sub_path = store.chat_history_path("proj-4c3a9f85:tech_master", "sess-abc").expect("sub path");
        assert_eq!(sub_path, root.join("chat").join("proj-4c3a9f85_tech_master__sess-abc.jsonl"));

        // Write > 2 MB synthetic legacy chat.message WAL log.
        let pad = "x".repeat(4096);
        let mut buf = String::new();
        for seq in 1..=600u64 {
            buf.push_str(&format!(
                "{{\"seq\":{seq},\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"chat.message\",\"data\":{{\"role\":\"assistant\",\"content\":\"msg-{seq}-{pad}\"}}}}\n"
            ));
        }
        fs::write(&main_path, &buf).expect("write >2MB chat");
        assert!(fs::metadata(&main_path).expect("meta").len() > 2 * 1024 * 1024);

        let page = store
            .read_chat_history_tail("proj-4c3a9f85:tech_master", "main", 5, None, None, 512 * 1024)
            .expect("tail read");
        assert_eq!(page.messages.len(), 5);
        assert_eq!(page.latest_seq, 600);
        assert!(page.has_more_before);
        assert!(!page.incremental);
        assert_eq!(page.messages[4]["seq"], 600);

        let inc = store
            .read_chat_history_tail("proj-4c3a9f85:tech_master", "main", 20, None, Some(598), 512 * 1024)
            .expect("incremental read");
        assert!(inc.incremental);
        assert_eq!(inc.messages.len(), 2);
        assert_eq!(inc.messages[0]["seq"], 599);

        // Append via envelope helper assigns seq 601 cleanly.
        let appended = store
            .append_chat_message_envelope("proj-4c3a9f85:tech_master", "main", "user", "hi vivo", Some("task-1"))
            .expect("append envelope");
        assert_eq!(appended["seq"], 601);

        // Session discovery includes both main and __sess-abc.
        fs::write(
            &sub_path,
            "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"chat.message\",\"data\":{\"role\":\"user\",\"content\":\"sub\"}}\n",
        )
        .expect("write sub session");
        let sessions = store.list_chat_sessions_for_agent("proj-4c3a9f85:tech_master");
        let sids: Vec<&str> = sessions
            .iter()
            .filter_map(|s| s.get("sessionId").and_then(Value::as_str))
            .collect();
        assert!(sids.contains(&"main"), "missing main in {sids:?}");
        assert!(sids.contains(&"sess-abc"), "missing sess-abc in {sids:?}");
        fs::remove_dir_all(&root).expect("cleanup");
    }
}
