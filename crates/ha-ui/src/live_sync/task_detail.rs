use super::*;

pub(crate) fn hydrate_task_detail(store: &mut UiV2AppStore, task_id: &str, val: &Value) {
    let task_val = val.get("task").unwrap_or(val);
    let snap_val = task_val.get("snapshot").unwrap_or(task_val);
    if let Some(snap) = project_task_snapshot_value(task_val) {
        let _merged = store.sse_store.upsert_task_snapshot(None, snap);
    }

    let title = str_or(snap_val, "title", "directive")
        .unwrap_or(task_id)
        .to_string();
    let directive = str_or(snap_val, "directive", "title")
        .unwrap_or(&title)
        .to_string();
    let status_label = str_or(snap_val, "status", "status")
        .unwrap_or("queued")
        .to_string();
    let agent_key = str_or(task_val, "attributedAgentKey", "agentKey")
        .or_else(|| str_or(snap_val, "agentKey", "currentOwner"))
        .map(str::to_string);
    let project_id = str_or(task_val, "attributedProjectId", "projectId")
        .or_else(|| str_or(snap_val, "projectId", "project_id"))
        .map(str::to_string);
    let workspace_cwd = str_or(snap_val, "workspaceCwd", "workspace_cwd").map(str::to_string);
    let mut output_markdown = str_or(snap_val, "output", "output")
        .unwrap_or("")
        .to_string();
    let error_text = str_or(snap_val, "error", "error")
        .map(str::to_string)
        .or_else(|| {
            snap_val
                .get("error")
                .and_then(|e| str_or(e, "message", "summary"))
                .map(str::to_string)
        });
    let waiting_question =
        str_or(snap_val, "waitingQuestion", "waiting_question").map(str::to_string);
    let archived = snap_val
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pending_approval = snap_val
        .get("pendingApproval")
        .or_else(|| snap_val.get("pending_approval"))
        .is_some_and(|v| !v.is_null());

    let mut changed_files = Vec::new();
    if let Some(cf) = snap_val.get("changedFiles").and_then(Value::as_array) {
        for f in cf {
            if let Some(p) = f
                .as_str()
                .or_else(|| f.get("path").and_then(Value::as_str))
            {
                changed_files.push(p.to_string());
            }
        }
    }

    let mut plan_steps = Vec::new();
    if let Some(ps) = snap_val.get("planSteps").and_then(Value::as_array) {
        for step in ps {
            let st = str_or(step, "status", "state").unwrap_or("pending");
            let txt = str_or(step, "step", "title").unwrap_or("");
            if !txt.is_empty() {
                plan_steps.push((st.to_string(), txt.to_string()));
            }
        }
    }

    let mut journal_traces = Vec::new();
    let mut journal_events = Vec::new();
    let mut latest_model_text = String::new();
    if let Some(jarr) = val.get("journal").and_then(Value::as_array) {
        for entry in jarr {
            let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
            let ts = entry.get("ts").and_then(Value::as_str).unwrap_or("");
            let data = entry.get("data").unwrap_or(entry);
            match kind {
                "tool.call" => {
                    let tool = str_or(data, "name", "tool").unwrap_or("tool");
                    let target = str_or(data, "summary", "command")
                        .or_else(|| str_or(data, "path", "query"))
                        .unwrap_or("执行工具调用");
                    journal_traces.push(ToolTraceItem {
                        tool_name: tool.to_string(),
                        target_summary: target.chars().take(90).collect(),
                        dot: DotSemantic::Normal,
                        status_text: "调用".to_string(),
                    });
                }
                "tool.result" => {
                    let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    if let Some(last) = journal_traces.last_mut() {
                        last.dot = if ok {
                            DotSemantic::Normal
                        } else {
                            DotSemantic::Abnormal
                        };
                        last.status_text = if ok { "完成" } else { "异常" }.to_string();
                    }
                }
                "model.text" => {
                    if let Some(txt) = str_or(data, "text", "content") {
                        latest_model_text = txt.to_string();
                    }
                }
                "model.reasoning" => {
                    if let Some(txt) = str_or(data, "text", "summary") {
                        journal_events.push((
                            format!("思考 · {}", short_ts(ts)),
                            txt.chars().take(160).collect(),
                        ));
                    }
                }
                "checkpoint" => {
                    let sum = str_or(data, "summary", "checkpointId").unwrap_or("提交存档");
                    journal_events.push((
                        format!("Checkpoint · {}", short_ts(ts)),
                        sum.chars().take(160).collect(),
                    ));
                }
                "task.input" => {
                    let inp = str_or(data, "input", "directive").unwrap_or("输入指令");
                    let src = str_or(data, "uiTagLabel", "source").unwrap_or("task.input");
                    journal_events.push((
                        format!("{src} · {}", short_ts(ts)),
                        inp.chars().take(160).collect(),
                    ));
                }
                other if other.starts_with("task.") => {
                    let note = str_or(data, "reason", "outcome")
                        .or_else(|| str_or(data, "question", "title"))
                        .unwrap_or(other);
                    journal_events.push((
                        format!("{other} · {}", short_ts(ts)),
                        note.chars().take(160).collect(),
                    ));
                }
                _ => {}
            }
        }
    }
    if output_markdown.trim().is_empty() && !latest_model_text.trim().is_empty() {
        output_markdown = latest_model_text;
    }

    store.task_details.insert(
        task_id.to_string(),
        TaskDetailView {
            task_id: task_id.to_string(),
            title,
            directive,
            status_label,
            agent_key,
            project_id,
            workspace_cwd,
            output_markdown,
            error_text,
            waiting_question,
            archived,
            pending_approval,
            changed_files,
            plan_steps,
            journal_traces,
            journal_events,
            loading: false,
        },
    );
}

