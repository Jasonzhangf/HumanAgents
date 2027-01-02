//! Unified Scoped Swarm Board (`project` / `global`), non-blocking Ticket lifecycle
//! with automated `@issuer` return, completion auto-mention routing (`Lead -> Worker ->
//! Verifier -> Lead`), and pure mention/screenshot parsers.
//!
//! All policy/classification/routing decisions delegate to `mini_operators` pure chips
//! (`ScopedBoardRouteChip`, `NonBlockingTicketChip`).

use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_rfc3339};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use mini_config::{
    AgentInboxMessage, BoardEntry, EventScope, SwarmBoardFilter, SwarmBoardScope,
    SwarmCompletionRouteAction, TaskSnapshot, TicketBindingSource, TicketEvent, TicketRecord,
    TicketStatus,
};
use mini_operators::{
    classify_board_message_kind, evaluate_swarm_completion_route, non_blocking_ticket_chip,
    normalize_swarm_board_filter, normalize_swarm_board_scope, NonBlockingTicketRequest,
    DEFAULT_NON_BLOCKING_TICKET_POLICY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Query parameters for `GET /api/projects/{project_id}/swarm-board`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmBoardQuery {
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub agent_key: Option<String>,
    #[serde(default)]
    pub root_task_id: Option<String>,
    #[serde(default)]
    pub since: Option<u64>,
    #[serde(default)]
    pub seqs: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_roster: Option<bool>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub from_task_id: Option<String>,
}

/// Strip fenced triple-backtick blocks and inline backtick code spans before mention extraction.
fn strip_code_spans(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            out.push('\n');
            continue;
        }
        if in_fence {
            out.push('\n');
            continue;
        }
        let mut in_inline = false;
        for ch in line.chars() {
            if ch == '`' {
                in_inline = !in_inline;
                out.push(' ');
            } else if !in_inline {
                out.push(ch);
            }
        }
        out.push('\n');
    }
    out
}

/// Extract lowercased, deduplicated `@mentions` (`@role`, `@task-xxx`, `@proj:agent`, `@w1`, etc.)
/// ignoring mentions inside code fences or inline backticks.
pub fn parse_board_mentions(text: &str) -> Vec<String> {
    let cleaned = strip_code_spans(text);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let prev_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'.');
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() {
                    let b = bytes[end];
                    if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.') {
                        end += 1;
                    } else {
                        break;
                    }
                }
                let raw = cleaned[start..end].trim_end_matches(['.', ':', '-']);
                if !raw.is_empty() {
                    let lower = raw.to_ascii_lowercase();
                    if seen.insert(lower.clone()) {
                        out.push(lower);
                    }
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Parse `Screenshot: <path> | <caption>` lines into structured screenshot references.
pub fn parse_board_screenshots(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("Screenshot:")
            .or_else(|| trimmed.strip_prefix("screenshot:"))
            .map(str::trim);
        if let Some(payload) = rest {
            let mut parts = payload.splitn(2, '|');
            let path = parts.next().unwrap_or("").trim();
            if !path.is_empty() {
                let caption = parts.next().map(str::trim).unwrap_or("");
                out.push(json!({
                    "path": path,
                    "caption": caption,
                }));
            }
        }
    }
    out
}

/// Derive viewer mention match tokens (`"proj-a:explicit"` -> `["proj-a:explicit", "explicit"]`).
pub fn viewer_mentions_from_agent_key(agent_key: Option<&str>) -> Option<Vec<String>> {
    let key = agent_key?.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let mut tokens = vec![key.clone()];
    if let Some((_, role)) = key.rsplit_once(':') {
        if !role.is_empty() && role != key {
            tokens.push(role.to_string());
        }
    }
    Some(tokens)
}

fn scope_storage_key(scope: SwarmBoardScope, project_id: &str) -> String {
    match scope {
        SwarmBoardScope::Global => "global".to_string(),
        SwarmBoardScope::Project => project_id.trim().to_string(),
    }
}

