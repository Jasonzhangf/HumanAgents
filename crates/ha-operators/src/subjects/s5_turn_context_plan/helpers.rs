use super::*;


// ---------------------------------------------------------------------------
// 3. Pure Helpers (Legacy Mail Wake, Input Source, Journal Cursors, AGY Formatting)
// ---------------------------------------------------------------------------

pub fn context_retry_error(code: &str, message: impl Into<String>) -> RetryError {
    RetryError {
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

pub fn lookup_rotation_reason_label(reason: RotationReason) -> &'static str {
    appsdk_table_engine::find_rule(ROTATION_REASON_LABEL_TABLE, |r| r.reason == reason).expect("unique table rule")
        .map(|r| r.process_label_zh)
        .unwrap_or("上下文达到阈值自动压成 Checkpoint")
}

pub fn resolve_agy_role_readonly_pure(
    holder: &str,
    subagent_role: Option<SubagentRole>,
    is_design_member: bool,
    has_write_scope: bool,
) -> bool {
    let profile = resolve_role_profile_id(
        ConsoleAgentRole::from_agent_key(holder),
        subagent_role,
        is_design_member,
        has_write_scope,
    );
    let exec_scope = lookup_role_scope_and_tool(profile).execution_scope;
    appsdk_table_engine::find_rule(AGY_EXECUTION_SCOPE_READONLY_TABLE, |r| r.scope == exec_scope).expect("unique table rule")
        .map(|r| r.is_readonly)
        .unwrap_or(false)
}

/// Decodes base64 AGY image attachments in memory, returning `(file_name, raw_bytes, formatted_note)`
/// per attachment without touching the filesystem.
pub fn decode_agy_image_attachments_pure(
    dir_display: &str,
    msg_idx: usize,
    images: &[ha_types::ImageAttachment],
) -> Result<Vec<(String, Vec<u8>, String)>, RetryError> {
    let mut out = Vec::with_capacity(images.len());
    for (img_idx, img) in images.iter().enumerate() {
        let (ext, b64) = crate::subjects::s5_turn_verification::parse_agy_image_attachment(
            &img.mime_type,
            &img.data_url,
        )
        .map_err(|err| context_retry_error("context.agy_images", err))?;
        let bytes = ha_types::base64_decode(b64).map_err(|err| {
            context_retry_error("context.agy_images", format!("图片附件 base64 解码失败：{err}"))
        })?;
        let file_name = format!("msg-{msg_idx}-img-{img_idx}.{ext}");
        let full_display = format!("{}/{file_name}", dir_display.trim_end_matches('/'));
        let line = format_agy_staged_image_line_pure(&full_display, &img.mime_type, img.name.as_deref());
        out.append(&mut vec![(file_name, bytes, line)]);
    }
    Ok(out)
}

/// Builds the `task.failed` journal payload for context preparation failures.
pub fn build_context_failure_event_pure(reason: &RetryError) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("code".into(), json!(reason.code)),
        ("message".into(), json!(reason.message)),
        ("retryable".into(), json!(reason.retryable)),
    ])
}

pub fn format_agy_staged_image_line_pure(
    path_display: &str,
    mime_type: &str,
    raw_name: Option<&str>,
) -> String {
    let name_part = raw_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!(", {n}"))
        .unwrap_or_default();
    format!(
        "[用户附带图片：{path_display} ({mime_type}{name_part})，请使用工具读取该图片文件查看内容]"
    )
}

pub fn build_fold_commit_receipt_pure(
    snap: &TaskSnapshot,
    history_boundary: usize,
    has_handoff: bool,
    before: usize,
    after: usize,
    through: Option<&str>,
) -> FoldCommitReceipt {
    let effective_through = through.or_else(|| {
        history_boundary
            .checked_sub(1)
            .and_then(|idx| snap.checkpoints.get(idx))
            .map(|c| c.checkpoint_id.as_str())
    });
    let mut receipt = BTreeMap::from([
        ("estimatedTokensBefore".into(), json!(before)),
        ("estimatedTokensAfter".into(), json!(after)),
        ("hasHandoff".into(), json!(has_handoff)),
    ]);
    if let Some(id) = effective_through {
        receipt.insert("historyThroughId".into(), json!(id));
    }
    FoldCommitReceipt {
        event_kind: FOLD_EVENT,
        payload: receipt,
    }
}

