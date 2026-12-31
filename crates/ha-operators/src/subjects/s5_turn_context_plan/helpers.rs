// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, lut, mux};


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
    lut::lookup_value(ROTATION_REASON_LABEL_TABLE, &reason)
        .expect("unique table rule")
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
    lut::lookup_value(AGY_EXECUTION_SCOPE_READONLY_TABLE, &exec_scope)
        .expect("unique table rule")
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
    effective_through.map(|id| {
        receipt.insert("historyThroughId".into(), json!(id));
    });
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
    let bad_shape = logic::or3(
        cmp::ne(msg.role, MessageRole::User),
        !msg.images.is_empty(),
        logic::or(msg.tool_call_id.is_some(), !msg.tool_calls.is_empty()),
    );
    let Some(()) = logic::not(bad_shape).then_some(()) else {
        return false;
    };
    let text = &msg.content;
    let inbox_match = text
        .strip_prefix("<unread-inbox count=\"")
        .and_then(|s| s.split_once("\">\n- [来自 "))
        .is_some_and(|(count, body)| {
            count.parse::<usize>().is_ok() && body.ends_with("\n</unread-inbox>")
        });
    let swarm_match = logic::and(
        text.starts_with("<swarm-updates>\n## Swarm 异步回调与通知（共 "),
        text.ends_with("\n</swarm-updates>"),
    );
    logic::or(inbox_match, swarm_match)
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
        let is_reuse = logic::and(logic::not(created), trimmed.starts_with("[复用"));
        let envelope = mux::mux2_lazy(
            is_reuse,
            trimmed,
            |t| t.split_once("]\n").map(|(_, inner)| inner),
            |t| Some(t),
        );
        let Some(envelope) = envelope else {
            return false;
        };
        logic::and(
            envelope.starts_with("[来自 "),
            envelope.contains("]\n"),
        )
    };
    let directive_is_envelope = looks_like_envelope(snap_directive, true);
    for entry in journal_entries {
        let field = |key: &str| entry.data.get(key).and_then(Value::as_str);
        let created_match = logic::and4(
            logic::not(cmp::ne(entry.kind.as_str(), "task.created")),
            directive_is_envelope,
            cmp::eq(field("agentKey"), Some(recipient)),
            logic::and(
                cmp::ne(field("creatorId"), Some("user")),
                field("title").is_some_and(|t| t.starts_with("收到消息唤醒：")),
            ),
        );
        let input_match = logic::and4(
            !cmp::ne(entry.kind.as_str(), "task.input"),
            cmp::eq(field("source"), Some("comm_send")),
            entry.data.get("isHumanOrigin") != Some(&Value::Bool(true)),
            field("text").is_some_and(|text| looks_like_envelope(text, false)),
        );
        let Some(()) = logic::not(logic::or(created_match, input_match)).then_some(()) else {
            return true;
        };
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
    let created_ok = logic::or(
        logic::not(created),
        logic::and3(
            cmp::eq(field("agentKey"), Some(recipient)),
            cmp::ne(field("creatorId"), Some("user")),
            field("title").is_some_and(|t| t.starts_with("收到消息唤醒：")),
        ),
    );
    let input_ok = logic::or(
        created,
        logic::and3(
            cmp::eq(entry.kind.as_str(), "task.input"),
            cmp::eq(field("source"), Some("comm_send")),
            entry.data.get("isHumanOrigin") != Some(&Value::Bool(true)),
        ),
    );
    let Some(()) = logic::not(logic::and(created_ok, input_ok)).then_some(()) else {
        return false;
    };
    let is_reuse = logic::and(logic::not(created), text.starts_with("[复用"));
    let envelope = mux::mux2_lazy(
        is_reuse,
        text,
        |t| t.split_once("]\n").map(|(_, inner)| inner),
        |t| Some(t),
    );
    let Some(envelope) = envelope else {
        return false;
    };
    let Some(()) = logic::not(logic::and(
        envelope.starts_with("[来自 "),
        envelope.contains("]\n"),
    ))
    .then_some(())
    else {
        return false;
    };
    mail_history.iter().any(|mail| {
        let get = |key: &str| mail.data.get(key).and_then(Value::as_str);
        let mail_ok = logic::and3(
            cmp::eq(mail.kind.as_str(), "comm.message"),
            cmp::eq(get("to"), Some(recipient)),
            mail.ts <= entry.ts,
        );
        let (Some(from), Some(subject), Some(body)) = (get("from"), get("subject"), get("body"))
        else {
            return false;
        };
        let envelope_matches =
            envelope == format!("[来自 {from} · {subject}]\n{body}").trim();
        let title = format!("收到消息唤醒：{subject}");
        let created_match = logic::and(created, cmp::eq(field("title"), Some(title.as_str())));
        let reuse_match = logic::and(
            logic::not(created),
            logic::or(
                text == envelope,
                ["复用唯一显式主 Session", "复用/唤醒隐式 Session"]
                    .iter()
                    .any(|tag| text == format!("[{tag} · {title}]\n{envelope}")),
            ),
        );
        logic::and3(
            mail_ok,
            envelope_matches,
            logic::or(created_match, reuse_match),
        )
    })
}

