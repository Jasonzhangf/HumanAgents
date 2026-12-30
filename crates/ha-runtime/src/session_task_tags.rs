//! Session-level parallel task tags for the unique interactive session.
//!
//! Each interactive root task (CEO / project explicit / project tech_master) owns at least
//! one active goal short tag (`goal:A`, `goal:B`, ...) allocated across all active root
//! tasks sharing the same agent key. The same tag namespace is already consumed by the
//! task portfolio ledger and checkpoint tagging, so tagging parallel root tasks requires no
//! extra journal fields: the auto-assigned tag is persisted as the task's first
//! `task.goal_amended` patch and survives restart via the existing snapshot reducer.

use ha_operators::goal_patch_op::active_portfolio_goal_ids;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    ConsoleAgentRole, GoalPatchEntry, GoalPatchMode, JournalEntry, JournalSink, KernelError,
    TaskCategory, TaskSnapshot, TaskStage, DEFAULT_MAIN_SESSION_ID,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub(crate) fn is_interactive_role(agent_key: &str) -> bool {
    matches!(
        ConsoleAgentRole::from_agent_key(agent_key),
        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit | ConsoleAgentRole::TechMaster
    )
}

pub(crate) fn is_interactive_root_agent_key(task: &TaskSnapshot) -> Option<&str> {
    let ak = task.agent_key.as_deref()?;
    (is_interactive_role(ak) && task.subagent_role.is_none() && task.parent_task_id.is_none())
        .then_some(ak)
}

pub(crate) fn is_active_interactive_root(task: &TaskSnapshot) -> bool {
    !task.archived
        && task.stage != Some(TaskStage::Closed)
        && is_interactive_root_agent_key(task).is_some()
}

pub(crate) fn task_active_goal_tags(task: &TaskSnapshot) -> Vec<String> {
    active_portfolio_goal_ids(&task.goal_patches)
}

pub(crate) fn normalize_tag_body(tag: &str) -> String {
    let trimmed = tag.trim().trim_start_matches('#');
    let body = if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("goal:"))
    {
        trimmed.get(5..).unwrap_or("").trim()
    } else if let Some(rest) = trimmed.strip_prefix("任务") {
        rest.trim()
    } else {
        trimmed
    };
    body.to_ascii_lowercase()
}

/// Picks the next unused short goal tag (`goal:A` .. `goal:Z`, then `goal:T27` ...).
pub(crate) fn next_goal_tag(used_bodies: &BTreeSet<String>) -> String {
    for letter in b'A'..=b'Z' {
        let body = (letter as char).to_string();
        if !used_bodies.contains(&body.to_ascii_lowercase()) {
            return format!("goal:{body}");
        }
    }
    let mut n = 27usize;
    loop {
        let body = format!("T{n}");
        if !used_bodies.contains(&body.to_ascii_lowercase()) {
            return format!("goal:{body}");
        }
        n = n.saturating_add(1);
    }
}

pub(crate) fn allocatable_goal_tag_from_tasks<'a>(
    tasks: impl Iterator<Item = &'a TaskSnapshot>,
    agent_key: &str,
    exclude_task_id: Option<&str>,
) -> String {
    let mut used: BTreeSet<String> = BTreeSet::new();
    for task in tasks {
        if !is_active_interactive_root(task)
            || task.agent_key.as_deref() != Some(agent_key)
            || exclude_task_id == Some(task.task_id.as_str())
        {
            continue;
        }
        for tag in task_active_goal_tags(task) {
            let body = normalize_tag_body(&tag);
            if !body.is_empty() {
                used.insert(body);
            }
        }
    }
    next_goal_tag(&used)
}

/// Appends the authoritative first goal patch that gives a task its visible short tag.
pub(crate) fn append_task_goal_tag_patch(
    store: &dyn JournalSink,
    task_id: &str,
    goal_tag: &str,
    text: &str,
    patch_seq: u64,
) -> Result<JournalEntry, KernelError> {
    let mut data = BTreeMap::new();
    data.insert("patchSeq".into(), Value::from(patch_seq));
    data.insert("mode".into(), Value::String("append".into()));
    data.insert("text".into(), Value::String(text.to_string()));
    data.insert("goalId".into(), Value::String(goal_tag.to_string()));
    data.insert("goalStatus".into(), Value::String("active".into()));
    let jpath = store.journal_path(task_id);
    store.append(&jpath, "task.goal_amended", data)
}

