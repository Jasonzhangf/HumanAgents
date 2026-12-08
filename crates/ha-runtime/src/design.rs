//! Multi-Model Collaborative Design Mode runtime orchestration and single-owner storage.
//! Persists all Design sessions atomically under `~/.humanagent/designs/<design_id>.json`
//! and finalized Markdown deliverables under `~/.humanagent/designs/<design_id>-final.md`.

use super::*;
use ha_operators::design_op::{
    build_author_prompts, build_reviewer_prompts, is_round_unanimously_approved,
    normalize_round_budget, parse_design_review_output, select_round_author_index,
    validate_and_normalize_participants,
};
use ha_operators::invoke_model_codec;
use ha_operators::tool_ops::{
    core_tool_definitions, is_pure_readonly_tool, run_tool_operator_with_cancel, ToolContext,
};
use ha_types::{
    DesignCreateInput, DesignHumanMessage, DesignParticipant, DesignReviewEntry, DesignRound,
    DesignRoundStatus, DesignSession, DesignSessionStatus, DesignTraceStep, DesignTurnTrace,
    DesignVerdict, MessageRole, ModelEvent, ModelMessage, ModelRequest, SandboxConfig, SandboxMode,
    ToolCall, ToolDefinition,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

const DESIGN_MAX_TOOL_STEPS: usize = 8;
const DESIGN_MAX_RETRY_ATTEMPTS: usize = 10;
const DESIGN_MAX_4XX_RETRY_ATTEMPTS: usize = 3;

fn design_retry_backoff_secs(failed_attempt: usize) -> u64 {
    match failed_attempt {
        0 | 1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        _ => 30,
    }
}

fn is_capped_client_4xx_error(err: &str) -> bool {
    let u = err.to_ascii_uppercase();
    u.contains("HTTP 404")
        || u.contains("404 NOT FOUND")
        || u.contains("HTTP 400")
        || u.contains("HTTP 401")
        || u.contains("HTTP 403")
}

fn max_retry_attempts_for_design_error(err: &str) -> usize {
    if is_capped_client_4xx_error(err) {
        DESIGN_MAX_4XX_RETRY_ATTEMPTS
    } else {
        DESIGN_MAX_RETRY_ATTEMPTS
    }
}

fn is_non_retryable_design_error(err: &str) -> bool {
    let e = err.trim();
    e.contains("已取消")
        || e.contains("已由用户手动取消")
        || e.contains("未找到 Provider")
        || e.contains("已被停用")
        || e.contains("缺少 chatgpt_account_id")
        || e.contains("未配置有效 baseUrl")
}

fn designs_dir(data_root: &Path) -> PathBuf {
    data_root.join("designs")
}

fn sanitize_design_id(design_id: &str) -> Result<&str, KernelError> {
    let trimmed = design_id.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(KernelError::Invalid(format!(
            "非法的 designId: '{}'",
            design_id
        )));
    }
    Ok(trimmed)
}

fn design_session_path(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(format!("{clean}.json")))
}

fn design_final_doc_path(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(format!("{clean}-final.md")))
}

fn design_traces_dir(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(format!("{clean}-traces")))
}

fn sanitize_trace_part(s: &str) -> String {
    let cleaned: String = s
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .collect();
    if cleaned.is_empty() { "member".to_string() } else { cleaned }
}

fn design_trace_path(
    data_root: &Path,
    design_id: &str,
    round: u32,
    participant_id: &str,
) -> Result<PathBuf, KernelError> {
    let dir = design_traces_dir(data_root, design_id)?;
    Ok(dir.join(format!("r{round}-{}.json", sanitize_trace_part(participant_id))))
}

fn save_design_turn_trace(data_root: &Path, trace: &DesignTurnTrace) {
    if let Ok(path) = design_trace_path(data_root, &trace.design_id, trace.round, &trace.participant_id) {
        if let Ok(body) = serde_json::to_string_pretty(trace) {
            let _ = write_file_atomic(&path, &body);
        }
    }
}

struct TurnExecutionOutcome {
    text: String,
    conversation_id: Option<String>,
    trace: DesignTurnTrace,
}

fn design_readonly_tools() -> Vec<ToolDefinition> {
    core_tool_definitions()
        .into_iter()
        .filter(|t| is_pure_readonly_tool(&t.name))
        .collect()
}

fn save_design_session_to_disk(data_root: &Path, session: &DesignSession) -> Result<(), KernelError> {
    let path = design_session_path(data_root, &session.design_id)?;
    let body = serde_json::to_string_pretty(session)
        .map_err(|e| KernelError::Invalid(format!("serialize design session: {e}")))?;
    write_file_atomic(&path, &body).map_err(|e| KernelError::Invalid(format!("write design: {e}")))
}

