use super::*;
use ha_operators::context_op::budget::Budget;
use ha_operators::fsm::object_coupling_table::SWARM_BOARD_INPUT;
use ha_operators::subjects::s5_turn_verification::{
    classify_board_delivery, resolve_board_batch_since_cursor, s5_board_delivery_resolution,
    BoardBatchOutcome, BoardDeliveryResolutionRequest, ParsedBoardDelivery,
};
use pipeline_runtime::ontology::CompositeChip;

/// Positions produced by the layer table, independent of the user's message text.
#[derive(Clone)]
pub(crate) struct TurnLayout {
    pub inbox: crate::inbox::InboxNotices,
    pub journal_len: usize,
    pub checkpoint_count: usize,
    input_scan_seq: u64,
    pub frozen_len: usize,
    pub history_boundary: usize,
    pub has_handoff: bool,
    pub token_cursor: ha_operators::context_op::budget::TokenCursor,
    retained_steps: usize,
    resume_prompt: Option<(String, ModelMessage)>,
    pub latest_instruction: String,
}

pub(super) struct PendingCheckpointRotation {
    pub(super) before: usize,
    pub(super) through: Option<String>,
    pub(super) reason: ha_operators::context_op::budget::RotationReason,
    pub(super) retained_steps: usize,
    retained: Vec<ModelMessage>,
}

pub(super) enum StepBudgetPlan {
    Normal { folded: bool },
    RotateCheckpoint(PendingCheckpointRotation),
}

pub(super) enum RotationResult {
    ExpandSummary(PendingCheckpointRotation),
    Published(Vec<ModelMessage>, TurnLayout),
}

impl TurnLayout {
    fn steps_since_checkpoint(&self, messages: &[ModelMessage]) -> usize {
        messages[self.frozen_len..].iter().filter(|m| m.role == MessageRole::Assistant)
            .count().saturating_sub(self.retained_steps)
    }

    pub(super) fn resume_message(&self) -> Option<&ModelMessage> {
        self.resume_prompt.as_ref().map(|(_, message)| message)
    }

    fn request_tokens(&self, budget: &Budget, messages: &[ModelMessage], prompt: Option<&ModelMessage>) -> usize {
        // Both prompts are transient. Neither may shift live delivery positions.
        let resume = budget.tokens_with_prompt(&[], self.resume_message()) - budget.tokens(&[]);
        budget.tokens_with_prompt(messages, prompt) + resume
    }

    pub(super) fn confirm_resume(&mut self, rt: &KernelRuntime, task_id: &str) -> Result<(), String> {
        if let Some((id, _)) = &self.resume_prompt {
            rt.store.confirm_checkpoint_prompt(task_id, id).map_err(|err| err.to_string())?;
            self.resume_prompt = None;
        }
        Ok(())
    }

    fn fold_history<'a>(
        &self,
        snap: &'a TaskSnapshot,
        messages: &mut [ModelMessage],
    ) -> Option<&'a str> {
        // A rotated prefix already contains just an index and the current handoff.
        // The stream loop's original snapshot predates that handoff.
        if self.has_handoff {
            return None;
        }
        let (id, history) =
            ha_operators::context_op::folded_history(&snap.checkpoints, self.history_boundary)?;
        messages[self.frozen_len - 1].content = history;
        Some(id)
    }
}

/// Only snapshots predating typed inbox progress contained these generated
/// envelopes. This migration is confined to the live suffix: never the task
/// directive, a user follow-up wrapper, or a requested tool response.
fn legacy_inbox_notice(msg: &ModelMessage) -> bool {
    if msg.role != MessageRole::User || !msg.images.is_empty() || msg.tool_call_id.is_some()
        || !msg.tool_calls.is_empty()
    {
        return false;
    }
    let text = &msg.content;
    text.strip_prefix("<unread-inbox count=\"")
        .and_then(|s| s.split_once("\">\n- [来自 "))
        .is_some_and(|(count, body)| count.parse::<usize>().is_ok() && body.ends_with("\n</unread-inbox>"))
        || (text.starts_with("<swarm-updates>\n## Swarm 异步回调与通知（共 ")
            && text.ends_with("\n</swarm-updates>"))
}

const LEGACY_WAKE_NOTICE: &str = "收到协作消息。请用 comm.inbox(includeRead=true) 查看原文。";

struct SwarmInput<'a> {
    board: Option<(String, u64)>,
    content: std::borrow::Cow<'a, str>,
}

fn swarm_inputs<'a>(
    rt: &KernelRuntime,
    task_id: &str,
    entry: &'a ha_types::JournalEntry,
    board_seen: &std::collections::BTreeSet<(String, u64)>,
) -> Result<Vec<SwarmInput<'a>>, KernelError> {
    let text = || entry.data.get("text").or_else(|| entry.data.get("directive"))
        .and_then(Value::as_str)
        .ok_or_else(|| KernelError::Invalid("missing task input text".into()));
    let (recipient, root, through) = match classify_board_delivery(
        entry.data.get("source").and_then(Value::as_str),
        entry.data.get("deliveryEventId").and_then(Value::as_str),
    ) {
        None => return Ok(vec![SwarmInput { board: None, content: text()?.into() }]),
        Some(ParsedBoardDelivery::Single { recipient, root, seq }) => {
            s5_board_delivery_resolution()
                .run(
                    &(),
                    BoardDeliveryResolutionRequest {
                        task_id: task_id.to_string(),
                        delivery_task_id: recipient.to_string(),
                        batch_reaches_through: true,
                        through_already_seen: false,
                    },
                )
                .map_err(KernelError::Invalid)?;
            // Typed producers store only the title. Earlier untyped producers
            // copied the whole post, so reconstruct the locator from the ID.
            let content = if entry.data.get("source").and_then(Value::as_str) == Some(SWARM_BOARD_INPUT) {
                text()?.into()
            } else {
                KernelRuntime::board_notice(seq).into()
            };
            return Ok(vec![SwarmInput { board: Some((root.into(), seq)), content }]);
        }
        Some(ParsedBoardDelivery::Batch { recipient, root, through, .. }) => {
            (recipient, root, through)
        }
    };
    // Only unpresented catch-up batches need historical membership.
    // Turn-end and watchdog writes may have already advanced `lastBoardSeq >= through`,
    // so the cursor policy table uniformly rolls back to the prior cursor `< through` (or 0).
    let history = rt.store.replay(&rt.store.journal_path(task_id));
    let prior = &history[..history.partition_point(|e| e.seq < entry.seq)];
    let member = ha_store::JsonlStore::task_snapshot_from_entries(task_id, prior)
        .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?;
    let prior_cursors_rev: Vec<u64> = prior
        .iter()
        .rev()
        .filter_map(|e| e.data.get("lastBoardSeq")?.as_u64())
        .collect();
    let since = resolve_board_batch_since_cursor(&prior_cursors_rev, through);
    let root_id = root.map(str::to_owned).unwrap_or_else(|| rt.resolve_swarm_root_task_id(task_id));
    let mut batch = rt.unseen_matching_board_messages(&root_id, &member, since);
    batch.retain(|e| e.seq <= through);
    let batch_reaches_through = batch.last().map(|e| e.seq) == Some(through);
    let through_already_seen = board_seen.contains(&(root_id.clone(), through));
    let outcome = s5_board_delivery_resolution()
        .run(
            &(),
            BoardDeliveryResolutionRequest {
                task_id: task_id.to_string(),
                delivery_task_id: recipient.to_string(),
                batch_reaches_through,
                through_already_seen,
            },
        )
        .map_err(KernelError::Invalid)?;
    match outcome {
        BoardBatchOutcome::EmitBatch => Ok(batch.iter().map(|post| SwarmInput {
            board: Some((root_id.clone(), post.seq)),
            content: KernelRuntime::format_board_entries_digest(std::slice::from_ref(post)).into(),
        }).collect()),
        BoardBatchOutcome::SkipAlreadyDelivered => Ok(Vec::new()),
        BoardBatchOutcome::ErrorMissingHistory => {
            Err(KernelError::Invalid(format!("missing Board history through #{through}")))
        }
    }
}

pub(crate) fn task_input_spec(entry: &ha_types::JournalEntry) -> Result<&'static ha_operators::fsm::TaskInputSourceSpec, ha_types::KernelError> {
    let source = classify_board_delivery(
        entry.data.get("source").and_then(Value::as_str),
        entry.data.get("deliveryEventId").and_then(Value::as_str),
    )
    .map(|_| SWARM_BOARD_INPUT)
    .or_else(|| entry.data.get("source").and_then(Value::as_str));
    ha_operators::fsm::classify_task_input_source(
        source,
        entry.data.get("isSteer") == Some(&Value::Bool(true)),
        entry.data.get("isAnswer") == Some(&Value::Bool(true)),
    )
}

fn append_swarm_inputs(
    rt: &KernelRuntime,
    task_id: &str,
    entries: &[ha_types::JournalEntry],
    layout: &mut TurnLayout,
    messages: &mut Vec<ModelMessage>,
    budget: &Budget,
    prompt: Option<&ModelMessage>,
) -> Result<usize, ha_types::KernelError> {
    use ha_operators::context_op::layers::{Layer, Layers, TURN_LAYERS};
    use ha_operators::context_op::budget::{Action, Stage};
    let mut used = None;
    let mut leading = None;
    for entry in entries {
        if entry.seq <= layout.inbox.task_input_seq || entry.kind != "task.input" { continue; }
        let spec = task_input_spec(entry)?;
        if !spec.live_delivery { continue; }
        for SwarmInput { board, content } in swarm_inputs(rt, task_id, entry, &layout.inbox.board_seen)? {
            if board.as_ref().is_some_and(|key| layout.inbox.board_seen.contains(key)) { continue; }
            let mut layers = Layers::default();
            layers.put(Layer::Internal, format!("<task-inputs>\n[{} @ {}]\n{content}\n</task-inputs>", spec.model_tag_zh, entry.ts), vec![]);
            let row = layers.compose(TURN_LAYERS, vec![]);
            let cost = budget.tokens(&row) - budget.tokens(&[]);
            let total = used.get_or_insert_with(|| layout.request_tokens(budget, messages, prompt));
            if budget.decide(Stage::Live, *total + cost) != Action::Send {
                // Resume this event, skipping only individual Board items already
                // presented. Never advance past an unpresented item.
                layout.input_scan_seq = entry.seq.saturating_sub(1);
                return Ok(if layout.inbox.pending_task_inputs { 0 } else { cost });
            }
            if let Some((root, seq)) = board {
                layout.inbox.prepare_board(&root, seq);
            } else {
                layout.inbox.pending_task_inputs = true;
                if spec.source == ha_operators::fsm::object_coupling_table::SWARM_DIRECTED_INPUT {
                    layout.inbox.directed_positions.push(messages.len());
                }
            }
            if *leading.get_or_insert_with(|| !messages.iter().any(|m| m.role == MessageRole::Assistant)) {
                layout.inbox.leading.push(messages.len());
            }
            messages.extend(row);
            *total += cost;
        }
        layout.inbox.task_input_seq = entry.seq;
        layout.inbox.pending = true;
    }
    if let Some(last) = entries.last() { layout.input_scan_seq = last.seq; }
    Ok(0)
}

/// Old wakeups did not persist a mail ID. Require an exact reconstruction
/// from a prior inbound message; comm_send alone also covers directed work.
fn legacy_mail_wake<'a>(
    entry: &ha_types::JournalEntry,
    text: &str,
    recipient: &str,
    history: impl FnOnce() -> &'a [ha_types::JournalEntry],
) -> bool {
    let field = |key: &str| entry.data.get(key).and_then(Value::as_str);
    let created = entry.kind == "task.created";
    if created {
        if field("agentKey") != Some(recipient) || field("creatorId") == Some("user")
            || !field("title").is_some_and(|t| t.starts_with("收到消息唤醒："))
        {
            return false;
        }
    } else if entry.kind != "task.input" || field("source") != Some("comm_send")
        || entry.data.get("isHumanOrigin") == Some(&Value::Bool(true))
    {
        return false;
    }
    let envelope = if !created && text.starts_with("[复用") {
        let Some((_, inner)) = text.split_once("]\n") else { return false };
        inner
    } else { text };
    if !envelope.starts_with("[来自 ") || !envelope.contains("]\n") { return false; }
    history().iter().any(|mail| {
        let get = |key: &str| mail.data.get(key).and_then(Value::as_str);
        if mail.kind != "comm.message" || get("to") != Some(recipient) || mail.ts > entry.ts {
            return false;
        }
        let (Some(from), Some(subject), Some(body)) = (get("from"), get("subject"), get("body")) else {
            return false;
        };
        if envelope != format!("[来自 {from} · {subject}]\n{body}").trim() { return false; }
        let title = format!("收到消息唤醒：{subject}");
        if created {
            field("title") == Some(title.as_str())
        } else {
            text == envelope || ["复用唯一显式主 Session", "复用/唤醒隐式 Session"].iter()
                .any(|tag| text == format!("[{tag} · {title}]\n{envelope}"))
        }
    })
}

