//! L1/L2 tagged memory operations (`ledger.op`), table-driven ledger op routing,
//! L1-only context assembly, and `USER.md` lookup (`<data_root>/memory/USER.md` first).

use crate::runtime::MiniRuntime;
use crate::turn_telemetry::truncate_chars;
use mini_config::{BoardEntry, BugStatus, MemoryEntryStatus};
use mini_store::memory_store::{
    advance_consolidation_watermark, delete_tagged_memory, list_tagged_memory_index,
    read_tagged_memory_detail, render_l1_memory_context, upsert_tagged_memory, MemoryScope,
    TaggedMemoryUpsert,
};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const MAX_MEMORY_ENTRY_SUMMARY_CHARS: usize = 240;

type LedgerOpHandler = fn(&MiniRuntime, &str, &Value) -> Result<Value, String>;

// @table:decisions object=LedgerOpRoute module=memory_ops
struct LedgerOpRoute {
    op: &'static str,
    handler: LedgerOpHandler,
}

const LEDGER_OP_TABLE: &[LedgerOpRoute] = &[
    LedgerOpRoute { op: "bug.list", handler: handle_bug_list },
    LedgerOpRoute { op: "bug.create", handler: handle_bug_create },
    LedgerOpRoute { op: "bug.update", handler: handle_bug_update },
    LedgerOpRoute { op: "bug.dispatch_ticket", handler: handle_bug_dispatch_ticket },
    LedgerOpRoute { op: "memory.list", handler: handle_memory_list },
    LedgerOpRoute { op: "memory.upsert", handler: handle_memory_upsert },
    LedgerOpRoute { op: "memory.read", handler: handle_memory_by_id },
    LedgerOpRoute { op: "memory.delete", handler: handle_memory_by_id },
    LedgerOpRoute { op: "memory.consolidate", handler: handle_memory_consolidate },
    LedgerOpRoute { op: "workspace.list", handler: handle_workspace_list },
    LedgerOpRoute { op: "design.list", handler: handle_design_list },
    LedgerOpRoute { op: "board.list", handler: handle_board_list },
    LedgerOpRoute { op: "board.post", handler: handle_board_post },
    LedgerOpRoute { op: "ticket.list", handler: handle_ticket_list },
    LedgerOpRoute { op: "ticket.get", handler: handle_ticket_get },
    LedgerOpRoute { op: "ticket.op", handler: handle_ticket_op_nested },
    LedgerOpRoute { op: "ticket.create", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket_create", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.update", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket_update", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.resolve", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.reject", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.close", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.reopen", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.triage", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.start", handler: handle_ticket_action },
    LedgerOpRoute { op: "ticket.audit", handler: handle_ticket_action },
];

/// Build `<project-memory-reference>` containing ONLY L1 summaries/tags — NEVER L2 detail bodies.
pub(crate) fn build_l1_memory_reference_message(
    rt: &MiniRuntime,
    project_id: Option<&str>,
    max_chars: usize,
) -> Option<String> {
    let mut sections = Vec::new();
    if let Some(l1) = render_l1_memory_context(rt.data_root(), project_id, max_chars) {
        let trimmed = l1.trim();
        if !trimmed.is_empty() {
            sections.push(trimmed.to_string());
        }
    }
    let snap = rt.store.snapshot();
    let legacy_lines: Vec<String> = snap
        .memory
        .values()
        .filter(|m| m.status == MemoryEntryStatus::Approved)
        .filter(|m| match (project_id, m.project_id.as_deref()) {
            (Some(pid), Some(mp)) => pid == mp,
            (_, None) => true,
            (None, Some(_)) => false,
        })
        .map(|m| {
            format!(
                "- [{}] {}",
                m.title.trim(),
                truncate_chars(m.content.trim(), MAX_MEMORY_ENTRY_SUMMARY_CHARS)
            )
        })
        .collect();
    if !legacy_lines.is_empty() {
        sections.push(legacy_lines.join("\n"));
    }
    if sections.is_empty() {
        return None;
    }
    let body = truncate_chars(&sections.join("\n\n"), max_chars);
    Some(format!(
        "<project-memory-reference>\n{body}\n</project-memory-reference>"
    ))
}

/// Resolve `USER.md` checking `<data_root>/memory/USER.md` first, then legacy home fallbacks.
pub(crate) fn resolve_user_profile_md(data_root: &Path, home_path: &Path) -> Option<String> {
    [
        data_root.join("memory").join("USER.md"),
        home_path.join(".humanagent").join("memory").join("USER.md"),
        home_path.join(".humanagent").join("USER.md"),
        home_path.join(".codex").join("USER.md"),
    ]
    .into_iter()
    .find_map(|path| {
        let raw = fs::read_to_string(path).ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

fn opt_trimmed<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_memory_scope(args: &Value) -> Result<MemoryScope, String> {
    let raw = opt_trimmed(args, "scope").map(str::to_ascii_lowercase);
    let pid = opt_trimmed(args, "projectId");
    match (raw.as_deref(), pid) {
        (Some("global"), _) | (None, None) => Ok(MemoryScope::Global),
        (Some("project"), Some(p)) | (None, Some(p)) => Ok(MemoryScope::Project(p.to_string())),
        (Some("project"), None) => Err("missing `projectId` for project scope".to_string()),
        (Some(other), _) => Err(format!("unsupported memory scope `{other}`")),
    }
}

/// Dispatch all `ledger.op` actions strictly via `LEDGER_OP_TABLE`.
pub(crate) fn exec_ledger_op(rt: &MiniRuntime, op: &str, args: &Value) -> Result<Value, String> {
    let rule = appsdk_table_engine::find_rule(LEDGER_OP_TABLE, |r| r.op == op)?
        .ok_or_else(|| format!("unsupported ledger.op `{op}`"))?;
    (rule.handler)(rt, op, args)
}

fn handle_bug_list(rt: &MiniRuntime, _: &str, _: &Value) -> Result<Value, String> {
    Ok(json!({ "bugs": rt.store.snapshot().bugs.values().cloned().collect::<Vec<_>>() }))
}

fn handle_bug_create(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "bugId")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("BUG-{}", uuid::Uuid::new_v4().simple()));
    Ok(json!({ "bug": rt.append_bug(crate::tools::build_bug_record(id, args))? }))
}

fn handle_bug_update(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "bugId").ok_or("missing `bugId`")?;
    let mut bug = rt
        .store
        .snapshot()
        .bugs
        .get(id)
        .cloned()
        .unwrap_or_else(|| crate::tools::build_bug_record(id.to_string(), args));
    if let Some(st) = opt_trimmed(args, "status") {
        bug.status = match st {
            "resolved" => BugStatus::Resolved,
            "closed" => BugStatus::Closed,
            _ => bug.status,
        };
    }
    bug.updated_at = crate::util::now_rfc3339();
    Ok(json!({ "bug": rt.append_bug(bug)? }))
}

fn handle_bug_dispatch_ticket(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "bugId").ok_or("missing `bugId`")?;
    crate::board_ticket::dispatch_bug_to_ticket(rt, id, args)
}

