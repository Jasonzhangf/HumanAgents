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
use pipeline_runtime::operators::parse_gate;

fn stage_images_to_dir(
    dir: &std::path::Path,
    msg_idx: usize,
    images: &[ha_types::ImageAttachment],
    err_code: &str,
) -> Result<Option<String>, RetryError> {
    if images.is_empty() {
        return Ok(None);
    }
    std::fs::create_dir_all(dir).map_err(|err| {
        context_error(err_code, format!("无法创建图片附件目录 {}: {err}", dir.display()))
    })?;
    let decoded = decode_agy_image_attachments_pure(&dir.display().to_string(), msg_idx, images)?;
    let mut lines = Vec::with_capacity(decoded.len());
    for (file_name, bytes, line) in decoded {
        let path = dir.join(file_name);
        let unchanged = std::fs::metadata(&path)
            .map(|m| m.is_file() && m.len() == bytes.len() as u64)
            .unwrap_or(false);
        if !unchanged {
            std::fs::write(&path, bytes).map_err(|err| {
                context_error(err_code, format!("无法落盘图片附件 {}: {err}", path.display()))
            })?;
        }
        lines.push(line);
    }
    Ok(Some(lines.join("\n")))
}

pub(crate) fn stage_agy_message_images(
    data_root: &std::path::Path,
    task_id: &str,
    msg_idx: usize,
    images: &[ha_types::ImageAttachment],
) -> Result<Option<String>, RetryError> {
    let dir = data_root.join("artifacts").join("agy-images").join(task_id);
    stage_images_to_dir(&dir, msg_idx, images, "context.agy_images")
}

fn format_native_staged_image_line(path_display: &str, mime_type: &str, name: Option<&str>) -> String {
    let label = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!("{mime_type}, {n}"))
        .unwrap_or_else(|| mime_type.to_string());
    format!(
        "[用户附带图片：{path_display} ({label})；图片内容已随首轮请求按标准多模态格式直接发送，后续轮次以路径占位保留，如需再次查看可调用 read_image]"
    )
}

fn sanitize_image_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        format!("img-{}", uuid::Uuid::new_v4().simple())
    } else {
        cleaned
    }
}

/// Stages inbound chat image attachments onto disk under `<data_root>/artifacts/chat-images/<YYYY-MM-DD>/`
/// and strips their `data_url` payload so chat/task JSONL files only store lightweight `local_path` metadata.
/// If an attachment cannot be decoded or written, it is preserved intact so no image is silently dropped.
pub(crate) fn stage_chat_image_attachments(
    data_root: &std::path::Path,
    images: Vec<ha_types::ImageAttachment>,
) -> Vec<ha_types::ImageAttachment> {
    if images.is_empty() {
        return images;
    }
    let date_dir = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let dir = data_root.join("artifacts").join("chat-images").join(date_dir);
    let mut out = Vec::with_capacity(images.len());
    for img in images {
        let existing_path = img
            .local_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && std::path::Path::new(s).is_file())
            .map(ToString::to_string);
        if let Some(trimmed) = existing_path {
            let mut staged = img;
            staged.local_path = Some(trimmed);
            staged.data_url.clear();
            out.push(staged);
            continue;
        }
        if img.data_url.trim().is_empty() {
            out.push(img);
            continue;
        }
        let parsed = ha_operators::subjects::s5_turn_verification::parse_agy_image_attachment(
            &img.mime_type,
            &img.data_url,
        );
        let Ok((ext, b64)) = parsed else {
            out.push(img);
            continue;
        };
        let Ok(bytes) = ha_types::base64_decode(b64) else {
            out.push(img);
            continue;
        };
        if std::fs::create_dir_all(&dir).is_err() {
            out.push(img);
            continue;
        }
        let stem = img
            .id
            .as_deref()
            .map(sanitize_image_stem)
            .unwrap_or_else(|| format!("img-{}", uuid::Uuid::new_v4().simple()));
        let mut path = dir.join(format!("{stem}.{ext}"));
        if path.exists() {
            let already_same = std::fs::metadata(&path)
                .map(|m| m.is_file() && m.len() == bytes.len() as u64)
                .unwrap_or(false);
            if !already_same {
                path = dir.join(format!("{stem}-{}.{ext}", uuid::Uuid::new_v4().simple()));
            }
        }
        let write_ok = if path.is_file()
            && std::fs::metadata(&path)
                .map(|m| m.len() == bytes.len() as u64)
                .unwrap_or(false)
        {
            true
        } else {
            std::fs::write(&path, &bytes).is_ok()
        };
        if !write_ok {
            out.push(img);
            continue;
        }
        let canonical = path.canonicalize().unwrap_or(path);
        out.push(ha_types::ImageAttachment {
            id: img.id,
            name: img.name,
            mime_type: img.mime_type,
            data_url: String::new(),
            local_path: Some(canonical.display().to_string()),
            size_bytes: Some(bytes.len() as u64),
        });
    }
    out
}

