//! Multi-Model Collaborative Design Mode runtime orchestration and single-owner storage.
//! Reuses the main KernelRuntime `run_task -> run_live_turn -> finalize_turn` engine
//! (Task + Journal + Checkpoint + Usage + AGY native `--conversation` reuse) instead of
//! duplicating a separate inference loop.
//! Maintains one living shared Markdown document (`~/.humanagent/designs/<design_id>/design.md`),
//! per-round unified diffs (`revisions/v{k}.diff`), and a human-readable countersignature changelog.

use std::sync::Arc;
use super::*;
use ha_operators::design_op::{
    build_author_prompts, build_reviewer_prompts, normalize_round_budget,
    parse_design_review_output, validate_and_normalize_participants,
};
use ha_operators::subjects::s8_design_lifecycle::{
    adjudicate_design_member_turn_output, compose_final_design_deliverable_markdown,
    plan_design_continue, s8_design_deliverable_plan, s8_design_round_settlement,
    AdmittedDesignRoundOutcome, DesignBugDeliverableAction, DesignDeliverableContext,
    DesignDeliverableMode, DesignDeliverablePlanRequest, DesignRoundSettlementContext,
    DesignRoundSettlementRequest,
};
use pipeline_runtime::ontology::CompositeChip;
use ha_operators::task_ops::task_create_op;
use ha_operators::tool_ops::build_line_diff;
use ha_store::{write_file_atomic, TypedStateTable};
use ha_types::{
    BugArchiveRef, DesignCreateInput, DesignHumanMessage, DesignParticipant, DesignReviewEntry,
    DesignRound, DesignRoundStatus, DesignSession, DesignSessionRef, DesignSessionStatus,
    DesignVerdict, ProjectScopeId,
};
use std::path::{Path, PathBuf};
use pipeline_runtime::operators::parse_gate;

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

fn design_session_ref(session: &DesignSession) -> Result<DesignSessionRef, KernelError> {
    let project = ProjectScopeId::parse(&session.project_id).map_err(KernelError::Invalid)?;
    DesignSessionRef::new(&session.design_id, project).map_err(KernelError::Invalid)
}

fn design_session_path(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(format!("{clean}.json")))
}

fn design_session_path_by_ref(data_root: &Path, session_ref: &DesignSessionRef) -> PathBuf {
    designs_dir(data_root).join(format!("{session_ref}.json"))
}

fn design_workspace_dir(data_root: &Path, design_id: &str) -> Result<PathBuf, KernelError> {
    let clean = sanitize_design_id(design_id)?;
    Ok(designs_dir(data_root).join(clean))
}

