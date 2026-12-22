use super::*;
impl KernelRuntime {
    pub fn list_workspaces(&self) -> WorkspaceRegistry {
        let (mut reg, live_tasks, active_ids) = {
            let st = self.read_state();
            let mut reg = st.workspaces.clone();
            for p in &mut reg.global_projects {
                let conc = self.resolve_project_concurrency_in_state(&st, Some(&p.id));
                p.high_concurrency = conc.high_concurrency;
                p.max_concurrency = conc.max_concurrency;
                p.berserk_mode = conc.berserk_mode;
            }
            for w in &mut reg.workspaces {
                for p in &mut w.projects {
                    let conc = self.resolve_project_concurrency_in_state(&st, Some(&p.id));
                    p.high_concurrency = conc.high_concurrency;
                    p.max_concurrency = conc.max_concurrency;
                    p.berserk_mode = conc.berserk_mode;
                }
            }
            let active_ids = st.active.clone();
            let live_tasks: Vec<ha_types::TaskSnapshot> = st
                .tasks
                .values()
                .filter_map(|t| {
                    if t.archived {
                        return None;
                    }
                    let eff = Self::effective_task_status_in_state(&st, t);
                    if eff.is_terminal() {
                        return None;
                    }
                    let mut cloned = t.clone();
                    cloned.status = eff;
                    Some(cloned)
                })
                .collect();
            (reg, live_tasks, active_ids)
        };
        let mut known_projects = std::collections::HashSet::new();
        let mut known_agents = std::collections::HashSet::new();
        for p in &reg.global_projects {
            known_projects.insert(p.id.clone());
            for a in &p.agents {
                known_agents.insert(a.key.clone());
            }
        }
        for w in &reg.workspaces {
            for p in &w.projects {
                known_projects.insert(p.id.clone());
                for a in &p.agents {
                    known_agents.insert(a.key.clone());
                }
            }
        }
        let summary = ha_operators::status_projection_op::project_registry_status_with_active(
            &live_tasks,
            &known_projects,
            &known_agents,
            &active_ids,
        );
        for p in &mut reg.global_projects {
            p.live_task_count = *summary.project_live_counts.get(&p.id).unwrap_or(&0);
            for a in &mut p.agents {
                let cnt = *summary.agent_live_counts.get(&a.key).unwrap_or(&0);
                let reasoning = *summary.agent_reasoning_counts.get(&a.key).unwrap_or(&0);
                a.live = true;
                a.live_task_count = cnt;
                a.runtime_status = Some(
                    ha_operators::status_projection_op::derive_agent_runtime_status(
                        true, reasoning,
                    ),
                );
            }
        }
        for w in &mut reg.workspaces {
            for p in &mut w.projects {
                p.live_task_count = *summary.project_live_counts.get(&p.id).unwrap_or(&0);
                for a in &mut p.agents {
                    let cnt = *summary.agent_live_counts.get(&a.key).unwrap_or(&0);
                    let reasoning = *summary.agent_reasoning_counts.get(&a.key).unwrap_or(&0);
                    a.live = true;
                    a.live_task_count = cnt;
                    a.runtime_status = Some(
                        ha_operators::status_projection_op::derive_agent_runtime_status(
                            true, reasoning,
                        ),
                    );
                }
            }
        }
        reg
    }

