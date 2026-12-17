use super::*;
use ha_operators::context_op::budget::Budget;
use ha_operators::fsm::object_coupling_table::{SWARM_BOARD_INPUT, SWARM_DIRECTED_INPUT};
use ha_operators::subjects::s5_turn_context_plan::{
    build_context_failure_event_pure,
    build_fold_commit_receipt_pure, collect_provider_escalation_child_ids,
    compute_next_seen_journal_len_pure, context_retry_error, decode_agy_image_attachments_pure,
    has_unconsumed_midturn_input_pure, journal_needs_legacy_mail_history,
    prepare_rotated_checkpoint_draft_input_pure, resolve_agy_role_readonly_pure,
    s5_agy_context_preparation_plan, s5_checkpoint_rotation_commit_plan,
    s5_step_context_budget_plan, s5_turn_context_prefix_and_resume_plan,
    s5_turn_context_tail_projection_plan, AdmittedAgyContextOutcome,
    AdmittedCheckpointRotationDecision, AdmittedStepContextBudgetOutcome, AgyContextPrepContext,
    AgyContextPrepRequest, CheckpointRotationCommitContext, CheckpointRotationCommitRequest,
    FoldCommitReceipt, PreloadedSwarmInputEntry, PreloadedSwarmPayload, StepContextBudgetContext,
    StepContextBudgetRequest, TurnContextPrefixContext, TurnContextPrefixRequest,
    TurnContextTailContext, TurnContextTailRequest, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::subjects::s5_turn_verification::{
    classify_board_delivery, resolve_board_batch_since_cursor, ParsedBoardDelivery,
};
use ha_types::{CachedLiveTurnContext, ReusableAgySessionSnapshot, TurnCheckpointTail};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashSet;

pub(crate) use ha_operators::subjects::s5_turn_context_plan::{
    task_input_spec, PendingCheckpointRotation, RotationResult, StepBudgetPlan, TurnLayout,
};

pub(in crate::turn_loop) fn context_error(code: &str, message: impl Into<String>) -> RetryError {
    context_retry_error(code, message)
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
        context_error("context.agy_images", format!("无法创建 AGY 图片附件目录 {}: {err}", dir.display()))
    })?;
    let decoded = decode_agy_image_attachments_pure(&dir.display().to_string(), msg_idx, images)?;
    let mut lines = Vec::with_capacity(decoded.len());
    for (file_name, bytes, line) in decoded {
        let path = dir.join(file_name);
        std::fs::write(&path, bytes).map_err(|err| {
            context_error("context.agy_images", format!("无法落盘 AGY 图片附件 {}: {err}", path.display()))
        })?;
        lines.push(line);
    }
    Ok(Some(lines.join("
")))
}

#[derive(Debug, Clone)]
pub struct AgentDebugContextProjection {
    pub role: ConsoleAgentRole,
    pub system_prompt: String,
    pub role_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub effective_cwd: Option<String>,
}

impl KernelRuntime {
    pub(super) fn confirm_turn_resume(&self, task_id: &str, layout: &mut TurnLayout) -> Result<(), String> {
        if let Some(id) = layout.take_pending_resume_checkpoint_id() {
            self.store.confirm_checkpoint_prompt(task_id, &id).map_err(|err| err.to_string())?;
        }
        Ok(())
    }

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

    pub fn assemble_static_prompt_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
    ) -> String {
        let profile = ha_config::prompt_profile(role, subagent_role);
        let role_prompt = profile.prompt.trim();
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        ha_operators::context_op::assemble_static_system_prompt_for_role_id(
            profile.id,
            role_prompt,
            workspace_cwd,
            routed_skills,
        )
    }

    pub(crate) fn load_cached_workspace_instructions_scan(
        &self,
        workspace_cwd: Option<&str>,
    ) -> ha_operators::context_op::RawWorkspaceInstructionsScan {
        let home_str = std::env::var("HOME").unwrap_or_default();
        let cwd_str = workspace_cwd.map(str::trim).unwrap_or("").to_string();
        let cache_key = (home_str, cwd_str);
        if let Some(hit) = self
            .projection_caches
            .workspace_instructions_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
            .filter(|scan| ha_operators::context_op::is_raw_workspace_scan_fresh(scan))
            .cloned()
        {
            return hit;
        }
        let fresh = ha_operators::context_op::scan_workspace_instructions_from_disk(workspace_cwd);
        let mut guard = self
            .projection_caches
            .workspace_instructions_cache
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= 64 && !guard.contains_key(&cache_key) {
            guard.clear();
        }
        guard.insert(cache_key, fresh.clone());
        fresh
    }

    pub(crate) fn assemble_static_prompt_for_role_cached(
        &self,
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
    ) -> String {
        let profile = ha_config::prompt_profile(role, subagent_role);
        let role_prompt = profile.prompt.trim();
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        let raw_scan = self.load_cached_workspace_instructions_scan(workspace_cwd);
        ha_operators::context_op::assemble_static_system_prompt_from_scan(
            profile.id,
            role_prompt,
            &raw_scan,
            routed_skills,
        )
        .expect("S5StaticSystemPromptPlan is infallible over static policy rows")
    }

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
        let role_prompt = ha_config::prompt_profile(role, subagent_role).prompt.trim().to_owned();
        let system_prompt =
            self.assemble_static_prompt_for_role_cached(role, subagent_role, effective_cwd.as_deref());
        let tools = self.turn_tool_policy(role, latest_task.map(|t| &t.snapshot)).tools;
        AgentDebugContextProjection { role, system_prompt, role_prompt, tools, effective_cwd }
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
        let mail_entries = if journal_needs_legacy_mail_history(&snap.directive, recipient, &journal_entries) {
            self.comm_inbox_history(recipient)
        } else {
            Vec::new()
        };
        let static_system_prompt = self.assemble_static_prompt_for_role_cached(
            role,
            snap.subagent_role,
            snap.workspace_cwd.as_deref(),
        );
        let (memory_prompt, persona_prompt) = if snap.subagent_role.is_none() {
            (
                Some(self.build_scoped_core_memory_prompt(role, snap.project_id.as_deref())),
                self.build_explicit_persona_and_user_prompt(role),
            )
        } else {
            (None, None)
        };
        let cached_live = candidate
            .is_none()
            .then(|| self.take_live_turn_context(task_id))
            .flatten()
            .map(|ctx| CachedLiveTurnContext {
                inbox: ctx.inbox,
                holder: ctx.holder,
                role: ctx.role,
                workspace_cwd: ctx.workspace_cwd,
                checkpoint_count: ctx.checkpoint_count,
                seen_journal_len: ctx.seen_journal_len,
                messages: ctx.messages,
            });

        let prefix_ctx = TurnContextPrefixContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    snap,
                    holder,
                    role,
                    journal_entries: &journal_entries,
                    static_system_prompt,
                    memory_prompt,
                    persona_prompt,
                    mail_history: &mail_entries,
                    cached_live,
        };
        let prefix_plan = s5_turn_context_prefix_and_resume_plan()
            .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: candidate.is_some() })
            .map_err(KernelError::Invalid)?;

        let to_tail = |t: ha_store::CheckpointTail| TurnCheckpointTail {
            checkpoint_id: t.checkpoint_id,
            retained_steps: t.retained_steps,
            tail: t.tail,
            prompt_pending: t.prompt_pending,
        };
        let saved_tail = match (candidate, prefix_plan.handoff_tail_load.as_ref()) {
            (Some(tail), Some(_)) => Some(to_tail(tail)),
            (None, Some((ckpt, restore_tail))) => self
                .store
                .checkpoint_tail(task_id, ckpt, &journal_entries, *restore_tail)?
                .map(to_tail),
            _ => None,
        };

        let active_failed_provider_children: HashSet<String> =
            collect_provider_escalation_child_ids(&journal_entries)
                .into_iter()
                .filter(|cid| {
                    self.get_task(cid).is_some_and(|p| {
                        !p.snapshot.archived
                            && p.snapshot.status == ha_types::TaskStatus::Failed
                            && p.snapshot.stage != Some(ha_types::TaskStage::Closed)
                    })
                })
                .collect();

        let include_diag = !prefix_plan.resumed_live
            && ha_config::prompt_profile(role, snap.subagent_role).manager_diagnosis;
        let manager_diag = include_diag.then(|| self.diagnose_project_scope(snap.project_id.as_deref()));

        let tail_ctx = TurnContextTailContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    snap,
                    holder,
                    journal_entries: &journal_entries,
                    mail_history: &mail_entries,
                    active_failed_provider_children: &active_failed_provider_children,
                    manager_diagnosis: manager_diag.as_ref(),
                    prefix_plan,
                    saved_tail,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: include_diag })
            .map_err(KernelError::Invalid)?;

        Ok((assembled.messages, assembled.layout))
    }

    fn preload_pending_swarm_inputs(
        &self,
        task_id: &str,
        layout: &TurnLayout,
    ) -> Result<(Vec<PreloadedSwarmInputEntry>, Option<u64>), ha_types::KernelError> {
        let path = self.store.journal_path(task_id);
        let mut entries = self.store.replay_tail(&path, 64, 64 * 1024);
        if entries.first().is_none_or(|e| e.seq > layout.input_scan_seq + 1) {
            entries = self.store.replay(&path);
        }
        let slice = &entries[entries.partition_point(|e| e.seq <= layout.input_scan_seq)..];
        let tail_last_seq = slice.last().map(|e| e.seq);
        let mut full_history: Option<Vec<ha_types::JournalEntry>> = None;
        let mut preloaded = Vec::new();

        for entry in slice {
            if entry.seq <= layout.inbox.task_input_seq || entry.kind != "task.input" {
                continue;
            }
            let spec = task_input_spec(entry)?;
            if !spec.live_delivery {
                continue;
            }
            let text_fn = || {
                entry
                    .data
                    .get("text")
                    .or_else(|| entry.data.get("directive"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| KernelError::Invalid("missing task input text".into()))
            };
            let source_raw = entry.data.get("source").and_then(Value::as_str);
            let delivery_id_raw = entry.data.get("deliveryEventId").and_then(Value::as_str);
            let payload = match classify_board_delivery(source_raw, delivery_id_raw) {
                None => PreloadedSwarmPayload::PlainText(text_fn()?.to_owned()),
                Some(ParsedBoardDelivery::Single { recipient, root, seq }) => {
                    let content = if source_raw == Some(SWARM_BOARD_INPUT) {
                        text_fn()?.to_owned()
                    } else {
                        Self::board_notice(seq)
                    };
                    PreloadedSwarmPayload::BoardSingle {
                        recipient: recipient.to_owned(),
                        root: root.to_owned(),
                        seq,
                        content,
                    }
                }
                Some(ParsedBoardDelivery::Batch { recipient, root, through, .. }) => {
                    let history = full_history.get_or_insert_with(|| self.store.replay(&path));
                    let prior = &history[..history.partition_point(|e| e.seq < entry.seq)];
                    let member = ha_store::JsonlStore::task_snapshot_from_entries(task_id, prior)
                        .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?;
                    let prior_cursors_rev: Vec<u64> =
                        prior.iter().rev().filter_map(|e| e.data.get("lastBoardSeq")?.as_u64()).collect();
                    let since = resolve_board_batch_since_cursor(&prior_cursors_rev, through);
                    let root_id = root
                        .map(str::to_owned)
                        .unwrap_or_else(|| self.resolve_swarm_root_task_id(task_id));
                    let mut batch = self.unseen_matching_board_messages(&root_id, &member, since);
                    batch.retain(|e| e.seq <= through);
                    let batch_reaches_through = batch.last().map(|e| e.seq) == Some(through);
                    let posts = batch
                        .iter()
                        .map(|post| (post.seq, Self::format_board_entries_digest(std::slice::from_ref(post))))
                        .collect();
                    PreloadedSwarmPayload::BoardBatch {
                        recipient: recipient.to_owned(),
                        root_id,
                        through,
                        batch_reaches_through,
                        posts,
                    }
                }
            };
            preloaded.push(PreloadedSwarmInputEntry {
                seq: entry.seq,
                ts: entry.ts.clone(),
                model_tag_zh: spec.model_tag_zh,
                is_directed: spec.source == SWARM_DIRECTED_INPUT,
                payload,
            });
        }
        Ok((preloaded, tail_last_seq))
    }

    #[cfg(test)]
    pub(crate) fn append_pending_swarm_inputs(
        &self,
        task_id: &str,
        layout: &mut TurnLayout,
        messages: &mut Vec<ModelMessage>,
        budget: &Budget,
        prompt: Option<&ModelMessage>,
    ) -> Result<usize, ha_types::KernelError> {
        let (preloaded, tail_last_seq) = self.preload_pending_swarm_inputs(task_id, layout)?;
        ha_operators::subjects::s5_turn_context_plan::append_preloaded_swarm_inputs_pure(
            task_id, &preloaded, tail_last_seq, layout, messages, budget, prompt,
        )
    }

    pub(super) fn fail_context_preparation(
        &self,
        task_id: &str,
        reason: &RetryError,
        changes: &[FileChangeRecord],
    ) {
        if let Err(err) = self.store.append(
            &self.store.journal_path(task_id),
            "task.failed",
            build_context_failure_event_pure(reason),
        ) {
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

    fn persist_fold_receipt(&self, task_id: &str, receipt: FoldCommitReceipt) -> Result<(), RetryError> {
        self.store
            .append(&self.store.journal_path(task_id), receipt.event_kind, receipt.payload)
            .map_err(|err| context_error("context.journal", format!("无法记录折叠边界 {err}")))?;
        Ok(())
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
        let cwd = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());
        let cwd_name = cwd.display().to_string();
        let readonly = resolve_agy_role_readonly_pure(
            holder,
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let custom = self.read_state().provider_pool.get(provider).and_then(|e| e.custom_system_prompt.clone());
        let session_path = match agy_session_policy(prompt.is_some() || layout.resume_message().is_some()) {
            AgySessionPolicy::Reusable => {
                let scope = resolve_agy_session_scope(holder, task_id, snap.parent_task_id.is_some(), snap.subagent_role);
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
        let session = session_path
            .as_deref()
            .map(|path| load_reusable_agy_session(path, &endpoint.model, mode, &cwd_name, provider, readonly))
            .transpose()
            .map_err(|err| context_error("context.agy_session", format!("无法读取 AGY 会话记录：{err}")))?
            .flatten()
            .map(|rec| ReusableAgySessionSnapshot {
                conversation_id: rec.conversation_id,
                model: rec.model,
                prompt_mode: rec.prompt_mode,
                cwd: rec.cwd,
                cumulative_tokens: rec.cumulative_tokens,
                turn_count: rec.turn_count,
                updated_at: rec.updated_at,
                last_task_id: rec.last_task_id,
                provider_id: rec.provider_id,
                readonly: rec.readonly,
            });
        let (preloaded_inputs, tail_last_seq) = self
            .preload_pending_swarm_inputs(task_id, layout)
            .map_err(|err| context_error("context.input_source", err.to_string()))?;
        let initial_image_notes: Vec<Option<String>> = messages
            .iter()
            .enumerate()
            .map(|(idx, m)| stage_agy_message_images(&self.config.data_root, task_id, idx, &m.images))
            .collect::<Result<Vec<_>, _>>()?;
        let reminder = prompt.map(|p| p.message());

        let agy_ctx = AgyContextPrepContext {
                    task_id,
                    snap,
                    holder,
                    mode,
                    cwd_name: &cwd_name,
                    custom_system_prompt: custom.as_deref(),
                    budget: &budget,
                    initial_layout: layout,
                    initial_messages: messages,
                    initial_image_notes: &initial_image_notes,
                    reminder: reminder.as_ref(),
                    reusable_session: session,
                    preloaded_inputs: &preloaded_inputs,
                    tail_last_seq,
        };
        let outcome = s5_agy_context_preparation_plan()
            .run(&agy_ctx, AgyContextPrepRequest { port: self.config.port, is_native_mode: mode == "native", readonly })
            .map_err(|err| context_error("context.budget", err))?;

        match outcome {
            AdmittedAgyContextOutcome::Rejected { code, message } => Err(context_error(code, message)),
            AdmittedAgyContextOutcome::Admitted {
                layout: next_layout,
                messages: next_messages,
                payload,
                resume_session,
                fold_receipt,
            } => {
                *layout = next_layout;
                *messages = next_messages;
                if let Some(receipt) = fold_receipt {
                    self.persist_fold_receipt(task_id, receipt)?;
                }
                let resume = resume_session.map(|rec| AgySessionRecord {
                    conversation_id: rec.conversation_id,
                    model: rec.model,
                    prompt_mode: rec.prompt_mode,
                    cwd: rec.cwd,
                    cumulative_tokens: rec.cumulative_tokens,
                    turn_count: rec.turn_count,
                    updated_at: rec.updated_at,
                    last_task_id: rec.last_task_id,
                    provider_id: rec.provider_id,
                    readonly: rec.readonly,
                });
                Ok(AgyRequest { cwd, readonly, payload, session_path, resume })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_pi_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider: &str,
        endpoint: &ha_types::ModelEndpointConfig,
        mode: &str,
        _role: ConsoleAgentRole,
        tools: &[ToolDefinition],
        layout: &mut TurnLayout,
        messages: &mut Vec<ModelMessage>,
        prompt: Option<&ha_operators::context_op::layers::TransientPrompt>,
    ) -> Result<crate::pi_backend::PiRequest, RetryError> {
        use crate::pi_backend::*;
        let cwd = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());
        let cwd_name = cwd.display().to_string();
        let readonly = resolve_agy_role_readonly_pure(
            holder,
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let custom = self
            .read_state()
            .provider_pool
            .get(provider)
            .and_then(|e| e.custom_system_prompt.clone());

        let (meta_path, session_dir) =
            match pi_session_policy(prompt.is_some() || layout.resume_message().is_some()) {
                PiSessionPolicy::Reusable => {
                    let scope = resolve_pi_session_scope(
                        holder,
                        task_id,
                        snap.parent_task_id.is_some(),
                        snap.subagent_role,
                    );
                    (
                        Some(pi_session_meta_path(&self.config.data_root, scope)),
                        Some(pi_session_dir(&self.config.data_root, scope)),
                    )
                }
                PiSessionPolicy::Isolated => (None, None),
            };

        let reusable = meta_path
            .as_deref()
            .map(|p| {
                load_reusable_pi_session(p, &endpoint.model, mode, &cwd_name, provider, readonly)
            })
            .transpose()
            .map_err(|err| context_error("context.pi_session", format!("无法读取 Pi 会话记录：{err}")))?
            .flatten();

        let (preloaded_inputs, tail_last_seq) = self
            .preload_pending_swarm_inputs(task_id, layout)
            .map_err(|err| context_error("context.input_source", err.to_string()))?;
        let initial_image_notes: Vec<Option<String>> = messages
            .iter()
            .enumerate()
            .map(|(idx, m)| stage_agy_message_images(&self.config.data_root, task_id, idx, &m.images))
            .collect::<Result<Vec<_>, _>>()?;
        let reminder = prompt.map(|p| p.message());
        let budget = Budget::new_with_threshold(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            endpoint,
            tools,
        );

        let reusable_snapshot = reusable.as_ref().map(|rec| ReusableAgySessionSnapshot {
            conversation_id: rec.session_id.clone(),
            model: rec.model.clone(),
            prompt_mode: rec.prompt_mode.clone(),
            cwd: rec.cwd.clone(),
            cumulative_tokens: rec.cumulative_tokens,
            turn_count: rec.turn_count,
            updated_at: rec.updated_at.clone(),
            last_task_id: rec.last_task_id.clone(),
            provider_id: rec.provider_id.clone(),
            readonly: rec.readonly,
        });

        let agy_ctx = AgyContextPrepContext {
            task_id,
            snap,
            holder,
            mode,
            cwd_name: &cwd_name,
            custom_system_prompt: custom.as_deref(),
            budget: &budget,
            initial_layout: layout,
            initial_messages: messages,
            initial_image_notes: &initial_image_notes,
            reminder: reminder.as_ref(),
            reusable_session: reusable_snapshot,
            preloaded_inputs: &preloaded_inputs,
            tail_last_seq,
        };
        let outcome = s5_agy_context_preparation_plan()
            .run(
                &agy_ctx,
                AgyContextPrepRequest {
                    port: self.config.port,
                    is_native_mode: mode == "native",
                    readonly,
                },
            )
            .map_err(|err| context_error("context.budget", err))?;

        match outcome {
            AdmittedAgyContextOutcome::Rejected { code, message } => Err(context_error(code, message)),
            AdmittedAgyContextOutcome::Admitted {
                layout: next_layout,
                messages: next_messages,
                payload: _agy_payload,
                resume_session,
                fold_receipt,
            } => {
                *layout = next_layout.clone();
                *messages = next_messages.clone();
                if let Some(receipt) = fold_receipt {
                    self.persist_fold_receipt(task_id, receipt)?;
                }

                let join_role = |is_system: bool| -> String {
                    let resume_msg = if is_system { None } else { next_layout.resume_message() };
                    let role_msgs: Vec<_> = next_messages
                        .iter()
                        .enumerate()
                        .map(|(i, m)| (m, initial_image_notes.get(i).and_then(Option::as_deref)))
                        .chain(resume_msg.into_iter().map(|m| (m, None)))
                        .chain(reminder.as_ref().into_iter().map(|m| (m, None)))
                        .filter(|(m, _)| (m.role == MessageRole::System) == is_system)
                        .collect();
                    let include_role_tag = !is_system && role_msgs.len() > 1;
                    role_msgs
                        .into_iter()
                        .filter_map(|(m, note)| {
                            let body = match note {
                                Some(n) if !m.content.trim().is_empty() => {
                                    format!("{}\n\n{n}", m.content)
                                }
                                Some(n) => n.to_string(),
                                None => m.content.clone(),
                            };
                            if body.trim().is_empty() {
                                return None;
                            }
                            if include_role_tag {
                                let tag = match m.role {
                                    MessageRole::User => "[USER]",
                                    MessageRole::Assistant => "[ASSISTANT]",
                                    MessageRole::Tool => "[TOOL]",
                                    MessageRole::System => "[SYSTEM]",
                                };
                                Some(format!("{tag}\n{body}"))
                            } else {
                                Some(body)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n")
                };

                let mut system_prompt = join_role(true);
                let mut user_prompt = if resume_session.is_some() {
                    _agy_payload.clone()
                } else {
                    join_role(false)
                };
                if let Some(extra) = custom.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    if mode == "native" && resume_session.is_none() {
                        user_prompt = format!("[深度客制化提示词]\n{extra}\n\n{user_prompt}");
                    } else if resume_session.is_none() {
                        system_prompt = format!("{system_prompt}\n\n[深度客制化提示词]\n{extra}");
                    }
                }
                if user_prompt.trim().is_empty() {
                    user_prompt = next_layout.latest_instruction.clone();
                }

                let native_payload = if resume_session.is_some() {
                    _agy_payload
                } else {
                    build_pi_prompt_payload(
                        mode,
                        snap.subagent_role,
                        readonly,
                        task_id,
                        holder,
                        &cwd_name,
                        self.config.port,
                        &system_prompt,
                        &user_prompt,
                    )
                };

                let session_id = reusable
                    .as_ref()
                    .filter(|_| resume_session.is_some())
                    .map(|r| r.session_id.clone())
                    .or_else(|| session_dir.as_ref().map(|_| task_id.to_string()));
                let effective_resume = if resume_session.is_some() {
                    reusable
                } else {
                    None
                };

                Ok(PiRequest {
                    cwd,
                    readonly,
                    system_prompt,
                    user_prompt,
                    native_payload,
                    tools: tools.to_vec(),
                    mirrored_messages: next_messages,
                    layout: next_layout,
                    meta_path,
                    session_dir,
                    session_id,
                    resume: effective_resume,
                })
            }
        }
    }

    pub(crate) fn prepare_step_context_budget(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        keep: usize,
    ) -> Result<StepBudgetPlan, RetryError> {
        let budget = Budget::new_with_threshold(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            &request.endpoint,
            &request.tools,
        );
        let (preloaded_inputs, tail_last_seq) = self
            .preload_pending_swarm_inputs(task_id, layout)
            .map_err(|err| context_error("context.input_source", err.to_string()))?;

        let step_ctx = StepContextBudgetContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    task_id,
                    snap,
                    budget: &budget,
                    initial_layout: layout,
                    initial_messages: &request.messages,
                    prompt,
                    preloaded_inputs: &preloaded_inputs,
                    tail_last_seq,
        };
        let outcome = s5_step_context_budget_plan()
            .run(
                &step_ctx,
                StepContextBudgetRequest {
                    checkpoint_interval_steps: self.config.checkpoint_interval_steps,
                    keep_recent_steps: keep,
                },
            )
            .map_err(|err| context_error("context.budget", err))?;

        match outcome {
            AdmittedStepContextBudgetOutcome::Rejected { code, message } => Err(context_error(code, message)),
            AdmittedStepContextBudgetOutcome::Admitted {
                plan,
                next_layout,
                messages,
                force_stream,
                clear_tools,
                fold_receipt,
            } => {
                request.messages = messages;
                if let Some(receipt) = fold_receipt {
                    self.persist_fold_receipt(task_id, receipt)?;
                }
                if let Some(prepared) = next_layout {
                    *layout = prepared;
                }
                if force_stream {
                    request.stream = true;
                }
                if clear_tools {
                    request.tools.clear();
                }
                Ok(plan)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_rotated_checkpoint_and_rebuild_context(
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
        let budget = Budget::new_with_threshold(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            endpoint,
            tools,
        );
        let trimmed_summary = summary_text.trim();
        let summary_tokens = if trimmed_summary.is_empty() {
            0
        } else {
            ha_operators::context_op::budget::estimate(trimmed_summary)
        };
        let ckpt_input = prepare_rotated_checkpoint_draft_input_pure(
            &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            summary_tokens,
            budget.trigger,
            snap.turn_count,
            &snap.title,
            rot.reason,
            turn_file_changes,
            summary_text,
        )?;
        let mut draft = ha_operators::checkpoint_op::prepare_checkpoint(ckpt_input);
        let mut candidate = self
            .store
            .rebuild_task_snapshot(task_id)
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

        let decision = {
            let rot_ctx = CheckpointRotationCommitContext { budget: &budget, retained: &rot.retained };
            let res = s5_checkpoint_rotation_commit_plan()
                .run(
                    &rot_ctx,
                    CheckpointRotationCommitRequest {
                        before_tokens: rot.before,
                        after_tokens: after,
                        retained_steps: rot.retained_steps,
                    },
                )
                .map_err(|err| context_error("context.budget", err))?;
            res
        };
        match decision {
            AdmittedCheckpointRotationDecision::Rejected { code, message } => {
                return Err(context_error(code, message));
            }
            AdmittedCheckpointRotationDecision::ExpandSummary { next_retained_steps } => {
                rot.retained_steps = next_retained_steps;
                rot.retained.clear();
                return Ok(RotationResult::ExpandSummary(rot));
            }
            AdmittedCheckpointRotationDecision::Publish => {}
        }

        let recovery = self
            .store
            .persist_checkpoint_tail(task_id, rot.retained_steps, &rot.retained)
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
        self.write_state().tasks.insert(task_id.to_string(), fresh_snap.clone());
        budget.require_final(after)?;
        self.persist_fold_receipt(
            task_id,
            build_fold_commit_receipt_pure(
                &fresh_snap,
                next_layout.history_boundary,
                next_layout.has_handoff,
                rot.before,
                after,
                rot.through.as_deref(),
            ),
        )?;
        self.clear_live_turn_context(task_id);
        Ok(RotationResult::Published(next_messages, next_layout))
    }

    pub(crate) fn compute_next_seen_journal_len(&self, task_id: &str, consumed_journal_len: usize) -> usize {
        compute_next_seen_journal_len_pure(&self.store.replay(&self.store.journal_path(task_id)), consumed_journal_len)
    }

    pub(crate) fn has_unconsumed_midturn_input(&self, task_id: &str) -> bool {
        has_unconsumed_midturn_input_pure(&self.store.replay(&self.store.journal_path(task_id)), false)
    }

    pub(crate) fn has_unconsumed_immediate_input(&self, task_id: &str) -> bool {
        has_unconsumed_midturn_input_pure(&self.store.replay(&self.store.journal_path(task_id)), true)
    }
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

    #[test]
    fn prepare_step_context_budget_preserves_tools_on_rotate_checkpoint() {
        struct Root(std::path::PathBuf);
        impl Drop for Root {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Root(
            std::env::temp_dir().join(format!("ha-rot-tools-{}", uuid::Uuid::new_v4().simple())),
        );
        let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        cfg.checkpoint_interval_steps = 1;
        let rt = KernelRuntime::new(cfg, true);
        let holder = "rot-tools:implicit".to_string();
        let role = ConsoleAgentRole::Implicit;
        let snap = rt
            .create_task(
                TaskCreateInput {
                    title: "Rotate Tools".into(),
                    directive: "保持工具前缀不变".into(),
                    agent_key: Some(holder.clone()),
                    initial_owner: Some(holder.clone()),
                    project_id: Some("rot-tools".into()),
                    task_kind: Some(TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = &snap.task_id;
        let (mut msgs, mut layout) = rt.assemble_turn_context(tid, &snap, &holder, role).unwrap();
        msgs.push(ModelMessage {
            role: MessageRole::Assistant,
            content: "step-1".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        });
        msgs.push(ModelMessage {
            role: MessageRole::Assistant,
            content: "step-2".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        });
        let tools = KernelRuntime::resolve_tools_for_role(role, None);
        assert!(!tools.is_empty());
        let mut req = ModelRequest {
            endpoint: ha_types::ModelEndpointConfig {
                protocol: ha_types::ProviderProtocol::Responses,
                base_url: "http://127.0.0.1:4444/v1".into(),
                api_key: Some("test".into()),
                model: "gpt-test".into(),
                timeout_ms: None,
                first_response_timeout_ms: 60_000,
                extra_headers: BTreeMap::new(),
                reasoning_effort: None,
            },
            messages: msgs,
            tools: tools.clone(),
            stream: true,
            cache_key: Some("k".into()),
            session_id: None,
        };
        let plan = rt
            .prepare_step_context_budget(tid, &snap, &mut layout, &mut req, None, 0)
            .unwrap();
        assert!(matches!(plan, StepBudgetPlan::RotateCheckpoint(_)));
        assert_eq!(
            req.tools.len(),
            tools.len(),
            "RotateCheckpoint compaction must preserve request.tools byte-identically for KV prefix cache"
        );
        assert!(
            req.messages
                .last()
                .unwrap()
                .content
                .contains("严禁调用任何工具"),
            "compaction prompt must explicitly forbid tool calls"
        );
    }
}