pub(crate) fn short_ts(raw: &str) -> &str {
    if raw.len() >= 19 {
        &raw[11..19]
    } else {
        raw
    }
}

pub(crate) fn hydrate_design_list(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("designs").and_then(Value::as_array) else {
        return;
    };
    let mut rows = Vec::new();
    for d in arr.iter().take(20) {
        let id = str_or(d, "designId", "id").unwrap_or("design");
        let title = str_or(d, "title", "topic").unwrap_or(id);
        let status = str_or(d, "status", "phase").unwrap_or("active");
        let summary = str_or(d, "consensusSummary", "goal")
            .unwrap_or("多模型协同设计记录")
            .chars()
            .take(120)
            .collect();
        let doc_path = str_or(d, "documentPath", "docPath").map(str::to_string);
        rows.push(DesignSessionRow {
            design_id: id.to_string(),
            title: title.to_string(),
            status: status.to_string(),
            summary,
            doc_path,
        });
    }
    store.design_sessions = rows;
}

pub(crate) fn hydrate_fs_read(store: &mut UiV2AppStore, raw_path: &str, val: &Value) {
    if val.get("ok").and_then(Value::as_bool) == Some(false) {
        let err = str_or(val, "error", "message").unwrap_or("文档读取失败");
        store.markdown_preview_title = raw_path.to_string();
        store.markdown_preview_content = format!("读取失败：{err}");
        return;
    }
    store.markdown_preview_title = str_or(val, "name", "path")
        .unwrap_or(raw_path)
        .to_string();
    store.markdown_preview_content = val
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
}

pub(crate) fn extract_ask_options_value(outer: &Value) -> Vec<String> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let Some(opts) = v
        .get("pendingAsk")
        .or_else(|| v.get("pending_ask"))
        .and_then(|pa| pa.get("options"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for o in opts {
        if let Some(lbl) = o
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| o.as_str())
        {
            if !lbl.trim().is_empty() {
                out.push(lbl.trim().to_string());
            }
        }
    }
    out
}