    /// Returns true if `raw_cwd` points to `self.config.data_root` (e.g. `~/.humanagent`)
    /// or any subdirectory inside it (such as `~/.humanagent/task-notes`, `memory`, `tasks`).
    /// Internal runtime storage directories must never be registered by agents as user workspaces.
    pub(crate) fn is_inside_runtime_data_root(&self, raw_cwd: &str) -> bool {
        fn normalize_lexical(p: &std::path::Path) -> std::path::PathBuf {
            let mut out = std::path::PathBuf::new();
            for comp in p.components() {
                match comp {
                    std::path::Component::CurDir => {}
                    std::path::Component::ParentDir => {
                        out.pop();
                    }
                    other => out.push(other),
                }
            }
            out
        }
        let target_raw = std::path::Path::new(raw_cwd.trim());
        if target_raw.as_os_str().is_empty() {
            return false;
        }
        let root_canon = std::fs::canonicalize(&self.config.data_root)
            .unwrap_or_else(|_| normalize_lexical(&self.config.data_root));
        let target_canon = if let Ok(c) = std::fs::canonicalize(target_raw) {
            c
        } else {
            // Walk up to the nearest existing ancestor so symlinks like `/var` -> `/private/var`
            // are resolved even when `createIfMissing = true` targets a non-existent child dir.
            let mut anc = target_raw;
            let mut tail = Vec::new();
            while let Some(parent) = anc.parent() {
                if let Some(name) = anc.file_name() {
                    tail.push(name.to_os_string());
                }
                if parent.exists() {
                    let mut resolved = std::fs::canonicalize(parent)
                        .unwrap_or_else(|_| normalize_lexical(parent));
                    for seg in tail.into_iter().rev() {
                        resolved.push(seg);
                    }
                    return resolved == root_canon || resolved.starts_with(&root_canon);
                }
                anc = parent;
            }
            normalize_lexical(target_raw)
        };
        target_canon == root_canon || target_canon.starts_with(&root_canon)
    }