fn design_workspace_dir_by_ref(data_root: &Path, session_ref: &DesignSessionRef) -> PathBuf {
    designs_dir(data_root).join(session_ref.as_str())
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

fn design_final_doc_path_by_ref(data_root: &Path, session_ref: &DesignSessionRef) -> PathBuf {
    designs_dir(data_root).join(format!("{session_ref}-final.md"))
}

fn design_changelog_path_by_ref(data_root: &Path, session_ref: &DesignSessionRef) -> PathBuf {
    design_workspace_dir_by_ref(data_root, session_ref).join("changelog.md")
}

fn save_design_session_to_disk_by_ref(
    data_root: &Path,
    session_ref: &DesignSessionRef,
    session: &DesignSession,
) -> Result<(), KernelError> {
    let path = design_session_path_by_ref(data_root, session_ref);
    TypedStateTable::new(path)
        .write(session)
        .map_err(KernelError::Invalid)
}

fn write_prepared_design_deliverable_by_ref(
    data_root: &Path,
    session_ref: &DesignSessionRef,
    changelog: &str,
    final_doc: &str,
) -> Result<String, KernelError> {
    let cl_path = design_changelog_path_by_ref(data_root, session_ref);
    write_file_atomic(&cl_path, changelog)
        .map_err(|e| KernelError::Invalid(format!("write design changelog: {e}")))?;
    let path = design_final_doc_path_by_ref(data_root, session_ref);
    write_file_atomic(&path, final_doc)
        .map_err(|e| KernelError::Invalid(format!("write final design doc: {e}")))?;
    Ok(path.display().to_string())
}

fn save_final_design_deliverable_by_ref(
    data_root: &Path,
    session_ref: &DesignSessionRef,
    session: &DesignSession,
    final_body: &str,
) -> Result<String, KernelError> {
    let (changelog, final_doc) = compose_final_design_deliverable_markdown(session, final_body);
    write_prepared_design_deliverable_by_ref(data_root, session_ref, &changelog, &final_doc)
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
        let proj_filter = parse_gate::first_non_empty(&[project_id.as_deref()]);
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(Some(sess)) = TypedStateTable::<DesignSession>::new(&path).read_optional() else {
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
        TypedStateTable::<DesignSession>::new(path)
            .read_optional()
            .map_err(|e| KernelError::Invalid(format!("解析 Design 会话失败: {e}")))?
            .ok_or_else(|| KernelError::Invalid(format!("Design 会话 '{}' 不存在", design_id)))
    }

    pub(crate) fn persist_and_broadcast_design(
        &self,
        session_ref: &DesignSessionRef,
        session: &DesignSession,
        event_type: &str,
    ) {
        if let Err(err) =
            save_design_session_to_disk_by_ref(&self.config.data_root, session_ref, session)
        {
            eprintln!("[design] failed to persist {session_ref}: {err}");
        }
        self.broadcast_update(
            event_type,
            json!({
                "designId": session_ref,
                "projectId": session_ref.project(),
                "status": session.status,
                "currentRound": session.current_round,
                "roundBudget": session.round_budget,
                "activeTaskId": session.active_task_id,
                "updatedAt": session.updated_at,
            }),
        );
    }

    fn persist_and_broadcast_design_session(&self, session: &DesignSession, event_type: &str) {
        match design_session_ref(session) {
            Ok(session_ref) => self.persist_and_broadcast_design(&session_ref, session, event_type),
            Err(err) => {
                eprintln!(
                    "[design] invalid session ref for {} ({}): {err}",
                    session.design_id, session.project_id
                );
            }
        }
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
            if let Err(err) = std::fs::create_dir_all(parent.join("revisions")) {
                eprintln!("[ha-runtime][design] create_dir_all revisions failed: {err}");
            }
        }
        let home = ha_types::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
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

        let session_ref = design_session_ref(&session)?;
        save_design_session_to_disk_by_ref(&self.config.data_root, &session_ref, &session)?;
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
                .is_some_and(|s| !s.trim().is_empty())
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
                if let Err(err) = self.stop_design_session(design_id) {
                    eprintln!("[ha-runtime][design] stop_design_session before delete failed: {err}");
                }
            }
        }
        let active_tid = self
            .get_design_session(design_id)
            .ok()
            .and_then(|s| s.active_task_id);
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                if let Err(_err) = tx.send(true) {
                    // receiver already dropped
                }
            }
            if let Some(tid) = active_tid {
                if let Some(tx) = st.abort_txs.remove(&tid) {
                    if let Err(_err) = tx.send(true) {
                        // receiver already dropped
                    }
                }
            }
        }
        let path = design_session_path(&self.config.data_root, design_id)?;
        if let Err(err) = std::fs::remove_file(&path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][design] remove_file session failed: {err}");
            }
        }
        if let Ok(doc_path) = design_final_doc_path(&self.config.data_root, design_id) {
            if let Err(err) = std::fs::remove_file(&doc_path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][design] remove_file final doc failed: {err}");
                }
            }
        }
        if let Ok(ws_dir) = design_workspace_dir(&self.config.data_root, design_id) {
            if let Err(err) = std::fs::remove_dir_all(&ws_dir) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][design] remove_dir_all workspace failed: {err}");
                }
            }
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
        if !ha_operators::fsm::design_session_allows_participant_update(session.status) {
            return Err(KernelError::Invalid(
                "会话正在运行中，请先点击「停止会话」再切换模型。".to_string(),
            ));
        }
        let normalized = validate_and_normalize_participants(&raw_participants)
            .map_err(KernelError::Invalid)?;
        let impacts = ha_operators::subjects::s8_design_lifecycle::plan_design_participant_impacts(
            &session.participants,
            &normalized,
        );
        for impact in impacts {
            if impact.reset_conversation {
                session.participant_conversations.remove(&impact.participant_id);
            }
            let holder = format!("design:{}:{}", session.design_id, impact.participant_id);
            if impact.reset_agy_session {
                self.clear_cli_backend_session(
                    "agy",
                    crate::plugins::CliSessionClearScope::Agent(&holder),
                );
            }
            if impact.reset_pi_session {
                self.clear_cli_backend_session(
                    "pi",
                    crate::plugins::CliSessionClearScope::Agent(&holder),
                );
            }
        }
        session.participants = normalized;
        session.updated_at = chrono::Utc::now().to_rfc3339();
        session.status_message = Some(
            "成员与模型配置已更新，下次继续讨论将立即按新模型推进。".to_string(),
        );
        self.persist_and_broadcast_design_session(&session, "design.updated");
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
        self.persist_and_broadcast_design_session(&session, "design.updated");
        Ok(session)
    }

    pub fn continue_design_session(
        self: &Arc<Self>,
        design_id: &str,
        extra_rounds: Option<u32>,
        guidance: Option<&str>,
    ) -> Result<DesignSession, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        let cont = plan_design_continue(&session, extra_rounds);
        if !cont.should_apply_transition {
            return Ok(session);
        }
        let now = chrono::Utc::now().to_rfc3339();
        if let Some(msg) = parse_gate::first_non_empty(&[guidance.as_deref()]) {
            session.human_messages.push(DesignHumanMessage {
                id: format!("hmsg-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                round: session.current_round.max(1),
                content: msg.to_string(),
                created_at: now.clone(),
            });
        }
        session.current_round = cont.next_current_round;
        session.round_budget = cont.next_round_budget;
        self.apply_design_transition(
            &mut session,
            cont.design_op,
            cont.was_approved,
            cont.status_message,
        )?;
        self.spawn_design_loop(session.design_id.clone());
        Ok(session)
    }

    pub fn stop_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        let active_tid = session.active_task_id.take();
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = st.design_abort_txs.remove(design_id) {
                if let Err(_err) = tx.send(true) {
                    // receiver already dropped
                }
            }
            if let Some(tid) = active_tid {
                if let Some(tx) = st.abort_txs.remove(&tid) {
                    if let Err(_err) = tx.send(true) {
                        // receiver already dropped
                    }
                }
            }
        }
        if let Err(err) = self.apply_design_transition(
            &mut session,
            ha_operators::fsm::DesignOp::Stop,
            false,
            "已由用户手动停止，当前无任何 Agent 在推理。".to_string(),
        ) {
            eprintln!(
                "[ha-runtime][design] failed to apply Stop transition for {design_id}: {err}"
            );
        }
        Ok(session)
    }

    pub fn finalize_design_session(&self, design_id: &str) -> Result<DesignSession, KernelError> {
        if let Err(err) = self.stop_design_session(design_id) {
            eprintln!("[ha-runtime][design] stop_design_session before finalize failed: {err}");
        }
        let mut session = self.get_design_session(design_id)?;
        let shared_doc_body = session
            .doc_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let expected_final_path = design_session_ref(&session)
            .map(|r| design_final_doc_path_by_ref(&self.config.data_root, &r).display().to_string())
            .unwrap_or_default();

        let plan = {
            let ctx = DesignDeliverableContext {
                session: &session,
                shared_doc_disk_body: shared_doc_body.as_deref(),
                kind_raw: None,
                severity: None,
                existing_bug_exists: false,
                final_doc_path_display: &expected_final_path,
            };
            let res = s8_design_deliverable_plan()
                .run(
                    &ctx,
                    DesignDeliverablePlanRequest {
                        mode: DesignDeliverableMode::FinalizeOnly,
                    },
                )
                .map_err(KernelError::Invalid)?;
            res
        };

        let body = *plan.0;
        let final_path = write_prepared_design_deliverable_by_ref(
            &self.config.data_root,
            &body.session_ref,
            &body.changelog_markdown,
            &body.final_doc_markdown,
        )?;
        session.final_design_markdown = Some(body.draft_markdown);
        session.final_design_path = Some(final_path);
        let approve_msg = "已人工确认定稿并生成会签变更单与最终设计文档。".to_string();
        if let Some(ref admitted) = body.approve_transition {
            self.commit_admitted_design_transition(
                &mut session,
                admitted,
                approve_msg,
            );
        } else {
            session.active_ticket_holder_id = None;
            session.active_task_id = None;
            session.status_message = Some(approve_msg);
            session.updated_at = chrono::Utc::now().to_rfc3339();
            self.persist_and_broadcast_design(&body.session_ref, &session, "design.approved");
        }
        if session.delivered_bug_id.is_some() {
            let sync_kind = session
                .delivered_bug_kind
                .clone()
                .unwrap_or_else(|| "feature".to_string());
            if let Err(err) = self.deliver_design_to_bug(&session.design_id, &sync_kind, None) {
                eprintln!("[ha-runtime][design] deliver_design_to_bug on finalize failed: {err}");
            }
            if let Ok(refreshed) = self.get_design_session(&session.design_id) {
                return Ok(refreshed);
            }
        }
        Ok(session)
    }

    pub fn deliver_design_to_bug(
        &self,
        design_id: &str,
        kind_raw: &str,
        severity: Option<&str>,
    ) -> Result<Value, KernelError> {
        let mut session = self.get_design_session(design_id)?;
        let shared_doc_body = session
            .doc_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let session_ref_probe = design_session_ref(&session)?;
        let expected_final_path =
            design_final_doc_path_by_ref(&self.config.data_root, &session_ref_probe)
                .display()
                .to_string();
        let existing_bug_exists = session
            .delivered_bug_id
            .as_deref()
            .and_then(|bid| BugArchiveRef::new(bid, session_ref_probe.project().clone()).ok())
            .is_some_and(|bref| self.get_bug_by_ref(&bref).is_some());

        let plan = {
            let ctx = DesignDeliverableContext {
                session: &session,
                shared_doc_disk_body: shared_doc_body.as_deref(),
                kind_raw: Some(kind_raw),
                severity,
                existing_bug_exists,
                final_doc_path_display: &expected_final_path,
            };
            let res = s8_design_deliverable_plan()
                .run(
                    &ctx,
                    DesignDeliverablePlanRequest {
                        mode: DesignDeliverableMode::DeliverToBug,
                    },
                )
                .map_err(KernelError::Invalid)?;
            res
        };

        let body = *plan.0;
        let doc_path = write_prepared_design_deliverable_by_ref(
            &self.config.data_root,
            &body.session_ref,
            &body.changelog_markdown,
            &body.final_doc_markdown,
        )?;
        session.final_design_path = Some(doc_path.clone());
        session.final_design_markdown = Some(body.draft_markdown);

        match body.bug_action.expect("DeliverToBug produces bug_action") {
            DesignBugDeliverableAction::UpdateExistingBug {
                bug_ref,
                bug_title,
                bug_desc,
                version_note,
                explicit_agent_key,
                comm_subject,
                comm_body,
            } => {
                let updated_bug = self.update_bug_spec_by_ref(
                    &bug_ref,
                    Some(&bug_title),
                    Some(&bug_desc),
                    Some(&version_note),
                    Some(&doc_path),
                    "design-council",
                )?;
                if let Err(err) = self.send_agent_comm(
                    "design-council",
                    &explicit_agent_key,
                    comm_subject,
                    &comm_body,
                ) {
                    eprintln!("[ha-runtime][design] send_agent_comm failed: {err}");
                }
                session.updated_at = chrono::Utc::now().to_rfc3339();
                self.persist_and_broadcast_design(&body.session_ref, &session, "design.updated");
                Ok(json!({
                    "ok": true,
                    "updated": true,
                    "design": session,
                    "bug": updated_bug,
                    "docPath": doc_path,
                }))
            }
            DesignBugDeliverableAction::CreateNewBug {
                kind,
                kind_label,
                bug_title,
                bug_desc,
                severity,
                tags,
                evidence,
            } => {
                let bug = self.create_bug(
                    Some(body.session_ref.project().as_str()),
                    kind,
                    &bug_title,
                    &bug_desc,
                    severity.as_deref(),
                    Some("design-council"),
                    tags,
                    evidence,
                    "design-council",
                )?;
                session.delivered_bug_id = Some(bug.bug_id.clone());
                session.delivered_bug_kind = Some(kind_label.to_string());
                session.updated_at = chrono::Utc::now().to_rfc3339();
                self.persist_and_broadcast_design(&body.session_ref, &session, "design.updated");
                Ok(json!({
                    "ok": true,
                    "updated": false,
                    "design": session,
                    "bug": bug,
                    "docPath": doc_path,
                }))
            }
        }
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
                ha_operators::fsm::is_design_session_running(s.status)
                    && !self.is_project_paused(&s.project_id)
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
            .filter(|s| ha_operators::fsm::is_design_session_running(s.status))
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
                if let Err(_err) = prev.send(true) {
                    // previous receiver already dropped
                }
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
        if *abort_rx.borrow() {
            return Err("已由用户手动取消".to_string());
        }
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
                write_file_atomic(Path::new(&doc_path), &body)
                    .map_err(|e| format!("write fake design doc: {e}"))?;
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
        self.write_state().tasks.insert(task_id.clone(), Arc::new(created));

        // Immediately record active_task_id on DesignSession so clicking the member opens standard Trace UI live!
        if let Ok(mut live) = self.get_design_session(&session.design_id) {
            live.active_task_id = Some(task_id.clone());
            if is_author {
                if let Some(r) = live.rounds.iter_mut().find(|r| r.round == round) {
                    r.author_task_id = Some(task_id.clone());
                }
            }
            live.updated_at = chrono::Utc::now().to_rfc3339();
            self.persist_and_broadcast_design_session(&live, "design.updated");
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
                        if let Err(_err) = tx.send(true) {
                            // receiver already dropped
                        }
                    }
                    if let Err(err) = tokio::time::timeout(std::time::Duration::from_secs(3), handle).await {
                        eprintln!("[ha-runtime][design] timeout waiting for aborted member turn failed: {err}");
                    }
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
            .or_else(|| self.store.rebuild_task_snapshot(&task_id).map(Arc::new));

        let entries = self.store.replay(&self.store.journal_path(&task_id));
        let failed = snap
            .as_ref()
            .is_some_and(|s| matches!(s.status, TaskStatus::Failed | TaskStatus::Stopped));
        let combined_out = adjudicate_design_member_turn_output(
            &task_id,
            &participant.name,
            &participant.model,
            failed,
            &entries,
        )?;
        Ok((task_id, combined_out))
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
            if !ha_operators::fsm::is_design_session_running(session.status)
                || self.is_project_paused(&session.project_id)
            {
                return;
            }
            let loop_plan =
                ha_operators::subjects::s8_design_lifecycle::plan_design_round_loop_step(&session);
            let round_num = loop_plan.round_num;
            if loop_plan.action
                == ha_operators::subjects::s8_design_lifecycle::DesignRoundLoopAction::PauseBudgetExhausted
            {
                if let Err(err) = self.apply_design_transition(
                    &mut session,
                    ha_operators::fsm::DesignOp::Pause,
                    false,
                    loop_plan.status_message,
                ) {
                    eprintln!(
                        "[ha-runtime][design] failed to apply Pause transition for {design_id} when round budget exhausted: {err}"
                    );
                }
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
            if ha_operators::subjects::s8_design_lifecycle::decide_design_doc_materialize(
                ha_operators::subjects::s8_design_lifecycle::DesignDocMaterializePhase::LegacyPreRound,
                !doc_path.is_file(),
                loop_plan.legacy_draft_fallback.is_some(),
            ) == ha_operators::subjects::s8_design_lifecycle::DesignDocMaterializeAction::WriteContent
            {
                if let Some(legacy_draft) = loop_plan.legacy_draft_fallback.as_deref() {
                    if let Some(parent) = doc_path.parent() {
                        if let Err(err) = std::fs::create_dir_all(parent.join("revisions")) {
                            eprintln!(
                                "[ha-runtime][design] failed to create revisions dir for {}: {err}",
                                doc_path.display()
                            );
                        }
                    }
                    if let Err(err) = write_file_atomic(&doc_path, legacy_draft) {
                        eprintln!(
                            "[ha-runtime][design] failed to materialize legacy draft into {} for {design_id}: {err}",
                            doc_path.display()
                        );
                    }
                }
            }

            let author_idx = loop_plan.author_idx;
            let author = session.participants[author_idx].clone();
            let now = chrono::Utc::now().to_rfc3339();
            let preserved_reviews = loop_plan.preserved_reviews;

            let (round_summary, diff_path_opt, diff_preview_opt) = if loop_plan.action
                == ha_operators::subjects::s8_design_lifecycle::DesignRoundLoopAction::ResumeReviewFromCheckpoint
            {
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
                self.persist_and_broadcast_design_session(&session, "design.updated");
                (
                    loop_plan.preserved_author_summary.unwrap_or_default(),
                    loop_plan.preserved_diff_path,
                    loop_plan.preserved_diff_preview,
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
                session.status_message = Some(loop_plan.status_message);
                session.updated_at = now;
                self.persist_and_broadcast_design_session(&session, "design.updated");

                let (sys_prompt, user_prompt) = build_author_prompts(&session, round_num, &author);
                let author_res = self
                    .run_design_member_via_kernel_task(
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
                        if ha_operators::subjects::s8_design_lifecycle::decide_design_doc_materialize(
                            ha_operators::subjects::s8_design_lifecycle::DesignDocMaterializePhase::AuthorPostTurnFailSafe,
                            doc_after.trim().is_empty(),
                            !author_reply.trim().is_empty(),
                        ) == ha_operators::subjects::s8_design_lifecycle::DesignDocMaterializeAction::WriteContent
                        {
                            if let Err(err) = write_file_atomic(&doc_path, author_reply.trim()) {
                                eprintln!(
                                    "[ha-runtime][design] failed to persist author draft into {} for {design_id}: {err}",
                                    doc_path.display()
                                );
                            }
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
                            Some(parse_gate::truncate_chars(&diff_text, 6000, "").0)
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
                        self.persist_and_broadcast_design_session(&sess_after_author, "design.updated");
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
                        if let Err(err) =
                            self.apply_design_transition(
                                &mut sess_after_author,
                                ha_operators::fsm::DesignOp::Fail,
                                false,
                                format!(
                                    "第 {} 轮主笔在连续重试后仍失败（已自动停机）：{}",
                                    round_num, err_msg
                                ),
                            )
                        {
                            eprintln!(
                                "[ha-runtime][design] failed to apply Fail transition for {design_id} round {round_num} after author failure: {err}"
                            );
                        }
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
                if !ha_operators::fsm::is_design_session_running(sess_before.status) {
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
                self.persist_and_broadcast_design_session(&sess_before, "design.updated");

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
                    .run_design_member_via_kernel_task(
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
                            self.persist_and_broadcast_design_session(&live_sess, "design.updated");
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
            let current_round_status = session
                .rounds
                .iter()
                .find(|r| r.round == round_num)
                .map(|r| r.status)
                .unwrap_or(DesignRoundStatus::Reviewing);
            let shared_doc_disk = std::fs::read_to_string(&doc_path).ok();
            let now_done = chrono::Utc::now().to_rfc3339();

            let outcome = {
                let ctx = DesignRoundSettlementContext {
                    participants: &session.participants,
                    reviews: &reviews,
                    shared_doc_disk_body: shared_doc_disk.as_deref(),
                    round_summary: &round_summary,
                };
                let res = s8_design_round_settlement()
                    .run(
                        &ctx,
                        DesignRoundSettlementRequest {
                            round_num,
                            round_budget: session.round_budget,
                            current_round_status,
                        },
                    )
                    .expect("S8DesignRoundSettlement is total");
                res
            };

            match outcome {
                AdmittedDesignRoundOutcome::RoundFailed {
                    next_round_status,
                    err_summary,
                    session_fail_message,
                } => {
                    if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                        r.reviews = reviews;
                        r.unanimous_approved = false;
                        r.status = next_round_status;
                        r.error = Some(err_summary);
                        r.finished_at = Some(now_done);
                    }
                    if let Err(err) = self.apply_design_transition(
                        &mut session,
                        ha_operators::fsm::DesignOp::Fail,
                        false,
                        session_fail_message,
                    ) {
                        eprintln!(
                            "[ha-runtime][design] failed to apply Fail transition for {design_id} round {round_num} after review failure: {err}"
                        );
                    }
                    return;
                }
                AdmittedDesignRoundOutcome::UnanimousApproved {
                    next_round_status,
                    final_doc_body,
                    session_approve_message,
                } => {
                    if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                        r.reviews = reviews;
                        r.unanimous_approved = true;
                        r.status = next_round_status;
                        r.finished_at = Some(now_done);
                    }
                    let final_path = design_session_ref(&session).ok().and_then(|sref| {
                        save_final_design_deliverable_by_ref(
                            &self.config.data_root,
                            &sref,
                            &session,
                            &final_doc_body,
                        )
                        .ok()
                    });
                    session.final_design_markdown = Some(final_doc_body);
                    session.final_design_path = final_path;
                    if let Err(err) = self.apply_design_transition(
                        &mut session,
                        ha_operators::fsm::DesignOp::Approve,
                        true,
                        session_approve_message,
                    ) {
                        eprintln!(
                            "[ha-runtime][design] failed to apply Approve transition for {design_id} round {round_num}: {err}"
                        );
                    }
                    if session.delivered_bug_id.is_some() {
                        let sync_kind = session
                            .delivered_bug_kind
                            .clone()
                            .unwrap_or_else(|| "feature".to_string());
                        if let Err(err) = self.deliver_design_to_bug(&session.design_id, &sync_kind, None) {
                            eprintln!("[ha-runtime][design] deliver_design_to_bug on approval failed: {err}");
                        }
                    }
                    return;
                }
                AdmittedDesignRoundOutcome::PauseBudgetExhausted {
                    next_round_status,
                    next_round,
                    session_pause_message,
                } => {
                    if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                        r.reviews = reviews;
                        r.unanimous_approved = false;
                        r.status = next_round_status;
                        r.finished_at = Some(now_done);
                    }
                    session.current_round = next_round;
                    session.active_task_id = None;
                    if let Err(err) = self.apply_design_transition(
                        &mut session,
                        ha_operators::fsm::DesignOp::Pause,
                        true,
                        session_pause_message,
                    ) {
                        eprintln!(
                            "[ha-runtime][design] failed to apply Pause transition for {design_id} round {round_num} when budget exhausted: {err}"
                        );
                    }
                    return;
                }
                AdmittedDesignRoundOutcome::AdvanceToNextRound {
                    next_round_status,
                    next_round,
                    next_status_message,
                } => {
                    if let Some(r) = session.rounds.iter_mut().find(|r| r.round == round_num) {
                        r.reviews = reviews;
                        r.unanimous_approved = false;
                        r.status = next_round_status;
                        r.finished_at = Some(now_done.clone());
                    }
                    session.current_round = next_round;
                    session.active_task_id = None;
                    session.status_message = Some(next_status_message);
                    session.updated_at = now_done;
                    self.persist_and_broadcast_design_session(&session, "design.updated");
                }
            }
        }
    }
}


impl KernelRuntime {
    pub(crate) fn apply_design_transition(
        &self,
        session: &mut ha_types::DesignSession,
        op: ha_operators::fsm::DesignOp,
        has_draft: bool,
        status_message: String,
    ) -> Result<ha_types::AdmittedDesignTransition, ha_types::KernelError> {
        use ha_operators::subjects::s8_knowledge_design::{
            s8_design_admission, DesignAdmissionRequest, DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let admitted = s8_design_admission()
            .run(
                &DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
                DesignAdmissionRequest {
                    design_id: session.design_id.clone(),
                    project_id: session.project_id.clone(),
                    current_status: session.status,
                    op,
                    has_draft,
                },
            )
            .map_err(ha_types::KernelError::Invalid)?;
        self.commit_admitted_design_transition(session, &admitted, status_message);
        Ok(admitted)
    }

    pub(crate) fn commit_admitted_design_transition(
        &self,
        session: &mut ha_types::DesignSession,
        admitted: &ha_types::AdmittedDesignTransition,
        status_message: String,
    ) {
        session.status = admitted.to;
        if admitted.clears_active_holder {
            session.active_ticket_holder_id = None;
            session.active_task_id = None;
        }
        session.status_message = Some(status_message);
        session.updated_at = chrono::Utc::now().to_rfc3339();
        self.persist_and_broadcast_design(&admitted.session, session, admitted.event_type);
    }
}
