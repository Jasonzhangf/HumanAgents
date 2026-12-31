// @chip:circuit-pure
use super::*;
use ha_types::circuit_ops::{when, on_some, mux2_lazy, mux_opt_lazy};

pub(crate) fn hydrate_task_detail(store: &mut UiV2AppStore, task_id: &str, val: &Value) {
    let task_val = val.get("task").unwrap_or(val);
    let snap_val = task_val.get("snapshot").unwrap_or(task_val);
    on_some(extract_task_live_telemetry(task_val), |(tid, tele)| { merge_task_live_telemetry(store, tid, tele); });
    let mut stale_snapshot = false;
    on_some(project_task_snapshot_value(task_val), |snap| {
        let outcome = store.sse_store.upsert_task_snapshot(None, snap);
        stale_snapshot = matches!(
            outcome,
            crate::ops::SseMergeOutcome::StaleTaskEpoch
                | crate::ops::SseMergeOutcome::StaleTasksVersion
        );
    });

    let title = str_or(snap_val, "title", "directive")
        .unwrap_or(task_id)
        .to_string();
    let directive = str_or(snap_val, "directive", "title")
        .unwrap_or(&title)
        .to_string();
    let status_label = str_or(snap_val, "status", "status")
        .unwrap_or("queued")
        .to_string();
    let agent_key = str_or(snap_val, "agentKey", "agent_key")
        .or_else(|| str_or(task_val, "agentKey", "attributedAgentKey"))
        .or_else(|| str_or(snap_val, "currentOwner", "current_owner"))
        .map(str::to_string);
    let project_id = str_or(task_val, "attributedProjectId", "projectId")
        .or_else(|| str_or(snap_val, "projectId", "project_id"))
        .map(str::to_string);
    let workspace_cwd = str_or(snap_val, "workspaceCwd", "workspace_cwd").map(str::to_string);
    let mut output_markdown = str_or(snap_val, "output", "output")
        .unwrap_or("")
        .to_string();
    let mut error_text = str_or(snap_val, "error", "error")
        .map(str::to_string)
        .or_else(|| {
            snap_val
                .get("error")
                .and_then(|e| str_or(e, "message", "summary"))
                .map(str::to_string)
        });
    let mut recovery_class = snap_val
        .get("error")
        .and_then(|e| str_or(e, "recoveryClass", "recovery_class"))
        .map(str::to_string);
    let mut latest_journal_error: Option<String> = None;
    let mut latest_journal_recovery_class: Option<String> = None;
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
    on_some(snap_val.get("changedFiles").and_then(Value::as_array), |cf| { for f in cf {
            on_some(f
                .as_str()
                .or_else(|| f.get("path").and_then(Value::as_str)), |p| { changed_files.push(p.to_string()); });
        } });

    let mut plan_steps = Vec::new();
    on_some(snap_val.get("planSteps").and_then(Value::as_array), |ps| { for step in ps {
            let st = str_or(step, "status", "state").unwrap_or("pending");
            let txt = str_or(step, "step", "title").unwrap_or("");
            when(!txt.is_empty() && !st.eq_ignore_ascii_case("removed"), || {
                plan_steps.push((st.to_string(), txt.to_string()));
            });
        } });

    let journal_incremental = val
        .get("journalIncremental")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let journal_latest_seq = val
        .get("journalLatestSeq")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let journal_max_entry_seq = val
        .get("journal")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().filter_map(|e| e.get("seq").and_then(Value::as_u64)).max())
        .unwrap_or(0);
    let next_journal_seq = journal_latest_seq.max(journal_max_entry_seq);
    when(next_journal_seq > 0, || {
        let prev_seq = store
            .task_journal_latest_seq
            .get(task_id)
            .copied()
            .unwrap_or(0);
        store
            .task_journal_latest_seq
            .insert(task_id.to_string(), prev_seq.max(next_journal_seq));
    });
    let prev_detail_for_inc = journal_incremental
        .then(|| store.task_details.get(task_id).cloned())
        .flatten();
    let mut journal_traces = Vec::new();
    let mut journal_events = Vec::new();
    let mut live_steps: Vec<LiveJournalStep> = Vec::new();
    let mut step_call_ids: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut latest_model_text = String::new();
    let mut latest_reasoning = String::new();
    let mut live_prose_acc = String::new();
    let mut live_thinking_acc = String::new();
    let mut last_turn_speed_label = String::new();
    let mut prev_headline_fallback: Option<String> = None;
    let mut step_id_offset = 0usize;
    on_some(prev_detail_for_inc.as_ref(), |prev| {
        journal_traces = prev.journal_traces.clone();
        journal_events = prev.journal_events.clone();
        live_steps = prev.live_steps.clone();
        live_prose_acc = prev.live_prose.clone();
        live_thinking_acc = prev.live_thinking.clone();
        step_id_offset = live_steps.len();
        prev_headline_fallback = (!prev.latest_headline.trim().is_empty())
            .then(|| prev.latest_headline.clone());
        when(output_markdown.trim().is_empty() && !prev.output_markdown.trim().is_empty(), || {
            output_markdown = prev.output_markdown.clone();
        });
        when(error_text.is_none(), || {
            error_text = prev.error_text.clone();
        });
        when(recovery_class.is_none(), || {
            recovery_class = prev.recovery_class.clone();
        });
    });
    on_some(val.get("journal").and_then(Value::as_array), |jarr| { for (raw_idx, entry) in jarr.iter().enumerate() {
            let idx = step_id_offset + raw_idx;
            let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
            let ts = entry.get("ts").and_then(Value::as_str).unwrap_or("");
            let data = entry.get("data").unwrap_or(entry);
            let turn_out_toks = data
                .get("usage")
                .and_then(|u| u.get("outputTokens").or_else(|| u.get("output_tokens")))
                .or_else(|| data.get("outputTokens").or_else(|| data.get("output_tokens")))
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let turn_dur_ms = data
                .get("modelTiming")
                .and_then(|mt| mt.get("durationMs").or_else(|| mt.get("duration_ms")))
                .or_else(|| data.get("latencyMs").or_else(|| data.get("durationMs")))
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            when(turn_out_toks > 0 && turn_dur_ms > 0, || {
                let tps = (turn_out_toks as f64) * 1000.0 / (turn_dur_ms as f64);
                let lbl = crate::store::format_token_speed_label(tps);
                when(!lbl.is_empty(), || {
                    last_turn_speed_label = lbl;
                });
            });
            let is_tool_call = kind == "tool.call";
            let is_tool_result = kind == "tool.result";
            let is_model_text = kind == "model.text";
            let is_model_reasoning = kind == "model.reasoning";
            let is_checkpoint = kind == "checkpoint";
            let is_task_input = kind == "task.input";
            let transient_rule = crate::ops::resolve_live_journal_transient_step(kind);
            when(
                transient_rule
                    .is_some_and(|r| r.action != crate::ops::LiveJournalStepAction::Keep),
                || {
                    live_steps.retain(|s| s.status != "transient_error");
                },
            );
            when(
                transient_rule.is_some_and(|r| {
                    r.action == crate::ops::LiveJournalStepAction::ClearTransientError
                }),
                || {
                    latest_journal_error = None;
                    latest_journal_recovery_class = None;
                    live_steps.retain(|s| {
                        !(s.status == "fail"
                            && (s.kind == "task.failed" || s.kind == "task.error"))
                    });
                },
            );
            let is_status_step =
                transient_rule.is_some_and(|r| !r.status_step_status.is_empty());
            let is_other_task = kind.starts_with("task.")
                && !is_task_input
                && !is_status_step;
            when(is_tool_call, || {
                let tool = str_or(data, "name", "tool").unwrap_or("tool");
                let empty_args = Value::Null;
                let args_val = data.get("arguments").unwrap_or(&empty_args);
                let is_user_reply_tool = tool == "user.reply";
                let is_ask_user_tool = tool == "ask.user" || tool == "ask_user";
                when(is_user_reply_tool, || {
                    on_some(
                        str_or(args_val, "message", "text")
                            .or_else(|| str_or(data, "message", "text")),
                        |msg| {
                            latest_model_text = msg.to_string();
                            append_live_markdown_block(&mut live_prose_acc, msg);
                        },
                    );
                });
                when(!is_user_reply_tool && is_ask_user_tool, || {
                    let q_raw = str_or(args_val, "question", "prompt")
                        .or_else(|| str_or(data, "question", "prompt"))
                        .unwrap_or("向用户确认");
                    let mode = str_or(args_val, "mode", "kind")
                        .or_else(|| str_or(data, "mode", "kind"))
                        .unwrap_or("");
                    let heading = ask_user_heading(mode);
                    let short_title = str_or(args_val, "title", "summary")
                        .or_else(|| str_or(data, "title", "summary"))
                        .map(str::to_string)
                        .unwrap_or_else(|| first_line_text(q_raw, 48));
                    let options = ask_option_labels(args_val);
                    let extra = ask_user_extra_detail(args_val);
                    let detail_str = mux2_lazy(
                        extra.is_empty(),
                        || q_raw.to_string(),
                        || format!("{q_raw}\n\n{extra}"),
                    );
                    journal_traces.push(ToolTraceItem {
                        tool_name: heading.to_string(),
                        target_summary: short_title.clone(),
                        dot: DotSemantic::Normal,
                        status_text: "调用".to_string(),
                    });
                    let call_id = str_or(data, "callId", "id").unwrap_or("");
                    let step_id = format!("step-{idx}");
                    when(!call_id.is_empty(), || {
                        step_call_ids.insert(step_id.clone(), call_id.to_string());
                    });
                    live_steps.push(LiveJournalStep {
                        id: step_id,
                        kind: "ask_user".to_string(),
                        icon_kind: "message".to_string(),
                        title: format!("{heading} · {short_title}").chars().take(100).collect(),
                        detail: detail_str.chars().take(1200).collect(),
                        status: "running".to_string(),
                        ts: short_ts(ts).to_string(),
                        ask: Some(LiveAskUser {
                            question: q_raw.to_string(),
                            options,
                            mode: mode.to_string(),
                            answer: None,
                        }),
                        token_speed_label: String::new(),
                    });
                });
                when(!is_user_reply_tool && !is_ask_user_tool, || {
                    let arg_command = str_or(args_val, "command", "cmd");
                    let arg_path = str_or(args_val, "path", "file_path");
                    let arg_query = str_or(args_val, "query", "pattern").or_else(|| str_or(args_val, "url", "url"));
                    let arg_summary = str_or(args_val, "summary", "description").or_else(|| str_or(args_val, "prompt", "prompt"));
                    let arg_display = args_val
                        .get("shellTool")
                        .and_then(|st| str_or(st, "displayCommand", "displayName").or_else(|| str_or(st, "argsPreview", "argsPreview")));
                    let target = arg_display
                        .or(arg_command)
                        .or(arg_summary)
                        .or(arg_path)
                        .or(arg_query)
                        .or_else(|| str_or(data, "summary", "command"))
                        .or_else(|| str_or(data, "path", "query"))
                        .unwrap_or("执行工具调用");
                    let short_target = compact_tool_target(tool, target);
                    let detail_str = arg_command
                        .or(arg_path)
                        .or(arg_query)
                        .or(arg_summary)
                        .or(arg_display)
                        .or_else(|| str_or(data, "command", "path"))
                        .or_else(|| str_or(data, "summary", "query"))
                        .map(str::to_string)
                        .unwrap_or_else(|| target.to_string());
                    let is_shell = tool.contains("shell")
                        || tool.contains("exec")
                        || tool.contains("cmd");
                    let is_read = tool.contains("read");
                    let is_edit = tool.contains("edit") || tool.contains("write");
                    let is_search = tool.contains("search")
                        || tool.contains("grep")
                        || tool.contains("glob");
                    let tool_label = mux_opt_lazy(
                        ha_config::tool_display_row(tool).map(|row| row.label),
                        |label| label.to_string(),
                        || {
                            mux2_lazy(
                                is_shell,
                                || "执行命令".to_string(),
                                || {
                                    mux2_lazy(
                                        is_read,
                                        || "读取文件".to_string(),
                                        || {
                                            mux2_lazy(
                                                is_edit,
                                                || "修改文件".to_string(),
                                                || {
                                                    mux2_lazy(
                                                        tool.contains("swarm"),
                                                        || "编排任务".to_string(),
                                                        || {
                                                            mux2_lazy(
                                                                tool.contains("bug"),
                                                                || "查询缺陷".to_string(),
                                                                || {
                                                                    mux2_lazy(
                                                                        tool.contains("ticket"),
                                                                        || "协作单".to_string(),
                                                                        || tool.to_string(),
                                                                    )
                                                                },
                                                            )
                                                        },
                                                    )
                                                },
                                            )
                                        },
                                    )
                                },
                            )
                        },
                    );
                    let icon_kind = mux2_lazy(
                        is_shell,
                        || "terminal",
                        || {
                            mux2_lazy(
                                is_read,
                                || "file-read",
                                || {
                                    mux2_lazy(
                                        is_edit,
                                        || "file-edit",
                                        || mux2_lazy(is_search, || "search", || "tool"),
                                    )
                                },
                            )
                        },
                    );
                    journal_traces.push(ToolTraceItem {
                        tool_name: tool.to_string(),
                        target_summary: short_target.clone(),
                        dot: DotSemantic::Normal,
                        status_text: "调用".to_string(),
                    });
                    let call_id = str_or(data, "callId", "id").unwrap_or("");
                    let step_id = format!("step-{idx}");
                    when(!call_id.is_empty(), || {
                        step_call_ids.insert(step_id.clone(), call_id.to_string());
                    });
                    live_steps.push(LiveJournalStep {
                        id: step_id,
                        kind: "tool".to_string(),
                        icon_kind: icon_kind.to_string(),
                        title: mux2_lazy(
                            short_target.is_empty() || short_target == "执行工具调用",
                            || tool_label.to_string(),
                            || format!("{tool_label} · {short_target}"),
                        ),
                        detail: detail_str.chars().take(600).collect(),
                        status: "running".to_string(),
                        ts: short_ts(ts).to_string(),
                        ask: None,
                        token_speed_label: last_turn_speed_label.clone(),
                    });
                });
            });
            when(is_tool_result, || {
                let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let result_tool = str_or(data, "name", "tool").unwrap_or("");
                let is_ask_result = result_tool == "ask.user" || result_tool == "ask_user";
                let result_call_id = str_or(data, "callId", "id").unwrap_or("");
                when(is_ask_result, || {
                    on_some(journal_traces.last_mut(), |last| {
                        last.dot = mux2_lazy(ok, || DotSemantic::Normal, || DotSemantic::Abnormal);
                        last.status_text = mux2_lazy(ok, || "等待回复", || "未通过").to_string();
                    });
                    let ask_idx = live_steps
                        .iter()
                        .rposition(|s| {
                            s.kind == "ask_user"
                                && s.status == "running"
                                && !result_call_id.is_empty()
                                && step_call_ids.get(&s.id).map(String::as_str)
                                    == Some(result_call_id)
                        })
                        .or_else(|| {
                            live_steps
                                .iter()
                                .rposition(|s| s.kind == "ask_user" && s.status == "running")
                        })
                        .or_else(|| live_steps.iter().rposition(|s| s.kind == "ask_user"));
                    on_some(ask_idx.and_then(|i| live_steps.get_mut(i)), |last_step| {
                        last_step.status = mux2_lazy(ok, || "waiting", || "fail").to_string();
                        on_some(str_or(data, "output", "error"), |out_preview| {
                            let snippet: String = out_preview.chars().take(1200).collect();
                            when(!snippet.is_empty(), || {
                                when(ok, || {
                                    on_some(serde_json::from_str::<Value>(&out_preview).ok(), |parsed| {
                                        on_some(str_or(&parsed, "question", "message"), |q| {
                                            let ask = last_step.ask.get_or_insert_with(LiveAskUser::default);
                                            ask.question = q.to_string();
                                            let opts = ask_option_labels(&parsed);
                                            when(!opts.is_empty(), || ask.options = opts.clone());
                                        });
                                    });
                                });
                                when(!ok, || {
                                    last_step.detail = snippet.clone();
                                });
                            });
                        });
                    });
                });
                when(!is_ask_result && result_tool != "user.reply", || {
                    on_some(journal_traces.last_mut(), |last| {
                        last.dot = mux2_lazy(
                            ok,
                            || DotSemantic::Normal,
                            || DotSemantic::Abnormal,
                        );
                        last.status_text = mux2_lazy(ok, || "完成", || "异常").to_string();
                    });
                    let tool_idx = live_steps
                        .iter()
                        .rposition(|s| {
                            s.kind == "tool"
                                && s.status == "running"
                                && !result_call_id.is_empty()
                                && step_call_ids.get(&s.id).map(String::as_str)
                                    == Some(result_call_id)
                        })
                        .or_else(|| {
                            live_steps
                                .iter()
                                .rposition(|s| s.kind == "tool" && s.status == "running")
                        })
                        .or_else(|| {
                            live_steps.iter().rposition(|s| {
                                s.kind == "tool"
                                    && !result_call_id.is_empty()
                                    && step_call_ids.get(&s.id).map(String::as_str)
                                        == Some(result_call_id)
                            })
                        })
                        .or_else(|| live_steps.iter().rposition(|s| s.kind == "tool"));
                    on_some(tool_idx.and_then(|i| live_steps.get_mut(i)), |last_step| {
                        last_step.status = mux2_lazy(ok, || "ok", || "fail").to_string();
                        on_some(
                            str_or(data, "output", "error")
                                .or_else(|| str_or(data, "summary", "message")),
                            |out_preview| {
                                let snippet: String = out_preview.chars().take(420).collect();
                                when(!snippet.is_empty(), || {
                                    let next_detail = mux2_lazy(
                                        last_step.detail.is_empty(),
                                        || snippet.clone(),
                                        || format!("{}\n→ {snippet}", last_step.detail),
                                    );
                                    last_step.detail = next_detail;
                                });
                            },
                        );
                    });
                });
            });
            when(is_model_text, || {
                on_some(str_or(data, "text", "content"), |txt| {
                    latest_model_text = txt.to_string();
                    append_live_markdown_block(&mut live_prose_acc, txt);
                });
            });
            when(is_model_reasoning, || {
                on_some(str_or(data, "text", "summary"), |txt| {
                    append_live_markdown_block(&mut live_thinking_acc, txt);
                    let snippet: String = txt.chars().take(160).collect();
                    latest_reasoning = snippet.clone();
                    journal_events.push((format!("思考 · {}", short_ts(ts)), snippet.clone()));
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
                        ask: None,
                        token_speed_label: last_turn_speed_label.clone(),
                    });
                });
            });
            when(is_checkpoint, || {
                let sum = str_or(data, "summary", "checkpointId").unwrap_or("提交存档");
                journal_events.push((
                    format!("Checkpoint · {}", short_ts(ts)),
                    sum.chars().take(160).collect(),
                ));
            });
            when(is_task_input, || {
                let inp = str_or(data, "input", "directive").unwrap_or("输入指令");
                let src = str_or(data, "uiTagLabel", "source").unwrap_or("task.input");
                let raw_source = data.get("source").and_then(Value::as_str).unwrap_or("");
                let explicit_human = data
                    .get("isHumanOrigin")
                    .or_else(|| data.get("is_human_origin"))
                    .and_then(Value::as_bool);
                let is_human_origin = crate::ops::is_human_origin_task_input(explicit_human, raw_source);
                when(is_human_origin, || {
                    on_some(
                        live_steps.iter_mut().rev().find(|s| s.kind == "ask_user" && s.status == "waiting"),
                        |ask_step| {
                            ask_step.status = "ok".to_string();
                            let ask = ask_step.ask.get_or_insert_with(LiveAskUser::default);
                            ask.answer = Some(inp.chars().take(200).collect());
                        },
                    );
                });
                journal_events.push((
                    format!("{src} · {}", short_ts(ts)),
                    inp.chars().take(160).collect(),
                ));
            });
            when(is_status_step, || {
                on_some(transient_rule, |rule| {
                    let fallback_note = rule.fallback_note;
                    let step_status = rule.status_step_status;
                    let icon_kind = mux2_lazy(
                        rule.action == crate::ops::LiveJournalStepAction::SetTransientError
                            || rule.action
                                == crate::ops::LiveJournalStepAction::RecordTerminalFailure,
                        || "error",
                        || "status",
                    );
                    let note = str_or(data, "reason", "error")
                        .or_else(|| str_or(data, "question", "message"))
                        .unwrap_or(fallback_note);
                    let is_terminal_failure =
                        rule.action == crate::ops::LiveJournalStepAction::RecordTerminalFailure;
                    when(is_terminal_failure, || {
                        let err_msg = str_or(data, "error", "message")
                            .or_else(|| str_or(data, "reason", "summary"))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(fallback_note);
                        latest_journal_error = Some(err_msg.to_string());
                        on_some(
                            str_or(data, "recoveryClass", "recovery_class")
                                .map(str::trim)
                                .filter(|s| !s.is_empty()),
                            |rc| {
                                latest_journal_recovery_class = Some(rc.to_string());
                            },
                        );
                    });
                    let is_ask_waiting = kind == "task.waiting"
                        && str_or(data, "question", "message").is_some();
                    when(is_ask_waiting, || {
                        let opts = ask_option_labels(data);
                        let mode = mux2_lazy(
                            note.trim_start().starts_with("[需求规格"),
                            || "spec_confirm",
                            || "",
                        );
                        let heading = ask_user_heading(mode);
                        let merged = live_steps
                            .iter_mut()
                            .rev()
                            .find(|s| s.kind == "ask_user")
                            .map(|last| {
                                crate::ops::task_fsm_gate_op::set_ui_optimistic_status(&mut last.status, "waiting");
                                last.title = format!("{heading} · {}", first_line_text(note, 60));
                                last.detail = note.chars().take(1200).collect();
                                let ask = last.ask.get_or_insert_with(LiveAskUser::default);
                                ask.question = note.to_string();
                                ask.mode = mode.to_string();
                                ask.options = opts.clone();
                                true
                            })
                            .unwrap_or(false);
                        when(!merged, || {
                            live_steps.push(LiveJournalStep {
                                id: format!("step-{idx}"),
                                kind: "ask_user".to_string(),
                                icon_kind: "message".to_string(),
                                title: format!("{heading} · {}", first_line_text(note, 60)),
                                detail: note.chars().take(1200).collect(),
                                status: "waiting".to_string(),
                                ts: short_ts(ts).to_string(),
                                ask: Some(LiveAskUser {
                                    question: note.to_string(),
                                    options: opts.clone(),
                                    mode: mode.to_string(),
                                    answer: None,
                                }),
                                token_speed_label: String::new(),
                            });
                        });
                        journal_events.push((
                            format!("等待用户确认 · {}", short_ts(ts)),
                            note.chars().take(160).collect(),
                        ));
                    });
                    when(!is_ask_waiting && !step_status.is_empty(), || {
                        live_steps.push(LiveJournalStep {
                            id: format!("step-{idx}"),
                            kind: kind.to_string(),
                            icon_kind: icon_kind.to_string(),
                            title: note.chars().take(80).collect(),
                            detail: note.chars().take(400).collect(),
                            status: step_status.to_string(),
                            ts: short_ts(ts).to_string(),
                            ask: None,
                            token_speed_label: String::new(),
                        });
                        journal_events.push((
                            format!("{kind} · {}", short_ts(ts)),
                            note.chars().take(160).collect(),
                        ));
                    });
                });
            });
            when(is_other_task, || {
                let note = str_or(data, "reason", "outcome")
                    .or_else(|| str_or(data, "question", "title"))
                    .unwrap_or(kind);
                journal_events.push((
                    format!("{kind} · {}", short_ts(ts)),
                    note.chars().take(160).collect(),
                ));
            });
        } });
    let live_prose = live_prose_acc;
    let live_thinking = live_thinking_acc;
    let stream_snapshot = store
        .task_live_reasoning_stream
        .get(task_id)
        .cloned()
        .unwrap_or_default();
    let stream_trim = stream_snapshot.trim();
    when(
        !stream_trim.is_empty() && live_thinking.contains(stream_trim),
        || {
            store.task_live_reasoning_stream.remove(task_id);
        },
    );
    when(output_markdown.trim().is_empty() && !latest_model_text.trim().is_empty(), || { output_markdown = latest_model_text.clone(); });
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
    when(!crate::ops::task_status_allows_transient_error(&status_label), || {
        live_steps.retain(|s| s.status != "transient_error");
    });
    let stage_closed = str_or(snap_val, "stage", "stage")
        .is_some_and(|s| s.eq_ignore_ascii_case("closed"));
    let status_lower = status_label.trim().to_ascii_lowercase();
    let is_terminal = stage_closed
        || status_lower == "succeeded"
        || status_lower == "failed"
        || status_lower == "stopped"
        || status_lower == "cancelled"
        || status_lower == "canceled";
    let task_succeeded = status_lower == "succeeded";
    let settled_tool_status = mux2_lazy(task_succeeded, || "ok", || "fail");
    let settled_plan_status = mux2_lazy(task_succeeded, || "done", || "skipped");
    when(is_terminal, || {
        live_steps
            .iter_mut()
            .filter(|s| s.status == "running")
            .for_each(|s| {
                s.status = settled_tool_status.to_string();
            });
        plan_steps.iter_mut().for_each(|(st, _)| {
            let st_lower = st.trim().to_ascii_lowercase();
            let is_open = st_lower == "pending"
                || st_lower == "in_progress"
                || st_lower == "inprogress"
                || st_lower == "edited"
                || st_lower == "running";
            when(is_open, || {
                *st = settled_plan_status.to_string();
            });
        });
    });
    let active_running_title = live_steps
        .last()
        .filter(|s| s.status == "transient_error")
        .or_else(|| live_steps.iter().rev().find(|s| s.status == "running"))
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
        .or_else(|| {
            live_steps
                .iter()
                .rev()
                .find(|s| !s.title.trim().is_empty())
                .map(|s| s.title.chars().take(90).collect::<String>())
        })
        .or_else(|| prev_headline_fallback.clone())
        .unwrap_or_else(|| "继续处理任务中".to_string());
    let over = live_steps.len() > 30;
    let keep_from = live_steps.len().saturating_sub(30);
    let mut keep_steps = Vec::new();
    when(over, || {
        keep_steps = live_steps.split_off(keep_from);
    });
    when(!over, || {
        keep_steps = std::mem::take(&mut live_steps);
    });

    when(error_text.as_deref().is_none_or(|s| s.trim().is_empty()), || {
        error_text = latest_journal_error.clone();
    });
    when(recovery_class.as_deref().is_none_or(|s| s.trim().is_empty()), || {
        recovery_class = latest_journal_recovery_class.clone();
    });
    when(stale_snapshot, || {
        on_some(
            store
                .task_details
                .get(task_id)
                .map(|d| d.plan_steps.clone())
                .filter(|v| !v.is_empty()),
            |prev_steps| {
                plan_steps = prev_steps;
            },
        );
    });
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
            recovery_class,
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
            live_thinking,
            started_at,
            last_activity_at,
            semantic_stage,
            loading: false,
        },
    );
    when(store.active_drill_task_id.as_deref() == Some(task_id), || {
        store.sync_drill_task_scope(task_id);
    });
}