    pub fn create_workspace_with_machine(
        &self,
        name: &str,
        cwd: &str,
        machine_id: Option<String>,
        machine_name: Option<String>,
    ) -> WorkspaceNode {
        let ws_id = format!("ws-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let proj_id = format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let resolved_name = {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                ha_operators::intake_op::default_workspace_name_from_cwd(cwd)
            } else {
                trimmed.to_string()
            }
        };
        let norm_machine_id = machine_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "local");
        let norm_machine_name = if norm_machine_id.is_some() {
            machine_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| norm_machine_id.clone())
        } else {
            None
        };
        let ws = WorkspaceNode {
            id: ws_id,
            name: resolved_name,
            cwd: cwd.trim().to_string(),
            machine_id: norm_machine_id,
            machine_name: norm_machine_name,
            projects: vec![make_project(&proj_id, "新项目", cwd.trim(), false)],
        };
        let ws_snap = {
            let mut st = self.write_state();
            st.workspaces.workspaces.push(ws.clone());
            st.workspaces.clone()
        };
        save_workspaces(&self.config.data_root, &ws_snap);
        ws
    }

    /// Idempotently create or reconcile a local workspace synced from a remote CEO / peer,
    /// preserving the exact `workspace_id` and `project_id` so cross-machine tickets route cleanly.
    pub fn upsert_synced_workspace(
        &self,
        workspace_id: Option<&str>,
        name: &str,
        cwd: &str,
        project_id: Option<&str>,
        project_name: Option<&str>,
        create_if_missing: bool,
    ) -> Result<WorkspaceNode, KernelError> {
        let norm_cwd = cwd.trim();
        if norm_cwd.is_empty() {
            return Err(KernelError::Invalid("workspace cwd is required".to_string()));
        }
        if create_if_missing {
            let path = std::path::Path::new(norm_cwd);
            if !path.exists() {
                std::fs::create_dir_all(path).map_err(|e| {
                    KernelError::Invalid(format!("failed to create workspace directory {norm_cwd}: {e}"))
                })?;
            } else if !path.is_dir() {
                return Err(KernelError::Invalid(format!(
                    "workspace path is not a directory: {norm_cwd}"
                )));
            }
        }
        let req_ws_id = workspace_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let req_proj_id = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let req_proj_name = project_name
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_ws_name = {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                ha_operators::intake_op::default_workspace_name_from_cwd(norm_cwd)
            } else {
                trimmed.to_string()
            }
        };

        let (result_ws, ws_snap) = {
            let mut st = self.write_state();
            let existing_idx = st.workspaces.workspaces.iter().position(|w| {
                w.machine_id.is_none()
                    && (req_ws_id.map(|id| w.id == id).unwrap_or(false)
                        || w.cwd.trim() == norm_cwd)
            });
            if let Some(idx) = existing_idx {
                let w = &mut st.workspaces.workspaces[idx];
                if let Some(pid) = req_proj_id {
                    if let Some(existing_p) = w.projects.iter_mut().find(|p| p.id == pid) {
                        if let Some(pname) = req_proj_name {
                            if pname != "新项目" {
                                existing_p.name = pname.to_string();
                                existing_p.name_locked = true;
                            }
                        }
                    } else {
                        let pname = req_proj_name.unwrap_or("新项目");
                        let mut p = make_project(pid, pname, norm_cwd, false);
                        p.name_locked = pname != "新项目";
                        w.projects.push(p);
                    }
                }
                let cloned = w.clone();
                (cloned, st.workspaces.clone())
            } else {
                let ws_id = req_ws_id
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("ws-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
                let proj_id = req_proj_id
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
                let pname = req_proj_name.unwrap_or("新项目");
                let mut p = make_project(&proj_id, pname, norm_cwd, false);
                p.name_locked = pname != "新项目";
                let ws = WorkspaceNode {
                    id: ws_id,
                    name: resolved_ws_name,
                    cwd: norm_cwd.to_string(),
                    machine_id: None,
                    machine_name: None,
                    projects: vec![p],
                };
                st.workspaces.workspaces.push(ws.clone());
                (ws, st.workspaces.clone())
            }
        };
        save_workspaces(&self.config.data_root, &ws_snap);
        self.broadcast_update(
            "workspaces.updated",
            serde_json::json!({ "workspaceId": result_ws.id, "synced": true }),
        );
        Ok(result_ws)
    }

    /// Synchronize a locally-registered remote workspace onto the target machine's daemon.
    /// Tries direct HTTP `POST /api/workspaces` first (synchronous) and falls back to durable ZTerm `workspace.sync`.
    pub async fn sync_workspace_to_remote_node(
        &self,
        remote_node_id: &str,
        ws: &WorkspaceNode,
        create_if_missing: bool,
    ) -> serde_json::Value {
        let first_proj = ws.projects.first();
        let proj_id = first_proj.map(|p| p.id.clone());
        let proj_name = first_proj
            .map(|p| p.name.clone())
            .filter(|n| !n.trim().is_empty() && n.trim() != "新项目");
        let payload = serde_json::json!({
            "workspaceId": ws.id,
            "name": ws.name,
            "cwd": ws.cwd,
            "projectId": proj_id,
            "projectName": proj_name,
            "createIfMissing": create_if_missing,
        });

        let endpoint_url = {
            let st = self.read_state();
            st.cluster
                .peers
                .get(remote_node_id)
                .and_then(|p| p.endpoint_url.clone())
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty())
        };

        let mut http_error: Option<String> = None;
        if let Some(base_url) = endpoint_url {
            let url = format!("{base_url}/api/op/workspace/new");
            let mut http_payload = payload.clone();
            if let Some(obj) = http_payload.as_object_mut() {
                obj.insert("op".into(), serde_json::json!("create"));
            }
            match self
                .client
                .post(&url)
                .timeout(std::time::Duration::from_secs(4))
                .json(&http_payload)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let body = resp.json::<serde_json::Value>().await.ok();
                    let remote_proj_matches = proj_id.as_deref().map(|pid| {
                        body.as_ref()
                            .and_then(|b| b.pointer("/workspace/projects"))
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .any(|p| p.get("id").and_then(|v| v.as_str()) == Some(pid))
                            })
                            .unwrap_or(false)
                    }).unwrap_or(true);
                    if remote_proj_matches {
                        return serde_json::json!({
                            "ok": true,
                            "transport": "http",
                            "endpoint": url,
                        });
                    }
                    http_error = Some("remote daemon ignored projectId (legacy version); falling back to zterm".to_string());
                }
                Ok(resp) => {
                    http_error = Some(format!("HTTP {}", resp.status().as_u16()));
                }
                Err(e) => {
                    http_error = Some(e.to_string());
                }
            }
        }

        match self
            .send_remote_envelope(remote_node_id, "workspace.sync", payload, "durable_queue")
            .await
        {
            Ok(res) => serde_json::json!({
                "ok": res.ok,
                "transport": "zterm",
                "httpFallbackReason": http_error,
                "delivery": res,
            }),
            Err(e) => serde_json::json!({
                "ok": false,
                "transport": "zterm",
                "httpFallbackReason": http_error,
                "error": e.to_string(),
            }),
        }
    }
}