/// Collects child task IDs referenced by `provider.escalation` journal entries so runtime can
/// resolve their live failure states before running the pure tail projection chip.
pub fn collect_provider_escalation_child_ids(journal_entries: &[JournalEntry]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in journal_entries {
        let is_provider = logic::not(cmp::ne(
            input_source(&entry.kind),
            Some(InputSource::Provider),
        ));
        let cid = mux::mux2_lazy(
            is_provider,
            entry,
            |e| {
                e.data
                    .get("childTaskId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            },
            |_| None,
        );
        let Some(cid) = cid else {
            continue;
        };
        let Some(()) = seen.insert(cid.to_string()).then_some(()) else {
            continue;
        };
        out.push(cid.to_string());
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
    entries.iter().any(|e| {
        let src = input_source(&e.kind);
        let is_input = src == Some(InputSource::Input);
        let is_wake = src == Some(InputSource::Wake);
        let is_provider = src == Some(InputSource::Provider);
        let input_case = mux::mux2_lazy(
            is_input,
            e,
            |entry| {
                let Ok(spec) = task_input_spec(entry) else {
                    return entry.seq > last_started_seq;
                };
                let unconsumed = mux::mux2(
                    spec.live_delivery,
                    entry.seq > presented_live,
                    mux::mux2(
                        spec.is_human_origin,
                        entry.seq > last_started_seq,
                        logic::and(entry.seq > last_started_seq, entry.seq > presented_notice),
                    ),
                );
                logic::and(
                    unconsumed,
                    logic::or(logic::not(immediate_only), logic::not(spec.coalesce_notification)),
                )
            },
            |_| false,
        );
        logic::or3(
            input_case,
            mux::mux2(
                is_wake,
                logic::and(e.seq > last_started_seq, e.seq > presented_notice),
                false,
            ),
            mux::mux2(is_provider, e.seq > last_started_seq, false),
        )
    })
}

fn resolve_preloaded_board_single(
    task_id: &str,
    recipient: &str,
    root: &str,
    seq: u64,
    content: &str,
) -> Result<Vec<(Option<(String, u64)>, String)>, KernelError> {
    evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
        task_id: task_id.to_string(),
        delivery_task_id: recipient.to_string(),
        batch_reaches_through: true,
        through_already_seen: false,
    })
    .map_err(KernelError::Invalid)?;
    Ok(vec![(Some((root.to_string(), seq)), content.to_string())])
}

fn resolve_preloaded_board_batch(
    task_id: &str,
    recipient: &str,
    root_id: &str,
    through: u64,
    batch_reaches_through: bool,
    posts: &[(u64, String)],
    through_already_seen: bool,
) -> Result<Vec<(Option<(String, u64)>, String)>, KernelError> {
    let outcome = evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
        task_id: task_id.to_string(),
        delivery_task_id: recipient.to_string(),
        batch_reaches_through,
        through_already_seen,
    })
    .map_err(KernelError::Invalid)?;
    let emit = cmp::eq(outcome, BoardBatchOutcome::EmitBatch);
    let skip = cmp::eq(outcome, BoardBatchOutcome::SkipAlreadyDelivered);
    mux::mux2_lazy(
        emit,
        (),
        |_| {
            Ok(posts
                .iter()
                .map(|(seq, digest)| (Some((root_id.to_string(), *seq)), digest.clone()))
                .collect())
        },
        |_| {
            mux::mux2_lazy(
                skip,
                (),
                |_| Ok::<Vec<(Option<(String, u64)>, String)>, KernelError>(Vec::new()),
                |_| {
                    Err(KernelError::Invalid(format!(
                        "missing Board history through #{through}"
                    )))
                },
            )
        },
    )
}

