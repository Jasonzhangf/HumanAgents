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

#[derive(Clone, Copy)]
enum LedgerRouteMeta {
    None,
    MemoryRead,
    MemoryDelete,
    Ticket {
        normalized: &'static str,
        auto_id: bool,
    },
}

#[derive(Clone, Copy)]
enum MemoryScopeKind {
    Global,
    Project,
}

type LedgerOpHandler = fn(&MiniRuntime, &LedgerOpRoute, &Value) -> Result<Value, String>;

// @table:decisions object=LedgerOpRoute module=memory_ops
struct LedgerOpRoute {
    op: &'static str,
    meta: LedgerRouteMeta,
    handler: LedgerOpHandler,
}

const fn route(op: &'static str, handler: LedgerOpHandler) -> LedgerOpRoute {
    LedgerOpRoute { op, meta: LedgerRouteMeta::None, handler }
}

const fn ticket_route(
    op: &'static str,
    normalized: &'static str,
    auto_id: bool,
) -> LedgerOpRoute {
    LedgerOpRoute {
        op,
        meta: LedgerRouteMeta::Ticket { normalized, auto_id },
        handler: handle_ticket_action,
    }
}

const LEDGER_OP_TABLE: &[LedgerOpRoute] = &[
    route("bug.list", handle_bug_list),
    route("bug.create", handle_bug_create),
    route("bug.update", handle_bug_update),
    route("bug.dispatch_ticket", handle_bug_dispatch_ticket),
    route("memory.list", handle_memory_list),
    route("memory.upsert", handle_memory_upsert),
    LedgerOpRoute { op: "memory.read", meta: LedgerRouteMeta::MemoryRead, handler: handle_memory_by_id },
    LedgerOpRoute { op: "memory.delete", meta: LedgerRouteMeta::MemoryDelete, handler: handle_memory_by_id },
    route("memory.consolidate", handle_memory_consolidate),
    route("workspace.list", handle_workspace_list),
    route("design.list", handle_design_list),
    route("board.list", handle_board_list),
    route("board.post", handle_board_post),
    route("review.record", handle_review_record),
    route("ticket.list", handle_ticket_list),
    route("ticket.get", handle_ticket_get),
    route("ticket.op", handle_ticket_op_nested),
    ticket_route("ticket.create", "ticket.update", true),
    ticket_route("ticket_create", "ticket.update", true),
    ticket_route("ticket.update", "ticket.update", false),
    ticket_route("ticket_update", "ticket.update", false),
    ticket_route("ticket.resolve", "ticket.resolve", false),
    ticket_route("ticket.reject", "ticket.reject", false),
    ticket_route("ticket.close", "ticket.close", false),
    ticket_route("ticket.reopen", "ticket.reopen", false),
    ticket_route("ticket.triage", "ticket.triage", false),
    ticket_route("ticket.start", "ticket.start", false),
    ticket_route("ticket.audit", "ticket.audit", false),
];

// @table:decisions object=BugStatusRule module=memory_ops
struct BugStatusRule {
    label: &'static str,
    status: BugStatus,
}

const BUG_STATUS_TABLE: &[BugStatusRule] = &[
    BugStatusRule { label: "resolved", status: BugStatus::Resolved },
    BugStatusRule { label: "closed", status: BugStatus::Closed },
];

// @table:decisions object=MemoryScopeRule module=memory_ops
struct MemoryScopeRule {
    label: &'static str,
    kind: MemoryScopeKind,
}

const MEMORY_SCOPE_TABLE: &[MemoryScopeRule] = &[
    MemoryScopeRule { label: "global", kind: MemoryScopeKind::Global },
    MemoryScopeRule { label: "project", kind: MemoryScopeKind::Project },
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
    let pid = opt_trimmed(args, "projectId");
    let kind = match opt_trimmed(args, "scope") {
        Some(raw) => {
            let lower = raw.to_ascii_lowercase();
            appsdk_table_engine::find_rule(MEMORY_SCOPE_TABLE, |r| r.label == lower)?
                .ok_or_else(|| format!("unsupported memory scope `{raw}`"))?
                .kind
        }
        None if pid.is_some() => MemoryScopeKind::Project,
        None => MemoryScopeKind::Global,
    };
    match kind {
        MemoryScopeKind::Global => Ok(MemoryScope::Global),
        MemoryScopeKind::Project => pid
            .map(|p| MemoryScope::Project(p.to_string()))
            .ok_or_else(|| "missing `projectId` for project scope".to_string()),
    }
}

/// Dispatch all `ledger.op` actions strictly via `LEDGER_OP_TABLE`.
pub(crate) fn exec_ledger_op(rt: &MiniRuntime, op: &str, args: &Value) -> Result<Value, String> {
    let rule = appsdk_table_engine::find_rule(LEDGER_OP_TABLE, |r| r.op == op)?
        .ok_or_else(|| format!("unsupported ledger.op `{op}`"))?;
    (rule.handler)(rt, rule, args)
}