pub(crate) fn make_project(id: &str, name: &str, cwd: &str, is_global: bool) -> ProjectNode {
    let agents = if is_global {
        vec![
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Ceo),
                role: "ceo".into(),
                name: "CEO".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "全局控制台".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Implicit),
                role: "implicit".into(),
                name: "后台编排".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "CEO 内部执行队列".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Auditor),
                role: "auditor".into(),
                name: "深度审计 Auditor".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "独立审计会话".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::TechMaster),
                role: "tech_master".into(),
                name: "技术大师 TechMaster".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "独立技术攻坚会话".into(),
            },
            AgentNode {
                key: ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.into(),
                role: "patrol".into(),
                name: "全局巡检 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "全局双轨巡检通道".into(),
            },
            AgentNode {
                key: ha_types::DEFAULT_GLOBAL_MEMORY_AGENT_KEY.into(),
                role: "memory".into(),
                name: "记忆 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "全局串行记忆队列".into(),
            },
        ]
    } else {
        vec![
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Explicit),
                role: "explicit".into(),
                name: "交互 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "工作区主会话".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Implicit),
                role: "implicit".into(),
                name: "后台编排".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "内部执行队列".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Auditor),
                role: "auditor".into(),
                name: "深度审计 Auditor".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "独立审计会话".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::TechMaster),
                role: "tech_master".into(),
                name: "技术大师 TechMaster".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "独立技术攻坚会话".into(),
            },
        ]
    };
    ProjectNode {
        id: id.into(),
        name: name.into(),
        cwd: cwd.into(),
        name_locked: is_global,
        live_task_count: 0,
        high_concurrency: true,
        max_concurrency: 8,
        berserk_mode: false,
        auto_audit_enabled: false,
        auto_audit_bug_threshold: 2,
        auto_dispatch_bugs_enabled: false,
        auto_dispatch_idle_threshold: 10,
        auto_dispatch_cooldown_secs: 300,
        todos: vec!["待拆解".into()],
        tickets: vec!["待建档".into()],
        bugs: vec!["暂无".into()],
        agents,
    }
}

fn workspaces_table(data_root: &std::path::Path) -> ha_store::TypedStateTable<WorkspaceRegistry> {
    ha_store::TypedStateTable::new(data_root.join("workspaces.json"))
}

fn runtime_settings_table(
    data_root: &std::path::Path,
) -> ha_store::TypedStateTable<serde_json::Value> {
    ha_store::TypedStateTable::new(data_root.join("runtime-settings.json"))
}

fn queued_prompts_table(
    data_root: &std::path::Path,
) -> ha_store::TypedStateTable<Vec<ha_types::QueuedPromptItem>> {
    ha_store::TypedStateTable::new(data_root.join("queued-prompts.json"))
}

