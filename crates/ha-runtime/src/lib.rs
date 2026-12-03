use ha_config::{default_allowed_tools, role_system_prompt, KernelRuntimeConfig};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::intake_op::{parse_intake_decision, ExplicitIntakeDecision};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{
    task_acquire_lease_op, task_close_op, task_create_op, task_handoff_op, TaskCreateInput,
};
use ha_operators::tool_ops::{core_tool_definitions, run_tool_operator, ToolContext};
use ha_store::JsonlStore;
use ha_types::{
    AgentRuntimeStatus, CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, ImageAttachment,
    KernelError, MessageRole, ModelEvent, ModelMessage, ModelRequest, ModelUsage,
    ProjectConcurrencyConfig, SandboxMode, TaskSnapshot, TaskStage, TaskStatus, ToolCall,
    ToolDefinition,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::{broadcast, watch};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTask {
    #[serde(flatten)]
    pub snapshot: TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNode {
    pub key: String,
    pub role: String,
    pub name: String,
    pub live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_status: Option<AgentRuntimeStatus>,
    pub report_channel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default = "default_true_bool")]
    pub high_concurrency: bool,
    #[serde(default = "default_proj_max")]
    pub max_concurrency: usize,
    #[serde(default)]
    pub todos: Vec<String>,
    #[serde(default)]
    pub tickets: Vec<String>,
    #[serde(default)]
    pub bugs: Vec<String>,
    #[serde(default)]
    pub agents: Vec<AgentNode>,
}

fn default_true_bool() -> bool {
    true
}
fn default_proj_max() -> usize {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default)]
    pub projects: Vec<ProjectNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRegistry {
    #[serde(default)]
    pub global_projects: Vec<ProjectNode>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceNode>,
}

struct RuntimeState {
    tasks: HashMap<String, TaskSnapshot>,
    active: HashSet<String>,
    queue: VecDeque<String>,
    abort_txs: HashMap<String, watch::Sender<bool>>,
    project_overrides: HashMap<String, ProjectConcurrencyConfig>,
    workspaces: WorkspaceRegistry,
    sandbox_mode: SandboxMode,
}

pub struct KernelRuntime {
    pub config: KernelRuntimeConfig,
    pub store: JsonlStore,
    client: Client,
    state: RwLock<RuntimeState>,
    event_tx: broadcast::Sender<Value>,
    started_at: Instant,
}

impl KernelRuntime {
    pub fn new(config: KernelRuntimeConfig, skip_recovery: bool) -> Arc<Self> {
        let store = JsonlStore::new(&config.data_root);
        let (event_tx, _) = broadcast::channel(512);
        let workspaces = load_or_init_workspaces(&config);
        let sandbox_mode = config.sandbox.mode;
        let runtime = Arc::new(Self {
            config,
            store,
            client: Client::new(),
            state: RwLock::new(RuntimeState {
                tasks: HashMap::new(),
                active: HashSet::new(),
                queue: VecDeque::new(),
                abort_txs: HashMap::new(),
                project_overrides: HashMap::new(),
                workspaces,
                sandbox_mode,
            }),
            event_tx,
            started_at: Instant::now(),
        });
        runtime.load_and_recover(skip_recovery);
        runtime
    }

    pub fn list_workspaces(&self) -> WorkspaceRegistry {
        let mut reg = self.state.read().unwrap().workspaces.clone();
        let active_count = self.state.read().unwrap().active.len();
        for p in &mut reg.global_projects {
            for a in &mut p.agents {
                a.runtime_status = Some(if !a.live {
                    AgentRuntimeStatus::Offline
                } else if active_count > 0 && a.role == "implicit" {
                    AgentRuntimeStatus::Busy
                } else {
                    AgentRuntimeStatus::Idle
                });
            }
        }
        for w in &mut reg.workspaces {
            for p in &mut w.projects {
                for a in &mut p.agents {
                    a.runtime_status = Some(if !a.live {
                        AgentRuntimeStatus::Offline
                    } else {
                        AgentRuntimeStatus::Idle
                    });
                }
            }
        }
        reg
    }

    pub fn create_workspace(&self, name: &str, cwd: &str) -> WorkspaceNode {
        let ws_id = format!("ws-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let proj_id = format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let ws = WorkspaceNode {
            id: ws_id,
            name: name.to_string(),
            cwd: cwd.to_string(),
            projects: vec![make_project(&proj_id, &format!("{name} 项目"), cwd, false)],
        };
        let mut st = self.state.write().unwrap();
        st.workspaces.workspaces.push(ws.clone());
        save_workspaces(&self.config.data_root, &st.workspaces);
        ws
    }

    pub fn create_project(&self, ws_id: &str, name: &str) -> Result<ProjectNode, KernelError> {
        let proj_id = format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut st = self.state.write().unwrap();
        if ws_id == "global" {
            let p = make_project(&proj_id, name, &self.config.data_root.display().to_string(), true);
            st.workspaces.global_projects.push(p.clone());
            save_workspaces(&self.config.data_root, &st.workspaces);
            return Ok(p);
        }
        let ws = st
            .workspaces
            .workspaces
            .iter_mut()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let p = make_project(&proj_id, name, &ws.cwd, false);
        ws.projects.push(p.clone());
        save_workspaces(&self.config.data_root, &st.workspaces);
        Ok(p)
    }