pub(in crate::turn_loop) fn context_error(code: &str, message: impl Into<String>) -> RetryError {
    RetryError {
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

pub(crate) fn stage_agy_message_images(
    data_root: &std::path::Path,
    task_id: &str,
    msg_idx: usize,
    images: &[ha_types::ImageAttachment],
) -> Result<Option<String>, RetryError> {
    if images.is_empty() {
        return Ok(None);
    }
    let dir = data_root.join("artifacts").join("agy-images").join(task_id);
    std::fs::create_dir_all(&dir).map_err(|err| {
        context_error(
            "context.agy_images",
            format!("无法创建 AGY 图片附件目录 {}: {err}", dir.display()),
        )
    })?;
    let mut lines = Vec::with_capacity(images.len());
    for (img_idx, img) in images.iter().enumerate() {
        let (ext, b64) = ha_operators::subjects::s5_turn_verification::parse_agy_image_attachment(
            &img.mime_type,
            &img.data_url,
        )
        .map_err(|err| context_error("context.agy_images", err))?;
        let bytes = ha_types::base64_decode(b64).map_err(|err| {
            context_error("context.agy_images", format!("图片附件 base64 解码失败：{err}"))
        })?;
        let path = dir.join(format!("msg-{msg_idx}-img-{img_idx}.{ext}"));
        std::fs::write(&path, bytes).map_err(|err| {
            context_error(
                "context.agy_images",
                format!("无法落盘 AGY 图片附件 {}: {err}", path.display()),
            )
        })?;
        let name_part = img
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|n| format!(", {n}"))
            .unwrap_or_default();
        lines.push(format!(
            "[用户附带图片：{} ({}{})，请使用工具读取该图片文件查看内容]",
            path.display(),
            img.mime_type,
            name_part
        ));
    }
    Ok(Some(lines.join("\n")))
}

#[derive(Debug, Clone)]
pub struct AgentDebugContextProjection {
    pub role: ConsoleAgentRole,
    pub system_prompt: String,
    pub role_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub effective_cwd: Option<String>,
}

#[cfg(test)]
mod manager_rejection_context_tests {
    use super::*;
    use crate::CreateTrustLevel;
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{TaskKind, TaskStage, TaskStatus};
    use std::collections::BTreeMap;

    #[test]
    fn cold_restart_uses_only_the_current_handoff_and_preserves_persisted_results() {
        struct Root(std::path::PathBuf);
        impl Drop for Root {
            fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); }
        }
        let root = Root(std::env::temp_dir().join(format!("ha-handoff-{}", uuid::Uuid::new_v4())));
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg.clone(), true);
        let holder = "restart:implicit".to_owned();
        let role = ConsoleAgentRole::Implicit;
        let snap = rt.create_task(TaskCreateInput {
            title: "Restart".into(), directive: "original assignment".into(),
            agent_key: Some(holder.clone()), initial_owner: Some(holder.clone()),
            project_id: Some("restart".into()), task_kind: Some(TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let tid = &snap.task_id;
        let (mut messages, layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        messages.push(ModelMessage {
            role: MessageRole::Assistant, content: "obsolete live transcript".into(),
            images: vec![], tool_calls: vec![], tool_call_id: None,
        });
        rt.save_live_turn_context_disk_only(tid, &layout.inbox, &holder, role,
            snap.workspace_cwd.as_deref(), snap.checkpoints.len(), layout.journal_len, &messages);
        let retained = ModelMessage {
            role: MessageRole::Assistant, content: "retained work".into(),
            images: vec![], tool_calls: vec![], tool_call_id: None,
        };
        let recovery = rt.store.persist_checkpoint_tail(tid, 1, std::slice::from_ref(&retained)).unwrap();
        let append = |rt: &KernelRuntime, id: &str, outcome: &str, detail: &str| {
            rt.store.append(&rt.store.journal_path(tid), "checkpoint", BTreeMap::from([
                ("checkpointId".into(), json!(id)), ("outcome".into(), json!(outcome)),
                ("title".into(), json!(id)), ("summary".into(), json!("brief")),
                ("detail".into(), json!(detail)),
                ("recoveryState".into(), if id == "second" { recovery.clone() } else { Value::Null }),
            ])).unwrap();
        };
        let result = format!("{}NEXT-HANDOFF-STEP", "HANDOFF-EVIDENCE ".repeat(2000));
        append(&rt, "first", "continued", "superseded result");
        append(&rt, "second", "continued", &result);
        drop(rt);
        let rt = KernelRuntime::new(cfg.clone(), true);
        let read = |rt: &KernelRuntime| {
            let snap = rt.store.rebuild_task_snapshot(tid).unwrap();
            assert_eq!(snap.checkpoints[1].detail, result);
            let (messages, layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
            let text = messages.into_iter().map(|m| m.content).collect::<String>();
            assert!(!text.contains("obsolete live transcript") && !text.contains("superseded result"));
            (text, layout.has_handoff)
        };
        let (active, current) = read(&rt);
        assert!(current && active.contains("ref:first"));
        assert_eq!(active.matches(&result).count(), 1);
        rt.store.append(&rt.store.journal_path(tid), "task.input", BTreeMap::from([
            ("text".into(), json!("new requirement")),
            ("source".into(), json!("user")),
            ("images".into(), json!([{"mimeType":"image/png","dataUrl":"data:image/png;base64,AQ=="}])),
        ])).unwrap();
        let fresh = rt.store.rebuild_task_snapshot(tid).unwrap();
        let (mut warm, layout) = rt.assemble_turn_context(tid, &fresh, &holder, role).unwrap();
        assert_eq!(layout.steps_since_checkpoint(&warm), 0);
        assert_eq!(warm.iter().filter(|m| **m == retained).count(), 1);
        warm.push(ModelMessage { content: "new work".into(), ..retained.clone() });
        rt.save_live_turn_context_disk_only(tid, &layout.inbox, &holder, role,
            fresh.workspace_cwd.as_deref(), fresh.checkpoints.len(), layout.journal_len, &warm);
        let (restored, layout) = rt.assemble_turn_context(tid, &fresh, &holder, role).unwrap();
        assert_eq!(layout.steps_since_checkpoint(&restored), 1);
        assert_eq!(restored.iter().filter(|m| **m == retained).count(), 1);
        warm[0].content.push_str("stale profile");
        rt.save_live_turn_context_disk_only(tid, &layout.inbox, &holder, role,
            fresh.workspace_cwd.as_deref(), fresh.checkpoints.len(), layout.journal_len, &warm);
        let (refreshed, layout) = rt.assemble_turn_context(tid, &fresh, &holder, role).unwrap();
        assert_eq!(refreshed.iter().filter(|m| m.content.contains("new requirement")).count(), 1);
        assert_eq!(refreshed.iter().map(|m| m.images.len()).sum::<usize>(), 1);
        assert_eq!(layout.steps_since_checkpoint(&refreshed), 1);
        assert_eq!(refreshed.iter().filter(|m| **m == retained).count(), 1);
        append(&rt, "provider-outage", "failed", "private diagnostic");
        rt.store.append(&rt.store.journal_path(tid), "task.failed", BTreeMap::new()).unwrap();
        rt.clear_live_turn_context(tid);
        drop(rt);
        let rt = KernelRuntime::new(cfg, true);
        rt.store.append(&rt.store.journal_path(tid), "task.started", BTreeMap::new()).unwrap();
        let (resumed, current) = read(&rt);
        assert!(current && resumed.contains("ref:provider-outage"));
        assert_eq!(resumed.matches(&result).count(), 1);
        assert!(!resumed.contains("private diagnostic"));
        append(&rt, "final", "succeeded", "finished");
        let (done, current) = read(&rt);
        assert!(!current);
        assert!(!done.contains("HANDOFF-EVIDENCE") && !done.contains("NEXT-HANDOFF-STEP"));
        assert!(done.contains("finished"));
        rt.store.append(&rt.store.journal_path(tid), "task.started", BTreeMap::new()).unwrap();
        append(&rt, "third", "continued", "third handoff");
        assert!(read(&rt).1);
        rt.store.append(&rt.store.journal_path(tid), "task.closed", BTreeMap::from([
            ("outcome".into(), json!("stopped")),
        ])).unwrap();
        let (closed, current) = read(&rt);
        assert!(!current && !closed.contains("third handoff"));
    }

    #[tokio::test]
    async fn historical_wakes_only_project_notices_with_matching_mail() {
        let dir = std::env::temp_dir().join(format!("ha-legacy-wake-{}", uuid::Uuid::new_v4()));
        let rt = KernelRuntime::new(ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
        })), true);
        let holder = "upgrade:implicit".to_owned();
        let role = ConsoleAgentRole::Implicit;
        let sender = "upgrade:explicit";
        let origin = rt.create_task(TaskCreateInput {
            title: "Sender".into(), directive: "Coordinate".into(),
            agent_key: Some(sender.into()), initial_owner: Some(sender.into()),
            project_id: Some("upgrade".into()), ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        rt.send_agent_comm(sender, &holder, "New", "CREATED-PRIVATE").unwrap();
        let snap = rt.create_task(TaskCreateInput {
            title: "收到消息唤醒：New".into(),
            directive: "[来自 upgrade:explicit · New]\nCREATED-PRIVATE".into(),
            creator_id: Some(sender.into()), agent_key: Some(holder.clone()),
            initial_owner: Some(holder.clone()), project_id: Some("upgrade".into()),
            task_kind: Some(TaskKind::Fast), ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let tid = &snap.task_id;
        rt.send_agent_comm(sender, &holder, "Late", "COALESCED-PRIVATE").unwrap();
        for (source, text) in [
            ("comm_send", "[来自 upgrade:explicit · Late]\nCOALESCED-PRIVATE"),
            ("comm_send", "[来自 upgrade:explicit · Late]\nKEEP-DIRECTED"),
            ("comm_send", "收到来自 upgrade:explicit 的自动修复请求，请核查并按 Bug -> Ticket -> Task 表单流程处理：\nKEEP-AUTOFIX"),
            ("user", "[来自 upgrade:explicit · User]\nKEEP-USER"),
        ] {
            rt.record_task_input_with_event_id(tid, text, source, None, &[], false, None).unwrap();
        }
        rt.send_agent_comm(sender, &holder, "User", "KEEP-USER").unwrap();
        rt.send_agent_comm(sender, &holder, "Quote", "KEEP-QUOTED").unwrap();
        let quoted = "[来自 upgrade:explicit · Quote]\nKEEP-QUOTED";
        let sent = rt.handle_kernel_tool(&origin.task_id, &origin, sender,
            &ha_types::ToolCall {
                name: "swarm.send".into(), call_id: "directed-quote".into(),
                arguments: [
                    ("taskId".into(), json!(tid)), ("message".into(), json!(quoted)),
                    ("wake".into(), json!(false)),
                ].into(),
            }, &[]).await.unwrap();
        assert!(sent.ok, "{}", sent.output);
        rt.record_task_input_with_event_id(tid, "[Swarm Board #17 · Peer (worker)]\nBOARD-PRIVATE",
            "legacy_untagged", None, &[], false, Some(&format!("board:{tid}:17:{tid}"))).unwrap();
        let before = rt.store.replay(&rt.store.journal_path(tid));
        let budget = Budget::for_window(131072, 0, &[]);
        let assemble = || {
            let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
            rt.append_pending_swarm_inputs(tid, &mut layout, &mut messages, &budget, None).unwrap();
            (messages, layout)
        };
        for refresh in [false, true] {
            if refresh {
                let old = json!({"holder":holder,"role":role,"workspaceCwd":snap.workspace_cwd,
                    "checkpointCount":0,"seenJournalLen":before.len(),"messages":[
                        {"role":"system","content":"old profile"},
                        {"role":"user","content":snap.directive},
                        {"role":"assistant","content":"preserve this work"},
                        {"role":"user","content":format!("<latest-user-decisions count=\"1\">\n[追加输入 / 唤醒 @ {}]\n[Swarm Board #17 · Peer (worker)]\nBOARD-PRIVATE\n</latest-user-decisions>", before.last().unwrap().ts)}
                    ]});
                std::fs::write(rt.live_turn_context_path(tid), old.to_string()).unwrap();
            }
            let (messages, layout) = assemble();
            assert!(messages.iter().any(|m| m.content.contains(quoted)),
                "directed input identical to a past mail envelope must survive rebuild");
            let content = serde_json::to_string(&messages).unwrap();
            assert!(!content.contains("BOARD-PRIVATE") && content.contains("swarm.board(seqs=[17])"));
            let human = messages.iter().find(|m| m.content.starts_with("<latest-user-decisions")).unwrap();
            assert!(human.content.contains("KEEP-USER") && !human.content.contains("KEEP-QUOTED")
                && !human.content.contains("KEEP-AUTOFIX") && !human.content.contains("swarm.board"));
            assert!(messages.iter().any(|m| m.content.starts_with("<task-inputs") && m.content.contains(quoted)));
            assert!(!content.contains("CREATED-PRIVATE") && !content.contains("COALESCED-PRIVATE"));
            assert!(content.contains("comm.inbox") && content.contains("KEEP-DIRECTED"));
            assert!(content.contains("KEEP-AUTOFIX") && content.contains("KEEP-USER"));
            assert!(layout.latest_instruction.contains("KEEP-USER"));
            if refresh { assert!(content.contains("preserve this work")); }
            rt.save_live_turn_context_disk_only(tid, &layout.inbox, &holder, role,
                snap.workspace_cwd.as_deref(), snap.checkpoints.len(), layout.journal_len, &messages);
            let (continued, _) = assemble();
            assert!(continued == messages, "continuing must preserve the full directed input exactly once");
        }
        assert_eq!(rt.store.replay(&rt.store.journal_path(tid)), before);
        assert_eq!(rt.read_agent_inbox_unread(&holder, false).len(), 4);
        let (mut live, mut layout) = assemble();
        let prefix = live.clone();
        let journal = rt.store.journal_path(tid);
        rt.store.append(&journal, "task.started", BTreeMap::new()).unwrap();
        let directed = ha_operators::fsm::object_coupling_table::SWARM_DIRECTED_INPUT;
        rt.record_task_input_with_event_id(tid, "next-step-change", directed, None, &[], false, None).unwrap();
        rt.store.append(&journal, "tool.result", BTreeMap::from([("text".into(), json!("x".repeat(70000)))])).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut live, &budget, None).unwrap();
        assert!(live.starts_with(&prefix) && live.last().unwrap().content.contains("next-step-change"));
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut live, &budget, None).unwrap();
        assert_eq!(live.len(), prefix.len() + 1);
        assert!(rt.has_unconsumed_midturn_input(tid));
        rt.confirm_inbox_notices(tid, &holder, &mut layout.inbox).unwrap();
        assert!(!rt.has_unconsumed_midturn_input(tid));
        rt.record_task_input_with_event_id(tid, "pending-user", "user", None, &[], false, None).unwrap();
        rt.record_task_input_with_event_id(tid, "after-user", directed, None, &[], false, None).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut live, &budget, None).unwrap();
        rt.confirm_inbox_notices(tid, &holder, &mut layout.inbox).unwrap();
        assert!(rt.has_unconsumed_midturn_input(tid), "a newer Agent instruction cannot consume a pending user input");
        rt.clear_live_turn_context(tid);
        let (rebuilt, _) = assemble();
        let text = serde_json::to_string(&rebuilt).unwrap();
        assert!(text.contains("pending-user") && !text.contains("after-user") && !text.contains("next-step-change"));
        assert!(!text.contains("swarm.board(seqs=[17])"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_board_batches_recover_only_original_recipient_titles_once() {
        struct Root(std::path::PathBuf);
        impl Drop for Root {
            fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); }
        }
        let dir = Root(std::env::temp_dir().join(format!("ha-old-board-{}", uuid::Uuid::new_v4())));
        let start = || KernelRuntime::new(ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.0.clone()), provider: Some("fake".into()), ..Default::default()
        })), true);
        let rt = start();
        let holder = "old-board:implicit".to_string();
        let role = ConsoleAgentRole::Implicit;
        let snap = rt.create_task(TaskCreateInput {
            title: "Legacy Board".into(), directive: "inspect".into(),
            agent_key: Some(holder.clone()), initial_owner: Some(holder.clone()),
            project_id: Some("old-board".into()), task_kind: Some(TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let tid = &snap.task_id;
        for (i, recipient) in ["all", "leader", "other", "all", "leader", "other", "all", "all"].iter().enumerate() {
            rt.store.append(&rt.swarm_board_path(tid), "swarm.board_message", BTreeMap::from([
                ("fromName".into(), json!(format!("sender-{}", i + 1))),
                ("fromRole".into(), json!("worker")), ("kind".into(), json!("status")),
                ("text".into(), json!("BOARD-PRIVATE")), ("mentions".into(), json!([recipient])),
            ])).unwrap();
        }
        // The old turn-end catch-up advanced its cursor BEFORE writing task.input.
        // The watchdog monitor advanced it AFTER writing task.input.
        rt.record_task_input_with_event_id(tid, "BOARD-PRIVATE", "legacy_untagged", None, &[], false,
            Some(&format!("board:{tid}:2:{tid}"))).unwrap();
        rt.record_task_board_cursor(tid, 1).unwrap();
        rt.record_task_board_cursor(tid, 4).unwrap();
        let catchup = rt.record_task_input_with_event_id(tid, "BOARD-PRIVATE", "comm_send", None, &[], false,
            Some(&format!("swarm-board-catchup:{tid}:4"))).unwrap().unwrap();
        rt.record_task_input_with_event_id(tid, "BOARD-PRIVATE", "legacy_untagged", None, &[], false,
            Some(&format!("board-monitor:{tid}:7:{tid}"))).unwrap();
        rt.record_task_board_cursor(tid, 7).unwrap();
        rt.store.append(&rt.store.journal_path(tid), "task.updated",
            BTreeMap::from([("wakeOnBoard".into(), json!("any"))])).unwrap();
        drop(rt);
        let rt = start();
        let budget = Budget::for_window(131072, 0, &[]);
        let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut messages, &budget, None).unwrap();
        let text = serde_json::to_string(&messages).unwrap();
        assert!(!text.contains("BOARD-PRIVATE"));
        for seq in 1..=8 {
            assert_eq!(text.matches(&format!("swarm.board(seqs=[{seq}])")).count(),
                usize::from([2, 4, 5, 7].contains(&seq)), "Board #{seq}");
        }
        // Discard the unconfirmed preview and retry in a window that fits only
        // the first monitor title. The second must survive another restart.
        let mut narrow = Budget::for_window(131072, 0, &[]);
        narrow.trigger = budget.tokens(&messages[..messages.len() - 1]) + 1;
        let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut messages, &narrow, None).unwrap();
        assert_eq!(layout.inbox.task_input_seq, catchup.seq);
        assert!(messages.last().unwrap().content.contains("swarm.board(seqs=[5])"));
        rt.confirm_inbox_notices(tid, &holder, &mut layout.inbox).unwrap();
        drop(rt);
        let rt = start();
        let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut messages, &budget, None).unwrap();
        let tail = serde_json::to_string(&messages[layout.frozen_len..]).unwrap();
        assert_eq!(tail.matches("swarm.board(seqs=[").count(), 1);
        assert!(tail.contains("swarm.board(seqs=[7])"));
        rt.confirm_inbox_notices(tid, &holder, &mut layout.inbox).unwrap();
        // A delayed delivery for an older sequence can overlap the confirmed
        // monitor batch while another lower sequence was never presented.
        for seq in [5, 3] {
            rt.record_task_input_with_event_id(tid, &KernelRuntime::board_notice(seq), SWARM_BOARD_INPUT,
                None, &[], false, Some(&format!("board:{tid}:{seq}:{tid}"))).unwrap();
        }
        drop(rt);
        let rt = start();
        let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut messages, &budget, None).unwrap();
        let delta = serde_json::to_string(&messages[layout.frozen_len..]).unwrap();
        assert_eq!(delta.matches("swarm.board(seqs=[3])").count(), 1);
        assert!(!delta.contains("swarm.board(seqs=[5])"));
        rt.confirm_inbox_notices(tid, &holder, &mut layout.inbox).unwrap();
        drop(rt);
        let rt = start();
        let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut messages, &budget, None).unwrap();
        assert!(messages[layout.frozen_len..].iter().all(|m|
            !m.content.contains("swarm.board(seqs=[") && !m.content.contains("BOARD-PRIVATE")));
    }

    #[test]
    fn notification_refresh_keeps_first_and_incremental_titles_and_paired_tools() {
        let dir = std::env::temp_dir().join(format!("ha-inbox-refresh-{}", uuid::Uuid::new_v4()));
        let rt = KernelRuntime::new(ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
        })), true);
        let holder = "refresh:implicit".to_owned();
        let role = ConsoleAgentRole::Implicit;
        let tools = KernelRuntime::resolve_tools_for_role(role, None);
        let snap = rt.create_task(TaskCreateInput {
            title: "Refresh".into(), directive: "real instruction".into(),
            agent_key: Some(holder.clone()), initial_owner: Some(holder.clone()),
            project_id: Some("refresh".into()), task_kind: Some(TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let tid = &snap.task_id;
        let (mut messages, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.send_agent_comm("peer", &holder, "first", "secret").unwrap();
        rt.append_inbox_notices(&holder, &tools, &mut layout.inbox, &mut messages);
        messages.push(ModelMessage {
            role: MessageRole::Assistant, content: String::new(), images: vec![], tool_call_id: None,
            tool_calls: vec![ToolCall { call_id: "call-1".into(), name: "swarm.list".into(), arguments: BTreeMap::new() }],
        });
        messages.push(ModelMessage {
            role: MessageRole::Tool, content: "tool result".into(), images: vec![],
            tool_calls: vec![], tool_call_id: Some("call-1".into()),
        });
        rt.send_agent_comm("peer", &holder, "later", "secret").unwrap();
        rt.append_inbox_notices(&holder, &tools, &mut layout.inbox, &mut messages);
        let expected = messages.clone();
        messages[0].content.push_str("obsolete profile");
        rt.save_live_turn_context_disk_only(tid, &layout.inbox, &holder, role,
            snap.workspace_cwd.as_deref(), snap.checkpoints.len(), layout.journal_len, &messages);
        let (mut restored, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_inbox_notices(&holder, &tools, &mut layout.inbox, &mut restored);
        assert_eq!(restored.len(), expected.len());
        assert!(restored == expected, "fresh prefix and all live messages must survive");
        assert_eq!(rt.read_agent_inbox_unread(&holder, false).len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_live_context_drops_generated_inbox_bodies_on_continue_and_refresh() {
        let dir = std::env::temp_dir().join(format!("ha-inbox-upgrade-{}", uuid::Uuid::new_v4()));
        let rt = KernelRuntime::new(ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
        })), true);
        let holder = "upgrade:implicit".to_owned();
        let role = ConsoleAgentRole::Implicit;
        let directive = "<unread-inbox count=\"1\">\n- [来自 a · real] preserve user input\n</unread-inbox>";
        let snap = rt.create_task(TaskCreateInput {
            title: "Inbox upgrade".into(), directive: directive.into(),
            agent_key: Some(holder.clone()), initial_owner: Some(holder.clone()),
            project_id: Some("upgrade".into()), task_kind: Some(TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let tid = &snap.task_id;
        for refresh in [false, true] {
            let (mut prefix, layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
            if refresh { prefix[0].content.push_str("old profile"); }
            let mut saved = serde_json::to_value(prefix).unwrap();
            saved.as_array_mut().unwrap().extend([
                json!({"role":"assistant","content":"continue this work"}),
                json!({"role":"user","content":"<unread-inbox count=\"1\">\n- [来自 x · message] LEGACY-BODY\n</unread-inbox>"}),
                json!({"role":"user","content":"<swarm-updates>\n## Swarm 异步回调与通知（共 1 项 · 已在轮次入口自动出队核销，无需调用 inbox 工具）\n- LEGACY-BODY\n</swarm-updates>"}),
            ]);
            let old = json!({"holder":holder,"role":role,"workspaceCwd":snap.workspace_cwd,
                "checkpointCount":snap.checkpoints.len(),"seenJournalLen":layout.journal_len,"messages":saved});
            std::fs::write(rt.live_turn_context_path(tid), old.to_string()).unwrap();
            let (restored, _) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
            assert!(restored.iter().any(|m| m.content == directive));
            assert!(restored.iter().any(|m| m.content == "continue this work"));
            assert!(!restored.iter().any(|m| m.content.contains("LEGACY-BODY")));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejected_delivery_context_contains_the_submitted_result_and_exact_reason() {
        let dir = std::env::temp_dir().join(format!(
            "ha-rejection-context-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let worker = "reject-context:worker";
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "Rejected worker delivery".into(),
                    directive: "Repair the requested behavior".into(),
                    project_id: Some("reject-context".into()),
                    manager_id: Some("reject-context:manager".into()),
                    agent_key: Some(worker.into()),
                    initial_owner: Some(worker.into()),
                    task_kind: Some(TaskKind::Fast),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let journal = rt.store.journal_path(&task.task_id);
        let mut submitted = BTreeMap::new();
        submitted.insert("checkpointId".into(), Value::String("worker-result-1".into()));
        submitted.insert("outcome".into(), Value::String("succeeded".into()));
        submitted.insert("title".into(), Value::String("Submitted result".into()));
        submitted.insert("summary".into(), Value::String("result summary".into()));
        submitted.insert("detail".into(), Value::String("delivered implementation details".into()));
        submitted.insert("taskStatus".into(), serde_json::to_value(TaskStatus::ReadyForReview).unwrap());
        submitted.insert("taskStage".into(), serde_json::to_value(TaskStage::Executing).unwrap());
        rt.store.append(&journal, "checkpoint", submitted).unwrap();
        let mut rejected = BTreeMap::new();
        rejected.insert("deliveryEventId".into(), Value::String("worker-result-1".into()));
        rejected.insert("deliveryVersion".into(), Value::from(1));
        rejected.insert("nextDeliveryVersion".into(), Value::from(2));
        rejected.insert("reason".into(), Value::String("Keep the API shape and fix the null case.".into()));
        rt.store.append(&journal, "task.rejected", rejected).unwrap();
        let snapshot = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
        let (messages, _) = rt.assemble_turn_context(
            &task.task_id,
            &snapshot,
            &worker.to_string(),
            ConsoleAgentRole::Implicit,
        ).unwrap();
        let context = messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(context.contains("Keep the API shape and fix the null case."), "exact rejection feedback missing: {context}");
        assert!(context.contains("delivered implementation details"), "submitted result missing: {context}");
        assert!(context.contains("Repair the requested behavior"), "original task directive missing: {context}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notifications_are_burned_after_reading_on_refresh_and_rebuild_without_hiding_human_decisions() {
        struct Root(std::path::PathBuf);
        impl Drop for Root {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        let dir = Root(std::env::temp_dir().join(format!("ha-burn-notif-{}", uuid::Uuid::new_v4())));
        let rt = KernelRuntime::new(ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.0.clone()), provider: Some("fake".into()), ..Default::default()
        })), true);
        let holder = "burn-notif:implicit".to_owned();
        let role = ConsoleAgentRole::Implicit;
        let snap = rt.create_task(TaskCreateInput {
            title: "Burn notifications".into(), directive: "Coordinate".into(),
            agent_key: Some(holder.clone()), initial_owner: Some(holder.clone()),
            project_id: Some("burn-notif".into()), task_kind: Some(TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let tid = &snap.task_id;
        rt.record_task_input_with_event_id(tid, "NOTIFY-COMM-1", "comm_send", None, &[], false, Some("ev-comm-1")).unwrap();
        rt.record_task_input_with_event_id(tid, "NOTIFY-TIMER-1", "timer", None, &[], false, Some("ev-timer-1")).unwrap();
        rt.record_task_input_with_event_id(tid, "NOTIFY-OUTCOME-1", "task_outcome", None, &[], false, Some("ev-out-1")).unwrap();
        rt.record_task_input_with_event_id(tid, "HUMAN-KEEP-1", "user", None, &[], false, Some("ev-human-1")).unwrap();
        let budget = Budget::for_window(131072, 0, &[]);

        let (mut msgs1, mut layout1) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout1, &mut msgs1, &budget, None).unwrap();
        let s1 = serde_json::to_string(&msgs1).unwrap();
        assert!(s1.contains("NOTIFY-COMM-1") && s1.contains("NOTIFY-TIMER-1")
            && s1.contains("NOTIFY-OUTCOME-1") && s1.contains("HUMAN-KEEP-1"));
        assert_eq!(rt.has_unconsumed_midturn_input(tid), true);

        rt.confirm_inbox_notices(tid, &holder, &mut layout1.inbox).unwrap();
        // Simulate assistant work + obsolete prefix on Resume::Refresh
        let mut live_msgs = msgs1.clone();
        live_msgs[0].content.push_str("\nobsolete-prefix");
        live_msgs.push(ModelMessage {
            role: MessageRole::Assistant, content: "digested notifications".into(),
            images: vec![], tool_calls: vec![], tool_call_id: None,
        });
        rt.save_live_turn_context_disk_only(tid, &layout1.inbox, &holder, role,
            snap.workspace_cwd.as_deref(), snap.checkpoints.len(), layout1.journal_len, &live_msgs);

        let (mut refreshed, mut layout_refreshed) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout_refreshed, &mut refreshed, &budget, None).unwrap();
        let s_refreshed = serde_json::to_string(&refreshed).unwrap();
        assert!(!s_refreshed.contains("NOTIFY-COMM-1"), "burned comm_send must not replay on Refresh: {s_refreshed}");
        assert!(!s_refreshed.contains("NOTIFY-TIMER-1"), "burned timer must not replay on Refresh: {s_refreshed}");
        assert_eq!(
            s_refreshed.matches("NOTIFY-OUTCOME-1").count(),
            1,
            "burned live task_outcome must never be re-injected on Refresh: {s_refreshed}"
        );
        let tail_after_assistant = refreshed
            .iter()
            .skip_while(|m| m.role != MessageRole::Assistant)
            .skip(1)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !tail_after_assistant.contains("NOTIFY-OUTCOME-1"),
            "burned task_outcome must not reappear at tail after assistant on Refresh: {tail_after_assistant}"
        );
        assert!(s_refreshed.contains("HUMAN-KEEP-1"), "human decision must remain intact on Refresh");

        // Resume::Rebuild must also never replay burned notifications
        rt.clear_live_turn_context(tid);
        let (mut rebuilt, mut layout_rebuilt) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout_rebuilt, &mut rebuilt, &budget, None).unwrap();
        let s_rebuilt = serde_json::to_string(&rebuilt).unwrap();
        assert!(!s_rebuilt.contains("NOTIFY-COMM-1"), "burned comm_send must not replay on Rebuild");
        assert!(!s_rebuilt.contains("NOTIFY-TIMER-1"), "burned timer must not replay on Rebuild");
        assert!(!s_rebuilt.contains("NOTIFY-OUTCOME-1"), "burned task_outcome must not replay on Rebuild");
        assert!(s_rebuilt.contains("HUMAN-KEEP-1"), "human decision must survive cold Rebuild");

        // Fresh unpresented notifications after confirm MUST still be delivered once
        rt.record_task_input_with_event_id(tid, "NOTIFY-OUTCOME-2", "task_outcome", None, &[], false, Some("ev-out-2")).unwrap();
        rt.record_task_input_with_event_id(tid, "NOTIFY-COMM-2", "comm_send", None, &[], false, Some("ev-comm-2")).unwrap();
        let (mut next_msgs, mut next_layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut next_layout, &mut next_msgs, &budget, None).unwrap();
        let s_next = serde_json::to_string(&next_msgs).unwrap();
        assert!(s_next.contains("NOTIFY-OUTCOME-2") && s_next.contains("NOTIFY-COMM-2"));
        assert!(!s_next.contains("NOTIFY-OUTCOME-1") && !s_next.contains("NOTIFY-COMM-1"));
    }

    #[test]
    fn board_monitor_delivery_tolerates_concurrent_cursor_advance_and_keeps_missing_history_strict() {
        let dir = std::env::temp_dir().join(format!("ha-board-race-{}", uuid::Uuid::new_v4()));
        let rt = KernelRuntime::new(
            ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let holder = "race-proj:implicit".to_string();
        let role = ConsoleAgentRole::Implicit;
        let snap = rt
            .create_task(
                TaskCreateInput {
                    title: "Race Test".into(),
                    directive: "check".into(),
                    agent_key: Some(holder.clone()),
                    initial_owner: Some(holder.clone()),
                    project_id: Some("race-proj".into()),
                    task_kind: Some(TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = &snap.task_id;
        for seq in 1..=25 {
            rt.store
                .append(
                    &rt.swarm_board_path(tid),
                    "swarm.board_message",
                    BTreeMap::from([
                        ("fromName".into(), json!(format!("worker-{seq}"))),
                        ("fromRole".into(), json!("worker")),
                        ("kind".into(), json!("status")),
                        ("text".into(), json!(format!("msg-{seq}"))),
                        ("mentions".into(), json!(["all"])),
                    ]),
                )
                .unwrap();
        }
        rt.record_task_board_cursor(tid, 24).unwrap();

        // Scenario 1: direct delivery (#25) + cursor 25 raced ahead of board-monitor (#25).
        rt.record_task_input_with_event_id(
            tid,
            &KernelRuntime::board_notice(25),
            SWARM_BOARD_INPUT,
            None,
            &[],
            false,
            Some(&format!("board:{tid}:25:{tid}")),
        )
        .unwrap();
        rt.record_task_board_cursor(tid, 25).unwrap();
        let mon25 = rt
            .record_task_input_with_event_id(
                tid,
                &KernelRuntime::board_notice(25),
                SWARM_BOARD_INPUT,
                None,
                &[],
                false,
                Some(&format!("board-monitor:{tid}:25:{tid}")),
            )
            .unwrap()
            .unwrap();

        let budget = Budget::for_window(131072, 0, &[]);
        let (mut msgs, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout, &mut msgs, &budget, None)
            .unwrap();
        let body = serde_json::to_string(&msgs).unwrap();
        assert_eq!(body.matches("swarm.board(seqs=[25])").count(), 1);
        assert_eq!(layout.inbox.task_input_seq, mon25.seq);
        rt.confirm_inbox_notices(tid, &holder, &mut layout.inbox).unwrap();

        // Scenario 2: higher cursor (#26) arrived before another stale monitor (#25).
        rt.record_task_board_cursor(tid, 26).unwrap();
        rt.record_task_input_with_event_id(
            tid,
            &KernelRuntime::board_notice(25),
            SWARM_BOARD_INPUT,
            None,
            &[],
            false,
            Some(&format!("board-monitor:{tid}:25:{tid}")),
        )
        .unwrap();
        let (mut msgs2, mut layout2) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout2, &mut msgs2, &budget, None)
            .unwrap();

        // Scenario 3: wakeOnBoard changed to "mentions" after #25 was seen; stale monitor (#25)
        // finds no matching #25 now, so SkipAlreadyDelivered skips cleanly via board_seen.
        rt.store
            .append(
                &rt.store.journal_path(tid),
                "task.updated",
                BTreeMap::from([("wakeOnBoard".into(), json!("mentions"))]),
            )
            .unwrap();
        rt.record_task_input_with_event_id(
            tid,
            &KernelRuntime::board_notice(25),
            SWARM_BOARD_INPUT,
            None,
            &[],
            false,
            Some(&format!("board-monitor:{tid}:25:{tid}")),
        )
        .unwrap();
        let (mut msgs3, mut layout3) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        rt.append_pending_swarm_inputs(tid, &mut layout3, &mut msgs3, &budget, None)
            .unwrap();

        // Scenario 4: genuine missing Board history (#99 never written and never seen) still fails loudly.
        rt.record_task_input_with_event_id(
            tid,
            &KernelRuntime::board_notice(99),
            SWARM_BOARD_INPUT,
            None,
            &[],
            false,
            Some(&format!("board-monitor:{tid}:99:{tid}")),
        )
        .unwrap();
        let (mut msgs4, mut layout4) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        let err = rt
            .append_pending_swarm_inputs(tid, &mut layout4, &mut msgs4, &budget, None)
            .unwrap_err();
        assert!(err.to_string().contains("missing Board history through #99"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agy_context_stages_images_and_embeds_paths_in_prompt_and_resume_delta() {
        let dir = std::env::temp_dir().join(format!("ha-agy-imgs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let holder = "agy-img-proj:explicit".to_string();
        let role = ConsoleAgentRole::Explicit;
        let img = ha_types::ImageAttachment {
            id: Some("img-1".into()),
            name: Some("screen.png".into()),
            mime_type: "image/png".into(),
            data_url: "data:image/png;base64,iVBORw0K".into(),
            size_bytes: Some(6),
        };
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "Inspect screenshot".into(),
                    directive: "看这张图".into(),
                    agent_key: Some(holder.clone()),
                    initial_owner: Some(holder.clone()),
                    project_id: Some("agy-img-proj".into()),
                    images: vec![img.clone()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = &created.snapshot.task_id;
        let ep = ha_types::ModelEndpointConfig {
            protocol: ha_types::ProviderProtocol::Responses,
            base_url: "agy-cli://humanagent".into(),
            api_key: None,
            model: "gemini-4-neon-medium".into(),
            timeout_ms: None,
            first_response_timeout_ms: 60_000,
            extra_headers: BTreeMap::new(),
            reasoning_effort: None,
        };

        // 1. Full prompt render stages the image under data_root/artifacts/agy-images/<tid> and preserves msg.images
        let (mut msgs, mut layout) = rt
            .assemble_turn_context(tid, &created.snapshot, &holder, role)
            .unwrap();
        let req = rt
            .prepare_agy_context(tid, &created.snapshot, &holder, "agy-humanagent", &ep, "humanagent", &mut layout, &mut msgs, None)
            .unwrap();
        let expected_prefix = dir.join("artifacts").join("agy-images").join(tid);
        assert!(
            req.payload.contains(&expected_prefix.display().to_string())
                && req.payload.contains("screen.png"),
            "full AGY payload must reference staged image path: {}",
            req.payload
        );
        let staged_files: Vec<_> = std::fs::read_dir(&expected_prefix)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(staged_files.len(), 1);
        assert_eq!(
            std::fs::read(staged_files[0].path()).unwrap(),
            ha_types::base64_decode("iVBORw0K").unwrap()
        );
        assert!(msgs.iter().any(|m| !m.images.is_empty()), "original msg.images must remain intact for failover");

        // 2. Steer / follow-up image on an existing AGY session appears in resume delta
        let scope = crate::agy_backend::resolve_agy_session_scope(
            &holder,
            tid,
            false,
            None,
        );
        let sess_path = crate::agy_backend::agy_session_path(&dir, scope);
        std::fs::create_dir_all(sess_path.parent().unwrap()).unwrap();
        let rec = crate::agy_backend::AgySessionRecord {
            provider_id: "agy-humanagent".into(),
            readonly: false,
            conversation_id: "agy-sess-1".into(),
            model: ep.model.clone(),
            prompt_mode: "humanagent".into(),
            cwd: dir.display().to_string(),
            cumulative_tokens: 100,
            turn_count: 1,
            updated_at: "2026-12-15T00:00:00Z".into(),
            last_task_id: Some(tid.clone()),
        };
        std::fs::write(&sess_path, serde_json::to_string(&rec).unwrap()).unwrap();

        let steer_img = ha_types::ImageAttachment {
            id: Some("img-2".into()),
            name: Some("steer.jpg".into()),
            mime_type: "image/jpeg".into(),
            data_url: "data:image/jpeg;base64,/9j/".into(),
            size_bytes: Some(3),
        };
        rt.record_task_input_with_event_id(
            tid,
            "看新图重做",
            "steer",
            Some("看新图重做"),
            &[steer_img],
            false,
            Some("steer-img-ev-1"),
        )
        .unwrap();
        let snap2 = rt.store.rebuild_task_snapshot(tid).unwrap();
        let (mut msgs2, mut layout2) = rt.assemble_turn_context(tid, &snap2, &holder, role).unwrap();
        let req2 = rt
            .prepare_agy_context(tid, &snap2, &holder, "agy-humanagent", &ep, "humanagent", &mut layout2, &mut msgs2, None)
            .unwrap();
        assert!(req2.resume.is_some());
        assert!(
            req2.payload.contains(&expected_prefix.display().to_string())
                && req2.payload.contains("steer.jpg"),
            "resume delta must include newly attached steer image path: {}",
            req2.payload
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl KernelRuntime {
    /// Role-only catalogue for clients without a task or node context.
    pub fn resolve_tools_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
    ) -> Vec<ToolDefinition> {
        ha_operators::fsm::resolve_role_tool_definitions(role, subagent_role)
    }

    pub(super) fn turn_tool_policy(
        &self,
        role: ConsoleAgentRole,
        task: Option<&TaskSnapshot>,
    ) -> ha_operators::fsm::TurnToolPolicy {
        ha_operators::fsm::resolve_turn_tool_policy(&ha_operators::fsm::TurnToolPolicyInput {
            role,
            subagent_role: task.and_then(|s| s.subagent_role),
            is_design_agent: task.is_some_and(|s| s.is_design_member()),
            write_scope: task.map_or(&[], |s| s.write_scope.as_slice()),
            is_active_ceo_node: self.is_active_ceo_node(),
        })
    }

    /// Single source of truth for static system prompt assembly (role prompt + workspace overlay).
    pub fn assemble_static_prompt_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
    ) -> String {
        let role_prompt = ha_config::prompt_profile(role, subagent_role).prompt.trim();
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        ha_operators::context_op::assemble_static_system_prompt_with_skills(
            role_prompt,
            workspace_cwd,
            routed_skills,
        )
    }

    /// Read-only debug context projection produced by the exact same runtime assembly functions
    /// used during live turn execution (fixes BUG-proj-787818a8-0024).
    pub fn debug_context_projection(
        &self,
        agent_key: &str,
        latest_task: Option<&crate::ProjectedTask>,
    ) -> AgentDebugContextProjection {
        let role = ConsoleAgentRole::from_agent_key(agent_key);
        let subagent_role = latest_task.and_then(|t| t.snapshot.subagent_role);
        let effective_cwd = latest_task
            .and_then(|t| t.snapshot.workspace_cwd.clone())
            .or_else(|| Some(self.config.agent_cwd.display().to_string()));
        let role_prompt = ha_config::prompt_profile(role, subagent_role)
            .prompt
            .trim()
            .to_owned();
        let system_prompt =
            Self::assemble_static_prompt_for_role(role, subagent_role, effective_cwd.as_deref());
        let tools = self
            .turn_tool_policy(role, latest_task.map(|t| &t.snapshot))
            .tools;
        AgentDebugContextProjection {
            role,
            system_prompt,
            role_prompt,
            tools,
            effective_cwd,
        }
    }

    pub(crate) fn assemble_turn_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
    ) -> Result<(Vec<ModelMessage>, TurnLayout), ha_types::KernelError> {
        self.assemble_context(task_id, snap, holder, role, None)
    }

    fn assemble_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
        candidate: Option<ha_store::CheckpointTail>,
    ) -> Result<(Vec<ModelMessage>, TurnLayout), ha_types::KernelError> {
        let journal_entries = self.store.replay(&self.store.journal_path(task_id));
        let recipient = snap.agent_key.as_deref().unwrap_or(holder);
        let mail = std::cell::OnceCell::new();
        let mail_history = || mail.get_or_init(|| self.comm_inbox_history(recipient)).as_slice();
        // The reducer uses the first input only when the creation directive is empty.
        let directive_source = journal_entries.iter().find(|e| {
            let key = match e.kind.as_str() {
                "task.created" | "task.updated" => "directive",
                "task.input" => "text",
                _ => return false,
            };
            e.data.get(key).and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
        });
        let directive = if directive_source.filter(|e| e.kind == "task.input"
            && e.data.get("text").and_then(Value::as_str) == Some(snap.directive.as_str()))
            .map(task_input_spec).transpose()?.is_some_and(|spec| spec.live_delivery) {
            ""
        } else if directive_source.is_some_and(|e| {
            let key = if e.kind == "task.input" { "text" } else { "directive" };
            e.data.get(key).and_then(Value::as_str) == Some(snap.directive.as_str())
                && legacy_mail_wake(e, snap.directive.trim(), recipient, mail_history)
        }) { LEGACY_WAKE_NOTICE } else { &snap.directive };
        let journal_len_at_start = journal_entries.len();
        use ha_operators::context_op::{build_memory_reference_message, layers::*, turn_history};
        let mut layers = Layers::default();
        let (prefix_rules, tail_rules) = turn_sections();
        let system = Self::assemble_static_prompt_for_role(
            role,
            snap.subagent_role,
            snap.workspace_cwd.as_deref(),
        );
        layers.put(Layer::System, system, vec![]);
        if snap.subagent_role.is_none() {
            let memory = self.build_scoped_core_memory_prompt(role, snap.project_id.as_deref());
            if let Some(message) = build_memory_reference_message(&memory) {
                layers.put(Layer::Memory, message, vec![]);
            }
            if let Some(message) = self.build_explicit_persona_and_user_prompt(role) {
                layers.put(Layer::Persona, message, vec![]);
            }
        }
        layers.put(
            Layer::Directive,
            directive.to_owned(),
            snap.images.clone(),
        );
        let history_boundary =
            ha_operators::context_op::committed_boundary(&snap.checkpoints, &journal_entries);
        let (history, handoff) = if candidate.is_some() {
            let current = snap.checkpoint.as_ref().expect("prepared handoff");
            (Some(ha_operators::context_op::render_handoff(&snap.checkpoints, current)), Some(current))
        } else {
            turn_history(&snap.checkpoints, history_boundary, &journal_entries)
        };
        let has_handoff = handoff.is_some();
        if let Some(message) = history {
            layers.put(Layer::Checkpoints, message, vec![]);
        }
        let mut messages = layers.compose(prefix_rules, vec![]);
        let mut layout = TurnLayout {
            inbox: crate::inbox::InboxNotices::from_journal(&journal_entries, holder)?,
            journal_len: journal_len_at_start,
            checkpoint_count: snap.checkpoints.len(),
            input_scan_seq: 0,
            frozen_len: messages.len(),
            history_boundary,
            has_handoff,
            token_cursor: Default::default(),
            retained_steps: 0,
            resume_prompt: None,
            latest_instruction: directive.to_owned(),
        };
        let mut journal_scan_start = 0;
        let mut live = vec![];
        let mut resumed_live = false;
        if let Some(mut ctx) = candidate.is_none().then(|| self.take_live_turn_context(task_id)).flatten() {
            let seen = ctx.seen_journal_len;
            let valid = ctx.holder == *holder
                && ctx.role == role
                && ctx.workspace_cwd == snap.workspace_cwd
                && !ctx.messages.is_empty()
                && seen <= journal_len_at_start
                && !(has_handoff && journal_entries[seen..].iter().any(|e| e.kind == "checkpoint"));
            let completed = journal_entries
                .iter()
                .take(seen)
                .rev()
                .find_map(|entry| completion_boundary(entry).transpose())
                .transpose()?
                .unwrap_or(false);
            let same = ctx.messages.starts_with(&messages)
                && ctx.checkpoint_count == snap.checkpoints.len();
            match resume(
                valid,
                snap.status,
                snap.stage,
                snap.archived,
                completed,
                same,
            ) {
                Resume::Continue => {
                    journal_scan_start = seen;
                    resumed_live = true;
                    live = ctx.messages.split_off(messages.len());
                }
                Resume::Refresh => {
                    // Never retain a stale system, directive, memory or checkpoint block.
                    // A still-active assistant's work and tool results remain paired.
                    let first_assistant = ctx
                        .messages
                        .iter()
                        .position(|m| m.role == MessageRole::Assistant)
                        .unwrap_or(ctx.messages.len());
                    if let Some(inbox) = &mut ctx.inbox {
                        let mut directed = Vec::new();
                        inbox.leading.retain_mut(|position| {
                            let Some(notice) = ctx.messages[..first_assistant].get(*position) else {
                                return false;
                            };
                            if notice.role != MessageRole::User {
                                return false;
                            }
                            let next = messages.len() + live.len();
                            if inbox.directed_positions.contains(position) {
                                directed.push(next);
                            }
                            *position = next;
                            live.push(notice.clone());
                            true
                        });
                        // User layers can follow retained assistant/tool pairs.
                        // Replay those layers from their sources exactly once.
                        for (index, message) in ctx.messages.into_iter().enumerate().skip(first_assistant) {
                            if inbox.rebuilt_positions.contains(&index) {
                                continue;
                            }
                            if inbox.directed_positions.contains(&index) {
                                directed.push(messages.len() + live.len());
                            }
                            live.push(message);
                        }
                        inbox.directed_positions = directed;
                        inbox.rebuilt_positions.clear();
                    } else {
                        live.extend(ctx.messages.into_iter().skip(first_assistant));
                    }
                }
                Resume::Rebuild => {}
            }
            if let Some(inbox) = ctx.inbox {
                if !live.is_empty() {
                    layout.inbox.merge_live(inbox);
                }
            } else {
                live.retain(|msg| !legacy_inbox_notice(msg));
            }
            ha_operators::context_op::sanitize_tool_call_pairing(&mut live);
        }
        if let Some(checkpoint) = handoff {
            let restore_tail = !live.iter().any(|m| m.role == MessageRole::Assistant);
            let saved = match candidate {
                Some(tail) => Some(tail),
                None => self.store.checkpoint_tail(task_id, checkpoint, &journal_entries, restore_tail)?,
            };
            if let Some(saved) = saved {
                layout.retained_steps = saved.retained_steps;
                if saved.prompt_pending {
                    let content = ha_operators::context_op::build_compaction_resume_instruction(
                        &saved.checkpoint_id, saved.retained_steps,
                    );
                    layout.resume_prompt = Some((saved.checkpoint_id, ModelMessage {
                        role: MessageRole::User, content, images: vec![], tool_calls: vec![], tool_call_id: None,
                    }));
                }
                // A warm transcript already contains this tail. Only directed work is
                // persisted as User here; user replies are reconstructed by the Journal.
                for message in saved.tail {
                    if message.role == MessageRole::User {
                        layout.inbox.directed_positions.push(messages.len() + live.len());
                    }
                    live.push(message);
                }
            }
        }
        let mut followup_inputs = Vec::new();
        let mut internal_inputs = Vec::new();
        let mut active_provider_notices = Vec::new();
        // A pre-upgrade live suffix may contain a single generated wrapper mixing
        // Board bodies with human replies. Rebuild those layers from the Journal,
        // preserving the original user entries and assistant/tool pairs.
        if layout.inbox.task_input_seq == 0 && live.iter().any(|m| {
            m.role == MessageRole::User && m.content.starts_with("<latest-user-decisions count=\"")
                && journal_entries.iter().any(|e| e.kind == "task.input"
                    && task_input_spec(e).is_ok_and(|s| !s.is_human_origin)
                    && m.content.contains(&format!(" @ {}]\n", e.ts)))
        }) {
            live.retain(|m| !(m.role == MessageRole::User
                && m.content.starts_with("<latest-user-decisions count=\"")
                && m.content.ends_with("\n</latest-user-decisions>")));
            journal_scan_start = 0;
        }
        for (position, entry) in journal_entries.iter().enumerate() {
            match input_source(&entry.kind) {
                None => continue,
                Some(source) if position < journal_scan_start && source != InputSource::Input => {
                    continue
                }
                Some(InputSource::Input) => {
                    let spec = task_input_spec(entry)?;
                    if spec.live_delivery { continue; }
                    if !spec.is_human_origin && entry.seq <= layout.inbox.notice_seq {
                        continue;
                    }
                    let text = entry
                        .data
                        .get("text")
                        .or_else(|| entry.data.get("directive"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if spec.is_human_origin && !text.is_empty() {
                        layout.latest_instruction = text.to_string();
                    }
                    let text = if !spec.is_human_origin && legacy_mail_wake(entry, text, recipient, mail_history) {
                        // A resumed turn can already contain this timestamped item in a
                        // mixed follow-up. Leave adjacent user input and tool data intact.
                        let original = format!("[{} @ {}]\n{text}", spec.model_tag_zh, entry.ts);
                        let replacement = format!("[{} @ {}]\n{LEGACY_WAKE_NOTICE}", spec.model_tag_zh, entry.ts);
                        for msg in &mut live {
                            if msg.role == MessageRole::User && msg.content.starts_with("<latest-user-decisions count=\"")
                                && msg.content.ends_with("\n</latest-user-decisions>") && msg.content.contains(&original)
                            {
                                msg.content = msg.content.replace(&original, &replacement);
                            }
                        }
                        LEGACY_WAKE_NOTICE
                    } else { text };
                    if position < journal_scan_start {
                        continue;
                    }
                    let images = entry
                        .data
                        .get("images")
                        .and_then(|v| {
                            serde_json::from_value::<Vec<ha_types::ImageAttachment>>(v.clone()).ok()
                        })
                        .unwrap_or_default();
                    if !text.is_empty() || !images.is_empty() {
                        if spec.is_human_origin {
                            followup_inputs.push((
                                format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                                images,
                            ));
                        } else {
                            internal_inputs.push((
                                format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                                images,
                            ));
                            layout.inbox.notice_seq = layout.inbox.notice_seq.max(entry.seq);
                            layout.inbox.pending = true;
                        }
                    }
                }
                Some(InputSource::Wake) => {
                    if entry.seq <= layout.inbox.notice_seq {
                        continue;
                    }
                    if let Some(txt) = entry
                        .data
                        .get("nudge")
                        .or_else(|| entry.data.get("directive"))
                        .and_then(|v| v.as_str())
                    {
                        let t = txt.trim();
                        if !t.is_empty() {
                            internal_inputs
                                .push((format!("[框架自愈唤醒 @ {}]\n{}", entry.ts, t), vec![]));
                            layout.inbox.notice_seq = layout.inbox.notice_seq.max(entry.seq);
                            layout.inbox.pending = true;
                        }
                    }
                }
                Some(InputSource::Provider) => {
                    let child_tid = entry
                        .data
                        .get("childTaskId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let still_failed = if child_tid.is_empty() {
                        false
                    } else {
                        self.get_task(child_tid)
                            .map(|p| {
                                !p.snapshot.archived
                                    && p.snapshot.status == ha_types::TaskStatus::Failed
                                    && p.snapshot.stage != Some(ha_types::TaskStage::Closed)
                            })
                            .unwrap_or(false)
                    };
                    if still_failed {
                        if let Some(txt) = entry.data.get("text").and_then(|v| v.as_str()) {
                            active_provider_notices.push(txt.trim().to_string());
                        }
                    }
                }
            }
        }
        // BUG-0033: a refused capability approval hands the executor a notice when no agent layer
        // can grant what the guard refused. It never becomes `snap.directive` (that slot is the
        // task's original instruction), so this is the channel that carries it into the next turn.
        //
        // It reads the SNAPSHOT field, not a journal window: the refusal is appended by the approver
        // while this task holds no live turn, so every live context persisted around it brackets the
        // event, and a `journal_scan_start`-based scan would begin one entry past it and lose the
        // notice exactly on the real path. The snapshot projection also clears the field on
        // `task.input` / `task.approval_resolved`, so a decided request is never replayed as
        // "人类尚未处理". Reading snapshot state keeps this path identical for a fresh turn AND for a
        // live-resume turn (`can_resume_live`), whose reused messages predate the refusal.
        let executor_notices: Vec<String> = snap
            .executor_notice
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != snap.directive.trim())
            .map(|t| vec![format!("[运行时阻断通知]\n{t}")])
            .unwrap_or_default();
        if let Some(reason) = snap.manager_rejection_reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            let submitted_result = snap.checkpoint.as_ref().map(|checkpoint| {
                format!(
                    "提交事件：{}\n结果标题：{}\n结果摘要：{}\n结果详情：{}",
                    checkpoint.checkpoint_id,
                    checkpoint.title,
                    checkpoint.summary,
                    checkpoint.detail
                )
            }).unwrap_or_default();
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: format!(
                    "<manager-delivery-rejection delivery-version=\"{}\">\nManager 驳回了你最近提交的结果。以下是原始提交内容和 Manager 提供的修订要求。请基于该提交继续修订；不得猜测或补写未提供的要求。\n\n<submitted-result>\n{}\n</submitted-result>\n\n<manager-reason>\n{}\n</manager-reason>\n</manager-delivery-rejection>",
                    snap.delivery_version,
                    submitted_result,
                    reason
                ),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
        }
        for (layer, inputs) in [(Layer::Followup, followup_inputs), (Layer::Internal, internal_inputs)] {
            if inputs.is_empty() { continue; }
            let start = inputs.len().saturating_sub(RECENT_INPUTS);
            let mut images = Vec::new();
            let mut recent = Vec::new();
            for (text, attachments) in inputs.into_iter().skip(start) {
                recent.push(text);
                images.extend(attachments);
            }
            let content = if layer == Layer::Followup { format!(
                "<latest-user-decisions count=\"{}\">\n以下为按时间排列的最新回复与补充指令，用户的最新决定优先。\n\n{}\n</latest-user-decisions>",
                recent.len(), recent.join("\n\n")
            ) } else { format!("<runtime-inputs>\n{}\n</runtime-inputs>", recent.join("\n\n")) };
            layers.put(layer, content, images);
        }
        if !executor_notices.is_empty() {
            layers.put(Layer::Executor, format!(
                "<runtime-executor-notice count=\"{}\">\n运行时阻断通知，禁止重试被拒的命令，其余工作继续推进，收口时登记待处理项。\n{}\n</runtime-executor-notice>",
                executor_notices.len(), executor_notices.join("\n\n")
            ), vec![]);
        }
        if !active_provider_notices.is_empty() {
            layers.put(Layer::Provider, format!(
                "<runtime-provider-notice count=\"{}\">\n尚未收口的子任务 Provider 故障通知，不属于用户输入。\n{}\n</runtime-provider-notice>",
                active_provider_notices.len(), active_provider_notices.join("\n\n")
            ), vec![]);
        }
        if !resumed_live && ha_config::prompt_profile(role, snap.subagent_role).manager_diagnosis {
            let diag = self.diagnose_project_scope(snap.project_id.as_deref());
            if !diag.anomalies.is_empty()
                || (snap.turn_count > 1 && !diag.prioritized_runnable.is_empty())
            {
                let anom_lines: Vec<String> = diag
                    .anomalies
                    .iter()
                    .take(10)
                    .map(|a| {
                        format!(
                            "- [{}] {} ({:?}): {} -> {}",
                            a.kind, a.task_id, a.status, a.reason, a.recommended_action
                        )
                    })
                    .collect();
                let run_lines: Vec<String> = diag
                    .prioritized_runnable
                    .iter()
                    .take(8)
                    .enumerate()
                    .map(|(i, r)| {
                        format!(
                            "{}. {} ({:?}, bottleneck={}): {}",
                            i + 1,
                            r.task_id,
                            r.status,
                            r.bottleneck_score,
                            r.title
                        )
                    })
                    .collect();
                layers.put(Layer::Diagnosis, format!(
                        "<manager-scope-diagnosis anomalies=\"{}\" runnable=\"{}\">\n\
                        启动/恢复推理四步自检快照（请先定位状态、修复异常、再按优先级并发推进）：\n\
                        [状态统计] total={} running={} queued={} ready_for_review={} waiting={} blocked={} stopped={} failed={}\n\
                        [异常任务]\n{}\n\
                        [待执行任务排序]\n{}\n\
                        [建议并发批次] {}\n\
                        </manager-scope-diagnosis>",
                        diag.anomalies.len(),
                        diag.prioritized_runnable.len(),
                        diag.state_counts.total,
                        diag.state_counts.running,
                        diag.state_counts.queued,
                        diag.state_counts.ready_for_review,
                        diag.state_counts.waiting,
                        diag.state_counts.blocked,
                        diag.state_counts.stopped,
                        diag.state_counts.failed,
                        if anom_lines.is_empty() { "无".to_string() } else { anom_lines.join("\n") },
                        if run_lines.is_empty() { "无".to_string() } else { run_lines.join("\n") },
                        if diag.concurrent_batch_ids.is_empty() {
                            "无".to_string()
                        } else {
                            diag.concurrent_batch_ids.join(", ")
                        },
                    ),
                    vec![],
                );
            }
        }

        // Active is the first tail layer. All following projections are rebuilt
        // from authoritative input on Refresh, unlike incremental tool results.
        let projected_start = messages.len() + live.len();
        messages.extend(layers.compose(tail_rules, live));
        layout.inbox.rebuilt_positions.extend(projected_start..messages.len());
        Ok((messages, layout))
    }

    pub(crate) fn append_pending_swarm_inputs(
        &self, task_id: &str, layout: &mut TurnLayout, messages: &mut Vec<ModelMessage>,
        budget: &Budget, prompt: Option<&ModelMessage>,
    ) -> Result<usize, ha_types::KernelError> {
        let path = self.store.journal_path(task_id);
        let mut entries = self.store.replay_tail(&path, 64, 64 * 1024);
        // A long tool output or a burst of deliveries may span the tail window.
        if entries.first().is_none_or(|e| e.seq > layout.input_scan_seq + 1) {
            entries = self.store.replay(&path);
        }
        let start = entries.partition_point(|e| e.seq <= layout.input_scan_seq);
        append_swarm_inputs(self, task_id, &entries[start..], layout, messages, budget, prompt)
    }

    pub(super) fn fail_context_preparation(
        &self,
        task_id: &str,
        reason: &RetryError,
        changes: &[FileChangeRecord],
    ) {
        let failure = BTreeMap::from([
            ("code".into(), json!(reason.code)),
            ("message".into(), json!(reason.message)),
            ("retryable".into(), json!(reason.retryable)),
        ]);
        if let Err(err) =
            self.store
                .append(&self.store.journal_path(task_id), "task.failed", failure)
        {
            eprintln!("prepare context {task_id}: {reason}, journal: {err}");
        }
        self.ensure_terminal_checkpoint_and_summary(
            task_id,
            "failed",
            Some(&reason.to_string()),
            "上下文准备",
            changes,
        );
    }

    pub(super) fn prepare_agy_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider: &str,
        endpoint: &ha_types::ModelEndpointConfig,
        mode: &str,
        layout: &mut TurnLayout,
        messages: &mut Vec<ModelMessage>,
        prompt: Option<&ha_operators::context_op::layers::TransientPrompt>,
    ) -> Result<crate::agy_backend::AgyRequest, RetryError> {
        use crate::agy_backend::*;
        use ha_operators::context_op::budget::*;
        use ha_operators::fsm::approval_policy_op::{
            lookup_role_scope_and_tool, resolve_role_profile_id, ExecutionScopeKind,
        };
        let cwd = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());
        let cwd_name = cwd.display().to_string();
        let profile = resolve_role_profile_id(
            ConsoleAgentRole::from_agent_key(holder),
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let readonly = matches!(
            lookup_role_scope_and_tool(profile).execution_scope,
            ExecutionScopeKind::ReadOnly
                | ExecutionScopeKind::Global
                | ExecutionScopeKind::MemoryRootOnly
        );
        let custom = self
            .read_state()
            .provider_pool
            .get(provider)
            .and_then(|e| e.custom_system_prompt.clone());
        let session_path = match agy_session_policy(prompt.is_some() || layout.resume_message().is_some()) {
            AgySessionPolicy::Reusable => {
                let scope = resolve_agy_session_scope(
                    holder, task_id, snap.parent_task_id.is_some(), snap.subagent_role,
                );
                Some(agy_session_path(&self.config.data_root, scope))
            }
            AgySessionPolicy::Isolated => None,
        };
        let budget = Budget::new_with_threshold(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            endpoint,
            &[],
        );
        let port = self.config.port;
        let mut pressure = 0;
        let session = session_path
            .as_deref()
            .map(|path| load_reusable_agy_session(path, &endpoint.model, mode, &cwd_name, provider, readonly))
            .transpose()
            .map_err(|err| RetryError {
                code: "context.agy_session".into(),
                message: format!("无法读取 AGY 会话记录：{err}"),
                retryable: false,
            })?
            .flatten();
        let reminder = prompt.map(|p| p.message());
        let resume = layout.resume_message().cloned();
        let render = |rows: &[ModelMessage], notes: &[Option<String>], launch: Option<&ModelMessage>| {
            let join = |system| {
                rows.iter()
                    .enumerate()
                    .map(|(i, m)| (m, notes.get(i).and_then(Option::as_deref)))
                    .chain(launch.into_iter().map(|m| (m, None)))
                    .chain(reminder.as_ref().map(|m| (m, None)))
                    .filter(|(m, _)| (m.role == MessageRole::System) == system)
                    .map(|(m, note)| match note {
                        Some(n) if !m.content.trim().is_empty() => {
                            std::borrow::Cow::Owned(format!("{}\n\n{n}", m.content))
                        }
                        Some(n) => std::borrow::Cow::Owned(n.to_string()),
                        None => std::borrow::Cow::Borrowed(m.content.as_str()),
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            };
            let mut system = join(true);
            let mut user = join(false);
            if let Some(extra) = custom.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if mode == "native" {
                    user = format!("[深度客制化提示词]\n{extra}\n\n{user}");
                } else {
                    system = format!("{system}\n\n[深度客制化提示词]\n{extra}");
                }
            }
            build_agy_prompt_payload(
                mode, snap.subagent_role, readonly, task_id, holder, &cwd_name, port, &system, &user,
            )
        };
        let envelope = ModelMessage {
            content: render(&[], &[], None), role: MessageRole::System, images: vec![],
            tool_calls: vec![], tool_call_id: None,
        };
        let append_inputs = |layout: &mut TurnLayout, messages: &mut Vec<ModelMessage>| {
            self.append_pending_swarm_inputs(task_id, layout, messages, &budget, Some(&envelope))
                .map_err(|err| context_error("context.input_source", err.to_string()))
        };
        let deferred = append_inputs(layout, messages)?;
        let mut image_notes: Vec<Option<String>> = messages
            .iter()
            .enumerate()
            .map(|(idx, m)| stage_agy_message_images(&self.config.data_root, task_id, idx, &m.images))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(rec) = session.filter(|_| deferred == 0) {
            // The last user-role layer may be a checkpoint reference or a diagnostic.
            // Keep the user's instruction and the pending inputs together on resume.
            let mut delta = layout.latest_instruction.clone();
            let start = layout.frozen_len - usize::from(layout.has_handoff);
            let task_switched = rec.last_task_id.as_deref() != Some(task_id);
            for (idx, msg) in messages.iter().enumerate() {
                let note = image_notes.get(idx).and_then(Option::as_deref);
                let in_tail = idx >= start;
                if in_tail && msg.role == MessageRole::User && msg.content != layout.latest_instruction {
                    delta.push_str("\n\n");
                    delta.push_str(&msg.content);
                    if let Some(n) = note {
                        delta.push_str("\n\n");
                        delta.push_str(n);
                    }
                } else if msg.role == MessageRole::User && (in_tail || task_switched) {
                    if let Some(n) = note {
                        delta.push_str("\n\n");
                        delta.push_str(n);
                    }
                }
            }
            if task_switched {
                use ha_operators::stream_fold_op::{agy_prompt_template, AgyPromptTemplateKind};
                delta = if agy_prompt_template(mode, snap.subagent_role, readonly)
                    == AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge {
                    format!("[当前任务 ID: {task_id}，kernel-tool 端点：http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool]\n{delta}")
                } else {
                    format!("[当前任务 ID: {task_id}]\n{delta}")
                };
            }
            if budget.admits_resume(rec.cumulative_tokens, &delta) {
                return Ok(AgyRequest {
                    cwd,
                    readonly,
                    payload: delta,
                    session_path,
                    resume: Some(rec),
                });
            }
            pressure = (rec.cumulative_tokens as usize).saturating_add(estimate(&delta));
        }
        let mut payload = render(messages, &image_notes, resume.as_ref());
        let before = pressure.max(estimate(&payload)).max(
            if deferred > 0 { layout.request_tokens(&budget, messages, Some(&envelope)) + deferred } else { 0 }
        );
        if budget.decide(Stage::Live, before) == Action::Fold {
            let before_len = messages.len();
            let through = layout.fold_history(snap, messages);
            let drained = before_len.saturating_sub(messages.len());
            if drained > 0 && drained <= image_notes.len() {
                image_notes.drain(..drained);
            }
            if deferred > 0 && append_inputs(layout, messages)? > 0 {
                return Err(context_error("context.budget", "当前窗口无法完整容纳下一条协作输入"));
            }
            while image_notes.len() < messages.len() {
                let idx = image_notes.len();
                image_notes.push(stage_agy_message_images(
                    &self.config.data_root,
                    task_id,
                    idx,
                    &messages[idx].images,
                )?);
            }
            payload = render(messages, &image_notes, resume.as_ref());
            self.commit_fold(
                task_id,
                snap,
                layout,
                &budget,
                before,
                estimate(&payload),
                through,
            )?;
        }
        Ok(AgyRequest {
            cwd,
            readonly,
            payload,
            session_path,
            resume: None,
        })
    }

    pub(super) fn prepare_step_context_budget(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        keep: usize,
    ) -> Result<StepBudgetPlan, RetryError> {
        use ha_operators::context_op::{budget::*, build_live_turn_compaction_instruction};

        let budget = Budget::new_with_threshold(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            &request.endpoint,
            &request.tools,
        );
        let policy = budget.policy(self.config.checkpoint_interval_steps, keep);
        let append_inputs = |layout: &mut TurnLayout, messages: &mut Vec<ModelMessage>| {
            self.append_pending_swarm_inputs(task_id, layout, messages, &budget, prompt)
                .map_err(|err| context_error("context.input_source", err.to_string()))
        };
        // A summary request is never a delivery. Only publish speculative
        // cursors together with the normal request that carries their rows.
        let base_len = request.messages.len();
        let mut prepared = layout.clone();
        let mut deferred = append_inputs(&mut prepared, &mut request.messages)?;
        let steps_since_ckpt = layout.steps_since_checkpoint(&request.messages[..base_len]);
        let resume_tokens = layout
            .resume_message()
            .map_or(0, |m| budget.tokens_with_prompt(&[], Some(m)) - budget.tokens(&[]));

        let initial_plan = eval_messages_with_cursor(
            &policy,
            Stage::Live,
            prepared.token_cursor,
            false,
            prepared.frozen_len,
            steps_since_ckpt,
            budget.tools_tokens() + deferred + resume_tokens,
            &request.messages,
            prompt,
        )
        .map_err(|err| context_error("context.budget", err.to_string()))?;
        let before = initial_plan.estimated_tokens;
        prepared.token_cursor = initial_plan.next_cursor;
        let mut folded = false;
        let mut through: Option<String> = None;

        let final_plan = match initial_plan.action {
            PlanAction::FoldHistory => {
                through = layout
                    .fold_history(snap, &mut request.messages)
                    .map(str::to_string);
                folded = true;
                if deferred > 0 {
                    deferred = append_inputs(&mut prepared, &mut request.messages)?;
                }
                let recheck = eval_messages_with_cursor(
                    &policy,
                    Stage::Folded,
                    TokenCursor::default(),
                    true,
                    prepared.frozen_len,
                    steps_since_ckpt,
                    budget.tools_tokens() + deferred + resume_tokens,
                    &request.messages,
                    prompt,
                )
                .map_err(|err| context_error("context.budget", err.to_string()))?;
                prepared.token_cursor = recheck.next_cursor;
                if recheck.action == PlanAction::Send {
                    self.commit_fold(
                        task_id,
                        snap,
                        layout,
                        &budget,
                        before,
                        recheck.estimated_tokens,
                        through.as_deref(),
                    )?;
                }
                recheck
            }
            _ => initial_plan,
        };

        let rotation_reason = match final_plan.action {
            PlanAction::Send => {
                *layout = prepared;
                return Ok(StepBudgetPlan::Normal { folded });
            }
            PlanAction::RotateCheckpoint => final_plan
                .reason
                .unwrap_or(RotationReason::ContextThresholdExceeded),
            PlanAction::Reject => {
                return Err(context_error(
                    "context.budget",
                    final_plan
                        .message
                        .unwrap_or_else(|| "context budget rejected".into()),
                ));
            }
            PlanAction::FoldHistory => {
                return Err(context_error(
                    "context.budget",
                    "unexpected fold action after folded stage evaluation",
                ));
            }
        };

        let live_end = base_len.max(layout.frozen_len).min(request.messages.len());
        let summary_end = final_plan
            .retain_from_idx
            .unwrap_or(live_end)
            .max(layout.frozen_len)
            .min(live_end);

        let mut tail = request.messages.split_off(summary_end);
        tail.truncate(live_end - summary_end);
        let retained_steps = tail
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count();
        let retained: Vec<ModelMessage> = tail
            .into_iter()
            .enumerate()
            .filter(|(offset, msg)| {
                msg.role != MessageRole::User
                    || layout
                        .inbox
                        .directed_positions
                        .contains(&(summary_end + offset))
            })
            .map(|(_, msg)| msg)
            .collect();

        request.messages.push(ModelMessage {
            role: MessageRole::User,
            content: build_live_turn_compaction_instruction(
                &layout.latest_instruction,
                &snap.checkpoints,
            ),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        });

        let aux_policy = budget.policy(0, keep);
        let mut aux_plan = eval_messages_with_cursor(
            &aux_policy,
            Stage::Auxiliary,
            TokenCursor::default(),
            true,
            layout.frozen_len,
            0,
            0,
            &request.messages,
            None,
        )
        .map_err(|err| context_error("context.budget", err.to_string()))?;

        for chars in [8192usize, 4096, 2048, 1024, 512, 256, 128] {
            if aux_plan.action != PlanAction::Reject {
                break;
            }
            excerpt_work(&mut request.messages[layout.frozen_len..summary_end], chars)
                .map_err(|err| context_error("context.budget", err.to_string()))?;
            aux_plan = eval_messages_with_cursor(
                &aux_policy,
                Stage::Auxiliary,
                TokenCursor::default(),
                true,
                layout.frozen_len,
                0,
                0,
                &request.messages,
                None,
            )
            .map_err(|err| context_error("context.budget", err.to_string()))?;
        }
        if aux_plan.action == PlanAction::Reject {
            return Err(context_error(
                "context.budget",
                aux_plan
                    .message
                    .unwrap_or_else(|| "auxiliary summary exceeds context budget".into()),
            ));
        }

        request.stream = true;
        request.tools.clear();

        Ok(StepBudgetPlan::RotateCheckpoint(PendingCheckpointRotation {
            before,
            through,
            reason: rotation_reason,
            retained_steps,
            retained,
        }))
    }

    fn commit_fold(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &TurnLayout,
        budget: &ha_operators::context_op::budget::Budget,
        before: usize,
        after: usize,
        through: Option<&str>,
    ) -> Result<(), RetryError> {
        use ha_operators::context_op::layers::FOLD_EVENT;
        budget.require_final(after)?;
        let effective_through = through.or_else(|| {
            layout
                .history_boundary
                .checked_sub(1)
                .and_then(|idx| snap.checkpoints.get(idx))
                .map(|c| c.checkpoint_id.as_str())
        });
        let mut receipt = BTreeMap::from([
            ("estimatedTokensBefore".into(), json!(before)),
            ("estimatedTokensAfter".into(), json!(after)),
            ("hasHandoff".into(), json!(layout.has_handoff)),
        ]);
        if let Some(id) = effective_through {
            receipt.insert("historyThroughId".into(), json!(id));
        }
        self.store
            .append(&self.store.journal_path(task_id), FOLD_EVENT, receipt)
            .map_err(|err| context_error("context.journal", format!("无法记录折叠边界 {err}")))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_rotated_checkpoint_and_rebuild_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
        endpoint: &ha_types::ModelEndpointConfig,
        tools: &[ToolDefinition],
        turn_file_changes: &[FileChangeRecord],
        mut rot: PendingCheckpointRotation,
        summary_text: &str,
        prompt: Option<&ha_operators::context_op::layers::TransientPrompt>,
    ) -> Result<RotationResult, RetryError> {
        use ha_operators::context_op::budget::{
            estimate, eval_messages_with_cursor, Action, Budget, PlanAction, RotationReason, Stage,
            TokenCursor,
        };
        let trimmed = summary_text.trim();
        if trimmed.is_empty() {
            return Err(context_error(
                "context.budget.empty_handoff",
                "轮内阶段总结为空",
            ));
        }
        let budget = Budget::new_with_threshold(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            endpoint,
            tools,
        );
        if estimate(trimmed) >= budget.trigger {
            return Err(context_error(
                "context.budget",
                format!(
                    "模型输出的阶段总结 {} tokens 未低于触发线 {}",
                    estimate(trimmed),
                    budget.trigger
                ),
            ));
        }
        let reason_label = match rot.reason {
            RotationReason::ContextThresholdExceeded => "上下文达到阈值自动压成 Checkpoint",
            RotationReason::PeriodicStepInterval => "达到固定步数周期自动压成 Checkpoint",
        };
        let short_summary: String = if trimmed.chars().count() <= 240 {
            trimmed.to_string()
        } else {
            let mut s: String = trimmed.chars().take(239).collect();
            s.push('…');
            s
        };
        let mut draft = ha_operators::checkpoint_op::prepare_checkpoint(
            CommitCheckpointInput {
                outcome: "continued".into(),
                summary: short_summary.clone(),
                turn_count: snap.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: short_summary,
                    purpose: Some(format!("阶段进展：{}", snap.title)),
                    process: Some(reason_label.into()),
                    result: Some(trimmed.to_string()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: turn_file_changes.to_vec(),
                }),
                recovery_state: None,
            },
        );
        let mut candidate = self.store.rebuild_task_snapshot(task_id)
            .ok_or_else(|| context_error("context.snapshot", format!("找不到任务快照：{task_id}")))?;
        candidate.checkpoints.push(draft.data().clone());
        candidate.checkpoint = Some(draft.data().clone());
        let tail = ha_store::CheckpointTail {
            checkpoint_id: draft.data().checkpoint_id.clone(),
            retained_steps: rot.retained_steps,
            tail: rot.retained.clone(),
            prompt_pending: true,
        };
        let (mut next_messages, mut next_layout) = self
            .assemble_context(task_id, &candidate, holder, role, Some(tail))
            .map_err(|err| context_error("context.assemble", format!("重建上下文失败：{err}")))?;
        self.append_inbox_notices(holder, tools, &mut next_layout.inbox, &mut next_messages);
        let reminder = prompt.map(|p| p.message());
        let after = next_layout.request_tokens(&budget, &next_messages, reminder.as_ref());
        if rot.retained_steps > 0 && budget.decide(Stage::Final, after) == Action::Reject {
            // The actual handoff may cost more than the replaced prefix. Reuse
            // the original transcript and include every displaced batch in the
            // next summary. The strictly smaller ceiling bounds this retry.
            let fixed = after - (budget.tokens(&rot.retained) - budget.tokens(&[]));
            let split_plan = eval_messages_with_cursor(
                &budget.policy(0, rot.retained_steps - 1),
                Stage::Folded,
                TokenCursor::default(),
                true,
                0,
                0,
                fixed,
                &rot.retained,
                None,
            )
            .map_err(|err| context_error("context.budget", err.to_string()))?;
            if split_plan.action != PlanAction::RotateCheckpoint {
                return Err(context_error("context.budget", "没有可继续压缩的完整步骤"));
            }
            let split_idx = split_plan
                .retain_from_idx
                .unwrap_or(rot.retained.len())
                .min(rot.retained.len());
            rot.retained_steps = rot.retained[split_idx..]
                .iter()
                .filter(|m| m.role == MessageRole::Assistant)
                .count();
            rot.retained.clear();
            return Ok(RotationResult::ExpandSummary(rot));
        }
        let recovery = self.store.persist_checkpoint_tail(task_id, rot.retained_steps, &rot.retained)
            .map_err(|err| context_error("context.checkpoint", format!("保存保留轮次失败：{err}")))?;
        draft.set_recovery_state(recovery.clone());
        if let Err(err) = draft.commit(&self.store, task_id, None) {
            self.store.discard_checkpoint_tail(task_id, &recovery).map_err(|cleanup| {
                context_error("context.checkpoint", format!("写入 Checkpoint 失败：{err}，清理保留轮次失败：{cleanup}"))
            })?;
            return Err(context_error("context.checkpoint", format!("写入 Checkpoint 失败：{err}")));
        }

        let fresh_snap = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| context_error("context.snapshot", format!("找不到任务快照：{task_id}")))?;
        self.write_state()
            .tasks
            .insert(task_id.to_string(), fresh_snap.clone());
        self.commit_fold(
            task_id,
            &fresh_snap,
            &next_layout,
            &budget,
            rot.before,
            after,
            rot.through.as_deref(),
        )?;
        self.clear_live_turn_context(task_id);
        Ok(RotationResult::Published(next_messages, next_layout))
    }

    /// Computes the next safe `seen_journal_len` cursor when persisting `LiveTurnContext`:
    /// advances past all journal entries emitted by the current turn (`model.*`, `tool.*`,
    /// `checkpoint.*`), while clamping AT the first unconsumed external inbound entry
    /// (`task.input`, `provider.escalation`, `task.stall_self_wake`) appended at or after
    /// `consumed_journal_len` (`journal_len_at_start`) so mid-turn arrivals are NEVER skipped.
    pub(crate) fn compute_next_seen_journal_len(
        &self,
        task_id: &str,
        consumed_journal_len: usize,
    ) -> usize {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let start = consumed_journal_len.min(entries.len());
        entries[start..]
            .iter()
            .position(|e| ha_operators::context_op::layers::input_source(&e.kind).is_some())
            .map(|rel| start + rel)
            .unwrap_or(entries.len())
    }

    /// Returns `true` iff an external inbound event (`task.input`, `provider.escalation`, or
    /// `task.stall_self_wake`) was appended strictly AFTER the latest `task.started` entry,
    /// and has not been presented in a successful model step.
    pub(crate) fn has_unconsumed_midturn_input(&self, task_id: &str) -> bool {
        self.check_unconsumed_midturn_input(task_id, false)
    }

    /// Returns `true` iff any unconsumed mid-turn inbound event requires immediate wakeup
    /// (not eligible for notification coalescing).
    pub(crate) fn has_unconsumed_immediate_input(&self, task_id: &str) -> bool {
        self.check_unconsumed_midturn_input(task_id, true)
    }

    fn check_unconsumed_midturn_input(&self, task_id: &str, immediate_only: bool) -> bool {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let last_started_seq = entries
            .iter()
            .rev()
            .find(|e| e.kind == "task.started")
            .map(|e| e.seq)
            .unwrap_or(0);
        let presented_live = crate::inbox::committed_input_seq(&entries);
        let presented_notice = crate::inbox::committed_notice_seq(&entries);
        entries.iter().any(|e| {
            use ha_operators::context_op::layers::{input_source, InputSource};
            match input_source(&e.kind) {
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
                Some(InputSource::Wake) => {
                    e.seq > last_started_seq && e.seq > presented_notice
                }
                Some(InputSource::Provider) => e.seq > last_started_seq,
            }
        })
    }
}