pub(crate) fn load_or_init_workspaces(cfg: &KernelRuntimeConfig) -> WorkspaceRegistry {
    let table = workspaces_table(&cfg.data_root);
    let path = table.path();
    match table.read_optional() {
        Ok(Some(mut reg)) if !reg.global_projects.is_empty() => {
                let mut migrated = false;
                for p in &mut reg.global_projects {
                    if p.id == ha_types::LEGACY_GLOBAL_PROJECT_ID {
                        p.id = DEFAULT_GLOBAL_PROJECT_ID.into();
                        for a in &mut p.agents {
                            let prefix = format!("{}:", ha_types::LEGACY_GLOBAL_PROJECT_ID);
                            if let Some(rest) = a.key.strip_prefix(&prefix) {
                                a.key = format!("{DEFAULT_GLOBAL_PROJECT_ID}:{rest}");
                            }
                        }
                        // Smoothly migrate legacy global chat & agent files on disk if target does not exist.
                        for role_suffix in ["ceo", "implicit", "memory", "patrol"] {
                            let old_chat = cfg.data_root.join("chat").join(format!("{}_{role_suffix}.jsonl", ha_types::LEGACY_GLOBAL_PROJECT_ID));
                            let new_chat = cfg.data_root.join("chat").join(format!("{DEFAULT_GLOBAL_PROJECT_ID}_{role_suffix}.jsonl"));
                            if old_chat.exists() && !new_chat.exists() {
                                if let Err(err) = std::fs::rename(&old_chat, &new_chat) {
                                    eprintln!("[ha-runtime][workspace] migrate legacy chat {} -> {} failed: {err}", old_chat.display(), new_chat.display());
                                }
                            }
                            let old_agent_dir = cfg.data_root.join("agents").join(format!("{}_{role_suffix}", ha_types::LEGACY_GLOBAL_PROJECT_ID));
                            let new_agent_dir = cfg.data_root.join("agents").join(format!("{DEFAULT_GLOBAL_PROJECT_ID}_{role_suffix}"));
                            if old_agent_dir.exists() && !new_agent_dir.exists() {
                                if let Err(err) = std::fs::rename(&old_agent_dir, &new_agent_dir) {
                                    eprintln!("[ha-runtime][workspace] migrate legacy agent dir {} -> {} failed: {err}", old_agent_dir.display(), new_agent_dir.display());
                                }
                            }
                        }
                        migrated = true;
                    }
                    if p.name == "全局 MVP 总控" || p.name == "全局总控" {
                        p.name = ha_types::DEFAULT_GLOBAL_PROJECT_NAME.into();
                        migrated = true;
                    }
                    let imp_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::Implicit);
                    if let Some(existing_imp) = p.agents.iter_mut().find(|a| a.key == imp_key || a.role == "implicit") {
                        if matches!(
                            existing_imp.name.as_str(),
                            "隐式 Agent" | "隐式编排 Agent" | "隐式编排" | "隐式 Leader"
                        ) {
                            existing_imp.name = "后台编排".into();
                            migrated = true;
                        }
                    } else {
                        p.agents.push(AgentNode {
                            key: imp_key,
                            role: "implicit".into(),
                            name: "后台编排".into(),
                            live: true,
                            runtime_status: Some(AgentRuntimeStatus::Idle),
                            live_task_count: 0,
                            report_channel: "CEO 内部执行队列".into(),
                        });
                        migrated = true;
                    }
                    let aud_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::Auditor);
                    if let Some(existing) = p.agents.iter_mut().find(|a| a.key == aud_key || a.role == "auditor") {
                        if existing.name == "Auditor" {
                            existing.name = "深度审计 Auditor".into();
                            migrated = true;
                        }
                    } else {
                        p.agents.push(AgentNode {
                            key: aud_key,
                            role: "auditor".into(),
                            name: "深度审计 Auditor".into(),
                            live: true,
                            runtime_status: Some(AgentRuntimeStatus::Idle),
                            live_task_count: 0,
                            report_channel: "独立审计会话".into(),
                        });
                        migrated = true;
                    }
                    let tm_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::TechMaster);
                    if !p.agents.iter().any(|a| a.key == tm_key || a.role == "tech_master") {
                        p.agents.push(AgentNode {
                            key: tm_key,
                            role: "tech_master".into(),
                            name: "技术大师 TechMaster".into(),
                            live: true,
                            runtime_status: Some(AgentRuntimeStatus::Idle),
                            live_task_count: 0,
                            report_channel: "独立技术攻坚会话".into(),
                        });
                        migrated = true;
                    }
                    if !p.agents.iter().any(|a| a.key == ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY || a.role == "patrol") {
                        p.agents.push(AgentNode {
                            key: ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.into(),
                            role: "patrol".into(),
                            name: "全局巡检 Agent".into(),
                            live: true,
                            runtime_status: Some(AgentRuntimeStatus::Idle),
                            live_task_count: 0,
                            report_channel: "全局双轨巡检通道".into(),
                        });
                        migrated = true;
                    }
                    if !p.agents.iter().any(|a| a.key == ha_types::DEFAULT_GLOBAL_MEMORY_AGENT_KEY || a.role == "memory") {
                        p.agents.push(AgentNode {
                            key: ha_types::DEFAULT_GLOBAL_MEMORY_AGENT_KEY.into(),
                            role: "memory".into(),
                            name: "记忆 Agent".into(),
                            live: true,
                            runtime_status: Some(AgentRuntimeStatus::Idle),
                            live_task_count: 0,
                            report_channel: "全局串行记忆队列".into(),
                        });
                        migrated = true;
                    }
                }
                for ws in &mut reg.workspaces {
                    for p in &mut ws.projects {
                        let before_len = p.agents.len();
                        p.agents.retain(|a| {
                            a.role != "memory"
                                && a.role != "patrol"
                                && !ha_types::is_global_bg_singleton_agent_key(&a.key)
                        });
                        if p.agents.len() != before_len {
                            migrated = true;
                        }
                        let exp_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::Explicit);
                        if let Some(existing_exp) = p.agents.iter_mut().find(|a| a.key == exp_key || a.role == "explicit") {
                            if existing_exp.name == "显式 Agent" {
                                existing_exp.name = "交互 Agent".into();
                                migrated = true;
                            }
                        }
                        let imp_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::Implicit);
                        if let Some(existing_imp) = p.agents.iter_mut().find(|a| a.key == imp_key || a.role == "implicit") {
                            if matches!(
                                existing_imp.name.as_str(),
                                "隐式 Agent" | "隐式编排 Agent" | "隐式编排" | "隐式 Leader"
                            ) {
                                existing_imp.name = "后台编排".into();
                                migrated = true;
                            }
                        }
                        let aud_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::Auditor);
                        if let Some(existing) = p.agents.iter_mut().find(|a| a.key == aud_key || a.role == "auditor") {
                            if existing.name == "Auditor" {
                                existing.name = "深度审计 Auditor".into();
                                migrated = true;
                            }
                        } else {
                            p.agents.push(AgentNode {
                                key: aud_key,
                                role: "auditor".into(),
                                name: "深度审计 Auditor".into(),
                                live: true,
                                runtime_status: Some(AgentRuntimeStatus::Idle),
                                live_task_count: 0,
                                report_channel: "独立审计会话".into(),
                            });
                            migrated = true;
                        }
                        let tm_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::TechMaster);
                        if !p.agents.iter().any(|a| a.key == tm_key || a.role == "tech_master") {
                            p.agents.push(AgentNode {
                                key: tm_key,
                                role: "tech_master".into(),
                                name: "技术大师 TechMaster".into(),
                                live: true,
                                runtime_status: Some(AgentRuntimeStatus::Idle),
                                live_task_count: 0,
                                report_channel: "独立技术攻坚会话".into(),
                            });
                            migrated = true;
                        }
                    }
                }
                if migrated {
                    save_workspaces(&cfg.data_root, &reg);
                }
                return reg;
        }
        Ok(Some(_)) | Err(_) => {
            if path.exists() {
                // NEVER silently overwrite a corrupt workspaces.json; preserve backup first!
                let backup = cfg.data_root.join(format!(
                    "workspaces.json.corrupt-{}",
                    chrono::Utc::now().timestamp()
                ));
                if let Err(err) = std::fs::copy(path, &backup) {
                    eprintln!(
                        "[ha-runtime][workspace] failed to back up corrupt workspaces.json to {}: {err}",
                        backup.display()
                    );
                } else {
                    eprintln!(
                        "[ha-runtime] workspaces.json failed to parse; preserved corrupt copy at {}",
                        backup.display()
                    );
                }
            }
        }
        Ok(None) => {}
    }
    let reg = WorkspaceRegistry {
        global_projects: vec![make_project(
            DEFAULT_GLOBAL_PROJECT_ID,
            ha_types::DEFAULT_GLOBAL_PROJECT_NAME,
            &cfg.data_root.display().to_string(),
            true,
        )],
        workspaces: Vec::new(),
    };
    if !path.exists() {
        save_workspaces(&cfg.data_root, &reg);
    }
    reg
}

