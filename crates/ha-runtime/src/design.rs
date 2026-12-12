//! Multi-Model Collaborative Design Mode runtime orchestration and single-owner storage.
//! Reuses the main KernelRuntime `run_task -> run_live_turn -> finalize_turn` engine
//! (Task + Journal + Checkpoint + Usage + AGY native `--conversation` reuse) instead of
//! duplicating a separate inference loop.
//! Maintains one living shared Markdown document (`~/.humanagent/designs/<design_id>/design.md`),
//! per-round unified diffs (`revisions/v{k}.diff`), and a human-readable countersignature changelog.

use super::*;
use ha_operators::design_op::{
    build_author_prompts, build_human_readable_changelog, build_reviewer_prompts,
    is_round_unanimously_approved, normalize_round_budget, parse_design_review_output,
    select_round_author_index, validate_and_normalize_participants,
};
use ha_operators::tool_ops::build_line_diff;
use ha_types::{
    DesignCreateInput, DesignHumanMessage, DesignParticipant, DesignReviewEntry, DesignRound,
    DesignRoundStatus, DesignSession, DesignSessionStatus, DesignVerdict,
};
use std::path::{Path, PathBuf};

fn designs_dir(data_root: &Path) -> PathBuf {
    data_root.join("designs")
}

fn designs_seeds_dir(data_root: &Path) -> PathBuf {
    designs_dir(data_root).join("seeds")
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

fn design_workspace_dir(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(clean))
}

fn design_shared_doc_path(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    Ok(design_workspace_dir(data_root, design_id)?.join("design.md"))
}

fn design_revision_diff_path(
    data_root: &Path,
    design_id: &str,
    round: u32,
) -> Result<PathBuf, KernelError> {
    Ok(design_workspace_dir(data_root, design_id)?
        .join("revisions")
        .join(format!("v{round}.diff")))
}

fn design_final_doc_path(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(format!("{clean}-final.md")))
}

fn design_changelog_path(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    Ok(design_workspace_dir(data_root, design_id)?.join("changelog.md"))
}

fn save_design_session_to_disk(data_root: &Path, session: &DesignSession) -> Result<(), KernelError> {
    let path = design_session_path(data_root, &session.design_id)?;
    let body = serde_json::to_string_pretty(session)
        .map_err(|e| KernelError::Invalid(format!("serialize design session: {e}")))?;
    write_file_atomic(&path, &body).map_err(|e| KernelError::Invalid(format!("write design: {e}")))
}

fn save_final_design_deliverable(
    data_root: &Path,
    session: &DesignSession,
    final_body: &str,
) -> Result<String, KernelError> {
    let changelog = build_human_readable_changelog(session);
    if let Ok(cl_path) = design_changelog_path(data_root, &session.design_id) {
        let _ = write_file_atomic(&cl_path, &changelog);
    }
    let path = design_final_doc_path(data_root, &session.design_id)?;
    let mut doc = String::new();
    doc.push_str(&changelog);
    doc.push_str("\n---\n\n");
    doc.push_str(final_body.trim());
    doc.push('\n');
    write_file_atomic(&path, &doc)
        .map_err(|e| KernelError::Invalid(format!("write final design doc: {e}")))?;
    Ok(path.display().to_string())
}

#[derive(Debug, Default)]
struct DesignTurnFoldAcc {
    current_turn_text: String,
    last_non_empty_turn_text: String,
    last_turn_summary: String,
    last_closed_summary: String,
    last_error: Option<String>,
}

struct DesignJournalReducerRow {
    kind: &'static str,
    apply: fn(&mut DesignTurnFoldAcc, &ha_types::JournalEntry),
}

fn reduce_design_tool_boundary(acc: &mut DesignTurnFoldAcc, _e: &ha_types::JournalEntry) {
    if !acc.current_turn_text.trim().is_empty() {
        acc.last_non_empty_turn_text = acc.current_turn_text.clone();
    }
    acc.current_turn_text.clear();
}

fn reduce_design_model_text(acc: &mut DesignTurnFoldAcc, e: &ha_types::JournalEntry) {
    if let Some(t) = e.data.get("text").and_then(|v| v.as_str()) {
        acc.current_turn_text.push_str(t);
    }
}

fn reduce_design_turn_end(acc: &mut DesignTurnFoldAcc, e: &ha_types::JournalEntry) {
    if let Some(s) = e.data.get("summary").and_then(|v| v.as_str()) {
        if !s.trim().is_empty() {
            acc.last_turn_summary = s.to_string();
        }
    }
}

fn reduce_design_task_closed(acc: &mut DesignTurnFoldAcc, e: &ha_types::JournalEntry) {
    if let Some(s) = e.data.get("summary").and_then(|v| v.as_str()) {
        if !s.trim().is_empty() {
            acc.last_closed_summary = s.to_string();
        }
    }
}

fn reduce_design_checkpoint(acc: &mut DesignTurnFoldAcc, e: &ha_types::JournalEntry) {
    if let Some(s) = e
        .data
        .get("compressed")
        .and_then(|c| c.get("result"))
        .and_then(|v| v.as_str())
    {
        if !s.trim().is_empty() && acc.last_closed_summary.is_empty() {
            acc.last_closed_summary = s.to_string();
        }
    }
}

fn reduce_design_task_error(acc: &mut DesignTurnFoldAcc, e: &ha_types::JournalEntry) {
    if let Some(m) = e
        .data
        .get("message")
        .or_else(|| e.data.get("reason"))
        .and_then(|v| v.as_str())
    {
        if !m.trim().is_empty() {
            acc.last_error = Some(m.to_string());
        }
    }
}

// @table:protocols module=design object=DesignTurnOutput
static DESIGN_TURN_JOURNAL_REDUCER_TABLE: &[DesignJournalReducerRow] = &[
    DesignJournalReducerRow { kind: "tool.call", apply: reduce_design_tool_boundary },
    DesignJournalReducerRow { kind: "tool.result", apply: reduce_design_tool_boundary },
    DesignJournalReducerRow { kind: "model.text", apply: reduce_design_model_text },
    DesignJournalReducerRow { kind: "tool.turn_end", apply: reduce_design_turn_end },
    DesignJournalReducerRow { kind: "task.closed", apply: reduce_design_task_closed },
    DesignJournalReducerRow { kind: "checkpoint", apply: reduce_design_checkpoint },
    DesignJournalReducerRow { kind: "task.error", apply: reduce_design_task_error },
    DesignJournalReducerRow { kind: "task.failed", apply: reduce_design_task_error },
];

