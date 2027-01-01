// @evolution:slow-bedrock
use std::sync::Arc;
use super::*;
use ha_operators::context_op::budget::Budget;
use ha_operators::fsm::object_coupling_table::{SWARM_BOARD_INPUT, SWARM_DIRECTED_INPUT};
use ha_operators::subjects::s5_turn_context_plan::{
    build_context_failure_event_pure,
    build_fold_commit_receipt_pure, collect_provider_escalation_child_ids,
    context_retry_error, decode_agy_image_attachments_pure,
    journal_needs_legacy_mail_history,
    prepare_rotated_checkpoint_draft_input_pure,
    s5_checkpoint_rotation_commit_plan,
    s5_step_context_budget_plan, s5_turn_context_prefix_and_resume_plan,
    s5_turn_context_tail_projection_plan,
    AdmittedCheckpointRotationDecision, AdmittedStepContextBudgetOutcome,
    CheckpointRotationCommitContext, CheckpointRotationCommitRequest,
    FoldCommitReceipt, PreloadedSwarmInputEntry, PreloadedSwarmPayload, StepContextBudgetContext,
    StepContextBudgetRequest, TurnContextPrefixContext, TurnContextPrefixRequest,
    TurnContextTailContext, TurnContextTailRequest, turn_context_policy_from_tunables,
};
#[cfg(test)]
use ha_operators::fsm::SHARED_MAIN_SESSION_IDLE_DIRECTIVE;
#[cfg(test)]
use ha_operators::subjects::s5_turn_context_plan::{
    compute_next_seen_journal_len_pure, has_unconsumed_midturn_input_pure,
};
use ha_operators::subjects::s5_turn_verification::{
    classify_board_delivery, resolve_board_batch_since_cursor, ParsedBoardDelivery,
};
use ha_types::{CachedLiveTurnContext, TurnCheckpointTail};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashSet;

pub(crate) use ha_operators::subjects::s5_turn_context_plan::{
    task_input_spec, PendingCheckpointRotation, RotationResult, StepBudgetPlan, TurnLayout,
};

pub(crate) fn is_android_local_edition() -> bool {
    cfg!(target_os = "android")
        || std::env::var("HA_ANDROID_LOCAL_EDITION")
            .ok()
            .as_deref()
            == Some("1")
}

pub(crate) fn format_android_local_workspace_appendix(data_root: &std::path::Path) -> String {
    let env_or = |key: &str, fallback: String| -> String {
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or(fallback)
    };
    let documents_dir = env_or(
        "HA_ANDROID_DOCUMENTS_DIR",
        ha_operators::android_storage_policy_op::ANDROID_DEFAULT_DOCUMENTS_DIR.to_string(),
    );
    let downloads_dir = env_or(
        "HA_ANDROID_DOWNLOADS_DIR",
        ha_operators::android_storage_policy_op::ANDROID_DEFAULT_DOWNLOADS_DIR.to_string(),
    );
    let pictures_dir = env_or(
        "HA_ANDROID_PICTURES_DIR",
        ha_operators::android_storage_policy_op::ANDROID_DEFAULT_PICTURES_DIR.to_string(),
    );
    let tmp_dir = env_or(
        "HA_ANDROID_TMP_DIR",
        data_root.join("tmp").display().to_string(),
    );
    let memory_dir = env_or(
        "HA_ANDROID_MEMORY_DIR",
        data_root.join("memory").display().to_string(),
    );
    ha_config::android_local_workspace_prompt()
        .replace("{data_root}", &data_root.display().to_string())
        .replace("{documents_dir}", &documents_dir)
        .replace("{downloads_dir}", &downloads_dir)
        .replace("{pictures_dir}", &pictures_dir)
        .replace("{tmp_dir}", &tmp_dir)
        .replace("{memory_dir}", &memory_dir)
}

pub(in crate::turn_loop) fn context_error(code: &str, message: impl Into<String>) -> RetryError {
    context_retry_error(code, message)
}

pub(crate) fn active_resumed_checkpoint(
    snap: &TaskSnapshot,
) -> Option<&ha_types::CheckpointData> {
    snap.active_checkpoint_id
        .as_deref()
        .and_then(|aid| snap.checkpoints.iter().find(|ck| ck.checkpoint_id == aid))
        .or(snap.checkpoint.as_ref())
}

/// Neutralizes obsolete tool calls and their matching tool results when resuming across
/// a tool-schema version boundary while preserving all factual content in plain text.
pub(in crate::turn_loop) fn sanitize_obsolete_tool_calls_in_messages(
    messages: &mut [ModelMessage],
    allowed_tool_names: &[&str],
) -> Vec<String> {
    let allowed: HashSet<&str> = allowed_tool_names.iter().copied().collect();
    let mut retired_names = std::collections::BTreeSet::new();
    let mut retired_call_ids = HashSet::new();

    for msg in messages.iter_mut() {
        if msg.role == MessageRole::Assistant && !msg.tool_calls.is_empty() {
            let mut kept = Vec::with_capacity(msg.tool_calls.len());
            let mut archived_notes = Vec::new();
            for tc in msg.tool_calls.drain(..) {
                if allowed.contains(tc.name.as_str()) {
                    kept.push(tc);
                } else {
                    retired_names.insert(tc.name.clone());
                    retired_call_ids.insert(tc.call_id.clone());
                    archived_notes.push(format!(
                        "[archived tool call retired across schema transition: name={} id={}]",
                        tc.name, tc.call_id
                    ));
                }
            }
            msg.tool_calls = kept;
            if !archived_notes.is_empty() {
                let joined = archived_notes.join("\n");
                if !msg.content.trim().is_empty() {
                    msg.content.push_str("\n\n");
                }
                msg.content.push_str(&joined);
            }
        } else if msg.role == MessageRole::Tool {
            let retired_id = msg
                .tool_call_id
                .as_deref()
                .filter(|id| retired_call_ids.contains(*id))
                .map(ToString::to_string);
            if let Some(id) = retired_id {
                msg.role = MessageRole::User;
                msg.tool_call_id = None;
                let prefix = format!("[archived tool result id={id}] ");
                if !msg.content.starts_with(&prefix) {
                    msg.content = format!("{prefix}{}", msg.content);
                }
            }
        }
    }

    retired_names.into_iter().collect()
}

pub(in crate::turn_loop) fn format_checkpoint_version_transition_notice(
    compat: &ha_types::CheckpointVersionCompat,
    checkpoint_id: &str,
    retired_tools: &[String],
) -> Option<String> {
    let ha_types::CheckpointVersionCompat::Mismatch {
        checkpoint_policy,
        current_policy,
        checkpoint_tool_schema,
        current_tool_schema,
        policy_mismatch,
        tool_schema_mismatch,
        is_legacy_unversioned,
    } = compat
    else {
        return None;
    };

    let cp_policy_label = checkpoint_policy.as_deref().unwrap_or("legacy");
    let cp_schema_label = checkpoint_tool_schema.as_deref().unwrap_or("legacy");
    let retired_suffix = if retired_tools.is_empty() {
        String::new()
    } else {
        format!(
            " 请勿复用已退役工具名：{}。",
            retired_tools.join(", ")
        )
    };
    let body = if *is_legacy_unversioned {
        format!(
            "检测到历史未标记版本的 Checkpoint（policy: legacy->{current_policy}, tool-schema: legacy->{current_tool_schema}）。已保留摘要与尾步事实，活跃工具声明已重置为当前运行时契约。请仅调用当前运行时声明的工具。{retired_suffix}"
        )
    } else if *tool_schema_mismatch && *policy_mismatch {
        format!(
            "检测到 Checkpoint 跨版本恢复（策略：{cp_policy_label}->{current_policy}，工具 Schema：{cp_schema_label}->{current_tool_schema}）。已保留摘要与尾步事实，活跃工具声明已重置为当前运行时契约。请仅调用当前运行时声明的工具。{retired_suffix}"
        )
    } else if *tool_schema_mismatch {
        format!(
            "检测到 Checkpoint 工具 Schema 变更（{cp_schema_label}->{current_tool_schema}）。已保留摘要与尾步事实，活跃工具声明已重置为当前运行时契约。请仅调用当前运行时声明的工具。{retired_suffix}"
        )
    } else {
        format!(
            "检测到 Checkpoint 策略版本变更（{cp_policy_label}->{current_policy}）。已保留摘要、尾步事实与当前工具声明，请按当前运行时策略继续执行。"
        )
    };
    Some(format!(
        "<checkpoint-version-transition checkpoint-id=\"{checkpoint_id}\" policy=\"{cp_policy_label}->{current_policy}\" tool-schema=\"{cp_schema_label}->{current_tool_schema}\">\n{body}\n</checkpoint-version-transition>"
    ))
}