fn save_final_design_markdown(
    data_root: &Path,
    session: &DesignSession,
    markdown: &str,
) -> Result<String, KernelError> {
    let path = design_final_doc_path(data_root, &session.design_id)?;
    let mut doc = String::new();
    doc.push_str(&format!("# {}\n\n", session.title));
    doc.push_str(&format!("- Design ID: `{}`\n", session.design_id));
    doc.push_str(&format!("- Project: `{}`\n", session.project_id));
    doc.push_str(&format!(
        "- 参与成员: {}\n",
        session
            .participants
            .iter()
            .map(|p| format!("{} ({}/{})", p.name, p.provider_id, p.model))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    doc.push_str(&format!("- 达成轮次: 第 {} 轮\n", session.rounds.len()));
    doc.push_str(&format!("- 定稿时间: {}\n\n", chrono::Utc::now().to_rfc3339()));
    doc.push_str("## 原始设计目标\n\n");
    doc.push_str(session.goal.trim());
    doc.push_str("\n\n---\n\n");
    doc.push_str(markdown.trim());
    doc.push('\n');
    write_file_atomic(&path, &doc)
        .map_err(|e| KernelError::Invalid(format!("write final design doc: {e}")))?;
    Ok(path.display().to_string())
}

impl KernelRuntime {
    fn resolve_project_workspace_cwd(&self, project_id: &str) -> Option<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        for ws in &st.workspaces.workspaces {
            for p in &ws.projects {
                if p.id == project_id {
                    let cwd = p.cwd.trim();
                    if !cwd.is_empty() {
                        return Some(cwd.to_string());
                    }
                }
            }
        }
        None
    }

    pub fn list_design_sessions(&self, project_id: Option<&str>) -> Vec<DesignSession> {
        let dir = designs_dir(&self.config.data_root);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let proj_filter = project_id.map(str::trim).filter(|s| !s.is_empty());
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(sess) = serde_json::from_str::<DesignSession>(&raw) else {
                continue;
            };
            if let Some(pf) = proj_filter {
                if sess.project_id != pf {
                    continue;
                }
            }
            sessions.push(sess);
        }
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions
    }

    pub fn get_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        let path = design_session_path(&self.config.data_root, design_id)?;
        let raw = std::fs::read_to_string(&path)
            .map_err(|_| KernelError::Invalid(format!("Design 会话 '{}' 不存在", design_id)))?;
        serde_json::from_str::<DesignSession>(&raw)
            .map_err(|e| KernelError::Invalid(format!("解析 Design 会话失败: {e}")))
    }

    fn persist_and_broadcast_design_trace(&self, trace: &DesignTurnTrace) {
        save_design_turn_trace(&self.config.data_root, trace);
        self.broadcast_update(
            "design.trace.updated",
            json!({
                "designId": trace.design_id,
                "round": trace.round,
                "participantId": trace.participant_id,
                "stepCount": trace.steps.len(),
                "updatedAt": trace.updated_at,
            }),
        );
    }

    fn persist_and_broadcast_design(&self, session: &DesignSession, event_type: &str) {
        if let Err(err) = save_design_session_to_disk(&self.config.data_root, session) {
            eprintln!("[design] failed to persist {}: {err}", session.design_id);
        }
        self.broadcast_update(
            event_type,
            json!({
                "designId": session.design_id,
                "projectId": session.project_id,
                "status": session.status,
                "currentRound": session.current_round,
                "roundBudget": session.round_budget,
                "updatedAt": session.updated_at,
            }),
        );
    }

    pub fn create_design_session(
        self: &Arc<Self>,
        input: DesignCreateInput,
    ) -> Result<DesignSession, KernelError> {
        let project_id = input.project_id.trim().to_string();
        if project_id.is_empty() {
            return Err(KernelError::Invalid("projectId 不能为空".to_string()));
        }
        let goal = input.goal.trim().to_string();
        if goal.is_empty() {
            return Err(KernelError::Invalid("设计目标 goal 不能为空".to_string()));
        }
        let participants = validate_and_normalize_participants(&input.participants)
            .map_err(KernelError::Invalid)?;
        let round_budget = normalize_round_budget(input.round_budget);
        let now = chrono::Utc::now().to_rfc3339();
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let design_id = format!("design-{short_id}");
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                let preview: String = goal.chars().take(36).collect();
                if goal.chars().count() > 36 {
                    format!("{preview}…")
                } else {
                    preview
                }
            });
        let workspace_cwd = self.resolve_project_workspace_cwd(&project_id);

        let auto_start = input.auto_start.unwrap_or(false);
        let initial_status = if auto_start {
            DesignSessionStatus::Running
        } else {
            DesignSessionStatus::Ready
        };
        let initial_msg = if auto_start {
            Some("正在启动第 1 轮设计方案生成…".to_string())
        } else {
            Some("设计群聊已创建（待启动）。确认成员与目标后点击「开始讨论」即可将 Ticket 交给首位成员开始推理。".to_string())
        };
        let session = DesignSession {
            design_id: design_id.clone(),
            project_id,
            workspace_cwd,
            title,
            goal,
            participants,
            current_round: 1,
            round_budget,
            status: initial_status,
            active_ticket_holder_id: None,
            status_message: initial_msg,
            rounds: Vec::new(),
            human_messages: Vec::new(),
            final_design_markdown: None,
            final_design_path: None,
            delivered_ticket_id: None,
            participant_conversations: BTreeMap::new(),
            created_at: now.clone(),
            updated_at: now,
        };

        save_design_session_to_disk(&self.config.data_root, &session)?;
        self.broadcast_update(
            "design.updated",
            json!({
                "designId": session.design_id,
                "projectId": session.project_id,
                "status": session.status,
            }),
        );
        if auto_start {
            self.spawn_design_loop(design_id);
        }
        Ok(session)
    }

    pub fn delete_design_session(&self, design_id: &str) -> Result<(), KernelError> {
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                let _ = tx.send(true);
            }
        }
        let path = design_session_path(&self.config.data_root, design_id)?;
        let _ = std::fs::remove_file(&path);
        if let Ok(doc_path) = design_final_doc_path(&self.config.data_root, design_id) {
            let _ = std::fs::remove_file(&doc_path);
        }
        if let Ok(tdir) = design_traces_dir(&self.config.data_root, design_id) {
            let _ = std::fs::remove_dir_all(&tdir);
        }
        self.broadcast_update(
            "design.updated",
            json!({
                "designId": design_id,
                "deleted": true,
            }),
        );
        Ok(())
    }

    /// Updates participant models/providers/efforts while the session is paused, stopped, ready, or failed.
    /// Clears cached AGY conversation IDs for any member whose provider/model changed.
    pub fn update_design_participants(
        &self,
        design_id: &str,
        raw_participants: Vec<DesignParticipant>,
    ) -> Result<DesignSession, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        if session.status == DesignSessionStatus::Running {
            return Err(KernelError::Invalid(
                "会话正在运行中，请先点击「停止会话」再切换模型。".to_string(),
            ));
        }
        let normalized = validate_and_normalize_participants(&raw_participants)
            .map_err(KernelError::Invalid)?;
        let prev_map: HashMap<String, (String, String)> = session
            .participants
            .iter()
            .map(|p| (p.id.clone(), (p.provider_id.clone(), p.model.clone())))
            .collect();
        for p in &normalized {
            if let Some((old_prov, old_model)) = prev_map.get(&p.id) {
                if old_prov != &p.provider_id || old_model != &p.model {
                    session.participant_conversations.remove(&p.id);
                }
            }
        }
        let new_ids: HashSet<&str> = normalized.iter().map(|p| p.id.as_str()).collect();
        session
            .participant_conversations
            .retain(|k, _| new_ids.contains(k.as_str()));

        session.participants = normalized;
        session.updated_at = chrono::Utc::now().to_rfc3339();
        session.status_message = Some(
            "成员与模型配置已更新，下次继续讨论将立即按新模型推进。".to_string(),
        );
        self.persist_and_broadcast_design(&session, "design.updated");
        Ok(session)
    }

    pub fn list_design_traces(
        &self,
        design_id: &str,
        round: Option<u32>,
        participant_id: Option<&str>,
    ) -> Result<Vec<DesignTurnTrace>, KernelError> {
        let dir = design_traces_dir(&self.config.data_root, design_id)?;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let pid_filter = participant_id.map(str::trim).filter(|s| !s.is_empty());
        let mut traces = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(trace) = serde_json::from_str::<DesignTurnTrace>(&raw) else {
                continue;
            };
            if let Some(r) = round {
                if trace.round != r {
                    continue;
                }
            }
            if let Some(pf) = pid_filter {
                if trace.participant_id != pf {
                    continue;
                }
            }
            traces.push(trace);
        }
        traces.sort_by(|a, b| a.round.cmp(&b.round).then_with(|| a.updated_at.cmp(&b.updated_at)));
        Ok(traces)
    }

    pub fn interject_design_session(
        &self,
        design_id: &str,
        content: &str,
    ) -> Result<DesignSession, KernelError> {
        let text = content.trim();
        if text.is_empty() {
            return Err(KernelError::Invalid("插话内容不能为空".to_string()));
        }
        let mut session = self.get_design_session(design_id)?;
        let now = chrono::Utc::now().to_rfc3339();
        session.human_messages.push(DesignHumanMessage {
            id: format!("hmsg-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            round: session.current_round.max(1),
            content: text.to_string(),
            created_at: now.clone(),
        });
        session.updated_at = now;
        self.persist_and_broadcast_design(&session, "design.updated");
        Ok(session)
    }

    pub fn continue_design_session(
        self: &Arc<Self>,
        design_id: &str,
        extra_rounds: Option<u32>,
        guidance: Option<&str>,
    ) -> Result<DesignSession, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        if session.status == DesignSessionStatus::Running {
            return Ok(session);
        }
        let now = chrono::Utc::now().to_rfc3339();
        if let Some(msg) = guidance.map(str::trim).filter(|s| !s.is_empty()) {
            session.human_messages.push(DesignHumanMessage {
                id: format!("hmsg-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                round: session.current_round.max(1),
                content: msg.to_string(),
                created_at: now.clone(),
            });
        }
        let completed_count = session
            .rounds
            .iter()
            .filter(|r| r.status == DesignRoundStatus::Completed)
            .count() as u32;
        session.current_round = completed_count + 1;
        if session.status == DesignSessionStatus::Ready {
            if let Some(req_rounds) = extra_rounds {
                session.round_budget = normalize_round_budget(Some(req_rounds));
            }
        } else if session.status == DesignSessionStatus::Failed {
            // Retry the failed round without inflating budget unnecessarily
            if session.round_budget < session.current_round {
                session.round_budget = session.current_round;
            }
        } else {
            let add = normalize_round_budget(extra_rounds);
            session.round_budget = completed_count.saturating_add(add);
        }
        session.status = DesignSessionStatus::Running;
        session.status_message = Some(format!(
            "已启动，正在进入第 {} 轮设计…",
            session.current_round
        ));
        session.updated_at = now;
        self.persist_and_broadcast_design(&session, "design.updated");
        self.spawn_design_loop(session.design_id.clone());
        Ok(session)
    }

    pub fn stop_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                let _ = tx.send(true);
            }
        }
        let mut session = self.get_design_session(design_id)?;
        if session.status == DesignSessionStatus::Running
            || session.status == DesignSessionStatus::PausedForHuman
        {
            session.status = DesignSessionStatus::Stopped;
            session.active_ticket_holder_id = None;
            session.status_message = Some("已由用户手动停止，当前无任何 Agent 在推理。".to_string());
            session.updated_at = chrono::Utc::now().to_rfc3339();
            self.persist_and_broadcast_design(&session, "design.updated");
        }
        Ok(session)
    }

    pub fn finalize_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                let _ = tx.send(true);
            }
        }
        let mut session = self.get_design_session(design_id)?;
        let latest_draft = session
            .rounds
            .iter()
            .rev()
            .find(|r| !r.draft_markdown.trim().is_empty())
            .map(|r| r.draft_markdown.clone())
            .ok_or_else(|| KernelError::Invalid("当前尚无已生成的设计方案草稿，无法定稿。".to_string()))?;

        let final_path =
            save_final_design_markdown(&self.config.data_root, &session, &latest_draft)?;
        session.final_design_markdown = Some(latest_draft);
        session.final_design_path = Some(final_path);
        session.status = DesignSessionStatus::Approved;
        session.status_message = Some("已人工确认定稿并生成最终设计文档。".to_string());
        session.updated_at = chrono::Utc::now().to_rfc3339();
        self.persist_and_broadcast_design(&session, "design.approved");
        Ok(session)
    }

    pub fn deliver_design_to_ticket(
        self: &Arc<Self>,
        design_id: &str,
    ) -> Result<Value, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        let final_md = session
            .final_design_markdown
            .clone()
            .or_else(|| {
                session
                    .rounds
                    .iter()
                    .rev()
                    .find(|r| !r.draft_markdown.trim().is_empty())
                    .map(|r| r.draft_markdown.clone())
            })
            .ok_or_else(|| KernelError::Invalid("尚无设计方案内容可交付。".to_string()))?;

        if session.final_design_path.is_none() {
            let saved = save_final_design_markdown(&self.config.data_root, &session, &final_md)?;
            session.final_design_path = Some(saved);
        }
        let doc_path = session.final_design_path.clone().unwrap_or_default();
        let ticket_title = format!("[Design 交付] {}", session.title);
        let excerpt: String = final_md.chars().take(1800).collect();
        let ticket_desc = format!(
            "来自多模型协同设计会话 `{}`（共 {} 轮，{} 位模型成员）。\n\
             完整最终设计文档路径：{}\n\n\
             ## 原始目标\n{}\n\n\
             ## 最终设计案摘要\n{}",
            session.design_id,
            session.rounds.len(),
            session.participants.len(),
            doc_path,
            session.goal,
            excerpt
        );
        let target_explicit = format!("{}:explicit", session.project_id);
        let ticket = self.create_structured_ticket(
            &session.project_id,
            "feature",
            &ticket_title,
            &ticket_desc,
            Some(&target_explicit),
            "design-council",
            None,
        )?;
        session.delivered_ticket_id = Some(ticket.ticket_id.clone());
        session.updated_at = chrono::Utc::now().to_rfc3339();
        self.persist_and_broadcast_design(&session, "design.updated");
        Ok(json!({
            "ok": true,
            "design": session,
            "ticket": ticket,
        }))
    }

    /// Called once on daemon startup (`!skip_recovery`) to automatically resume any Design sessions
    /// that were interrupted mid-turn by a daemon restart.
    pub(crate) fn recover_running_design_sessions(self: &Arc<Self>) {
        let running_ids: Vec<String> = self
            .list_design_sessions(None)
            .into_iter()
            .filter(|s| s.status == DesignSessionStatus::Running)
            .map(|s| s.design_id)
            .collect();
        for design_id in running_ids {
            self.spawn_design_loop(design_id);
        }
    }

    fn spawn_design_loop(self: &Arc<Self>, design_id: String) {
        let (abort_tx, abort_rx) = watch::channel(false);
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = st.design_abort_txs.insert(design_id.clone(), abort_tx) {
                let _ = prev.send(true);
            }
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            rt.run_design_session_loop(&design_id, abort_rx).await;
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.design_abort_txs.remove(&design_id);
        });
    }

    async fn run_design_session_loop(
        self: &Arc<Self>,
        design_id: &str,
        mut abort_rx: watch::Receiver<bool>,
    ) {
        loop {
            if *abort_rx.borrow() {
                return;
            }
            let mut session = match self.get_design_session(design_id) {
                Ok(s) => s,
                Err(_) => return,
            };
            if session.status != DesignSessionStatus::Running {
                return;
            }
            let round_num = session.current_round.max(1);
            if round_num > session.round_budget {
                session.status = DesignSessionStatus::PausedForHuman;
                session.status_message = Some(format!(
                    "已完成 {} 轮讨论，尚未全票通过；可补充意见后继续讨论，或直接定稿。",
                    session.rounds.len()
                ));
                session.updated_at = chrono::Utc::now().to_rfc3339();
                self.persist_and_broadcast_design(&session, "design.updated");
                return;
            }

            let author_idx = select_round_author_index(round_num, session.participants.len());
            let author = session.participants[author_idx].clone();
            let now = chrono::Utc::now().to_rfc3339();

            // Checkpoint-preserving resume: if this round already has a non-empty draft on disk
            // (e.g. author succeeded earlier and only a reviewer failed or daemon restarted),
            // preserve the draft and already-succeeded reviews instead of redoing Author from scratch!
            let existing_round = session
                .rounds
                .iter()
                .find(|r| r.round == round_num)
                .cloned();
            let preserved_draft = existing_round
                .as_ref()
                .map(|r| r.draft_markdown.trim().to_string())
                .filter(|s| !s.is_empty());
            let preserved_reviews: Vec<DesignReviewEntry> = existing_round
                .as_ref()
                .map(|r| {
                    r.reviews
                        .iter()
                        .filter(|rev| rev.error.is_none())
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();

            let draft_markdown = if let Some(existing_draft) = preserved_draft {
                if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                    r.status = DesignRoundStatus::Reviewing;
                    r.error = None;
                    r.reviews = preserved_reviews.clone();
                }
                session.updated_at = now.clone();
                self.persist_and_broadcast_design(&session, "design.updated");
                existing_draft
            } else {
                session.rounds.retain(|r| r.round != round_num);
                session.rounds.push(DesignRound {
                    round: round_num,
                    author_id: author.id.clone(),
                    author_name: author.name.clone(),
                    author_provider_id: author.provider_id.clone(),
                    author_model: author.model.clone(),
                    draft_markdown: String::new(),
                    reviews: Vec::new(),
                    unanimous_approved: false,
                    status: DesignRoundStatus::Authoring,
                    error: None,
                    started_at: now.clone(),
                    finished_at: None,
                });
                session.active_ticket_holder_id = Some(author.id.clone());
                session.status_message = Some(format!(
                    "第 {} 轮：Ticket 已交由主笔 {} ({}) 推理生成设计方案 v{}（其余成员静默等待）…",
                    round_num, author.name, author.model, round_num
                ));
                session.updated_at = now;
                self.persist_and_broadcast_design(&session, "design.updated");

                // Step 1: Author generates draft v{round} with automatic exponential-backoff retry (up to 10x)
                let (sys_prompt, user_prompt) = build_author_prompts(&session, round_num, &author);
                let author_res = self
                    .execute_design_participant_turn_with_retry(
                        design_id,
                        &session,
                        &author,
                        &sys_prompt,
                        &user_prompt,
                        false,
                        round_num,
                        &mut abort_rx,
                    )
                    .await;

                if *abort_rx.borrow() {
                    return;
                }

                // Reload latest session so human interjections added mid-turn are preserved!
                let mut sess_after_author = match self.get_design_session(design_id) {
                    Ok(s) => s,
                    Err(_) => return,
                };
                match author_res {
                    Ok(outcome) => {
                        save_design_turn_trace(&self.config.data_root, &outcome.trace);
                        if let Some(cid) = outcome.conversation_id {
                            sess_after_author
                                .participant_conversations
                                .insert(author.id.clone(), cid);
                        }
                        let draft = outcome.text.trim().to_string();
                        if let Some(r) = sess_after_author
                            .rounds
                            .iter_mut()
                            .find(|r| r.round == round_num)
                        {
                            r.draft_markdown = draft.clone();
                            r.status = DesignRoundStatus::Reviewing;
                            r.error = None;
                        }
                        sess_after_author.updated_at = chrono::Utc::now().to_rfc3339();
                        self.persist_and_broadcast_design(&sess_after_author, "design.updated");
                        draft
                    }
                    Err(err_msg) => {
                        if let Some(r) = sess_after_author
                            .rounds
                            .iter_mut()
                            .find(|r| r.round == round_num)
                        {
                            r.status = DesignRoundStatus::Failed;
                            r.error = Some(err_msg.clone());
                            r.finished_at = Some(chrono::Utc::now().to_rfc3339());
                        }
                        sess_after_author.status = DesignSessionStatus::Failed;
                        sess_after_author.active_ticket_holder_id = None;
                        sess_after_author.status_message = Some(format!(
                            "第 {} 轮主笔在连续重试后仍失败（已自动停机）：{}",
                            round_num, err_msg
                        ));
                        sess_after_author.updated_at = chrono::Utc::now().to_rfc3339();
                        self.persist_and_broadcast_design(&sess_after_author, "design.updated");
                        return;
                    }
                }
            };

            let session = match self.get_design_session(design_id) {
                Ok(s) => s,
                Err(_) => return,
            };
            let reviewers: Vec<DesignParticipant> = session
                .participants
                .iter()
                .enumerate()
                .filter(|(idx, _)| *idx != author_idx)
                .map(|(_, p)| p.clone())
                .collect();

            // Step 2: Strict Single-Inference-Token Sequential Review (with 10x backoff retry & checkpoint skip).
            let mut reviews: Vec<DesignReviewEntry> = preserved_reviews;
            for (rev_idx, rev) in reviewers.iter().enumerate() {
                if reviews.iter().any(|existing| existing.reviewer_id == rev.id && existing.error.is_none()) {
                    continue;
                }
                if *abort_rx.borrow() {
                    return;
                }
                // Reload latest session so any human interjection sent right before this turn is included
                let mut sess_before = match self.get_design_session(design_id) {
                    Ok(s) => s,
                    Err(_) => return,
                };
                if sess_before.status != DesignSessionStatus::Running {
                    return;
                }
                sess_before.active_ticket_holder_id = Some(rev.id.clone());
                sess_before.status_message = Some(format!(
                    "第 {} 轮：推理权已交由 {} ({}) 进行评审（{}/{}，其余成员静默等待）…",
                    round_num,
                    rev.name,
                    rev.model,
                    rev_idx + 1,
                    reviewers.len()
                ));
                sess_before.updated_at = chrono::Utc::now().to_rfc3339();
                self.persist_and_broadcast_design(&sess_before, "design.updated");

                let (r_sys, mut r_usr) = build_reviewer_prompts(
                    &sess_before,
                    round_num,
                    &author,
                    &draft_markdown,
                    rev,
                );
                if !reviews.is_empty() {
                    r_usr.push_str("\n\n## 本轮此前已发言成员的评审意见（供参考，避免重复）\n");
                    for prev in &reviews {
                        let v_label = match prev.verdict {
                            DesignVerdict::Approve => "APPROVE",
                            DesignVerdict::Revise => "REVISE",
                        };
                        r_usr.push_str(&format!(
                            "### {} ({}) — {}\n- 正面：{}\n- 反面：{}\n- 建议：{}\n\n",
                            prev.reviewer_name,
                            prev.model,
                            v_label,
                            prev.pros.trim(),
                            prev.cons.trim(),
                            prev.alternative_proposal.trim()
                        ));
                    }
                }

                let res = self
                    .execute_design_participant_turn_with_retry(
                        design_id,
                        &sess_before,
                        rev,
                        &r_sys,
                        &r_usr,
                        true,
                        round_num,
                        &mut abort_rx,
                    )
                    .await;

                if *abort_rx.borrow() {
                    return;
                }

                let created_at = chrono::Utc::now().to_rfc3339();
                match res {
                    Ok(outcome) => {
                        save_design_turn_trace(&self.config.data_root, &outcome.trace);
                        let raw = outcome.text;
                        let parsed = parse_design_review_output(&raw);
                        reviews.push(DesignReviewEntry {
                            round: round_num,
                            reviewer_id: rev.id.clone(),
                            reviewer_name: rev.name.clone(),
                            provider_id: rev.provider_id.clone(),
                            model: rev.model.clone(),
                            verdict: parsed.verdict,
                            pros: parsed.pros,
                            cons: parsed.cons,
                            alternative_proposal: parsed.alternative_proposal,
                            raw_markdown: raw,
                            error: None,
                            created_at: created_at.clone(),
                        });
                        if let Ok(mut live_sess) = self.get_design_session(design_id) {
                            if let Some(cid) = outcome.conversation_id {
                                live_sess.participant_conversations.insert(rev.id.clone(), cid);
                            }
                            if let Some(r) = live_sess.rounds.iter_mut().find(|r| r.round == round_num) {
                                r.reviews = reviews.clone();
                            }
                            live_sess.updated_at = created_at;
                            self.persist_and_broadcast_design(&live_sess, "design.updated");
                        }
                    }
                    Err(err_msg) => {
                        reviews.push(DesignReviewEntry {
                            round: round_num,
                            reviewer_id: rev.id.clone(),
                            reviewer_name: rev.name.clone(),
                            provider_id: rev.provider_id.clone(),
                            model: rev.model.clone(),
                            verdict: DesignVerdict::Revise,
                            pros: String::new(),
                            cons: format!("评审在连续重试后仍失败：{err_msg}"),
                            alternative_proposal: String::new(),
                            raw_markdown: String::new(),
                            error: Some(err_msg),
                            created_at,
                        });
                        // Hard failure protection after all retries are exhausted
                        break;
                    }
                }
            }
            if *abort_rx.borrow() {
                return;
            }

            // Reload latest session to preserve any human interjections sent during review
            let mut session = match self.get_design_session(design_id) {
                Ok(s) => s,
                Err(_) => return,
            };
            let expected_reviewers = session.participants.len().saturating_sub(1);
            let failed_reviewers: Vec<String> = reviews
                .iter()
                .filter_map(|r| {
                    r.error
                        .as_ref()
                        .map(|e| format!("{} ({}): {}", r.reviewer_name, r.model, e))
                })
                .collect();
            let now_done = chrono::Utc::now().to_rfc3339();

            // Hard Failure Protection: if ANY reviewer failed, HALT immediately instead of continuing!
            if !failed_reviewers.is_empty() || reviews.len() < expected_reviewers {
                let err_summary = if failed_reviewers.is_empty() {
                    format!(
                        "期望 {} 位评审员返回结果，实际仅收到 {} 位",
                        expected_reviewers,
                        reviews.len()
                    )
                } else {
                    failed_reviewers.join("；")
                };
                if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                    r.reviews = reviews;
                    r.unanimous_approved = false;
                    r.status = DesignRoundStatus::Failed;
                    r.error = Some(err_summary.clone());
                    r.finished_at = Some(now_done.clone());
                }
                session.status = DesignSessionStatus::Failed;
                session.active_ticket_holder_id = None;
                session.status_message = Some(format!(
                    "第 {} 轮评审失败（已触发失败保护自动停机，不会继续往下跑）：{}",
                    round_num, err_summary
                ));
                session.updated_at = now_done;
                self.persist_and_broadcast_design(&session, "design.updated");
                return;
            }

            let unanimous = is_round_unanimously_approved(&reviews, expected_reviewers);

            if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                r.reviews = reviews;
                r.unanimous_approved = unanimous;
                r.status = DesignRoundStatus::Completed;
                r.finished_at = Some(now_done.clone());
            }

            if unanimous {
                let final_path =
                    save_final_design_markdown(&self.config.data_root, &session, &draft_markdown)
                        .ok();
                session.final_design_markdown = Some(draft_markdown);
                session.final_design_path = final_path;
                session.status = DesignSessionStatus::Approved;
                session.active_ticket_holder_id = None;
                session.status_message = Some(format!(
                    "全部 {} 位成员已在第 {} 轮一致审批通过！最终设计案已生成。",
                    session.participants.len(),
                    round_num
                ));
                session.updated_at = now_done;
                self.persist_and_broadcast_design(&session, "design.approved");
                return;
            }

            // Not unanimous yet -> pass baton to next participant
            let next_round = round_num + 1;
            session.current_round = next_round;
            if next_round > session.round_budget {
                session.status = DesignSessionStatus::PausedForHuman;
                session.active_ticket_holder_id = None;
                session.status_message = Some(format!(
                    "已完成 {} 轮讨论，尚未全票通过；可补充人类意见并续跑更多轮次，或直接定稿。",
                    round_num
                ));
                session.updated_at = now_done;
                self.persist_and_broadcast_design(&session, "design.updated");
                return;
            } else {
                let next_author_idx =
                    select_round_author_index(next_round, session.participants.len());
                let next_author = &session.participants[next_author_idx];
                session.status_message = Some(format!(
                    "第 {} 轮未全票通过，主笔权移交至 {} ({})，准备第 {} 轮…",
                    round_num, next_author.name, next_author.model, next_round
                ));
                session.updated_at = now_done;
                self.persist_and_broadcast_design(&session, "design.updated");
            }
        }
    }

    /// Executes a participant turn with automatic exponential-backoff retries (up to 10 attempts)
    /// for transient network/SSE/empty-response errors, honoring immediate user cancellation.
    #[allow(clippy::too_many_arguments)]
    async fn execute_design_participant_turn_with_retry(
        self: &Arc<Self>,
        design_id: &str,
        session: &DesignSession,
        participant: &DesignParticipant,
        system_prompt: &str,
        user_prompt: &str,
        is_reviewer: bool,
        round: u32,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<TurnExecutionOutcome, String> {
        let mut last_err = String::new();
        for attempt in 1..=DESIGN_MAX_RETRY_ATTEMPTS {
            if *abort_rx.borrow() {
                return Err("已由用户手动取消".to_string());
            }
            match self
                .execute_design_participant_turn(
                    session,
                    participant,
                    system_prompt,
                    user_prompt,
                    is_reviewer,
                    round,
                    abort_rx,
                )
                .await
            {
                Ok(outcome) if !outcome.text.trim().is_empty() => return Ok(outcome),
                Ok(_) => {
                    last_err = format!("{} ({}) 返回了空内容", participant.name, participant.model);
                }
                Err(err) => {
                    last_err = err;
                }
            }

            if *abort_rx.borrow() || is_non_retryable_design_error(&last_err) {
                return Err(last_err);
            }
            let effective_max = max_retry_attempts_for_design_error(&last_err);
            if attempt >= effective_max {
                return Err(format!(
                    "连续 {} 次重试后仍失败：{}",
                    effective_max, last_err
                ));
            }

            let wait_secs = design_retry_backoff_secs(attempt);
            if let Ok(mut live) = self.get_design_session(design_id) {
                live.status_message = Some(format!(
                    "第 {} 轮：{} ({}) 出现错误，{}s 后自动进行第 {}/{} 次退避重试… 原因：{}",
                    round,
                    participant.name,
                    participant.model,
                    wait_secs,
                    attempt + 1,
                    effective_max,
                    last_err
                ));
                live.updated_at = chrono::Utc::now().to_rfc3339();
                self.persist_and_broadcast_design(&live, "design.updated");
            }

            tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        return Err("已由用户手动取消".to_string());
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(wait_secs)) => {}
            }
        }
        Err(last_err)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_design_participant_turn(
        self: &Arc<Self>,
        session: &DesignSession,
        participant: &DesignParticipant,
        system_prompt: &str,
        user_prompt: &str,
        is_reviewer: bool,
        round: u32,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<TurnExecutionOutcome, String> {
        let started = Instant::now();
        let role_str = if is_reviewer { "reviewer" } else { "author" }.to_string();
        let endpoint = self
            .resolve_live_endpoint_for_provider_model(
                &participant.provider_id,
                &participant.model,
                participant.effort.as_deref(),
            )
            .await?;

        if endpoint.base_url == "fake://design" {
            let text = fake_design_response(participant, is_reviewer, round);
            let now = chrono::Utc::now().to_rfc3339();
            let trace = DesignTurnTrace {
                design_id: session.design_id.clone(),
                round,
                participant_id: participant.id.clone(),
                participant_name: participant.name.clone(),
                role: role_str,
                provider_id: participant.provider_id.clone(),
                model: participant.model.clone(),
                conversation_id: None,
                resumed_conversation: false,
                latency_ms: started.elapsed().as_millis() as u64,
                input_tokens: Some(120),
                output_tokens: Some(80),
                cached_input_tokens: Some(0),
                steps: vec![
                    DesignTraceStep {
                        kind: "prompt".into(),
                        title: "本轮输入上下文".into(),
                        content: user_prompt.to_string(),
                        tool_name: None,
                        duration_ms: None,
                        created_at: now.clone(),
                    },
                    DesignTraceStep {
                        kind: "output".into(),
                        title: "最终输出".into(),
                        content: text.clone(),
                        tool_name: None,
                        duration_ms: None,
                        created_at: now.clone(),
                    },
                ],
                updated_at: now,
            };
            return Ok(TurnExecutionOutcome {
                text,
                conversation_id: None,
                trace,
            });
        }

        let ws_root = session
            .workspace_cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        if endpoint.base_url.starts_with("agy://") {
            let existing_cid = session
                .participant_conversations
                .get(&participant.id)
                .cloned();
            if let Some(cid) = existing_cid.as_deref() {
                // Native AGY conversation reuse: send incremental turn prompt on the SAME conversation_id!
                let inc_prompt = format!(
                    "【第 {round} 轮增量更新 · 角色：{}】\n\n{user_prompt}",
                    if is_reviewer { "评审" } else { "主笔" }
                );
                match self
                    .execute_design_agy_readonly(
                        session,
                        participant,
                        &role_str,
                        round,
                        &endpoint,
                        &ws_root,
                        &inc_prompt,
                        Some(cid),
                        abort_rx,
                    )
                    .await
                {
                    Ok(outcome) => return Ok(outcome),
                    Err(e) if *abort_rx.borrow() => return Err(e),
                    Err(_) => {
                        // Transparent one-shot fallback to fresh AGY conversation if resume failed
                    }
                }
            }
            let full_payload = format!("{system_prompt}\n\n---\n\n{user_prompt}\n");
            return self
                .execute_design_agy_readonly(
                    session,
                    participant,
                    &role_str,
                    round,
                    &endpoint,
                    &ws_root,
                    &full_payload,
                    None,
                    abort_rx,
                )
                .await;
        }

        // Standard HTTP provider (Responses / CodexResponses / Anthropic) with bounded read-only tool loop
        let tools = design_readonly_tools();
        let sandbox = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            network: false,
            allow_env_keys: Vec::new(),
            extra_allowed_paths: Vec::new(),
            safety_guard: self.get_safety_guard(),
        };
        let mut messages = vec![
            ModelMessage {
                role: MessageRole::System,
                content: system_prompt.to_string(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: user_prompt.to_string(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        ];
        let mut trace_steps: Vec<DesignTraceStep> = vec![DesignTraceStep {
            kind: "prompt".into(),
            title: "本轮输入上下文".into(),
            content: user_prompt.to_string(),
            tool_name: None,
            duration_ms: None,
            created_at: chrono::Utc::now().to_rfc3339(),
        }];
        let mut total_in: u64 = 0;
        let mut total_out: u64 = 0;
        let mut total_cached: u64 = 0;
        let mut saw_usage = false;

        let build_http_trace = |steps: &[DesignTraceStep],
                                saw_u: bool,
                                t_in: u64,
                                t_out: u64,
                                t_cached: u64|
         -> DesignTurnTrace {
            DesignTurnTrace {
                design_id: session.design_id.clone(),
                round,
                participant_id: participant.id.clone(),
                participant_name: participant.name.clone(),
                role: role_str.clone(),
                provider_id: participant.provider_id.clone(),
                model: participant.model.clone(),
                conversation_id: None,
                resumed_conversation: false,
                latency_ms: started.elapsed().as_millis() as u64,
                input_tokens: saw_u.then_some(t_in),
                output_tokens: saw_u.then_some(t_out),
                cached_input_tokens: saw_u.then_some(t_cached),
                steps: steps.to_vec(),
                updated_at: chrono::Utc::now().to_rfc3339(),
            }
        };
        // Persist initial trace immediately so clicking the live avatar shows input context right away
        self.persist_and_broadcast_design_trace(&build_http_trace(
            &trace_steps,
            false,
            0,
            0,
            0,
        ));

        for step in 0..DESIGN_MAX_TOOL_STEPS {
            if *abort_rx.borrow() {
                return Err("已取消".to_string());
            }
            let req = ModelRequest {
                endpoint: endpoint.clone(),
                messages: messages.clone(),
                tools: if step + 1 == DESIGN_MAX_TOOL_STEPS {
                    Vec::new()
                } else {
                    tools.clone()
                },
                stream: true,
                cache_key: Some(format!("{}:{}", session.design_id, participant.id)),
                session_id: Some(format!("{}:{}", session.design_id, participant.id)),
            };

            let mut acc_text = String::new();
            let mut acc_reasoning = String::new();
            let mut completed_text: Option<String> = None;
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut err_out: Option<String> = None;

            invoke_model_codec(&self.client, &req, |ev| match ev {
                ModelEvent::ReasoningDelta { delta } => acc_reasoning.push_str(&delta),
                ModelEvent::TextDelta { delta } => acc_text.push_str(&delta),
                ModelEvent::ToolCall { call } => {
                    if !tool_calls.iter().any(|c| c.call_id == call.call_id) {
                        tool_calls.push(call);
                    }
                }
                ModelEvent::Completed {
                    text,
                    tool_calls: tc,
                    usage,
                } => {
                    if !text.trim().is_empty() {
                        completed_text = Some(text);
                    }
                    if let Some(u) = usage {
                        saw_usage = true;
                        total_in = total_in.saturating_add(u.input_tokens.unwrap_or(0));
                        total_out = total_out.saturating_add(u.output_tokens.unwrap_or(0));
                        total_cached =
                            total_cached.saturating_add(u.cached_input_tokens.unwrap_or(0));
                    }
                    for c in tc {
                        if !tool_calls.iter().any(|existing| existing.call_id == c.call_id) {
                            tool_calls.push(c);
                        }
                    }
                }
                ModelEvent::Error { message, .. } => {
                    err_out = Some(message);
                }
                ModelEvent::FirstToken => {}
            })
            .await;

            if !acc_reasoning.trim().is_empty() {
                trace_steps.push(DesignTraceStep {
                    kind: "reasoning".into(),
                    title: format!("思考过程（第 {} 步）", step + 1),
                    content: acc_reasoning.trim().to_string(),
                    tool_name: None,
                    duration_ms: None,
                    created_at: chrono::Utc::now().to_rfc3339(),
                });
                self.persist_and_broadcast_design_trace(&build_http_trace(
                    &trace_steps,
                    saw_usage,
                    total_in,
                    total_out,
                    total_cached,
                ));
            }

            if let Some(err) = err_out {
                trace_steps.push(DesignTraceStep {
                    kind: "error".into(),
                    title: "模型调用出错".into(),
                    content: err.clone(),
                    tool_name: None,
                    duration_ms: None,
                    created_at: chrono::Utc::now().to_rfc3339(),
                });
                let trace = DesignTurnTrace {
                    design_id: session.design_id.clone(),
                    round,
                    participant_id: participant.id.clone(),
                    participant_name: participant.name.clone(),
                    role: role_str,
                    provider_id: participant.provider_id.clone(),
                    model: participant.model.clone(),
                    conversation_id: None,
                    resumed_conversation: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    input_tokens: saw_usage.then_some(total_in),
                    output_tokens: saw_usage.then_some(total_out),
                    cached_input_tokens: saw_usage.then_some(total_cached),
                    steps: trace_steps,
                    updated_at: chrono::Utc::now().to_rfc3339(),
                };
                save_design_turn_trace(&self.config.data_root, &trace);
                return Err(err);
            }

            let final_text = completed_text.unwrap_or(acc_text);
            if tool_calls.is_empty() {
                let now = chrono::Utc::now().to_rfc3339();
                trace_steps.push(DesignTraceStep {
                    kind: "output".into(),
                    title: "最终输出".into(),
                    content: final_text.clone(),
                    tool_name: None,
                    duration_ms: None,
                    created_at: now.clone(),
                });
                let trace = DesignTurnTrace {
                    design_id: session.design_id.clone(),
                    round,
                    participant_id: participant.id.clone(),
                    participant_name: participant.name.clone(),
                    role: role_str,
                    provider_id: participant.provider_id.clone(),
                    model: participant.model.clone(),
                    conversation_id: None,
                    resumed_conversation: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    input_tokens: saw_usage.then_some(total_in),
                    output_tokens: saw_usage.then_some(total_out),
                    cached_input_tokens: saw_usage.then_some(total_cached),
                    steps: trace_steps,
                    updated_at: now,
                };
                return Ok(TurnExecutionOutcome {
                    text: final_text,
                    conversation_id: None,
                    trace,
                });
            }

            messages.push(ModelMessage {
                role: MessageRole::Assistant,
                content: final_text,
                images: Vec::new(),
                tool_calls: tool_calls.clone(),
                tool_call_id: None,
            });

            let tool_ctx = ToolContext {
                task_id: &session.design_id,
                agent_key: Some(&participant.id),
                workspace_root: &ws_root,
                logs_root: None,
                sandbox: &sandbox,
            };
            for call in tool_calls {
                let t0 = Instant::now();
                let args_str = serde_json::to_string_pretty(&call.arguments).unwrap_or_default();
                trace_steps.push(DesignTraceStep {
                    kind: "tool_call".into(),
                    title: format!("调用只读工具：{}", call.name),
                    content: args_str,
                    tool_name: Some(call.name.clone()),
                    duration_ms: None,
                    created_at: chrono::Utc::now().to_rfc3339(),
                });
                self.persist_and_broadcast_design_trace(&build_http_trace(
                    &trace_steps,
                    saw_usage,
                    total_in,
                    total_out,
                    total_cached,
                ));
                let res = if is_pure_readonly_tool(&call.name) {
                    run_tool_operator_with_cancel(&tool_ctx, &call, Some(abort_rx.clone()), None)
                        .await
                } else {
                    ha_types::ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok: false,
                        output: "Design 模式仅开放只读代码工具，禁止写入或执行变更命令。".to_string(),
                        semantic: None,
                    }
                };
                let preview: String = res.output.chars().take(4000).collect();
                trace_steps.push(DesignTraceStep {
                    kind: "tool_result".into(),
                    title: format!(
                        "工具返回：{} ({})",
                        call.name,
                        if res.ok { "ok" } else { "err" }
                    ),
                    content: preview,
                    tool_name: Some(call.name.clone()),
                    duration_ms: Some(t0.elapsed().as_millis() as u64),
                    created_at: chrono::Utc::now().to_rfc3339(),
                });
                self.persist_and_broadcast_design_trace(&build_http_trace(
                    &trace_steps,
                    saw_usage,
                    total_in,
                    total_out,
                    total_cached,
                ));
                messages.push(ModelMessage {
                    role: MessageRole::Tool,
                    content: res.output,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(res.call_id),
                });
            }
        }

        Err("达到只读工具调用上限但未输出最终正文".to_string())
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_design_agy_readonly(
        &self,
        session: &DesignSession,
        participant: &DesignParticipant,
        role_str: &str,
        round: u32,
        endpoint: &ha_types::ModelEndpointConfig,
        ws_root: &Path,
        payload: &str,
        resume_conversation_id: Option<&str>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<TurnExecutionOutcome, String> {
        let started = Instant::now();
        let bin = agy_backend::resolve_agy_binary()?;
        let line = json!({
            "event": "user",
            "message": { "role": "user", "content": payload }
        })
        .to_string();
        let stdin_stdio = agy_backend::create_stdin_stdio_for_line(&line)?;

        let mut cmd = Command::new(&bin);
        cmd.current_dir(ws_root)
            .args(agy_backend::build_agy_turn_args(
                &endpoint.model,
                endpoint.reasoning_effort.as_deref(),
                true,
                false,
                "humanagent",
                resume_conversation_id,
            ))
            .stdin(stdin_stdio)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 agy CLI 失败: {e}"))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "agy stdout unavailable".to_string())?;
        let stderr_pipe = child.stderr.take();
        let stderr_handle = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(mut se) = stderr_pipe {
                let _ = se.read_to_string(&mut buf).await;
            }
            buf
        });

        let mut lines = BufReader::new(stdout).lines();
        let mut final_text = String::new();
        let mut streamed_text = String::new();
        let mut result_err: Option<String> = None;
        let mut observed_cid: Option<String> = resume_conversation_id.map(ToString::to_string);
        let mut trace_steps: Vec<DesignTraceStep> = vec![DesignTraceStep {
            kind: "prompt".into(),
            title: if resume_conversation_id.is_some() {
                "增量输入（复用 AGY 原生会话）".into()
            } else {
                "本轮输入上下文".into()
            },
            content: payload.to_string(),
            tool_name: None,
            duration_ms: None,
            created_at: chrono::Utc::now().to_rfc3339(),
        }];
        let mut usage_in: Option<u64> = None;
        let mut usage_out: Option<u64> = None;
        let mut usage_cached: Option<u64> = None;

        let build_agy_trace = |steps: &[DesignTraceStep],
                               cid: Option<String>,
                               u_in: Option<u64>,
                               u_out: Option<u64>,
                               u_cached: Option<u64>|
         -> DesignTurnTrace {
            DesignTurnTrace {
                design_id: session.design_id.clone(),
                round,
                participant_id: participant.id.clone(),
                participant_name: participant.name.clone(),
                role: role_str.to_string(),
                provider_id: participant.provider_id.clone(),
                model: participant.model.clone(),
                conversation_id: cid,
                resumed_conversation: resume_conversation_id.is_some(),
                latency_ms: started.elapsed().as_millis() as u64,
                input_tokens: u_in,
                output_tokens: u_out,
                cached_input_tokens: u_cached,
                steps: steps.to_vec(),
                updated_at: chrono::Utc::now().to_rfc3339(),
            }
        };
        // Persist initial AGY trace immediately so clicking the live avatar shows real-time progress
        self.persist_and_broadcast_design_trace(&build_agy_trace(
            &trace_steps,
            observed_cid.clone(),
            None,
            None,
            None,
        ));

        loop {
            tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        let _ = child.kill().await;
                        return Err("已由用户手动取消".to_string());
                    }
                }
                line_res = lines.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                                let ev = v
                                    .get("event")
                                    .or_else(|| v.get("type"))
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("");
                                match ev {
                                    "init" => {
                                        if let Some(cid) = v
                                            .get("init")
                                            .and_then(|o| o.get("conversation_id"))
                                            .and_then(|s| s.as_str())
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                        {
                                            observed_cid = Some(cid.to_string());
                                        }
                                    }
                                    "step_update" => {
                                        if let Some(su) = v.get("step_update") {
                                            if let Some(tool_ev) = agy_backend::extract_agy_tool_step_event(su) {
                                                if matches!(tool_ev.state, agy_backend::AgyToolStepState::Done | agy_backend::AgyToolStepState::Error) {
                                                    let params_str = serde_json::to_string_pretty(&tool_ev.parameters).unwrap_or_default();
                                                    let content = if let Some(err) = tool_ev.error_message {
                                                        format!("{params_str}\n\n错误：{err}")
                                                    } else {
                                                        params_str
                                                    };
                                                    trace_steps.push(DesignTraceStep {
                                                        kind: "tool_call".into(),
                                                        title: format!("AGY 工具：{}", tool_ev.tool_name),
                                                        content,
                                                        tool_name: Some(tool_ev.tool_name),
                                                        duration_ms: Some(tool_ev.duration_ms),
                                                        created_at: chrono::Utc::now().to_rfc3339(),
                                                    });
                                                    self.persist_and_broadcast_design_trace(&build_agy_trace(
                                                        &trace_steps,
                                                        observed_cid.clone(),
                                                        usage_in,
                                                        usage_out,
                                                        usage_cached,
                                                    ));
                                                }
                                            } else if su.get("step_type").and_then(|x| x.as_str()) == Some("thought") {
                                                if let Some(thought) = su.get("thought").or_else(|| su.get("text")).and_then(|x| x.as_str()) {
                                                    if !thought.trim().is_empty() {
                                                        trace_steps.push(DesignTraceStep {
                                                            kind: "reasoning".into(),
                                                            title: "AGY 思考步骤".into(),
                                                            content: thought.trim().to_string(),
                                                            tool_name: None,
                                                            duration_ms: None,
                                                            created_at: chrono::Utc::now().to_rfc3339(),
                                                        });
                                                        self.persist_and_broadcast_design_trace(&build_agy_trace(
                                                            &trace_steps,
                                                            observed_cid.clone(),
                                                            usage_in,
                                                            usage_out,
                                                            usage_cached,
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    "result" => {
                                        if let Some(res) = v.get("result") {
                                            if let Some(cid) = res
                                                .get("conversation_id")
                                                .and_then(|s| s.as_str())
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                            {
                                                observed_cid = Some(cid.to_string());
                                            }
                                            if let Some(u) = res.get("usage") {
                                                let uncached = u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                                                let cached = u.get("cache_read_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                                                let out_t = u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                                                usage_in = Some(uncached.saturating_add(cached));
                                                usage_cached = Some(cached);
                                                usage_out = Some(out_t);
                                            }
                                            let st = res
                                                .get("status")
                                                .and_then(|s| s.as_str())
                                                .unwrap_or("");
                                            if !st.is_empty() && !st.eq_ignore_ascii_case("SUCCESS") {
                                                let msg = res
                                                    .get("error")
                                                    .or_else(|| res.get("message"))
                                                    .and_then(|s| s.as_str())
                                                    .unwrap_or(st);
                                                result_err = Some(format!("AGY 返回状态 {st}: {msg}"));
                                            } else if let Some(t) = res
                                                .get("response")
                                                .or_else(|| res.get("text"))
                                                .and_then(|x| x.as_str())
                                            {
                                                if !t.trim().is_empty() {
                                                    final_text = t.to_string();
                                                }
                                            }
                                        } else if let Some(t) = v
                                            .get("response")
                                            .or_else(|| v.get("text"))
                                            .and_then(|x| x.as_str())
                                        {
                                            if !t.trim().is_empty() {
                                                final_text = t.to_string();
                                            }
                                        }
                                    }
                                    "error" => {
                                        let msg = v
                                            .get("message")
                                            .or_else(|| v.get("error"))
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("unknown AGY error");
                                        result_err = Some(format!("AGY error: {msg}"));
                                    }
                                    _ => {
                                        if let Some(delta) = v
                                            .get("delta")
                                            .or_else(|| v.get("text"))
                                            .and_then(|x| x.as_str())
                                        {
                                            streamed_text.push_str(delta);
                                        }
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => return Err(format!("读取 agy 输出失败: {e}")),
                    }
                }
            }
        }

        let status = child
            .wait()
            .await
            .map_err(|e| format!("等待 agy 结束失败: {e}"))?;
        let stderr_text = stderr_handle.await.unwrap_or_default();
        if let Some(err) = result_err {
            trace_steps.push(DesignTraceStep {
                kind: "error".into(),
                title: "AGY 执行错误".into(),
                content: err.clone(),
                tool_name: None,
                duration_ms: None,
                created_at: chrono::Utc::now().to_rfc3339(),
            });
            let trace = DesignTurnTrace {
                design_id: session.design_id.clone(),
                round,
                participant_id: participant.id.clone(),
                participant_name: participant.name.clone(),
                role: role_str.to_string(),
                provider_id: participant.provider_id.clone(),
                model: participant.model.clone(),
                conversation_id: observed_cid,
                resumed_conversation: resume_conversation_id.is_some(),
                latency_ms: started.elapsed().as_millis() as u64,
                input_tokens: usage_in,
                output_tokens: usage_out,
                cached_input_tokens: usage_cached,
                steps: trace_steps,
                updated_at: chrono::Utc::now().to_rfc3339(),
            };
            save_design_turn_trace(&self.config.data_root, &trace);
            return Err(err);
        }
        let out = if !final_text.trim().is_empty() {
            final_text
        } else {
            streamed_text
        };
        if !status.success() && out.trim().is_empty() {
            let detail = stderr_text.trim();
            if detail.is_empty() {
                return Err(format!("agy 退出异常: {}", status));
            } else {
                let preview: String = detail.chars().take(400).collect();
                return Err(format!("agy 退出异常 ({}): {}", status, preview));
            }
        }
        let now = chrono::Utc::now().to_rfc3339();
        trace_steps.push(DesignTraceStep {
            kind: "output".into(),
            title: "最终输出".into(),
            content: out.clone(),
            tool_name: None,
            duration_ms: None,
            created_at: now.clone(),
        });
        let trace = DesignTurnTrace {
            design_id: session.design_id.clone(),
            round,
            participant_id: participant.id.clone(),
            participant_name: participant.name.clone(),
            role: role_str.to_string(),
            provider_id: participant.provider_id.clone(),
            model: participant.model.clone(),
            conversation_id: observed_cid.clone(),
            resumed_conversation: resume_conversation_id.is_some(),
            latency_ms: started.elapsed().as_millis() as u64,
            input_tokens: usage_in,
            output_tokens: usage_out,
            cached_input_tokens: usage_cached,
            steps: trace_steps,
            updated_at: now,
        };
        Ok(TurnExecutionOutcome {
            text: out,
            conversation_id: observed_cid,
            trace,
        })
    }
}

fn fake_design_response(participant: &DesignParticipant, is_reviewer: bool, round: u32) -> String {
    if !is_reviewer {
        format!(
            "# 设计方案 v{round}（主笔：{} / {}）\n\n\
             ## 架构与模块边界\n- 采用骨架 + 算子 + 配置分层。\n\n\
             ## 实施步骤\n- 第 {round} 轮已整合所有评审反馈。",
            participant.name, participant.model
        )
    } else if round < 2 {
        format!(
            "## 正面意见\n结构清晰。\n\n\
             ## 反面意见与风险\n第 {round} 轮缺少容错与重试策略。\n\n\
             ## 我的设计建议\n建议由下一位主笔补充边界校验与回退方案。\n\n\
             ## 审批结论\nVERDICT: REVISE"
        )
    } else {
        format!(
            "## 正面意见\n第 {round} 轮方案已完整覆盖所有边界。\n\n\
             ## 反面意见与风险\n无阻塞性风险。\n\n\
             ## 我的设计建议\n可直接定稿交付。\n\n\
             ## 审批结论\nVERDICT: APPROVE"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn make_fake_runtime() -> (Arc<KernelRuntime>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ha-design-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        (rt, dir)
    }

    fn three_participants() -> Vec<DesignParticipant> {
        vec![
            DesignParticipant {
                id: "a".into(),
                name: "成员 A".into(),
                provider_id: "fake".into(),
                model: "model-a".into(),
                effort: None,
            },
            DesignParticipant {
                id: "b".into(),
                name: "成员 B".into(),
                provider_id: "fake".into(),
                model: "model-b".into(),
                effort: None,
            },
            DesignParticipant {
                id: "c".into(),
                name: "成员 C".into(),
                provider_id: "fake".into(),
                model: "model-c".into(),
                effort: None,
            },
        ]
    }

    #[tokio::test]
    async fn design_session_rotates_author_and_converges_on_unanimous_approval() {
        let (rt, _dir) = make_fake_runtime();
        let created = rt
            .create_design_session(DesignCreateInput {
                project_id: "demo".into(),
                title: Some("协同设计测试".into()),
                goal: "设计一个多模型群聊系统".into(),
                participants: three_participants(),
                round_budget: Some(4),
                auto_start: Some(true),
            })
            .unwrap();

        // Wait for fake loop to finish (round 1 revise -> round 2 approve by all)
        let mut final_sess = created.clone();
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            final_sess = rt.get_design_session(&created.design_id).unwrap();
            if final_sess.status != DesignSessionStatus::Running {
                break;
            }
        }

        assert_eq!(final_sess.status, DesignSessionStatus::Approved);
        assert_eq!(final_sess.rounds.len(), 2);
        // Round 1 authored by A, reviewed by B & C (Revise)
        assert_eq!(final_sess.rounds[0].author_id, "a");
        assert_eq!(final_sess.rounds[0].reviews.len(), 2);
        assert!(!final_sess.rounds[0].unanimous_approved);
        // Round 2 baton passed to B, reviewed by A & C (All Approve)
        assert_eq!(final_sess.rounds[1].author_id, "b");
        assert_eq!(final_sess.rounds[1].reviews.len(), 2);
        assert!(final_sess.rounds[1].unanimous_approved);
        assert!(final_sess.final_design_markdown.is_some());
        assert!(final_sess.final_design_path.is_some());
    }

    #[tokio::test]
    async fn design_session_pauses_at_budget_and_continues_to_approval() {
        let (rt, _dir) = make_fake_runtime();
        let created = rt
            .create_design_session(DesignCreateInput {
                project_id: "demo".into(),
                title: Some("预算暂停测试".into()),
                goal: "测试到达轮次上限暂停".into(),
                participants: three_participants(),
                round_budget: Some(1),
                auto_start: Some(true),
            })
            .unwrap();

        let mut paused = created.clone();
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            paused = rt.get_design_session(&created.design_id).unwrap();
            if paused.status != DesignSessionStatus::Running {
                break;
            }
        }
        assert_eq!(paused.status, DesignSessionStatus::PausedForHuman);
        assert_eq!(paused.rounds.len(), 1);

        // Continue with +2 rounds and human guidance -> round 2 converges!
        rt.continue_design_session(&created.design_id, Some(2), Some("请补充容错设计"))
            .unwrap();
        let mut approved = paused;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            approved = rt.get_design_session(&created.design_id).unwrap();
            if approved.status != DesignSessionStatus::Running {
                break;
            }
        }
        assert_eq!(approved.status, DesignSessionStatus::Approved);
        assert_eq!(approved.human_messages.len(), 1);
        assert_eq!(approved.rounds.len(), 2);
    }

    #[tokio::test]
    async fn design_session_preserves_saved_draft_on_failed_reviewer_retry() {
        assert_eq!(design_retry_backoff_secs(1), 2);
        assert_eq!(design_retry_backoff_secs(2), 4);
        assert_eq!(design_retry_backoff_secs(5), 30);
        assert_eq!(max_retry_attempts_for_design_error("Responses HTTP 404"), 3);
        assert_eq!(max_retry_attempts_for_design_error("HTTP 401 Unauthorized"), 3);
        assert_eq!(
            max_retry_attempts_for_design_error("Responses SSE stream read error: error decoding response body"),
            10
        );
        assert!(is_non_retryable_design_error("未找到 Provider 'foo'"));
        assert!(!is_non_retryable_design_error(
            "Responses SSE stream read error: error decoding response body"
        ));

        let (rt, _dir) = make_fake_runtime();
        let mut created = rt
            .create_design_session(DesignCreateInput {
                project_id: "demo".into(),
                title: Some("断点续跑测试".into()),
                goal: "验证保留已生成的 v1 草稿".into(),
                participants: three_participants(),
                round_budget: Some(3),
                auto_start: Some(false),
            })
            .unwrap();

        // Simulate Round 1 where Author A already succeeded, Reviewer B failed transiently
        created.status = DesignSessionStatus::Failed;
        created.rounds.push(DesignRound {
            round: 1,
            author_id: "a".into(),
            author_name: "成员 A".into(),
            author_provider_id: "fake".into(),
            author_model: "model-a".into(),
            draft_markdown: "PRESERVED-DRAFT-V1".into(),
            reviews: vec![DesignReviewEntry {
                round: 1,
                reviewer_id: "b".into(),
                reviewer_name: "成员 B".into(),
                provider_id: "fake".into(),
                model: "model-b".into(),
                verdict: DesignVerdict::Revise,
                pros: String::new(),
                cons: "transient err".into(),
                alternative_proposal: String::new(),
                raw_markdown: String::new(),
                error: Some("SSE decode error".into()),
                created_at: chrono::Utc::now().to_rfc3339(),
            }],
            unanimous_approved: false,
            status: DesignRoundStatus::Failed,
            error: Some("SSE decode error".into()),
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: Some(chrono::Utc::now().to_rfc3339()),
        });
        save_design_session_to_disk(&rt.config.data_root, &created).unwrap();

        rt.continue_design_session(&created.design_id, None, None)
            .unwrap();
        let mut final_sess = created.clone();
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            final_sess = rt.get_design_session(&created.design_id).unwrap();
            if final_sess.status != DesignSessionStatus::Running {
                break;
            }
        }
        assert_eq!(final_sess.status, DesignSessionStatus::Approved);
        assert_eq!(final_sess.rounds[0].draft_markdown, "PRESERVED-DRAFT-V1");
        assert_eq!(final_sess.rounds[0].reviews.len(), 2);
        assert!(final_sess.rounds[0].reviews.iter().all(|r| r.error.is_none()));
    }
}