fn fold_design_turn_journal(entries: &[ha_types::JournalEntry]) -> (String, Option<String>) {
    let mut acc = DesignTurnFoldAcc::default();
    for e in entries {
        if let Some(row) = DESIGN_TURN_JOURNAL_REDUCER_TABLE
            .iter()
            .find(|r| r.kind == e.kind.as_str())
        {
            (row.apply)(&mut acc, e);
        }
    }
    if !acc.current_turn_text.trim().is_empty() {
        acc.last_non_empty_turn_text = acc.current_turn_text;
    }
    let combined_out = if !acc.last_non_empty_turn_text.trim().is_empty() {
        acc.last_non_empty_turn_text
    } else if !acc.last_closed_summary.trim().is_empty() {
        acc.last_closed_summary
    } else {
        acc.last_turn_summary
    };
    (combined_out, acc.last_error)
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
                "activeTaskId": session.active_task_id,
                "updatedAt": session.updated_at,
            }),
        );
    }

    /// Single FSM-gated state-transition + persist + SSE broadcast exit for `DesignSession`.
    fn apply_design_session_transition(
        &self,
        session: &mut DesignSession,
        op: ha_operators::fsm::DesignOp,
        has_draft: bool,
        status_message: String,
        event_type: &str,
    ) -> Result<(), KernelError> {
        let next_status = ha_operators::fsm::evaluate_design_transition(session.status, op, has_draft)
            .map_err(KernelError::Invalid)?;
        session.status = next_status;
        session.active_ticket_holder_id = None;
        session.active_task_id = None;
        session.status_message = Some(status_message);
        session.updated_at = chrono::Utc::now().to_rfc3339();
        self.persist_and_broadcast_design(session, event_type);
        Ok(())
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
        let doc_path = design_shared_doc_path(&self.config.data_root, &design_id)?;
        if let Some(parent) = doc_path.parent() {
            let _ = std::fs::create_dir_all(parent.join("revisions"));
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let seed_docs: Vec<String> = input
            .seed_docs
            .into_iter()
            .map(|s| {
                let t = s.trim();
                if let Some(rest) = t.strip_prefix("~/") {
                    if !home.is_empty() {
                        return format!("{home}/{rest}");
                    }
                }
                t.to_string()
            })
            .filter(|s| !s.is_empty())
            .collect();

        let auto_start = input.auto_start.unwrap_or(false);
        let initial_status = if auto_start {
            DesignSessionStatus::Running
        } else {
            DesignSessionStatus::Ready
        };
        let initial_msg = if auto_start {
            Some("正在启动第 1 轮设计方案生成…".to_string())
        } else {
            Some("设计群聊已创建（待启动）。全员将共用同一份 design.md 按补丁演进，确认后点击「开始第 1 轮」。".to_string())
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
            active_task_id: None,
            doc_path: Some(doc_path.display().to_string()),
            seed_docs,
            status_message: initial_msg,
            rounds: Vec::new(),
            human_messages: Vec::new(),
            final_design_markdown: None,
            final_design_path: None,
            delivered_ticket_id: None,
            delivered_bug_id: None,
            delivered_bug_kind: None,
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

    pub fn design_available_operations(
        session: &DesignSession,
    ) -> Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::DesignOp>> {
        let has_draft = session.final_design_markdown.is_some()
            || session
                .doc_path
                .as_deref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map_or(false, |s| !s.trim().is_empty())
            || session
                .rounds
                .iter()
                .any(|r| !r.draft_markdown.trim().is_empty());
        ha_operators::fsm::enabled_design_operations(session.status, has_draft)
    }

    pub fn delete_design_session(&self, design_id: &str) -> Result<(), KernelError> {
        if let Ok(sess) = self.get_design_session(design_id) {
            if ha_operators::fsm::evaluate_design_transition(
                sess.status,
                ha_operators::fsm::DesignOp::Delete,
                false,
            )
            .is_err()
            {
                let _ = self.stop_design_session(design_id);
            }
        }
        let active_tid = self
            .get_design_session(design_id)
            .ok()
            .and_then(|s| s.active_task_id);
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                let _ = tx.send(true);
            }
            if let Some(tid) = active_tid {
                if let Some(tx) = st.abort_txs.remove(&tid) {
                    let _ = tx.send(true);
                }
            }
        }
        let path = design_session_path(&self.config.data_root, design_id)?;
        let _ = std::fs::remove_file(&path);
        if let Ok(doc_path) = design_final_doc_path(&self.config.data_root, design_id) {
            let _ = std::fs::remove_file(&doc_path);
        }
        if let Ok(ws_dir) = design_workspace_dir(&self.config.data_root, design_id) {
            let _ = std::fs::remove_dir_all(&ws_dir);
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
                    let holder = format!("design:{}:{}", session.design_id, p.id);
                    agy_backend::clear_agy_session(
                        &self.config.data_root,
                        agy_backend::AgySessionScope::Agent(&holder),
                    );
                }
            }
        }
        session.participants = normalized;
        session.updated_at = chrono::Utc::now().to_rfc3339();
        session.status_message = Some(
            "成员与模型配置已更新，下次继续讨论将立即按新模型推进。".to_string(),
        );
        self.persist_and_broadcast_design(&session, "design.updated");
        Ok(session)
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
            if session.round_budget < session.current_round {
                session.round_budget = session.current_round;
            }
        } else {
            let add = normalize_round_budget(extra_rounds);
            session.round_budget = completed_count.saturating_add(add);
        }
        let was_approved = session.status == DesignSessionStatus::Approved;
        let design_op = match session.status {
            DesignSessionStatus::Ready => ha_operators::fsm::DesignOp::Start,
            DesignSessionStatus::Approved => ha_operators::fsm::DesignOp::Revise,
            _ => ha_operators::fsm::DesignOp::Resume,
        };
        let status_msg = if was_approved {
            format!(
                "已基于用户新反馈重新开启第 {} 轮评审（定稿后若已关联 Feature/Bug 将自动同步更新）…",
                session.current_round
            )
        } else {
            format!("已启动，正在进入第 {} 轮设计…", session.current_round)
        };
        self.apply_design_session_transition(&mut session, design_op, was_approved, status_msg, "design.updated")?;
        self.spawn_design_loop(session.design_id.clone());
        Ok(session)
    }

    pub fn stop_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        let active_tid = session.active_task_id.take();
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                let _ = tx.send(true);
            }
            if let Some(tid) = active_tid {
                if let Some(tx) = st.abort_txs.remove(&tid) {
                    let _ = tx.send(true);
                }
            }
        }
        let _ = self.apply_design_session_transition(
            &mut session,
            ha_operators::fsm::DesignOp::Stop,
            false,
            "已由用户手动停止，当前无任何 Agent 在推理。".to_string(),
            "design.updated",
        );
        Ok(session)
    }

    pub fn finalize_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        let _ = self.stop_design_session(design_id);
        let mut session = self.get_design_session(design_id)?;
        let shared_doc_body = session
            .doc_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .filter(|s| !s.trim().is_empty());
        let latest_draft = shared_doc_body
            .or_else(|| {
                session
                    .rounds
                    .iter()
                    .rev()
                    .find(|r| !r.draft_markdown.trim().is_empty())
                    .map(|r| r.draft_markdown.clone())
            })
            .ok_or_else(|| KernelError::Invalid("当前尚无已生成的设计方案草稿，无法定稿。".to_string()))?;

        let final_path =
            save_final_design_deliverable(&self.config.data_root, &session, &latest_draft)?;
        session.final_design_markdown = Some(latest_draft);
        session.final_design_path = Some(final_path);
        if session.status != DesignSessionStatus::Approved {
            session.status = ha_operators::fsm::evaluate_design_transition(
                session.status,
                ha_operators::fsm::DesignOp::Approve,
                true,
            )
            .map_err(KernelError::Invalid)?;
        }
        session.active_ticket_holder_id = None;
        session.active_task_id = None;
        session.status_message = Some("已人工确认定稿并生成会签变更单与最终设计文档。".to_string());
        session.updated_at = chrono::Utc::now().to_rfc3339();
        self.persist_and_broadcast_design(&session, "design.approved");
        if session.delivered_bug_id.is_some() {
            let sync_kind = session
                .delivered_bug_kind
                .clone()
                .unwrap_or_else(|| "feature".to_string());
            let _ = self.deliver_design_to_bug(&session.design_id, &sync_kind, None);
            if let Ok(refreshed) = self.get_design_session(&session.design_id) {
                return Ok(refreshed);
            }
        }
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
                    .doc_path
                    .as_deref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .filter(|s| !s.trim().is_empty())
            })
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
            let saved = save_final_design_deliverable(&self.config.data_root, &session, &final_md)?;
            session.final_design_path = Some(saved);
        }
        let doc_path = session.final_design_path.clone().unwrap_or_default();
        let ticket_title = format!("[Design 交付] {}", session.title);
        let excerpt: String = final_md.chars().take(1800).collect();
        let ticket_desc = format!(
            "来自多模型协同设计会话 `{}`（共 {} 轮，{} 位模型成员）。\n\
             最终会签设计文档与变更单路径：{}\n\n\
             ## 原始目标\n{}\n\n\
             ## 最终设计案摘要\n{}",
            session.design_id,
            session.rounds.len(),
            session.participants.len(),
            doc_path,
            session.goal,
            excerpt
        );
        let target_explicit = ha_types::default_explicit_agent_for_project(&session.project_id);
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

    /// Converts a finalized (or draft-ready) Design session into a canonical Bug or Feature
    /// Requirement inside `bugs.jsonl`, citing the standalone design `.md` file so the Bug
    /// ledger's auto-dispatch pipeline can immediately schedule execution with the document.
    pub fn deliver_design_to_bug(
        &self,
        design_id: &str,
        kind_raw: &str,
        severity: Option<&str>,
    ) -> Result<Value, KernelError> {
        let kind_norm = kind_raw.trim().to_ascii_lowercase();
        let (kind, kind_label) = match kind_norm.as_str() {
            "bug" => (ha_types::BugKind::Bug, "bug"),
            "feature" => (ha_types::BugKind::Feature, "feature"),
            other => {
                return Err(KernelError::Invalid(format!(
                    "不支持的转化类型 `{other}`：仅允许 `bug` 或 `feature`"
                )));
            }
        };

        let mut session = self.get_design_session(design_id)?;
        let final_md = session
            .final_design_markdown
            .clone()
            .or_else(|| {
                session
                    .doc_path
                    .as_deref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                session
                    .rounds
                    .iter()
                    .rev()
                    .find(|r| !r.draft_markdown.trim().is_empty())
                    .map(|r| r.draft_markdown.clone())
            })
            .ok_or_else(|| KernelError::Invalid("尚无设计方案内容可转化为 Bug / Feature 需求。".to_string()))?;

        let saved = save_final_design_deliverable(&self.config.data_root, &session, &final_md)?;
        session.final_design_path = Some(saved.clone());
        session.final_design_markdown = Some(final_md.clone());
        let doc_path = saved;
        let title_prefix = if kind_label == "bug" {
            "[Design Bug]"
        } else {
            "[Design Feature]"
        };
        let bug_title = if session.title.starts_with("[Design") {
            session.title.clone()
        } else {
            format!("{title_prefix} {}", session.title)
        };
        let excerpt: String = final_md.chars().take(1600).collect();
        let suffix = if final_md.chars().count() > 1600 {
            "\n\n（摘要已截断，完整设计方案请直接查阅上方独立文档文件。）"
        } else {
            ""
        };
        let bug_desc = format!(
            "来自多模型群聊会审 `{}`（共 {} 轮，{} 位模型成员）。\n\
             引用设计文档：{}\n\n\
             ## 原始目标\n{}\n\n\
             ## 最终方案摘要\n{}{}",
            session.design_id,
            session.rounds.len(),
            session.participants.len(),
            doc_path,
            session.goal,
            excerpt,
            suffix
        );
        if let Some(existing_bug_id) = session.delivered_bug_id.clone() {
            if self.get_bug(&existing_bug_id).is_some() {
                let version_note = format!(
                    "设计方案 `{}` 已修订至第 {} 轮新版本，关联文档已同步更新：{}",
                    session.design_id,
                    session.rounds.len(),
                    doc_path
                );
                let updated_bug = self.update_bug_spec(
                    &existing_bug_id,
                    Some(&bug_title),
                    Some(&bug_desc),
                    Some(&version_note),
                    Some(&doc_path),
                    "design-council",
                )?;
                let explicit_key = ha_types::default_explicit_agent_for_project(&session.project_id);
                let _ = self.send_agent_comm(
                    "design-council",
                    &explicit_key,
                    "关联设计方案已更新版本",
                    &format!(
                        "需求 {} 关联的设计方案 `{}` 已更新至第 {} 轮新版本，最新文档路径：{}。若已有在途开发任务，请按最新设计同步调整。",
                        existing_bug_id,
                        session.design_id,
                        session.rounds.len(),
                        doc_path
                    ),
                );
                session.updated_at = chrono::Utc::now().to_rfc3339();
                self.persist_and_broadcast_design(&session, "design.updated");
                return Ok(json!({
                    "ok": true,
                    "updated": true,
                    "design": session,
                    "bug": updated_bug,
                    "docPath": doc_path,
                }));
            }
        }
        let tags = vec![
            "design-deliverable".to_string(),
            kind_label.to_string(),
            session.design_id.clone(),
        ];
        let evidence = if doc_path.trim().is_empty() {
            Vec::new()
        } else {
            vec![doc_path.clone()]
        };
        let bug = self.create_bug(
            Some(&session.project_id),
            kind,
            &bug_title,
            &bug_desc,
            severity,
            Some("design-council"),
            tags,
            evidence,
            "design-council",
        )?;
        session.delivered_bug_id = Some(bug.bug_id.clone());
        session.delivered_bug_kind = Some(kind_label.to_string());
        session.updated_at = chrono::Utc::now().to_rfc3339();
        self.persist_and_broadcast_design(&session, "design.updated");
        Ok(json!({
            "ok": true,
            "updated": false,
            "design": session,
            "bug": bug,
            "docPath": doc_path,
        }))
    }

    /// Reads the standalone design deliverable markdown file (`final_design_path` or `doc_path`)
    /// for direct file download or viewer inspection.
    pub fn read_design_document(
        &self,
        design_id: &str,
    ) -> Result<(String, String, String), KernelError> {
        let session = self.get_design_session(design_id)?;
        let candidate = session
            .final_design_path
            .as_deref()
            .or(session.doc_path.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(p) = candidate {
            if let Ok(content) = std::fs::read_to_string(p) {
                let fname = Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| format!("{}-{n}", session.design_id))
                    .unwrap_or_else(|| format!("{}.md", session.design_id));
                return Ok((fname, p.to_string(), content));
            }
        }
        if let Some(md) = session.final_design_markdown.as_deref().filter(|s| !s.trim().is_empty()) {
            return Ok((format!("{}.md", session.design_id), String::new(), md.to_string()));
        }
        Err(KernelError::Invalid("当前设计会话尚无可读的独立方案文档。".to_string()))
    }

    pub(crate) fn recover_running_design_sessions(self: &Arc<Self>) {
        if self.is_restarting_freeze() {
            return;
        }
        let running_ids: Vec<String> = self
            .list_design_sessions(None)
            .into_iter()
            .filter(|s| {
                s.status == DesignSessionStatus::Running && !self.is_project_paused(&s.project_id)
            })
            .map(|s| s.design_id)
            .collect();
        for design_id in running_ids {
            self.spawn_design_loop(design_id);
        }
    }

    pub(crate) fn resume_running_design_sessions_for_project(
        self: &Arc<Self>,
        project_id: &str,
    ) -> Vec<String> {
        if self.is_restarting_freeze() || self.is_project_paused(project_id) {
            return Vec::new();
        }
        let running_ids: Vec<String> = self
            .list_design_sessions(Some(project_id))
            .into_iter()
            .filter(|s| s.status == DesignSessionStatus::Running)
            .map(|s| s.design_id)
            .collect();
        let mut resumed = Vec::new();
        for design_id in running_ids {
            let already_running = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .design_abort_txs
                .contains_key(&design_id);
            if !already_running {
                self.spawn_design_loop(design_id.clone());
                resumed.push(design_id);
            }
        }
        resumed
    }

    fn spawn_design_loop(self: &Arc<Self>, design_id: String) {
        if self.is_restarting_freeze() {
            return;
        }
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

    /// Runs ONE member turn (Author or Reviewer) via the MAIN KernelRuntime `run_task` engine!
    /// Returns `(task_id, output_text)` on success.
    #[allow(clippy::too_many_arguments)]
    async fn run_design_member_via_kernel_task(
        self: &Arc<Self>,
        session: &DesignSession,
        participant: &DesignParticipant,
        round: u32,
        is_author: bool,
        system_prompt: &str,
        user_prompt: &str,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<(String, String), String> {
        let doc_path = session
            .doc_path
            .clone()
            .unwrap_or_else(|| {
                design_shared_doc_path(&self.config.data_root, &session.design_id)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            });
        let design_dir = design_workspace_dir(&self.config.data_root, &session.design_id)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let seeds_dir = designs_seeds_dir(&self.config.data_root)
            .display()
            .to_string();

        let mut extra_paths = vec![design_dir, seeds_dir];
        for sd in &session.seed_docs {
            if let Some(parent) = Path::new(sd).parent() {
                let ps = parent.display().to_string();
                if !extra_paths.contains(&ps) {
                    extra_paths.push(ps);
                }
            }
        }

        let agent_key = format!("design:{}:{}", session.design_id, participant.id);
        let role_cn = if is_author { "主笔" } else { "评审" };
        let title = format!(
            "[Design R{}] {} · {}",
            round, role_cn, participant.name
        );
        let directive = format!("{system_prompt}\n\n---\n\n{user_prompt}");

        if self.config.provider_mode == "fake" {
            let fake_tid = format!(
                "design-task-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            );
            let out = if is_author {
                let body = format!(
                    "# 设计方案 v{round}（主笔：{} / {}）\n\n\
                     ## 1. 架构与模块边界\n- 采用骨架 + 算子 + 配置分层。\n\n\
                     ## 修订记录 (Revision Log)\n- v{round} ({}): 完成第 {round} 轮更新。\n",
                    participant.name, participant.model, participant.name
                );
                let _ = write_file_atomic(Path::new(&doc_path), &body);
                format!("已完成第 {round} 轮设计文档更新（v{round}）。")
            } else if round < 2 {
                "## 正面意见\n结构清晰。\n\n## 反面意见与风险\n第 1 轮缺少容错与重试策略。\n\n## 我的设计建议\n请在 design.md 第 5 节补充边界校验与回退方案。\n\n## 审批结论\nVERDICT: REVISE".to_string()
            } else {
                "## 正面意见\n本轮补丁已完整覆盖所有边界。\n\n## 反面意见与风险\n无阻塞性风险。\n\n## 我的设计建议\n可直接定稿交付。\n\n## 审批结论\nVERDICT: APPROVE".to_string()
            };
            return Ok((fake_tid, out));
        }

        let design_orch_key = format!("design:{}", session.design_id);
        let mut created = task_create_op(
            &self.store,
            TaskCreateInput {
                title,
                directive,
                agent_key: Some(agent_key.clone()),
                creator_id: Some(design_orch_key.clone()),
                manager_id: Some(design_orch_key),
                project_id: Some(session.project_id.clone()),
                task_category: Some(ha_types::TaskCategory::DesignMember),
                workspace_cwd: session.workspace_cwd.clone(),
                provider_id: Some(participant.provider_id.clone()),
                model_override: Some(participant.model.clone()),
                write_scope: if is_author && !doc_path.is_empty() {
                    vec![doc_path]
                } else {
                    Vec::new()
                },
                ..Default::default()
            },
        )
        .map_err(|e| format!("创建 Design 推理任务失败: {e}"))?;

        created.approved_extra_paths = extra_paths;
        let task_id = created.task_id.clone();
        self.write_state().tasks.insert(task_id.clone(), created);

        // Immediately record active_task_id on DesignSession so clicking the member opens standard Trace UI live!
        if let Ok(mut live) = self.get_design_session(&session.design_id) {
            live.active_task_id = Some(task_id.clone());
            if is_author {
                if let Some(r) = live.rounds.iter_mut().find(|r| r.round == round) {
                    r.author_task_id = Some(task_id.clone());
                }
            }
            live.updated_at = chrono::Utc::now().to_rfc3339();
            self.persist_and_broadcast_design(&live, "design.updated");
        }

        // Execute directly through the MAIN KernelRuntime `run_task` engine!
        let rt_run = Arc::clone(self);
        let tid_run = task_id.clone();
        let mut handle = tokio::spawn(async move {
            rt_run.run_task(&tid_run).await;
        });

        tokio::select! {
            _ = &mut handle => {}
            _ = abort_rx.changed() => {
                if *abort_rx.borrow() {
                    if let Some(tx) = self.write_state().abort_txs.remove(&task_id) {
                        let _ = tx.send(true);
                    }
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), handle).await;
                    return Err("已由用户手动取消".to_string());
                }
            }
        }

        if *abort_rx.borrow() {
            return Err("已由用户手动取消".to_string());
        }

        // Extract final assistant output and status from standard Journal + TaskSnapshot
        let snap = self
            .read_state()
            .tasks
            .get(&task_id)
            .cloned()
            .or_else(|| self.store.rebuild_task_snapshot(&task_id));

        let entries = self.store.replay(&self.store.journal_path(&task_id));
        let (combined_out, last_error) = fold_design_turn_journal(&entries);

        let failed = snap
            .as_ref()
            .map(|s| matches!(s.status, TaskStatus::Failed | TaskStatus::Stopped))
            .unwrap_or(false);

        if failed && combined_out.trim().is_empty() {
            return Err(last_error.unwrap_or_else(|| "推理任务执行失败".to_string()));
        }
        if let Some(err) = last_error {
            if failed {
                return Err(err);
            }
        }
        if combined_out.trim().is_empty() {
            return Err(format!("{} ({}) 返回了空内容", participant.name, participant.model));
        }

        Ok((task_id, combined_out))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_design_member_with_retry(
        self: &Arc<Self>,
        design_id: &str,
        session: &DesignSession,
        participant: &DesignParticipant,
        round: u32,
        is_author: bool,
        system_prompt: &str,
        user_prompt: &str,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<(String, String), String> {
        let mut last_err = String::new();
        for attempt in 1..=ha_operators::fsm::DESIGN_MAX_RETRY_ATTEMPTS {
            if *abort_rx.borrow() {
                return Err("已由用户手动取消".to_string());
            }
            match self
                .run_design_member_via_kernel_task(
                    session,
                    participant,
                    round,
                    is_author,
                    system_prompt,
                    user_prompt,
                    abort_rx,
                )
                .await
            {
                Ok(ok_res) => return Ok(ok_res),
                Err(err) => {
                    last_err = err;
                }
            }
            if *abort_rx.borrow() {
                return Err(last_err);
            }
            let err_kind = ha_operators::fsm::classify_error_kind("", &last_err);
            let (wait_secs, effective_max) = match ha_operators::fsm::evaluate_retry_policy(
                err_kind, attempt, false, true,
            ) {
                ha_operators::fsm::ErrorRetryDecision::Abort
                | ha_operators::fsm::ErrorRetryDecision::StopNoRetry => {
                    return Err(last_err);
                }
                ha_operators::fsm::ErrorRetryDecision::Exhausted { max_attempts } => {
                    return Err(format!("连续 {} 次重试后仍失败：{}", max_attempts, last_err));
                }
                ha_operators::fsm::ErrorRetryDecision::Retry {
                    delay_secs,
                    max_attempts,
                } => (delay_secs, max_attempts),
            };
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

    async fn run_design_session_loop(
        self: &Arc<Self>,
        design_id: &str,
        mut abort_rx: watch::Receiver<bool>,
    ) {
        loop {
            if *abort_rx.borrow() || self.is_restarting_freeze() {
                return;
            }
            let mut session = match self.get_design_session(design_id) {
                Ok(s) => s,
                Err(_) => return,
            };
            if session.status != DesignSessionStatus::Running
                || self.is_project_paused(&session.project_id)
            {
                return;
            }
            let round_num = session.current_round.max(1);
            if round_num > session.round_budget {
                let msg = format!(
                    "已完成 {} 轮讨论，尚未全票通过；可补充意见后继续讨论，或直接定稿。",
                    session.rounds.len()
                );
                let _ = self.apply_design_session_transition(
                    &mut session,
                    ha_operators::fsm::DesignOp::Pause,
                    false,
                    msg,
                    "design.updated",
                );
                return;
            }

            // Ensure shared doc path exists on session; for legacy sessions that predate
            // living design.md, materialize the latest completed round's draft_markdown once.
            let doc_path = match session.doc_path.clone() {
                Some(p) if !p.trim().is_empty() => PathBuf::from(p),
                _ => match design_shared_doc_path(&self.config.data_root, design_id) {
                    Ok(p) => {
                        session.doc_path = Some(p.display().to_string());
                        p
                    }
                    Err(_) => return,
                },
            };
            if !doc_path.is_file() {
                if let Some(legacy_draft) = session
                    .rounds
                    .iter()
                    .rev()
                    .find(|r| !r.draft_markdown.trim().is_empty())
                    .map(|r| r.draft_markdown.clone())
                {
                    if let Some(parent) = doc_path.parent() {
                        let _ = std::fs::create_dir_all(parent.join("revisions"));
                    }
                    let _ = write_file_atomic(&doc_path, &legacy_draft);
                }
            }

            let author_idx = select_round_author_index(round_num, session.participants.len());
            let author = session.participants[author_idx].clone();
            let now = chrono::Utc::now().to_rfc3339();

            // Checkpoint-preserving resume: preserve already-finished author output and succeeded reviews
            let existing_round = session
                .rounds
                .iter()
                .find(|r| r.round == round_num)
                .cloned();
            let has_preserved_author = existing_round
                .as_ref()
                .map(|r| {
                    !r.draft_markdown.trim().is_empty()
                        || r.revision_summary
                            .as_deref()
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false)
                })
                .unwrap_or(false);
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

            let (round_summary, diff_path_opt, diff_preview_opt) = if has_preserved_author {
                let er = existing_round.unwrap();
                if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                    if let Ok(next_rs) = ha_operators::fsm::evaluate_design_round_transition(
                        r.status,
                        ha_operators::fsm::DesignRoundOp::BeginReview,
                    ) {
                        r.status = next_rs;
                    }
                    r.error = None;
                    r.reviews = preserved_reviews.clone();
                }
                session.updated_at = now.clone();
                self.persist_and_broadcast_design(&session, "design.updated");
                (
                    er.revision_summary.unwrap_or(er.draft_markdown),
                    er.diff_path,
                    er.diff_preview,
                )
            } else {
                let doc_before = std::fs::read_to_string(&doc_path).unwrap_or_default();

                session.rounds.retain(|r| r.round != round_num);
                session.rounds.push(DesignRound {
                    round: round_num,
                    author_id: author.id.clone(),
                    author_name: author.name.clone(),
                    author_provider_id: author.provider_id.clone(),
                    author_model: author.model.clone(),
                    author_task_id: None,
                    draft_markdown: String::new(),
                    revision_summary: None,
                    diff_path: None,
                    diff_preview: None,
                    diff_added: 0,
                    diff_removed: 0,
                    reviews: Vec::new(),
                    unanimous_approved: false,
                    status: DesignRoundStatus::Authoring,
                    error: None,
                    started_at: now.clone(),
                    finished_at: None,
                });
                session.active_ticket_holder_id = Some(author.id.clone());
                session.status_message = Some(format!(
                    "第 {} 轮：构建权已交由主笔 {} ({}) 编辑共享文档 design.md（其余成员静默等待）…",
                    round_num, author.name, author.model
                ));
                session.updated_at = now;
                self.persist_and_broadcast_design(&session, "design.updated");

                let (sys_prompt, user_prompt) = build_author_prompts(&session, round_num, &author);
                let author_res = self
                    .run_design_member_with_retry(
                        design_id,
                        &session,
                        &author,
                        round_num,
                        true,
                        &sys_prompt,
                        &user_prompt,
                        &mut abort_rx,
                    )
                    .await;

                if *abort_rx.borrow() {
                    return;
                }

                let mut sess_after_author = match self.get_design_session(design_id) {
                    Ok(s) => s,
                    Err(_) => return,
                };
                match author_res {
                    Ok((author_tid, author_reply)) => {
                        let mut doc_after = std::fs::read_to_string(&doc_path).unwrap_or_default();
                        // Fail-safe: if Round 1 author output the spec directly in text without calling write_file,
                        // persist it into the shared `design.md` so reviewers always have a real shared file!
                        if doc_after.trim().is_empty() && !author_reply.trim().is_empty() {
                            let _ = write_file_atomic(&doc_path, author_reply.trim());
                            doc_after = author_reply.trim().to_string();
                        }

                        let fc = build_line_diff("design.md", &doc_before, &doc_after);
                        let diff_text = fc.diff.clone().unwrap_or_default();
                        let diff_path_str = if !diff_text.trim().is_empty() {
                            design_revision_diff_path(&self.config.data_root, design_id, round_num)
                                .ok()
                                .and_then(|p| {
                                    write_file_atomic(&p, &diff_text)
                                        .ok()
                                        .map(|_| p.display().to_string())
                                })
                        } else {
                            None
                        };
                        let diff_preview = if diff_text.trim().is_empty() {
                            None
                        } else {
                            Some(diff_text.chars().take(6000).collect::<String>())
                        };

                        if let Some(r) = sess_after_author
                            .rounds
                            .iter_mut()
                            .find(|r| r.round == round_num)
                        {
                            r.author_task_id = Some(author_tid);
                            r.revision_summary = Some(author_reply.trim().to_string());
                            r.draft_markdown = author_reply.trim().to_string();
                            r.diff_path = diff_path_str.clone();
                            r.diff_preview = diff_preview.clone();
                            r.diff_added = fc.added;
                            r.diff_removed = fc.removed;
                            if let Ok(next_rs) = ha_operators::fsm::evaluate_design_round_transition(
                                r.status,
                                ha_operators::fsm::DesignRoundOp::BeginReview,
                            ) {
                                r.status = next_rs;
                            }
                            r.error = None;
                        }
                        sess_after_author.active_task_id = None;
                        sess_after_author.updated_at = chrono::Utc::now().to_rfc3339();
                        self.persist_and_broadcast_design(&sess_after_author, "design.updated");
                        (author_reply.trim().to_string(), diff_path_str, diff_preview)
                    }
                    Err(err_msg) => {
                        if let Some(r) = sess_after_author
                            .rounds
                            .iter_mut()
                            .find(|r| r.round == round_num)
                        {
                            if let Ok(next_rs) = ha_operators::fsm::evaluate_design_round_transition(
                                r.status,
                                ha_operators::fsm::DesignRoundOp::Fail,
                            ) {
                                r.status = next_rs;
                            }
                            r.error = Some(err_msg.clone());
                            r.finished_at = Some(chrono::Utc::now().to_rfc3339());
                        }
                        let _ = self.apply_design_session_transition(
                            &mut sess_after_author,
                            ha_operators::fsm::DesignOp::Fail,
                            false,
                            format!(
                                "第 {} 轮主笔在连续重试后仍失败（已自动停机）：{}",
                                round_num, err_msg
                            ),
                            "design.updated",
                        );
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

            // Step 2: Strict Single-Inference-Token Sequential Review via main Kernel `run_task`
            let mut reviews: Vec<DesignReviewEntry> = preserved_reviews;
            for (rev_idx, rev) in reviewers.iter().enumerate() {
                if reviews
                    .iter()
                    .any(|existing| existing.reviewer_id == rev.id && existing.error.is_none())
                {
                    continue;
                }
                if *abort_rx.borrow() {
                    return;
                }
                let mut sess_before = match self.get_design_session(design_id) {
                    Ok(s) => s,
                    Err(_) => return,
                };
                if sess_before.status != DesignSessionStatus::Running {
                    return;
                }
                sess_before.active_ticket_holder_id = Some(rev.id.clone());
                sess_before.status_message = Some(format!(
                    "第 {} 轮：推理权已交由 {} ({}) 审阅共享文档与本轮 Diff（{}/{}，其余成员静默等待）…",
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
                    &round_summary,
                    diff_path_opt.as_deref(),
                    diff_preview_opt.as_deref(),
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
                    .run_design_member_with_retry(
                        design_id,
                        &sess_before,
                        rev,
                        round_num,
                        false,
                        &r_sys,
                        &r_usr,
                        &mut abort_rx,
                    )
                    .await;

                if *abort_rx.borrow() {
                    return;
                }

                let created_at = chrono::Utc::now().to_rfc3339();
                match res {
                    Ok((rev_tid, raw)) => {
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
                            task_id: Some(rev_tid),
                            created_at: created_at.clone(),
                        });
                        if let Ok(mut live_sess) = self.get_design_session(design_id) {
                            live_sess.active_task_id = None;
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
                            task_id: None,
                            created_at,
                        });
                        break;
                    }
                }
            }

            if *abort_rx.borrow() {
                return;
            }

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
                    if let Ok(next_rs) = ha_operators::fsm::evaluate_design_round_transition(
                        r.status,
                        ha_operators::fsm::DesignRoundOp::Fail,
                    ) {
                        r.status = next_rs;
                    }
                    r.error = Some(err_summary.clone());
                    r.finished_at = Some(now_done.clone());
                }
                let _ = self.apply_design_session_transition(
                    &mut session,
                    ha_operators::fsm::DesignOp::Fail,
                    false,
                    format!("第 {} 轮评审失败（已自动停机）：{}", round_num, err_summary),
                    "design.updated",
                );
                return;
            }

            let unanimous = is_round_unanimously_approved(&reviews, expected_reviewers);
            if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                r.reviews = reviews;
                r.unanimous_approved = unanimous;
                if let Ok(next_rs) = ha_operators::fsm::evaluate_design_round_transition(
                    r.status,
                    ha_operators::fsm::DesignRoundOp::Complete,
                ) {
                    r.status = next_rs;
                }
                r.finished_at = Some(now_done.clone());
            }

            if unanimous {
                let final_doc_body = std::fs::read_to_string(&doc_path)
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(round_summary);
                let final_path =
                    save_final_design_deliverable(&self.config.data_root, &session, &final_doc_body)
                        .ok();
                session.final_design_markdown = Some(final_doc_body);
                session.final_design_path = final_path;
                let msg = format!(
                    "全部 {} 位成员已在第 {} 轮全票会签通过！已生成最终共享文档与人类可读变更单。",
                    session.participants.len(),
                    round_num
                );
                let _ = self.apply_design_session_transition(
                    &mut session,
                    ha_operators::fsm::DesignOp::Approve,
                    true,
                    msg,
                    "design.approved",
                );
                if session.delivered_bug_id.is_some() {
                    let sync_kind = session
                        .delivered_bug_kind
                        .clone()
                        .unwrap_or_else(|| "feature".to_string());
                    let _ = self.deliver_design_to_bug(&session.design_id, &sync_kind, None);
                }
                return;
            }

            let next_round = round_num + 1;
            session.current_round = next_round;
            session.active_task_id = None;
            if next_round > session.round_budget {
                let _ = self.apply_design_session_transition(
                    &mut session,
                    ha_operators::fsm::DesignOp::Pause,
                    true,
                    format!(
                        "已完成 {} 轮讨论，尚未全票通过；可换模型或补充人类意见后继续讨论，或直接定稿。",
                        round_num
                    ),
                    "design.updated",
                );
                return;
            } else {
                let next_author_idx =
                    select_round_author_index(next_round, session.participants.len());
                let next_author = &session.participants[next_author_idx];
                session.status_message = Some(format!(
                    "第 {} 轮未全票通过，构建权移交至 {} ({})，准备第 {} 轮补丁修订…",
                    round_num, next_author.name, next_author.model, next_round
                ));
                session.updated_at = now_done;
                self.persist_and_broadcast_design(&session, "design.updated");
            }
        }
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
    async fn design_session_rotates_author_patches_shared_doc_and_generates_changelog() {
        let (rt, dir) = make_fake_runtime();
        let ws = rt.create_workspace("Demo", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let created = rt
            .create_design_session(DesignCreateInput {
                project_id: proj_id,
                title: Some("协同设计测试".into()),
                goal: "设计一个多模型群聊系统".into(),
                participants: three_participants(),
                round_budget: Some(4),
                auto_start: Some(true),
                seed_docs: Vec::new(),
            })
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
        assert_eq!(final_sess.rounds.len(), 2);
        assert_eq!(final_sess.rounds[0].author_id, "a");
        assert_eq!(final_sess.rounds[1].author_id, "b");
        assert!(final_sess.rounds[1].unanimous_approved);
        assert!(final_sess.doc_path.is_some());
        assert!(Path::new(final_sess.doc_path.as_deref().unwrap()).is_file());
        assert!(final_sess.rounds[1].diff_path.is_some());
        assert!(final_sess.final_design_path.is_some());
        let final_doc = std::fs::read_to_string(final_sess.final_design_path.as_ref().unwrap()).unwrap();
        assert!(final_doc.contains("会签定稿变更单"));

        // Verify one-click conversion into Bug/Feature cites standalone doc and rejects invalid kind
        let bad = rt.deliver_design_to_bug(&created.design_id, "invalid_kind", None);
        assert!(bad.is_err(), "invalid conversion kind must fail explicitly");
        let delivered = rt
            .deliver_design_to_bug(&created.design_id, "feature", Some("P1"))
            .expect("deliver design to feature requirement");
        assert_eq!(delivered["ok"], true);
        let bug_id = delivered["bug"]["bugId"].as_str().unwrap().to_string();
        assert_eq!(delivered["bug"]["kind"], "feature");
        assert!(delivered["bug"]["description"]
            .as_str()
            .unwrap()
            .contains(final_sess.final_design_path.as_deref().unwrap()));
        let refreshed = rt.get_design_session(&created.design_id).unwrap();
        assert_eq!(refreshed.delivered_bug_id.as_deref(), Some(bug_id.as_str()));
        assert_eq!(refreshed.delivered_bug_kind.as_deref(), Some("feature"));

        let (fname, abs_path, content) = rt.read_design_document(&created.design_id).unwrap();
        assert!(fname.ends_with(".md"));
        assert!(!abs_path.is_empty());
        assert!(content.contains("会签定稿变更单"));

        // Re-open Approved design with new user feedback, re-approve, and verify the linked
        // Feature is updated in-place (same bugId, no duplicate Feature, updated round count).
        let reopened = rt
            .continue_design_session(&created.design_id, Some(3), Some("请补充异常回滚细节"))
            .expect("continue approved design with new user feedback");
        assert_eq!(reopened.status, DesignSessionStatus::Running);
        assert_eq!(reopened.delivered_bug_id.as_deref(), Some(bug_id.as_str()));

        let mut revised_sess = reopened.clone();
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            revised_sess = rt.get_design_session(&created.design_id).unwrap();
            if revised_sess.status != DesignSessionStatus::Running {
                break;
            }
        }
        assert_eq!(revised_sess.status, DesignSessionStatus::Approved);
        assert!(revised_sess.rounds.len() >= 3);
        assert_eq!(revised_sess.delivered_bug_id.as_deref(), Some(bug_id.as_str()));

        let all_features = rt.list_bugs(None, Some(ha_types::BugKind::Feature), true);
        assert_eq!(
            all_features.len(),
            1,
            "re-approving a linked design must update the existing Feature in-place, never duplicate"
        );
        assert_eq!(all_features[0].bug_id, bug_id);
        assert!(
            all_features[0].description.contains("共 3 轮"),
            "updated Feature description should reflect revised round count, got: {}",
            all_features[0].description
        );
        assert!(
            all_features[0]
                .evidence
                .iter()
                .any(|e| e.contains("已修订至第 3 轮新版本")),
            "updated Feature evidence should record new revision version"
        );

        let manual_sync = rt
            .deliver_design_to_bug(&created.design_id, "feature", None)
            .expect("manual re-sync updates same feature");
        assert_eq!(manual_sync["updated"], true);
        assert_eq!(manual_sync["bug"]["bugId"], bug_id);
    }

    #[tokio::test]
    async fn design_session_pauses_at_budget_and_continues_to_approval() {
        assert_eq!(
            ha_operators::fsm::evaluate_retry_policy(
                ha_operators::fsm::classify_error_kind("", "Responses HTTP 404"),
                1,
                false,
                true,
            ),
            ha_operators::fsm::ErrorRetryDecision::Retry {
                delay_secs: 2,
                max_attempts: 3,
            }
        );
        assert_eq!(
            ha_operators::fsm::evaluate_retry_policy(
                ha_operators::fsm::classify_error_kind("", "Responses SSE stream read error"),
                1,
                false,
                true,
            ),
            ha_operators::fsm::ErrorRetryDecision::Retry {
                delay_secs: 2,
                max_attempts: 10,
            }
        );

        let (rt, dir) = make_fake_runtime();
        let ws = rt.create_workspace("Demo", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let created = rt
            .create_design_session(DesignCreateInput {
                project_id: proj_id,
                title: Some("预算暂停测试".into()),
                goal: "测试到达轮次上限暂停".into(),
                participants: three_participants(),
                round_budget: Some(1),
                auto_start: Some(true),
                seed_docs: Vec::new(),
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
    async fn design_panelist_turn_end_self_closes_without_human_approval() {
        let (rt, _dir) = make_fake_runtime();
        let holder = "design:design-test-01:agent-2";
        let created = task_create_op(
            &rt.store,
            TaskCreateInput {
                title: "[Design R1] 评审 · 评审官 B".into(),
                directive: "只读评审设计文档".into(),
                agent_key: Some(holder.into()),
                manager_id: Some("design:design-test-01".into()),
                project_id: Some("demo".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let tid = created.task_id.clone();
        rt.write_state().tasks.insert(tid.clone(), created.clone());

        let mut args = std::collections::BTreeMap::new();
        args.insert("outcome".into(), serde_json::json!("succeeded"));
        args.insert("summary".into(), serde_json::json!("VERDICT: APPROVE"));
        let call = ha_types::ToolCall {
            call_id: "tc-turn-end".into(),
            name: "turn.end".into(),
            arguments: args,
        };
        let res = rt
            .handle_kernel_tool(&tid, &created, holder, &call, &[])
            .await
            .expect("turn.end handled");
        assert!(
            res.ok,
            "design panelist turn.end must NOT be rejected by execution-authority guard: {}",
            res.output
        );
        let after = rt.get_task(&tid).unwrap();
        assert_eq!(after.snapshot.stage, Some(ha_types::TaskStage::Closed));
        assert_eq!(after.snapshot.status, ha_types::TaskStatus::Succeeded);
        assert!(after.snapshot.pending_approval.is_none());

        // Isolation law: Explicit Agent task list for project "demo" must NEVER leak `design:` tasks
        let explicit_tasks = rt.list_tasks_for_agent(Some("demo:explicit"));
        assert!(
            !explicit_tasks.iter().any(|t| t.snapshot.task_id == tid),
            "design task {tid} must not leak into demo:explicit task list"
        );
    }
}