pub(in crate::turn_loop) fn apply_checkpoint_version_transition(
    messages: &mut Vec<ModelMessage>,
    checkpoint_id: &str,
    compat: &ha_types::CheckpointVersionCompat,
    allowed_tool_names: &[&str],
    initial_retired_tools: Vec<String>,
) -> Vec<String> {
    let mut retired = std::collections::BTreeSet::from_iter(initial_retired_tools);
    if compat.requires_tool_schema_reset() {
        for name in sanitize_obsolete_tool_calls_in_messages(messages, allowed_tool_names) {
            retired.insert(name);
        }
    }
    let retired_list: Vec<String> = retired.into_iter().collect();
    if let Some(notice) = format_checkpoint_version_transition_notice(compat, checkpoint_id, &retired_list) {
        let marker = format!("<checkpoint-version-transition checkpoint-id=\"{checkpoint_id}\"");
        if !messages.iter().any(|m| m.content.contains(&marker)) {
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: notice,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
        }
    }
    retired_list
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

pub(crate) use ha_operators::fsm::shared_main_projection_op::SharedMainDirectiveProjection;

fn append_dynamic_tail_digest(
    messages: &mut Vec<ha_types::ModelMessage>,
    frozen_len: usize,
    digest: String,
) {
    if messages.len() > frozen_len
        && messages
            .last()
            .is_some_and(|m| m.role == MessageRole::User)
    {
        if let Some(last_user) = messages.last_mut() {
            if !last_user.content.is_empty() {
                last_user.content.push_str("\n\n");
            }
            last_user.content.push_str(&digest);
        }
    } else {
        messages.push(ha_types::ModelMessage {
            role: MessageRole::User,
            content: digest,
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        });
    }
}

pub(crate) fn project_shared_main_session_directive(
    snap: &TaskSnapshot,
    journal_entries: &[ha_types::JournalEntry],
    _has_live_children: bool,
) -> SharedMainDirectiveProjection {
    ha_operators::fsm::shared_main_projection_op::project_shared_main_session_directive_pure(
        snap,
        journal_entries,
    )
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

/// Loads a local image that has ALREADY passed the unified `S5ToolSandboxPlan` /
/// `check_workspace_boundary` gate (zero hardcoded path allowlist).
pub(crate) fn load_admitted_image_attachment_with_max_bytes(
    resolved_path: &std::path::Path,
    max_read_image_bytes: u64,
) -> Result<(ha_types::ImageAttachment, String, usize), String> {
    let canonical = resolved_path
        .canonicalize()
        .map_err(|err| format!("无法访问图片文件 {}: {err}", resolved_path.display()))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|err| format!("无法读取图片文件元数据 {}: {err}", canonical.display()))?;
    if !meta.is_file() {
        return Err(format!("目标路径不是普通文件：{}", canonical.display()));
    }
    if meta.len() > max_read_image_bytes {
        return Err(format!(
            "图片文件过大（{} bytes > {} bytes 上限）：{}",
            meta.len(),
            max_read_image_bytes,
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

fn is_protected_prompt_section(heading: &str) -> bool {
    let lower = heading.trim().to_ascii_lowercase();
    lower.contains("agents.md")
        || lower.starts_with("available skills")
        || lower == "workspace skills"
        || lower == "workspace instructions precedence"
}

fn apply_prompt_section_overrides(
    mut prompt: String,
    overrides: &BTreeMap<String, String>,
) -> String {
    if overrides.is_empty() {
        return prompt;
    }
    for (raw_key, raw_body) in overrides {
        let trimmed = raw_key.trim();
        let heading = trimmed.strip_prefix("## ").unwrap_or(trimmed).trim();
        if heading.is_empty() || is_protected_prompt_section(heading) {
            continue;
        }
        let body = raw_body.trim();
        let lines: Vec<&str> = prompt.lines().collect();
        let mut start_idx: Option<usize> = None;
        let mut end_idx: usize = lines.len();
        for (idx, line) in lines.iter().enumerate() {
            if let Some(rest) = line.strip_prefix("## ") {
                if start_idx.is_none() {
                    if rest.trim().eq_ignore_ascii_case(heading) {
                        start_idx = Some(idx);
                    }
                } else {
                    end_idx = idx;
                    break;
                }
            }
        }
        if let Some(s) = start_idx {
            let mut next_lines: Vec<String> = lines[..=s].iter().map(|l| (*l).to_string()).collect();
            if !body.is_empty() {
                next_lines.push(body.to_string());
            }
            if end_idx < lines.len() {
                if !body.is_empty() {
                    next_lines.push(String::new());
                }
                next_lines.extend(lines[end_idx..].iter().map(|l| (*l).to_string()));
            }
            prompt = next_lines.join("\n");
        } else if !body.is_empty() {
            if !prompt.is_empty() {
                prompt.push_str("\n\n");
            }
            prompt.push_str(&format!("## {heading}\n{body}"));
        }
    }
    prompt
}

#[derive(Debug, Clone)]
pub struct AgentDebugContextProjection {
    pub role: ConsoleAgentRole,
    pub system_prompt: String,
    pub role_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub effective_cwd: Option<String>,
}

/// Inputs for committing a rotated checkpoint and rebuilding the next turn context.
pub(crate) struct RotatedCheckpointCommitParams<'a> {
    pub(crate) task_id: &'a str,
    pub(crate) snap: &'a TaskSnapshot,
    pub(crate) holder: &'a String,
    pub(crate) role: ConsoleAgentRole,
    pub(crate) endpoint: &'a ha_types::ModelEndpointConfig,
    pub(crate) tools: &'a [ToolDefinition],
    pub(crate) turn_file_changes: &'a [FileChangeRecord],
    pub(crate) rot: PendingCheckpointRotation,
    pub(crate) summary_text: &'a str,
    pub(crate) prompt: Option<&'a ha_operators::context_op::layers::TransientPrompt>,
    pub(crate) atomic_save: Option<&'a crate::PendingAtomicCheckpointSave>,
}

impl KernelRuntime {
    pub(super) fn confirm_turn_resume(&self, task_id: &str, layout: &mut TurnLayout) -> Result<(), String> {
        if let Some(id) = layout.take_pending_resume_checkpoint_id() {
            self.store.confirm_checkpoint_prompt(task_id, &id).map_err(|err| err.to_string())?;
        }
        if let Some(startup_seq) = layout.take_pending_boot_recovery_seq() {
            self.store
                .append(
                    &self.store.journal_path(task_id),
                    ha_operators::context_op::BOOT_RECOVERY_NOTICE_PRESENTED_EVENT,
                    BTreeMap::from([("startupSeq".into(), serde_json::json!(startup_seq))]),
                )
                .map_err(|err| err.to_string())?;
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
        let st = self.read_scheduler();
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
            subagent_role: task.and_then(|s| s.policy_subagent_role()),
            is_design_agent: task.is_some_and(|s| s.is_design_member()),
            write_scope: task.map_or(&[], |s| s.write_scope.as_slice()),
            is_active_ceo_node: self.is_active_ceo_node(),
            project_has_inflight_execution,
            has_enabled_mcp_servers: task.is_some_and(|s| !s.enabled_mcp_servers.is_empty()),
        })
    }
    pub fn invalidate_workspace_instructions_cache(&self) {
        self.projection_caches
            .workspace_instructions_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Resolves the directory used for loading `AGENTS.md` and project-level skills.
    /// Priority order:
    /// 1. `task_workspace_cwd` (so an isolated worktree's own `AGENTS.md`/skills win,
    ///    even when the project's registered container directory lacks them)
    /// 2. Git main repo root of `task_workspace_cwd`
    /// 3. Registered project `cwd`
    /// 4. Git main repo root of registered project `cwd`
    /// Picks the first candidate containing `AGENTS.md`, `CLAUDE.md`, or a known
    /// project skills directory; otherwise falls back to the first existing directory.
    pub(crate) fn canonical_instructions_cwd(
        &self,
        project_id: Option<&str>,
        task_workspace_cwd: Option<&str>,
    ) -> Option<String> {
        fn dir_has_workspace_instructions(dir: &std::path::Path) -> bool {
            dir.join("AGENTS.md").is_file()
                || dir.join("CLAUDE.md").is_file()
                || dir.join(".agents/skills").is_dir()
                || dir.join(".claude/skills").is_dir()
                || dir.join(".humanagent/skills").is_dir()
        }
        fn push_unique(out: &mut Vec<String>, candidate: String) {
            let trimmed = candidate.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        let mut candidates: Vec<String> = Vec::with_capacity(4);
        if let Some(task_cwd) = task_workspace_cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            push_unique(&mut candidates, task_cwd.to_string());
            if let Some(main_root) =
                ha_operators::tool_ops::resolve_git_main_repo_root(std::path::Path::new(task_cwd))
            {
                push_unique(&mut candidates, main_root.to_string_lossy().into_owned());
            }
        }
        if let Some(reg_cwd) = project_id
            .map(str::trim)
            .filter(|pid| !pid.is_empty() && !ha_types::is_global_project(pid))
            .and_then(|pid| self.find_project_cwd(pid))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            push_unique(&mut candidates, reg_cwd.clone());
            if let Some(main_root) =
                ha_operators::tool_ops::resolve_git_main_repo_root(std::path::Path::new(&reg_cwd))
            {
                push_unique(&mut candidates, main_root.to_string_lossy().into_owned());
            }
        }
        if let Some(hit) = candidates
            .iter()
            .find(|c| dir_has_workspace_instructions(std::path::Path::new(c.as_str())))
        {
            return Some(hit.clone());
        }
        if let Some(existing) = candidates
            .iter()
            .find(|c| std::path::Path::new(c.as_str()).is_dir())
        {
            return Some(existing.clone());
        }
        candidates.into_iter().next()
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
        self.assemble_static_prompt_for_role_task_and_project_cached(
            role,
            subagent_role,
            workspace_cwd,
            None,
            None,
        )
    }

    pub(crate) fn assemble_static_prompt_for_role_task_and_project_cached(
        &self,
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
        task_id: Option<&str>,
        project_id: Option<&str>,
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
        prompt = ha_operators::context_op::normalize_workspace_skill_prompt_paths(
            &prompt,
            workspace_cwd,
        );

        // On Android Local Edition, pin the direct-CEO role + user-visible directory contract
        // inside the static BP1 prefix so KV-cache never shifts across turns.
        if is_android_local_edition()
            && matches!(
                role,
                ConsoleAgentRole::Ceo
                    | ConsoleAgentRole::Explicit
                    | ConsoleAgentRole::Implicit
                    | ConsoleAgentRole::TechMaster
            )
        {
            prompt.push_str("\n\n");
            prompt.push_str(&format_android_local_workspace_appendix(&self.config.data_root));
        }

        // Layer 3 -> Layer 4: check unified PluginHost declarative prompt override first
        // (routed strictly via PLUGIN_ROUTING_DECISION_TABLE for project/rehearsal isolation),
        // falling back to legacy hot-loaded prompt override for non-plugin projects.
        let project_scope = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                task_id
                    .and_then(|tid| self.store.rebuild_task_snapshot(tid))
                    .and_then(|s| s.project_id)
            })
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
        match self
            .plugin_host
            .resolve_declarative_prompt_override(&project_scope, profile.id)
        {
            Ok(Some((plugin_prompt, _src))) => {
                prompt = plugin_prompt;
            }
            Ok(None) => {
                let (overridden_prompt, _prompt_src) =
                    self.apply_hot_prompt_override_for_task(task_id, profile.id, prompt);
                prompt = overridden_prompt;
            }
            Err(err) => {
                eprintln!(
                    "[plugin-host] declarative prompt override error for project='{project_scope}' role='{}': {err}",
                    profile.id
                );
                if !project_scope.starts_with("rehearsal:") {
                    let (overridden_prompt, _prompt_src) =
                        self.apply_hot_prompt_override_for_task(task_id, profile.id, prompt);
                    prompt = overridden_prompt;
                }
            }
        }

        let prompt_overrides = self.bedrock_tunables().context.prompt_section_overrides;
        if !prompt_overrides.is_empty() {
            prompt = apply_prompt_section_overrides(prompt, &prompt_overrides);
        }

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

    fn force_global_project_agents_block(
        &self,
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        project_id: Option<&str>,
        workspace_cwd: Option<&str>,
    ) -> Option<String> {
        let cwd = self.canonical_instructions_cwd(project_id, workspace_cwd)?;
        let raw = self.load_cached_workspace_instructions_scan(Some(&cwd));
        let profile = ha_config::prompt_profile(role, subagent_role);
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        let breakdown = ha_operators::context_op::inspect_workspace_instructions_from_scan(
            ha_operators::context_op::ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            profile.id,
            &raw,
            routed_skills,
        )
        .ok()?;
        let parts: Vec<String> = breakdown
            .agents_md
            .into_iter()
            .filter(|item| item.scope.as_str() == "Project AGENTS.md")
            .map(|item| format!("## {}\n{}", item.scope, item.content))
            .collect();
        (!parts.is_empty()).then(|| {
            format!(
                "## Project Workspace Instructions (dynamic; static BP1 prefix remains global)\n{}",
                parts.join("\n\n")
            )
        })
    }

    pub fn debug_context_projection(
        &self,
        agent_key: &str,
        latest_task: Option<&crate::ProjectedTask>,
    ) -> AgentDebugContextProjection {
        self.debug_context_projection_for_snapshot(agent_key, latest_task.map(|t| &t.snapshot))
    }

    fn debug_context_projection_for_snapshot(
        &self,
        agent_key: &str,
        snapshot: Option<&TaskSnapshot>,
    ) -> AgentDebugContextProjection {
        let role = ConsoleAgentRole::from_agent_key(agent_key);
        let subagent_role = snapshot.and_then(|t| t.policy_subagent_role());
        let effective_cwd = snapshot
            .and_then(|t| t.workspace_cwd.clone())
            .or_else(|| Some(self.config.agent_cwd.display().to_string()));
        let force_global_static_scope =
            ha_operators::memory_lifecycle_op::lookup_memory_persona_role_policy(role)
                .force_global_static_prefix_and_cache_slot;
        let instructions_cwd = if force_global_static_scope {
            None
        } else {
            self.canonical_instructions_cwd(
                snapshot.and_then(|t| t.project_id.as_deref()),
                effective_cwd.as_deref(),
            )
        };
        let static_project_scope = if force_global_static_scope {
            Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        } else {
            snapshot.and_then(|t| t.project_id.as_deref())
        };
        let role_prompt = ha_config::prompt_profile(role, subagent_role).prompt.trim().to_owned();
        let mut system_prompt = self.assemble_static_prompt_for_role_task_and_project_cached(
            role,
            subagent_role,
            instructions_cwd.as_deref(),
            snapshot.map(|t| t.task_id.as_str()),
            static_project_scope,
        );
        if force_global_static_scope && role == ConsoleAgentRole::Ceo {
            if let Some(block) = self.force_global_project_agents_block(
                role,
                subagent_role,
                snapshot.and_then(|t| t.project_id.as_deref()),
                effective_cwd.as_deref(),
            ) {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&block);
            }
        }
        let tools = self.turn_tool_policy(role, snapshot).tools;
        AgentDebugContextProjection { role, system_prompt, role_prompt, tools, effective_cwd }
    }

    /// Estimate the assembled context size that will be sent on the next request after a
    /// compaction boundary: static system/role prompt, tool schemas, rendered checkpoint
    /// context and the task directive. Compaction telemetry must not report only the
    /// checkpoint summary/detail bytes as the whole context.
    pub(crate) fn estimate_context_tokens_for_snapshot(
        &self,
        snap: &TaskSnapshot,
        holder_agent: &str,
    ) -> usize {
        let entries = self.store.replay(&self.store.journal_path(&snap.task_id));
        self.estimate_context_tokens_for_snapshot_with_entries(snap, holder_agent, &entries)
    }

    pub(crate) fn estimate_context_tokens_for_snapshot_with_fold_receipt(
        &self,
        snap: &TaskSnapshot,
        holder_agent: &str,
        receipt: &FoldCommitReceipt,
    ) -> usize {
        let mut entries = self.store.replay(&self.store.journal_path(&snap.task_id));
        entries.push(ha_types::JournalEntry {
            seq: entries.last().map(|e| e.seq + 1).unwrap_or(0),
            ts: String::new(),
            kind: receipt.event_kind.to_string(),
            data: receipt.payload.clone(),
        });
        self.estimate_context_tokens_for_snapshot_with_entries(snap, holder_agent, &entries)
    }

    fn estimate_context_tokens_for_snapshot_with_entries(
        &self,
        snap: &TaskSnapshot,
        holder_agent: &str,
        entries: &[ha_types::JournalEntry],
    ) -> usize {
        let projection = self.debug_context_projection_for_snapshot(holder_agent, Some(snap));
        let system_tokens = ha_operators::context_op::budget::estimate(&projection.system_prompt);
        let tool_tokens = ha_operators::context_op::budget::tool_tokens(&projection.tools);
        let checkpoint_context =
            ha_operators::context_op::build_history_window(&snap.checkpoints, entries);
        let checkpoint_tokens = ha_operators::context_op::budget::estimate(&checkpoint_context);
        let directive_tokens = ha_operators::context_op::budget::estimate(&snap.directive);
        system_tokens
            .saturating_add(tool_tokens)
            .saturating_add(checkpoint_tokens)
            .saturating_add(directive_tokens)
    }

    fn build_recent_session_delivery_handoff(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
    ) -> Option<String> {
        if !snap.checkpoints.is_empty() || snap.subagent_role.is_some() {
            return None;
        }
        let agent_key = snap.agent_key.as_deref()?.trim();
        let session_id = snap.session_id.as_deref()?.trim();
        if agent_key.is_empty() || session_id.is_empty() {
            return None;
        }
        let catalog_limit = self.bedrock_tunables().context.recent_goals_catalog_limit;
        let mut closed_roots: Vec<Arc<TaskSnapshot>> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    t.task_id != task_id
                        && !t.archived
                        && t.subagent_role.is_none()
                        && t.stage == Some(ha_types::TaskStage::Closed)
                        && t.agent_key.as_deref().map(str::trim) == Some(agent_key)
                        && t.session_id.as_deref().map(str::trim) == Some(session_id)
                        && !t.checkpoints.is_empty()
                })
                .cloned()
                .collect()
        };
        closed_roots.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let prev = closed_roots.first()?;
        let lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
            &prev.checkpoints,
            prev.active_checkpoint_id.as_deref(),
        );
        let prev_ckpt = lineage
            .active_spine
            .last()
            .copied()
            .or(prev.checkpoint.as_ref())
            .filter(|ck| ck.outcome != "continued");
        let handoff = prev_ckpt.map(|ck| {
            ha_operators::context_op::render_recent_session_delivery_handoff(
                &prev.task_id,
                ck,
                &[],
            )
        });
        let catalog_items: Vec<ha_operators::goal_patch_op::RecentGoalCatalogItem> = closed_roots
            .iter()
            .take(catalog_limit)
            .filter_map(|t| {
                let t_lineage = ha_operators::checkpoint_tree_op::resolve_active_checkpoint_lineage(
                    &t.checkpoints,
                    t.active_checkpoint_id.as_deref(),
                );
                let final_ckpt = t_lineage
                    .active_spine
                    .last()
                    .copied()
                    .or(t.checkpoint.as_ref())?;
                let mut goal_tags: Vec<String> = Vec::new();
                for tag in &final_ckpt.tags {
                    if tag.starts_with("goal:") && !goal_tags.iter().any(|x| x == tag) {
                        goal_tags.push(tag.clone());
                    }
                }
                for p in &t.goal_patches {
                    if let Some(gid) = p.goal_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let norm = ha_types::normalize_goal_short_tag(gid);
                        if !norm.is_empty() && !goal_tags.iter().any(|x| x == &norm) {
                            goal_tags.push(norm);
                        }
                    }
                }
                Some(ha_operators::goal_patch_op::RecentGoalCatalogItem {
                    task_id: t.task_id.clone(),
                    goal_tags,
                    title: t.title.clone(),
                    outcome: final_ckpt.outcome.clone(),
                    final_checkpoint_id: final_ckpt.checkpoint_id.clone(),
                })
            })
            .collect();
        let catalog = ha_operators::goal_patch_op::format_recent_goals_catalog(
            &catalog_items,
            catalog_limit,
        );
        match (handoff, catalog) {
            (Some(h), Some(c)) => Some(format!("{h}\n\n{c}")),
            (Some(h), None) => Some(h),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        }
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
        let policy_subagent_role = snap.policy_subagent_role();
        let force_global_static_scope =
            ha_operators::memory_lifecycle_op::lookup_memory_persona_role_policy(role)
                .force_global_static_prefix_and_cache_slot;
        let instructions_cwd = if force_global_static_scope {
            None
        } else {
            self.canonical_instructions_cwd(
                snap.project_id.as_deref(),
                snap.workspace_cwd.as_deref(),
            )
        };
        let static_project_scope = if force_global_static_scope {
            Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        } else {
            snap.project_id.as_deref()
        };
        let static_system_prompt = self.assemble_static_prompt_for_role_task_and_project_cached(
            role,
            policy_subagent_role,
            instructions_cwd.as_deref(),
            Some(task_id),
            static_project_scope,
        );
        let (mut memory_prompt, persona_prompt) = (
            Some(self.build_scoped_core_memory_prompt_with_nudge(
                role,
                snap.project_id.as_deref(),
                false,
            )),
            self.build_explicit_persona_and_user_prompt(role),
        );
        if force_global_static_scope && role == ConsoleAgentRole::Ceo {
            if let Some(block) = self.force_global_project_agents_block(
                role,
                policy_subagent_role,
                snap.project_id.as_deref(),
                snap.workspace_cwd.as_deref(),
            ) {
                match memory_prompt.as_mut() {
                    Some(existing) if !existing.trim().is_empty() => {
                        existing.push_str("\n\n");
                        existing.push_str(&block);
                    }
                    _ => memory_prompt = Some(block),
                }
            }
        }
        let mut subagent_boot_briefing: Option<String> = None;
        if crate::tech_master_evolution::is_tech_master_role(role, policy_subagent_role) {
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
                interactive_mode: ctx.interactive_mode,
                workspace_cwd: ctx.workspace_cwd,
                checkpoint_count: ctx.checkpoint_count,
                seen_journal_len: ctx.seen_journal_len,
                seen_goal_patch_seq: ctx.seen_goal_patch_seq,
                folded_goal_patch_seq: ctx.folded_goal_patch_seq,
                messages: ctx.messages,
            });

        let mcp_policy = ha_operators::mcp_op::resolve_mcp_role_access_policy(
            role,
            policy_subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let default_mcp_header: Option<String> = if mcp_policy
            == ha_operators::mcp_op::McpRoleAccessPolicy::DefaultOnConfigured
            && !snap.directive.contains("<enabled-mcp-servers>")
        {
            let ws_path = instructions_cwd
                .as_deref()
                .or(snap.workspace_cwd.as_deref())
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

        let raw_skills_scan =
            self.load_cached_workspace_instructions_scan(instructions_cwd.as_deref());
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
                    loaded.push((skill, raw_body));
                }
                let refs: Vec<(&ha_operators::context_op::SkillSummaryItem, &str)> =
                    loaded.iter().map(|(s, b)| (*s, b.as_str())).collect();
                ha_operators::context_op::format_user_triggered_skills_block(&refs)
            };

        let has_live_children = KernelRuntime::is_shared_main_session_task(snap)
            && self.read_scheduler().tasks.values().any(|t| {
                !t.archived
                    && !t.status.is_terminal()
                    && t.parent_task_id.as_deref() == Some(task_id)
            });
        let main_directive_projection =
            project_shared_main_session_directive(snap, &journal_entries, has_live_children);
        let staged_snap_owned = if main_directive_projection.directive_override.is_some()
            || main_directive_projection.goal_patches_override.is_some()
            || main_directive_projection.clear_directive_images
            || !snap.images.is_empty()
            || subagent_boot_briefing.is_some()
            || default_mcp_header.is_some()
        {
            let mut next = snap.clone();
            if let Some(ref d) = main_directive_projection.directive_override {
                next.directive = d.clone();
            }
            if main_directive_projection.clear_directive_images {
                next.images.clear();
            }
            if let Some((ref patches, active_seq)) = main_directive_projection.goal_patches_override
            {
                next.goal_patches = patches.clone();
                next.active_goal_patch_seq = active_seq;
            }
            if !next.images.is_empty() {
                let note = stage_task_directive_images(&self.config.data_root, task_id, &next.images)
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
        let active_ckpt_compat = if candidate.is_some() {
            None
        } else {
            active_resumed_checkpoint(effective_snap).map(|ck| {
                (
                    ck.checkpoint_id.clone(),
                    ha_types::CheckpointVersionCompat::evaluate(ck),
                )
            })
        };
        let has_ckpt_version_mismatch = active_ckpt_compat
            .as_ref()
            .is_some_and(|(_, c)| matches!(c, ha_types::CheckpointVersionCompat::Mismatch { .. }));
        let context_policy = turn_context_policy_from_tunables(&self.bedrock_tunables().context);
        let recent_session_handoff = self.build_recent_session_delivery_handoff(task_id, effective_snap);
        let prefix_ctx = TurnContextPrefixContext {
                    policy: &context_policy,
                    snap: effective_snap,
                    holder,
                    role,
                    journal_entries: &journal_entries,
                    static_system_prompt,
                    memory_prompt,
                    persona_prompt,
                    mail_history: &mail_entries,
                    cached_live: if has_ckpt_version_mismatch { None } else { cached_live },
                    recent_session_handoff,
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
        let mut saved_tail = match (candidate, prefix_plan.handoff_tail_load.as_ref()) {
            (Some(tail), Some(_)) => Some(to_tail(tail)),
            (None, Some((ckpt, restore_tail))) => self
                .store
                .checkpoint_tail(task_id, ckpt, &journal_entries, *restore_tail)?
                .map(to_tail),
            _ => None,
        };
        let mut retired_tools_from_tail = Vec::new();
        let current_allowed_tools = if has_ckpt_version_mismatch {
            Some(self.turn_tool_policy(role, Some(effective_snap)).allowed_names)
        } else {
            None
        };
        if let (Some((_, compat)), Some(tail), Some(allowed)) = (
            active_ckpt_compat.as_ref(),
            saved_tail.as_mut(),
            current_allowed_tools,
        ) {
            if compat.requires_tool_schema_reset() {
                retired_tools_from_tail =
                    sanitize_obsolete_tool_calls_in_messages(&mut tail.tail, allowed);
            }
        }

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
            && ha_config::prompt_profile(role, policy_subagent_role).manager_diagnosis;
        let manager_diag = include_diag.then(|| self.diagnose_project_scope(snap.project_id.as_deref()));
        let project_swarm_policy = (policy_subagent_role.is_none()
            && matches!(
                role,
                ConsoleAgentRole::Implicit | ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
            ))
        .then(|| {
            ha_operators::fsm::evaluate_project_swarm_concurrency_policy(
                &self.get_project_concurrency(snap.project_id.as_deref()),
            )
        });

        let swarm_roster = {
            let root_id = self.resolve_swarm_root_task_id(task_id);
            let members = self.collect_swarm_member_tasks(&root_id);
            if members.len() >= 2 || policy_subagent_role.is_some() {
                let leader_task_id = members
                    .iter()
                    .find(|m| {
                        m.subagent_role.is_none()
                            && m.agent_key
                                .as_deref()
                                .is_some_and(ha_operators::fsm::is_implicit_agent_key)
                    })
                    .or_else(|| members.iter().find(|m| m.task_id == root_id))
                    .map(|m| m.task_id.clone())
                    .unwrap_or_else(|| root_id.clone());
                let member_infos = members
                    .into_iter()
                    .take(16)
                    .map(|m| {
                        let role_label = ha_operators::runtime_policy_tables::swarm_member_role_tag(
                            m.policy_subagent_role(),
                        )
                        .to_string();
                        let is_self = m.task_id == task_id;
                        let is_leader = m.task_id == leader_task_id;
                        ha_operators::subjects::s5_turn_context_plan::SwarmRosterMemberInfo {
                            task_id: m.task_id,
                            role_label,
                            title: m.title,
                            write_scope: m.write_scope,
                            is_self,
                            is_leader,
                        }
                    })
                    .collect();
                Some(ha_operators::subjects::s5_turn_context_plan::SwarmRosterContext {
                    root_task_id: root_id,
                    leader_task_id,
                    members: member_infos,
                })
            } else {
                None
            }
        };

        let resumed_live = prefix_plan.resumed_live;
        let tail_ctx = TurnContextTailContext {
                    policy: &context_policy,
                    snap: effective_snap,
                    holder,
                    journal_entries: &journal_entries,
                    mail_history: &mail_entries,
                    active_failed_provider_children: &active_failed_provider_children,
                    manager_diagnosis: manager_diag.as_ref(),
                    project_swarm_policy,
                    swarm_roster: swarm_roster.as_ref(),
                    sandbox_mode: self.current_sandbox_mode(),
                    prefix_plan,
                    saved_tail,
        };
        let mut assembled = s5_turn_context_tail_projection_plan()
            .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: include_diag })
            .map_err(KernelError::Invalid)?;

        if let Some((startup_seq, is_planned_restart)) =
            ha_operators::context_op::unconsumed_boot_recovery_check(&journal_entries)
        {
            let resume_mode = if resumed_live {
                ha_operators::context_op::BootRecoveryResumeMode::WarmLivePreserved
            } else {
                ha_operators::context_op::BootRecoveryResumeMode::ColdCheckpointResume
            };
            if let Some(content) = ha_operators::context_op::build_boot_recovery_notice(
                true,
                is_planned_restart,
                resume_mode,
                startup_seq,
            ) {
                assembled.layout.boot_recovery_notice = Some((
                    startup_seq,
                    ModelMessage {
                        role: MessageRole::User,
                        content,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    },
                ));
            }
        }

        if let Some((ref ckpt_id, ref compat)) = active_ckpt_compat {
            if matches!(compat, ha_types::CheckpointVersionCompat::Mismatch { .. }) {
                let allowed = current_allowed_tools.unwrap_or(&[]);
                apply_checkpoint_version_transition(
                    &mut assembled.messages,
                    ckpt_id,
                    compat,
                    allowed,
                    retired_tools_from_tail,
                );
            }
        }

        let mut initial_images: Vec<ha_types::ImageAttachment> = Vec::new();
        let is_fresh_initial_turn = !resumed_live
            && snap.turn_count == 0
            && !journal_entries.iter().any(|e| {
                ha_operators::runtime_wire_op::is_turn_execution_journal_kind(e.kind.as_str())
            });
        if is_fresh_initial_turn && !effective_snap.images.is_empty() {
            let hydrated = hydrate_image_attachments(&effective_snap.images)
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

        if let Some((mut inquiry_text, inquiry_imgs)) = main_directive_projection.trailing_inquiry {
            if !inquiry_imgs.is_empty() {
                let staged_note =
                    stage_task_directive_images(&self.config.data_root, task_id, &inquiry_imgs)
                        .map_err(|err| KernelError::Invalid(err.message))?;
                if let Some(lines) = staged_note {
                    if !inquiry_text.is_empty() {
                        inquiry_text.push_str("\n\n");
                    }
                    inquiry_text.push_str(&lines);
                }
            }
            let already_tail = assembled.messages.iter().rev().any(|m| {
                m.role == MessageRole::User && m.content.contains(inquiry_text.trim())
            });
            if !already_tail {
                assembled.messages.push(ha_types::ModelMessage {
                    role: MessageRole::User,
                    content: inquiry_text,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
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

        // Dynamic tail inflight-task & soft goal-update projection (preserves BP1-BP4 KV prefix).
        if !resumed_live {
            let role_is_coordinator = ha_operators::fsm::lookup_tool_capability_for_key(
                holder,
                policy_subagent_role,
                snap.is_design_member(),
                !snap.write_scope.is_empty(),
            )
            .user_facing_close_root;
            let role_is_implicit_root =
                role == ConsoleAgentRole::Implicit && policy_subagent_role.is_none();
            let scoped_journal = main_directive_projection
                .last_close_seq
                .map_or(journal_entries.as_slice(), |cs| {
                    let pos = journal_entries.partition_point(|e| e.seq <= cs);
                    &journal_entries[pos..]
                });
            let active_round_root_goal =
                ha_operators::goal_patch_op::resolve_active_round_root_goal(
                    &snap.directive,
                    &journal_entries,
                    main_directive_projection.last_close_seq,
                );
            let latest_human_entry = scoped_journal.iter().rev().find_map(|e| {
                if e.kind != "task.input" {
                    return None;
                }
                let spec_opt = task_input_spec(e).ok();
                let is_human = spec_opt.is_some_and(|s| s.is_human_origin)
                    || e.data.get("isHumanOrigin").and_then(Value::as_bool) == Some(true);
                is_human.then_some((e, spec_opt))
            });
            let is_latest_answer = latest_human_entry.is_some_and(|(e, spec_opt)| {
                spec_opt.is_some_and(|s| s.source == "answer")
                    || e.data.get("isAnswer").and_then(Value::as_bool) == Some(true)
            });
            let latest_can_trigger_goal_update = match latest_human_entry {
                Some((e, Some(spec))) => {
                    spec.can_trigger_goal_update
                        || (spec.source == "legacy_untagged"
                            && e.data.get("isHumanOrigin").and_then(Value::as_bool) == Some(true)
                            && e.data.get("isAnswer").and_then(Value::as_bool) != Some(true))
                }
                Some((e, None)) => {
                    e.data.get("isHumanOrigin").and_then(Value::as_bool) == Some(true)
                        && e.data.get("isAnswer").and_then(Value::as_bool) != Some(true)
                }
                None => snap.turn_count > 0,
            };
            let has_human_followup_input = role_is_coordinator && latest_can_trigger_goal_update;
            let proj_id = snap
                .project_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| ha_types::project_id_from_agent_key(holder));
            let coord_inflight = if role_is_coordinator && !snap.is_design_member() {
                self.collect_project_inflight_tasks(task_id, proj_id)
            } else {
                Vec::new()
            };
            let implicit_live_ids = if role_is_implicit_root && !snap.is_design_member() {
                let mut ids = self.live_child_ids(task_id);
                ids.sort();
                ids
            } else {
                Vec::new()
            };
            let has_inflight = if role_is_coordinator {
                !coord_inflight.is_empty()
            } else {
                !implicit_live_ids.is_empty()
            };
            let has_active_scoped_board = self.has_active_scoped_board(proj_id);
            let effective_has_inflight = if role_is_coordinator && has_active_scoped_board {
                false
            } else {
                has_inflight
            };
            let proj_mode = ha_operators::fsm::evaluate_turn_context_inflight_projection(
                role_is_coordinator,
                role_is_implicit_root,
                snap.is_design_member(),
                effective_has_inflight,
                has_human_followup_input,
            );
            let tail_digest = match proj_mode {
                ha_operators::fsm::TurnContextInflightProjectionMode::LiveChildrenOnly => {
                    let children_rows: Vec<(String, String, String)> = implicit_live_ids
                        .into_iter()
                        .filter_map(|cid| {
                            let child = self.get_task(&cid)?;
                            let status = format!("{:?}", child.snapshot.status).to_ascii_lowercase();
                            Some((cid, status, child.snapshot.title))
                        })
                        .collect();
                    ha_operators::fsm::format_live_children_digest(&children_rows)
                }
                _ => {
                    let traj = if matches!(
                        proj_mode,
                        ha_operators::fsm::TurnContextInflightProjectionMode::ProjectInflightWithGoalUpdateHint
                            | ha_operators::fsm::TurnContextInflightProjectionMode::GoalUpdateHintOnly
                    ) {
                        let human_steerings =
                            ha_operators::goal_patch_op::extract_human_steering_trajectory(
                                scoped_journal,
                            );
                        let root_for_traj = if !active_round_root_goal.is_empty() {
                            active_round_root_goal.as_str()
                        } else {
                            effective_snap.directive.as_str()
                        };
                        Some(ha_operators::goal_patch_op::format_goal_trajectory_context(
                            root_for_traj,
                            &effective_snap.goal_patches,
                            &human_steerings,
                        ))
                    } else {
                        None
                    };
                    ha_operators::fsm::format_coordinator_inflight_tail_digest_with_trajectory(
                        proj_mode,
                        &coord_inflight,
                        traj.as_deref(),
                    )
                }
            };
            if let Some(digest) = tail_digest {
                let already_present = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User
                        && (m.content.contains("<live-children ")
                            || m.content.contains("<inflight-project-tasks ")
                            || m.content.contains("<goal-update-check>"))
                });
                if !already_present {
                    append_dynamic_tail_digest(
                        &mut assembled.messages,
                        assembled.layout.frozen_len,
                        digest,
                    );
                }
            }

            if has_human_followup_input {
                let last_ckpt_seq = scoped_journal
                    .iter()
                    .rev()
                    .find(|e| e.kind == "checkpoint" || e.kind == "checkpoint.branched")
                    .map_or(0, |e| e.seq);
                let unsaved_steps = scoped_journal
                    .iter()
                    .filter(|e| e.seq > last_ckpt_seq && e.kind == "tool.call")
                    .count();
                let can_proactive_save = self
                    .turn_tool_policy(role, Some(snap))
                    .allowed_names
                    .contains(&"checkpoint.save");
                let already_hinted = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User && m.content.contains("<checkpoint-pacing-hint")
                });
                if !already_hinted {
                    if let Some(raw_hint) =
                        ha_operators::fsm::repeat_tool_guard_op::format_steering_unsaved_progress_pacing_hint(
                            unsaved_steps,
                            can_proactive_save,
                        )
                    {
                        let hint = crate::turn_loop::tool_exec::replace_progress_save_hint(&raw_hint);
                        append_dynamic_tail_digest(
                            &mut assembled.messages,
                            assembled.layout.frozen_len,
                            hint,
                        );
                    }
                }
            }

            if main_directive_projection.directive_override.is_some()
                && !active_round_root_goal.is_empty()
                && (!snap.checkpoints.is_empty() || is_latest_answer)
            {
                let already_anchored = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User
                        && (m.content.contains("<active-round-root-goal>")
                            || (!is_latest_answer && m.content.contains("<task-target-spec")))
                });
                if !already_anchored {
                    if let Some(anchor) =
                        ha_operators::goal_patch_op::format_active_round_root_goal_anchor(
                            &active_round_root_goal,
                            is_latest_answer,
                        )
                    {
                        append_dynamic_tail_digest(
                            &mut assembled.messages,
                            assembled.layout.frozen_len,
                            anchor,
                        );
                    }
                }
            }

            if role == ConsoleAgentRole::Ceo
                && policy_subagent_role.is_none()
                && !snap.is_design_member()
            {
                let already_has_ceo_digest = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User
                        && m.content.contains("<global-ceo-situation-digest>")
                });
                if !already_has_ceo_digest {
                    let ceo_digest =
                        self.format_global_ceo_situation_digest(task_id, effective_snap);
                    append_dynamic_tail_digest(
                        &mut assembled.messages,
                        assembled.layout.frozen_len,
                        ceo_digest,
                    );
                }
            }

            if policy_subagent_role.is_none()
                && !snap.is_design_member()
                && matches!(
                    role,
                    ConsoleAgentRole::Ceo
                        | ConsoleAgentRole::Explicit
                        | ConsoleAgentRole::TechMaster
                )
            {
                let already_has_tags = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User
                        && m.content.contains("<session-task-tags>")
                });
                if !already_has_tags {
                    let session_tags = {
                        let st = self.read_scheduler();
                        let all: Vec<TaskSnapshot> =
                            st.tasks.values().map(|t| t.as_ref().clone()).collect();
                        crate::session_task_tags::format_agent_session_task_tags_tail(
                            recipient,
                            ha_types::normalize_session_id(snap.session_id.as_deref()).as_str(),
                            task_id,
                            &all,
                        )
                    };
                    if let Some(block) = session_tags {
                        append_dynamic_tail_digest(
                            &mut assembled.messages,
                            assembled.layout.frozen_len,
                            block,
                        );
                    }
                }
            }

            if !snap.is_design_member()
                && matches!(
                    role,
                    ConsoleAgentRole::Explicit
                        | ConsoleAgentRole::TechMaster
                        | ConsoleAgentRole::Implicit
                )
            {
                if let Some(ws_cwd) = effective_snap
                    .workspace_cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let already_has_orientation = assembled.messages.iter().rev().any(|m| {
                        m.role == MessageRole::User
                            && m.content.contains("<workspace-orientation ")
                    });
                    if !already_has_orientation {
                        let pre_confirmed = snap
                            .project_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|pid| {
                                self.active_pre_confirmed_scopes_for_project(
                                    pid,
                                    chrono::Utc::now().timestamp_millis(),
                                )
                            })
                            .unwrap_or_default();
                        let orientation = ha_operators::fsm::format_workspace_orientation_tail(
                            ws_cwd,
                            effective_snap.workspace_cwd.as_deref(),
                            &pre_confirmed,
                        );
                        append_dynamic_tail_digest(
                            &mut assembled.messages,
                            assembled.layout.frozen_len,
                            orientation,
                        );
                    }
                }
            }

            if !snap.is_design_member() {
                let already_has_board_delta = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User
                        && m.content.contains("<swarm-board-delta ")
                });
                if !already_has_board_delta {
                    if let Some((head_seq, board_delta)) =
                        self.build_swarm_board_delta_tail(task_id, effective_snap)
                    {
                        append_dynamic_tail_digest(
                            &mut assembled.messages,
                            assembled.layout.frozen_len,
                            board_delta,
                        );
                        if let Err(err) = self.record_task_board_cursor(task_id, head_seq) {
                            eprintln!(
                                "[context] record_task_board_cursor failed task={task_id}: {err}"
                            );
                        }
                    }
                }
            }

            if policy_subagent_role.is_none() && !snap.is_design_member() {
                let already_has_charter_nudge = assembled.messages.iter().rev().any(|m| {
                    m.role == MessageRole::User
                        && m.content.contains("<charter-exploration-nudge projectId=")
                });
                if !already_has_charter_nudge {
                    if let Some(nudge) = self.build_charter_explore_nudge_tail(
                        role,
                        snap.project_id.as_deref(),
                        chrono::Utc::now().timestamp_millis(),
                    ) {
                        append_dynamic_tail_digest(
                            &mut assembled.messages,
                            assembled.layout.frozen_len,
                            nudge,
                        );
                    }
                }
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

    pub(crate) fn has_unseen_human_steering_after(
        &self,
        task_id: &str,
        input_scan_seq: u64,
        inbox_task_input_seq: u64,
    ) -> bool {
        let path = self.store.journal_path(task_id);
        let mut entries = self.store.replay_tail(&path, 64, 64 * 1024);
        if entries.first().is_none_or(|e| e.seq > input_scan_seq + 1) {
            entries = self.store.replay(&path);
        }
        let slice = &entries[entries.partition_point(|e| e.seq <= input_scan_seq)..];
        slice.iter().any(|entry| {
            if entry.seq <= inbox_task_input_seq || entry.kind != "task.input" {
                return false;
            }
            match task_input_spec(entry) {
                Ok(spec) => spec.is_human_origin && spec.can_trigger_goal_update,
                Err(_) => false,
            }
        })
    }

    pub(crate) fn preload_pending_swarm_inputs(
        &self,
        task_id: &str,
        layout: &TurnLayout,
    ) -> Result<(Vec<PreloadedSwarmInputEntry>, Option<u64>), ha_types::KernelError> {
        self.preload_pending_swarm_inputs_with_options(task_id, layout, false)
    }

    pub(crate) fn preload_pending_swarm_inputs_with_options(
        &self,
        task_id: &str,
        layout: &TurnLayout,
        include_human_steering: bool,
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
            if !spec.live_delivery
                && !(include_human_steering && spec.is_human_origin && spec.can_trigger_goal_update)
            {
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
                        let (task_proj, task_cwd) = self
                            .read_scheduler()
                            .tasks
                            .get(task_id)
                            .map(|s| (s.project_id.clone(), s.workspace_cwd.clone()))
                            .unwrap_or((None, None));
                        let instructions_cwd = self.canonical_instructions_cwd(
                            task_proj.as_deref(),
                            task_cwd.as_deref(),
                        );
                        let scan = self.load_cached_workspace_instructions_scan(
                            instructions_cwd.as_deref(),
                        );
                        let matched = ha_operators::context_op::extract_user_triggered_skills(
                            &scan.all_skills,
                            &[text.as_str()],
                        );
                        let mut loaded: Vec<(&ha_operators::context_op::SkillSummaryItem, String)> =
                            Vec::new();
                        for skill in matched {
                            if let Ok(raw_body) = std::fs::read_to_string(&skill.path) {
                                loaded.push((skill, raw_body));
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
                    if spec.is_human_origin {
                        if let Some(snap_opt) = self.read_scheduler().tasks.get(task_id).cloned() {
                            let ak = snap_opt.agent_key.as_deref().unwrap_or("");
                            let role_is_coordinator = ha_operators::fsm::lookup_tool_capability_for_key(
                                ak,
                                snap_opt.policy_subagent_role(),
                                snap_opt.is_design_member(),
                                !snap_opt.write_scope.is_empty(),
                            )
                            .user_facing_close_root;
                            if role_is_coordinator && !snap_opt.is_design_member() {
                                let proj_id = snap_opt
                                    .project_id
                                    .as_deref()
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or_else(|| ha_types::project_id_from_agent_key(ak));
                                let inflight =
                                    self.collect_project_inflight_tasks(task_id, proj_id);
                                let has_active_scoped_board = self.has_active_scoped_board(proj_id);
                                let mode =
                                    ha_operators::fsm::evaluate_turn_context_inflight_projection(
                                        true,
                                        false,
                                        false,
                                        !inflight.is_empty() && !has_active_scoped_board,
                                        spec.can_trigger_goal_update,
                                    );
                                let history =
                                    full_history.get_or_insert_with(|| self.store.replay(&path));
                                let proj =
                                    project_shared_main_session_directive(&snap_opt, history, false);
                                let scoped_history =
                                    proj.last_close_seq.map_or(history.as_slice(), |cs| {
                                        let pos = history.partition_point(|e| e.seq <= cs);
                                        &history[pos..]
                                    });
                                let traj_directive = proj
                                    .directive_override
                                    .as_deref()
                                    .unwrap_or(&snap_opt.directive);
                                let traj_root_goal =
                                    ha_operators::goal_patch_op::resolve_active_round_root_goal(
                                        &snap_opt.directive,
                                        history,
                                        proj.last_close_seq,
                                    );
                                let traj_patches = proj
                                    .goal_patches_override
                                    .as_ref()
                                    .map(|(p, _)| p.as_slice())
                                    .unwrap_or(&snap_opt.goal_patches);
                                let human_steerings =
                                    ha_operators::goal_patch_op::extract_human_steering_trajectory(
                                        scoped_history,
                                    );
                                let root_for_traj = if !traj_root_goal.is_empty() {
                                    traj_root_goal.as_str()
                                } else {
                                    traj_directive
                                };
                                let traj =
                                    ha_operators::goal_patch_op::format_goal_trajectory_context(
                                        root_for_traj,
                                        traj_patches,
                                        &human_steerings,
                                    );
                                if let Some(digest) =
                                    ha_operators::fsm::format_coordinator_inflight_tail_digest_with_trajectory(
                                        mode,
                                        &inflight,
                                        Some(traj.as_str()),
                                    )
                                {
                                    text.push_str("\n\n");
                                    text.push_str(&digest);
                                }
                                if spec.source == "answer" && !traj_root_goal.is_empty() {
                                    if let Some(anchor) =
                                        ha_operators::goal_patch_op::format_active_round_root_goal_anchor(
                                            &traj_root_goal,
                                            true,
                                        )
                                    {
                                        text.push_str("\n\n");
                                        text.push_str(&anchor);
                                    }
                                }
                            }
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
                is_human_origin: spec.is_human_origin,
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

    pub(crate) fn persist_fold_receipt(&self, task_id: &str, receipt: FoldCommitReceipt) -> Result<(), RetryError> {
        self.store
            .append(&self.store.journal_path(task_id), receipt.event_kind, receipt.payload)
            .map_err(|err| context_error("context.journal", format!("无法记录折叠边界 {err}")))?;
        Ok(())
    }

    /// Single-exit context fold commit boundary:
    /// 1) appends `turn.compacted` (`FOLD_EVENT`) to the task WAL,
    /// 2) clears in-memory live turn context,
    /// 3) resets projected `last_request_input_tokens` telemetry,
    /// 4) invalidates external CLI backend sessions (`agy`/`pi`) across task & holder scopes.
    pub(crate) fn commit_context_fold_boundary(
        &self,
        task_id: &str,
        holder_agent: Option<&str>,
        receipt: FoldCommitReceipt,
        compacted_tokens: Option<usize>,
    ) -> Result<(), RetryError> {
        self.persist_fold_receipt(task_id, receipt)?;
        self.clear_live_turn_context(task_id);
        let resolved_tokens = compacted_tokens.unwrap_or_else(|| {
            let holder = holder_agent
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
            self.get_task(task_id)
                .map(|task| self.estimate_context_tokens_for_snapshot(&task.snapshot, holder))
                .unwrap_or(0)
        });
        self.update_task_live_context_after_compaction(task_id, resolved_tokens);
        self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Task(task_id));
        if let Some(holder) = holder_agent.map(str::trim).filter(|s| !s.is_empty()) {
            self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Agent(holder));
        }
        Ok(())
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
        self.prepare_step_context_budget_with_force_rotate(
            task_id,
            snap,
            layout,
            request,
            prompt,
            StepContextBudgetRequest {
                checkpoint_interval_steps: self.config.checkpoint_interval_steps,
                keep_recent_steps: keep,
                force_rotate: false,
            },
        )
    }

    pub(crate) fn prepare_step_context_budget_with_force_rotate(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        budget_request: StepContextBudgetRequest,
    ) -> Result<StepBudgetPlan, RetryError> {
        self.prepare_step_context_budget_with_force_rotate_and_prompt(
            task_id,
            snap,
            layout,
            request,
            prompt,
            budget_request,
            None,
        )
        .map(|(plan, _)| plan)
    }

    pub(crate) fn prepare_step_context_budget_with_force_rotate_and_prompt(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        budget_request: StepContextBudgetRequest,
        atomic_save_prompt: Option<&str>,
    ) -> Result<(StepBudgetPlan, bool), RetryError> {
        self.prepare_step_context_budget_calibrated(
            task_id,
            snap,
            layout,
            request,
            prompt,
            budget_request,
            atomic_save_prompt,
            0,
        )
    }

    pub(crate) fn prepare_step_context_budget_calibrated(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        budget_request: StepContextBudgetRequest,
        atomic_save_prompt: Option<&str>,
        server_calibrated_extra_tokens: usize,
    ) -> Result<(StepBudgetPlan, bool), RetryError> {
        self.prepare_step_context_budget_calibrated_with_steering(
            task_id,
            snap,
            layout,
            request,
            prompt,
            budget_request,
            atomic_save_prompt,
            server_calibrated_extra_tokens,
            false,
        )
    }

    pub(crate) fn prepare_step_context_budget_calibrated_with_steering(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        budget_request: StepContextBudgetRequest,
        atomic_save_prompt: Option<&str>,
        server_calibrated_extra_tokens: usize,
        include_human_steering: bool,
    ) -> Result<(StepBudgetPlan, bool), RetryError> {
        let ctx_tunables = self.bedrock_tunables().context;
        let context_policy = turn_context_policy_from_tunables(&ctx_tunables);
        let budget = Budget::new_with_tunables(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            &request.endpoint,
            &request.tools,
            &ctx_tunables,
        );
        let (preloaded_inputs, tail_last_seq) = self
            .preload_pending_swarm_inputs_with_options(task_id, layout, include_human_steering)
            .map_err(|err| context_error("context.input_source", err.to_string()))?;
        let saw_human_input = preloaded_inputs.iter().any(|e| e.is_human_origin);

        let step_ctx = StepContextBudgetContext {
                    policy: &context_policy,
                    task_id,
                    snap,
                    budget: &budget,
                    initial_layout: layout,
                    initial_messages: &request.messages,
                    prompt,
                    preloaded_inputs: &preloaded_inputs,
                    tail_last_seq,
                    atomic_save_prompt,
                    server_calibrated_extra_tokens,
        };
        let outcome = s5_step_context_budget_plan()
            .run(&step_ctx, budget_request)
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
                Ok((plan, saw_human_input))
            }
        }
    }

    pub(crate) fn commit_rotated_checkpoint_and_rebuild_context(
        &self,
        params: RotatedCheckpointCommitParams<'_>,
    ) -> Result<RotationResult, RetryError> {
        let RotatedCheckpointCommitParams {
            task_id,
            snap,
            holder,
            role,
            endpoint,
            tools,
            turn_file_changes,
            mut rot,
            summary_text,
            prompt,
            atomic_save,
        } = params;
        let ctx_tunables = self.bedrock_tunables().context;
        let context_policy = turn_context_policy_from_tunables(&ctx_tunables);
        let budget = Budget::new_with_tunables(
            self.config.context_window_tokens,
            self.config.compact_threshold_percent,
            endpoint,
            tools,
            &ctx_tunables,
        );
        let recent_quote_max_chars = ctx_tunables.recent_quote_max_chars;
        let is_atomic_save = atomic_save.is_some();
        let parsed_before_quote =
            ha_operators::checkpoint_op::parse_structured_checkpoint_summary(summary_text);
        let composed_summary = if is_atomic_save || parsed_before_quote.is_some() {
            summary_text.to_string()
        } else {
            ha_operators::fsm::compose_checkpoint_result_with_recent_quote(
                summary_text,
                &rot.compacted_span,
                recent_quote_max_chars,
                budget.trigger,
                ha_operators::context_op::budget::estimate,
            )
        };
        let trimmed_summary = composed_summary.trim();
        let summary_tokens = if trimmed_summary.is_empty() {
            0
        } else {
            ha_operators::context_op::budget::estimate(trimmed_summary)
        };
        let hints = match atomic_save {
            Some(s) => ha_operators::subjects::s5_turn_context_plan::AtomicCheckpointDraftHints {
                title_hint: s.title_hint.as_deref(),
                next_goal_hint: s.next_goal_hint.as_deref(),
                hint_facts: &s.hint_facts,
                hint_artifacts: &s.hint_artifacts,
            },
            None => ha_operators::subjects::s5_turn_context_plan::AtomicCheckpointDraftHints::default(),
        };
        let ckpt_input =
            ha_operators::subjects::s5_turn_context_plan::prepare_rotated_checkpoint_draft_input_with_hints_pure(
                &context_policy,
                summary_tokens,
                budget.trigger,
                snap.turn_count,
                &snap.title,
                rot.reason,
                turn_file_changes,
                &composed_summary,
                hints,
            )?;
        let mut draft = ha_operators::checkpoint_op::prepare_checkpoint(ckpt_input);
        let base_before_backfill = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| context_error("context.snapshot", format!("找不到任务快照：{task_id}")))?;
        if let Some(ref parsed) = parsed_before_quote {
            if !parsed.checkpoint_backfills.is_empty() {
                self.apply_three_tier_checkpoint_backfills(
                    task_id,
                    &base_before_backfill.checkpoints,
                    &parsed.checkpoint_backfills,
                )?;
            }
            if !is_atomic_save && recent_quote_max_chars > 0 {
                let with_quote = ha_operators::fsm::compose_checkpoint_result_with_recent_quote(
                    &draft.data().detail,
                    &rot.compacted_span,
                    recent_quote_max_chars,
                    budget.trigger,
                    ha_operators::context_op::budget::estimate,
                );
                draft.set_detail(with_quote);
            }
        }
        let base = if parsed_before_quote
            .as_ref()
            .is_some_and(|p| !p.checkpoint_backfills.is_empty())
        {
            self.store
                .rebuild_task_snapshot(task_id)
                .ok_or_else(|| context_error("context.snapshot", format!("找不到任务快照：{task_id}")))?
        } else {
            base_before_backfill
        };
        let ckpt_kind = if is_atomic_save {
            ha_types::CheckpointKind::AgentSave
        } else {
            ha_types::CheckpointKind::AutoRotation
        };
        if let Some(save) = atomic_save {
            let entries = self.store.replay(&self.store.journal_path(task_id));
            let fp = base
                .workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::Path::new)
                .filter(|p| p.is_dir())
                .map(|p| self.capture_workspace_fingerprint(p));
            ha_operators::checkpoint_op::enrich_semantically_compacted_checkpoint(
                &mut draft,
                &base,
                &entries,
                ckpt_kind,
                fp,
            );
            let enriched_tags = ha_operators::checkpoint_op::enrich_checkpoint_tags(
                &save.tags,
                save.goal_id.as_deref(),
                Some(&base),
            );
            draft.set_tags(enriched_tags);
            if let Some(title) = draft
                .data()
                .compressed
                .as_ref()
                .and_then(|c| c.purpose.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                draft.set_title(title.chars().take(50).collect::<String>());
            }
        } else {
            let entries = self.store.replay(&self.store.journal_path(task_id));
            draft.set_tree_metadata(
                base.active_checkpoint_id.clone(),
                ckpt_kind,
                None,
                None,
                None,
            );
            draft.set_compaction_status(ha_types::CheckpointCompactionStatus::Compacted);
            draft.attach_task_target_spec_from_snapshot(&base, &entries);
        }
        // Preview the post-commit snapshot through the replay reducer so the next request
        // renders the handoff that was just produced (active_checkpoint_id advances here).
        let candidate = ha_store::snapshot_after_checkpoint(&base, draft.data());
        let tail = ha_store::CheckpointTail {
            checkpoint_id: draft.data().checkpoint_id.clone(),
            retained_steps: rot.retained_steps,
            tail: rot.retained.clone(),
            prompt_pending: true,
            policy_version: draft.data().policy_version.clone(),
            tool_schema_version: draft.data().tool_schema_version.clone(),
        };
        let (mut next_messages, mut next_layout, _) = self
            .assemble_context(task_id, &candidate, holder, role, Some(tail))
            .map_err(|err| context_error("context.assemble", format!("重建上下文失败：{err}")))?;
        let (_, inbox_mask) = ha_operators::fsm::turn_tool_policy_op::resolve_tool_surface(
            role,
            snap.policy_subagent_role(),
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
                    CheckpointRotationCommitRequest { before_tokens: rot.before, after_tokens: after, retained_steps: rot.retained_steps, },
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
        let detail_limit = self.bedrock_tunables().context.checkpoint_detail_inline_chars;
        let raw_detail = ha_operators::checkpoint_op::derive_checkpoint_detail_uncapped(
            &draft.data().summary,
            draft.data().compressed.as_ref(),
            &draft.data().lookup_history,
            &draft.data().checkpoint_id,
            draft.data().journal_from_seq,
            draft.data().journal_to_seq,
        );
        let full_detail = if draft.data().detail.chars().count() > raw_detail.chars().count() {
            draft.data().detail.clone()
        } else {
            raw_detail
        };
        if ha_operators::fsm::evaluate_lossless_blob_spill_policy(
            full_detail.chars().count(),
            detail_limit,
        ) == ha_operators::fsm::LosslessBlobSpillAction::SpillLosslessBlobAndPreview
        {
            let blob_name = format!("ckpt-{}-detail.md", draft.data().checkpoint_id);
            let blob_path = match self
                .store
                .persist_task_blob(task_id, &blob_name, &full_detail)
            {
                Ok(p) => Some(p.display().to_string()),
                Err(err) => {
                    eprintln!(
                        "[context.rotate] lossless detail blob write failed for {task_id}/{blob_name}: {err}"
                    );
                    None
                }
            };
            let bounded = ha_operators::checkpoint_op::apply_lossless_detail_bound(
                &full_detail,
                detail_limit,
                blob_path.as_deref(),
            );
            draft.set_detail(bounded);
        }
        let saved_ckpt_id = draft.data().checkpoint_id.clone();
        let saved_ckpt_outcome = draft.data().outcome.clone();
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
        self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(fresh_snap.clone()));
        budget.require_final(after)?;
        let lifecycle = ha_operators::checkpoint_op::evaluate_compaction_lifecycle_policy(
            if is_atomic_save {
                ha_operators::checkpoint_op::CompactionLifecycleTrigger::AgentSave
            } else {
                ha_operators::checkpoint_op::CompactionLifecycleTrigger::AutoRotation
            },
            &saved_ckpt_outcome,
        );
        if lifecycle.fold_boundary
            == ha_operators::checkpoint_op::CompactionFoldBoundaryPolicy::FoldStrictlyBeforeNewCheckpoint
            || rot.through.is_some()
        {
            self.commit_context_fold_boundary(
                task_id,
                Some(holder),
                build_fold_commit_receipt_pure(
                    &fresh_snap,
                    next_layout.history_boundary,
                    next_layout.has_handoff,
                    rot.before,
                    after,
                    rot.through.as_deref(),
                ),
                Some(after),
            )?;
        } else {
            self.clear_live_turn_context(task_id);
            self.update_task_live_context_after_compaction(task_id, after);
            self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Task(task_id));
            if !holder.trim().is_empty() {
                self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Agent(holder.trim()));
            }
        }
        if is_atomic_save {
            self.broadcast_update(
                "task.updated",
                json!({
                    "taskId": task_id,
                    "checkpointSaved": saved_ckpt_id,
                }),
            );
        }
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
            candidate.policy_subagent_role(),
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
        self.store.next_seen_journal_len(task_id, consumed_journal_len)
    }

    fn has_unconsumed_midturn_input_via_scan(&self, task_id: &str, immediate_only: bool) -> bool {
        let scan = self.store.journal_input_scan(task_id);
        let last_started_seq = scan.last_started_seq;
        let presented_live = scan.presented_live_seq;
        let presented_notice = scan.presented_notice_seq;
        scan.inbound.iter().any(|fact| match fact.kind {
            ha_store::InboundJournalKind::Input => {
                let effective_source = classify_board_delivery(
                    fact.source.as_deref(),
                    fact.delivery_event_id.as_deref(),
                )
                .map(|_| SWARM_BOARD_INPUT)
                .or(fact.source.as_deref());
                let Ok(spec) = ha_operators::fsm::object_coupling_table::classify_task_input_source(
                    effective_source,
                    fact.is_steer,
                    fact.is_answer,
                ) else {
                    return fact.seq > last_started_seq;
                };
                let unconsumed = if spec.live_delivery {
                    fact.seq > presented_live
                } else if spec.is_human_origin {
                    fact.seq > last_started_seq
                } else {
                    fact.seq > last_started_seq && fact.seq > presented_notice
                };
                unconsumed && (!immediate_only || !spec.coalesce_notification)
            }
            ha_store::InboundJournalKind::Wake => {
                fact.seq > last_started_seq && fact.seq > presented_notice
            }
            ha_store::InboundJournalKind::Provider => fact.seq > last_started_seq,
        })
    }

    pub(crate) fn has_unconsumed_midturn_input(&self, task_id: &str) -> bool {
        self.has_unconsumed_midturn_input_via_scan(task_id, false)
    }

    pub(crate) fn has_unconsumed_immediate_input(&self, task_id: &str) -> bool {
        self.has_unconsumed_midturn_input_via_scan(task_id, true)
    }
}