    pub fn set_agent_live(&self, agent_key: &str, live: bool) -> bool {
        let mut st = self.state.write().unwrap();
        let mut changed = false;
        {
            let ws = &mut st.workspaces;
            for p in ws
                .global_projects
                .iter_mut()
                .chain(ws.workspaces.iter_mut().flat_map(|w| w.projects.iter_mut()))
            {
                if let Some(a) = p.agents.iter_mut().find(|a| a.key == agent_key) {
                    a.live = live;
                    a.runtime_status = Some(if live { AgentRuntimeStatus::Idle } else { AgentRuntimeStatus::Offline });
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            save_workspaces(&self.config.data_root, &st.workspaces);
        }
        changed
    }

    pub fn set_sandbox_mode(&self, mode: SandboxMode) -> SandboxMode {
        let mut st = self.state.write().unwrap();
        st.sandbox_mode = mode;
        mode
    }

    fn chat_path(&self, agent_key: Option<&str>) -> PathBuf {
        let key = agent_key.unwrap_or("gp-mvp:ceo");
        let safe: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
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
        self.broadcast_update("chat.message", json!({ "role": role, "agentKey": agent_key, "taskId": task_id }));
    }

    pub fn read_chat_history(&self, agent_key: Option<&str>) -> Vec<ha_types::JournalEntry> {
        self.store.replay(&self.chat_path(agent_key))
    }

    pub async fn receive_chat(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
    ) -> Result<Value, KernelError> {
        let eff_agent = agent_key.unwrap_or("gp-mvp:ceo");
        // Check if answering a waiting task
        let waiting_tid = task_id.map(ToString::to_string).or_else(|| {
            self.list_tasks(None)
                .into_iter()
                .find(|t| t.snapshot.status == TaskStatus::Waiting)
                .map(|t| t.snapshot.task_id)
        });
        if let Some(wtid) = waiting_tid {
            if self.get_task(&wtid).map(|t| t.snapshot.status == TaskStatus::Waiting).unwrap_or(false) {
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

        if self.config.provider_mode == "fake" {
            let is_simple_qa = (text.contains('?') || text.contains('？'))
                && !text.contains("[retry]")
                && !text.contains("[ask]");
            if is_simple_qa {
                let ans = format!("已直接回答：{text}");
                self.append_chat("assistant", &ans, Some(eff_agent), None, &[]);
                return Ok(json!({ "decision": { "kind": "answer", "answer": ans } }));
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
            let decision = self.run_real_intake(eff_agent, text, &images).await;
            match decision {
                ExplicitIntakeDecision::Answer { answer } => {
                    self.append_chat("assistant", &answer, Some(eff_agent), None, &[]);
                    return Ok(json!({ "decision": { "kind": "answer", "answer": answer } }));
                }
                ExplicitIntakeDecision::RouteProject { project_id, directive, .. } => {
                    let target_explicit = format!("{project_id}:explicit");
                    let target_implicit = format!("{project_id}:implicit");
                    let proj_cwd = self.find_project_cwd(&project_id);
                    let created = self.create_task(
                        TaskCreateInput {
                            title: directive.chars().take(60).collect(),
                            directive: directive.clone(),
                            project_id: Some(project_id.clone()),
                            creator_id: Some(target_explicit.clone()),
                            initial_owner: Some(target_implicit.clone()),
                            agent_key: Some(target_implicit),
                            workspace_cwd: proj_cwd,
                            images,
                            ..Default::default()
                        },
                        true,
                    )?;
                    self.append_chat(
                        "system",
                        &format!("已按项目/CWD 路由转交项目「{project_id}」执行 → 任务 {}", created.snapshot.task_id),
                        Some(eff_agent),
                        Some(&created.snapshot.task_id),
                        &[],
                    );
                    return Ok(json!({ "decision": { "kind": "route_project", "projectId": project_id }, "task": created }));
                }
                ExplicitIntakeDecision::RouteTask { task_id: target_tid, directive, .. } => {
                    if self.get_task(&target_tid).is_some() {
                        let t = self.steer_task(&target_tid, &directive, images).await?;
                        return Ok(json!({ "decision": { "kind": "steered", "taskId": target_tid }, "task": t }));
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
                    let _ = self.store.append(&self.store.journal_path(&created.snapshot.task_id), "task.waiting", m);
                    if let Some(r) = self.store.rebuild_task_snapshot(&created.snapshot.task_id) {
                        self.state.write().unwrap().tasks.insert(created.snapshot.task_id.clone(), r);
                    }
                    self.append_chat("assistant", &question, Some(eff_agent), Some(&created.snapshot.task_id), &[]);
                    return Ok(json!({ "decision": { "kind": "relay", "question": question }, "task": self.get_task(&created.snapshot.task_id) }));
                }
                ExplicitIntakeDecision::Dispatch { title, directive, target_agent_key } => {
                    let eff_target = target_agent_key.unwrap_or_else(|| {
                        if eff_agent.ends_with(":explicit") {
                            eff_agent.replace(":explicit", ":implicit")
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
                            images,
                            ..Default::default()
                        },
                        true,
                    )?;
                    return Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }));
                }
            }
        }

        let created = self.create_task(
            TaskCreateInput {
                title: text.chars().take(60).collect(),
                directive: text.to_string(),
                agent_key: Some(eff_agent.to_string()),
                images,
                ..Default::default()
            },
            true,
        )?;
        Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }))
    }

    fn find_project_cwd(&self, project_id: &str) -> Option<String> {
        let st = self.state.read().unwrap();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .find(|p| p.id == project_id)
            .map(|p| p.cwd.clone())
    }

    async fn run_real_intake(
        &self,
        agent_key: &str,
        text: &str,
        images: &[ImageAttachment],
    ) -> ExplicitIntakeDecision {
        let reg = self.list_workspaces();
        let proj_lines: Vec<String> = reg
            .workspaces
            .iter()
            .flat_map(|w| w.projects.iter())
            .map(|p| format!("- projectId={} name={} cwd={}", p.id, p.name, p.cwd))
            .collect();
        let task_lines: Vec<String> = self
            .list_tasks(None)
            .into_iter()
            .take(12)
            .map(|t| format!("- {} [{:?}] {}", t.snapshot.task_id, t.snapshot.status, t.snapshot.title))
            .collect();
        let sys = format!(
            "You are the Two-Tier Intake Router of HumanAgent ({agent_key}). Reply with JSON ONLY (no markdown fences, NEVER emit <tool_call>):\n\
             - If request belongs to a registered project -> {{\"kind\":\"route_project\",\"projectId\":\"<id>\",\"directive\":\"...\"}}\n\
             - If request corrects/steers an existing task -> {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"steer\",\"directive\":\"...\"}}\n\
             - If request needs workspace/code/audit/tool execution -> {{\"kind\":\"dispatch\",\"title\":\"...\",\"directive\":\"...\"}}\n\
             - If pure general Q&A with NO tool/file needed -> {{\"kind\":\"answer\",\"answer\":\"...\"}}\n\
             - If required info missing -> {{\"kind\":\"relay\",\"question\":\"...\"}}\n\n\
             Available Projects:\n{}\n\nRecent Tasks:\n{}",
            if proj_lines.is_empty() { "(none)".into() } else { proj_lines.join("\n") },
            if task_lines.is_empty() { "(none)".into() } else { task_lines.join("\n") },
        );
        let req = ModelRequest {
            endpoint: self.config.default_endpoint.clone(),
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: sys,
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
        let mut raw_text = String::new();
        let mut usage: Option<ModelUsage> = None;
        invoke_model_codec(&self.client, &req, |evt| {
            if let ModelEvent::Completed { text: t, usage: u, .. } = evt {
                raw_text = t;
                usage = u;
            }
        })
        .await;
        let decision = parse_intake_decision(&raw_text, text);
        let mut dbg = BTreeMap::new();
        dbg.insert("requestId".into(), Value::String(format!("req-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])));
        dbg.insert("agentKey".into(), Value::String(agent_key.to_string()));
        dbg.insert("phase".into(), Value::String("intake".into()));
        dbg.insert("model".into(), Value::String(self.config.default_endpoint.model.clone()));
        dbg.insert("response".into(), json!({ "text": raw_text, "usage": usage }));
        let _ = self.store.append(&self.agent_debug_trace_path(agent_key), "debug.exchange", dbg);
        decision
    }

    pub fn list_pending_memories(&self) -> Vec<Value> {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let entries = self.store.replay(&path);
        let mut removed = HashSet::new();
        let mut items: Vec<Value> = Vec::new();
        for e in entries {
            if matches!(e.kind.as_str(), "memory.approved" | "memory.removed") {
                if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                    removed.insert(id.to_string());
                }
            } else if e.kind == "memory.pending" {
                items.push(json!(e.data));
            }
        }
        items
            .into_iter()
            .filter(|v| v.get("id").and_then(|i| i.as_str()).map(|id| !removed.contains(id)).unwrap_or(true))
            .collect()
    }

    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        let kind = if approved { "memory.approved" } else { "memory.removed" };
        self.store.append(&path, kind, m).is_ok()
    }

    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let mut st = self.state.write().unwrap();
        st.queue.retain(|id| id != task_id);
        st.active.remove(task_id);
        let existed = st.tasks.remove(task_id).is_some();
        let _ = std::fs::remove_dir_all(self.store.task_dir(task_id));
        existed
    }

    pub fn remove_chat_seq(&self, agent_key: &str, seq: u64) -> bool {
        let path = self.chat_path(Some(agent_key));
        let kept: Vec<_> = self.store.replay(&path).into_iter().filter(|e| e.seq != seq).collect();
        let content = kept
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, if content.is_empty() { String::new() } else { format!("{content}\n") }).is_ok()
    }

    pub fn add_project_board_item(&self, agent_key: &str, item: &str, is_ticket: bool) -> bool {
        let proj_id = agent_key.split(':').next().unwrap_or("gp-mvp");
        let mut st = self.state.write().unwrap();
        let mut changed = false;
        {
            let ws = &mut st.workspaces;
            for p in ws
                .global_projects
                .iter_mut()
                .chain(ws.workspaces.iter_mut().flat_map(|w| w.projects.iter_mut()))
            {
                if p.id == proj_id {
                    if is_ticket {
                        p.tickets.push(item.to_string());
                    } else {
                        p.todos.push(item.to_string());
                    }
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            save_workspaces(&self.config.data_root, &st.workspaces);
        }
        changed
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    fn broadcast_update(&self, kind: &str, payload: Value) {
        let _ = self.event_tx.send(json!({ "kind": kind, "data": payload }));
    }

    /// Deterministic single-pass startup recovery (never double-recovers).
    fn load_and_recover(self: &Arc<Self>, skip_recovery: bool) {
        let task_ids = self.store.list_task_ids();
        let mut to_enqueue = Vec::new();
        for tid in task_ids {
            let Some(mut snap) = self.store.rebuild_task_snapshot(&tid) else {
                continue;
            };
            let needs_recovery = !skip_recovery
                && snap.stage != Some(TaskStage::Closed)
                && !snap.status.is_terminal()
                && snap.status != TaskStatus::Waiting
                && snap.status != TaskStatus::ReadyForReview
                && (snap.active_lease.is_some()
                    || matches!(snap.status, TaskStatus::Running | TaskStatus::Queued));
            if needs_recovery {
                let holder = snap
                    .current_owner
                    .clone()
                    .filter(|o| o != "user")
                    .or_else(|| snap.agent_key.clone())
                    .unwrap_or_else(|| "gp-mvp:ceo".to_string());
                if let Ok(recovered) =
                    task_acquire_lease_op(&self.store, &tid, &holder, snap.owner_epoch, true)
                {
                    snap = recovered;
                    to_enqueue.push(tid.clone());
                }
            }
            self.state.write().unwrap().tasks.insert(tid, snap);
        }
        for tid in to_enqueue {
            self.state.write().unwrap().queue.push_back(tid);
        }
        if !skip_recovery && tokio::runtime::Handle::try_current().is_ok() {
            self.drain_queue();
        }
    }

    pub fn get_project_concurrency(&self, project_id: Option<&str>) -> ProjectConcurrencyConfig {
        let global_max = self.config.max_concurrent_tasks.max(1);
        if let Some(pid) = project_id {
            if let Some(ov) = self.state.read().unwrap().project_overrides.get(pid) {
                return ProjectConcurrencyConfig {
                    high_concurrency: ov.high_concurrency,
                    max_concurrency: ov.max_concurrency.clamp(1, global_max),
                };
            }
            if let Some(cfg) = self.config.project_concurrency.get(pid) {
                return ProjectConcurrencyConfig {
                    high_concurrency: cfg.high_concurrency,
                    max_concurrency: cfg.max_concurrency.clamp(1, global_max),
                };
            }
        }
        ProjectConcurrencyConfig {
            high_concurrency: self.config.default_project_high_concurrency,
            max_concurrency: self.config.default_project_max_concurrency.clamp(1, global_max),
        }
    }

    pub fn set_project_concurrency(
        &self,
        project_id: &str,
        high_concurrency: Option<bool>,
        max_concurrency: Option<usize>,
    ) -> ProjectConcurrencyConfig {
        let mut cur = self.get_project_concurrency(Some(project_id));
        if let Some(h) = high_concurrency {
            cur.high_concurrency = h;
        }
        if let Some(m) = max_concurrency {
            cur.max_concurrency = m.clamp(1, self.config.max_concurrent_tasks.max(1));
        }
        self.state
            .write()
            .unwrap()
            .project_overrides
            .insert(project_id.to_string(), cur.clone());
        cur
    }

    /// Framework-authoritative task projection: `active` & `queue` override any stale journal state.
    pub fn project_task(&self, snap: &TaskSnapshot) -> ProjectedTask {
        let st = self.state.read().unwrap();
        let is_active = st.active.contains(&snap.task_id) && snap.status != TaskStatus::Waiting;
        let is_queued = st.queue.iter().any(|id| id == &snap.task_id) && !is_active;
        let mut effective = snap.clone();
        if is_active {
            effective.status = TaskStatus::Running;
        } else if is_queued {
            effective.status = TaskStatus::Queued;
        } else if effective.status == TaskStatus::Running {
            effective.status = TaskStatus::Stopped;
        }
        let runtime_status = if is_active {
            AgentRuntimeStatus::Busy
        } else if is_queued
            || matches!(
                effective.status,
                TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
            )
        {
            AgentRuntimeStatus::Idle
        } else {
            AgentRuntimeStatus::Offline
        };
        let semantic_stage = to_semantic_stage(effective.status, effective.stage).to_string();
        ProjectedTask {
            snapshot: effective,
            runtime_status,
            semantic_stage,
        }
    }

    pub fn list_tasks(&self, project_id: Option<&str>) -> Vec<ProjectedTask> {
        let snaps: Vec<TaskSnapshot> = self
            .state
            .read()
            .unwrap()
            .tasks
            .values()
            .filter(|t| project_id.is_none() || t.project_id.as_deref() == project_id)
            .cloned()
            .collect();
        let mut out: Vec<ProjectedTask> = snaps.iter().map(|s| self.project_task(s)).collect();
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    pub fn get_task(&self, task_id: &str) -> Option<ProjectedTask> {
        let snap = self.state.read().unwrap().tasks.get(task_id).cloned()?;
        Some(self.project_task(&snap))
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = task_create_op(&self.store, input)?;
        let tid = snap.task_id.clone();
        self.state.write().unwrap().tasks.insert(tid.clone(), snap.clone());
        self.broadcast_update("task.created", json!({ "taskId": tid }));
        if auto_dispatch {
            self.enqueue(&tid)?;
        }
        Ok(self.get_task(&tid).unwrap())
    }

    pub fn enqueue(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        {
            let mut st = self.state.write().unwrap();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if st.active.contains(task_id) || st.queue.iter().any(|id| id == task_id) {
                return Ok(());
            }
            let _ = self.store.append(&self.store.journal_path(task_id), "task.queued", BTreeMap::new());
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                st.tasks.insert(task_id.to_string(), rebuilt);
            }
            st.queue.push_back(task_id.to_string());
        }
        self.drain_queue();
        Ok(())
    }

    pub async fn stop_task(&self, task_id: &str, reason: &str) -> Result<ProjectedTask, KernelError> {
        let tx_opt = {
            let mut st = self.state.write().unwrap();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            st.queue.retain(|id| id != task_id);
            st.active.remove(task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send(true);
        }
        let turn_count = self
            .state
            .read()
            .unwrap()
            .tasks
            .get(task_id)
            .map(|t| t.turn_count)
            .unwrap_or(0);
        commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: "stopped".into(),
                summary: format!("stopped ({reason})"),
                turn_count,
                compressed: None,
                recovery_state: None,
            },
        )?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update("task.stopped", json!({ "taskId": task_id, "reason": reason }));
        Ok(self.get_task(task_id).unwrap())
    }

    /// Steers a running or stopped task to a corrected goal and immediately resumes execution.
    pub async fn steer_task(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<ProjectedTask, KernelError> {
        let _ = self.stop_task(task_id, "steered").await?;
        let mut upd = BTreeMap::new();
        upd.insert("directive".into(), Value::String(corrected_directive.to_string()));
        upd.insert("progressNote".into(), Value::String(format!("Steer 纠偏：{}", corrected_directive.chars().take(120).collect::<String>())));
        upd.insert("stage".into(), Value::String("executing".into()));
        self.store.append(&self.store.journal_path(task_id), "task.updated", upd)?;

        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(corrected_directive.to_string()));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(&images) {
                inp.insert("images".into(), v);
            }
        }
        self.store.append(&self.store.journal_path(task_id), "task.input", inp)?;

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let epoch = rebuilt.owner_epoch;
            let owner = rebuilt.agent_key.clone().unwrap_or_else(|| "gp-mvp:ceo".into());
            let _ = task_handoff_op(
                &self.store,
                task_id,
                "explicit",
                &owner,
                epoch,
                TaskStage::Executing,
                Some("steered"),
                Some(corrected_directive),
            );
            if let Some(r2) = self.store.rebuild_task_snapshot(task_id) {
                self.state.write().unwrap().tasks.insert(task_id.to_string(), r2);
            }
        }
        self.enqueue(task_id)?;
        Ok(self.get_task(task_id).unwrap())
    }

    /// DAG `depends_on` + two-level (global & per-project) concurrency scheduler.
    fn drain_queue(self: &Arc<Self>) {
        loop {
            let next_task_id = {
                let mut st = self.state.write().unwrap();
                if st.active.len() >= self.config.max_concurrent_tasks || st.queue.is_empty() {
                    None
                } else {
                    let mut chosen_idx = None;
                    for (idx, tid) in st.queue.iter().enumerate() {
                        let Some(snap) = st.tasks.get(tid) else { continue };
                        // DAG depends_on check
                        let deps_ok = snap.depends_on.iter().all(|dep_id| {
                            st.tasks
                                .get(dep_id)
                                .map(|d| d.status == TaskStatus::Succeeded)
                                .unwrap_or(false)
                        });
                        if !deps_ok {
                            continue;
                        }
                        // Per-project max_concurrency check
                        if let Some(pid) = snap.project_id.as_deref() {
                            let proj_limit = self
                                .config
                                .project_concurrency
                                .get(pid)
                                .map(|c| c.max_concurrency)
                                .or_else(|| st.project_overrides.get(pid).map(|c| c.max_concurrency))
                                .unwrap_or(self.config.default_project_max_concurrency)
                                .clamp(1, self.config.max_concurrent_tasks);
                            let proj_busy = st
                                .active
                                .iter()
                                .filter(|aid| {
                                    st.tasks
                                        .get(*aid)
                                        .and_then(|t| t.project_id.as_deref())
                                        == Some(pid)
                                })
                                .count();
                            if proj_busy >= proj_limit {
                                continue;
                            }
                        }
                        chosen_idx = Some(idx);
                        break;
                    }
                    chosen_idx.and_then(|i| {
                        let tid = st.queue.remove(i)?;
                        st.active.insert(tid.clone());
                        Some(tid)
                    })
                }
            };
            let Some(tid) = next_task_id else { break };
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                rt.run_task(&tid).await;
                rt.drain_queue();
            });
        }
    }

    async fn run_task(self: &Arc<Self>, task_id: &str) {
        let (abort_tx, abort_rx) = watch::channel(false);
        let snap = {
            let mut st = self.state.write().unwrap();
            st.abort_txs.insert(task_id.to_string(), abort_tx);
            match st.tasks.get(task_id).cloned() {
                Some(s) => s,
                None => return,
            }
        };

        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| "gp-mvp:ceo".into());
        if let Ok(leased) = task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), leased);
        }
        let _ = self.store.append(&self.store.journal_path(task_id), "task.started", {
            let mut m = BTreeMap::new();
            m.insert("holder".into(), Value::String(holder.clone()));
            m
        });
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update("task.started", json!({ "taskId": task_id }));

        // Hierarchical 100-checkpoint / 80%-context index maintenance
        let _ = self.store.ensure_hierarchical_checkpoint_index(
            task_id,
            0,
            self.config.context_window_tokens,
        );

        let ws_root = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        if self.config.provider_mode == "fake" {
            if snap.directive.contains("[ask]") {
                let mut m = BTreeMap::new();
                m.insert("question".into(), Value::String("请确认输出格式".into()));
                m.insert("proxyAgent".into(), Value::String(holder.clone()));
                let _ = self.store.append(&self.store.journal_path(task_id), "task.waiting", m);
            } else {
                if snap.directive.contains("[retry]") {
                    for attempt in 1..=2u64 {
                        let mut rm = BTreeMap::new();
                        rm.insert("attempt".into(), Value::from(attempt));
                        rm.insert("delayMs".into(), Value::from(10u64));
                        rm.insert("error".into(), Value::String("transient 429".into()));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.retry", rm);
                    }
                }
                let summary = format!("已完成指令：{}", snap.directive);
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "succeeded".into(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count + 1,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(snap.title.clone()),
                            process: Some(if snap.directive.contains("[retry]") {
                                "已自动退避重试 2 次并完成".into()
                            } else {
                                "rust-fake-provider".into()
                            }),
                            result: Some(summary.clone()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: Vec::new(),
                        }),
                        recovery_state: None,
                    },
                );
                let _ = task_close_op(&self.store, task_id, "admin", &[], "succeeded", Some(&summary));
            }
        } else {
            let role = if holder.ends_with(":ceo") {
                ConsoleAgentRole::Ceo
            } else if holder.ends_with(":explicit") {
                ConsoleAgentRole::Explicit
            } else if holder.ends_with(":memory") {
                ConsoleAgentRole::Memory
            } else {
                ConsoleAgentRole::Implicit
            };
            let allowed = default_allowed_tools(role);
            let tools: Vec<ToolDefinition> = core_tool_definitions()
                .into_iter()
                .filter(|t| allowed.contains(&t.name.as_str()))
                .collect();

            let mut messages = vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: role_system_prompt(role),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: snap.directive.clone(),
                    images: snap.images.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ];

            let endpoint = snap
                .provider_id
                .as_deref()
                .and_then(|pid| self.config.providers.get(pid))
                .cloned()
                .unwrap_or_else(|| self.config.default_endpoint.clone());

            let cache_key = Some(format!("ha-task-{task_id}"));
            let debug_path = self.agent_debug_trace_path(&holder);
            let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();

            loop {
                if *abort_rx.borrow() {
                    break;
                }
                let req = ModelRequest {
                    endpoint: endpoint.clone(),
                    messages: messages.clone(),
                    tools: tools.clone(),
                    stream: true,
                    cache_key: cache_key.clone(),
                };
                let client = self.client.clone();
                let res = run_with_retry(
                    10,
                    500,
                    |_| {
                        let c = client.clone();
                        let r = req.clone();
                        async move {
                            let mut text = String::new();
                            let mut calls: Vec<ToolCall> = Vec::new();
                            let mut usage: Option<ModelUsage> = None;
                            let mut err_opt: Option<RetryError> = None;
                            invoke_model_codec(&c, &r, |evt| match evt {
                                ModelEvent::Completed { text: t, tool_calls, usage: u } => {
                                    text = t;
                                    calls = tool_calls;
                                    usage = u;
                                }
                                ModelEvent::Error { code, message, retryable } => {
                                    err_opt = Some(RetryError { code, message, retryable });
                                }
                                _ => {}
                            })
                            .await;
                            if let Some(e) = err_opt {
                                Err(e)
                            } else {
                                Ok((text, calls, usage))
                            }
                        }
                    },
                    |attempt, delay_ms, err| {
                        let mut rm = BTreeMap::new();
                        rm.insert("attempt".into(), Value::from(attempt as u64));
                        rm.insert("delayMs".into(), Value::from(delay_ms));
                        rm.insert("error".into(), Value::String(err.message.clone()));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.retry", rm);
                    },
                )
                .await;

                match res {
                    Ok((text, tool_calls, usage)) => {
                        let req_id = format!("req-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                        let cache_hit = usage.as_ref().and_then(|u| match (u.input_tokens, u.cached_input_tokens) {
                            (Some(i), Some(c)) if i > 0 => Some(((c as f64 / i as f64) * 1000.0).round() / 10.0),
                            _ => None,
                        });
                        let mut dbg_data = BTreeMap::new();
                        dbg_data.insert("requestId".into(), Value::String(req_id));
                        dbg_data.insert("taskId".into(), Value::String(task_id.to_string()));
                        dbg_data.insert("agentKey".into(), Value::String(holder.clone()));
                        dbg_data.insert("phase".into(), Value::String("execution".into()));
                        dbg_data.insert("model".into(), Value::String(endpoint.model.clone()));
                        dbg_data.insert(
                            "request".into(),
                            json!({ "messages": messages, "tools": tools }),
                        );
                        dbg_data.insert(
                            "response".into(),
                            json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit }),
                        );
                        let _ = self.store.append(&debug_path, "debug.exchange", dbg_data);

                        if !text.is_empty() {
                            let mut tm = BTreeMap::new();
                            tm.insert("text".into(), Value::String(text.clone()));
                            let _ = self.store.append(&self.store.journal_path(task_id), "model.text", tm);
                        }

                        messages.push(ModelMessage {
                            role: MessageRole::Assistant,
                            content: text.clone(),
                            images: Vec::new(),
                            tool_calls: tool_calls.clone(),
                            tool_call_id: None,
                        });
                        if tool_calls.is_empty() {
                            let summary: String = text.chars().take(240).collect();
                            let _ = commit_checkpoint(
                                &self.store,
                                task_id,
                                CommitCheckpointInput {
                                    outcome: "succeeded".into(),
                                    summary: summary.clone(),
                                    turn_count: snap.turn_count + 1,
                                    compressed: Some(CompressedCheckpoint {
                                        summary: summary.clone(),
                                        purpose: Some(snap.title.clone()),
                                        process: Some("rust-execution".into()),
                                        result: Some(text.clone()),
                                        key_facts: Vec::new(),
                                        artifacts: Vec::new(),
                                        file_changes: turn_file_changes.clone(),
                                    }),
                                    recovery_state: None,
                                },
                            );
                            if !text.trim().is_empty() {
                                self.append_chat("assistant", &text, Some(&holder), Some(task_id), &[]);
                            }
                            break;
                        }
                        let tctx = ToolContext {
                            task_id,
                            agent_key: snap.agent_key.as_deref(),
                            workspace_root: &ws_root,
                            logs_root: Some(&self.config.logs_root),
                            sandbox: &self.config.sandbox,
                        };
                        let mut turn_ended = false;
                        for call in &tool_calls {
                            if *abort_rx.borrow() {
                                break;
                            }
                            let mut cm = BTreeMap::new();
                            cm.insert("callId".into(), Value::String(call.call_id.clone()));
                            cm.insert("name".into(), Value::String(call.name.clone()));
                            cm.insert("arguments".into(), json!(call.arguments));
                            let _ = self.store.append(&self.store.journal_path(task_id), "tool.call", cm);

                            let tr = if let Some(kernel_tr) = self.handle_kernel_tool(task_id, &snap, &holder, call, &turn_file_changes) {
                                if call.name == "turn.end" || call.name == "ask.user" {
                                    turn_ended = true;
                                }
                                kernel_tr
                            } else {
                                let res = run_tool_operator(&tctx, call).await;
                                if let Some(fc) = res.semantic.as_ref().and_then(|s| s.file_change.clone()) {
                                    turn_file_changes.push(fc);
                                }
                                res
                            };

                            let mut rm = BTreeMap::new();
                            rm.insert("callId".into(), Value::String(tr.call_id.clone()));
                            rm.insert("name".into(), Value::String(tr.name.clone()));
                            rm.insert("ok".into(), Value::Bool(tr.ok));
                            rm.insert("output".into(), Value::String(tr.output.clone()));
                            let _ = self.store.append(&self.store.journal_path(task_id), "tool.result", rm.clone());
                            let _ = self.store.append(&self.store.trace_path(task_id), "tool.completed", rm);
                            self.broadcast_update("tool.completed", json!({ "taskId": task_id, "name": tr.name }));

                            messages.push(ModelMessage {
                                role: MessageRole::Tool,
                                content: tr.output,
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: Some(call.call_id.clone()),
                            });
                            if turn_ended {
                                break;
                            }
                        }
                        if turn_ended {
                            break;
                        }
                    }
                    Err(err) => {
                        let mut m = BTreeMap::new();
                        m.insert("code".into(), Value::String(err.code));
                        m.insert("message".into(), Value::String(err.message));
                        m.insert("retryable".into(), Value::Bool(err.retryable));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.error", m);
                        break;
                    }
                }
            }
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), rebuilt);
        }
        {
            let mut st = self.state.write().unwrap();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    pub fn agent_debug_trace_path(&self, agent_key: &str) -> PathBuf {
        let safe: String = agent_key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
            .collect();
        self.config.data_root.join("debug").join(format!("{safe}.trace.jsonl"))
    }

    fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
    ) -> Option<ha_types::ToolResult> {
        let ok = |out: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: out,
            semantic: None,
        };
        let err = |msg: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg,
            semantic: None,
        };
        match call.name.as_str() {
            "scope.status" => {
                let pid = call.arguments.get("projectId").and_then(|v| v.as_str()).or(snap.project_id.as_deref());
                Some(ok(self.scope_status(holder, pid).to_string()))
            }
            "board.read" | "session.list" => {
                let pid = call.arguments.get("projectId").and_then(|v| v.as_str()).or(snap.project_id.as_deref());
                Some(ok(json!({ "projectId": pid, "tasks": self.list_tasks(pid) }).to_string()))
            }
            "checkpoint.read" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                let layers = self.store.get_checkpoint_index_layers(tid);
                let ckpts = self.get_task(tid).map(|t| t.snapshot.checkpoints).unwrap_or_default();
                Some(ok(json!({ "taskId": tid, "indexLayers": layers, "checkpoints": ckpts }).to_string()))
            }
            "task.inspect" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                match self.get_task(tid) {
                    Some(t) => Some(ok(json!(t).to_string())),
                    None => Some(err(format!("unknown task: {tid}"))),
                }
            }
            "task.create" => {
                let title = call.arguments.get("title").and_then(|v| v.as_str()).unwrap_or("子任务").to_string();
                let directive = call.arguments.get("directive").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let to_agent = call.arguments.get("toAgentKey").and_then(|v| v.as_str()).map(ToString::to_string).or_else(|| Some(holder.to_string()));
                let depends_on = call.arguments.get("dependsOn").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect()).unwrap_or_default();
                let write_scope = call.arguments.get("writeScope").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect()).unwrap_or_default();
                match self.create_task(
                    TaskCreateInput {
                        title,
                        directive,
                        project_id: snap.project_id.clone(),
                        parent_task_id: Some(task_id.to_string()),
                        creator_id: Some(holder.to_string()),
                        initial_owner: to_agent.clone(),
                        agent_key: to_agent,
                        workspace_cwd: snap.workspace_cwd.clone(),
                        depends_on,
                        write_scope,
                        ..Default::default()
                    },
                    true,
                ) {
                    Ok(c) => Some(ok(json!(c).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.handoff" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                let to = call.arguments.get("toOwner").and_then(|v| v.as_str()).unwrap_or("gp-mvp:ceo");
                let stage: TaskStage = call.arguments.get("stage").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(TaskStage::ReadyForReview);
                let reason = call.arguments.get("reason").and_then(|v| v.as_str());
                let epoch = self.get_task(tid).map(|t| t.snapshot.owner_epoch).unwrap_or(1);
                match task_handoff_op(&self.store, tid, holder, to, epoch, stage, reason, None) {
                    Ok(s) => Some(ok(json!(s).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.close" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                let outcome = call.arguments.get("outcome").and_then(|v| v.as_str()).unwrap_or("succeeded");
                let summary = call.arguments.get("summary").and_then(|v| v.as_str());
                match task_close_op(&self.store, tid, holder, &[], outcome, summary) {
                    Ok(s) => Some(ok(json!(s).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ask.user" => {
                let q = call.arguments.get("question").and_then(|v| v.as_str()).unwrap_or("请补充信息");
                let mut m = BTreeMap::new();
                m.insert("question".into(), Value::String(q.to_string()));
                m.insert("proxyAgent".into(), Value::String(holder.to_string()));
                let _ = self.store.append(&self.store.journal_path(task_id), "task.waiting", m);
                Some(ok(json!({ "waiting": true, "question": q }).to_string()))
            }
            "turn.end" => {
                let outcome = call.arguments.get("outcome").and_then(|v| v.as_str()).unwrap_or("succeeded").to_string();
                let summary = call.arguments.get("summary").and_then(|v| v.as_str()).unwrap_or("已完成").to_string();
                let user_summary = call.arguments.get("userSummary").and_then(|v| v.as_str()).unwrap_or(&summary).to_string();
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: outcome.clone(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count + 1,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: call.arguments.get("purpose").and_then(|v| v.as_str()).map(ToString::to_string),
                            process: call.arguments.get("process").and_then(|v| v.as_str()).map(ToString::to_string),
                            result: call.arguments.get("result").and_then(|v| v.as_str()).map(ToString::to_string),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: turn_file_changes.to_vec(),
                        }),
                        recovery_state: None,
                    },
                );
                if !user_summary.trim().is_empty() {
                    self.append_chat("assistant", &user_summary, Some(holder), Some(task_id), &[]);
                }
                Some(ok(json!({ "committed": true, "outcome": outcome }).to_string()))
            }
            _ => None,
        }
    }

    pub fn runtime_status(&self) -> Value {
        let st = self.state.read().unwrap();
        let tasks = self.list_tasks(None);
        json!({
            "ok": true,
            "engine": "rust",
            "uptimeMs": self.started_at.elapsed().as_millis() as u64,
            "activeCount": st.active.len(),
            "queuedCount": st.queue.len(),
            "maxConcurrent": self.config.max_concurrent_tasks,
            "maxConcurrentTasks": self.config.max_concurrent_tasks,
            "contextWindowTokens": self.config.context_window_tokens,
            "sandboxMode": self.config.sandbox.mode,
            "tasks": tasks,
        })
    }

    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let tasks = self.list_tasks(project_id);
        let proj_cfg = self.get_project_concurrency(project_id);
        let st = self.state.read().unwrap();
        let global_busy = st.active.len();
        let project_busy = tasks
            .iter()
            .filter(|t| t.runtime_status == AgentRuntimeStatus::Busy)
            .count();
        let global_free = self.config.max_concurrent_tasks.saturating_sub(global_busy);
        let project_free = proj_cfg.max_concurrency.saturating_sub(project_busy);
        let available_slots = global_free.min(project_free);
        json!({
            "scope": project_id.unwrap_or("global"),
            "callerAgentKey": caller_agent_key,
            "tasksSummary": {
                "total": tasks.len(),
                "running": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Running).count(),
                "queued": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Queued).count(),
                "succeeded": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Succeeded).count(),
                "stopped": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Stopped).count(),
                "failed": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Failed).count(),
            },
            "tasks": tasks,
            "resources": {
                "globalMaxConcurrency": self.config.max_concurrent_tasks,
                "projectMaxConcurrency": proj_cfg.max_concurrency,
                "highConcurrency": proj_cfg.high_concurrency,
                "globalBusyCount": global_busy,
                "projectBusyCount": project_busy,
                "availableSlots": available_slots,
            },
            "contextWindowTokens": self.config.context_window_tokens,
        })
    }
}