fn enqueue_inbox_wakeup(
    rt: &MiniRuntime,
    to_agent_key: &str,
    from_agent_key: &str,
    project_id: Option<&str>,
    subject: &str,
    body: &str,
) {
    let mut inbox = rt.store.load_agent_inbox().unwrap_or_default();
    let item = AgentInboxMessage {
        item_id: format!("inb-{}", uuid::Uuid::new_v4().simple()),
        to_agent_key: to_agent_key.to_string(),
        from_agent_key: from_agent_key.to_string(),
        project_id: project_id.map(ToOwned::to_owned),
        subject: Some(subject.to_string()),
        body: body.to_string(),
        status: "pending".to_string(),
        created_at: now_rfc3339(),
        delivered_at: None,
        extra: BTreeMap::new(),
    };
    inbox.push(item);
    if let Err(err) = rt.store.save_agent_inbox(&inbox) {
        log_warn("save agent-inbox.json wakeup", err);
    }
}

/// Post a message onto the scoped board (`project` | `global`), extract mentions & screenshots,
/// persist via `store.append_scoped_board_entry`, emit compact SSE `board.posted`, and wake
/// interrupt-capable kinds or explicit `@mentions`.
pub fn post_scoped_board_message(
    rt: &MiniRuntime,
    raw_scope: &str,
    project_id: &str,
    mut entry: BoardEntry,
) -> Result<(BoardEntry, Vec<String>), String> {
    let scope = normalize_swarm_board_scope(raw_scope)
        .unwrap_or(SwarmBoardScope::Project);
    let kind_norm = if entry.kind.trim().is_empty() {
        "post".to_string()
    } else {
        entry.kind.trim().to_ascii_lowercase()
    };
    let kind_spec = classify_board_message_kind(&kind_norm).map_err(str::to_string)?;
    let scope_key = scope_storage_key(scope, project_id);

    entry.scope = scope_key.clone();
    entry.kind = kind_norm.clone();
    if entry.entry_id.trim().is_empty() {
        entry.entry_id = format!("brd-{}", uuid::Uuid::new_v4().simple());
    }
    if entry.created_at.trim().is_empty() {
        entry.created_at = now_rfc3339();
    }

    // Merge explicit mentions with parsed `@mentions` from body.
    let mut mentions_set: BTreeSet<String> = entry
        .mentions
        .iter()
        .map(|m| m.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|m| !m.is_empty())
        .collect();
    for m in parse_board_mentions(&entry.body) {
        mentions_set.insert(m);
    }
    entry.mentions = mentions_set.into_iter().collect();

    if entry.screenshots.is_empty() {
        let parsed_shots = parse_board_screenshots(&entry.body);
        entry.screenshots = parsed_shots
            .into_iter()
            .filter_map(|v| {
                let path = v.get("path").and_then(Value::as_str)?;
                let cap = v.get("caption").and_then(Value::as_str).unwrap_or("");
                Some(if cap.is_empty() {
                    path.to_string()
                } else {
                    format!("{path} | {cap}")
                })
            })
            .collect();
    }

    let saved = rt
        .store
        .append_scoped_board_entry(&scope_key, entry)
        .map_err(|e| e.to_string())?;

    let mut woken = Vec::new();
    let should_wake = kind_spec.is_interrupt || !saved.mentions.is_empty();
    if should_wake {
        for mention in &saved.mentions {
            let target = if mention.contains(':') {
                mention.clone()
            } else {
                format!("{scope_key}:{mention}")
            };
            enqueue_inbox_wakeup(
                rt,
                &target,
                &saved.author_agent_key,
                Some(&scope_key),
                &format!("board:{}:{}", saved.kind, saved.seq),
                &saved.body,
            );
            woken.push(target);
        }
        crate::swarm_closure::wake_mentioned_board_targets(rt, &saved, &scope_key, &woken);
    }

    if let Err(err) = rt.sse.publish(
        "board.posted",
        EventScope::from_project_agent(Some(&scope_key), Some(&saved.author_agent_key)),
        &json!({
            "scope": scope_key,
            "seq": saved.seq,
            "entryId": saved.entry_id,
            "kind": saved.kind,
            "mentions": saved.mentions,
        }),
    ) {
        log_warn("publish board.posted sse", err);
    }

    Ok((saved, woken))
}

// @table:decisions object=BoardLifecycleKind module=board_ticket
struct BoardLifecycleKindRule {
    event: &'static str,
    kind: &'static str,
}

const BOARD_LIFECYCLE_KIND_TABLE: &[BoardLifecycleKindRule] = &[
    BoardLifecycleKindRule { event: "spawn", kind: "assign" },
    BoardLifecycleKindRule { event: "send_steer", kind: "handoff" },
    BoardLifecycleKindRule { event: "send_note", kind: "note" },
    BoardLifecycleKindRule { event: "complete", kind: "done" },
];