/// Hydrates `data_url` from `local_path` for one-shot multimodal model delivery.
pub(crate) fn hydrate_image_attachments(
    images: &[ha_types::ImageAttachment],
) -> Result<Vec<ha_types::ImageAttachment>, RetryError> {
    let mut out = Vec::with_capacity(images.len());
    for img in images {
        if !img.data_url.trim().is_empty() {
            out.push(img.clone());
            continue;
        }
        let Some(ref raw_path) = parse_gate::first_non_empty(&[img.local_path.as_deref()]) else {
            return Err(context_error(
                "context.task_images",
                "图片附件缺少 dataUrl 与 localPath，无法发送给模型",
            ));
        };
        let bytes = std::fs::read(raw_path).map_err(|err| {
            context_error(
                "context.task_images",
                format!("无法读取已落盘图片附件 {raw_path}: {err}"),
            )
        })?;
        let mime = if img.mime_type.trim().is_empty() {
            "image/jpeg"
        } else {
            img.mime_type.trim()
        };
        let b64 = ha_types::base64_encode(&bytes);
        out.push(ha_types::ImageAttachment {
            id: img.id.clone(),
            name: img.name.clone(),
            mime_type: mime.to_string(),
            data_url: format!("data:{mime};base64,{b64}"),
            local_path: Some((*raw_path).to_string()),
            size_bytes: Some(bytes.len() as u64),
        });
    }
    Ok(out)
}

pub(crate) fn stage_task_directive_images(
    data_root: &std::path::Path,
    task_id: &str,
    images: &[ha_types::ImageAttachment],
) -> Result<Option<String>, RetryError> {
    if images.is_empty() {
        return Ok(None);
    }
    let dir = data_root.join("artifacts").join("task-images").join(task_id);
    let mut lines = Vec::with_capacity(images.len());
    for (img_idx, img) in images.iter().enumerate() {
        if let Some(local) = parse_gate::first_non_empty(&[img.local_path.as_deref()]) {
            lines.push(format_native_staged_image_line(
                local,
                &img.mime_type,
                img.name.as_deref(),
            ));
            continue;
        }
        std::fs::create_dir_all(&dir).map_err(|err| {
            context_error(
                "context.task_images",
                format!("无法创建图片附件目录 {}: {err}", dir.display()),
            )
        })?;
        let decoded = decode_agy_image_attachments_pure(
            &dir.display().to_string(),
            0,
            std::slice::from_ref(img),
        )?;
        for (default_name, bytes, _) in decoded {
            let ext = default_name
                .rsplit_once('.')
                .map(|(_, e)| e)
                .unwrap_or("bin");
            let file_name = format!("msg-0-img-{img_idx}.{ext}");
            let path = dir.join(&file_name);
            let unchanged = std::fs::metadata(&path)
                .map(|m| m.is_file() && m.len() == bytes.len() as u64)
                .unwrap_or(false);
            if !unchanged {
                std::fs::write(&path, bytes).map_err(|err| {
                    context_error(
                        "context.task_images",
                        format!("无法落盘图片附件 {}: {err}", path.display()),
                    )
                })?;
            }
            lines.push(format_native_staged_image_line(
                &path.display().to_string(),
                &img.mime_type,
                img.name.as_deref(),
            ));
        }
    }
    Ok(Some(lines.join("\n")))
}

const MAX_READ_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