pub(crate) use ha_store::write_file_atomic;

pub(crate) fn save_workspaces(data_root: &std::path::Path, reg: &WorkspaceRegistry) {
    if let Err(e) = workspaces_table(data_root).write(reg) {
        eprintln!("[ha-runtime] save_workspaces failed: {e}");
    }
}

pub(crate) fn load_runtime_settings(
    data_root: &std::path::Path,
) -> (
    Option<SandboxMode>,
    std::collections::HashMap<String, ProjectConcurrencyConfig>,
    bool,
    ha_types::BusyInputMode,
    String,
    Option<ha_types::MemoryAuditTriggerMode>,
) {
    let default_tz = ha_operators::stats_op::DEFAULT_STATS_TIMEZONE.to_string();
    let Ok(Some(val)) = runtime_settings_table(data_root).read_optional() else {
        return (None, std::collections::HashMap::new(), false, ha_types::BusyInputMode::Steer, default_tz, None);
    };
    let mode = val
        .get("sandboxMode")
        .and_then(|v| serde_json::from_value::<SandboxMode>(v.clone()).ok());
    let overrides = val
        .get("projectOverrides")
        .and_then(|v| serde_json::from_value::<std::collections::HashMap<String, ProjectConcurrencyConfig>>(v.clone()).ok())
        .unwrap_or_default();
    let save_success_logs = val
        .get("saveSuccessLogs")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let busy_input_mode = val
        .get("busyInputMode")
        .and_then(|v| serde_json::from_value::<ha_types::BusyInputMode>(v.clone()).ok())
        .unwrap_or(ha_types::BusyInputMode::Steer);
    let stats_timezone = val
        .get("statsTimezone")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_tz);
    let memory_audit_trigger_mode = val
        .get("memoryAuditTriggerMode")
        .and_then(|v| serde_json::from_value::<ha_types::MemoryAuditTriggerMode>(v.clone()).ok());
    (mode, overrides, save_success_logs, busy_input_mode, stats_timezone, memory_audit_trigger_mode)
}