#[derive(Clone, Copy)]
enum CompletionTargetSlot {
    Verifier,
    Worker,
    Lead,
}

// @table:decisions object=CompletionRouteBoardRule module=board_ticket
struct CompletionRouteBoardRule {
    action: SwarmCompletionRouteAction,
    kind: &'static str,
    target_slot: CompletionTargetSlot,
}

const COMPLETION_ROUTE_BOARD_TABLE: &[CompletionRouteBoardRule] = &[
    CompletionRouteBoardRule { action: SwarmCompletionRouteAction::NotifyVerifierAndParkWorker, kind: "assign", target_slot: CompletionTargetSlot::Verifier },
    CompletionRouteBoardRule { action: SwarmCompletionRouteAction::NotifyLeadDirect, kind: "done", target_slot: CompletionTargetSlot::Lead },
    CompletionRouteBoardRule { action: SwarmCompletionRouteAction::NotifyLeadVerified, kind: "done", target_slot: CompletionTargetSlot::Lead },
    CompletionRouteBoardRule { action: SwarmCompletionRouteAction::NotifyWorkerRework, kind: "assign", target_slot: CompletionTargetSlot::Worker },
];

fn short_agent_role(agent_key: &str) -> &str {
    agent_key
        .trim()
        .rsplit_once(':')
        .map(|(_, role)| role.trim())
        .filter(|role| !role.is_empty())
        .or_else(|| {
            let trimmed = agent_key.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .unwrap_or("worker")
}

/// Project a `BoardEntry` with both canonical keys and `ha-ui` `parse_swarm_note_entry` keys.
pub fn project_board_entry_for_ui(entry: &BoardEntry) -> Value {
    let role = short_agent_role(&entry.author_agent_key);
    let mut obj = serde_json::to_value(entry).unwrap_or_else(|_| json!({}));
    if let Some(map) = obj.as_object_mut() {
        map.insert("text".to_string(), json!(entry.body));
        map.insert("ts".to_string(), json!(entry.created_at));
        map.insert("fromName".to_string(), json!(format!("@{role}")));
        map.insert("fromRole".to_string(), json!(role));
    }
    obj
}

/// Parameters for a mechanical Scoped Board lifecycle auto-post.
pub(crate) struct BoardLifecycleEvent<'a> {
    pub(crate) project_id: &'a str,
    pub(crate) root_task_id: &'a str,
    pub(crate) from_task_id: Option<&'a str>,
    pub(crate) author_key: &'a str,
    pub(crate) target_key: &'a str,
    pub(crate) lifecycle_event: &'a str,
    pub(crate) summary: &'a str,
}

/// Best-effort Scoped Board lifecycle auto-post driven by `BOARD_LIFECYCLE_KIND_TABLE`.
pub(crate) fn auto_post_board_event_best_effort(rt: &MiniRuntime, ev: BoardLifecycleEvent<'_>) {
    let kind = appsdk_table_engine::find_rule(BOARD_LIFECYCLE_KIND_TABLE, |r| {
        r.event == ev.lifecycle_event
    })
    .ok()
    .flatten()
    .map(|r| r.kind)
    .unwrap_or("note");
    let target_tag = short_agent_role(ev.target_key);
    let body = if ev.summary.trim_start().starts_with('@') {
        ev.summary.to_string()
    } else {
        format!("@{target_tag} {}", ev.summary)
    };
    let entry = BoardEntry {
        entry_id: format!("brd-auto-{}", uuid::Uuid::new_v4().simple()),
        root_task_id: ev.root_task_id.to_string(),
        from_task_id: ev.from_task_id.map(ToOwned::to_owned),
        author_agent_key: ev.author_key.to_string(),
        mentions: vec![ev.target_key.to_string()],
        kind: kind.to_string(),
        body,
        created_at: now_rfc3339(),
        ..BoardEntry::default()
    };
    if let Err(err) = post_scoped_board_message(rt, "project", ev.project_id, entry) {
        log_warn(&format!("auto-post board {kind} failed"), err);
    }
}

/// Read & filter scoped board messages matching `origin/main` `SwarmBoardQuery`.
pub fn read_scoped_board_filtered(
    rt: &MiniRuntime,
    project_id: &str,
    query: &SwarmBoardQuery,
) -> Result<Value, String> {
    let requested_scope = normalize_swarm_board_scope(query.scope.as_deref().unwrap_or("project"))
        .map_err(str::to_string)?;
    let filter = normalize_swarm_board_filter(query.filter.as_deref().unwrap_or("all"))
        .map_err(str::to_string)?;
    let (vis_policy, caller_proj) =
        crate::board_visibility::resolve_viewer_policy(query.agent_key.as_deref());
    let (scope, effective_project_id) = if vis_policy.lock_to_own_project {
        (
            SwarmBoardScope::Project,
            caller_proj.as_deref().unwrap_or(project_id),
        )
    } else {
        (requested_scope, project_id)
    };
    let scope_key = scope_storage_key(scope, effective_project_id);

    let all = rt
        .store
        .read_scoped_board(&scope_key)
        .map_err(|e| e.to_string())?;
    let head = all.iter().map(|m| m.seq).max().unwrap_or(0);

    let seq_filter: Option<BTreeSet<u64>> = query.seqs.as_deref().map(|raw| {
        raw.split(',')
            .filter_map(|s| s.trim().parse::<u64>().ok())
            .collect()
    });
    let viewer_tokens = viewer_mentions_from_agent_key(query.agent_key.as_deref());
    let kind_filter = query.kind.as_deref().map(|k| k.trim().to_ascii_lowercase());

    let mut filtered: Vec<BoardEntry> = all
        .into_iter()
        .filter(|m| {
            !vis_policy.manager_speakers_only
                || crate::board_visibility::is_top_manager_speaker(&m.author_agent_key)
        })
        .filter(|m| query.since.is_none_or(|s| m.seq > s))
        .filter(|m| seq_filter.as_ref().is_none_or(|set| set.contains(&m.seq)))
        .filter(|m| {
            query
                .root_task_id
                .as_deref()
                .is_none_or(|rtid| m.root_task_id == rtid)
        })
        .filter(|m| {
            query
                .from_task_id
                .as_deref()
                .is_none_or(|fid| m.from_task_id.as_deref() == Some(fid))
        })
        .filter(|m| {
            kind_filter
                .as_deref()
                .is_none_or(|k| m.kind.eq_ignore_ascii_case(k))
        })
        .filter(|m| match filter {
            SwarmBoardFilter::All => true,
            SwarmBoardFilter::AssignDone => {
                m.kind.eq_ignore_ascii_case("assign") || m.kind.eq_ignore_ascii_case("done")
            }
            SwarmBoardFilter::MentionsMe => viewer_tokens
                .as_ref()
                .is_none_or(|tokens| {
                    m.mentions.iter().any(|ment| {
                        let lower = ment.to_ascii_lowercase();
                        tokens.iter().any(|t| t == &lower)
                    })
                }),
        })
        .collect();

    if let Some(lim) = query.limit.filter(|l| *l > 0) {
        if filtered.len() > lim {
            let start = filtered.len() - lim;
            filtered = filtered.split_off(start);
        }
    }

    let screenshots: Vec<Value> = filtered
        .iter()
        .flat_map(|m| {
            m.screenshots.iter().map(|s| {
                let mut parts = s.splitn(2, '|');
                json!({
                    "seq": m.seq,
                    "entryId": m.entry_id,
                    "path": parts.next().unwrap_or("").trim(),
                    "caption": parts.next().map(str::trim).unwrap_or(""),
                })
            })
        })
        .collect();

    let (roster, my_tasks) = if query.include_roster.unwrap_or(false) {
        let snap = rt.store.snapshot();
        let in_scope: Vec<&TaskSnapshot> = snap
            .tasks
            .values()
            .filter(|t| {
                !crate::projection::is_task_archived(t)
                    && (scope == SwarmBoardScope::Global
                        || t.project_id.as_deref() == Some(effective_project_id))
                    && (!vis_policy.top_layer_only
                        || crate::board_visibility::is_tier1_manager_task(t))
            })
            .collect();
        let mut active: Vec<&TaskSnapshot> = Vec::new();
        let mut recent_done: Vec<&TaskSnapshot> = Vec::new();
        for t in in_scope {
            if matches!(
                t.status,
                mini_config::TaskStatus::Succeeded
                    | mini_config::TaskStatus::Stopped
                    | mini_config::TaskStatus::Failed
            ) {
                recent_done.push(t);
            } else {
                active.push(t);
            }
        }
        active.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        recent_done.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        recent_done.truncate(16);

        let caller_key = query
            .agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matches_owner = |t: &TaskSnapshot, ak: &str| -> bool {
            t.current_owner.eq_ignore_ascii_case(ak)
                || t.extra
                    .get("agentKey")
                    .and_then(Value::as_str)
                    .is_some_and(|k| k.eq_ignore_ascii_case(ak))
        };
        let owned_ids: BTreeSet<&str> = match caller_key {
            Some(ak) => active
                .iter()
                .chain(recent_done.iter())
                .filter(|t| matches_owner(t, ak))
                .map(|t| t.task_id.as_str())
                .collect(),
            None => BTreeSet::new(),
        };
        let project_entry = |t: &TaskSnapshot| -> Value {
            json!({
                "taskId": t.task_id,
                "title": t.title,
                "projectId": t.project_id,
                "owner": t.current_owner,
                "status": t.status,
                "stage": t.stage,
                "parentTaskId": t.parent_task_id,
                "updatedAt": t.updated_at,
            })
        };
        let roster_items: Vec<Value> = active
            .iter()
            .chain(recent_done.iter())
            .map(|t| project_entry(t))
            .collect();
        let my_items: Vec<Value> = match caller_key {
            Some(ak) => active
                .iter()
                .chain(recent_done.iter())
                .filter(|t| {
                    matches_owner(t, ak)
                        || t.parent_task_id
                            .as_deref()
                            .is_some_and(|pid| owned_ids.contains(pid))
                })
                .map(|t| project_entry(t))
                .collect(),
            None => Vec::new(),
        };
        (json!(roster_items), json!(my_items))
    } else {
        (json!([]), json!([]))
    };

    let projected_messages: Vec<Value> = filtered.iter().map(project_board_entry_for_ui).collect();
    let mut latest_notes_by_task = serde_json::Map::new();
    for (entry, proj) in filtered.iter().zip(projected_messages.iter()) {
        if let Some(ref fid) = entry.from_task_id {
            latest_notes_by_task.insert(fid.clone(), proj.clone());
        }
    }

    Ok(json!({
        "ok": true,
        "scope": scope_key,
        "visibilityTier": vis_policy.viewer_tier.as_str(),
        "filter": query.filter.as_deref().unwrap_or("all"),
        "projectId": effective_project_id,
        "head": head,
        "messages": projected_messages,
        "latestNotesByTask": Value::Object(latest_notes_by_task),
        "roster": roster,
        "myTasks": my_tasks,
        "screenshots": screenshots,
    }))
}

/// HTTP handler for `GET /api/projects/{project_id}/swarm-board`.
pub async fn get_project_swarm_board(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(project_id): AxumPath<String>,
    Query(query): Query<SwarmBoardQuery>,
) -> (StatusCode, Json<Value>) {
    match read_scoped_board_filtered(&rt, &project_id, &query) {
        Ok(val) => (StatusCode::OK, Json(val)),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

fn parse_ticket_event(op: &str) -> TicketEvent {
    match op.trim().to_ascii_lowercase().as_str() {
        "triage" | "ticket.triage" => TicketEvent::Triage,
        "start" | "ticket.start" => TicketEvent::Start,
        "resolve" | "ticket.resolve" => TicketEvent::Resolve,
        "reject" | "ticket.reject" => TicketEvent::Reject,
        "audit" | "ticket.audit" => TicketEvent::Audit,
        "reopen" | "ticket.reopen" => TicketEvent::Reopen,
        _ => TicketEvent::Update,
    }
}

/// Apply a non-blocking ticket operation via `NonBlockingTicketChip`.
/// Automatically stamps `returned_to_issuer_at` and posts an `@issuer` return notice
/// on `Resolved` / `Rejected` with zero wave barrier.
pub fn apply_ticket_op(
    rt: &MiniRuntime,
    ticket_id: &str,
    op: &str,
    body: &Value,
) -> Result<Value, String> {
    let ts = now_rfc3339();
    let mut ticket = rt
        .store
        .get_ticket(ticket_id)
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| {
            let issuer = body
                .get("issuer")
                .or_else(|| body.get("fromAgentKey"))
                .and_then(Value::as_str)
                .unwrap_or("global:ceo")
                .to_string();
            let assignee = body
                .get("assignee")
                .or_else(|| body.get("assigneeAgentKey"))
                .and_then(Value::as_str)
                .unwrap_or("global:ceo")
                .to_string();
            TicketRecord {
                ticket_id: ticket_id.to_string(),
                project_id: body
                    .get("projectId")
                    .and_then(Value::as_str)
                    .unwrap_or("global")
                    .to_string(),
                kind: body
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("engineering")
                    .to_string(),
                ticket_kind: Some(
                    body.get("ticketKind")
                        .or_else(|| body.get("kind"))
                        .and_then(Value::as_str)
                        .unwrap_or("engineering")
                        .to_string(),
                ),
                title: body
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled Ticket")
                    .to_string(),
                description: body
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status: TicketStatus::Open,
                issuer: Some(issuer.clone()),
                assignee: Some(assignee.clone()),
                from_agent_key: issuer,
                assignee_agent_key: assignee,
                created_at: ts.clone(),
                updated_at: ts.clone(),
                ..TicketRecord::default()
            }
        });

    let actor = body.get("actor").and_then(Value::as_str).unwrap_or("human");
    let event = parse_ticket_event(op);
    let has_bugs = !ticket.bug_ids.is_empty() || !ticket.linked_bug_ids.is_empty();
    let has_receipt = ticket.review_receipt_id.is_some() || !ticket.review_receipts.is_empty();
    let kind_str = ticket
        .ticket_kind
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&ticket.kind);
    let outcome = non_blocking_ticket_chip().run(
        &DEFAULT_NON_BLOCKING_TICKET_POLICY,
        NonBlockingTicketRequest {
            actor,
            ticket_kind: kind_str,
            from: ticket.status,
            event,
            engineering_task: kind_str.eq_ignore_ascii_case("engineering"),
            binding_source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
            has_linked_bugs: has_bugs,
            has_review_receipt: has_receipt,
        },
    )?;

    ticket.status = outcome.to;
    ticket.advisory = outcome.advisory.map(ToOwned::to_owned);
    if let Some(res) = body.get("resolution").and_then(Value::as_str) {
        ticket.resolution = Some(res.to_string());
    }
    if let Some(rid) = body.get("reviewReceiptId").and_then(Value::as_str) {
        ticket.review_receipt_id = Some(rid.to_string());
    }
    ticket.updated_at = ts.clone();

    let mut returned_board_entry = None;
    if outcome.notify_issuer {
        ticket.returned_to_issuer_at = Some(ts.clone());
        let issuer = ticket
            .issuer
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&ticket.from_agent_key)
            .to_string();
        if !issuer.is_empty() {
            let return_body = format!(
                "@{issuer} ticket {} {:?}: {}",
                ticket.ticket_id,
                ticket.status,
                ticket.resolution.as_deref().unwrap_or(&ticket.title)
            );
            let entry = BoardEntry {
                entry_id: format!("brd-ret-{}", uuid::Uuid::new_v4().simple()),
                root_task_id: ticket
                    .linked_task_id
                    .clone()
                    .unwrap_or_else(|| ticket.ticket_id.clone()),
                author_agent_key: actor.to_string(),
                kind: "done".to_string(),
                body: return_body,
                ticket_id: Some(ticket.ticket_id.clone()),
                created_at: ts,
                ..BoardEntry::default()
            };
            if let Ok((saved_brd, _)) =
                post_scoped_board_message(rt, "project", &ticket.project_id, entry)
            {
                returned_board_entry = Some(saved_brd);
            }
        }
    }

    rt.store
        .upsert_ticket(&ticket)
        .map_err(|e| e.to_string())?;

    Ok(json!({
        "ok": true,
        "op": op,
        "entity": ticket,
        "notifyIssuer": outcome.notify_issuer,
        "advisory": outcome.advisory,
        "bindingAction": format!("{:?}", outcome.binding_action),
        "returnedBoardEntry": returned_board_entry,
    }))
}