fn ask_user_heading(mode: &str) -> &'static str {
    mux2_lazy(mode == "spec_confirm", || "需求规格与开工确认", || "需要您拍板确认")
}

fn first_line_text(raw: &str, max_chars: usize) -> String {
    raw.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(raw)
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

fn ask_option_labels(val: &Value) -> Vec<String> {
    let mut out = Vec::new();
    on_some(val.get("options").and_then(Value::as_array), |opts| {
        for o in opts {
            on_some(
                o.get("label").and_then(Value::as_str).or_else(|| o.as_str()),
                |lbl| {
                    when(!lbl.trim().is_empty(), || out.push(lbl.trim().to_string()));
                },
            );
        }
    });
    out
}

fn ask_user_extra_detail(args_val: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (label, key) in [
        ("需求规格复述", "specSummary"),
        ("执行方案与关键决策", "executionPlan"),
        ("验收标准与边界", "acceptanceCriteria"),
    ] {
        on_some(str_or(args_val, key, key), |txt| {
            when(!txt.trim().is_empty(), || {
                parts.push(format!("{label}：{}", txt.trim()));
            });
        });
    }
    parts.join("\n\n")
}

fn append_live_markdown_block(acc: &mut String, raw: &str) {
    let block = raw.trim();
    when(!block.is_empty(), || {
        let already_contains = acc.rsplit("\n\n").next().is_some_and(|tail| tail.trim() == block);
        when(!already_contains, || {
            when(!acc.trim().is_empty(), || acc.push_str("\n\n"));
            acc.push_str(block);
        });
    });
}

fn compact_path_token(raw: &str) -> String {
    let trimmed = raw.trim();
    let quote = trimmed
        .chars()
        .next()
        .filter(|c| *c == '"' || *c == '\'')
        .or_else(|| {
            trimmed
                .chars()
                .last()
                .filter(|c| *c == '"' || *c == '\'')
        });
    let quoted = quote.filter(|q| {
        trimmed.len() >= 2 && trimmed.starts_with(*q) && trimmed.ends_with(*q)
    });
    let (prefix, core, suffix) = quoted
        .map(|q| {
            let inner = &trimmed[1..trimmed.len() - 1];
            let p: String = q.to_string();
            (p.clone(), inner.to_string(), p)
        })
        .unwrap_or_else(|| (String::new(), trimmed.to_string(), String::new()));
    let passthrough = core.starts_with("http://")
        || core.starts_with("https://")
        || !(core.contains('/') || core.contains('\\'));
    mux2_lazy(
        passthrough,
        || raw.to_string(),
        || {
            let mut parts = core.rsplitn(2, ':');
            let tail = parts.next().unwrap_or("");
            let head = parts.next();
            let looks_line = !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit());
            let (path, line_suffix) = head
                .filter(|h| looks_line && (h.contains('/') || h.contains('\\')))
                .map(|h| (h.to_string(), format!(":{tail}")))
                .unwrap_or_else(|| (core.clone(), String::new()));
            let seg = path
                .trim_end_matches(|c| c == '/' || c == '\\')
                .rsplit(|c| c == '/' || c == '\\')
                .find(|s| !s.is_empty())
                .unwrap_or(path.as_str());
            let seg = seg.strip_suffix(".app").unwrap_or(seg);
            format!("{prefix}{seg}{line_suffix}{suffix}")
        },
    )
}