fn make_project(id: &str, name: &str, cwd: &str, is_global: bool) -> ProjectNode {
    let agents = if is_global {
        vec![AgentNode {
            key: format!("{id}:ceo"),
            role: "ceo".into(),
            name: "CEO".into(),
            live: true,
            runtime_status: Some(AgentRuntimeStatus::Idle),
            report_channel: "全局控制台".into(),
        }]
    } else {
        vec![
            AgentNode {
                key: format!("{id}:explicit"),
                role: "explicit".into(),
                name: "显式 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                report_channel: "工作区主会话".into(),
            },
            AgentNode {
                key: format!("{id}:implicit"),
                role: "implicit".into(),
                name: "隐式 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                report_channel: "内部执行队列".into(),
            },
            AgentNode {
                key: format!("{id}:memory"),
                role: "memory".into(),
                name: "记忆 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                report_channel: "独立记忆通道".into(),
            },
        ]
    };
    ProjectNode {
        id: id.into(),
        name: name.into(),
        cwd: cwd.into(),
        high_concurrency: true,
        max_concurrency: 8,
        todos: vec!["待拆解".into()],
        tickets: vec!["待建档".into()],
        bugs: vec!["暂无".into()],
        agents,
    }
}

fn load_or_init_workspaces(cfg: &KernelRuntimeConfig) -> WorkspaceRegistry {
    let path = cfg.data_root.join("workspaces.json");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(reg) = serde_json::from_str::<WorkspaceRegistry>(&raw) {
            if !reg.global_projects.is_empty() {
                return reg;
            }
        }
    }
    let reg = WorkspaceRegistry {
        global_projects: vec![make_project(
            "gp-mvp",
            "全局 MVP 总控",
            &cfg.data_root.display().to_string(),
            true,
        )],
        workspaces: Vec::new(),
    };
    save_workspaces(&cfg.data_root, &reg);
    reg
}