pub fn task_input_spec(entry: &JournalEntry) -> Result<&'static TaskInputSourceSpec, KernelError> {
    let source = classify_board_delivery(
        entry.data.get("source").and_then(Value::as_str),
        entry.data.get("deliveryEventId").and_then(Value::as_str),
    )
    .map(|_| SWARM_BOARD_INPUT)
    .or_else(|| entry.data.get("source").and_then(Value::as_str));
    classify_task_input_source(
        source,
        entry.data.get("isSteer") == Some(&Value::Bool(true)),
        entry.data.get("isAnswer") == Some(&Value::Bool(true)),
    )
}

/// Only snapshots predating typed inbox progress contained these generated envelopes.
pub fn legacy_inbox_notice_pure(msg: &ModelMessage) -> bool {
    if msg.role != MessageRole::User
        || !msg.images.is_empty()
        || msg.tool_call_id.is_some()
        || !msg.tool_calls.is_empty()
    {
        return false;
    }
    let text = &msg.content;
    text.strip_prefix("<unread-inbox count=\"")
        .and_then(|s| s.split_once("\">\n- [来自 "))
        .is_some_and(|(count, body)| {
            count.parse::<usize>().is_ok() && body.ends_with("\n</unread-inbox>")
        })
        || (text.starts_with("<swarm-updates>\n## Swarm 异步回调与通知（共 ")
            && text.ends_with("\n</swarm-updates>"))
}