pub(crate) fn load_local_image_attachment(
    ws_root: &std::path::Path,
    data_root: &std::path::Path,
    task_id: &str,
    raw_path: &str,
) -> Result<(ha_types::ImageAttachment, String, usize), String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("path is required for read_image".to_string());
    }
    let candidate = std::path::Path::new(trimmed);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        ws_root.join(candidate)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|err| format!("无法访问图片文件 {trimmed}: {err}"))?;
    let allowed_roots = [
        ws_root.canonicalize().ok(),
        data_root.join("artifacts").join("chat-images").canonicalize().ok(),
        data_root.join("artifacts").join("task-images").join(task_id).canonicalize().ok(),
        data_root.join("artifacts").join("agy-images").join(task_id).canonicalize().ok(),
    ];
    let allowed = allowed_roots
        .iter()
        .flatten()
        .any(|root| canonical.starts_with(root));
    if !allowed {
        return Err(format!(
            "read_image 拒绝越界路径：{}（仅允许工作区或本任务图片附件目录）",
            canonical.display()
        ));
    }
    let meta = std::fs::metadata(&canonical)
        .map_err(|err| format!("无法读取图片文件元数据 {}: {err}", canonical.display()))?;
    if !meta.is_file() {
        return Err(format!("目标路径不是普通文件：{}", canonical.display()));
    }
    if meta.len() > MAX_READ_IMAGE_BYTES {
        return Err(format!(
            "图片文件过大（{} bytes > {} bytes 上限）：{}",
            meta.len(),
            MAX_READ_IMAGE_BYTES,
            canonical.display()
        ));
    }
    let ext = canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let mime_type = pipeline_runtime::operators::parse_gate::image_mime_for_ext(&ext).ok_or_else(|| {
        format!(
            "不支持的图片格式 '.{ext}'（支持 png/jpg/jpeg/webp/gif）：{}",
            canonical.display()
        )
    })?;
    let bytes = std::fs::read(&canonical)
        .map_err(|err| format!("读取图片文件失败 {}: {err}", canonical.display()))?;
    let byte_len = bytes.len();
    let b64 = ha_types::base64_encode(&bytes);
    let data_url = format!("data:{mime_type};base64,{b64}");
    let display_path = canonical.display().to_string();
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToString::to_string);
    Ok((
        ha_types::ImageAttachment {
            id: None,
            mime_type: mime_type.to_string(),
            data_url,
            local_path: Some(display_path.clone()),
            name,
            size_bytes: Some(byte_len as u64),
        },
        display_path,
        byte_len,
    ))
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


    pub(super) fn project_has_inflight_background_execution(
        &self,
        task: Option<&TaskSnapshot>,
    ) -> bool {
        let Some(snap) = task else {
            return false;
        };
        if self.has_inflight_delegations(&snap.task_id) {
            return true;
        }
        let Some(pid) = snap.project_id.as_deref().filter(|s| !s.trim().is_empty()) else {
            return false;
        };
        let self_tid = snap.task_id.as_str();
        let st = self.read_state();
        st.tasks.values().any(|t| {
            t.task_id != self_tid
                && !t.archived
                && t.project_id.as_deref() == Some(pid)
                && !t.is_memory_background()
                && !t.is_system_wakeup_or_diagnostic()
                && !Self::is_shared_main_session_task(t)
                && t.stage != Some(ha_types::TaskStage::Closed)
                && Self::effective_task_status_in_state(&st, t).is_in_flight()
        })
    }

    pub(crate) fn turn_tool_policy(
        &self,
        role: ConsoleAgentRole,
        task: Option<&TaskSnapshot>,
    ) -> ha_operators::fsm::TurnToolPolicy {
        let project_has_inflight_execution = if role == ConsoleAgentRole::Explicit {
            self.project_has_inflight_background_execution(task)
        } else {
            false
        };
        ha_operators::fsm::resolve_turn_tool_policy(&ha_operators::fsm::TurnToolPolicyInput {
            role,
            subagent_role: task.and_then(|s| s.subagent_role),
            is_design_agent: task.is_some_and(|s| s.is_design_member()),
            write_scope: task.map_or(&[], |s| s.write_scope.as_slice()),
            is_active_ceo_node: self.is_active_ceo_node(),
            project_has_inflight_execution,
        })
    }
    pub fn invalidate_workspace_instructions_cache(&self) {
        self.projection_caches
            .workspace_instructions_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn load_cached_workspace_instructions_scan(
        &self,
        workspace_cwd: Option<&str>,
    ) -> ha_operators::context_op::RawWorkspaceInstructionsScan {
        let home_str = ha_types::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let cwd_str = workspace_cwd.map(str::trim).unwrap_or("").to_string();
        let data_root_str = self.config.data_root.to_string_lossy().into_owned();
        let mcp_sources_key = self.config.mcp_sources.join(",");
        let cache_key = (home_str, cwd_str, data_root_str, mcp_sources_key);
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
        let fresh = ha_operators::context_op::scan_workspace_instructions_from_disk_with_options(
            Some(self.config.data_root.as_path()),
            &self.config.mcp_sources,
            workspace_cwd,
        );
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
        self.assemble_static_prompt_for_role_and_task_cached(role, subagent_role, workspace_cwd, None)
    }

    pub(crate) fn assemble_static_prompt_for_role_and_task_cached(
        &self,
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
        task_id: Option<&str>,
    ) -> String {
        let profile = ha_config::prompt_profile(role, subagent_role);
        let role_prompt = profile.prompt.trim();
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        let raw_scan = self.load_cached_workspace_instructions_scan(workspace_cwd);
        let mut prompt = ha_operators::context_op::assemble_static_system_prompt_from_scan(
            profile.id,
            role_prompt,
            &raw_scan,
            routed_skills,
        )
        .expect("S5StaticSystemPromptPlan is infallible over static policy rows");

        // Layer 3 -> Layer 4: apply global hot-loaded prompt override (or task-scoped dry-run candidate),
        // strictly before Layer 1 TechMaster-exclusive self-evolution overlay.
        let (overridden_prompt, _prompt_src) =
            self.apply_hot_prompt_override_for_task(task_id, profile.id, prompt);
        prompt = overridden_prompt;

        // Strict isolation: ONLY TechMaster (standalone or subagent) loads its evolved
        // prompt overlay & exclusive skills; all other roles never read evolution state.
        if crate::tech_master_evolution::is_tech_master_role(role, subagent_role) {
            match self.load_active_tech_master_overlay_section(chrono::Utc::now()) {
                Ok(Some(overlay)) => {
                    prompt.push_str("\n\n");
                    prompt.push_str(&overlay);
                }
                Ok(None) => {}
                Err(err) => {
                    eprintln!(
                        "[tech_master_evo] failed to load active TechMaster overlay (keeping L0 base): {err}"
                    );
                }
            }
        }
        prompt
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
    ) -> Result<
        (
            Vec<ModelMessage>,
            TurnLayout,
            Option<ha_operators::context_op::layers::TransientPrompt>,
        ),
        ha_types::KernelError,
    > {
        self.assemble_context(task_id, snap, holder, role, None)
    }

    fn assemble_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
        candidate: Option<ha_store::CheckpointTail>,
    ) -> Result<
        (
            Vec<ModelMessage>,
            TurnLayout,
            Option<ha_operators::context_op::layers::TransientPrompt>,
        ),
        ha_types::KernelError,
    > {
        let journal_entries = self.store.replay(&self.store.journal_path(task_id));
        let recipient = snap.agent_key.as_deref().unwrap_or(holder);
        let mail_entries = if journal_needs_legacy_mail_history(&snap.directive, recipient, &journal_entries) {
            self.comm_inbox_history(recipient)
        } else {
            Vec::new()
        };
        let static_system_prompt = self.assemble_static_prompt_for_role_and_task_cached(
            role,
            snap.subagent_role,
            snap.workspace_cwd.as_deref(),
            Some(task_id),
        );
        let (mut memory_prompt, persona_prompt) = if snap.subagent_role.is_none() {
            (
                Some(self.build_scoped_core_memory_prompt(role, snap.project_id.as_deref())),
                self.build_explicit_persona_and_user_prompt(role),
            )
        } else {
            (None, None)
        };
        let mut subagent_boot_briefing: Option<String> = None;
        if crate::tech_master_evolution::is_tech_master_role(role, snap.subagent_role) {
            match self.build_tech_master_boot_briefing(chrono::Utc::now()) {
                Ok((active_version, briefing)) => {
                    if let Err(err) = self.record_task_evolution_version_if_missing(
                        task_id,
                        &journal_entries,
                        &active_version,
                    ) {
                        eprintln!("[tech_master_evo] failed to record task.evolution_version: {err}");
                    }
                    // Preserve static Layer::System KV-cache prefix for ALL roles:
                    // standalone TechMaster receives the briefing in `memory_prompt` (Layer::Memory),
                    // and `SubagentRole::TechMaster` receives it in `effective_snap.directive` (Layer::Directive).
                    if snap.subagent_role.is_none() {
                        match memory_prompt.as_mut() {
                            Some(existing) if !existing.trim().is_empty() => {
                                existing.push_str("\n\n");
                                existing.push_str(&briefing);
                            }
                            _ => {
                                memory_prompt = Some(briefing);
                            }
                        }
                    } else {
                        subagent_boot_briefing = Some(briefing);
                    }
                }
                Err(err) => {
                    eprintln!("[tech_master_evo] failed to build boot history briefing: {err}");
                }
            }
        }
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
                seen_goal_patch_seq: ctx.seen_goal_patch_seq,
                folded_goal_patch_seq: ctx.folded_goal_patch_seq,
                messages: ctx.messages,
            });

        let mcp_policy = ha_operators::mcp_op::resolve_mcp_role_access_policy(
            role,
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let default_mcp_header: Option<String> = if mcp_policy
            == ha_operators::mcp_op::McpRoleAccessPolicy::DefaultOnConfigured
            && !snap.directive.contains("<enabled-mcp-servers>")
        {
            let ws_path = snap
                .workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::Path::new);
            let static_catalog = ha_config::load_static_mcp_catalog(
                &self.config.data_root,
                ws_path,
                &self.config.mcp_sources,
            );
            ha_operators::mcp_op::format_turn_enabled_mcp_servers_header(&static_catalog)
        } else {
            None
        };

        let effective_cwd = snap
            .workspace_cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_skills_scan = self.load_cached_workspace_instructions_scan(effective_cwd);
        let load_skills_block =
            |text: &str, seen: &mut std::collections::HashSet<String>| -> Option<String> {
                let matched = ha_operators::context_op::extract_user_triggered_skills(
                    &raw_skills_scan.all_skills,
                    &[text],
                );
                let mut loaded: Vec<(&ha_operators::context_op::SkillSummaryItem, String)> =
                    Vec::new();
                for skill in matched {
                    let key = skill.name.to_ascii_lowercase();
                    if !seen.insert(key) {
                        continue;
                    }
                    let Ok(raw_body) = std::fs::read_to_string(&skill.path) else {
                        continue;
                    };
                    let body = if raw_body.chars().count() > 16_384 {
                        raw_body.chars().take(16_384).collect::<String>()
                    } else {
                        raw_body
                    };
                    loaded.push((skill, body));
                }
                let refs: Vec<(&ha_operators::context_op::SkillSummaryItem, &str)> =
                    loaded.iter().map(|(s, b)| (*s, b.as_str())).collect();
                ha_operators::context_op::format_user_triggered_skills_block(&refs)
            };

        let staged_snap_owned = if !snap.images.is_empty()
            || subagent_boot_briefing.is_some()
            || default_mcp_header.is_some()
        {
            let mut next = snap.clone();
            if !snap.images.is_empty() {
                let note = stage_task_directive_images(&self.config.data_root, task_id, &snap.images)
                    .map_err(|err| KernelError::Invalid(err.message))?;
                next.images.clear();
                if let Some(lines) = note {
                    if !next.directive.is_empty() {
                        next.directive.push_str("\n\n");
                    }
                    next.directive.push_str(&lines);
                }
            }
            if let Some(briefing) = subagent_boot_briefing {
                if !next.directive.is_empty() {
                    next.directive.push_str("\n\n");
                }
                next.directive.push_str(&briefing);
            }
            if let Some(mcp_hdr) = default_mcp_header {
                if !next.directive.is_empty() {
                    next.directive.push_str("\n\n");
                }
                next.directive.push_str(&mcp_hdr);
            }
            Some(next)
        } else {
            None
        };
        let effective_snap = staged_snap_owned.as_ref().unwrap_or(snap);
        let prefix_ctx = TurnContextPrefixContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    snap: effective_snap,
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
        let project_swarm_policy = (snap.subagent_role.is_none()
            && matches!(
                role,
                ConsoleAgentRole::Implicit | ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
            ))
        .then(|| {
            ha_operators::fsm::evaluate_project_swarm_concurrency_policy(
                &self.get_project_concurrency(snap.project_id.as_deref()),
            )
        });

        let resumed_live = prefix_plan.resumed_live;
        let tail_ctx = TurnContextTailContext {
                    policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
                    snap,
                    holder,
                    journal_entries: &journal_entries,
                    mail_history: &mail_entries,
                    active_failed_provider_children: &active_failed_provider_children,
                    manager_diagnosis: manager_diag.as_ref(),
                    project_swarm_policy,
                    prefix_plan,
                    saved_tail,
        };
        let mut assembled = s5_turn_context_tail_projection_plan()
            .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: include_diag })
            .map_err(KernelError::Invalid)?;

        let mut initial_images: Vec<ha_types::ImageAttachment> = Vec::new();
        let is_fresh_initial_turn = !resumed_live
            && snap.turn_count == 0
            && !journal_entries
                .iter()
                .any(|e| matches!(e.kind.as_str(), "model.text" | "model.reasoning" | "tool.call"));
        if is_fresh_initial_turn && !snap.images.is_empty() {
            let hydrated = hydrate_image_attachments(&snap.images)
                .map_err(|err| KernelError::Invalid(err.message))?;
            initial_images.extend(hydrated);
        }

        for msg in &mut assembled.messages {
            if msg.images.is_empty() {
                continue;
            }
            let raw_imgs = std::mem::take(&mut msg.images);
            let staged_note = stage_task_directive_images(&self.config.data_root, task_id, &raw_imgs)
                .map_err(|err| KernelError::Invalid(err.message))?;
            if let Some(lines) = staged_note {
                if !msg.content.contains("[用户附带图片：") {
                    if !msg.content.is_empty() {
                        msg.content.push_str("\n\n");
                    }
                    msg.content.push_str(&lines);
                }
            }
            let hydrated = hydrate_image_attachments(&raw_imgs)
                .map_err(|err| KernelError::Invalid(err.message))?;
            initial_images.extend(hydrated);
        }

        // Append-only KV-cache-safe `$skill` injection: attach `<user-triggered-skills>` directly
        // to the first User message mentioning each skill so earlier BP1/BP2/BP3/BP4 bytes never move.
        let mut loaded_skills: std::collections::HashSet<String> = std::collections::HashSet::new();
        for msg in &mut assembled.messages {
            if msg.role != MessageRole::User {
                continue;
            }
            if msg.content.contains("<user-triggered-skills>") {
                let mut rest = msg.content.as_str();
                while let Some(idx) = rest.find("<skill name=\"") {
                    rest = &rest[idx + "<skill name=\"".len()..];
                    if let Some(end) = rest.find('"') {
                        loaded_skills.insert(rest[..end].to_ascii_lowercase());
                        rest = &rest[end + 1..];
                    } else {
                        break;
                    }
                }
                continue;
            }
            if let Some(block) = load_skills_block(&msg.content, &mut loaded_skills) {
                if !msg.content.is_empty() {
                    msg.content.push_str("\n\n");
                }
                msg.content.push_str(&block);
            }
        }

        let initial_prompt = if !initial_images.is_empty() {
            Some(ha_operators::context_op::layers::TransientPrompt::Images {
                text: "[用户随消息附带的图片附件（标准多模态编码直传，仅本次请求附带一次，后续轮次以路径占位保留；如需再次查看可调用 read_image）]".to_string(),
                images: initial_images,
            })
        } else {
            None
        };

        Ok((assembled.messages, assembled.layout, initial_prompt))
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
                None => {
                    let mut text = text_fn()?.to_owned();
                    let is_human = entry
                        .data
                        .get("isHumanOrigin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if is_human && !text.contains("<user-triggered-skills>") && text.contains('$') {
                        let task_cwd = self
                            .read_state()
                            .tasks
                            .get(task_id)
                            .and_then(|s| s.workspace_cwd.clone())
                            .filter(|s| !s.trim().is_empty());
                        let scan = self.load_cached_workspace_instructions_scan(task_cwd.as_deref());
                        let matched = ha_operators::context_op::extract_user_triggered_skills(
                            &scan.all_skills,
                            &[text.as_str()],
                        );
                        let mut loaded: Vec<(&ha_operators::context_op::SkillSummaryItem, String)> =
                            Vec::new();
                        for skill in matched {
                            if let Ok(raw_body) = std::fs::read_to_string(&skill.path) {
                                let body = if raw_body.chars().count() > 16_384 {
                                    raw_body.chars().take(16_384).collect::<String>()
                                } else {
                                    raw_body
                                };
                                loaded.push((skill, body));
                            }
                        }
                        let refs: Vec<(&ha_operators::context_op::SkillSummaryItem, &str)> =
                            loaded.iter().map(|(s, b)| (*s, b.as_str())).collect();
                        if let Some(block) =
                            ha_operators::context_op::format_user_triggered_skills_block(&refs)
                        {
                            text.push_str("\n\n");
                            text.push_str(&block);
                        }
                    }
                    PreloadedSwarmPayload::PlainText(text)
                }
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

    #[allow(clippy::too_many_arguments)]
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
                                let tag =
                                    ha_operators::runtime_policy_tables::message_role_prompt_tag(
                                        m.role,
                                    );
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
                if let Some(extra) = parse_gate::first_non_empty(&[custom.as_deref()]) {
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
        let base = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| context_error("context.snapshot", format!("找不到任务快照：{task_id}")))?;
        draft.set_tree_metadata(
            base.active_checkpoint_id.clone(),
            ha_types::CheckpointKind::AutoRotation,
            None,
            None,
            None,
        );
        // Preview the post-commit snapshot through the replay reducer so the next request
        // renders the handoff that was just produced (active_checkpoint_id advances here).
        let candidate = ha_store::snapshot_after_checkpoint(&base, draft.data());
        let tail = ha_store::CheckpointTail {
            checkpoint_id: draft.data().checkpoint_id.clone(),
            retained_steps: rot.retained_steps,
            tail: rot.retained.clone(),
            prompt_pending: true,
        };
        let (mut next_messages, mut next_layout, _) = self
            .assemble_context(task_id, &candidate, holder, role, Some(tail))
            .map_err(|err| context_error("context.assemble", format!("重建上下文失败：{err}")))?;
        let (_, inbox_mask) = ha_operators::fsm::turn_tool_policy_op::resolve_tool_surface(
            role,
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let inbox_allowed = ha_config::authorized_tools_for_mask(inbox_mask);
        self.append_inbox_notices(holder, inbox_allowed, &mut next_layout.inbox, &mut next_messages);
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

    pub(crate) fn rebuild_context_after_checkpoint_branch(
        &self,
        task_id: &str,
        holder: &String,
        role: ConsoleAgentRole,
        _tools: &[ToolDefinition],
        reset: &crate::PendingContextReset,
    ) -> Result<(Vec<ModelMessage>, TurnLayout), RetryError> {
        let candidate = self.store.rebuild_task_snapshot(task_id).ok_or_else(|| {
            context_error("context.snapshot", format!("找不到任务快照：{task_id}"))
        })?;
        self.clear_live_turn_context(task_id);
        let (mut next_messages, mut next_layout, _) = self
            .assemble_context(task_id, &candidate, holder, role, None)
            .map_err(|err| context_error("context.assemble", format!("分支切换重建上下文失败：{err}")))?;
        let (_, inbox_mask) = ha_operators::fsm::turn_tool_policy_op::resolve_tool_surface(
            role,
            candidate.subagent_role,
            candidate.is_design_member(),
            !candidate.write_scope.is_empty(),
        );
        let inbox_allowed = ha_config::authorized_tools_for_mask(inbox_mask);
        self.append_inbox_notices(holder, inbox_allowed, &mut next_layout.inbox, &mut next_messages);
        if let Some(ref reminder) = reset.reminder_message {
            if !reminder.trim().is_empty() {
                next_messages.push(ha_types::ModelMessage {
                    role: ha_types::MessageRole::User,
                    content: reminder.clone(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
        }
        Ok((next_messages, next_layout))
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
mod image_staging_tests {
    use super::*;

    #[test]
    fn stage_and_read_image_roundtrip_and_rejects_escape() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("test-read-image-{}", std::process::id()));
        if let Err(err) = std::fs::remove_dir_all(&root) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][turn_loop] remove test dir {} failed: {err}", root.display());
            }
        }
        let data_root = root.join("data");
        let ws_root = root.join("ws");
        std::fs::create_dir_all(&ws_root).unwrap();

        // Minimal 1x1 PNG bytes
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let img = ha_types::ImageAttachment {
            id: None,
            mime_type: "image/png".into(),
            data_url: format!("data:image/png;base64,{png_b64}"),
            local_path: None,
            name: Some("pixel.png".into()),
            size_bytes: None,
        };

        let note = stage_task_directive_images(&data_root, "task-img-1", &[img])
            .unwrap()
            .expect("staged note");
        let staged_path = data_root
            .join("artifacts")
            .join("task-images")
            .join("task-img-1")
            .join("msg-0-img-0.png");
        assert!(staged_path.is_file());
        assert!(note.contains("msg-0-img-0.png"));

        // Re-load from task-images dir
        let (loaded, display_path, byte_len) = load_local_image_attachment(
            &ws_root,
            &data_root,
            "task-img-1",
            &staged_path.display().to_string(),
        )
        .expect("should load staged task image");
        assert_eq!(loaded.mime_type, "image/png");
        assert!(loaded.data_url.starts_with("data:image/png;base64,"));
        assert!(display_path.ends_with("msg-0-img-0.png"));
        assert!(byte_len > 0);

        // Reject out-of-sandbox path
        let outside = root.join("secret.png");
        std::fs::write(&outside, b"fake").unwrap();
        let err = load_local_image_attachment(
            &ws_root,
            &data_root,
            "task-img-1",
            &outside.display().to_string(),
        )
        .unwrap_err();
        assert!(err.contains("越界"), "unexpected error: {err}");

        // Reject unsupported extension inside workspace
        let txt = ws_root.join("notes.txt");
        std::fs::write(&txt, b"hello").unwrap();
        let err = load_local_image_attachment(&ws_root, &data_root, "task-img-1", "notes.txt")
            .unwrap_err();
        assert!(err.contains("不支持的图片格式"), "unexpected error: {err}");

        // TransientPrompt::Images carries images once into message()
        let prompt = ha_operators::context_op::layers::TransientPrompt::Images {
            text: "once".into(),
            images: vec![loaded],
        };
        let msg = prompt.message();
        assert_eq!(msg.images.len(), 1);
        assert_eq!(msg.content, "once");

        // stage_chat_image_attachments writes to chat-images dir and strips data_url;
        // hydrate_image_attachments reloads data_url from local_path.
        let inbound = ha_types::ImageAttachment {
            id: Some("img-inbound-1".into()),
            mime_type: "image/png".into(),
            data_url: format!("data:image/png;base64,{png_b64}"),
            local_path: None,
            name: Some("mobile-shot.png".into()),
            size_bytes: None,
        };
        let staged = stage_chat_image_attachments(&data_root, vec![inbound]);
        assert_eq!(staged.len(), 1);
        assert!(staged[0].data_url.is_empty(), "data_url must be stripped after staging");
        let local_path = staged[0].local_path.as_deref().expect("local_path set");
        assert!(std::path::Path::new(local_path).is_file());
        assert!(local_path.contains("chat-images"));

        // Hydrate restores full data_url
        let hydrated = hydrate_image_attachments(&staged).expect("hydrate from local_path");
        assert_eq!(hydrated.len(), 1);
        assert!(hydrated[0].data_url.starts_with("data:image/png;base64,"));
        assert_eq!(hydrated[0].local_path.as_deref(), Some(local_path));

        // read_image also permits chat-images root
        let (reloaded, _, _) =
            load_local_image_attachment(&ws_root, &data_root, "task-img-1", local_path)
                .expect("read_image must allow chat-images root");
        assert_eq!(reloaded.local_path.as_deref(), Some(local_path));

        if let Err(err) = std::fs::remove_dir_all(&root) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][turn_loop] remove test dir {} failed: {err}", root.display());
            }
        }
    }

    #[tokio::test]
    async fn assemble_turn_context_injects_user_triggered_skills_only_when_triggered() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("test-user-skill-ctx-{}", uuid::Uuid::new_v4().simple()));
        let data_root = root.join("data");
        let ws_root = root.join("ws");
        let manual_dir = ws_root.join(".agents").join("skills").join("manual-check");
        std::fs::create_dir_all(&manual_dir).unwrap();
        std::fs::write(
            manual_dir.join("SKILL.md"),
            "---\nname: manual-check\ndescription: Manual check skill\ndisable-model-invocation: true\nuser-invocable: true\n---\n\n# Manual Check\nMANUAL_SKILL_SENTINEL_XYZ\n",
        )
        .unwrap();

        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_root),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("CtxWS", ws_root.to_str().unwrap(), None, None);
        let pid = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&pid);

        let ordinary = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Ordinary".into(),
                    directive: "你好，帮我看一下状态".into(),
                    project_id: Some(pid.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit_key.clone()),
                    initial_owner: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_root.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let (ord_msgs, _, ord_prompt) = rt
            .assemble_turn_context(&ordinary.task_id, &ordinary, &explicit_key, ConsoleAgentRole::Explicit)
            .unwrap();
        assert!(
            ord_msgs.iter().all(|m| !m.content.contains("MANUAL_SKILL_SENTINEL_XYZ") && !m.content.contains("manual-check")),
            "ordinary turn must not contain untriggered manual-only skill"
        );
        assert!(ord_prompt.is_none());

        let triggered = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Triggered".into(),
                    directive: "$manual-check 帮我查一下".into(),
                    project_id: Some(pid.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit_key.clone()),
                    initial_owner: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_root.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let (trig_msgs, _, trig_prompt) = rt
            .assemble_turn_context(&triggered.task_id, &triggered, &explicit_key, ConsoleAgentRole::Explicit)
            .unwrap();
        assert!(
            trig_msgs.iter().any(|m| m.content.contains("<user-triggered-skills>") && m.content.contains("MANUAL_SKILL_SENTINEL_XYZ")),
            "triggered turn must inject <user-triggered-skills> body"
        );
        assert!(trig_prompt.is_none(), "skill injection must be append-only, not TransientPrompt");

        // Multi-turn KV-cache safety: Turn 1 BP1/BP2/BP3 bytes stay identical when Turn 2 triggers $manual-check.
        let slash_non_trig = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "SlashNotSkill".into(),
                    directive: "/manual-check 第一轮问题".into(),
                    project_id: Some(pid),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit_key.clone()),
                    initial_owner: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_root.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let (before_msgs, _, _) = rt
            .assemble_turn_context(&slash_non_trig.task_id, &slash_non_trig, &explicit_key, ConsoleAgentRole::Explicit)
            .unwrap();
        assert!(before_msgs.iter().all(|m| !m.content.contains("MANUAL_SKILL_SENTINEL_XYZ")));

        rt.record_task_input(&slash_non_trig.task_id, "$manual-check 第二轮检查", "user_chat", None, &[], true)
            .unwrap();
        rt.record_task_input(&slash_non_trig.task_id, "$manual-check 第三轮重复提及", "user_chat", None, &[], true)
            .unwrap();
        let (after_msgs, _, after_prompt) = rt
            .assemble_turn_context(&slash_non_trig.task_id, &slash_non_trig, &explicit_key, ConsoleAgentRole::Explicit)
            .unwrap();
        assert!(after_prompt.is_none());
        assert_eq!(before_msgs[0].content, after_msgs[0].content, "BP1/BP2 system prompt must stay byte-identical");
        assert_eq!(before_msgs[1].content, after_msgs[1].content, "BP3 first user turn must stay byte-identical");
        let injected_count = after_msgs
            .iter()
            .filter(|m| m.content.contains("MANUAL_SKILL_SENTINEL_XYZ"))
            .count();
        assert_eq!(injected_count, 1, "skill body must be injected once on first mentioning turn only");

        drop(rt);
        let _ = std::fs::remove_dir_all(&root);
    }
}