#[cfg(test)]
mod checkpoint_version_transition_tests {
    use super::*;
    use ha_operators::fsm::SHARED_MAIN_SESSION_IDLE_DIRECTIVE;

    fn mk_msg(role: MessageRole, content: &str, tool_calls: Vec<ToolCall>, tool_call_id: Option<&str>) -> ModelMessage {
        ModelMessage {
            role,
            content: content.to_string(),
            images: Vec::new(),
            tool_calls,
            tool_call_id: tool_call_id.map(ToString::to_string),
        }
    }

    #[test]
    fn schema_mismatch_preserves_summary_and_tail_facts_resets_obsolete_tools_and_injects_notice() {
        let old_ckpt = ha_types::CheckpointData {
            checkpoint_id: "ckpt-ota-old".into(),
            outcome: "continued".into(),
            summary: "Completed initial refactor".into(),
            policy_version: Some(ha_types::CURRENT_POLICY_VERSION.into()),
            tool_schema_version: Some("tool-schema-v0".into()),
            ..Default::default()
        };
        let compat = ha_types::CheckpointVersionCompat::evaluate(&old_ckpt);
        assert!(compat.requires_tool_schema_reset());

        let mut messages = vec![
            mk_msg(MessageRole::User, "Checkpoint summary: Completed initial refactor", vec![], None),
            mk_msg(
                MessageRole::Assistant,
                "Running verification step.",
                vec![
                    ToolCall {
                        call_id: "call-obsolete".into(),
                        name: "vdag.exec".into(),
                        arguments: BTreeMap::from([("steps".into(), json!([]))]),
                    },
                    ToolCall {
                        call_id: "call-current".into(),
                        name: "read_file".into(),
                        arguments: BTreeMap::from([("path".into(), json!("Cargo.toml"))]),
                    },
                ],
                None,
            ),
            mk_msg(MessageRole::Tool, "vdag output fact: 2 substeps ok", vec![], Some("call-obsolete")),
            mk_msg(MessageRole::Tool, "[package] name = 'humanagent'", vec![], Some("call-current")),
        ];

        let allowed = &["read_file", "edit_file", "exec_command"];
        let retired = apply_checkpoint_version_transition(
            &mut messages,
            &old_ckpt.checkpoint_id,
            &compat,
            allowed,
            Vec::new(),
        );
        assert_eq!(retired, vec!["vdag.exec".to_string()]);

        // Summary preserved.
        assert_eq!(messages[0].content, "Checkpoint summary: Completed initial refactor");
        // Obsolete tool call removed from active tool_calls while keeping valid tool call and factual text.
        assert_eq!(messages[1].tool_calls.len(), 1);
        assert_eq!(messages[1].tool_calls[0].name, "read_file");
        assert!(messages[1].content.contains("Running verification step."));
        assert!(messages[1].content.contains("vdag.exec"));
        // Matching obsolete tool result downgraded to User fact message (no dangling tool_call_id).
        assert_eq!(messages[2].role, MessageRole::User);
        assert_eq!(messages[2].tool_call_id, None);
        assert!(messages[2].content.contains("vdag output fact: 2 substeps ok"));
        // Current tool result untouched.
        assert_eq!(messages[3].role, MessageRole::Tool);
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("call-current"));
        // Deterministic transition notice appended once.
        let notice = &messages[4];
        assert_eq!(notice.role, MessageRole::User);
        assert!(notice.content.contains("<checkpoint-version-transition"));
        assert!(notice.content.contains("tool-schema-v0->tool-schema-v2"));
        assert!(notice.content.contains("vdag.exec"));