/// Fast zero-IO precheck returning `true` only when `journal_entries` contains at least one
/// candidate `comm_send` / `收到消息唤醒：` envelope that could match a legacy mail wake.
/// Lets runtime skip `comm_inbox_history` disk replay on normal modern turns.
pub fn journal_needs_legacy_mail_history(
    snap_directive: &str,
    recipient: &str,
    journal_entries: &[JournalEntry],
) -> bool {
    let looks_like_envelope = |text: &str, created: bool| -> bool {
        let trimmed = text.trim();
        let envelope = if !created && trimmed.starts_with("[复用") {
            let Some((_, inner)) = trimmed.split_once("]\n") else {
                return false;
            };
            inner
        } else {
            trimmed
        };
        envelope.starts_with("[来自 ") && envelope.contains("]\n")
    };
    let directive_is_envelope = looks_like_envelope(snap_directive, true);
    for entry in journal_entries {
        match entry.kind.as_str() {
            "task.created" if directive_is_envelope => {
                if entry.data.get("agentKey").and_then(Value::as_str) == Some(recipient)
                    && entry.data.get("creatorId").and_then(Value::as_str) != Some("user")
                    && entry
                        .data
                        .get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.starts_with("收到消息唤醒："))
                {
                    return true;
                }
            }
            "task.input" => {
                if entry.data.get("source").and_then(Value::as_str) == Some("comm_send")
                    && entry.data.get("isHumanOrigin") != Some(&Value::Bool(true))
                    && entry
                        .data
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| looks_like_envelope(text, false))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Old wakeups did not persist a mail ID. Require an exact reconstruction from a prior inbound message.
pub fn legacy_mail_wake_pure(
    entry: &JournalEntry,
    text: &str,
    recipient: &str,
    mail_history: &[JournalEntry],
) -> bool {
    let field = |key: &str| entry.data.get(key).and_then(Value::as_str);
    let created = entry.kind == "task.created";
    if created {
        if field("agentKey") != Some(recipient)
            || field("creatorId") == Some("user")
            || !field("title").is_some_and(|t| t.starts_with("收到消息唤醒："))
        {
            return false;
        }
    } else if entry.kind != "task.input"
        || field("source") != Some("comm_send")
        || entry.data.get("isHumanOrigin") == Some(&Value::Bool(true))
    {
        return false;
    }
    let envelope = if !created && text.starts_with("[复用") {
        let Some((_, inner)) = text.split_once("]\n") else {
            return false;
        };
        inner
    } else {
        text
    };
    if !envelope.starts_with("[来自 ") || !envelope.contains("]\n") {
        return false;
    }
    mail_history.iter().any(|mail| {
        let get = |key: &str| mail.data.get(key).and_then(Value::as_str);
        if mail.kind != "comm.message" || get("to") != Some(recipient) || mail.ts > entry.ts {
            return false;
        }
        let (Some(from), Some(subject), Some(body)) = (get("from"), get("subject"), get("body"))
        else {
            return false;
        };
        if envelope != format!("[来自 {from} · {subject}]\n{body}").trim() {
            return false;
        }
        let title = format!("收到消息唤醒：{subject}");
        if created {
            field("title") == Some(title.as_str())
        } else {
            text == envelope
                || ["复用唯一显式主 Session", "复用/唤醒隐式 Session"]
                    .iter()
                    .any(|tag| text == format!("[{tag} · {title}]\n{envelope}"))
        }
    })
}

/// Collects child task IDs referenced by `provider.escalation` journal entries so runtime can
/// resolve their live failure states before running the pure tail projection chip.
pub fn collect_provider_escalation_child_ids(journal_entries: &[JournalEntry]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in journal_entries {
        if input_source(&entry.kind) == Some(InputSource::Provider) {
            if let Some(cid) = entry
                .data
                .get("childTaskId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if seen.insert(cid.to_string()) {
                    out.push(cid.to_string());
                }
            }
        }
    }
    out
}

/// Pure cursor computation clamping `seen_journal_len` at the first unconsumed inbound event
/// at or after `consumed_journal_len`.
pub fn compute_next_seen_journal_len_pure(
    entries: &[JournalEntry],
    consumed_journal_len: usize,
) -> usize {
    let start = consumed_journal_len.min(entries.len());
    entries[start..]
        .iter()
        .position(|e| input_source(&e.kind).is_some())
        .map(|rel| start + rel)
        .unwrap_or(entries.len())
}

/// Pure check returning `true` iff an external inbound event arrived after the latest
/// `task.started` entry and has not been presented in a confirmed model step.
pub fn has_unconsumed_midturn_input_pure(entries: &[JournalEntry], immediate_only: bool) -> bool {
    let last_started_seq = entries
        .iter()
        .rev()
        .find(|e| e.kind == "task.started")
        .map(|e| e.seq)
        .unwrap_or(0);
    let presented_live = committed_input_seq(entries);
    let presented_notice = committed_notice_seq(entries);
    entries.iter().any(|e| match input_source(&e.kind) {
        None => false,
        Some(InputSource::Input) => match task_input_spec(e) {
            Ok(spec) => {
                let unconsumed = if spec.live_delivery {
                    e.seq > presented_live
                } else if spec.is_human_origin {
                    e.seq > last_started_seq
                } else {
                    e.seq > last_started_seq && e.seq > presented_notice
                };
                unconsumed && (!immediate_only || !spec.coalesce_notification)
            }
            Err(_) => e.seq > last_started_seq,
        },
        Some(InputSource::Wake) => e.seq > last_started_seq && e.seq > presented_notice,
        Some(InputSource::Provider) => e.seq > last_started_seq,
    })
}

/// Pure live swarm-input appender enforcing `Stage::Live` token budget and board delivery dedupe.
pub fn append_preloaded_swarm_inputs_pure(
    task_id: &str,
    entries: &[PreloadedSwarmInputEntry],
    tail_last_seq: Option<u64>,
    layout: &mut TurnLayout,
    messages: &mut Vec<ModelMessage>,
    budget: &Budget,
    prompt: Option<&ModelMessage>,
) -> Result<usize, KernelError> {
    let mut used = None;
    let mut leading = None;
    for entry in entries {
        if entry.seq <= layout.inbox.task_input_seq {
            continue;
        }
        let resolved_items: Vec<(Option<(String, u64)>, String)> = match &entry.payload {
            PreloadedSwarmPayload::PlainText(text) => vec![(None, text.clone())],
            PreloadedSwarmPayload::BoardSingle {
                recipient,
                root,
                seq,
                content,
            } => {
                evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                    task_id: task_id.to_string(),
                    delivery_task_id: recipient.clone(),
                    batch_reaches_through: true,
                    through_already_seen: false,
                })
                .map_err(KernelError::Invalid)?;
                vec![(Some((root.clone(), *seq)), content.clone())]
            }
            PreloadedSwarmPayload::BoardBatch {
                recipient,
                root_id,
                through,
                batch_reaches_through,
                posts,
            } => {
                let through_already_seen = layout
                    .inbox
                    .board_seen
                    .contains(&(root_id.clone(), *through));
                let outcome = evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                    task_id: task_id.to_string(),
                    delivery_task_id: recipient.clone(),
                    batch_reaches_through: *batch_reaches_through,
                    through_already_seen,
                })
                .map_err(KernelError::Invalid)?;
                match outcome {
                    BoardBatchOutcome::EmitBatch => posts
                        .iter()
                        .map(|(seq, digest)| (Some((root_id.clone(), *seq)), digest.clone()))
                        .collect(),
                    BoardBatchOutcome::SkipAlreadyDelivered => Vec::new(),
                    BoardBatchOutcome::ErrorMissingHistory => {
                        return Err(KernelError::Invalid(format!(
                            "missing Board history through #{through}"
                        )));
                    }
                }
            }
        };

        for (board, content) in resolved_items {
            if board
                .as_ref()
                .is_some_and(|key| layout.inbox.board_seen.contains(key))
            {
                continue;
            }
            let mut layers = Layers::default();
            layers.put(
                Layer::Internal,
                format!(
                    "<task-inputs>\n[{} @ {}]\n{content}\n</task-inputs>",
                    entry.model_tag_zh, entry.ts
                ),
                vec![],
            );
            let row = layers.compose(TURN_LAYERS, vec![]);
            let cost = budget.tokens(&row) - budget.tokens(&[]);
            let total = used.get_or_insert_with(|| layout.request_tokens(budget, messages, prompt));
            if budget.decide(Stage::Live, *total + cost) != Action::Send {
                layout.input_scan_seq = entry.seq.saturating_sub(1);
                return Ok(if layout.inbox.pending_task_inputs {
                    0
                } else {
                    cost
                });
            }
            if let Some((root, seq)) = board {
                layout.inbox.prepare_board(&root, seq);
            } else {
                layout.inbox.pending_task_inputs = true;
                if entry.is_directed {
                    layout.inbox.directed_positions.push(messages.len());
                }
            }
            if *leading
                .get_or_insert_with(|| !messages.iter().any(|m| m.role == MessageRole::Assistant))
            {
                layout.inbox.leading.push(messages.len());
            }
            messages.extend(row);
            *total += cost;
        }
        layout.inbox.task_input_seq = entry.seq;
        layout.inbox.pending = true;
    }
    if let Some(last_seq) = tail_last_seq {
        layout.input_scan_seq = last_seq;
    }
    Ok(0)
}