fn resolve_preloaded_swarm_payload(
    task_id: &str,
    layout: &TurnLayout,
    entry: &PreloadedSwarmInputEntry,
) -> Result<Vec<(Option<(String, u64)>, String)>, KernelError> {
    let PreloadedSwarmPayload::PlainText(text) = &entry.payload else {
        let PreloadedSwarmPayload::BoardSingle {
            recipient,
            root,
            seq,
            content,
        } = &entry.payload
        else {
            let PreloadedSwarmPayload::BoardBatch {
                recipient,
                root_id,
                through,
                batch_reaches_through,
                posts,
            } = &entry.payload
            else {
                return Ok(Vec::new());
            };
            let through_already_seen = layout
                .inbox
                .board_seen
                .contains(&(root_id.clone(), *through));
            return resolve_preloaded_board_batch(
                task_id,
                recipient,
                root_id,
                *through,
                *batch_reaches_through,
                posts,
                through_already_seen,
            );
        };
        return resolve_preloaded_board_single(task_id, recipient, root, *seq, content);
    };
    Ok(vec![(None, text.clone())])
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
        let Some(()) = (entry.seq > layout.inbox.task_input_seq)
            .then_some(())
        else {
            continue;
        };
        let resolved_items = resolve_preloaded_swarm_payload(task_id, layout, entry)?;
        for (board, content) in resolved_items {
            let seen = board
                .as_ref()
                .is_some_and(|key| layout.inbox.board_seen.contains(key));
            let Some(()) = logic::not(seen).then_some(()) else {
                continue;
            };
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
            let total_now = *used.get_or_insert_with(|| layout.request_tokens(budget, messages, prompt));
            let can_send = cmp::eq(budget.decide(Stage::Live, total_now + cost), Action::Send);
            let Some(()) = can_send.then_some(()) else {
                layout.input_scan_seq = entry.seq.saturating_sub(1);
                return Ok(mux::mux2(
                    layout.inbox.pending_task_inputs,
                    0,
                    cost,
                ));
            };
            let is_board = board.is_some();
            board.as_ref().map(|(root, seq)| {
                layout.inbox.prepare_board(root, *seq);
            });
            logic::not(is_board)
                .then(|| {
                    layout.inbox.pending_task_inputs = true;
                    entry
                        .is_directed
                        .then(|| layout.inbox.directed_positions.push(messages.len()))
                        .unwrap_or(());
                })
                .unwrap_or(());
            let no_assistant = messages.iter().all(|m| cmp::ne(m.role, MessageRole::Assistant));
            let is_leading = *leading.get_or_insert_with(|| no_assistant);
            is_leading
                .then(|| layout.inbox.leading.push(messages.len()))
                .unwrap_or(());
            messages.extend(row);
            used = Some(total_now + cost);
        }
        layout.inbox.task_input_seq = entry.seq;
        layout.inbox.pending = true;
    }
    tail_last_seq.map(|last_seq| {
        layout.input_scan_seq = last_seq;
    });
    Ok(0)
}

#[derive(Debug, Clone, Default)]
pub struct AtomicCheckpointDraftHints<'a> {
    pub title_hint: Option<&'a str>,
    pub next_goal_hint: Option<&'a str>,
    pub hint_facts: &'a [String],
    pub hint_artifacts: &'a [String],
}

fn clamp_chars_with_ellipsis(raw: &str, max_chars: usize) -> String {
    mux::mux2_lazy(
        raw.chars().count() <= max_chars,
        (),
        |_| raw.to_string(),
        |_| {
            let mut s: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
            s.push('…');
            s
        },
    )
}

fn merge_unique_strings(primary: Vec<String>, extra: &[String]) -> Vec<String> {
    primary
        .into_iter()
        .chain(extra.iter().cloned())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .fold(Vec::<String>::new(), |mut acc, item| {
            let dup = acc.iter().any(|existing| existing.eq_ignore_ascii_case(&item));
            mux::mux2_lazy(
                dup,
                (),
                |_| {},
                |_| acc.push(item),
            );
            acc
        })
}