/// Turn raw tool targets (long absolute/relative paths, chained shell commands, app binary
/// paths) into the shortest meaningful label for the live step feed.
pub(crate) fn compact_tool_target(tool: &str, target: &str) -> String {
    let raw = target.trim();
    let has_shell_ops = raw.contains("&&") || raw.contains(';') || raw.contains('|');
    let is_exec_tool = tool.contains("shell") || tool.contains("exec") || tool.contains("cmd");
    let pathish = !has_shell_ops
        && (raw.contains('/') || raw.contains('\\'))
        && (!is_exec_tool || !raw.chars().any(char::is_whitespace) || raw.ends_with(".app"));
    mux2_lazy(
        pathish,
        || compact_path_token(raw),
        || {
            let segments: Vec<&str> = raw
                .split(|c: char| c == ';' || c == '|')
                .flat_map(|part| part.split("&&"))
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            let first_meaningful = segments
                .iter()
                .copied()
                .find(|seg| !seg.starts_with("cd ") && !seg.starts_with("pushd "))
                .or_else(|| segments.first().copied())
                .unwrap_or(raw);
            let words: Vec<String> = first_meaningful
                .split_whitespace()
                .map(|word| {
                    mux2_lazy(
                        word.contains('/') || word.contains('\\'),
                        || compact_path_token(word),
                        || word.to_string(),
                    )
                })
                .collect();
            let joined = words.join(" ");
            let clipped: String = joined.chars().take(72).collect();
            let suffix: String = joined.chars().skip(72).take(1).collect();
            mux2_lazy(
                suffix.is_empty(),
                || clipped.clone(),
                || format!("{clipped}…"),
            )
        },
    )
}