pub(crate) fn save_runtime_settings(
    data_root: &std::path::Path,
    mode: SandboxMode,
    overrides: &std::collections::HashMap<String, ProjectConcurrencyConfig>,
    save_success_logs: bool,
    busy_input_mode: ha_types::BusyInputMode,
    stats_timezone: &str,
    memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
) {
    let payload = serde_json::json!({
        "sandboxMode": mode,
        "projectOverrides": overrides,
        "saveSuccessLogs": save_success_logs,
        "busyInputMode": busy_input_mode,
        "statsTimezone": stats_timezone,
        "memoryAuditTriggerMode": memory_audit_trigger_mode,
    });
    if let Err(e) = runtime_settings_table(data_root).write(&payload) {
        eprintln!("[ha-runtime] save_runtime_settings failed: {e}");
    }
}

pub(crate) fn load_queued_prompts(data_root: &std::path::Path) -> Vec<ha_types::QueuedPromptItem> {
    queued_prompts_table(data_root)
        .read_or_default()
        .unwrap_or_default()
}

pub(crate) fn try_save_queued_prompts(
    data_root: &std::path::Path,
    items: &[ha_types::QueuedPromptItem],
) -> Result<(), ha_types::KernelError> {
    let table = queued_prompts_table(data_root);
    let owned = items.to_vec();
    table.write(&owned).map_err(|err| {
        ha_types::KernelError::Io(std::io::Error::other(format!(
            "failed to persist queued prompts {}: {err}",
            table.path().display()
        )))
    })
}
