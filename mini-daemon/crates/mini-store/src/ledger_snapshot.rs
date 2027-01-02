//! Core snapshot data types and WAL entity-map normalization helpers
//! extracted from `ledger.rs`.

use crate::error::StoreResult;
use crate::wal::JsonlStore;
use chrono::Utc;
use mini_config::entities::{
    BoardEntry, BugRecord, DesignSession, EntityKind, MemoryEntry, SessionRecord, TaskSnapshot,
    TicketRecord, WorkspaceRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Unified entity value keyed by `EntityKind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "entityKind", content = "record", rename_all = "snake_case")]
pub enum EntityRecord {
    Task(TaskSnapshot),
    Session(SessionRecord),
    Bug(BugRecord),
    Ticket(TicketRecord),
    Board(BoardEntry),
    Design(DesignSession),
    Memory(MemoryEntry),
}

impl EntityRecord {
    pub fn kind(&self) -> EntityKind {
        match self {
            Self::Task(_) => EntityKind::Task,
            Self::Session(_) => EntityKind::Session,
            Self::Bug(_) => EntityKind::Bug,
            Self::Ticket(_) => EntityKind::Ticket,
            Self::Board(_) => EntityKind::Board,
            Self::Design(_) => EntityKind::Design,
            Self::Memory(_) => EntityKind::Memory,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Task(r) => &r.task_id,
            Self::Session(r) => &r.session_id,
            Self::Bug(r) => &r.bug_id,
            Self::Ticket(r) => &r.ticket_id,
            Self::Board(r) => &r.entry_id,
            Self::Design(r) => &r.design_id,
            Self::Memory(r) => &r.id,
        }
    }
}

/// Resulting lease state returned by Single-Owner Lease CAS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseState {
    pub entity_id: String,
    pub owner: String,
    pub owner_epoch: u64,
}

/// Immutable COW projection rebuilt from `~/.humanagent` WAL files.
#[derive(Debug, Clone, Default)]
pub struct RuntimeSnapshot {
    pub tasks: BTreeMap<String, TaskSnapshot>,
    pub sessions: BTreeMap<String, SessionRecord>,
    pub bugs: BTreeMap<String, BugRecord>,
    pub tickets: BTreeMap<String, TicketRecord>,
    pub board: Vec<BoardEntry>,
    pub designs: BTreeMap<String, DesignSession>,
    pub memory: BTreeMap<String, MemoryEntry>,
    pub workspaces: BTreeMap<String, WorkspaceRecord>,
    pub workspaces_registry: Value,
    pub skipped_truncated_tails: usize,
    pub corrupt_lines_count: usize,
    pub rebuilt_at: String,
}

impl RuntimeSnapshot {
    pub fn empty() -> Self {
        Self {
            workspaces_registry: serde_json::json!({ "globalProjects": [], "workspaces": [] }),
            rebuilt_at: Utc::now().to_rfc3339(),
            ..Self::default()
        }
    }
}

/// Shared WAL-envelope decoder supporting both legacy `{ seq, ts, kind, data }` event lines
/// (merging partial `*.updated` patches onto existing objects by `id_key`) and flat entity lines.
pub(crate) fn fold_wal_entity_map<T, F>(
    store: &JsonlStore,
    path: &std::path::Path,
    id_key: &str,
    normalize: F,
) -> StoreResult<(BTreeMap<String, T>, usize, usize)>
where
    T: serde::de::DeserializeOwned,
    F: Fn(&mut serde_json::Map<String, Value>, &str),
{
    let replay = store.read_jsonl_records::<Value>(path)?;
    let mut merged: BTreeMap<String, serde_json::Map<String, Value>> = BTreeMap::new();
    for val in replay.records {
        let Value::Object(mut obj) = val else { continue };
        let (ts_opt, payload) = match (obj.get("data").is_some(), obj.get("kind").and_then(Value::as_str)) {
            (true, Some(_)) => {
                let ts = obj.remove("ts").and_then(|v| v.as_str().map(str::to_string));
                let data = match obj.remove("data") {
                    Some(Value::Object(dm)) => dm,
                    _ => continue,
                };
                (ts, data)
            }
            _ => (None, obj),
        };
        let Some(id) = payload
            .get(id_key)
            .or_else(|| payload.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let entry = merged.entry(id.clone()).or_default();
        for (k, v) in payload {
            entry.insert(k, v);
        }
        if let Some(ts) = ts_opt {
            entry.entry("createdAt".to_string()).or_insert_with(|| Value::String(ts.clone()));
            entry.entry("updatedAt".to_string()).or_insert_with(|| Value::String(ts));
        }
        normalize(entry, &id);
    }
    let mut out = BTreeMap::new();
    for (id, map) in merged {
        if let Ok(rec) = serde_json::from_value::<T>(Value::Object(map)) {
            out.insert(id, rec);
        }
    }
    Ok((
        out,
        usize::from(replay.skipped_truncated_tail),
        replay.corrupt_lines.len(),
    ))
}

pub(crate) fn normalize_bug_map(m: &mut serde_json::Map<String, Value>, id: &str) {
    m.entry("bugId".to_string()).or_insert_with(|| Value::String(id.to_string()));
    m.entry("projectId".to_string()).or_insert_with(|| Value::String("default".to_string()));
    m.entry("kind".to_string()).or_insert_with(|| Value::String("bug".to_string()));
    m.entry("title".to_string()).or_insert_with(|| Value::String(id.to_string()));
    m.entry("description".to_string()).or_insert_with(|| Value::String(String::new()));
    m.entry("status".to_string()).or_insert_with(|| Value::String("open".to_string()));
    m.entry("createdAt".to_string()).or_insert_with(|| Value::String(String::new()));
    m.entry("updatedAt".to_string()).or_insert_with(|| Value::String(String::new()));
}

pub(crate) fn normalize_ticket_map(m: &mut serde_json::Map<String, Value>, id: &str) {
    m.entry("ticketId".to_string()).or_insert_with(|| Value::String(id.to_string()));
    m.entry("projectId".to_string()).or_insert_with(|| Value::String("default".to_string()));
    m.entry("kind".to_string()).or_insert_with(|| Value::String("task".to_string()));
    m.entry("title".to_string()).or_insert_with(|| Value::String(id.to_string()));
    m.entry("description".to_string()).or_insert_with(|| Value::String(String::new()));
    m.entry("status".to_string()).or_insert_with(|| Value::String("open".to_string()));
    m.entry("assigneeAgentKey".to_string()).or_insert_with(|| Value::String(String::new()));
    m.entry("fromAgentKey".to_string()).or_insert_with(|| Value::String(String::new()));
    if !m.contains_key("issuer") {
        if let Some(v) = m.get("fromAgentKey").cloned() {
            m.insert("issuer".to_string(), v);
        }
    }
    if !m.contains_key("assignee") {
        if let Some(v) = m.get("assigneeAgentKey").cloned() {
            m.insert("assignee".to_string(), v);
        }
    }
    if !m.contains_key("ticketKind") {
        if let Some(v) = m.get("kind").cloned() {
            m.insert("ticketKind".to_string(), v);
        }
    }
}