pub(crate) fn short_ts(raw: &str) -> &str {
    mux2_lazy(raw.len() >= 19, || &raw[11..19], || raw)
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
    let failed = val.get("ok").and_then(Value::as_bool) == Some(false);
    when(failed, || {
        let err = str_or(val, "error", "message").unwrap_or("文档读取失败");
        store.markdown_preview_title = raw_path.to_string();
        store.markdown_preview_content = format!("读取失败：{err}");
    });
    let Some(()) = (!failed).then_some(()) else { return; };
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
        on_some(o
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| o.as_str()), |lbl| { when(!lbl.trim().is_empty(), || { out.push(lbl.trim().to_string()); }); });
    }
    out
}

pub(crate) fn parse_session_summary_list(arr: &[Value]) -> Vec<crate::store::ChatSessionSummary> {
    wire_dto::parse_session_summary_list(arr)
}

pub(crate) fn hydrate_agent_sessions_map(store: &mut UiV2AppStore, val: &Value) {
    let by_agent = val.get("byAgent").and_then(Value::as_object);
    let has_by_agent = by_agent.is_some();
    on_some(by_agent, |by_agent| {
        for (ak, list_val) in by_agent {
            on_some(list_val.as_array(), |arr| {
                store
                    .sessions_by_agent
                    .insert(ak.clone(), parse_session_summary_list(arr));
            });
        }
    });
    when(has_by_agent, || {
        store.sync_session_completion_watermarks();
    });
    let Some(()) = (!has_by_agent).then_some(()) else { return; };
    on_some(
        str_or(val, "agentKey", "agent_key")
            .zip(val.get("sessions").and_then(Value::as_array)),
        |(ak, arr)| {
            store
                .sessions_by_agent
                .insert(ak.to_string(), parse_session_summary_list(arr));
            store.sync_session_completion_watermarks();
        },
    );
}

