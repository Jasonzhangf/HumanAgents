use super::*;

pub(crate) fn hydrate_task_detail(store: &mut UiV2AppStore, task_id: &str, val: &Value) {
    let task_val = val.get("task").unwrap_or(val);
    let snap_val = task_val.get("snapshot").unwrap_or(task_val);
    if let Some((tid, tele)) = extract_task_live_telemetry(task_val) {
        merge_task_live_telemetry(store, tid, tele);
    }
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
    let mut live_steps: Vec<LiveJournalStep> = Vec::new();
    let mut latest_model_text = String::new();
    let mut latest_reasoning = String::new();
    if let Some(jarr) = val.get("journal").and_then(Value::as_array) {
        for (idx, entry) in jarr.iter().enumerate() {
            let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
            let ts = entry.get("ts").and_then(Value::as_str).unwrap_or("");
            let data = entry.get("data").unwrap_or(entry);
            match kind {
                "tool.call" => {
                    let tool = str_or(data, "name", "tool").unwrap_or("tool");
                    let target = str_or(data, "summary", "command")
                        .or_else(|| str_or(data, "path", "query"))
                        .unwrap_or("执行工具调用");
                    let short_target: String = target.chars().take(90).collect();
                    let detail_str = str_or(data, "command", "path")
                        .or_else(|| str_or(data, "query", "summary"))
                        .map(str::to_string)
                        .unwrap_or_else(|| target.to_string());
                    let icon_kind = match tool {
                        t if t.contains("shell") || t.contains("exec") || t.contains("cmd") => "terminal",
                        t if t.contains("read") => "file-read",
                        t if t.contains("edit") || t.contains("write") => "file-edit",
                        t if t.contains("search") || t.contains("grep") || t.contains("glob") => "search",
                        _ => "tool",
                    };
                    journal_traces.push(ToolTraceItem {
                        tool_name: tool.to_string(),
                        target_summary: short_target.clone(),
                        dot: DotSemantic::Normal,
                        status_text: "调用".to_string(),
                    });
                    live_steps.push(LiveJournalStep {
                        id: format!("step-{idx}"),
                        kind: "tool".to_string(),
                        icon_kind: icon_kind.to_string(),
                        title: if short_target.is_empty() || short_target == "执行工具调用" {
                            tool.to_string()
                        } else {
                            format!("{tool} · {short_target}")
                        },
                        detail: detail_str.chars().take(600).collect(),
                        status: "running".to_string(),
                        ts: short_ts(ts).to_string(),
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
                    if let Some(last_step) = live_steps.iter_mut().rev().find(|s| s.kind == "tool") {
                        last_step.status = if ok { "ok" } else { "fail" }.to_string();
                        if let Some(out_preview) = str_or(data, "output", "error")
                            .or_else(|| str_or(data, "summary", "message"))
                        {
                            let snippet: String = out_preview.chars().take(420).collect();
                            if !snippet.is_empty() {
                                if last_step.detail.is_empty() {
                                    last_step.detail = snippet;
                                } else {
                                    last_step.detail = format!("{}\n→ {snippet}", last_step.detail);
                                }
                            }
                        }
                    }
                }
                "model.text" => {
                    if let Some(txt) = str_or(data, "text", "content") {
                        latest_model_text = txt.to_string();
                    }
                }
                "model.reasoning" => {
                    if let Some(txt) = str_or(data, "text", "summary") {
                        let snippet: String = txt.chars().take(160).collect();
                        latest_reasoning = snippet.clone();
                        journal_events.push((
                            format!("思考 · {}", short_ts(ts)),
                            snippet.clone(),
                        ));
                        let first_line: String = txt
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("思考中")
                            .trim()
                            .chars()
                            .take(72)
                            .collect();
                        live_steps.push(LiveJournalStep {
                            id: format!("step-{idx}"),
                            kind: "reasoning".to_string(),
                            icon_kind: "thinking".to_string(),
                            title: first_line,
                            detail: txt.chars().take(600).collect(),
                            status: "ok".to_string(),
                            ts: short_ts(ts).to_string(),
                        });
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
                "task.retry" | "task.waiting" | "task.failed" | "turn.started" => {
                    let note = str_or(data, "reason", "error")
                        .or_else(|| str_or(data, "question", "message"))
                        .unwrap_or(match kind {
                            "task.retry" => "正在退避重试",
                            "task.waiting" => "等待外部回复",
                            "task.failed" => "执行失败",
                            _ => "开始新一轮推理",
                        });
                    let step_status = match kind {
                        "task.failed" => "fail",
                        "task.retry" => "running",
                        _ => "ok",
                    };
                    live_steps.push(LiveJournalStep {
                        id: format!("step-{idx}"),
                        kind: kind.to_string(),
                        icon_kind: "status".to_string(),
                        title: note.chars().take(80).collect(),
                        detail: note.chars().take(400).collect(),
                        status: step_status.to_string(),
                        ts: short_ts(ts).to_string(),
                    });
                    journal_events.push((
                        format!("{kind} · {}", short_ts(ts)),
                        note.chars().take(160).collect(),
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
    let live_prose = latest_model_text.clone();
    if output_markdown.trim().is_empty() && !latest_model_text.trim().is_empty() {
        output_markdown = latest_model_text;
    }
    let tele_ref = store.task_live_telemetry.get(task_id);
    let semantic_stage = str_or(task_val, "semanticStage", "semantic_stage")
        .or_else(|| str_or(snap_val, "semanticStage", "semantic_stage"))
        .or_else(|| tele_ref.map(|t| t.semantic_stage.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string();
    let started_at = str_or(snap_val, "createdAt", "created_at")
        .or_else(|| tele_ref.map(|t| t.started_at.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string();
    let last_activity_at = str_or(task_val, "lastExecutionAt", "lastActivityAt")
        .or_else(|| str_or(snap_val, "lastExecutionAt", "lastActivityAt"))
        .or_else(|| tele_ref.map(|t| t.last_activity_at.as_str()).filter(|s| !s.is_empty()))
        .or_else(|| str_or(snap_val, "updatedAt", "updated_at"))
        .unwrap_or("")
        .to_string();
    let active_running_title = live_steps
        .iter()
        .rev()
        .find(|s| s.status == "running")
        .map(|s| s.title.clone());
    let progress_note = str_or(snap_val, "progressNote", "progress_note")
        .or_else(|| tele_ref.map(|t| t.progress_note.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("");
    let latest_headline = active_running_title
        .or_else(|| (!progress_note.trim().is_empty()).then(|| progress_note.trim().to_string()))
        .or_else(|| {
            let first = latest_reasoning
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().chars().take(72).collect::<String>());
            first
        })
        .or_else(|| {
            let first = live_prose
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().chars().take(72).collect::<String>());
            first
        })
        .or_else(|| (!semantic_stage.trim().is_empty()).then(|| semantic_stage.trim().to_string()))
        .unwrap_or_else(|| "继续处理任务中".to_string());
    let keep_steps = if live_steps.len() > 30 {
        live_steps.split_off(live_steps.len() - 30)
    } else {
        live_steps
    };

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
            live_steps: keep_steps,
            latest_headline,
            live_prose,
            started_at,
            last_activity_at,
            semantic_stage,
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

pub(crate) fn parse_session_summary_list(arr: &[Value]) -> Vec<crate::store::ChatSessionSummary> {
    arr.iter()
        .filter_map(|s| {
            let sid = str_or(s, "sessionId", "session_id")?.to_string();
            let title = str_or(s, "title", "sessionTitle").unwrap_or("会话").to_string();
            let is_main = s.get("isMain").and_then(Value::as_bool).unwrap_or(sid == "main");
            let is_sub_session = s.get("isSubSession").and_then(Value::as_bool).unwrap_or(false);
            let has_live_task = s.get("hasLiveTask").and_then(Value::as_bool).unwrap_or(false);
            let last_message_preview = str_or(s, "lastMessagePreview", "last_message_preview")
                .unwrap_or("")
                .to_string();
            let updated_at = str_or(s, "updatedAt", "updated_at").unwrap_or("").to_string();
            let archived = s.get("archived").and_then(Value::as_bool).unwrap_or(false);
            Some(crate::store::ChatSessionSummary {
                session_id: sid,
                title,
                is_main,
                is_sub_session,
                has_live_task,
                last_message_preview,
                updated_at,
                archived,
            })
        })
        .collect()
}

pub(crate) fn hydrate_agent_sessions_map(store: &mut UiV2AppStore, val: &Value) {
    if let Some(by_agent) = val.get("byAgent").and_then(Value::as_object) {
        for (ak, list_val) in by_agent {
            if let Some(arr) = list_val.as_array() {
                store
                    .sessions_by_agent
                    .insert(ak.clone(), parse_session_summary_list(arr));
            }
        }
        return;
    }
    if let (Some(ak), Some(arr)) = (
        str_or(val, "agentKey", "agent_key"),
        val.get("sessions").and_then(Value::as_array),
    ) {
        store
            .sessions_by_agent
            .insert(ak.to_string(), parse_session_summary_list(arr));
    }
}

pub(crate) fn hydrate_chat_send_ack(store: &mut UiV2AppStore, val: &Value) {
    let returned_sid = val
        .get("decision")
        .and_then(|d| str_or(d, "sessionId", "session_id"))
        .or_else(|| str_or(val, "sessionId", "session_id"))
        .map(str::to_string);
    if let Some(ref sid) = returned_sid {
        let norm_sid = ha_types::normalize_session_id(Some(sid));
        if norm_sid != store.active_session_id {
            store.active_session_id = norm_sid.clone();
            let ak = store.active_agent_key.clone();
            if !store.is_ceo_agent_key(&ak) {
                store.active_session_by_agent.insert(ak, norm_sid);
            }
        }
    }
    let mut ack_tid: Option<String> = None;
    if let Some(t) = val.get("task") {
        if let Some((tid, tele)) = extract_task_live_telemetry(t) {
            merge_task_live_telemetry(store, tid, tele);
        }
        if let Some(snap) = project_task_snapshot_value(t) {
            ack_tid = Some(snap.task_id.clone());
            store.live_tasks_hydrated = true;
            let _merged = store.sse_store.upsert_task_snapshot(None, snap);
            recompute_project_task_counts(store);
        }
    }
    let decision_kind = val
        .get("decision")
        .and_then(|d| d.get("kind"))
        .and_then(Value::as_str);
    if let Some(qi) = val.get("queuedItem") {
        let qid = str_or(qi, "id", "itemId").unwrap_or("queued").to_string();
        let qtext = str_or(qi, "text", "input").unwrap_or("").to_string();
        if !qtext.is_empty() && !store.queued_prompt_items.iter().any(|it| it.id == qid) {
            store.queued_prompt_items.push(QueuedPromptEntry {
                id: qid,
                text: qtext.clone(),
            });
            store.queued_prompts.push(qtext);
        }
    }
    if ack_tid.is_some()
        || val.get("queuedItem").is_some()
        || matches!(decision_kind, Some("answer" | "queued"))
    {
        store.pending_submission = None;
    }
    if store.live_sync_enabled {
        push_get_effect(
            store,
            "state_snapshot",
            "api/state/snapshot?activeLimit=150",
        );
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
        if let Some(tid) = ack_tid {
            let enc_tid = urlencode_component(&tid);
            push_get_effect(
                store,
                &format!("live_journal:{tid}"),
                &format!("api/tasks/{enc_tid}"),
            );
        }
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
    let resolved_sid = str_or(val, "sessionId", "session_id")
        .map(|s| ha_types::normalize_session_id(Some(s)))
        .unwrap_or_else(|| {
            if agent_key == store.active_agent_key {
                ha_types::normalize_session_id(Some(&store.active_session_id))
            } else {
                ha_types::DEFAULT_MAIN_SESSION_ID.to_string()
            }
        });
    if let Some(arr) = val.get("sessions").and_then(Value::as_array) {
        store
            .sessions_by_agent
            .insert(agent_key.to_string(), parse_session_summary_list(arr));
    }
    if agent_key == store.active_agent_key {
        store.active_session_id = resolved_sid.clone();
        if !store.is_ceo_agent_key(agent_key) {
            store
                .active_session_by_agent
                .insert(agent_key.to_string(), resolved_sid.clone());
        }
    }
    let slot_key = ha_types::effective_session_slot_key(agent_key, Some(&resolved_sid));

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
        let prev_min = store.chat_oldest_seq.get(&slot_key).copied().unwrap_or(u64::MAX);
        store
            .chat_oldest_seq
            .insert(slot_key.clone(), if prepend_older { min_seq.min(prev_min) } else { min_seq });
    }
    let mut has_more = val
        .get("hasMoreBefore")
        .and_then(Value::as_bool)
        .unwrap_or(min_seq != u64::MAX && min_seq > 1 && msgs.len() >= SESSION_INITIAL_TAIL_LIMIT);

    if prepend_older {
        let mut combined = turns;
        if let Some(existing) = store.session_turns.get(&slot_key) {
            for et in existing {
                if !combined.iter().any(|c| c.turn_id == et.turn_id) {
                    combined.push(et.clone());
                }
            }
        }
        if combined.len() > SESSION_MAX_MEMORY_TURNS {
            let drop_n = combined.len() - SESSION_MAX_MEMORY_TURNS;
            combined.drain(0..drop_n);
            has_more = true;
            if let Some(new_min) = combined.iter().filter_map(|t| t.seq).next() {
                store.chat_oldest_seq.insert(slot_key.clone(), new_min);
            }
        }
        turns = combined;
    }
    store.chat_has_more.insert(slot_key.clone(), has_more);

    if let Some(tasks_arr) = val.get("tasks").and_then(Value::as_array) {
        let mut hydrated_snaps = Vec::new();
        for t in tasks_arr {
            if let Some(snap) = project_task_snapshot_value(t) {
                store.live_tasks_hydrated = true;
                let waiting_q = snap.waiting_question.clone();
                let ask_opts = extract_ask_options_value(t);
                let tid = snap.task_id.clone();
                let title = snap.title.clone();
                let status = snap.status;
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
                hydrated_snaps.push((tid, title, status, waiting_q, ask_opts));
            }
        }
        let target_pid = if agent_key == store.ceo_agent_key || agent_key == "global:ceo" {
            "global"
        } else {
            ha_types::project_id_from_agent_key(agent_key)
        };
        for (tid, title, status, waiting_q, ask_opts) in hydrated_snaps {
            if status != TaskStatus::Waiting {
                continue;
            }
            let belongs_to_session = store
                .sse_store
                .get_task(&tid)
                .is_some_and(|s| store.task_belongs_to_session_lane(s, agent_key, target_pid));
            if !belongs_to_session {
                continue;
            }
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
        recompute_project_task_counts(store);
    }

    if let Some(pend) = store.pending_submission.clone() {
        if pend.agent_key == agent_key {
            fn strip_img_prefix(s: &str) -> &str {
                if let Some(rest) = s.strip_prefix("[附图 ") {
                    rest.split_once("] ").map(|(_, tail)| tail).unwrap_or(s)
                } else {
                    s
                }
            }
            let pend_clean = strip_img_prefix(pend.text.trim()).trim();
            let matched_turn = turns.iter().rev().take(3).find(|t| {
                let tc = strip_img_prefix(t.user_prompt.trim()).trim();
                tc == pend_clean
            });
            match matched_turn {
                Some(mt)
                    if !mt.assistant_markdown.trim().is_empty() || mt.pending_ask.is_some() =>
                {
                    store.pending_submission = None;
                }
                Some(_) => {}
                None => {
                    let preserved = store
                        .session_turns
                        .get(&slot_key)
                        .and_then(|existing| {
                            existing
                                .iter()
                                .rev()
                                .find(|t| t.turn_id.starts_with("turn-user-") && t.user_prompt.trim() == pend.text.trim())
                                .cloned()
                        })
                        .unwrap_or_else(|| ConversationTurnEntry {
                            turn_id: format!("turn-user-{}", turns.len() + 1),
                            seq: None,
                            user_prompt: pend.text.clone(),
                            tool_traces: vec![ToolTraceItem {
                                tool_name: "session.send".to_string(),
                                target_summary: agent_key.to_string(),
                                dot: DotSemantic::Normal,
                                status_text: "已发送".to_string(),
                            }],
                            assistant_markdown: String::new(),
                            deliverables: Vec::new(),
                            pending_ask: None,
                        });
                    turns.push(preserved);
                }
            }
        }
    }

    store
        .session_turns
        .insert(slot_key, turns.clone());
    if ha_types::is_main_session_id(&resolved_sid) {
        if agent_key == store.ceo_agent_key || agent_key == "global:ceo" {
            store.ceo_turns = turns;
        } else if let Some((proj_id, role_part)) = agent_key.split_once(':') {
            if role_part == "explicit" {
                store.project_turns.insert(proj_id.to_string(), turns);
            }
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