fn append_optional_section(dst: &mut String, heading: &str, items: &[String]) {
    let nonempty = logic::not(items.is_empty());
    mux::mux2_lazy(
        nonempty,
        dst,
        |out| {
            out.push_str("\n\n## ");
            out.push_str(heading);
            items.iter().for_each(|line| {
                out.push_str("\n- ");
                out.push_str(line);
            });
        },
        |_| {},
    );
}

/// Validates a model-produced live checkpoint rotation or atomic `checkpoint.save` summary
/// (parsing structured JSON when present, falling back cleanly to plain text) and builds
/// `CommitCheckpointInput`.
pub fn prepare_rotated_checkpoint_draft_input_with_hints_pure(
    policy: &TurnContextPolicyTable,
    summary_tokens: usize,
    budget_trigger: usize,
    turn_count: u64,
    task_title: &str,
    reason: RotationReason,
    turn_file_changes: &[FileChangeRecord],
    summary_text: &str,
    hints: AtomicCheckpointDraftHints<'_>,
) -> Result<CommitCheckpointInput, RetryError> {
    let trimmed = summary_text.trim();
    let Some(()) = logic::not(trimmed.is_empty()).then_some(()) else {
        return Err(context_retry_error(
            "context.budget.empty_handoff",
            "轮内阶段总结为空",
        ));
    };
    let Some(()) = (summary_tokens < budget_trigger).then_some(()) else {
        return Err(context_retry_error(
            "context.budget",
            format!(
                "模型输出的阶段总结 {summary_tokens} tokens 未低于触发线 {budget_trigger}"
            ),
        ));
    };
    let reason_label = lookup_rotation_reason_label(reason);
    let max_chars = policy.rotation_short_summary_chars.max(2);
    let parsed_opt = crate::checkpoint_op::parse_structured_checkpoint_summary(trimmed);
    let compressed = parsed_opt
        .map(|parsed| {
            let conclusion_base_opt = parsed.tier2_summary().map(ToString::to_string);
            let detail_base_opt = parsed.tier3_detail().map(ToString::to_string);
            let purpose = parsed
                .title
                .or_else(|| {
                    hints
                        .title_hint
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .map(|t| clamp_chars_with_ellipsis(&t.replace('\n', " "), 50))
                .unwrap_or_else(|| format!("阶段进展：{task_title}"));
            let conclusion_base = conclusion_base_opt.unwrap_or_else(|| purpose.clone());
            let detail_base = detail_base_opt.unwrap_or_else(|| conclusion_base.clone());
            let mut result_body = detail_base;
            append_optional_section(&mut result_body, "错误与纠偏", &parsed.errors_and_corrections);
            append_optional_section(&mut result_body, "关键约束", &parsed.critical_context);
            let process = parsed
                .next_goal
                .or_else(|| {
                    hints
                        .next_goal_hint
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| reason_label.into());
            let short_summary = clamp_chars_with_ellipsis(&conclusion_base, max_chars.max(600));
            CompressedCheckpoint {
                summary: short_summary,
                purpose: Some(purpose),
                process: Some(process),
                result: Some(result_body),
                key_facts: merge_unique_strings(parsed.verified_facts, hints.hint_facts),
                artifacts: merge_unique_strings(parsed.artifacts, hints.hint_artifacts),
                file_changes: turn_file_changes.to_vec(),
            }
        })
        .unwrap_or_else(|| {
            let purpose = hints
                .title_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|t| clamp_chars_with_ellipsis(&t.replace('\n', " "), 50))
                .unwrap_or_else(|| format!("阶段进展：{task_title}"));
            let process = hints
                .next_goal_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| reason_label.into());
            CompressedCheckpoint {
                summary: clamp_chars_with_ellipsis(trimmed, max_chars),
                purpose: Some(purpose),
                process: Some(process),
                result: Some(trimmed.to_string()),
                key_facts: merge_unique_strings(Vec::new(), hints.hint_facts),
                artifacts: merge_unique_strings(Vec::new(), hints.hint_artifacts),
                file_changes: turn_file_changes.to_vec(),
            }
        });
    Ok(CommitCheckpointInput {
        outcome: "continued".into(),
        summary: compressed.summary.clone(),
        turn_count,
        compressed: Some(compressed),
        recovery_state: None,
    })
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
    prepare_rotated_checkpoint_draft_input_with_hints_pure(
        policy,
        summary_tokens,
        budget_trigger,
        turn_count,
        task_title,
        reason,
        turn_file_changes,
        summary_text,
        AtomicCheckpointDraftHints::default(),
    )
}