/// Validates a model-produced live checkpoint rotation summary and constructs `CommitCheckpointInput`.
pub fn prepare_rotated_checkpoint_draft_input_pure(
    policy: &TurnContextPolicyTable,
    summary_tokens: usize,
    budget_trigger: usize,
    turn_count: u64,
    task_title: &str,
    reason: RotationReason,
    turn_file_changes: &[FileChangeRecord],
    summary_text: &str,
) -> Result<CommitCheckpointInput, RetryError> {
    let trimmed = summary_text.trim();
    if trimmed.is_empty() {
        return Err(context_retry_error(
            "context.budget.empty_handoff",
            "轮内阶段总结为空",
        ));
    }
    if summary_tokens >= budget_trigger {
        return Err(context_retry_error(
            "context.budget",
            format!(
                "模型输出的阶段总结 {summary_tokens} tokens 未低于触发线 {budget_trigger}"
            ),
        ));
    }
    let reason_label = lookup_rotation_reason_label(reason);
    let max_chars = policy.rotation_short_summary_chars.max(2);
    let short_summary: String = if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars - 1).collect();
        s.push('…');
        s
    };
    Ok(CommitCheckpointInput {
        outcome: "continued".into(),
        summary: short_summary.clone(),
        turn_count,
        compressed: Some(CompressedCheckpoint {
            summary: short_summary,
            purpose: Some(format!("阶段进展：{task_title}")),
            process: Some(reason_label.into()),
            result: Some(trimmed.to_string()),
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            file_changes: turn_file_changes.to_vec(),
        }),
        recovery_state: None,
    })
}
