//! Real `~/.humanagent` auxiliary durable ledgers using shared generic load/save helpers
//! (zero duplicate boilerplate). Includes `tool-idempotency.jsonl` Reconcile-Before-Act WAL.

use crate::atomic::{atomic_write_json, read_json_optional, validate_safe_segment};
use crate::error::{StoreError, StoreResult};
use crate::wal::{JsonlReplay, JsonlStore};
use mini_config::entities::{BoardEntry, DesignSession, WorkspaceRecord};
use mini_config::provider_config::{
    AgentInboxMessage, ChatSessionLedger, ClusterStatusRecord, LearnedPermissionEntry,
    ManagedExecJob, McpEventSubscription, McpServerConfig, ModelMessage, PatrolJobRecord,
    ToolIdempotencyRecord, VaultSecretEntry,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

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
    if clean.is_empty() || clean == "." || clean == ".." {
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
    pub fn designs_dir(&self) -> PathBuf { self.root_dir.join("designs") }
    pub fn managed_exec_jobs_path(&self) -> PathBuf { self.root_dir.join("managed-exec-jobs.json") }
    pub fn inference_pause_path(&self) -> PathBuf { self.root_dir.join("inference-pause.json") }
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

    pub fn chat_history_path(&self, agent_key: &str, session_id: &str) -> StoreResult<PathBuf> {
        let agent = sanitize_path_key(agent_key)?;
        let session = sanitize_path_key(session_id)?;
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
                    let extra = obj
                        .iter()
                        .filter(|(k, _)| {
                            !matches!(
                                k.as_str(),
                                "id" | "projectId" | "name" | "cwd" | "path" | "createdAt"
                            )
                        })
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

    pub fn append_chat_message(&self, agent_key: &str, session_id: &str, msg: &ModelMessage) -> StoreResult<()> {
        self.append_jsonl_record(&self.chat_history_path(agent_key, session_id)?, msg)
    }
    pub fn read_chat_history(&self, agent_key: &str, session_id: &str) -> StoreResult<JsonlReplay<ModelMessage>> {
        self.read_jsonl_records(&self.chat_history_path(agent_key, session_id)?)
    }

    pub fn load_agent_inbox(&self) -> StoreResult<Vec<AgentInboxMessage>> { self.load_json_or_default(&self.agent_inbox_path()) }
    pub fn save_agent_inbox(&self, items: &[AgentInboxMessage]) -> StoreResult<()> { self.save_json_locked(&self.agent_inbox_path(), &items) }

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

    /// Look up the latest WAL idempotency record for `tool_call_id` (Reconcile-Before-Act).
    pub fn find_tool_idempotency(&self, tool_call_id: &str) -> StoreResult<Option<ToolIdempotencyRecord>> {
        let replay = self.read_jsonl_records::<ToolIdempotencyRecord>(&self.tool_idempotency_path())?;
        Ok(replay
            .records
            .into_iter()
            .rev()
            .find(|r| r.tool_call_id == tool_call_id))
    }

    /// Append a `tool_call_id` idempotency record to `tool-idempotency.jsonl`.
    pub fn record_tool_idempotency(&self, rec: &ToolIdempotencyRecord) -> StoreResult<()> {
        self.append_jsonl_record(&self.tool_idempotency_path(), rec)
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
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
            let mut line = serde_json::to_vec(&entry).map_err(|e| StoreError::json(&path, e))?;
            line.push(b'\n');
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|e| StoreError::io(&path, e))?;
            file.write_all(&line).map_err(|e| StoreError::io(&path, e))?;
            file.sync_data().map_err(|e| StoreError::io(&path, e))?;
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
}