fn handle_bug_list(rt: &MiniRuntime, _: &LedgerOpRoute, _: &Value) -> Result<Value, String> {
    Ok(json!({ "bugs": rt.store.snapshot().bugs.values().cloned().collect::<Vec<_>>() }))
}

fn handle_bug_create(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "bugId")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("BUG-{}", uuid::Uuid::new_v4().simple()));
    Ok(json!({ "bug": rt.append_bug(crate::tools::build_bug_record(id, args))? }))
}

fn handle_bug_update(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "bugId").ok_or("missing `bugId`")?;
    let mut bug = rt
        .store
        .snapshot()
        .bugs
        .get(id)
        .cloned()
        .unwrap_or_else(|| crate::tools::build_bug_record(id.to_string(), args));
    if let Some(st) = opt_trimmed(args, "status") {
        if let Some(rule) = appsdk_table_engine::find_rule(BUG_STATUS_TABLE, |r| r.label == st)? {
            bug.status = rule.status;
        }
    }
    bug.updated_at = crate::util::now_rfc3339();
    Ok(json!({ "bug": rt.append_bug(bug)? }))
}

fn handle_bug_dispatch_ticket(
    rt: &MiniRuntime,
    _: &LedgerOpRoute,
    args: &Value,
) -> Result<Value, String> {
    let id = opt_trimmed(args, "bugId").ok_or("missing `bugId`")?;
    crate::board_ticket::dispatch_bug_to_ticket(rt, id, args)
}

fn handle_memory_list(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let l1_index = list_tagged_memory_index(
        rt.data_root(),
        opt_trimmed(args, "projectId"),
        opt_trimmed(args, "tag"),
    )
    .map_err(|e| e.to_string())?;
    let memories: Vec<_> = rt.store.snapshot().memory.values().cloned().collect();
    Ok(json!({ "memories": memories, "l1Index": l1_index }))
}

fn handle_memory_upsert(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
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

fn handle_memory_by_id(
    rt: &MiniRuntime,
    route: &LedgerOpRoute,
    args: &Value,
) -> Result<Value, String> {
    let id = opt_trimmed(args, "id").ok_or_else(|| format!("missing `id` for {}", route.op))?;
    let project_id = opt_trimmed(args, "projectId");
    match route.meta {
        LedgerRouteMeta::MemoryDelete => {
            let deleted =
                delete_tagged_memory(rt.data_root(), id, project_id).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "id": id, "deleted": deleted }))
        }
        LedgerRouteMeta::MemoryRead => {
            let detail = read_tagged_memory_detail(rt.data_root(), id, project_id)
                .map_err(|e| e.to_string())?;
            Ok(json!({ "ok": detail.is_some(), "id": id, "detail": detail }))
        }
        _ => Err(format!("invalid memory route meta for {}", route.op)),
    }
}

fn handle_memory_consolidate(
    rt: &MiniRuntime,
    _: &LedgerOpRoute,
    args: &Value,
) -> Result<Value, String> {
    let notes = args
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("memory consolidation completed");
    let wm = advance_consolidation_watermark(rt.data_root(), notes).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "watermark": wm }))
}

fn handle_workspace_list(rt: &MiniRuntime, _: &LedgerOpRoute, _: &Value) -> Result<Value, String> {
    Ok(json!({ "workspaces": rt.store.snapshot().workspaces.values().cloned().collect::<Vec<_>>() }))
}

fn handle_design_list(rt: &MiniRuntime, _: &LedgerOpRoute, _: &Value) -> Result<Value, String> {
    Ok(json!({ "designs": rt.store.snapshot().designs.values().cloned().collect::<Vec<_>>() }))
}

fn handle_board_list(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let project_id = opt_trimmed(args, "projectId").unwrap_or("global");
    let from_task_id = opt_trimmed(args, "fromTaskId");
    let unread_mode = args
        .get("since")
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("unread"))
        || args.get("unreadOnly").and_then(Value::as_bool).unwrap_or(false);
    let prev_seen = from_task_id.and_then(|tid| {
        rt.store
            .snapshot()
            .tasks
            .get(tid)
            .and_then(|t| t.extra.get("lastSeenBoardSeq"))
            .and_then(Value::as_u64)
    });
    let since = if unread_mode {
        Some(prev_seen.unwrap_or(0))
    } else {
        args.get("since").and_then(Value::as_u64)
    };
    let query = crate::board_ticket::SwarmBoardQuery {
        scope: opt_trimmed(args, "scope").map(ToOwned::to_owned),
        filter: opt_trimmed(args, "filter").map(ToOwned::to_owned),
        agent_key: opt_trimmed(args, "callerAgentKey")
            .or_else(|| opt_trimmed(args, "agentKey"))
            .or_else(|| opt_trimmed(args, "author"))
            .map(ToOwned::to_owned),
        since,
        limit: args.get("limit").and_then(Value::as_u64).map(|n| n as usize),
        include_roster: Some(
            args.get("includeRoster")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        ),
        ..Default::default()
    };
    let res = crate::board_ticket::read_scoped_board_filtered(rt, project_id, &query)?;
    if let (Some(tid), Some(head)) = (from_task_id, res.get("head").and_then(Value::as_u64)) {
        if head > prev_seen.unwrap_or(0) {
            if let Some(mut task) = rt.store.snapshot().tasks.get(tid).cloned() {
                task.extra.insert("lastSeenBoardSeq".to_string(), json!(head));
                rt.store.update_task_in_memory(task);
                if let Err(err) = rt.store.append_journal_entry(
                    tid,
                    "task.updated",
                    std::collections::BTreeMap::from([("lastSeenBoardSeq".to_string(), json!(head))]),
                ) {
                    crate::util::log_warn(&format!("append lastSeenBoardSeq for {tid}"), err);
                }
            }
        }
    }
    Ok(res)
}