fn handle_memory_list(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let l1_index = list_tagged_memory_index(
        rt.data_root(),
        opt_trimmed(args, "projectId"),
        opt_trimmed(args, "tag"),
    )
    .map_err(|e| e.to_string())?;
    let memories: Vec<_> = rt.store.snapshot().memory.values().cloned().collect();
    Ok(json!({ "memories": memories, "l1Index": l1_index }))
}

fn handle_memory_upsert(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let scope = parse_memory_scope(args)?;
    let id = opt_trimmed(args, "id")
        .ok_or_else(|| "missing `id` for memory.upsert".to_string())?
        .to_string();
    let title = args.get("title").and_then(Value::as_str).unwrap_or(&id).to_string();
    let tags = args
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(ToOwned::to_owned).collect())
        .unwrap_or_default();
    let summary = args.get("summary").and_then(Value::as_str).unwrap_or(&title).to_string();
    let detail = args
        .get("detail")
        .or_else(|| args.get("content"))
        .and_then(Value::as_str)
        .unwrap_or(&summary)
        .to_string();
    let row = upsert_tagged_memory(
        rt.data_root(),
        TaggedMemoryUpsert { scope, id, title, tags, summary, detail },
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "entry": row }))
}

fn handle_memory_by_id(rt: &MiniRuntime, op: &str, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "id").ok_or_else(|| format!("missing `id` for {op}"))?;
    let project_id = opt_trimmed(args, "projectId");
    if op == "memory.delete" {
        let deleted =
            delete_tagged_memory(rt.data_root(), id, project_id).map_err(|e| e.to_string())?;
        return Ok(json!({ "ok": true, "id": id, "deleted": deleted }));
    }
    let detail =
        read_tagged_memory_detail(rt.data_root(), id, project_id).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": detail.is_some(), "id": id, "detail": detail }))
}