        // Re-running is idempotent (no duplicate transition notice).
        let len_after_first = messages.len();
        apply_checkpoint_version_transition(
            &mut messages,
            &old_ckpt.checkpoint_id,
            &compat,
            allowed,
            retired,
        );
        assert_eq!(messages.len(), len_after_first);
    }

    #[test]
    fn legacy_unversioned_checkpoint_transitions_gracefully_without_panicking() {
        let legacy_ckpt = ha_types::CheckpointData {
            checkpoint_id: "ckpt-pre-version".into(),
            outcome: "continued".into(),
            summary: "Legacy checkpoint fact".into(),
            policy_version: None,
            tool_schema_version: None,
            ..Default::default()
        };
        let compat = ha_types::CheckpointVersionCompat::evaluate(&legacy_ckpt);
        let mut messages = vec![
            mk_msg(MessageRole::User, "Legacy checkpoint fact", vec![], None),
            mk_msg(
                MessageRole::Assistant,
                "Called retired edge.op earlier",
                vec![ToolCall {
                    call_id: "call-edge".into(),
                    name: "edge.op".into(),
                    arguments: BTreeMap::from([("action".into(), json!("status"))]),
                }],
                None,
            ),
            mk_msg(MessageRole::Tool, "edge status ok", vec![], Some("call-edge")),
        ];

        let retired = apply_checkpoint_version_transition(
            &mut messages,
            &legacy_ckpt.checkpoint_id,
            &compat,
            &["read_file"],
            Vec::new(),
        );
        assert_eq!(retired, vec!["edge.op".to_string()]);
        assert!(messages[1].tool_calls.is_empty());
        assert_eq!(messages[2].role, MessageRole::User);
        assert!(messages[2].content.contains("edge status ok"));
        assert!(messages[3].content.contains("legacy->tool-schema-v2"));
        assert!(messages[3].content.contains("edge.op"));
    }

    #[test]
    fn v1_checkpoint_with_retired_vdag_and_edge_calls_transitions_cleanly_to_v2() {
        let v1_ckpt = ha_types::CheckpointData {
            checkpoint_id: "ckpt-schema-v1".into(),
            outcome: "continued".into(),
            summary: "Stage 1 v1 summary fact".into(),
            policy_version: Some("policy-v1".into()),
            tool_schema_version: Some("tool-schema-v1".into()),
            ..Default::default()
        };
        assert_eq!(ha_types::CURRENT_TOOL_SCHEMA_VERSION, "tool-schema-v2");
        assert_eq!(ha_types::CURRENT_POLICY_VERSION, "policy-v2");
        let compat = ha_types::CheckpointVersionCompat::evaluate(&v1_ckpt);
        assert!(compat.requires_tool_schema_reset());

        let mut messages = vec![
            mk_msg(MessageRole::User, "Stage 1 v1 summary fact", vec![], None),
            mk_msg(
                MessageRole::Assistant,
                "Running v1 micro-DAG and edge mux calls.",
                vec![
                    ToolCall {
                        call_id: "call-vdag-v1".into(),
                        name: "vdag.exec".into(),
                        arguments: BTreeMap::from([("nodes".into(), json!([]))]),
                    },
                    ToolCall {
                        call_id: "call-edge-v1".into(),
                        name: "edge.op".into(),
                        arguments: BTreeMap::from([("action".into(), json!("tool_help"))]),
                    },
                    ToolCall {
                        call_id: "call-read-v2".into(),
                        name: "read_file".into(),
                        arguments: BTreeMap::from([("path".into(), json!("Cargo.toml"))]),
                    },
                ],
                None,
            ),
            mk_msg(MessageRole::Tool, "vdag result fact", vec![], Some("call-vdag-v1")),
            mk_msg(MessageRole::Tool, "edge result fact", vec![], Some("call-edge-v1")),
            mk_msg(MessageRole::Tool, "[workspace]", vec![], Some("call-read-v2")),
        ];

        let allowed_v2 = &[
            "read_file",
            "write_file",
            "edit_file",
            "code.op",
            "exec.op",
            "user.reply",
            "user.present",
            "ask.user",
            "task.close",
            "task.op",
            "turn.end",
            "checkpoint.op",
            "swarm.spawn",
            "swarm.send",
            "swarm.stop",
            "escalate.op",
            "ledger.op",
            "schedule.op",
            "mcp.call",
            "qqbot.send",
        ];
        let retired = apply_checkpoint_version_transition(
            &mut messages,
            &v1_ckpt.checkpoint_id,
            &compat,
            allowed_v2,
            Vec::new(),
        );
        assert_eq!(retired, vec!["edge.op".to_string(), "vdag.exec".to_string()]);
        // Active tool calls retain ONLY still-valid v2 primitives.
        assert_eq!(messages[1].tool_calls.len(), 1);
        assert_eq!(messages[1].tool_calls[0].name, "read_file");
        // Retired tool results downgraded to plain User facts (no dangling tool_call_id).
        assert_eq!(messages[2].role, MessageRole::User);
        assert_eq!(messages[2].tool_call_id, None);
        assert!(messages[2].content.contains("vdag result fact"));
        assert_eq!(messages[3].role, MessageRole::User);
        assert_eq!(messages[3].tool_call_id, None);
        assert!(messages[3].content.contains("edge result fact"));
        // Valid v2 tool result untouched.
        assert_eq!(messages[4].role, MessageRole::Tool);
        assert_eq!(messages[4].tool_call_id.as_deref(), Some("call-read-v2"));
        // Transition notice records v1->v2 and retired tool names.
        assert!(messages[5].content.contains("policy-v1->policy-v2"));
        assert!(messages[5].content.contains("tool-schema-v1->tool-schema-v2"));
        assert!(messages[5].content.contains("vdag.exec"));
        assert!(messages[5].content.contains("edge.op"));
    }

    #[test]
    fn policy_only_mismatch_keeps_tool_calls_and_emits_policy_notice() {
        let ckpt = ha_types::CheckpointData {
            checkpoint_id: "ckpt-policy-old".into(),
            outcome: "continued".into(),
            summary: "Policy v0 checkpoint".into(),
            policy_version: Some("policy-v0".into()),
            tool_schema_version: Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION.into()),
            ..Default::default()
        };
        let compat = ha_types::CheckpointVersionCompat::evaluate(&ckpt);
        assert!(!compat.requires_tool_schema_reset());
        let mut messages = vec![mk_msg(
            MessageRole::Assistant,
            "Read file",
            vec![ToolCall {
                call_id: "call-1".into(),
                name: "read_file".into(),
                arguments: BTreeMap::new(),
            }],
            None,
        )];
        let retired = apply_checkpoint_version_transition(
            &mut messages,
            &ckpt.checkpoint_id,
            &compat,
            &[],
            Vec::new(),
        );
        assert!(retired.is_empty());
        assert_eq!(messages[0].tool_calls.len(), 1);
        assert!(messages[1].content.contains("policy-v0->policy-v2"));
    }

    #[test]
    fn implicit_wakeup_injects_live_children_digest_in_dynamic_tail() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-implicit-live-children-")
            .tempdir_in(temp_root)
            .expect("create implicit live children tempdir");
        let dir = tmp.path().to_path_buf();
        let ws_dir = dir.join("ws");
        std::fs::create_dir(&ws_dir).expect("create ws dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Proj").unwrap();
        let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
        let implicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Implicit Lead".into(),
                    directive: "Orchestrate".into(),
                    project_id: Some(proj.id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child_a = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Child Alpha".into(),
                    directive: "Work A".into(),
                    project_id: Some(proj.id.clone()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child_b = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Child Beta".into(),
                    directive: "Work B".into(),
                    project_id: Some(proj.id.clone()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let (msgs, _layout, _prompt) = rt
            .assemble_turn_context(
                &parent.snapshot.task_id,
                &parent.snapshot,
                &implicit_key,
                ConsoleAgentRole::Implicit,
            )
            .unwrap();
        let joined = msgs
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("<live-children count=\"2\">"), "joined={joined}");
        assert!(joined.contains(&child_a.snapshot.task_id));
        assert!(joined.contains("Child Alpha"));
        assert!(joined.contains(&child_b.snapshot.task_id));
        assert!(joined.contains("Child Beta"));
    }

    #[test]
    fn subagents_share_byte_identical_system_prompt_with_directive_memory_index() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-subagent-mem-idx-{}", uuid::Uuid::new_v4().simple()));
        let proj_dir = dir.join("proj");
        ha_store::ensure_dir_exists(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("MemIdxProj", &proj_dir.display().to_string(), None, None);
        let proj_id = ws.projects[0].id.clone();

        let mem_proj_dir = dir.join("memory").join("projects");
        ha_store::ensure_dir_exists(&mem_proj_dir).unwrap();
        let mem_path = mem_proj_dir.join(format!("{proj_id}.md"));
        ha_store::write_file_atomic(
            &mem_path,
            "<!-- mem:m1 -->\n- [已审批] 老规则: 旧内容\n\n<!-- mem:m2 -->\n- [已审批] 新规则: 最新关键架构约束。\n",
        )
        .unwrap();

        let worker_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
        let mk_worker = |title: &str, directive: &str| {
            rt.create_task(
                crate::TaskCreateInput {
                    title: title.into(),
                    directive: directive.into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(worker_key.clone()),
                    agent_key: Some(worker_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
        };
        let w1 = mk_worker("W1", "Task 1");
        let (msgs1, _, _) = rt
            .assemble_turn_context(&w1.snapshot.task_id, &w1.snapshot, &worker_key, ConsoleAgentRole::Implicit)
            .unwrap();

        // Mutate project memory between worker spawns: Layer::System MUST stay byte-identical!
        ha_store::write_file_atomic(
            &mem_path,
            "<!-- mem:m1 -->\n- [已审批] 老规则: 旧内容\n\n<!-- mem:m2 -->\n- [已审批] 新规则: 最新关键架构约束。\n\n<!-- mem:m3 -->\n- [已审批] 新增动态规则: 不得影响系统前缀缓存。\n",
        )
        .unwrap();
        let w2 = mk_worker("W2", "Task 2");
        let (msgs2, _, _) = rt
            .assemble_turn_context(&w2.snapshot.task_id, &w2.snapshot, &worker_key, ConsoleAgentRole::Implicit)
            .unwrap();

        assert_eq!(msgs1[0].role, MessageRole::System);
        assert_eq!(msgs2[0].role, MessageRole::System);
        assert_eq!(
            msgs1[0].content, msgs2[0].content,
            "Layer::System must remain 100% byte-identical across subagents when project memory changes"
        );
        let w2_directive = msgs2
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(w2_directive.contains("# 项目记忆 ("), "missing project memory index catalog: {w2_directive}");
        assert!(w2_directive.contains("新增动态规则"), "missing newest approved title: {w2_directive}");
        assert!(!w2_directive.contains("不得影响系统前缀缓存"), "index-only must not embed full body: {w2_directive}");

        ha_store::remove_dir_all_if_exists(&dir).unwrap();
    }

    #[test]
    fn incremental_journal_input_scan_matches_pure_replay_helpers() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-scan-parity-{}", uuid::Uuid::new_v4().simple()));
        ha_store::ensure_dir_exists(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);
        let tid = "task-parity-1";
        let jpath = rt.store.journal_path(tid);

        let assert_parity = |consumed: usize| {
            let entries = rt.store.replay(&jpath);
            assert_eq!(
                rt.compute_next_seen_journal_len(tid, consumed),
                compute_next_seen_journal_len_pure(&entries, consumed),
                "compute_next_seen_journal_len mismatch at consumed={consumed}"
            );
            assert_eq!(
                rt.has_unconsumed_midturn_input(tid),
                has_unconsumed_midturn_input_pure(&entries, false),
                "has_unconsumed_midturn_input(false) mismatch"
            );
            assert_eq!(
                rt.has_unconsumed_immediate_input(tid),
                has_unconsumed_midturn_input_pure(&entries, true),
                "has_unconsumed_midturn_input(true) mismatch"
            );
        };

        rt.store.append(&jpath, "task.created", BTreeMap::new()).unwrap();
        rt.store.append(&jpath, "task.started", BTreeMap::new()).unwrap();
        rt.store.append(&jpath, "tool.call", BTreeMap::new()).unwrap();
        assert_parity(0);
        assert_parity(2);

        rt.store
            .append(
                &jpath,
                "task.input",
                BTreeMap::from([
                    ("source".into(), json!("swarm_directed")),
                    ("isSteer".into(), json!(true)),
                ]),
            )
            .unwrap();
        assert_parity(1);
        assert_parity(3);

        rt.store
            .append(
                &jpath,
                "task.inbox_presented",
                BTreeMap::from([("taskInputSeq".into(), json!(4u64))]),
            )
            .unwrap();
        assert_parity(0);

        rt.store.append(&jpath, "task.stall_self_wake", BTreeMap::new()).unwrap();
        assert_parity(4);

        rt.store
            .append(
                &jpath,
                "task.inbox_presented",
                BTreeMap::from([("noticeSeq".into(), json!(6u64))]),
            )
            .unwrap();
        assert_parity(0);

        rt.store.append(&jpath, "provider.escalation", BTreeMap::new()).unwrap();
        assert_parity(0);

        ha_store::remove_dir_all_if_exists(&dir).unwrap();
    }

    #[tokio::test]
    async fn explicit_user_followup_injects_inflight_project_tasks_and_soft_goal_update_hint() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ha-ctx-inflight-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp root");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let proj = "proj-ctx";
        let exp_key = "proj-ctx:explicit";
        let imp_key = "proj-ctx:implicit";

        let exp = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Coordinator".into(),
                    directive: "Initial goal A".into(),
                    project_id: Some(proj.into()),
                    creator_id: Some(exp_key.into()),
                    initial_owner: Some(exp_key.into()),
                    agent_key: Some(exp_key.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create explicit");
        let imp = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Old acceptance orchestrator".into(),
                    directive: "Run old acceptance".into(),
                    project_id: Some(proj.into()),
                    creator_id: Some(imp_key.into()),
                    initial_owner: Some(imp_key.into()),
                    agent_key: Some(imp_key.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create implicit");
        let exp_tid = exp.snapshot.task_id;
        let imp_tid = imp.snapshot.task_id;
        rt.store
            .append(
                &rt.store.journal_path(&imp_tid),
                "task.started",
                BTreeMap::from([("holder".into(), json!(imp_key))]),
            )
            .expect("start implicit");
        let imp_snap = rt.store.rebuild_task_snapshot(&imp_tid).unwrap();
        rt.cache_task_snapshot(&imp_tid, imp_snap);
        rt.write_scheduler().active.insert(imp_tid.clone());

        rt.write_exec_pool().managed_exec_jobs.insert(
            "exec-old-1".into(),
            ha_types::ManagedExecJobRecord {
                job_id: "exec-old-1".into(),
                task_id: imp_tid.clone(),
                holder_agent: imp_key.into(),
                kind: ha_types::ManagedExecKind::LocalShell,
                command: "node run-old-acceptance.mjs".into(),
                device: None,
                cwd: dir.to_string_lossy().to_string(),
                purpose: None,
                timeout_secs: 600,
                wake_policy: ha_types::ManagedExecWakePolicy::Each,
                status: ha_types::ManagedExecStatus::Running,
                started_at: "2026-12-26T00:00:00Z".into(),
                finished_at: None,
                duration_ms: None,
                exit_code: None,
                log_path: String::new(),
                output_preview: None,
                error: None,
                delivered: false,
                delivery_event_id: None,
                file_changes_recorded: 0,
            },
        );
        let inflight = rt.collect_project_inflight_tasks(&exp_tid, proj);
        assert_eq!(inflight.len(), 1);
        assert_eq!(inflight[0].task_id, imp_tid);
        let (jobs, _) = rt.collect_project_active_resources(&[imp_tid.clone()], &exp_tid);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].job_id, "exec-old-1");

        let exp_jp = rt.store.journal_path(&exp_tid);
        rt.store
            .append(
                &exp_jp,
                "task.input",
                BTreeMap::from([
                    ("source".into(), json!("user_followup")),
                    ("isHumanOrigin".into(), json!(true)),
                    ("text".into(), json!("改成做上下文链呈现，不要再跑旧验收了")),
                ]),
            )
            .expect("append human followup");
        let exp_snap = rt.store.rebuild_task_snapshot(&exp_tid).unwrap();
        let (msgs, _layout, _) = rt
            .assemble_context(
                &exp_tid,
                &exp_snap,
                &exp_key.to_string(),
                ConsoleAgentRole::Explicit,
                None,
            )
            .expect("assemble_context");
        let combined: String = msgs
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(combined.contains("<inflight-project-tasks count=\"1\">"), "got={combined}");
        assert!(combined.contains(&imp_tid), "got={combined}");
        assert!(combined.contains("<goal-update-check>"), "got={combined}");

        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn shared_main_session_pure_inquiry_stays_in_tail_and_clears_after_close_on_ticket_wakeup() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-idle-dir-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ceo = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
        let qq_directive = "[QQBot 用户来信 · 等价用户输入通道 · 哪里入哪里出：必须使用 qqbot.send 原路回复，正文第一行必须写 [CEO]]\n我是说这个事件会有多少护照被影响？数量级";

        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "新需求（命名中）".into(),
                    directive: qq_directive.into(),
                    project_id: Some("global".into()),
                    creator_id: Some(ceo.clone()),
                    initial_owner: Some(ceo.clone()),
                    agent_key: Some(ceo.clone()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create ceo task");
        let tid = created.snapshot.task_id;
        let jp = rt.store.journal_path(&tid);

        // Turn 1 (pure unconverted inquiry): idle container directive at top, QQ inquiry in tail.
        let snap1 = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs1, _layout1, _) = rt
            .assemble_context(&tid, &snap1, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("assemble turn 1");
        let user_msgs1: Vec<&str> = msgs1
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .collect();
        let directive_msg1 = user_msgs1
            .iter()
            .find(|c| c.contains(SHARED_MAIN_SESSION_IDLE_DIRECTIVE))
            .expect("Layer::Directive should show idle container");
        assert!(!directive_msg1.contains("QQBot 用户来信"), "{directive_msg1}");
        assert!(!directive_msg1.contains("护照"), "{directive_msg1}");
        let tail1 = user_msgs1.last().copied().unwrap_or("");
        assert!(tail1.contains("QQBot 用户来信"), "tail1={tail1}");
        assert!(tail1.contains("护照"), "tail1={tail1}");

        // Add a pre-close goal patch, then close the task, reopen on unrelated ticket_wakeup.
        rt.store
            .append(
                &jp,
                "task.goal_amended",
                BTreeMap::from([
                    ("text".into(), json!("旧轮次置顶目标：核对护照数量级")),
                    ("mode".into(), json!("append")),
                ]),
            )
            .expect("append pre-close goal patch");
        rt.store
            .append(
                &jp,
                "task.closed",
                BTreeMap::from([("outcome".into(), json!("succeeded"))]),
            )
            .expect("close task");
        rt.deliver_and_wake_task(crate::task_lifecycle::SessionDeliveryRequest {
            task_id: &tid,
            title: "派发任务结果通知",
            directive: "tkt-ceo-0040 已推进",
            formatted_text: None,
            raw_user_text: Some("tkt-ceo-0040 已推进"),
            ticket_id: None,
            images: &[],
            banner_tag: "派发结果回传",
            reopen_reason: "派发结果回传",
            input_source: "ticket_wakeup",
            delivery_event_id: Some("evt-unrelated-ticket-1"),
            wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::Enqueue {
                drain_immediately: false,
                park_on_approval_wait: false,
            },
        })
        .expect("deliver ticket_wakeup");

        let snap2 = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs2, _layout2, _) = rt
            .assemble_context(&tid, &snap2, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("assemble after ticket_wakeup");
        let combined2 = msgs2
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n---\n");
        assert!(combined2.contains(SHARED_MAIN_SESSION_IDLE_DIRECTIVE));
        assert!(!combined2.contains("QQBot 用户来信"), "old QQ directive leaked: {combined2}");
        assert!(!combined2.contains("qqbot.send"), "old qqbot.send leaked: {combined2}");
        assert!(!combined2.contains("护照"), "old question leaked: {combined2}");
        assert!(!combined2.contains("旧轮次置顶目标"), "pre-close goal patch leaked: {combined2}");
        assert!(combined2.contains("tkt-ceo-0040 已推进"), "ticket wakeup missing: {combined2}");
        assert!(combined2.contains("并非新的 QQ 用户来信"), "channel note missing: {combined2}");

        // A NEW goal patch added AFTER task.closed IS retained until the next close.
        rt.store
            .append(
                &jp,
                "task.goal_amended",
                BTreeMap::from([
                    ("text".into(), json!("新轮次进行中目标：跟进 tkt-ceo-0040 验收")),
                    ("mode".into(), json!("append")),
                ]),
            )
            .expect("append post-close goal patch");
        let snap3 = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs3, _layout3, _) = rt
            .assemble_context(&tid, &snap3, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("assemble with post-close goal patch");
        let combined3 = msgs3
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n---\n");
        assert!(combined3.contains("新轮次进行中目标：跟进 tkt-ceo-0040 验收"), "{combined3}");
        assert!(!combined3.contains("旧轮次置顶目标"), "{combined3}");
        assert!(!combined3.contains("护照"), "{combined3}");

        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn dedicated_subagent_task_still_pins_directive_at_top() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-dedicated-dir-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let holder = "proj-x:implicit";
        let worker = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Scoped worker".into(),
                    directive: "Fix routing bug in provider_router.rs".into(),
                    project_id: Some("proj-x".into()),
                    creator_id: Some(holder.into()),
                    initial_owner: Some(holder.into()),
                    agent_key: Some(holder.into()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create worker");
        let tid = worker.snapshot.task_id;
        let snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs, _layout, _) = rt
            .assemble_context(&tid, &snap, &holder.to_string(), ConsoleAgentRole::Implicit, None)
            .expect("assemble worker context");
        let has_pinned = msgs.iter().any(|m| {
            m.role == MessageRole::User && m.content.contains("Fix routing bug in provider_router.rs")
        });
        assert!(has_pinned, "dedicated worker must keep directive pinned");
        assert!(
            !msgs.iter().any(|m| m.content.contains(SHARED_MAIN_SESSION_IDLE_DIRECTIVE)),
            "dedicated worker must not use shared main idle directive"
        );
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn shared_main_bp3_stays_constant_and_closed_patches_do_not_leak_on_warm_resume() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-bp3-stable-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ceo = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "CEO main".into(),
                    directive: "Initial user question about routing".into(),
                    project_id: Some("global".into()),
                    creator_id: Some(ceo.clone()),
                    initial_owner: Some(ceo.clone()),
                    agent_key: Some(ceo.clone()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create ceo");
        let tid = created.snapshot.task_id;
        let jp = rt.store.journal_path(&tid);

        // Add plan_steps and a goal patch BEFORE task.closed: BP3 must stay SHARED_MAIN_SESSION_IDLE_DIRECTIVE.
        rt.store
            .append(
                &jp,
                "task.plan_updated",
                BTreeMap::from([(
                    "steps".into(),
                    json!([{"id":"s1","title":"check","status":"in_progress"}]),
                )]),
            )
            .expect("plan_updated");
        let snap1 = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs1, layout1, _) = rt
            .assemble_context(&tid, &snap1, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("assemble with plan_steps");
        assert!(
            msgs1[..layout1.frozen_len]
                .iter()
                .any(|m| m.role == MessageRole::User
                    && m.content.starts_with(SHARED_MAIN_SESSION_IDLE_DIRECTIVE)),
            "BP3 must remain idle container directive even after plan_steps exist"
        );
        assert!(
            !msgs1[..layout1.frozen_len]
                .iter()
                .any(|m| m.content.contains("Initial user question about routing")),
            "raw initial directive must not flip into BP3"
        );

        // Close with a pre-close goal patch, then warm-resume after a wakeup:
        // tail_ctx must use effective_snap so pre-close goal_patches do NOT leak via <goal-patch-pointer>.
        rt.store
            .append(
                &jp,
                "task.goal_amended",
                BTreeMap::from([
                    ("patchSeq".into(), json!(1u64)),
                    ("text".into(), json!("已结案旧目标不得回灌")),
                    ("mode".into(), json!("append")),
                ]),
            )
            .expect("goal_amended");
        rt.store
            .append(
                &jp,
                "task.closed",
                BTreeMap::from([("outcome".into(), json!("succeeded"))]),
            )
            .expect("close");
        let snap_closed = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (base_msgs, base_layout, _) = rt
            .assemble_context(&tid, &snap_closed, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("assemble closed");
        rt.save_live_turn_context(
            &tid,
            crate::LiveTurnContext {
                inbox: Some(base_layout.inbox.clone()),
                holder: ceo.clone(),
                role: ConsoleAgentRole::Ceo,
                interactive_mode: snap_closed.interactive_mode,
                workspace_cwd: snap_closed.workspace_cwd.clone(),
                checkpoint_count: base_layout.checkpoint_count,
                seen_journal_len: base_layout.journal_len,
                seen_goal_patch_seq: 0,
                folded_goal_patch_seq: 0,
                messages: base_msgs[..base_layout.frozen_len].to_vec(),
            },
        );
        rt.deliver_and_wake_task(crate::task_lifecycle::SessionDeliveryRequest {
            task_id: &tid,
            title: "callback",
            directive: "ticket updated",
            formatted_text: None,
            raw_user_text: Some("ticket updated"),
            ticket_id: None,
            images: &[],
            banner_tag: "回调",
            reopen_reason: "回调",
            input_source: "ticket_wakeup",
            delivery_event_id: Some("evt-warm-leak-check"),
            wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::Enqueue {
                drain_immediately: false,
                park_on_approval_wait: false,
            },
        })
        .expect("wake");
        let snap_woken = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (warm_msgs, _, _) = rt
            .assemble_context(&tid, &snap_woken, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("warm assemble");
        let warm_all = warm_msgs
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !warm_all.contains("已结案旧目标不得回灌"),
            "pre-close goal patch leaked on warm resume: {warm_all}"
        );
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn dynamic_tail_digest_never_mutates_frozen_or_pre_tool_user_messages() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-tail-digest-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ceo = ha_types::DEFAULT_CEO_AGENT_KEY.to_string();
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "CEO digest test".into(),
                    directive: "Check cluster".into(),
                    project_id: Some("global".into()),
                    creator_id: Some(ceo.clone()),
                    initial_owner: Some(ceo.clone()),
                    agent_key: Some(ceo.clone()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create ceo");
        let tid = created.snapshot.task_id;
        let snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs, layout, _) = rt
            .assemble_context(&tid, &snap, &ceo, ConsoleAgentRole::Ceo, None)
            .expect("assemble ceo");
        assert!(
            msgs[..layout.frozen_len]
                .iter()
                .all(|m| m.role != MessageRole::User || !m.content.contains("<global-ceo-situation-digest>")),
            "dynamic CEO situation digest must NOT be mutated into frozen prefix User messages"
        );
        assert!(
            msgs[layout.frozen_len..]
                .iter()
                .any(|m| m.role == MessageRole::User && m.content.contains("<global-ceo-situation-digest>")),
            "dynamic CEO situation digest must appear as a trailing User message after frozen_len"
        );

        // Also verify append_dynamic_tail_digest never mutates frozen or pre-tool User messages.
        let mut synthetic = vec![
            mk_msg(MessageRole::System, "sys", Vec::new(), None),
            mk_msg(MessageRole::User, "frozen-dir", Vec::new(), None),
            mk_msg(MessageRole::User, "history-user", Vec::new(), None),
            mk_msg(
                MessageRole::Assistant,
                "",
                vec![ToolCall {
                    call_id: "c1".into(),
                    name: "read_file".into(),
                    arguments: BTreeMap::new(),
                }],
                None,
            ),
            mk_msg(MessageRole::Tool, "tool-out", Vec::new(), Some("c1")),
        ];
        append_dynamic_tail_digest(&mut synthetic, 2, "<global-ceo-situation-digest>x</global-ceo-situation-digest>".into());
        assert_eq!(synthetic[1].content, "frozen-dir");
        assert_eq!(synthetic[2].content, "history-user");
        assert_eq!(synthetic[4].role, MessageRole::Tool);
        assert_eq!(synthetic.len(), 6);
        assert_eq!(synthetic[5].role, MessageRole::User);
        assert!(synthetic[5].content.contains("<global-ceo-situation-digest>x</global-ceo-situation-digest>"));
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn charter_explore_nudge_and_tail_digests_preserve_frozen_prefix_across_turns() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-frozen-charter-tail-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws-repo");
        std::fs::create_dir_all(&ws_dir).expect("mkdir ws");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("FrozenCacheWS", ws_dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let exp_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let imp_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

        let exp = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Explicit session".into(),
                    directive: "Audit context prefix cache".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_key.clone()),
                    agent_key: Some(exp_key.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create explicit task");
        let exp_tid = exp.snapshot.task_id.clone();

        // Turn 1: project charter is template_default with no prior cooldown -> nudge is emitted,
        // MUST reside strictly AFTER `layout1.frozen_len` (never polluting Layer::Memory / frozen prefix!).
        let snap1 = rt.store.rebuild_task_snapshot(&exp_tid).unwrap();
        let (msgs1, layout1, _) = rt
            .assemble_context(&exp_tid, &snap1, &exp_key, ConsoleAgentRole::Explicit, None)
            .expect("assemble turn 1");
        assert!(layout1.frozen_len >= 2, "expected frozen prefix layers");
        for (idx, m) in msgs1[..layout1.frozen_len].iter().enumerate() {
            assert!(
                !m.content.contains("<charter-exploration-nudge projectId="),
                "frozen prefix msg[{idx}] must NOT contain transient <charter-exploration-nudge projectId=...>: {}",
                m.content
            );
            assert!(
                !m.content.contains("<inflight-project-tasks "),
                "frozen prefix msg[{idx}] must NOT contain dynamic <inflight-project-tasks ...>: {}",
                m.content
            );
        }
        let post_frozen1 = msgs1[layout1.frozen_len..]
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            post_frozen1.contains("<charter-exploration-nudge projectId="),
            "post-frozen dynamic tail must carry <charter-exploration-nudge projectId=...> when active: {post_frozen1}"
        );

        // Stamp 24h explore cooldown AND launch an in-flight Implicit task -> nudge disappears and
        // <inflight-project-tasks> appears, while `0..frozen_len` stays 100% byte-identical!
        rt.apply_project_charter_update(
            &proj_id,
            ha_operators::charter_op::CharterPatchInput {
                stamp_explore_prompt_at_ms: Some(chrono::Utc::now().timestamp_millis()),
                ..Default::default()
            },
        )
        .expect("stamp charter cooldown");
        let imp = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Background execution".into(),
                    directive: "Run tests".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(exp_key.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create implicit task");
        rt.store
            .append(
                &rt.store.journal_path(&imp.snapshot.task_id),
                "task.started",
                BTreeMap::from([("holder".into(), json!(imp_key))]),
            )
            .expect("start implicit");
        let imp_snap = rt.store.rebuild_task_snapshot(&imp.snapshot.task_id).unwrap();
        rt.cache_task_snapshot(&imp.snapshot.task_id, imp_snap);
        rt.write_scheduler().active.insert(imp.snapshot.task_id.clone());

        let snap2 = rt.store.rebuild_task_snapshot(&exp_tid).unwrap();
        let (msgs2, layout2, _) = rt
            .assemble_context(&exp_tid, &snap2, &exp_key, ConsoleAgentRole::Explicit, None)
            .expect("assemble turn 2");
        assert_eq!(layout1.frozen_len, layout2.frozen_len);
        assert_eq!(
            msgs1[..layout1.frozen_len],
            msgs2[..layout2.frozen_len],
            "frozen prefix [0..frozen_len] must stay 100% byte-identical after charter cooldown stamp and inflight digest injection"
        );
        let post_frozen2 = msgs2[layout2.frozen_len..]
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!post_frozen2.contains("<charter-exploration-nudge projectId="));
        assert!(post_frozen2.contains("<inflight-project-tasks count=\"1\">"), "{post_frozen2}");

        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn shared_main_session_in_tech_master_mode_receives_goal_update_check_on_human_steering() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-ctx-tm-goal-check-{}", uuid::Uuid::new_v4()));
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("TM Goal WS", dir.to_str().unwrap(), None, None);
        let proj = rt
            .create_project(&ws.id, "TM Goal Proj")
            .expect("create project");
        let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
        let created = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "技术大师共享主会话".into(),
                    directive: "完成核心重构".into(),
                    project_id: Some(proj.id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    session_id: Some("main".into()),
                    interactive_mode: Some(ha_types::InteractiveMode::TechMaster),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id;
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.input",
                std::collections::BTreeMap::from([
                    ("text".into(), serde_json::Value::String("先检查一下另一个分支".into())),
                    ("source".into(), serde_json::Value::String("user".into())),
                    ("isHumanOrigin".into(), serde_json::Value::Bool(true)),
                ]),
            )
            .expect("append human steering");
        let snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let (msgs, _layout, _) = rt
            .assemble_context(&tid, &snap, &explicit_key, ConsoleAgentRole::Explicit, None)
            .expect("assemble tech master context");
        assert!(
            msgs.iter()
                .any(|m| m.role == MessageRole::User && m.content.contains("<goal-update-check>")),
            "TechMaster mode on shared main session must receive <goal-update-check> on human steering"
        );
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn closed_main_session_and_new_same_session_task_receive_recent_delivery_handoff_with_idle_directive() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-ctx-recent-handoff-{}", uuid::Uuid::new_v4()));
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("Handoff WS", dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Handoff Proj").expect("create project");
        let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

        let prev = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "方向控件融入内容四边".into(),
                    directive: "完成四边方向控件原型".into(),
                    project_id: Some(proj.id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create prev")
            .snapshot;
        let prev_id = prev.task_id.clone();
        let prev_jp = rt.store.journal_path(&prev_id);
        rt.store
            .append(
                &prev_jp,
                "checkpoint",
                std::collections::BTreeMap::from([
                    ("checkpointId".into(), serde_json::json!("ckpt-prev-done")),
                    ("title".into(), serde_json::json!("方向控件融入内容四边")),
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("已交付四边方向控件原型")),
                    ("turnCount".into(), serde_json::json!(1)),
                    (
                        "lookupHistory".into(),
                        serde_json::json!(["[task=task-child-9 seq=8->9] read_file docs/nav.md"]),
                    ),
                    (
                        "compressed".into(),
                        serde_json::json!({
                            "summary": "已交付四边方向控件原型",
                            "result": "已交付 prototypes/edge-nav/index.html",
                            "keyFacts": ["已交付 prototypes/edge-nav/index.html"],
                            "artifacts": [],
                            "fileChanges": [{
                                "path": "prototypes/edge-nav/index.html",
                                "added": 120,
                                "removed": 0,
                                "diff": "+<div>edge-nav</div>"
                            }]
                        }),
                    ),
                ]),
            )
            .expect("append prev terminal ckpt");
        rt.store
            .append(
                &prev_jp,
                "task.closed",
                std::collections::BTreeMap::from([
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("已交付四边方向控件原型")),
                ]),
            )
            .expect("append task.closed");
        rt.commit_task_state_and_broadcast(&prev_id, "task.updated", serde_json::json!({}));

        // (a) Reused closed main-session task keeps Layer::Directive idle and appends recent delivery handoff.
        let prev_snap = rt.store.rebuild_task_snapshot(&prev_id).unwrap();
        let (reused_msgs, _, _) = rt
            .assemble_turn_context(&prev_id, &prev_snap, &explicit_key, ConsoleAgentRole::Explicit)
            .expect("assemble reused context");
        let reused_joined = reused_msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(
            reused_joined.contains(SHARED_MAIN_SESSION_IDLE_DIRECTIVE),
            "reused closed main session must keep Layer::Directive idle"
        );
        assert!(reused_joined.contains("<recent-session-delivery-handoff"));
        assert!(reused_joined.contains("prototypes/edge-nav/index.html"));
        assert!(reused_joined.contains("[task=task-child-9 seq=8->9] read_file docs/nav.md"));

        // (b) Newly created same-session task (0 own checkpoints) inherits recent delivery handoff cross-task.
        let fresh = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "UI第1版".into(),
                    directive: "这个UI的设计来完成第1版".into(),
                    project_id: Some(proj.id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create fresh")
            .snapshot;
        let (fresh_msgs, _, _) = rt
            .assemble_turn_context(&fresh.task_id, &fresh, &explicit_key, ConsoleAgentRole::Explicit)
            .expect("assemble fresh context");
        let fresh_joined = fresh_msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(
            fresh_joined.contains(&format!("taskId=\"{prev_id}\"")),
            "fresh same-session task must receive cross-task delivery handoff referencing {prev_id}"
        );
        assert!(fresh_joined.contains("prototypes/edge-nav/index.html"));
        assert!(fresh_joined.contains("[task=task-child-9 seq=8->9] read_file docs/nav.md"));
        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn live_goal_update_arms_coalescing_save_defers_on_steering_and_replaces_placeholder() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-goal-coalesce-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let holder = "proj-gc:explicit".to_string();
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: ha_types::PENDING_REQUIREMENT_TITLE.into(),
                    directive: "完成第十二题猫咪穿火圈动画并交付".into(),
                    project_id: Some("proj-gc".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(holder.clone()),
                    agent_key: Some(holder.clone()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id;
        let jp = rt.store.journal_path(&tid);
        rt.store
            .append(&jp, "task.started", BTreeMap::from([("holder".into(), json!(holder))]))
            .expect("start");

        // 1. Placeholder title must NOT pollute initial goal:A text.
        let snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert_eq!(snap.goal_patches.len(), 1);
        assert!(
            !snap.goal_patches[0].text.contains(ha_types::PENDING_REQUIREMENT_TITLE),
            "goal:A must seed from directive instead of placeholder: {:?}",
            snap.goal_patches[0].text
        );
        assert!(snap.goal_patches[0].text.contains("第十二题"));

        // 2. Legacy placeholder in goal:A must be replaced cleanly when linking dispatched subtask.
        rt.store
            .append(
                &jp,
                "task.goal_amended",
                BTreeMap::from([
                    ("patchSeq".into(), json!(2u64)),
                    ("goalId".into(), json!("goal:A")),
                    ("goalStatus".into(), json!("active")),
                    ("mode".into(), json!("replace")),
                    ("text".into(), json!(ha_types::PENDING_REQUIREMENT_TITLE)),
                ]),
            )
            .expect("inject legacy placeholder");
        let snap_legacy = rt.store.rebuild_task_snapshot(&tid).unwrap();
        rt.write_scheduler()
            .tasks
            .insert(tid.clone(), Arc::new(snap_legacy));
        let (_gid, _tags) = rt
            .auto_register_dispatched_task_goal_tag(
                &tid,
                Some("goal:A"),
                &["cat-fire-hoops".to_string()],
                "原创猫咪穿火圈动画与离线验收",
                &["task-sub-1".to_string()],
                false,
            )
            .await;
        let snap_linked = rt.store.rebuild_task_snapshot(&tid).unwrap();
        let last_patch = snap_linked.goal_patches.last().expect("patch after link");
        assert!(
            !last_patch.text.contains(ha_types::PENDING_REQUIREMENT_TITLE),
            "ticket_bug must not re-save placeholder title: {}",
            last_patch.text
        );
        assert!(last_patch.text.contains("原创猫咪穿火圈动画与离线验收"));
        assert!(last_patch.text.contains("[tags: cat-fire-hoops]"));

        // 3. Live update_goal arms coalescing save; second update coalesces; explicit save wins.
        let mk_update = |cid: &str, goal_id: &str, text: &str| ha_types::ToolCall {
            call_id: cid.into(),
            name: "task.update_goal".into(),
            arguments: BTreeMap::from([
                ("goalId".into(), json!(goal_id)),
                ("mode".into(), json!("append")),
                ("goalStatus".into(), json!("active")),
                ("goal".into(), json!(text)),
            ]),
        };
        let res1 = rt
            .handle_kernel_tool_in_live_turn(
                &tid,
                &snap_linked,
                &holder,
                &mk_update("ug-1", "goal:A", "First update"),
                &[],
                None,
            )
            .await
            .expect("ug-1");
        assert!(res1.ok && !res1.output.contains("\"atomicCompactionScheduled\":true"));
        let res2 = rt
            .handle_kernel_tool_in_live_turn(
                &tid,
                &snap_linked,
                &holder,
                &mk_update("ug-2", "goal:B", "Second update"),
                &[],
                None,
            )
            .await
            .expect("ug-2");
        assert!(res2.ok && !res2.output.contains("\"atomicCompactionScheduled\":true"));
        {
            let st = rt.read_scheduler();
            assert!(
                !st.pending_atomic_checkpoint_saves.contains_key(&tid),
                "routine update_goal must NOT schedule forced cold compaction"
            );
        }
        let board_after_ug2 = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
            project_id: "proj-gc",
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: false,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: None,
            viewer_mentions: None,
        });
        let board_msgs = board_after_ug2["messages"].as_array().expect("board messages");
        assert!(
            board_msgs.iter().any(|m| {
                m["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("goal:A") && t.contains("First update"))
            }),
            "update_goal must post goal:A to Scoped Board: {board_after_ug2}"
        );
        assert!(
            board_msgs.iter().any(|m| {
                m["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("goal:B") && t.contains("Second update"))
            }),
            "update_goal must post goal:B to Scoped Board: {board_after_ug2}"
        );
        // Explicit checkpoint.save overwrites from_goal_update placeholder, and a later update_goal preserves it.
        rt.write_scheduler().pending_atomic_checkpoint_saves.insert(
            tid.clone(),
            Arc::new(crate::PendingAtomicCheckpointSave {
                reason: Some("explicit save".into()),
                title_hint: Some("Explicit title".into()),
                goal_id: Some("goal:A".into()),
                tags: vec!["explicit".into()],
                next_goal_hint: Some("Explicit next".into()),
                hint_facts: vec!["fact-1".into()],
                hint_artifacts: vec![],
                defer_on_steering: true,
                from_goal_update: false,
            }),
        );
        let res3 = rt
            .handle_kernel_tool_in_live_turn(
                &tid,
                &snap_linked,
                &holder,
                &mk_update("ug-3", "goal:C", "Third update"),
                &[],
                None,
            )
            .await
            .expect("ug-3");
        assert!(res3.ok);
        {
            let st = rt.read_scheduler();
            let pending = st
                .pending_atomic_checkpoint_saves
                .get(&tid)
                .expect("explicit save preserved");
            assert!(!pending.from_goal_update);
            assert!(pending.defer_on_steering);
            assert_eq!(pending.title_hint.as_deref(), Some("Explicit title"));
            assert_eq!(pending.reason.as_deref(), Some("explicit save"));
        }

        // 4. has_unseen_human_steering_after detects new human steering after scan seq only.
        let before_seq = rt.store.replay(&jp).last().map(|e| e.seq).unwrap_or(0);
        assert!(!rt.has_unseen_human_steering_after(&tid, before_seq, 0));
        rt.store
            .append(
                &jp,
                "task.input",
                BTreeMap::from([
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("text".into(), json!("再补充一个验收条件")),
                ]),
            )
            .expect("append steering");
        assert!(rt.has_unseen_human_steering_after(&tid, before_seq, 0));
        let after_seq = rt.store.replay(&jp).last().map(|e| e.seq).unwrap_or(0);
        assert!(!rt.has_unseen_human_steering_after(&tid, after_seq, 0));

        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }

    #[tokio::test]
    async fn active_scoped_board_replaces_inflight_tasks_with_delta_tail_and_roster() {
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ctx-scoped-board-tail-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("ws");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace_with_machine("SB Tail WS", ws_dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let exp_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let imp_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

        let exp = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Lead Coord".into(),
                    directive: "coordinate".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_key.clone()),
                    agent_key: Some(exp_key.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create explicit")
            .snapshot;
        let worker = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Worker Task".into(),
                    directive: "implement".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(exp_key.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    parent_task_id: Some(exp.task_id.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ticket_id: Some("tkt-sb-ctx-1".into()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create worker")
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&worker.task_id),
                "task.started",
                BTreeMap::from([("holder".into(), json!(imp_key))]),
            )
            .expect("start worker");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&worker.task_id) {
            rt.cache_task_snapshot(&worker.task_id, rebuilt);
        }
        rt.write_scheduler().active.insert(worker.task_id.clone());

        rt.post_scoped_board_message(crate::swarm_board::ScopedBoardPostInput {
            project_id: &proj_id,
            root_task_id: Some(&exp.task_id),
            ticket_id: Some("tkt-sb-ctx-1"),
            from_task_id: Some(&worker.task_id),
            from_name: "Worker Task",
            from_role: "worker",
            kind: "post",
            text: "[目标更新 goal:SB · active · append] 完成看板直连",
            explicit_mentions: &[],
            issuer: Some(&imp_key),
            goal: Some("完成看板直连"),
            outcome: Some("active"),
            is_cross_project_ticket: false,
            wake_targets: false,
        })
        .expect("post goal update on scoped board");

        let exp_snap = rt.store.rebuild_task_snapshot(&exp.task_id).expect("exp snap");
        let (msgs, layout, _) = rt
            .assemble_context(&exp.task_id, &exp_snap, &exp_key, ConsoleAgentRole::Explicit, None)
            .expect("assemble context with scoped board");
        for (idx, m) in msgs[..layout.frozen_len].iter().enumerate() {
            assert!(
                !m.content.contains("<swarm-board-delta "),
                "frozen prefix msg[{idx}] must NOT contain <swarm-board-delta>"
            );
        }
        let tail = msgs[layout.frozen_len..]
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            tail.contains("<swarm-board-delta ") && tail.contains("Active Roster:"),
            "tail must include <swarm-board-delta> with Active Roster: {tail}"
        );
        assert!(
            tail.contains("role=worker") && tail.contains("ticket=tkt-sb-ctx-1"),
            "roster must include role and ticketId: {tail}"
        );
        assert!(
            tail.contains("完成看板直连"),
            "delta tail must include goal update entry: {tail}"
        );
        assert!(
            !tail.contains("<inflight-project-tasks "),
            "duplicate <inflight-project-tasks> must be skipped when active Scoped Board exists: {tail}"
        );

        ha_store::remove_dir_all_if_exists(&dir).expect("cleanup temp dir");
    }
}