pub(crate) fn hydrate_chat_send_ack(store: &mut UiV2AppStore, val: &Value) {
    if let Some(t) = val.get("task") {
        if let Some(snap) = project_task_snapshot_value(t) {
            store.live_tasks_hydrated = true;
            let _merged = store.sse_store.upsert_task_snapshot(None, snap);
            recompute_project_task_counts(store);
        }
    }
    if store.live_sync_enabled {
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
        let ak = store.active_agent_key.clone();
        queue_session_hydration(store, &ak);
    }
}

pub(crate) fn is_internal_noise_message(text: &str) -> bool {
    const NOISE_PREFIXES: &[&str] = &[
        "[启动自检",
        "[内置定时器唤醒",
        "[框架巡检",
        "[任务状态异常通知",
        "[子任务回执回收 · 自动唤醒",
        "[下游请示已路由至",
    ];
    let trimmed = text.trim_start();
    NOISE_PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

pub(crate) fn hydrate_chat_history(
    store: &mut UiV2AppStore,
    agent_key: &str,
    val: &Value,
    prepend_older: bool,
) {
    if let Some(cb) = val.get("contextBudget") {
        apply_context_budget_value(store, cb);
    }

    let Some(msgs) = val.get("messages").and_then(Value::as_array) else {
        return;
    };
    let mut min_seq = u64::MAX;
    let mut turns: Vec<ConversationTurnEntry> = Vec::new();
    for entry in msgs {
        let seq = entry.get("seq").and_then(Value::as_u64).unwrap_or(0);
        if seq > 0 && seq < min_seq {
            min_seq = seq;
        }
        let data = entry.get("data").unwrap_or(entry);
        let role = data.get("role").and_then(Value::as_str).unwrap_or("");
        let audience = data.get("audience").and_then(Value::as_str).unwrap_or("");
        let content = data
            .get("content")
            .or_else(|| data.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if is_internal_noise_message(content) {
            continue;
        }
        if role == "user" && !content.is_empty() {
            turns.push(ConversationTurnEntry {
                turn_id: format!("live-seq-{seq}"),
                seq: (seq > 0).then_some(seq),
                user_prompt: content.to_string(),
                tool_traces: Vec::new(),
                assistant_markdown: String::new(),
                deliverables: Vec::new(),
                pending_ask: None,
            });
        } else if role == "assistant" || (role == "system" && audience == "human") {
            let deliverables = parse_entry_presentations(data);
            if content.is_empty() && deliverables.is_empty() {
                continue;
            }
            if role == "assistant" {
                if let Some(last) = turns.last_mut().filter(|t| t.assistant_markdown.is_empty()) {
                    last.assistant_markdown = content.to_string();
                    last.deliverables = deliverables;
                    continue;
                }
            }
            turns.push(ConversationTurnEntry {
                turn_id: format!("live-seq-{seq}"),
                seq: (seq > 0).then_some(seq),
                user_prompt: if role == "system" {
                    "系统事件通知".to_string()
                } else {
                    format!("Agent 主动汇报 ({agent_key})")
                },
                tool_traces: vec![ToolTraceItem {
                    tool_name: "user.reply".to_string(),
                    target_summary: agent_key.to_string(),
                    dot: DotSemantic::Normal,
                    status_text: "已送达".to_string(),
                }],
                assistant_markdown: content.to_string(),
                deliverables,
                pending_ask: None,
            });
        }
    }

    if min_seq != u64::MAX {
        let prev_min = store.chat_oldest_seq.get(agent_key).copied().unwrap_or(u64::MAX);
        store
            .chat_oldest_seq
            .insert(agent_key.to_string(), if prepend_older { min_seq.min(prev_min) } else { min_seq });
    }
    let has_more = val
        .get("hasMoreBefore")
        .and_then(Value::as_bool)
        .unwrap_or(min_seq != u64::MAX && min_seq > 1 && msgs.len() >= 40);
    store.chat_has_more.insert(agent_key.to_string(), has_more);

    if prepend_older {
        let mut combined = turns;
        if let Some(existing) = store.session_turns.get(agent_key) {
            for et in existing {
                if !combined.iter().any(|c| c.turn_id == et.turn_id) {
                    combined.push(et.clone());
                }
            }
        }
        turns = combined;
    }

    if let Some(tasks_arr) = val.get("tasks").and_then(Value::as_array) {
        for t in tasks_arr {
            if let Some(snap) = project_task_snapshot_value(t) {
                store.live_tasks_hydrated = true;
                let waiting_q = snap.waiting_question.clone();
                let ask_opts = extract_ask_options_value(t);
                let tid = snap.task_id.clone();
                let title = snap.title.clone();
                let status = snap.status;
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
                if status == TaskStatus::Waiting {
                    if let Some(q_text) = waiting_q {
                        let card = AskUserCard {
                            question: q_text,
                            options: if ask_opts.is_empty() {
                                vec!["确认继续".to_string()]
                            } else {
                                ask_opts
                            },
                            resolved_choice: None,
                        };
                        if let Some(last) = turns.last_mut() {
                            last.turn_id = format!("task-{tid}");
                            last.pending_ask = Some(card);
                        } else {
                            turns.push(ConversationTurnEntry {
                                turn_id: format!("task-{tid}"),
                                seq: None,
                                user_prompt: title,
                                tool_traces: Vec::new(),
                                assistant_markdown: String::new(),
                                deliverables: Vec::new(),
                                pending_ask: Some(card),
                            });
                        }
                    }
                }
            }
        }
        recompute_project_task_counts(store);
    }

    store
        .session_turns
        .insert(agent_key.to_string(), turns.clone());
    if agent_key == store.ceo_agent_key || agent_key == "global:ceo" {
        store.ceo_turns = turns;
    } else if let Some((proj_id, role_part)) = agent_key.split_once(':') {
        if role_part == "explicit" {
            store.project_turns.insert(proj_id.to_string(), turns);
        }
    }
}

pub(crate) fn parse_entry_presentations(data: &Value) -> Vec<PresentItem> {
    let Some(arr) = data.get("presentations").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let label = item
            .get("label")
            .or_else(|| item.get("title"))
            .and_then(Value::as_str)
            .map(str::to_string);
        match kind {
            "markdown_file" => {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    out.push(PresentItem::MarkdownFile {
                        path: p.to_string(),
                        label,
                    });
                }
            }
            "markdown" => {
                if let Some(c) = item.get("content").and_then(Value::as_str) {
                    out.push(PresentItem::Markdown {
                        title: label,
                        content: c.to_string(),
                    });
                }
            }
            "html_file" => {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    out.push(PresentItem::HtmlFile {
                        path: p.to_string(),
                        label,
                    });
                }
            }
            "html" => {
                if let Some(h) = item
                    .get("html")
                    .or_else(|| item.get("content"))
                    .and_then(Value::as_str)
                {
                    out.push(PresentItem::Html {
                        title: label,
                        html_snippet: h.to_string(),
                    });
                }
            }
            "image" => {
                if let Some(p) = item
                    .get("path")
                    .or_else(|| item.get("url"))
                    .and_then(Value::as_str)
                {
                    out.push(PresentItem::Image {
                        path_or_url: p.to_string(),
                        caption: label,
                    });
                }
            }
            "mermaid" => {
                if let Some(code) = item
                    .get("code")
                    .or_else(|| item.get("content"))
                    .and_then(Value::as_str)
                {
                    out.push(PresentItem::Mermaid {
                        title: label,
                        code: code.to_string(),
                    });
                }
            }
            "file" => {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    out.push(PresentItem::File {
                        path: p.to_string(),
                        label,
                    });
                }
            }
            "link" => {
                if let Some(u) = item.get("url").and_then(Value::as_str) {
                    out.push(PresentItem::Link {
                        url: u.to_string(),
                        label,
                    });
                }
            }
            _ => {}
        }
    }
    out
}