fn handle_memory_consolidate(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let notes = args
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("memory consolidation completed");
    let wm = advance_consolidation_watermark(rt.data_root(), notes).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "watermark": wm }))
}

fn handle_workspace_list(rt: &MiniRuntime, _: &str, _: &Value) -> Result<Value, String> {
    Ok(json!({ "workspaces": rt.store.snapshot().workspaces.values().cloned().collect::<Vec<_>>() }))
}

fn handle_design_list(rt: &MiniRuntime, _: &str, _: &Value) -> Result<Value, String> {
    Ok(json!({ "designs": rt.store.snapshot().designs.values().cloned().collect::<Vec<_>>() }))
}

fn handle_board_list(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let scope = opt_trimmed(args, "projectId").unwrap_or("global");
    let msgs = rt.store.read_scoped_board(scope).map_err(|e| e.to_string())?;
    Ok(json!({ "scope": scope, "messages": msgs }))
}

fn handle_board_post(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let project_id = opt_trimmed(args, "projectId").unwrap_or("global");
    let raw_scope = opt_trimmed(args, "scope").unwrap_or("project");
    let entry = BoardEntry {
        root_task_id: args.get("rootTaskId").and_then(Value::as_str).unwrap_or(project_id).to_string(),
        author_agent_key: args.get("author").and_then(Value::as_str).unwrap_or("worker").to_string(),
        kind: args.get("kind").and_then(Value::as_str).unwrap_or("post").to_string(),
        body: args.get("body").and_then(Value::as_str).unwrap_or("").to_string(),
        ..BoardEntry::default()
    };
    let (saved, woken) = crate::board_ticket::post_scoped_board_message(rt, raw_scope, project_id, entry)?;
    Ok(json!({ "entry": saved, "woken": woken }))
}

fn handle_ticket_list(rt: &MiniRuntime, _: &str, _: &Value) -> Result<Value, String> {
    Ok(json!({ "tickets": rt.store.list_tickets().map_err(|e| e.to_string())? }))
}

fn handle_ticket_get(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "ticketId").ok_or("missing `ticketId`")?;
    Ok(json!({ "ticket": rt.store.get_ticket(id).map_err(|e| e.to_string())? }))
}

fn handle_ticket_op_nested(rt: &MiniRuntime, _: &str, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "ticketId").ok_or("missing `ticketId`")?;
    let sub = opt_trimmed(args, "ticketOp").unwrap_or("ticket.update");
    crate::board_ticket::apply_ticket_op(rt, id, sub, args)
}

fn handle_ticket_action(rt: &MiniRuntime, op: &str, args: &Value) -> Result<Value, String> {
    let is_create = matches!(op, "ticket.create" | "ticket_create");
    let id = opt_trimmed(args, "ticketId")
        .or_else(|| opt_trimmed(args, "id"))
        .map(str::to_string)
        .or_else(|| is_create.then(|| format!("tkt-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])))
        .ok_or("missing `ticketId`")?;
    let normalized = match op {
        "ticket.create" | "ticket_create" | "ticket_update" => "ticket.update",
        other => other,
    };
    crate::board_ticket::apply_ticket_op(rt, &id, normalized, args)
}
