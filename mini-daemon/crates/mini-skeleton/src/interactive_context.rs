//! Interactive Agent (`explicit`/`ceo`) dynamic context injection and real
//! `/api/agents/{key}/debug-context` projection matching the `ha-ui` contract.

use crate::context_assembly::{
    build_checkpoints_reference_message, build_persona_and_user_reference_message,
    load_checkpoints_for_context, MAX_MEMORY_REF_CHARS,
};
use crate::prompt_builder::assemble_role_system_prompt;
use crate::runtime::MiniRuntime;
use crate::tool_schemas::build_tool_defs_for_role;
use crate::turn_telemetry::truncate_chars;
use mini_config::{MessageRole, ModelMessage, TaskSnapshot, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const MAX_RECENT_CONVERSATION_MSGS: usize = 12;
pub const MAX_RECENT_CONVERSATION_CHARS: usize = 12_000;
const MAX_SINGLE_CONV_MSG_CHARS: usize = 1_500;
pub const MAX_PROJECT_LIVE_STATE_CHARS: usize = 6_000;

/// Returns true for interactive front-stage roles that own a persistent user chat session.
pub(crate) fn is_interactive_role(role: &str) -> bool {
    role.eq_ignore_ascii_case("explicit") || role.eq_ignore_ascii_case("ceo")
}

fn extract_chat_role_content_ts(env: &Value) -> Option<(String, String, String)> {
    let data = env.get("data").unwrap_or(env);
    let role = data
        .get("role")
        .or_else(|| env.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("assistant")
        .trim()
        .to_string();
    let content = data
        .get("content")
        .or_else(|| data.get("text"))
        .or_else(|| env.get("content"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let ts = env
        .get("ts")
        .or_else(|| data.get("ts"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some((role, content, ts))
}

/// Read the latest non-empty conversation turns from `chat/<agent>.jsonl` (O(1) tail read)
/// for dynamic tail injection on interactive roles without breaking BP1–BP2 prefix caching.
pub(crate) fn build_recent_session_conversation_message(
    rt: &MiniRuntime,
    agent_key: &str,
    session_id: &str,
    current_user_text: &str,
    max_msgs: usize,
    max_chars: usize,
) -> Option<String> {
    if max_msgs == 0 || max_chars == 0 {
        return None;
    }
    let page = rt
        .store
        .read_chat_history_tail(agent_key, session_id, max_msgs + 4, None, None, 256 * 1024)
        .ok()?;
    let mut rows: Vec<(String, String, String)> = page
        .messages
        .iter()
        .filter_map(extract_chat_role_content_ts)
        .collect();
    let cur_trimmed = current_user_text.trim();
    if !cur_trimmed.is_empty()
        && rows
            .last()
            .is_some_and(|(r, c, _)| r == "user" && c.trim() == cur_trimmed)
    {
        rows.pop();
    }
    if rows.is_empty() {
        return None;
    }
    let mut selected: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    for (role, content, ts) in rows.into_iter().rev() {
        if selected.len() >= max_msgs {
            break;
        }
        let clipped = truncate_chars(&content, MAX_SINGLE_CONV_MSG_CHARS);
        let ts_tag = if ts.len() >= 19 { &ts[..19] } else { ts.as_str() };
        let line = if ts_tag.is_empty() {
            format!("[{role}] {clipped}")
        } else {
            format!("[{ts_tag} {role}] {clipped}")
        };
        let next_len = used_chars.saturating_add(line.len()).saturating_add(2);
        if next_len > max_chars && !selected.is_empty() {
            break;
        }
        used_chars = next_len;
        selected.push(line);
    }
    selected.reverse();
    if selected.is_empty() {
        return None;
    }
    let body = truncate_chars(&selected.join("\n\n"), max_chars);
    Some(format!(
        "<recent-session-conversation session=\"{session_id}\">\n{body}\n</recent-session-conversation>"
    ))
}

fn is_terminal_status(st: &TaskStatus) -> bool {
    matches!(
        st,
        TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
    )
}

fn format_task_brief(t: &TaskSnapshot) -> String {
    let title = truncate_chars(t.title.trim(), 70);
    let ts = if t.updated_at.len() >= 19 {
        &t.updated_at[..19]
    } else {
        t.updated_at.as_str()
    };
    let owner = if t.current_owner.trim().is_empty() {
        "-"
    } else {
        t.current_owner.as_str()
    };
    let proj = t.project_id.as_deref().unwrap_or("global");
    format!("- {} | {proj} | {:?} | owner={owner} | {ts} | {title}", t.task_id, t.status)
}

/// Build a concise live snapshot of project/global active tasks, recent completions,
/// and recent Scoped Board notes so interactive agents start oriented.
pub fn build_project_live_state_message(
    rt: &MiniRuntime,
    role: &str,
    project_id: Option<&str>,
    current_task_id: &str,
    max_chars: usize,
) -> Option<String> {
    let (viewer_policy, _) = crate::board_visibility::resolve_viewer_policy(Some(role));
    let target_proj = project_id.map(str::trim).filter(|s| !s.is_empty());
    let snap = rt.store.snapshot();
    let mut active_tasks: Vec<&TaskSnapshot> = Vec::new();
    let mut done_tasks: Vec<&TaskSnapshot> = Vec::new();

    for t in snap.tasks.values() {
        if t.task_id == current_task_id || crate::projection::is_task_archived(t) {
            continue;
        }
        if !viewer_policy.top_layer_only {
            let matches_proj = match target_proj {
                Some(pid) => t.project_id.as_deref() == Some(pid),
                None => t.project_id.is_none() || t.project_id.as_deref() == Some("global"),
            };
            if !matches_proj {
                continue;
            }
        } else if !crate::board_visibility::is_tier1_manager_task(t) {
            continue;
        }
        if is_terminal_status(&t.status) {
            done_tasks.push(t);
        } else {
            active_tasks.push(t);
        }
    }
    active_tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    done_tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    let mut sections: Vec<String> = Vec::new();
    if !active_tasks.is_empty() {
        let lines: Vec<String> = active_tasks.into_iter().take(12).map(format_task_brief).collect();
        sections.push(format!("### Active / Non-Terminal Tasks\n{}", lines.join("\n")));
    }
    if !done_tasks.is_empty() {
        let lines: Vec<String> = done_tasks.into_iter().take(6).map(format_task_brief).collect();
        sections.push(format!("### Recently Completed Tasks\n{}", lines.join("\n")));
    }

    let scope_key = if viewer_policy.top_layer_only {
        "global"
    } else {
        target_proj.unwrap_or("global")
    };
    if let Ok(entries) = rt.store.read_scoped_board(scope_key) {
        let visible: Vec<_> = entries
            .iter()
            .filter(|b| {
                !viewer_policy.manager_speakers_only
                    || crate::board_visibility::is_top_manager_speaker(&b.author_agent_key)
            })
            .collect();
        if !visible.is_empty() {
            let start = visible.len().saturating_sub(6);
            let lines: Vec<String> = visible[start..]
                .iter()
                .map(|b| {
                    let body = truncate_chars(b.body.trim(), 140);
                    format!("- #{} [{}] {}: {body}", b.seq, b.kind, b.author_agent_key)
                })
                .collect();
            sections.push(format!("### Recent Scoped Board ({scope_key})\n{}", lines.join("\n")));
        }
    }

    if sections.is_empty() {
        return None;
    }
    let body = truncate_chars(&sections.join("\n\n"), max_chars);
    Some(format!("<project-live-state>\n{body}\n</project-live-state>"))
}

fn estimate_tokens_from_chars(chars: usize) -> u64 {
    ((chars + 3) / 4) as u64
}

fn build_live_context_summary(messages: &[ModelMessage]) -> (Value, u64) {
    let mut by_role_map: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut rows = Vec::with_capacity(messages.len());
    let mut total_chars = 0usize;
    for (idx, m) in messages.iter().enumerate() {
        let role = format!("{:?}", m.role).to_ascii_lowercase();
        let chars = m.content.len();
        let est = estimate_tokens_from_chars(chars);
        total_chars = total_chars.saturating_add(chars);
        let entry = by_role_map.entry(role.clone()).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += chars as u64;
        let truncated = chars > 2_000;
        let content = truncate_chars(&m.content, 2_000);
        let preview = truncate_chars(m.content.lines().next().unwrap_or(""), 120);
        rows.push(json!({
            "index": idx,
            "role": role,
            "chars": chars,
            "estimatedTokens": est,
            "truncated": truncated,
            "preview": preview,
            "content": content,
        }));
    }
    let by_role: Vec<Value> = by_role_map
        .into_iter()
        .map(|(role, (count, chars))| {
            json!({
                "role": role,
                "count": count,
                "chars": chars,
                "estimatedTokens": estimate_tokens_from_chars(chars as usize),
            })
        })
        .collect();
    let total_est = estimate_tokens_from_chars(total_chars);
    (
        json!({
            "messageCount": messages.len(),
            "totalChars": total_chars,
            "estimatedTokens": total_est,
            "byRole": by_role,
            "messages": rows,
        }),
        total_est,
    )
}

fn resolve_workspace_cwd_for_agent(
    rt: &MiniRuntime,
    project_id: Option<&str>,
    task: Option<&TaskSnapshot>,
) -> PathBuf {
    if let Some(cwd) = task
        .and_then(|t| t.extra.get("workspaceCwd").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(cwd);
    }
    if let Some(pid) = project_id {
        if let Some(ws) = rt.store.snapshot().workspaces.get(pid) {
            let trimmed = ws.path.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
    }
    rt.data_root().to_path_buf()
}

/// Real `/api/agents/{key}/debug-context` projection implementing the `ha-ui` contract:
/// `taskLayers`, `liveContext`, `view.staticSections`, `view.contextBudget`, and `view.checkpoints`.
pub(crate) fn build_agent_debug_context_json(
    rt: &MiniRuntime,
    agent_key: &str,
    task_id_filter: Option<&str>,
) -> Value {
    let decl = rt.declarative.snapshot();
    let role = agent_key
        .rsplit_once(':')
        .map(|(_, r)| r.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("explicit");
    let snap = rt.store.snapshot();
    let latest_task: Option<TaskSnapshot> = task_id_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| snap.tasks.get(tid).cloned())
        .or_else(|| {
            let mut own: Vec<_> = snap
                .tasks
                .values()
                .filter(|t| {
                    !crate::projection::is_task_archived(t)
                        && (t.current_owner == agent_key
                            || t.extra
                                .get("agentKey")
                                .and_then(Value::as_str)
                                .is_some_and(|k| k == agent_key))
                })
                .cloned()
                .collect();
            own.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            own.into_iter().next()
        });
    let project_id = latest_task
        .as_ref()
        .and_then(|t| t.project_id.clone())
        .or_else(|| {
            agent_key
                .rsplit_once(':')
                .map(|(p, _)| p.to_string())
                .filter(|p| !p.is_empty() && p != "global")
        });
    let session_id = latest_task
        .as_ref()
        .and_then(|t| t.extra.get("sessionId").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("main");
    let ws_cwd = resolve_workspace_cwd_for_agent(rt, project_id.as_deref(), latest_task.as_ref());
    let role_allowed: Vec<String> = decl
        .bundle
        .role_prompts
        .get(role)
        .map(|rp| rp.allowed_tools.clone())
        .unwrap_or_default();
    let system = assemble_role_system_prompt(
        &decl,
        role,
        agent_key,
        &ws_cwd,
        rt.data_root(),
        &role_allowed,
    );
    let tools = build_tool_defs_for_role(&role_allowed);
    let tools_json = serde_json::to_string(&tools).unwrap_or_default();
    let tools_tokens = estimate_tokens_from_chars(tools_json.len());
    let memory_ref = crate::memory_ops::build_l1_memory_reference_message(
        rt,
        project_id.as_deref(),
        MAX_MEMORY_REF_CHARS,
    )
    .unwrap_or_default();
    let persona_ref = build_persona_and_user_reference_message(rt.data_root(), role)
        .unwrap_or_default();
    let task_id = latest_task
        .as_ref()
        .map(|t| t.task_id.as_str())
        .unwrap_or("");
    let entries = if !task_id.is_empty() {
        rt.store
            .read_journal(task_id)
            .map(|r| r.records)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let checkpoints = if !task_id.is_empty() {
        load_checkpoints_for_context(rt, task_id, &entries)
    } else {
        Vec::new()
    };
    let checkpoints_ref =
        build_checkpoints_reference_message(&checkpoints, &entries).unwrap_or_default();
    let directive_text = latest_task
        .as_ref()
        .map(|t| t.directive.clone())
        .unwrap_or_default();
    let directive_title = latest_task
        .as_ref()
        .map(|t| t.title.clone())
        .unwrap_or_else(|| "空闲".to_string());
    let (recent_conv, project_state) = if is_interactive_role(role) {
        (
            build_recent_session_conversation_message(
                rt,
                agent_key,
                session_id,
                &directive_text,
                MAX_RECENT_CONVERSATION_MSGS,
                MAX_RECENT_CONVERSATION_CHARS,
            )
            .unwrap_or_default(),
            build_project_live_state_message(
                rt,
                role,
                project_id.as_deref(),
                task_id,
                MAX_PROJECT_LIVE_STATE_CHARS,
            )
            .unwrap_or_default(),
        )
    } else {
        (String::new(), String::new())
    };

    let cached_msgs = (!task_id.is_empty())
        .then(|| {
            rt.live_turn_contexts
                .lock()
                .ok()
                .and_then(|m| m.get(task_id).map(|c| c.messages.clone()))
        })
        .flatten();
    let effective_msgs: Vec<ModelMessage> = cached_msgs.unwrap_or_else(|| {
        let mut msgs = vec![ModelMessage {
            role: MessageRole::System,
            content: system.full_text.clone(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            extra: BTreeMap::new(),
        }];
        for block in [&memory_ref, &persona_ref, &checkpoints_ref, &recent_conv, &project_state] {
            if !block.is_empty() {
                msgs.push(crate::context_assembly::user_msg(block.clone()));
            }
        }
        if !directive_text.trim().is_empty() {
            msgs.push(crate::context_assembly::user_msg(directive_text.clone()));
        }
        msgs
    });
    let (live_context, live_turn_est) = build_live_context_summary(&effective_msgs);
    let system_prompt_tokens = estimate_tokens_from_chars(system.full_text.len());
    let role_prompt_tokens = estimate_tokens_from_chars(system.role_suffix.len());
    let checkpoints_tokens = estimate_tokens_from_chars(checkpoints_ref.len());
    let used_tokens = live_turn_est.saturating_add(tools_tokens);
    let window_tokens = rt.kernel_config.load().context_window_tokens as u64;

    let layer_row = |order: u64, layer: &str, r: &str, summary: String, content: &str| {
        json!({
            "order": order,
            "layer": layer,
            "role": r,
            "bytes": content.len(),
            "summary": summary,
            "content": truncate_chars(content, 8_000),
        })
    };
    let tool_names_csv = tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(", ");
    let task_layers = json!([
        layer_row(1, "系统骨架提示词", "system", "BP1 共享前缀 + AGENTS.md".to_string(), &system.shared_prefix),
        layer_row(2, "角色提示词与规则", "system", format!("role={role}"), &system.role_suffix),
        layer_row(3, "工具与能力清单", "tools", format!("{} tools", tools.len()), &tool_names_csv),
        layer_row(4, "Persona (SOUL/USER)", "persona", if persona_ref.is_empty() { "未加载".into() } else { "SOUL.md + USER.md".into() }, &persona_ref),
        layer_row(5, "Memory (L1 记忆索引)", "memory", if memory_ref.is_empty() { "未加载".into() } else { "L1 index.md".into() }, &memory_ref),
        layer_row(6, "Recent Session Conversation", "conversation", if recent_conv.is_empty() { "无/非交互角色".into() } else { format!("session={session_id}") }, &recent_conv),
        layer_row(7, "Project Live State", "project_state", if project_state.is_empty() { "无/非交互角色".into() } else { "活跃任务 + 看板摘要".into() }, &project_state),
        layer_row(8, "Directive (当前任务指令)", "directive", directive_title.clone(), &directive_text),
        layer_row(9, "Checkpoints (append-only)", "checkpoints", format!("{} checkpoints", checkpoints.len()), &checkpoints_ref),
        layer_row(10, "Active (当前活动轮次)", "live", directive_title, &format!("task={task_id} messages={}", effective_msgs.len())),
    ]);
    let compact_ckpts: Vec<Value> = checkpoints
        .iter()
        .rev()
        .take(5)
        .rev()
        .map(|cp| serde_json::to_value(cp).unwrap_or_else(|_| json!({})))
        .collect();

    json!({
        "ok": true,
        "agentKey": agent_key,
        "taskId": (!task_id.is_empty()).then_some(task_id),
        "bundleVersion": decl.version,
        "bundleRevision": decl.revision,
        "rolePrompts": decl.bundle.role_prompts.keys().collect::<Vec<_>>(),
        "taskLayers": task_layers,
        "liveContext": live_context,
        "view": {
            "staticSections": {
                "systemPrompt": system.full_text,
                "rolePrompt": system.role_suffix,
                "tools": tools,
            },
            "contextBudget": {
                "usedTokens": used_tokens,
                "windowTokens": window_tokens,
                "systemPromptTokens": system_prompt_tokens,
                "rolePromptTokens": role_prompt_tokens,
                "toolsTokens": tools_tokens,
                "checkpointsTotalTokens": checkpoints_tokens,
                "liveTurnTokens": live_turn_est,
                "liveTurnEstimatedTokens": live_turn_est,
                "usageSource": if task_id.is_empty() { "projection" } else { "estimated" },
                "isEstimated": true,
            },
            "checkpoints": compact_ckpts,
        }
    })
}