/// Applies a freshly appended goal patch to an in-memory snapshot before scheduler insertion.
pub(crate) fn apply_goal_patch_to_snapshot(
    snap: &mut TaskSnapshot,
    entry: &JournalEntry,
    goal_tag: &str,
    text: &str,
    patch_seq: u64,
) {
    snap.goal_patches.push(GoalPatchEntry {
        patch_seq,
        mode: GoalPatchMode::Append,
        text: text.to_string(),
        ts: entry.ts.clone(),
        delivery_event_id: None,
        goal_id: Some(goal_tag.to_string()),
        goal_status: Some("active".to_string()),
        linked_task_ids: Vec::new(),
    });
    snap.active_goal_patch_seq = snap.active_goal_patch_seq.max(patch_seq);
    snap.progress_note = Some(format!(
        "目标补充 #{patch_seq}：{}",
        text.chars().take(80).collect::<String>()
    ));
    if !entry.ts.is_empty() {
        snap.updated_at = entry.ts.clone();
    }
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn boundary_after(s: &str, idx: usize) -> bool {
    match s[idx..].chars().next() {
        None => true,
        Some(c) => !is_ascii_word_char(c),
    }
}

fn contains_prefixed_token(text_lower: &str, prefix: &str, body_lower: &str) -> bool {
    let needle = format!("{prefix}{body_lower}");
    let mut offset = 0usize;
    while let Some(pos) = text_lower[offset..].find(&needle) {
        let start = offset + pos;
        let end = start + needle.len();
        if boundary_after(text_lower, end) {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn contains_goal_token(text_lower: &str, body_lower: &str) -> bool {
    let needle = format!("goal:{body_lower}");
    let mut offset = 0usize;
    while let Some(pos) = text_lower[offset..].find(&needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let boundary_before = start == 0
            || text_lower[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_ascii_word_char(c));
        if boundary_before && boundary_after(text_lower, end) {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn tag_mentioned_in_text(text_lower: &str, tag: &str) -> bool {
    let body = normalize_tag_body(tag);
    if body.is_empty() {
        return false;
    }
    contains_goal_token(text_lower, &body)
        || contains_prefixed_token(text_lower, "#", &body)
        || contains_prefixed_token(text_lower, "任务", &body)
        || text_lower.contains(&format!("[{body}]"))
        || text_lower.contains(&format!("【{body}】"))
}

/// Returns task ids whose active goal short tag is explicitly mentioned in user text.
pub(crate) fn mentioned_tag_task_ids(
    text: &str,
    candidates: &[(String, Vec<String>)],
) -> BTreeSet<String> {
    let text_lower = text.to_lowercase();
    let mut matched = BTreeSet::new();
    for (task_id, tags) in candidates {
        if tags
            .iter()
            .any(|tag| tag_mentioned_in_text(&text_lower, tag))
        {
            matched.insert(task_id.clone());
        }
    }
    matched
}

/// Renders the session-level parallel task tag inventory appended to the intake prompt.
pub(crate) fn format_session_task_tags_block(
    agent_key: &str,
    session_id: &str,
    tasks: &[TaskSnapshot],
) -> String {
    let lines: Vec<String> = tasks
        .iter()
        .filter(|t| {
            is_active_interactive_root(t)
                && t.agent_key.as_deref() == Some(agent_key)
                && ha_types::normalize_session_id(t.session_id.as_deref())
                    == ha_types::normalize_session_id(Some(session_id))
        })
        .map(|t| {
            let tags = task_active_goal_tags(t);
            let tag_label = if tags.is_empty() {
                "(untagged)".to_string()
            } else {
                tags.join(",")
            };
            format!(
                "- taskId={} | tags=[{}] | status={:?} | title={}",
                t.task_id, tag_label, t.status, t.title
            )
        })
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n<intake-session-task-tags>\n当前唯一交互会话内并行 root tasks 与标签（用户消息带 tag 时必须路由到对应 taskId；独立新需求走 dispatch 自动生成新 tag；归属不明先 relay 澄清）：\n{}\n</intake-session-task-tags>",
            lines.join("\n")
        )
    }
}

pub(crate) const INTAKE_PARALLEL_TAG_GUIDANCE: &str = "\n- PARALLEL TASKS & TAGS: 同一交互会话可并行存在多个 root tasks，每个新任务创建时自动分配唯一任务标签（goal:A / goal:B / ...，并在 <intake-session-task-tags> 列出）。用户消息若显式提到 tag（如 goal:B、#B、任务B），必须 route_task 到该 tag 对应的 taskId（action=amend；仅明确中止/紧急改道时 action=steer），即使用户当前绑定或最近活跃的是另一个任务，也不要把带 tag 的消息误发给默认任务。若消息属于独立新需求且不匹配任何已有 tag 任务，必须 dispatch 新建并行任务（系统自动打新 tag），不要强行 amend 到旧任务；若归属确实不明确，使用 relay(ask.user) 澄清。";

/// Renders the dynamic tail block shown to an interactive root agent so it knows the
/// unique interactive session may hold multiple parallel root tasks and which short tag
/// identifies each one.
pub(crate) fn format_agent_session_task_tags_tail(
    agent_key: &str,
    session_id: &str,
    current_task_id: &str,
    tasks: &[TaskSnapshot],
) -> Option<String> {
    if !is_interactive_role(agent_key) {
        return None;
    }
    let target_sid = ha_types::normalize_session_id(Some(session_id));
    let lines: Vec<String> = tasks
        .iter()
        .filter(|t| {
            is_active_interactive_root(t)
                && t.agent_key.as_deref() == Some(agent_key)
                && ha_types::normalize_session_id(t.session_id.as_deref()) == target_sid
        })
        .map(|t| {
            let tags = task_active_goal_tags(t);
            let tag_label = if tags.is_empty() {
                "(untagged)".to_string()
            } else {
                tags.join(",")
            };
            let current = if t.task_id == current_task_id {
                " | current=true"
            } else {
                ""
            };
            format!(
                "- taskId={} | tags=[{}] | status={:?} | title={}{}",
                t.task_id, tag_label, t.status, t.title, current
            )
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "<session-task-tags>\n当前唯一交互会话（main）可并行存在多个 root tasks；每个新任务自动分配唯一短标签（goal:A / goal:B / ...），用户带 tag（如 goal:B、#B、任务B）的输入会由 intake 路由到对应 taskId。本任务与并行任务共享会话历史与上下文，但目标独立；只在当前任务目标范围内工作，不要把其他标签任务的目标混入当前执行。\n{}\n</session-task-tags>",
        lines.join("\n")
    ))
}

fn input_interactive_root_agent(input: &TaskCreateInput) -> Option<&str> {
    let ak = input
        .agent_key
        .as_deref()
        .or(input.initial_owner.as_deref())?;
    (is_interactive_role(ak)
        && input.subagent_role.is_none()
        && input.parent_task_id.is_none()
        && input
            .task_category
            .unwrap_or(TaskCategory::Standard)
            .is_standard())
    .then_some(ak)
}

/// Interactive agents own exactly one active session (`main`); every root task delivery is
/// normalized onto it regardless of caller-supplied stale session ids.
pub(crate) fn normalize_interactive_root_session_input(input: &mut TaskCreateInput) {
    if input_interactive_root_agent(input).is_some() {
        input.session_id = Some(DEFAULT_MAIN_SESSION_ID.to_string());
    }
}

/// A user-initiated new task in the unique interactive session must create a fresh tagged
/// root task instead of S4's control-plane session coalescing into the existing active task.
pub(crate) fn should_bypass_control_plane_reuse(input: &TaskCreateInput) -> bool {
    input_interactive_root_agent(input).is_some()
        && input.creator_id.as_deref() == Some("user")
        && input.delivery_event_id.is_none()
        && input.task_id.is_none()
        && input.dispatch_purpose.is_none()
}

/// A new human interactive root task runs in parallel only when the unique interactive
/// session already has a live (non-closed) root task. If every prior root task is closed,
/// S4's normal main-session reuse/reopen path stays in effect so the persistent main task
/// identity and cache slot are preserved across idle gaps.
pub(crate) fn has_live_interactive_root_task(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    input: &TaskCreateInput,
) -> bool {
    let Some(target_key) = input_interactive_root_agent(input) else {
        return false;
    };
    let target_sid = ha_types::normalize_session_id(input.session_id.as_deref());
    let target_proj = input.project_id.as_deref().or_else(|| {
        let p = ha_types::project_id_from_agent_key(target_key);
        (!p.is_empty()).then_some(p)
    });
    existing_tasks.values().any(|task| {
        !task.archived
            && task.stage != Some(TaskStage::Closed)
            && !task.status.is_terminal()
            && task.subagent_role.is_none()
            && task.parent_task_id.is_none()
            && task.agent_key.as_deref() == Some(target_key)
            && task.interactive_mode == input.interactive_mode
            && ha_types::normalize_session_id(task.session_id.as_deref()) == target_sid
            && target_proj
                .map(|p| task.project_id.as_deref() == Some(p))
                .unwrap_or(true)
    })
}

/// New interactive root tasks delivered into the interactive session (user dispatches,
/// cross-project/comm/ticket deliveries) receive a session-unique goal short tag. Purely
/// self-created internal/debug tasks owned by the same agent key are left untagged unless a
/// boot backfill covers them.
pub(crate) fn should_auto_tag_new_task(input: &TaskCreateInput) -> bool {
    let Some(agent_key) = input_interactive_root_agent(input) else {
        return false;
    };
    let owner = input.agent_key.as_deref().or(input.initial_owner.as_deref());
    let Some(creator) = input.creator_id.as_deref() else {
        return false;
    };
    Some(creator) != owner && creator != agent_key
}