fn save_workspaces(data_root: &std::path::Path, reg: &WorkspaceRegistry) {
    let _ = std::fs::create_dir_all(data_root);
    if let Ok(json) = serde_json::to_string_pretty(reg) {
        let _ = std::fs::write(data_root.join("workspaces.json"), json);
    }
}

fn to_semantic_stage(status: TaskStatus, stage: Option<TaskStage>) -> &'static str {
    if status == TaskStatus::ReadyForReview || stage == Some(TaskStage::ReadyForReview) {
        return "待创建者验收";
    }
    match status {
        TaskStatus::Created | TaskStatus::Queued => "已入队等待执行",
        TaskStatus::Running => "发出请求等待响应",
        TaskStatus::Waiting => "等待补充信息",
        TaskStatus::Blocked => "受阻待显式协调",
        TaskStatus::Stopped => "已收拢停止",
        TaskStatus::Succeeded => "已完成",
        TaskStatus::Failed => "执行失败",
        TaskStatus::ReadyForReview => "待创建者验收",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn executes_dag_depends_on_in_order_and_reports_framework_status() {
        let dir = std::env::temp_dir().join(format!("ha-rt-test-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let t1 = rt
            .create_task(
                TaskCreateInput {
                    title: "step-1".into(),
                    directive: "first".into(),
                    project_id: Some("p1".into()),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let t2 = rt
            .create_task(
                TaskCreateInput {
                    title: "step-2".into(),
                    directive: "second".into(),
                    project_id: Some("p1".into()),
                    depends_on: vec![t1.snapshot.task_id.clone()],
                    ..Default::default()
                },
                true,
            )
            .unwrap();

        for _ in 0..40 {
            if rt.get_task(&t2.snapshot.task_id).unwrap().snapshot.status == TaskStatus::Succeeded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(rt.get_task(&t1.snapshot.task_id).unwrap().snapshot.status, TaskStatus::Succeeded);
        assert_eq!(rt.get_task(&t2.snapshot.task_id).unwrap().snapshot.status, TaskStatus::Succeeded);
        let scope = rt.scope_status("p1:explicit", Some("p1"));
        assert_eq!(scope["contextWindowTokens"], 262_144);
        assert_eq!(scope["resources"]["highConcurrency"], true);
        assert_eq!(scope["resources"]["projectMaxConcurrency"], 8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