fn handle_review_record(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let raw_verdict = opt_trimmed(args, "verdict")
        .or_else(|| opt_trimmed(args, "reviewVerdict"))
        .ok_or_else(|| "review.record requires `verdict`".to_string())?;
    let reviewer_task_id = opt_trimmed(args, "reviewerTaskId")
        .or_else(|| opt_trimmed(args, "fromTaskId"))
        .ok_or_else(|| "review.record requires `reviewerTaskId` or `fromTaskId`".to_string())?;
    let mut reviewer_task = rt
        .ensure_task_loaded(reviewer_task_id)?
        .ok_or_else(|| format!("reviewer task not found: {reviewer_task_id}"))?;
    if let Some(actor) = opt_trimmed(args, "author").or_else(|| opt_trimmed(args, "callerAgentKey")) {
        reviewer_task.current_owner = actor.to_string();
    }
    let reviewed_task_id = opt_trimmed(args, "reviewedTaskId");
    let summary = args.get("summary").and_then(Value::as_str).unwrap_or("");
    let report_path = opt_trimmed(args, "reportPath");
    let receipt = crate::swarm_closure::record_review_receipt(
        rt,
        &reviewer_task,
        raw_verdict,
        reviewed_task_id,
        summary,
        report_path,
    )?;
    Ok(json!({ "ok": true, "receipt": receipt }))
}

fn handle_board_post(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let project_id = opt_trimmed(args, "projectId").unwrap_or("global");
    let raw_scope = opt_trimmed(args, "scope").unwrap_or("project");
    let body = opt_trimmed(args, "body")
        .or_else(|| opt_trimmed(args, "text"))
        .or_else(|| opt_trimmed(args, "description"))
        .or_else(|| opt_trimmed(args, "message"))
        .ok_or_else(|| "board.post requires a non-empty `body`".to_string())?;
    let entry = BoardEntry {
        root_task_id: opt_trimmed(args, "rootTaskId").unwrap_or(project_id).to_string(),
        from_task_id: opt_trimmed(args, "fromTaskId").map(ToOwned::to_owned),
        author_agent_key: opt_trimmed(args, "author").unwrap_or("worker").to_string(),
        kind: opt_trimmed(args, "kind").unwrap_or("post").to_string(),
        body: body.to_string(),
        ..BoardEntry::default()
    };
    let (saved, woken) = crate::board_ticket::post_scoped_board_message(rt, raw_scope, project_id, entry)?;
    Ok(json!({ "entry": saved, "woken": woken }))
}

fn handle_ticket_list(rt: &MiniRuntime, _: &LedgerOpRoute, _: &Value) -> Result<Value, String> {
    Ok(json!({ "tickets": rt.store.list_tickets().map_err(|e| e.to_string())? }))
}

fn handle_ticket_get(rt: &MiniRuntime, _: &LedgerOpRoute, args: &Value) -> Result<Value, String> {
    let id = opt_trimmed(args, "ticketId").ok_or("missing `ticketId`")?;
    Ok(json!({ "ticket": rt.store.get_ticket(id).map_err(|e| e.to_string())? }))
}

fn handle_ticket_op_nested(
    rt: &MiniRuntime,
    _: &LedgerOpRoute,
    args: &Value,
) -> Result<Value, String> {
    let id = opt_trimmed(args, "ticketId").ok_or("missing `ticketId`")?;
    let sub = opt_trimmed(args, "ticketOp").unwrap_or("ticket.update");
    crate::board_ticket::apply_ticket_op(rt, id, sub, args)
}

fn handle_ticket_action(
    rt: &MiniRuntime,
    route: &LedgerOpRoute,
    args: &Value,
) -> Result<Value, String> {
    let LedgerRouteMeta::Ticket { normalized, auto_id } = route.meta else {
        return Err(format!("invalid ticket route meta for {}", route.op));
    };
    let id = opt_trimmed(args, "ticketId")
        .or_else(|| opt_trimmed(args, "id"))
        .map(str::to_string)
        .or_else(|| {
            auto_id.then(|| format!("tkt-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]))
        })
        .ok_or("missing `ticketId`")?;
    crate::board_ticket::apply_ticket_op(rt, &id, normalized, args)
}