/// Dispatch an existing bug into a non-blocking ticket, cross-linking `bug_id <-> ticket_id`.
pub fn dispatch_bug_to_ticket(rt: &MiniRuntime, bug_id: &str, body: &Value) -> Result<Value, String> {
    let bug = rt
        .store
        .snapshot()
        .bugs
        .get(bug_id)
        .cloned()
        .ok_or_else(|| format!("bug not found: {bug_id}"))?;
    let ticket_id = body
        .get("ticketId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("TKT-{}", uuid::Uuid::new_v4().simple()));
    let mut create_body = body.clone();
    if let Some(obj) = create_body.as_object_mut() {
        obj.entry("projectId".to_string())
            .or_insert_with(|| json!(bug.project_id));
        obj.entry("title".to_string())
            .or_insert_with(|| json!(bug.title));
        obj.entry("description".to_string())
            .or_insert_with(|| json!(bug.description));
        obj.entry("ticketKind".to_string())
            .or_insert_with(|| json!("engineering"));
    }
    let res = apply_ticket_op(rt, &ticket_id, "ticket.triage", &create_body)?;
    if let Some(mut tkt) = rt.store.get_ticket(&ticket_id).map_err(|e| e.to_string())? {
        if !tkt.bug_ids.contains(&bug.bug_id) {
            tkt.bug_ids.push(bug.bug_id.clone());
        }
        if !tkt.linked_bug_ids.contains(&bug.bug_id) {
            tkt.linked_bug_ids.push(bug.bug_id.clone());
        }
        rt.store.upsert_ticket(&tkt).map_err(|e| e.to_string())?;
    }
    let mut next_bug = bug;
    if !next_bug.linked_ticket_ids.contains(&ticket_id) {
        next_bug.linked_ticket_ids.push(ticket_id.clone());
    }
    next_bug.updated_at = now_rfc3339();
    rt.append_bug(next_bug)?;
    Ok(res)
}

/// Summary emitted by `route_swarm_completion`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionRouteReceipt {
    pub action: String,
    pub target_agent: String,
    pub board_entry: BoardEntry,
}