pub(crate) fn hydrate_chat_send_ack(store: &mut UiV2AppStore, val: &Value) {
    let needs_ingress_confirm = val
        .get("requiresIngressTransferConfirmation")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    when(needs_ingress_confirm, || {
        let saved_prompt = store.pending_submission.take().map(|p| p.text);
        let ak = str_or(val, "agentKey", "agent_key")
            .unwrap_or(&store.active_agent_key)
            .to_string();
        store.pending_ingress_transfer = Some(crate::store::PendingIngressTransfer {
            agent_key: ak,
            target_session_id: str_or(val, "targetSessionId", "sessionId")
                .unwrap_or(&store.active_session_id)
                .to_string(),
            target_title: str_or(val, "targetTitle", "target_title")
                .unwrap_or("历史会话")
                .to_string(),
            current_ingress_session_id: str_or(val, "currentIngressSessionId", "current_ingress_session_id")
                .unwrap_or("main")
                .to_string(),
            current_ingress_title: str_or(val, "currentIngressTitle", "current_ingress_title")
                .unwrap_or("当前活跃会话")
                .to_string(),
            pending_prompt: saved_prompt,
        });
    });
    let Some(()) = (!needs_ingress_confirm).then_some(()) else { return; };
    let returned_sid = val
        .get("decision")
        .and_then(|d| str_or(d, "sessionId", "session_id"))
        .or_else(|| str_or(val, "sessionId", "session_id"))
        .map(str::to_string);
    on_some(returned_sid, |sid| {
        let norm_sid = ha_types::normalize_session_id(Some(&sid));
        when(norm_sid != store.active_session_id, || {
            store.active_session_id = norm_sid.clone();
            let ak = store.active_agent_key.clone();
            when(!store.is_ceo_agent_key(&ak), || {
                store.active_session_by_agent.insert(ak, norm_sid);
            });
        });
    });
    let mut ack_tid: Option<String> = None;
    on_some(val.get("task"), |t| { on_some(extract_task_live_telemetry(t), |(tid, tele)| { merge_task_live_telemetry(store, tid, tele); });
        on_some(project_task_snapshot_value(t), |snap| { ack_tid = Some(snap.task_id.clone());
            store.live_tasks_hydrated = true;
            let _merged = store.sse_store.upsert_task_snapshot(None, snap);
            recompute_project_task_counts(store); }); });
    let decision_kind = val
        .get("decision")
        .and_then(|d| d.get("kind"))
        .and_then(Value::as_str);
    on_some(val.get("queuedItem"), |qi| { let qid = str_or(qi, "id", "itemId").unwrap_or("queued").to_string();
        let qtext = str_or(qi, "text", "input").unwrap_or("").to_string();
        when(!qtext.is_empty() && !store.queued_prompt_items.iter().any(|it| it.id == qid), || { store.queued_prompt_items.push(QueuedPromptEntry {
                id: qid,
                text: qtext.clone(),
            });
            store.queued_prompts.push(qtext); }); });
    when(ack_tid.is_some()
        || val.get("queuedItem").is_some()
        || decision_kind.is_some_and(crate::wire_tables::is_settled_chat_send_decision_kind), || { store.pending_submission = None; });
    when(store.live_sync_enabled, || {
        let snap_url = state_snapshot_url(store, 60);
        push_get_effect(store, "state_snapshot", &snap_url);
        on_some(ack_tid, |tid| {
            let url = live_task_journal_url(store, &tid);
            push_get_effect(store, &format!("live_journal:{tid}"), &url);
        });
        let ak = store.active_agent_key.clone();
        queue_session_hydration(store, &ak);
    });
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

fn parse_message_images(data: &Value) -> Vec<String> {
    let mut out = Vec::new();
    on_some(data.get("images").and_then(Value::as_array), |arr| {
        for item in arr {
            on_some(
                item.as_str()
                    .or_else(|| str_or(item, "path", "url"))
                    .or_else(|| str_or(item, "dataUrl", "src"))
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                |p| out.push(p.to_string()),
            );
        }
    });
    out
}

pub(crate) fn hydrate_chat_history(
    store: &mut UiV2AppStore,
    agent_key: &str,
    val: &Value,
    prepend_older: bool,
) {
    on_some(val.get("contextBudget"), |cb| { apply_context_budget_value(store, cb); });
    let resolved_sid = str_or(val, "sessionId", "session_id")
        .map(|s| ha_types::normalize_session_id(Some(s)))
        .unwrap_or_else(|| {
            mux2_lazy(
                agent_key == store.active_agent_key,
                || ha_types::normalize_session_id(Some(&store.active_session_id)),
                || ha_types::DEFAULT_MAIN_SESSION_ID.to_string(),
            )
        });
    on_some(val.get("sessions").and_then(Value::as_array), |arr| {
        store
            .sessions_by_agent
            .insert(agent_key.to_string(), parse_session_summary_list(arr));
        store.sync_session_completion_watermarks();
    });
    when(agent_key == store.active_agent_key, || {
        let should_sync_sid = store.active_session_id.trim().is_empty()
            || store.active_session_id == resolved_sid;
        when(should_sync_sid, || {
            store.active_session_id = resolved_sid.clone();
            when(!store.is_ceo_agent_key(agent_key), || {
                store
                    .active_session_by_agent
                    .insert(agent_key.to_string(), resolved_sid.clone());
            });
        });
    });
    let slot_key = ha_types::effective_session_slot_key(agent_key, Some(&resolved_sid));

    let Some(msgs) = val.get("messages").and_then(Value::as_array) else {
        store.chat_loading_slots.remove(&slot_key);
        return;
    };
    store.chat_loading_slots.remove(&slot_key);
    store.chat_error_slots.remove(&slot_key);
    store.chat_loaded_slots.insert(slot_key.clone());
    let mut min_seq = u64::MAX;
    let mut max_seq = 0u64;
    let mut turns: Vec<ConversationTurnEntry> = Vec::new();
    for entry in msgs {
        let seq = entry.get("seq").and_then(Value::as_u64).unwrap_or(0);
        when(seq > 0 && seq < min_seq, || { min_seq = seq; });
        when(seq > max_seq, || { max_seq = seq; });
        let data = entry.get("data").unwrap_or(entry);
        let role = data.get("role").and_then(Value::as_str).unwrap_or("");
        let audience = data.get("audience").and_then(Value::as_str).unwrap_or("");
        let content = data
            .get("content")
            .or_else(|| data.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let is_conclusion_record = data
            .get("isTaskConclusion")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let Some(()) = (!is_internal_noise_message(content) || is_conclusion_record).then_some(()) else { continue; };
        let raw_ts = entry
            .get("ts")
            .or_else(|| entry.get("timestamp"))
            .or_else(|| data.get("ts"))
            .or_else(|| data.get("createdAt"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let ts_label = mux_opt_lazy(
            raw_ts.trim().split_once('T'),
            |(date_part, time_part)| {
                let hm = time_part.get(0..5).unwrap_or("");
                let md = date_part.get(5..10).unwrap_or("");
                mux2_lazy(
                    !md.is_empty() && !hm.is_empty(),
                    || format!("{md} {hm}"),
                    || hm.to_string(),
                )
            },
            String::new,
        );
        let msg_images = parse_message_images(data);
        let is_user_msg = role == "user" && (!content.is_empty() || !msg_images.is_empty());
        let is_assistant_msg = role == "assistant" || (role == "system" && audience == "human");
        when(is_user_msg, || {
            let tid = format!("live-seq-{seq}");
            when(!msg_images.is_empty(), || {
                store.turn_user_images.insert(tid.clone(), msg_images.clone());
            });
            turns.push(ConversationTurnEntry {
                turn_id: tid,
                seq: (seq > 0).then_some(seq),
                user_prompt: content.to_string(),
                timestamp_label: ts_label.clone(),
                tool_traces: Vec::new(),
                assistant_markdown: String::new(),
                deliverables: Vec::new(),
                pending_ask: None,
                conclusion_outcome: None,
                conclusion_title: String::new(),
                conclusion_summary: String::new(),
            });
        });
        when(is_assistant_msg, || {
            let mut deliverables = parse_entry_presentations(data);
            for img_path in &msg_images {
                let candidate = PresentItem::Image {
                    path_or_url: img_path.clone(),
                    caption: None,
                };
                when(!deliverables.contains(&candidate), || {
                    deliverables.push(candidate.clone());
                });
            }
            let Some(()) = (!(content.is_empty() && deliverables.is_empty()) || is_conclusion_record)
                .then_some(())
            else {
                return;
            };
            // Every assistant / human-audience system message is its own chronological stream
            // entry. Never fabricate a "user" bubble (e.g. "Agent 主动汇报") for consecutive
            // assistant progress reports; this matches V1 message-by-message timeline order.
            // Only real task-conclusion records (isTaskConclusion=true, written by task.close)
            // carry conclusion chrome; ordinary progress replies stay plain assistant prose.
            let conclusion_outcome = mux2_lazy(
                is_conclusion_record,
                || {
                    Some(
                        data.get("taskOutcome")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("succeeded")
                            .to_string(),
                    )
                },
                || None,
            );
            let conclusion_title = mux2_lazy(
                is_conclusion_record,
                || {
                    str_or(data, "taskTitle", "task_title")
                        .unwrap_or("")
                        .trim()
                        .to_string()
                },
                String::new,
            );
            let conclusion_summary = mux2_lazy(
                is_conclusion_record,
                || {
                    str_or(data, "conclusionSummary", "conclusion_summary")
                        .unwrap_or("")
                        .trim()
                        .to_string()
                },
                String::new,
            );
            turns.push(ConversationTurnEntry {
                turn_id: format!("live-seq-{seq}"),
                seq: (seq > 0).then_some(seq),
                user_prompt: String::new(),
                timestamp_label: ts_label.clone(),
                tool_traces: Vec::new(),
                assistant_markdown: content.to_string(),
                deliverables,
                pending_ask: None,
                conclusion_outcome,
                conclusion_title,
                conclusion_summary,
            });
        });
    }

    let is_incremental = !prepend_older
        && val
            .get("incremental")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let server_latest_seq = val.get("latestSeq").and_then(Value::as_u64).unwrap_or(0);
    let next_latest_seq = server_latest_seq.max(max_seq);
    when(next_latest_seq > 0, || {
        let prev_latest = store
            .chat_latest_seq
            .get(&slot_key)
            .copied()
            .unwrap_or(0);
        store
            .chat_latest_seq
            .insert(slot_key.clone(), prev_latest.max(next_latest_seq));
    });
    let server_has_more = val
        .get("hasMoreBefore")
        .and_then(Value::as_bool)
        .unwrap_or(min_seq != u64::MAX && min_seq > 1 && msgs.len() >= SESSION_INITIAL_TAIL_LIMIT);
    let prev_min = store
        .chat_oldest_seq
        .get(&slot_key)
        .copied()
        .unwrap_or(u64::MAX);
    let prev_has_more = store.chat_has_more.get(&slot_key).copied();
    let existing_slot = store.session_turns.get(&slot_key).cloned();

    let mut has_more = server_has_more;
    let mut combined = Vec::new();
    let incoming_turns = std::mem::take(&mut turns);

    when(prepend_older, || {
        combined.extend(incoming_turns.iter().cloned());
        on_some(existing_slot.as_ref(), |existing| {
            for et in existing {
                when(!combined.iter().any(|c| c.turn_id == et.turn_id), || {
                    combined.push(et.clone());
                });
            }
        });
        has_more = server_has_more && combined.len() < SESSION_MAX_MEMORY_TURNS;
        when(min_seq != u64::MAX, || {
            store
                .chat_oldest_seq
                .insert(slot_key.clone(), min_seq.min(prev_min));
        });
    });

    when(is_incremental, || {
        let incoming_has_user = incoming_turns
            .iter()
            .any(|nt| !nt.user_prompt.trim().is_empty());
        on_some(existing_slot.as_ref(), |existing| {
            for et in existing {
                let skip_optimistic =
                    incoming_has_user && et.turn_id.starts_with("turn-user-");
                when(!skip_optimistic, || {
                    combined.push(et.clone());
                });
            }
        });
        for nt in &incoming_turns {
            let existing_idx = combined.iter().position(|c| c.turn_id == nt.turn_id);
            on_some(existing_idx, |idx| {
                combined[idx] = nt.clone();
            });
            when(existing_idx.is_none(), || {
                combined.push(nt.clone());
            });
        }
        has_more = prev_has_more.unwrap_or(false);
    });

    when(!prepend_older && !is_incremental, || {
        let can_preserve_older = min_seq != u64::MAX
            && server_has_more
            && existing_slot.as_ref().is_some_and(|existing| {
                existing.iter().any(|t| t.seq.is_some_and(|s| s < min_seq))
            });
        when(can_preserve_older, || {
            on_some(existing_slot.as_ref(), |existing| {
                for et in existing {
                    when(et.seq.is_some_and(|s| s < min_seq), || {
                        combined.push(et.clone());
                    });
                }
            });
            for nt in &incoming_turns {
                when(!combined.iter().any(|c| c.turn_id == nt.turn_id), || {
                    combined.push(nt.clone());
                });
            }
            has_more = prev_has_more.unwrap_or(server_has_more);
            store
                .chat_oldest_seq
                .insert(slot_key.clone(), prev_min.min(min_seq));
        });
        when(!can_preserve_older, || {
            combined.extend(incoming_turns.iter().cloned());
            has_more = server_has_more;
            when(min_seq != u64::MAX, || {
                store.chat_oldest_seq.insert(slot_key.clone(), min_seq);
            });
        });
    });

    turns = combined;
    store.chat_has_more.insert(slot_key.clone(), has_more);

    on_some(val.get("tasks").and_then(Value::as_array), |tasks_arr| {
        let mut hydrated_snaps = Vec::new();
        for t in tasks_arr {
            on_some(project_task_snapshot_value(t), |snap| { store.live_tasks_hydrated = true;
                let waiting_q = snap.waiting_question.clone();
                let ask_opts = extract_ask_options_value(t);
                let tid = snap.task_id.clone();
                let title = snap.title.clone();
                let status = snap.status;
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
                hydrated_snaps.push((tid, title, status, waiting_q, ask_opts)); });
        }
        let target_pid = mux2_lazy(agent_key == store.ceo_agent_key || agent_key == "global:ceo", || { "global" }, || { ha_types::project_id_from_agent_key(agent_key) });
        for (tid, title, status, waiting_q, ask_opts) in hydrated_snaps {
            let Some(()) = (status == TaskStatus::Waiting).then_some(()) else { continue; };
            let belongs_and_human = store.sse_store.get_task(&tid).is_some_and(|s| {
                crate::ops::is_human_decision_required(s)
                    && store.task_belongs_to_session_lane(s, agent_key, target_pid)
            });
            let Some(()) = belongs_and_human.then_some(()) else { continue; };
            on_some(waiting_q, |q_text| {
                let card = AskUserCard {
                    question: q_text,
                    options: mux2_lazy(ask_opts.is_empty(), || vec!["确认继续".to_string()], || ask_opts),
                    resolved_choice: None,
                };
                let mut card_opt = Some(card);
                let has_last = !turns.is_empty();
                when(has_last, || {
                    on_some(turns.last_mut(), |last| {
                        last.turn_id = format!("task-{tid}");
                        last.pending_ask = card_opt.take();
                    });
                });
                when(!has_last, || {
                    turns.push(ConversationTurnEntry {
                        turn_id: format!("task-{tid}"),
                        seq: None,
                        user_prompt: title,
                        timestamp_label: String::new(),
                        tool_traces: Vec::new(),
                        assistant_markdown: String::new(),
                        deliverables: Vec::new(),
                        pending_ask: card_opt.take(),
                        conclusion_outcome: None,
                        conclusion_title: String::new(),
                        conclusion_summary: String::new(),
                    });
                });
            });
        }
        recompute_project_task_counts(store);
    });

    on_some(store.pending_submission.clone(), |pend| { when(pend.agent_key == agent_key, || { fn strip_img_prefix(s: &str) -> &str {
                mux_opt_lazy(s.strip_prefix("[附图 "), |rest| { rest.split_once("] ").map(|(_, tail)| tail).unwrap_or(s) }, || { s })
            }
            let pend_clean = strip_img_prefix(pend.text.trim()).trim();
            let matched_idx = turns.iter().rposition(|t| {
                let tc = strip_img_prefix(t.user_prompt.trim()).trim();
                !tc.is_empty() && tc == pend_clean
            });
            let matched_completed = matched_idx.is_some_and(|idx| {
                turns[idx + 1..]
                    .iter()
                    .any(|t| !t.assistant_markdown.trim().is_empty() || t.pending_ask.is_some())
            });
            when(matched_completed, || {
                store.pending_submission = None;
            });
            when(matched_idx.is_none(), || {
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
                        timestamp_label: "刚刚".to_string(),
                        tool_traces: vec![ToolTraceItem {
                            tool_name: "session.send".to_string(),
                            target_summary: agent_key.to_string(),
                            dot: DotSemantic::Normal,
                            status_text: "已发送".to_string(),
                        }],
                        assistant_markdown: String::new(),
                        deliverables: Vec::new(),
                        pending_ask: None,
                        conclusion_outcome: None,
                        conclusion_title: String::new(),
                        conclusion_summary: String::new(),
                    });
                turns.push(preserved);
            });
        }); });

    let prev_had_unanswered_user = store
        .session_turns
        .get(&slot_key)
        .and_then(|existing| existing.last())
        .is_some_and(|t| {
            t.turn_id.starts_with("turn-user-")
                && !t.user_prompt.trim().is_empty()
                && t.assistant_markdown.trim().is_empty()
                && t.conclusion_outcome.is_none()
        })
        || store
            .pending_submission
            .as_ref()
            .is_some_and(|p| p.agent_key == agent_key);
    let next_ends_answered = turns.last().is_some_and(|t| {
        !t.assistant_markdown.trim().is_empty() || t.conclusion_outcome.is_some()
    });
    when(prev_had_unanswered_user && next_ends_answered, || {
        when(
            store
                .pending_submission
                .as_ref()
                .is_some_and(|p| p.agent_key == agent_key),
            || {
                store.pending_submission = None;
            },
        );
        when(store.live_sync_enabled, || {
            let snap_url = state_snapshot_url(store, 60);
            push_get_effect(store, "state_snapshot", &snap_url);
            queue_active_session_live_journal(store);
        });
        when(!store.scroll_anchor.reading_locked, || {
            let _decision = store.scroll_anchor.jump_to_bottom();
        });
    });

    store
        .session_turns
        .insert(slot_key, turns.clone());
    when(ha_types::is_main_session_id(&resolved_sid), || {
        let is_ceo_agent = agent_key == store.ceo_agent_key || agent_key == "global:ceo";
        when(is_ceo_agent, || {
            store.ceo_turns = turns.clone();
        });
        when(!is_ceo_agent, || {
            on_some(agent_key.split_once(':'), |(proj_id, role_part)| {
                when(role_part == "explicit", || {
                    store.project_turns.insert(proj_id.to_string(), turns.clone());
                });
            });
        });
    });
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
        when(kind == "markdown_file", || {
            on_some(item.get("path").and_then(Value::as_str), |p| {
                out.push(PresentItem::MarkdownFile {
                    path: p.to_string(),
                    label: label.clone(),
                });
            });
        });
        when(kind == "markdown", || {
            on_some(item.get("content").and_then(Value::as_str), |c| {
                out.push(PresentItem::Markdown {
                    title: label.clone(),
                    content: c.to_string(),
                });
            });
        });
        when(kind == "html_file", || {
            on_some(item.get("path").and_then(Value::as_str), |p| {
                out.push(PresentItem::HtmlFile {
                    path: p.to_string(),
                    label: label.clone(),
                });
            });
        });
        when(kind == "html", || {
            on_some(
                item.get("html").or_else(|| item.get("content")).and_then(Value::as_str),
                |h| {
                    out.push(PresentItem::Html {
                        title: label.clone(),
                        html_snippet: h.to_string(),
                    });
                },
            );
        });
        when(kind == "image", || {
            on_some(
                item.get("path").or_else(|| item.get("url")).and_then(Value::as_str),
                |p| {
                    out.push(PresentItem::Image {
                        path_or_url: p.to_string(),
                        caption: label.clone(),
                    });
                },
            );
        });
        when(kind == "mermaid", || {
            on_some(
                item.get("code").or_else(|| item.get("content")).and_then(Value::as_str),
                |code| {
                    out.push(PresentItem::Mermaid {
                        title: label.clone(),
                        code: code.to_string(),
                    });
                },
            );
        });
        when(kind == "file", || {
            on_some(item.get("path").and_then(Value::as_str), |p| {
                out.push(PresentItem::File {
                    path: p.to_string(),
                    label: label.clone(),
                });
            });
        });
        when(kind == "link", || {
            on_some(item.get("url").and_then(Value::as_str), |u| {
                out.push(PresentItem::Link {
                    url: u.to_string(),
                    label: label.clone(),
                });
            });
        });
    }
    out
}


#[cfg(test)]
mod compact_tool_target_tests {
    use super::compact_tool_target;

    #[test]
    fn shortens_file_paths_and_app_binaries_to_last_segment() {
        assert_eq!(
            compact_tool_target("read_file", "/Volumes/a/b/crates/ha-ui/src/chips/store.rs"),
            "store.rs"
        );
        assert_eq!(
            compact_tool_target("read_file", "/Volumes/a/b/crates/ha-ui/src/chips/store.rs:42"),
            "store.rs:42"
        );
        assert_eq!(
            compact_tool_target("exec_command", "/Applications/Google Chrome.app"),
            "Google Chrome"
        );
        assert_eq!(
            compact_tool_target("exec_command", "/Users/me/Applications/HumanAgent.app/Contents/MacOS/humanagent-rs serve --port 10086"),
            "humanagent-rs serve --port 10086"
        );
    }

    #[test]
    fn strips_cd_prefix_and_compacts_command_paths() {
        assert_eq!(
            compact_tool_target(
                "exec_command",
                "cd /Volumes/extension/playground/proj && grep -n foo scripts/native/film.rs | sed -n 1,60p"
            ),
            "grep -n foo film.rs"
        );
        assert_eq!(
            compact_tool_target("exec_command", "node scripts/sync-client-wasm-ui.mjs --write-manifest"),
            "node sync-client-wasm-ui.mjs --write-manifest"
        );
        assert_eq!(compact_tool_target("exec_command", "cargo test"), "cargo test");
        assert_eq!(
            compact_tool_target("exec_command", "/Users/me/.local/bin/humanagent-rs daemon stage --ui-root /Volumes/a/b/docs/ui"),
            "humanagent-rs daemon stage --ui-root ui"
        );
    }
}
