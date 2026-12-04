use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::intake_op::ExplicitIntakeDecision;
use ha_operators::invoke_model_codec;
use ha_operators::task_ops::{task_close_op, TaskCreateInput};
use ha_types::{
    CompressedCheckpoint, ImageAttachment, KernelError, MessageRole, ModelEvent, ModelMessage,
    ModelRequest, ModelUsage, TaskStatus, DEFAULT_CEO_AGENT_KEY,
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

    pub fn read_chat_history(&self, agent_key: Option<&str>) -> Vec<ha_types::JournalEntry> {
        self.store
            .replay_tail(&self.chat_path(agent_key), 80, 512 * 1024)
    }

    pub fn remove_chat_seq(&self, agent_key: &str, seq: u64) -> bool {
        let path = self.chat_path(Some(agent_key));
        let kept: Vec<_> = self
            .store
            .replay(&path)
            .into_iter()
            .filter(|e| e.seq != seq)
            .collect();
        let content = kept
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .collect::<Vec<_>>()
            .join("\n");
        crate::workspace::write_file_atomic(
            &path,
            &if content.is_empty() {
                String::new()
            } else {
                format!("{content}\n")
            },
        )
        .is_ok()
    }

    pub fn fork_chat_from_seq(&self, agent_key: &str, seq: u64) -> bool {
        let path = self.chat_path(Some(agent_key));
        let kept: Vec<_> = self
            .store
            .replay(&path)
            .into_iter()
            .filter(|e| e.seq <= seq)
            .collect();
        let content = kept
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .collect::<Vec<_>>()
            .join("\n");
        crate::workspace::write_file_atomic(
            &path,
            &if content.is_empty() {
                String::new()
            } else {
                format!("{content}\n")
            },
        )
        .is_ok()
    }

    fn route_to_project_explicit(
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

    pub async fn receive_chat(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
    ) -> Result<Value, KernelError> {
        self.receive_chat_with_provider(text, agent_key, task_id, images, None)
            .await
    }

    pub async fn receive_chat_with_provider(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
        provider_id: Option<&str>,
    ) -> Result<Value, KernelError> {
        let chosen_provider = provider_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let eff_agent = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        // Scope implicit Waiting-task matching strictly to the current agent/project so a new chat
        // in Project B never hijacks an unrelated Waiting task in Project A.
        let waiting_tid = task_id.map(ToString::to_string).or_else(|| {
            self.list_tasks_for_agent(Some(eff_agent))
                .into_iter()
                .find(|t| t.snapshot.status == TaskStatus::Waiting)
                .map(|t| t.snapshot.task_id)
        });
        if let Some(wtid) = waiting_tid {
            if self
                .get_task(&wtid)
                .map(|t| t.snapshot.status == TaskStatus::Waiting)
                .unwrap_or(false)
            {
                self.append_chat("user", text, Some(eff_agent), Some(&wtid), &images);
                if self.config.provider_mode == "fake" {
                    let summary = format!("已根据补充信息完成任务：{text}");
                    let mut inp = BTreeMap::new();
                    inp.insert("text".into(), Value::String(text.to_string()));
                    let _ = self.store.append(&self.store.journal_path(&wtid), "task.input", inp);
                    let _ = commit_checkpoint(
                        &self.store,
                        &wtid,
                        CommitCheckpointInput {
                            outcome: "succeeded".into(),
                            summary: summary.clone(),
                            turn_count: 2,
                            compressed: Some(CompressedCheckpoint {
                                summary: summary.clone(),
                                purpose: Some("补充确认".into()),
                                process: Some("收到用户补充后继续执行".into()),
                                result: Some(summary.clone()),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: Vec::new(),
                            }),
                            recovery_state: None,
                        },
                    );
                    let _ = task_close_op(&self.store, &wtid, "admin", &[], "succeeded", Some(&summary));
                    if let Some(r) = self.store.rebuild_task_snapshot(&wtid) {
                        self.state.write().unwrap().tasks.insert(wtid.clone(), r);
                    }
                    self.broadcast_update("task.updated", json!({ "taskId": wtid }));
                    let t = self.get_task(&wtid).unwrap();
                    return Ok(json!({ "decision": { "kind": "resumed", "taskId": wtid }, "task": t }));
                }
                let t = self.steer_task(&wtid, text, images).await?;
                return Ok(json!({ "decision": { "kind": "resumed", "taskId": wtid }, "task": t }));
            }
        }

        self.append_chat("user", text, Some(eff_agent), task_id, &images);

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
                    directive,
                    ..
                } => {
                    return self.route_to_project_explicit(
                        eff_agent,
                        &project_id,
                        &directive,
                        images,
                        chosen_provider,
                    );
                }
                ExplicitIntakeDecision::RouteTask {
                    task_id: target_tid,
                    directive,
                    ..
                } => {
                    if self.get_task(&target_tid).is_some() {
                        let t = self.steer_task(&target_tid, &directive, images).await?;
                        return Ok(
                            json!({ "decision": { "kind": "steered", "taskId": target_tid }, "task": t }),
                        );
                    }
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
                    directive,
                    target_agent_key,
                } => {
                    let eff_role = ha_types::ConsoleAgentRole::from_agent_key(eff_agent);
                    // Hard CEO Boundary: CEO must NEVER bypass a registered project's Explicit Agent
                    // by dispatching project-specific work to `gp-mvp:implicit`.
                    if eff_role == ha_types::ConsoleAgentRole::Ceo {
                        if let Some(matched_pid) = self.match_registered_project_for_ceo(
                            &title,
                            &directive,
                            text,
                            target_agent_key.as_deref(),
                        ) {
                            return self.route_to_project_explicit(
                                eff_agent,
                                &matched_pid,
                                &directive,
                                images,
                                chosen_provider,
                            );
                        }
                    }
                    let eff_target = target_agent_key
                        .filter(|k| {
                            !matches!(
                                ha_types::ConsoleAgentRole::from_agent_key(k),
                                ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                            )
                        })
                        .unwrap_or_else(|| {
                            if matches!(eff_role, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit) {
                                ha_types::sibling_agent_key(eff_agent, ha_types::ConsoleAgentRole::Implicit)
                            } else {
                                eff_agent.to_string()
                            }
                        });
                    let proj_id = eff_target.split(':').next().map(ToString::to_string);
                    let proj_cwd = proj_id.as_deref().and_then(|pid| self.find_project_cwd(pid));
                    let created = self.create_task(
                        TaskCreateInput {
                            title,
                            directive,
                            project_id: proj_id,
                            creator_id: Some(eff_agent.to_string()),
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

        let eff_role = ha_types::ConsoleAgentRole::from_agent_key(eff_agent);
        if eff_role == ha_types::ConsoleAgentRole::Ceo {
            if let Some(matched_pid) = self.match_registered_project_for_ceo("", text, text, None) {
                return self.route_to_project_explicit(
                    eff_agent,
                    &matched_pid,
                    text,
                    images,
                    chosen_provider,
                );
            }
        }
        let fallback_target = if matches!(eff_role, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit) {
            ha_types::sibling_agent_key(eff_agent, ha_types::ConsoleAgentRole::Implicit)
        } else {
            eff_agent.to_string()
        };
        let created = self.create_task(
            TaskCreateInput {
                title: text.chars().take(60).collect(),
                directive: text.to_string(),
                creator_id: Some(eff_agent.to_string()),
                initial_owner: Some(fallback_target.clone()),
                agent_key: Some(fallback_target),
                provider_id: chosen_provider,
                images,
                ..Default::default()
            },
            true,
        )?;
        Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }))
    }

    async fn run_real_intake(
        &self,
        agent_key: &str,
        text: &str,
        images: &[ImageAttachment],
    ) -> ha_operators::intake_op::IntakeParseResult {
        let reg = self.list_workspaces();
        let proj_lines: Vec<String> = reg
            .workspaces
            .iter()
            .flat_map(|w| {
                w.projects.iter().map(move |p| {
                    format!(
                        "- workspace={} projectId={} name={} cwd={}",
                        w.name, p.id, p.name, p.cwd
                    )
                })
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
                    .unwrap_or("gp-mvp");
                format!(
                    "> - [{} | {} | projectId={} | {} | {:?}] {}",
                    weight, ts, t_proj, t.snapshot.task_id, t.snapshot.status, t.snapshot.title
                )
            })
            .collect();
        let static_sys = format!(
            "You are the Two-Tier Intake Router of HumanAgent ({agent_key}). Reply with JSON ONLY (no markdown fences, NEVER emit <tool_call>). ALWAYS include \"sessionTitle\": \"<4-14字简短中文会话/项目名>\" summarizing the current conversation/checkpoint topic.\n\
             PRIORITY RULE: The user's latest message is ALWAYS the top-priority command. The quoted Historical Tasks below are reference-only background (recency matters: newer items have higher weight; ignore unrelated older tasks).\n\
             - STRICT CEO PROJECT BOUNDARY: If you are `gp-mvp:ceo` and the request mentions OR continues a recent task belonging to ANY registered workspace/project below (match by workspace name, project name, cwd, obvious typo/abbreviation, or recent task's `projectId`), you MUST return {{\"kind\":\"route_project\",\"projectId\":\"<id>\",\"directive\":\"...\",\"sessionTitle\":\"...\"}} so that project's Explicit Agent receives it. NEVER return `dispatch` to `gp-mvp:implicit` for work belonging to a registered workspace/project!\n\
             - If request corrects/steers an existing task -> {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"steer\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If request needs workspace/code/audit/tool execution AND does not belong to any other registered project -> {{\"kind\":\"dispatch\",\"title\":\"...\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If pure general Q&A with NO tool/file needed -> {{\"kind\":\"answer\",\"answer\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If required info missing -> {{\"kind\":\"relay\",\"question\":\"...\",\"sessionTitle\":\"...\"}}"
        );
        let dynamic_ref = format!(
            "<intake-context-reference>\nAvailable Projects:\n{}\n\nHistorical Tasks (Reference Only, sorted newest first):\n{}\n</intake-context-reference>",
            if proj_lines.is_empty() {
                "(none)".into()
            } else {
                proj_lines.join("\n")
            },
            if task_lines.is_empty() {
                "(none)".into()
            } else {
                task_lines.join("\n")
            },
        );
        let req = ModelRequest {
            endpoint: self.config.default_endpoint.clone(),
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
            cache_key: Some(format!("ha-intake-{agent_key}")),
        };
        let client = self.client.clone();
        let intake_res = ha_operators::retry_op::run_with_retry(
            3,
            400,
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
                let msg = format!("上游模型路由暂时失败（{}）：{}", e.code, e.message);
                return ha_operators::intake_op::IntakeParseResult {
                    decision: ExplicitIntakeDecision::Answer { answer: msg },
                    session_title: None,
                };
            }
        };
        let parsed = ha_operators::intake_op::parse_intake_result(&raw_text, text);
        let mut dbg = BTreeMap::new();
        dbg.insert(
            "requestId".into(),
            Value::String(format!(
                "req-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            )),
        );
        dbg.insert("agentKey".into(), Value::String(agent_key.to_string()));
        dbg.insert("phase".into(), Value::String("intake".into()));
        dbg.insert(
            "model".into(),
            Value::String(self.config.default_endpoint.model.clone()),
        );
        dbg.insert("response".into(), json!({ "text": raw_text, "usage": usage }));
        let _ = self
            .store
            .append(&self.agent_debug_trace_path(agent_key), "debug.exchange", dbg);
        parsed
    }

    /// Deterministically checks whether a CEO intake directive/title targets any registered
    /// non-global workspace/project so CEO never accidentally dispatches project work to
    /// `gp-mvp:implicit` instead of that project's Explicit Agent.
    pub(crate) fn match_registered_project_for_ceo(
        &self,
        title: &str,
        directive: &str,
        raw_text: &str,
        target_agent_key: Option<&str>,
    ) -> Option<String> {
        let reg = self.list_workspaces();
        if let Some(target_key) = target_agent_key {
            let pid = ha_types::project_id_from_agent_key(target_key);
            if !pid.is_empty() && !ha_types::is_global_project(pid) {
                for w in &reg.workspaces {
                    if let Some(p) = w.projects.iter().find(|p| p.id == pid) {
                        return Some(p.id.clone());
                    }
                }
            }
        }
        let haystack = format!("{title}\n{directive}\n{raw_text}").to_lowercase();
        let mut best: Option<(usize, String)> = None;
        for w in &reg.workspaces {
            let ws_name = w.name.trim().to_lowercase();
            for p in &w.projects {
                if ha_types::is_global_project(&p.id) {
                    continue;
                }
                let mut candidates: Vec<String> = Vec::new();
                if ws_name.len() >= 3 {
                    candidates.push(ws_name.clone());
                }
                let pname = p.name.trim().to_lowercase();
                if pname.len() >= 3 {
                    candidates.push(pname);
                }
                let pid_lc = p.id.trim().to_lowercase();
                if pid_lc.len() >= 4 {
                    candidates.push(pid_lc);
                }
                let cwd_lc = p.cwd.trim().to_lowercase();
                if cwd_lc.len() >= 4 {
                    candidates.push(cwd_lc.clone());
                }
                if let Some(base) = std::path::Path::new(&p.cwd)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.trim().to_lowercase())
                {
                    if base.len() >= 3 {
                        candidates.push(base);
                    }
                }
                for tok in candidates {
                    if haystack.contains(&tok) {
                        let score = tok.len();
                        if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                            best = Some((score, p.id.clone()));
                        }
                    }
                }
            }
        }
        best.map(|(_, pid)| pid)
    }
}