/// Wire `ScopedBoardRouteChip`'s exhaustive 16-case completion routing into worker/verifier
/// settlement (`Lead -> Worker -> Verifier -> Lead`).
pub fn route_swarm_completion(
    rt: &MiniRuntime,
    task: &TaskSnapshot,
    completing_is_verifier: bool,
    live_verifier: Option<&str>,
    worker_target: Option<&str>,
    verdict_ok: bool,
    summary: &str,
) -> Result<CompletionRouteReceipt, String> {
    let action = evaluate_swarm_completion_route(
        completing_is_verifier,
        live_verifier.is_some(),
        worker_target.is_some(),
        verdict_ok,
    )?;
    let project_id = task.project_id.as_deref().unwrap_or("global");
    let lead = task
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|pid| !pid.is_empty())
        .and_then(|pid| {
            rt.store
                .snapshot()
                .tasks
                .get(pid)
                .map(|p| p.current_owner.trim().to_string())
                .filter(|owner| !owner.is_empty())
        })
        .unwrap_or_else(|| format!("{project_id}:explicit"));
    let rule = appsdk_table_engine::find_rule(COMPLETION_ROUTE_BOARD_TABLE, |r| {
        r.action == action
    })?
    .ok_or_else(|| format!("missing completion route board rule for {action:?}"))?;
    let target_agent = match rule.target_slot {
        CompletionTargetSlot::Verifier => live_verifier.unwrap_or(&lead).to_string(),
        CompletionTargetSlot::Worker => worker_target.unwrap_or(&lead).to_string(),
        CompletionTargetSlot::Lead => lead.clone(),
    };
    let target_tag = short_agent_role(&target_agent);
    let body = if summary.trim_start().starts_with('@') {
        summary.to_string()
    } else {
        format!("@{target_tag} {summary}")
    };
    let kind = rule.kind;
    let entry = BoardEntry {
        entry_id: format!("brd-cmp-{}", uuid::Uuid::new_v4().simple()),
        root_task_id: task
            .parent_task_id
            .clone()
            .unwrap_or_else(|| task.task_id.clone()),
        from_task_id: Some(task.task_id.clone()),
        author_agent_key: task.current_owner.clone(),
        mentions: vec![target_agent.clone()],
        kind: kind.to_string(),
        body,
        ticket_id: task.ticket_id.clone(),
        created_at: now_rfc3339(),
        ..BoardEntry::default()
    };
    let has_parent = task
        .parent_task_id
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty());
    if !has_parent
        && short_agent_role(&task.current_owner).eq_ignore_ascii_case(target_tag)
    {
        return Ok(CompletionRouteReceipt {
            action: "SkipSelfMention".to_string(),
            target_agent,
            board_entry: entry,
        });
    }
    let (saved, _) = post_scoped_board_message(rt, "project", project_id, entry)?;
    Ok(CompletionRouteReceipt {
        action: format!("{action:?}"),
        target_agent,
        board_entry: saved,
    })
}
