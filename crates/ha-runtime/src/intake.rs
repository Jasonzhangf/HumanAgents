use crate::KernelRuntime;
use ha_operators::intake_op::ExplicitIntakeDecision;
use ha_operators::invoke_model_codec;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    ImageAttachment, KernelError, MessageRole, ModelEvent, ModelMessage, ModelRequest, ModelUsage,
    TaskStatus, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

impl KernelRuntime {
    pub(crate) fn chat_path(&self, agent_key: Option<&str>) -> PathBuf {
        let key = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.config.data_root.join("chat").join(format!("{safe}.jsonl"))
    }

    pub fn append_chat(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ImageAttachment],
    ) {
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String(role.to_string()));
        m.insert("content".into(), Value::String(content.to_string()));
        if let Some(tid) = task_id {
            m.insert("taskId".into(), Value::String(tid.to_string()));
        }
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(images) {
                m.insert("images".into(), v);
            }
        }
        let _ = self.store.append(&self.chat_path(agent_key), "chat.message", m);
        self.broadcast_update(
            "chat.message",
            json!({ "role": role, "agentKey": agent_key, "taskId": task_id }),
        );
    }

    /// Appends a structured human-facing event card (`audience: "human"`, `eventCard: {...}`)
    /// into an Explicit/CEO session chat. Never includes internal agent tool instructions
    /// (`checkpoint.read`, `plan.update`, `turn.end`, etc.).
    pub fn append_human_event_chat(
        &self,
        agent_key: &str,
        task_id: Option<&str>,
        event_card: Value,
        summary_text: &str,
    ) {
        if agent_key.trim().is_empty() {
            return;
        }
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String("system".to_string()));
        m.insert("audience".into(), Value::String("human".to_string()));
        m.insert("content".into(), Value::String(summary_text.to_string()));
        m.insert("eventCard".into(), event_card);
        if let Some(tid) = task_id {
            m.insert("taskId".into(), Value::String(tid.to_string()));
        }
        let _ = self.store.append(&self.chat_path(Some(agent_key)), "chat.message", m);
        self.broadcast_update(
            "chat.message",
            json!({
                "role": "system",
                "audience": "human",
                "agentKey": agent_key,
                "taskId": task_id
            }),
        );
    }

    /// Idempotently appends a formal task conclusion summary (`isTaskConclusion: true`) into the
    /// user-facing Explicit/CEO session chat so the session ALWAYS advances forward when a live
    /// turn ends and the Live Zone clears.
    pub fn append_task_conclusion_chat(
        &self,
        content: &str,
        agent_key: &str,
        task_id: &str,
    ) {
        let trimmed = content.trim();
        if trimmed.is_empty() || agent_key.trim().is_empty() {
            return;
        }
        let history = self.read_chat_history(Some(agent_key));
        let already_recorded = history.iter().rev().take(24).any(|e| {
            let same_task = e.data.get("taskId").and_then(|v| v.as_str()) == Some(task_id);
            if !same_task {
                return false;
            }
            let is_conclusion = e
                .data
                .get("isTaskConclusion")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let same_assistant_body = e.data.get("role").and_then(|v| v.as_str()) == Some("assistant")
                && e.data
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(|c| c.trim() == trimmed)
                    .unwrap_or(false);
            is_conclusion || same_assistant_body
        });
        if already_recorded {
            return;
        }
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String("assistant".to_string()));
        m.insert("content".into(), Value::String(trimmed.to_string()));
        m.insert("taskId".into(), Value::String(task_id.to_string()));
        m.insert("isTaskConclusion".into(), Value::Bool(true));
        let _ = self.store.append(&self.chat_path(Some(agent_key)), "chat.message", m);
        self.broadcast_update(
            "chat.message",
            json!({
                "role": "assistant",
                "agentKey": agent_key,
                "taskId": task_id,
                "isTaskConclusion": true
            }),
        );
    }

    pub fn read_chat_history(&self, agent_key: Option<&str>) -> Vec<ha_types::JournalEntry> {
        self.store
            .replay_tail(&self.chat_path(agent_key), 80, 512 * 1024)
    }

    fn rewrite_chat_journal_where<F>(&self, agent_key: &str, keep: F) -> bool
    where
        F: Fn(&ha_types::JournalEntry) -> bool,
    {
        let path = self.chat_path(Some(agent_key));
        self.store
            .update_atomic(&path, |entries| entries.into_iter().filter(keep).collect())
            .is_ok()
    }

    pub fn remove_chat_seq(&self, agent_key: &str, seq: u64) -> bool {
        self.rewrite_chat_journal_where(agent_key, |e| e.seq != seq)
    }

    pub fn fork_chat_from_seq(&self, agent_key: &str, seq: u64) -> bool {
        self.rewrite_chat_journal_where(agent_key, |e| e.seq <= seq)
    }

    pub fn route_to_project_explicit(
        self: &Arc<Self>,
        eff_agent: &str,
        project_id: &str,
        directive: &str,
        images: Vec<ImageAttachment>,
        provider_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let target_explicit =
            ha_types::agent_key_for_project(project_id, ha_types::ConsoleAgentRole::Explicit);
        let proj_cwd = self.find_project_cwd(project_id);
        let caller_label = ha_types::display_name_for_agent_key(eff_agent);
        self.append_chat(
            "user",
            &format!("[来自 {caller_label} 路由] {directive}"),
            Some(&target_explicit),
            None,
            &images,
        );
        // Strictly obey the cross-project encapsulation boundary: land on `<project>:explicit`,
        // keeping `eff_agent` as `creator_id` so `<project>:explicit` dispatches internally and reports back.
        let created = self.create_task(
            TaskCreateInput {
                title: directive.chars().take(60).collect(),
                directive: directive.to_string(),
                project_id: Some(project_id.to_string()),
                creator_id: Some(eff_agent.to_string()),
                initial_owner: Some(target_explicit.clone()),
                agent_key: Some(target_explicit.clone()),
                workspace_cwd: proj_cwd,
                provider_id,
                images,
                ..Default::default()
            },
            true,
        )?;
        self.append_chat(
            "system",
            &format!(
                "已路由至项目「{project_id}」的显式 Agent（{target_explicit}），任务 {} 由对方显式 Agent 自行拆解派发",
                created.snapshot.task_id
            ),
            Some(eff_agent),
            Some(&created.snapshot.task_id),
            &[],
        );
        Ok(json!({
            "decision": {
                "kind": "route_project",
                "projectId": project_id,
                "targetExplicitAgent": target_explicit,
            },
            "task": created
        }))
    }

    pub fn is_agent_busy_for_user_input(&self, agent_key: &str) -> bool {
        let st = self.read_state();
        st.active.iter().any(|aid| {
            st.tasks
                .get(aid)
                .map(|t| {
                    t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key)
                })
                .unwrap_or(false)
        })
    }

    pub async fn promote_queued_prompt_to_steer(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<Value, KernelError> {
        let Some(item) = self.take_queued_prompt_by_id(id) else {
            return Err(KernelError::Invalid(format!("queued prompt not found: {id}")));
        };
        self.receive_chat_with_provider(
            &item.text,
            Some(&item.agent_key),
            item.task_id.as_deref(),
            item.images,
            item.provider_id.as_deref(),
            Some("steer"),
        )
        .await
    }

    /// When an Explicit/CEO agent finishes its active turn and has queued user prompts,
    /// drains them and merges multiple queued prompts into one combined dispatch.
    pub async fn flush_queued_prompts_if_agent_idle(self: &Arc<Self>, agent_key: &str) {
        if self.is_agent_busy_for_user_input(agent_key) {
            return;
        }
        let items = self.drain_queued_prompts_for_agent(agent_key);
        if items.is_empty() {
            return;
        }
        let (combined_text, combined_images, provider_id, task_id) = if items.len() == 1 {
            let it = items.into_iter().next().unwrap();
            (it.text, it.images, it.provider_id, it.task_id)
        } else {
            let text = items
                .iter()
                .enumerate()
                .map(|(idx, it)| format!("{}. {}", idx + 1, it.text.trim()))
                .collect::<Vec<_>>()
                .join("\n");
            let mut imgs = Vec::new();
            let mut pid = None;
            for it in &items {
                imgs.extend(it.images.clone());
                if it.provider_id.is_some() {
                    pid = it.provider_id.clone();
                }
            }
            (text, imgs, pid, None)
        };
        let _ = self
            .receive_chat_with_provider(
                &combined_text,
                Some(agent_key),
                task_id.as_deref(),
                combined_images,
                provider_id.as_deref(),
                Some("flush"),
            )
            .await;
    }

    pub async fn receive_chat(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
    ) -> Result<Value, KernelError> {
        self.receive_chat_with_provider(text, agent_key, task_id, images, None, None)
            .await
    }

    pub async fn receive_chat_with_provider(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
        provider_id: Option<&str>,
        mode: Option<&str>,
    ) -> Result<Value, KernelError> {
        let chosen_provider = provider_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let eff_agent = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        // Strict User-Entry Boundary: non-explicit agents (Implicit / Memory) MUST NEVER accept
        // direct user chat or commands; all user input enters solely through CEO / Project Explicit.
        let eff_role_guard = ha_types::ConsoleAgentRole::from_agent_key(eff_agent);
        if !matches!(
            eff_role_guard,
            ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
        ) {
            let pid = ha_types::project_id_from_agent_key(eff_agent);
            let explicit_role = if ha_types::is_global_project(pid) {
                ha_types::ConsoleAgentRole::Ceo
            } else {
                ha_types::ConsoleAgentRole::Explicit
            };
            let explicit_key = ha_types::sibling_agent_key(eff_agent, explicit_role);
            return Err(KernelError::Invalid(format!(
                "角色入口红线：非显式 Agent（{eff_agent}）不接受用户直接对话或命令入口，所有入口与出口均归属派发方（{explicit_key}）。请向 {explicit_key} 发送指令。"
            )));
        }
        // Scope implicit Waiting/Blocked-task matching strictly to the current agent/project so a
        // new chat in Project B never hijacks an unrelated Waiting task in Project A.
        let waiting_tid = task_id.map(ToString::to_string).or_else(|| {
            self.list_tasks_for_agent(Some(eff_agent))
                .into_iter()
                .find(|t| matches!(t.snapshot.status, TaskStatus::Waiting | TaskStatus::Blocked))
                .map(|t| t.snapshot.task_id)
        });
        if let Some(wtid) = waiting_tid {
            if self
                .get_task(&wtid)
                .map(|t| matches!(t.snapshot.status, TaskStatus::Waiting | TaskStatus::Blocked))
                .unwrap_or(false)
            {
                self.append_chat("user", text, Some(eff_agent), Some(&wtid), &images);
                let trimmed = text.trim();
                let is_close_choice = matches!(
                    trimmed,
                    "暂停或关闭该任务"
                        | "终止并关闭该任务"
                        | "拒绝并关闭"
                        | "取消并关闭"
                        | "关闭该任务"
                        | "暂停该任务"
                );
                if is_close_choice {
                    let t = self
                        .resolve_task_approval(&wtid, "reject", "human", Some(trimmed))
                        .await?;
                    return Ok(
                        json!({ "decision": { "kind": "closed", "taskId": wtid }, "task": t }),
                    );
                }
                let t = self
                    .resolve_task_approval_with_images(&wtid, "approve", "human", Some(text), images)
                    .await?;
                return Ok(json!({ "decision": { "kind": "resumed", "taskId": wtid }, "task": t }));
            }
        }

        let explicit_steer_mode = mode
            .map(|m| m.trim().eq_ignore_ascii_case("steer"))
            .unwrap_or(false);
        let explicit_queue_mode = mode
            .map(|m| m.trim().eq_ignore_ascii_case("queue"))
            .unwrap_or(false);
        let is_flush_mode = mode
            .map(|m| m.trim().eq_ignore_ascii_case("flush"))
            .unwrap_or(false);
        let agent_busy = self.is_agent_busy_for_user_input(eff_agent);
        let default_mode = self.busy_input_mode();

        // When Explicit/CEO agent is currently busy and effective input mode is Queue,
        // store the prompt in the editable/mergeable composer queue instead of interrupting or
        // scattering out-of-order chat bubbles.
        if !is_flush_mode
            && !explicit_steer_mode
            && agent_busy
            && (explicit_queue_mode || default_mode == ha_types::BusyInputMode::Queue)
        {
            let item = self.enqueue_user_prompt(eff_agent, text, images, provider_id, task_id);
            return Ok(json!({
                "decision": { "kind": "queued", "queuedItem": item },
                "queuedItem": item
            }));
        }

        let effective_steer = explicit_steer_mode
            || (!is_flush_mode && agent_busy && default_mode == ha_types::BusyInputMode::Steer);
        let resolved_steer_tid = if effective_steer {
            task_id.map(ToString::to_string).or_else(|| {
                self.list_tasks_for_agent(Some(eff_agent))
                    .into_iter()
                    .find(|t| {
                        matches!(
                            t.snapshot.status,
                            TaskStatus::Running | TaskStatus::Waiting | TaskStatus::Queued | TaskStatus::Created
                        )
                    })
                    .map(|t| t.snapshot.task_id)
            })
        } else {
            None
        };
        let chat_bind_tid = resolved_steer_tid.as_deref().or(task_id);
        self.append_chat("user", text, Some(eff_agent), chat_bind_tid, &images);

        if let Some(stid) = resolved_steer_tid.as_deref() {
            if self.get_task(stid).is_some() {
                let t = self.steer_task(stid, text, images).await?;
                return Ok(json!({ "decision": { "kind": "steered", "taskId": stid }, "task": t }));
            }
        }

        let eff_project_id = Some(ha_types::project_id_from_agent_key(eff_agent))
            .filter(|pid| !pid.is_empty() && !ha_types::is_global_project(pid))
            .map(ToString::to_string);

        if self.config.provider_mode == "fake" {
            let auto_name = ha_operators::intake_op::derive_auto_project_name(None, None, text);
            if let (Some(pid), Some(name)) = (eff_project_id.as_deref(), auto_name.as_deref()) {
                self.auto_rename_project_if_unlocked(pid, name);
            }
            let is_simple_qa = (text.contains('?') || text.contains('？'))
                && !text.contains("[retry]")
                && !text.contains("[ask]");
            if is_simple_qa {
                let ans = format!("已直接回答：{text}");
                self.append_chat("assistant", &ans, Some(eff_agent), None, &[]);
                return Ok(json!({ "decision": { "kind": "answer", "answer": ans }, "autoProjectName": auto_name }));
            }
        }

        if let Some(tid) = task_id {
            if self.get_task(tid).is_some() {
                let t = self.steer_task(tid, text, images).await?;
                return Ok(json!({ "decision": { "kind": "steered", "taskId": tid }, "task": t }));
            }
        }

        // Real-RCC Two-Tier Intake Routing (CEO -> Project Explicit -> Live/Historical/New Implicit)
        if self.config.provider_mode != "fake" {
            // Evict already-memorized completed checkpoints unrelated to this new request
            let _ = self.evict_memorized_checkpoints_if_unrelated(eff_agent, text);
            let parsed = self.run_real_intake(eff_agent, text, &images).await;
            let auto_name = ha_operators::intake_op::derive_auto_project_name(
                parsed.session_title.as_deref(),
                None,
                text,
            );
            if let (Some(pid), Some(name)) = (eff_project_id.as_deref(), auto_name.as_deref()) {
                self.auto_rename_project_if_unlocked(pid, name);
            }
            let decision = parsed.decision;
            match decision {
                ExplicitIntakeDecision::Answer { answer } => {
                    self.append_chat("assistant", &answer, Some(eff_agent), None, &[]);
                    return Ok(json!({ "decision": { "kind": "answer", "answer": answer }, "autoProjectName": auto_name }));
                }
                ExplicitIntakeDecision::RouteProject {
                    project_id,
                    ..
                } => {
                    return self.route_to_project_explicit(
                        eff_agent,
                        &project_id,
                        text,
                        images,
                        chosen_provider,
                    );
                }
                ExplicitIntakeDecision::RouteTask {
                    task_id: target_tid,
                    action,
                    ..
                } => {
                    // When intake classifies the user's message as steering a currently live task
                    // owned by this Explicit/CEO agent, preempt & steer that task immediately so
                    // the agent stops its obsolete path and updates its plan.
                    // Never hijack an `:implicit` task from an `:explicit` chat.
                    let can_steer_target = action.eq_ignore_ascii_case("steer")
                        && self
                            .get_task(&target_tid)
                            .map(|t| {
                                let same_agent = t.snapshot.agent_key.as_deref() == Some(eff_agent);
                                let is_live = matches!(
                                    t.snapshot.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                );
                                same_agent && is_live
                            })
                            .unwrap_or(false);
                    if can_steer_target {
                        let t = self.steer_task(&target_tid, text, images).await?;
                        return Ok(json!({
                            "decision": { "kind": "steered", "taskId": target_tid },
                            "task": t
                        }));
                    }
                    // Concurrent Multi-Request & Strict Hierarchy Law:
                    // Normal user chat targeting a non-steer / implicit / completed task lands on
                    // the Explicit/CEO agent as its own concurrent task with the user's verbatim
                    // input (never rewriting user input and never hijacking an `:implicit` task).
                    let eff_target = eff_agent.to_string();
                    let proj_id = eff_target.split(':').next().map(ToString::to_string);
                    let proj_cwd = proj_id.as_deref().and_then(|pid| self.find_project_cwd(pid));
                    let title: String = text.chars().take(60).collect();
                    let created = self.create_task(
                        TaskCreateInput {
                            title,
                            directive: text.to_string(),
                            project_id: proj_id,
                            creator_id: Some("user".to_string()),
                            initial_owner: Some(eff_target.clone()),
                            agent_key: Some(eff_target),
                            workspace_cwd: proj_cwd,
                            provider_id: chosen_provider,
                            images,
                            ..Default::default()
                        },
                        true,
                    )?;
                    return Ok(json!({
                        "decision": { "kind": "dispatch", "referencedTaskId": target_tid },
                        "task": created
                    }));
                }
                ExplicitIntakeDecision::Relay { question } => {
                    let created = self.create_task(
                        TaskCreateInput {
                            title: text.chars().take(60).collect(),
                            directive: text.to_string(),
                            agent_key: Some(eff_agent.to_string()),
                            images,
                            ..Default::default()
                        },
                        false,
                    )?;
                    let mut m = BTreeMap::new();
                    m.insert("question".into(), Value::String(question.clone()));
                    m.insert("proxyAgent".into(), Value::String(eff_agent.to_string()));
                    let _ = self.store.append(
                        &self.store.journal_path(&created.snapshot.task_id),
                        "task.waiting",
                        m,
                    );
                    if let Some(r) = self.store.rebuild_task_snapshot(&created.snapshot.task_id) {
                        self.state
                            .write()
                            .unwrap()
                            .tasks
                            .insert(created.snapshot.task_id.clone(), r);
                    }
                    self.append_chat(
                        "assistant",
                        &question,
                        Some(eff_agent),
                        Some(&created.snapshot.task_id),
                        &[],
                    );
                    return Ok(json!({
                        "decision": { "kind": "relay", "question": question },
                        "task": self.get_task(&created.snapshot.task_id)
                    }));
                }
                ExplicitIntakeDecision::Dispatch {
                    title,
                    directive: _,
                    target_agent_key: _,
                } => {
                    // Strict Human -> Explicit/CEO -> Implicit Hierarchy:
                    // Preserve user input verbatim without LLM rewriting.
                    let eff_target = eff_agent.to_string();
                    let proj_id = eff_target.split(':').next().map(ToString::to_string);
                    let proj_cwd = proj_id.as_deref().and_then(|pid| self.find_project_cwd(pid));
                    let created = self.create_task(
                        TaskCreateInput {
                            title,
                            directive: text.to_string(),
                            project_id: proj_id,
                            creator_id: Some("user".to_string()),
                            initial_owner: Some(eff_target.clone()),
                            agent_key: Some(eff_target),
                            workspace_cwd: proj_cwd,
                            provider_id: chosen_provider,
                            images,
                            ..Default::default()
                        },
                        true,
                    )?;
                    return Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }));
                }
            }
        }

        let fallback_target = eff_agent.to_string();
        let fallback_proj = fallback_target.split(':').next().map(ToString::to_string);
        let fallback_cwd = fallback_proj.as_deref().and_then(|pid| self.find_project_cwd(pid));
        let created = self.create_task(
            TaskCreateInput {
                title: text.chars().take(60).collect(),
                directive: text.to_string(),
                project_id: fallback_proj,
                creator_id: Some("user".to_string()),
                initial_owner: Some(fallback_target.clone()),
                agent_key: Some(fallback_target),
                workspace_cwd: fallback_cwd,
                provider_id: chosen_provider,
                images,
                ..Default::default()
            },
            true,
        )?;
        Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }))
    }

    pub fn build_intake_context_reference(&self, agent_key: &str) -> String {
        let reg = self.list_workspaces();
        let proj_lines: Vec<String> = reg
            .workspaces
            .iter()
            .flat_map(|w| {
                let machine_tag = w
                    .machine_id
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .map(|m| format!(" machine={m}"))
                    .unwrap_or_default();
                w.projects.iter().map(move |p| {
                    format!(
                        "- workspace={} projectId={} name={} cwd={}{}",
                        w.name, p.id, p.name, p.cwd, machine_tag
                    )
                })
            })
            .collect();
        let recent_chat_lines: Vec<String> = self
            .read_chat_history(Some(agent_key))
            .into_iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .filter_map(|e| {
                let role = e.data.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                let text = e
                    .data
                    .get("content")
                    .or_else(|| e.data.get("text"))
                    .and_then(|v| v.as_str())?
                    .trim();
                if text.is_empty() {
                    return None;
                }
                let clipped: String = text.chars().take(240).collect();
                let tid = e
                    .data
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .map(|id| format!(" taskId={id}"))
                    .unwrap_or_default();
                Some(format!("> - [{role}{tid}] {clipped}"))
            })
            .collect();
        let task_lines: Vec<String> = self
            .list_tasks(None)
            .into_iter()
            .take(12)
            .enumerate()
            .map(|(idx, t)| {
                let ts = if t.snapshot.updated_at.len() >= 16 {
                    t.snapshot.updated_at[..16].replace('T', " ")
                } else {
                    t.snapshot.updated_at.clone()
                };
                let weight = if idx == 0 {
                    "最近·高权重"
                } else if idx <= 2 {
                    "较近·中权重"
                } else {
                    "更早·低权重"
                };
                let t_proj = t
                    .snapshot
                    .project_id
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                format!(
                    "> - [{} | {} | projectId={} | {} | {:?}] {}",
                    weight, ts, t_proj, t.snapshot.task_id, t.snapshot.status, t.snapshot.title
                )
            })
            .collect();
        format!(
            "<intake-context-reference>\nAvailable Projects:\n{}\n\nRecent Conversation (for resolving references like \"刚才的任务\" / \"继续\"):\n{}\n\nHistorical Tasks (Reference Only, sorted newest first):\n{}\n</intake-context-reference>",
            if proj_lines.is_empty() {
                "(none)".into()
            } else {
                proj_lines.join("\n")
            },
            if recent_chat_lines.is_empty() {
                "(none)".into()
            } else {
                recent_chat_lines.join("\n")
            },
            if task_lines.is_empty() {
                "(none)".into()
            } else {
                task_lines.join("\n")
            },
        )
    }

    async fn run_real_intake(
        &self,
        agent_key: &str,
        text: &str,
        images: &[ImageAttachment],
    ) -> ha_operators::intake_op::IntakeParseResult {
        let is_ceo = ha_types::ConsoleAgentRole::from_agent_key(agent_key)
            == ha_types::ConsoleAgentRole::Ceo;
        let role_routing_rule = if is_ceo {
            "- CEO ROUTING DISCIPLINE: You are the Global Control Center Node CEO (`global:ceo`, a central coordination hub, NOT a concrete code project). Your job is to route project-scoped work to that project's Explicit Agent via `route_project`, NOT to execute project work on `global:implicit`. Check Available Projects, Recent Conversation, and Historical Tasks (especially their `projectId`). If the user's request targets, continues, reviews, commits, or follows up on work belonging to ANY registered project -> return {\"kind\":\"route_project\",\"projectId\":\"<id>\",\"directive\":\"...\",\"sessionTitle\":\"...\"}. Only use `dispatch` (which runs on `global:implicit`) for genuinely global or multi-project coordination that does not belong to a single registered project."
        } else {
            "- If request semantically refers to another registered workspace/project below -> {\"kind\":\"route_project\",\"projectId\":\"<id>\",\"directive\":\"...\",\"sessionTitle\":\"...\"}"
        };
        let static_sys = format!(
            "You are the Two-Tier Intake Router of HumanAgent ({agent_key}). Reply with JSON ONLY (no markdown fences, NEVER emit <tool_call>). ALWAYS include \"sessionTitle\": \"<4-14字简短中文会话/项目名>\" summarizing the current conversation/checkpoint topic.\n\
             PRIORITY RULE: The user's latest message is ALWAYS the top-priority command. Explicit/CEO agents support CONCURRENT multi-request dispatch: whenever the user sends a new or independent request (even while another task is running in the same project, or even if the message starts with \"继续...\"), default to `dispatch` so Explicit handles and dispatches it independently without hijacking unrelated running tasks.\n\
             {role_routing_rule}\n\
             - If request needs execution or routing/dispatch within this agent's own scope (DEFAULT for all actionable user requests) -> {{\"kind\":\"dispatch\",\"title\":\"...\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - Only if user explicitly asks to cancel/correct a specific running task's exact topic -> {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"steer\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If pure general Q&A with NO tool/file needed -> {{\"kind\":\"answer\",\"answer\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If required info missing -> {{\"kind\":\"relay\",\"question\":\"...\",\"sessionTitle\":\"...\"}}"
        );
        let dynamic_ref = self.build_intake_context_reference(agent_key);
        let (live_endpoint, live_provider_id, live_key_id) =
            match self.resolve_live_intake_endpoint_with_meta(agent_key).await {
                Ok(tuple) => tuple,
                Err(err_msg) => {
                    return ha_operators::intake_op::IntakeParseResult {
                        decision: ExplicitIntakeDecision::Answer { answer: err_msg },
                        session_title: None,
                    };
                }
            };
        let req = ModelRequest {
            endpoint: live_endpoint.clone(),
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: static_sys,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: dynamic_ref,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: text.to_string(),
                    images: images.to_vec(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ],
            tools: Vec::new(),
            stream: false,
            cache_key: Some(ha_operators::context_op::build_prompt_cache_key(
                Some(ha_types::project_id_from_agent_key(agent_key)),
                ha_types::ConsoleAgentRole::from_agent_key(agent_key),
                None,
                "intake",
            )),
            session_id: None,
        };
        let client = self.client.clone();
        let intake_res = ha_operators::retry_op::run_with_retry(
            3,
            2_000,
            |_| {
                let c = client.clone();
                let r = req.clone();
                async move {
                    let mut raw_text = String::new();
                    let mut usage: Option<ModelUsage> = None;
                    let mut err_opt: Option<ha_operators::retry_op::RetryError> = None;
                    invoke_model_codec(&c, &r, |evt| match evt {
                        ModelEvent::Completed { text: t, usage: u, .. } => {
                            raw_text = t;
                            usage = u;
                        }
                        ModelEvent::Error { code, message, retryable } => {
                            err_opt = Some(ha_operators::retry_op::RetryError {
                                code,
                                message,
                                retryable,
                            });
                        }
                        _ => {}
                    })
                    .await;
                    if let Some(e) = err_opt {
                        Err(e)
                    } else {
                        Ok((raw_text, usage))
                    }
                }
            },
            |_, _, _| {},
        )
        .await;
        let (raw_text, usage) = match intake_res {
            Ok(pair) => pair,
            Err(e) => {
                let now_utc = chrono::Utc::now();
                let sample_path = ha_operators::error_sample_op::save_error_sample(
                    &self.config.data_root,
                    ha_operators::error_sample_op::ErrorSampleRecord {
                        sample_id: format!(
                            "err-{}-{}",
                            now_utc.timestamp_millis(),
                            &uuid::Uuid::new_v4().simple().to_string()[..6]
                        ),
                        ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                        ts_ms: now_utc.timestamp_millis(),
                        phase: "intake".into(),
                        code: e.code.clone(),
                        message: e.message.clone(),
                        retryable: e.retryable,
                        provider_id: live_provider_id.clone(),
                        key_id: live_key_id.clone(),
                        model: live_endpoint.model.clone(),
                        task_id: None,
                        agent_key: Some(agent_key.to_string()),
                        project_id: Some(ha_types::project_id_from_agent_key(agent_key).to_string()),
                        tried_providers: vec![live_provider_id.clone()],
                        request_context: Some(json!({ "inputPreview": text.chars().take(400).collect::<String>() })),
                        raw_response_tail: Vec::new(),
                    },
                );
                let msg = format!(
                    "上游模型路由暂时失败（{}）：{}{}",
                    e.code,
                    e.message,
                    sample_path
                        .as_deref()
                        .map(|p| format!("\n错误样本已保存：{p}"))
                        .unwrap_or_default()
                );
                return ha_operators::intake_op::IntakeParseResult {
                    decision: ExplicitIntakeDecision::Answer { answer: msg },
                    session_title: None,
                };
            }
        };
        let parsed = ha_operators::intake_op::parse_intake_result(&raw_text, text);
        if self.save_success_logs_enabled() {
            let mut dbg = BTreeMap::new();
            dbg.insert(
                "requestId".into(),
                Value::String(self.next_hierarchical_request_id(agent_key, Some("s0"))),
            );
            dbg.insert("agentKey".into(), Value::String(agent_key.to_string()));
            dbg.insert("phase".into(), Value::String("intake".into()));
            dbg.insert("model".into(), Value::String(live_endpoint.model.clone()));
            dbg.insert("response".into(), json!({ "text": raw_text, "usage": usage }));
            let _ = self
                .store
                .append(&self.agent_debug_trace_path(agent_key), "debug.exchange", dbg);
        }
        parsed
    }
}
