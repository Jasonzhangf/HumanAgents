use crate::{AgentNode, KernelRuntime, ProjectNode, WorkspaceNode, WorkspaceRegistry};
use ha_config::KernelRuntimeConfig;
use ha_types::{
    AgentRuntimeStatus, KernelError, ProjectConcurrencyConfig, SandboxMode,
    DEFAULT_GLOBAL_PROJECT_ID,
};

impl KernelRuntime {
    pub fn list_workspaces(&self) -> WorkspaceRegistry {
        let mut reg = self.read_state().workspaces.clone();
        let projected_tasks: Vec<ha_types::TaskSnapshot> = self
            .list_tasks(None)
            .into_iter()
            .map(|t| t.snapshot)
            .collect();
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
        let summary = ha_operators::status_projection_op::project_registry_status(
            &projected_tasks,
            &known_projects,
            &known_agents,
        );
        for p in &mut reg.global_projects {
            p.live_task_count = *summary.project_live_counts.get(&p.id).unwrap_or(&0);
            for a in &mut p.agents {
                let cnt = *summary.agent_live_counts.get(&a.key).unwrap_or(&0);
                a.live_task_count = cnt;
                a.runtime_status = Some(
                    ha_operators::status_projection_op::derive_agent_runtime_status(a.live, cnt),
                );
            }
        }
        for w in &mut reg.workspaces {
            for p in &mut w.projects {
                p.live_task_count = *summary.project_live_counts.get(&p.id).unwrap_or(&0);
                for a in &mut p.agents {
                    let cnt = *summary.agent_live_counts.get(&a.key).unwrap_or(&0);
                    a.live_task_count = cnt;
                    a.runtime_status = Some(
                        ha_operators::status_projection_op::derive_agent_runtime_status(a.live, cnt),
                    );
                }
            }
        }
        reg
    }

    pub fn create_workspace(&self, name: &str, cwd: &str) -> WorkspaceNode {
        self.create_workspace_with_machine(name, cwd, None, None)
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
            let url = format!("{base_url}/api/workspaces");
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(4))
                .build();
            if let Ok(cli) = client {
                match cli.post(&url).json(&payload).send().await {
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

    pub fn create_project(&self, ws_id: &str, name: &str) -> Result<ProjectNode, KernelError> {
        let proj_id = format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let trimmed = name.trim();
        let (final_name, locked) = if trimmed.is_empty() || trimmed == "新项目" {
            ("新项目", false)
        } else {
            (trimmed, true)
        };
        let mut st = self.write_state();
        if ws_id == "global" {
            let mut p = make_project(
                &proj_id,
                final_name,
                &self.config.data_root.display().to_string(),
                true,
            );
            p.name_locked = true;
            st.workspaces.global_projects.push(p.clone());
            let ws_snap = st.workspaces.clone();
            drop(st);
            save_workspaces(&self.config.data_root, &ws_snap);
            return Ok(p);
        }
        let ws = st
            .workspaces
            .workspaces
            .iter_mut()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let mut p = make_project(&proj_id, final_name, &ws.cwd, false);
        p.name_locked = locked;
        ws.projects.push(p.clone());
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        Ok(p)
    }

    pub fn update_workspace(
        &self,
        ws_id: &str,
        name: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<WorkspaceNode, KernelError> {
        let mut st = self.write_state();
        let ws = st
            .workspaces
            .workspaces
            .iter_mut()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let old_cwd = ws.cwd.clone();
        if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
            ws.name = n.to_string();
        }
        if let Some(c) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            ws.cwd = c.to_string();
            for p in &mut ws.projects {
                if p.cwd == old_cwd {
                    p.cwd = c.to_string();
                }
            }
        }
        let updated = ws.clone();
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        Ok(updated)
    }

    pub fn delete_workspace(&self, ws_id: &str) -> Result<(), KernelError> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let proj_ids: Vec<String> = st
            .workspaces
            .workspaces
            .iter()
            .find(|w| w.id == ws_id)
            .map(|w| w.projects.iter().map(|p| p.id.clone()).collect())
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let has_live = st.tasks.values().any(|t| {
            !t.archived
                && t.status.is_live()
                && t.project_id
                    .as_deref()
                    .map(|pid| proj_ids.iter().any(|x| x == pid))
                    .unwrap_or(false)
        });
        if has_live {
            return Err(KernelError::Invalid(format!(
                "工作区 {ws_id} 下仍有活跃/等待中的任务，请先停止或关闭后再删除"
            )));
        }
        st.workspaces.workspaces.retain(|w| w.id != ws_id);
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        Ok(())
    }

    pub fn update_project(
        &self,
        proj_id: &str,
        name: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ProjectNode, KernelError> {
        let mut st = self.write_state();
        let mut found: Option<ProjectNode> = None;
        for p in &mut st.workspaces.global_projects {
            if p.id == proj_id {
                if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
                    p.name = n.to_string();
                }
                if let Some(c) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                    p.cwd = c.to_string();
                }
                found = Some(p.clone());
                break;
            }
        }
        if found.is_none() {
            'outer: for w in &mut st.workspaces.workspaces {
                for p in &mut w.projects {
                    if p.id == proj_id {
                        if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
                            p.name = n.to_string();
                            p.name_locked = true;
                        }
                        if let Some(c) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                            p.cwd = c.to_string();
                        }
                        found = Some(p.clone());
                        break 'outer;
                    }
                }
            }
        }
        let updated = found.ok_or_else(|| KernelError::Invalid(format!("unknown project: {proj_id}")))?;
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        Ok(updated)
    }

    /// Automatically updates an unlocked non-global project's display name from
    /// conversation / checkpoint titles. Once the user manually renames a project,
    /// `name_locked` becomes `true` and automatic renaming will not overwrite it.
    pub fn auto_rename_project_if_unlocked(&self, project_id: &str, candidate: &str) -> bool {
        if project_id.trim().is_empty() || ha_types::is_global_project(project_id) {
            return false;
        }
        let Some(clean) = ha_operators::intake_op::derive_auto_project_name(Some(candidate), None, "") else {
            return false;
        };
        let mut changed = false;
        {
            let mut st = self.write_state();
            'outer: for w in &mut st.workspaces.workspaces {
                for p in &mut w.projects {
                    if p.id == project_id {
                        if !p.name_locked && p.name != clean {
                            p.name = clean.clone();
                            changed = true;
                        }
                        break 'outer;
                    }
                }
            }
            let ws_snap = if changed { Some(st.workspaces.clone()) } else { None };
            drop(st);
            if let Some(snap) = ws_snap {
                save_workspaces(&self.config.data_root, &snap);
            }
        }
        if changed {
            self.broadcast_update(
                "workspaces.updated",
                serde_json::json!({ "projectId": project_id, "name": clean, "autoRenamed": true }),
            );
        }
        changed
    }

    pub fn delete_project(&self, proj_id: &str) -> Result<(), KernelError> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let has_live = st.tasks.values().any(|t| {
            !t.archived && t.status.is_live() && t.project_id.as_deref() == Some(proj_id)
        });
        if has_live {
            return Err(KernelError::Invalid(format!(
                "项目 {proj_id} 下仍有活跃/等待中的任务，请先停止或关闭后再删除"
            )));
        }
        let before_g = st.workspaces.global_projects.len();
        st.workspaces.global_projects.retain(|p| p.id != proj_id);
        let mut removed = st.workspaces.global_projects.len() != before_g;
        if !removed {
            for w in &mut st.workspaces.workspaces {
                let before = w.projects.len();
                w.projects.retain(|p| p.id != proj_id);
                if w.projects.len() != before {
                    removed = true;
                    break;
                }
            }
        }
        if !removed {
            return Err(KernelError::Invalid(format!("unknown project: {proj_id}")));
        }
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        Ok(())
    }

    fn agent_safe_dir(&self, agent_key: &str) -> std::path::PathBuf {
        let safe: String = agent_key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        self.config.data_root.join("agents").join(safe)
    }

    pub fn send_agent_comm(
        &self,
        from_key: &str,
        to_key: &str,
        subject: &str,
        body: &str,
    ) -> Result<(), KernelError> {
        if to_key.trim().is_empty() || body.trim().is_empty() {
            return Err(KernelError::Invalid("toAgentKey and body are required".into()));
        }
        let dir = self.agent_safe_dir(to_key);
        let _ = std::fs::create_dir_all(&dir);
        let inbox_path = dir.join("inbox.jsonl");
        let mut data = std::collections::BTreeMap::new();
        data.insert("from".into(), serde_json::Value::String(from_key.to_string()));
        data.insert("to".into(), serde_json::Value::String(to_key.to_string()));
        data.insert("subject".into(), serde_json::Value::String(subject.to_string()));
        data.insert("body".into(), serde_json::Value::String(body.to_string()));
        let _ = self.store.append(&inbox_path, "comm.message", data)?;
        self.broadcast_update("comm.message", serde_json::json!({ "from": from_key, "to": to_key }));
        Ok(())
    }

    pub fn list_agent_inbox(&self, agent_key: &str) -> Vec<serde_json::Value> {
        let inbox_path = self.agent_safe_dir(agent_key).join("inbox.jsonl");
        self.store
            .replay(&inbox_path)
            .into_iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect()
    }

    /// Reads unread inbox messages for `agent_key` and advances the persistent read cursor.
    pub fn read_agent_inbox_unread(&self, agent_key: &str, include_read: bool) -> Vec<serde_json::Value> {
        let dir = self.agent_safe_dir(agent_key);
        let inbox_path = dir.join("inbox.jsonl");
        let cursor_path = dir.join("inbox-cursor.json");
        let last_read: u64 = std::fs::read_to_string(&cursor_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("lastSeq").and_then(|x| x.as_u64()))
            .unwrap_or(0);
        let entries = self.store.replay(&inbox_path);
        let max_seq = entries.last().map(|e| e.seq).unwrap_or(last_read);
        if max_seq > last_read {
            let _ = write_file_atomic(
                &cursor_path,
                &serde_json::json!({ "lastSeq": max_seq }).to_string(),
            );
        }
        entries
            .into_iter()
            .filter(|e| include_read || e.seq > last_read)
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect()
    }

    pub fn list_agent_allowed_paths(&self, agent_key: &str) -> Vec<String> {
        let p = self.agent_safe_dir(agent_key).join("allowed-paths.json");
        std::fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn add_agent_allowed_path(
        &self,
        agent_key: &str,
        path_val: &str,
    ) -> Result<Vec<String>, KernelError> {
        let trimmed = path_val.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("path is required".into()));
        }
        let dir = self.agent_safe_dir(agent_key);
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("allowed-paths.json");
        let mut list = self.list_agent_allowed_paths(agent_key);
        if !list.iter().any(|x| x == trimmed) {
            list.push(trimmed.to_string());
        }
        if let Ok(raw) = serde_json::to_string_pretty(&list) {
            let _ = write_file_atomic(&p, &raw);
        }
        Ok(list)
    }

    pub fn set_agent_live(&self, agent_key: &str, live: bool) -> bool {
        let mut st = self.write_state();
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
                    a.runtime_status = Some(if live {
                        AgentRuntimeStatus::Idle
                    } else {
                        AgentRuntimeStatus::Offline
                    });
                    changed = true;
                    break;
                }
            }
        }
        let ws_snap = if changed { Some(st.workspaces.clone()) } else { None };
        drop(st);
        if let Some(snap) = ws_snap {
            save_workspaces(&self.config.data_root, &snap);
            self.broadcast_update(
                "workspace.updated",
                serde_json::json!({ "agentKey": agent_key, "live": live }),
            );
        }
        changed
    }

    pub fn set_sandbox_mode(&self, mode: SandboxMode) -> SandboxMode {
        let (overrides, save_logs, busy_input_mode) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.sandbox_mode = mode;
            (st.project_overrides.clone(), st.save_success_logs, st.busy_input_mode)
        };
        save_runtime_settings(&self.config.data_root, mode, &overrides, save_logs, busy_input_mode);
        mode
    }

    /// Returns whether normal/successful request-response debug logs should be persisted.
    /// Error logs/samples are ALWAYS persisted separately under `<data_root>/logs/errors/`.
    pub fn save_success_logs_enabled(&self) -> bool {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .save_success_logs
    }

    pub fn set_save_success_logs(&self, enabled: bool) -> bool {
        let (mode, overrides, busy_input_mode) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.save_success_logs = enabled;
            (st.sandbox_mode, st.project_overrides.clone(), st.busy_input_mode)
        };
        save_runtime_settings(&self.config.data_root, mode, &overrides, enabled, busy_input_mode);
        enabled
    }

    pub fn busy_input_mode(&self) -> ha_types::BusyInputMode {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .busy_input_mode
    }

    pub fn set_busy_input_mode(&self, input_mode: ha_types::BusyInputMode) -> ha_types::BusyInputMode {
        let (mode, overrides, save_logs) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.busy_input_mode = input_mode;
            (st.sandbox_mode, st.project_overrides.clone(), st.save_success_logs)
        };
        save_runtime_settings(&self.config.data_root, mode, &overrides, save_logs, input_mode);
        self.broadcast_update("settings.updated", serde_json::json!({ "busyInputMode": input_mode }));
        input_mode
    }

    pub fn list_queued_prompts(&self, agent_key: Option<&str>) -> Vec<ha_types::QueuedPromptItem> {
        let st = self.read_state();
        st.queued_prompts
            .iter()
            .filter(|it| agent_key.map(|ak| it.agent_key == ak).unwrap_or(true))
            .cloned()
            .collect()
    }

    pub fn enqueue_user_prompt(
        &self,
        agent_key: &str,
        text: &str,
        images: Vec<ha_types::ImageAttachment>,
        provider_id: Option<&str>,
        task_id: Option<&str>,
    ) -> ha_types::QueuedPromptItem {
        let now = chrono::Utc::now().to_rfc3339();
        let item = ha_types::QueuedPromptItem {
            id: format!("q-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            agent_key: agent_key.to_string(),
            text: text.to_string(),
            images,
            provider_id: provider_id.map(ToString::to_string),
            task_id: task_id.map(ToString::to_string),
            created_at: now.clone(),
            updated_at: now,
        };
        let snapshot = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queued_prompts.push(item.clone());
            st.queued_prompts.clone()
        };
        save_queued_prompts(&self.config.data_root, &snapshot);
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": agent_key }));
        item
    }

    pub fn edit_queued_prompt(
        &self,
        id: &str,
        new_text: &str,
    ) -> Result<ha_types::QueuedPromptItem, KernelError> {
        let trimmed = new_text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("queued prompt text cannot be empty".into()));
        }
        let (updated, snapshot, agent_key) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let Some(it) = st.queued_prompts.iter_mut().find(|q| q.id == id) else {
                return Err(KernelError::Invalid(format!("queued prompt not found: {id}")));
            };
            it.text = trimmed.to_string();
            it.updated_at = chrono::Utc::now().to_rfc3339();
            let u = it.clone();
            let ak = u.agent_key.clone();
            (u, st.queued_prompts.clone(), ak)
        };
        save_queued_prompts(&self.config.data_root, &snapshot);
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": agent_key }));
        Ok(updated)
    }

    pub fn delete_queued_prompt(&self, id: &str) -> Result<bool, KernelError> {
        let (removed_agent, snapshot) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = st.queued_prompts.iter().position(|q| q.id == id) else {
                return Ok(false);
            };
            let ak = st.queued_prompts.remove(pos).agent_key;
            (ak, st.queued_prompts.clone())
        };
        save_queued_prompts(&self.config.data_root, &snapshot);
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": removed_agent }));
        Ok(true)
    }

    pub fn merge_queued_prompts(
        &self,
        agent_key: &str,
        ids: &[String],
        custom_text: Option<&str>,
    ) -> Result<ha_types::QueuedPromptItem, KernelError> {
        let (merged_item, snapshot) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let targets: Vec<ha_types::QueuedPromptItem> = st
                .queued_prompts
                .iter()
                .filter(|q| {
                    q.agent_key == agent_key
                        && (ids.is_empty() || ids.iter().any(|id| id == &q.id))
                })
                .cloned()
                .collect();
            if targets.len() < 2 {
                return Err(KernelError::Invalid("至少需要 2 条排队消息才能合并".into()));
            }
            let first_pos = st
                .queued_prompts
                .iter()
                .position(|q| q.id == targets[0].id)
                .unwrap_or(0);
            let target_ids: std::collections::HashSet<&str> =
                targets.iter().map(|t| t.id.as_str()).collect();
            let merged_text = custom_text
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    targets
                        .iter()
                        .enumerate()
                        .map(|(idx, it)| format!("{}. {}", idx + 1, it.text.trim()))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
            let mut merged_images = Vec::new();
            let mut provider_id = None;
            let mut task_id = None;
            for it in &targets {
                merged_images.extend(it.images.clone());
                if it.provider_id.is_some() {
                    provider_id = it.provider_id.clone();
                }
                if it.task_id.is_some() {
                    task_id = it.task_id.clone();
                }
            }
            let now = chrono::Utc::now().to_rfc3339();
            let item = ha_types::QueuedPromptItem {
                id: targets[0].id.clone(),
                agent_key: agent_key.to_string(),
                text: merged_text,
                images: merged_images,
                provider_id,
                task_id,
                created_at: targets[0].created_at.clone(),
                updated_at: now,
            };
            st.queued_prompts.retain(|q| !target_ids.contains(q.id.as_str()));
            let insert_at = first_pos.min(st.queued_prompts.len());
            st.queued_prompts.insert(insert_at, item.clone());
            (item, st.queued_prompts.clone())
        };
        save_queued_prompts(&self.config.data_root, &snapshot);
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": agent_key }));
        Ok(merged_item)
    }

    pub(crate) fn take_queued_prompt_by_id(&self, id: &str) -> Option<ha_types::QueuedPromptItem> {
        let (taken, snapshot) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let pos = st.queued_prompts.iter().position(|q| q.id == id)?;
            let item = st.queued_prompts.remove(pos);
            (item, st.queued_prompts.clone())
        };
        save_queued_prompts(&self.config.data_root, &snapshot);
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": taken.agent_key }));
        Some(taken)
    }

    pub(crate) fn drain_queued_prompts_for_agent(&self, agent_key: &str) -> Vec<ha_types::QueuedPromptItem> {
        let (drained, snapshot) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            let mut keep = Vec::with_capacity(st.queued_prompts.len());
            for item in st.queued_prompts.drain(..) {
                if item.agent_key == agent_key {
                    out.push(item);
                } else {
                    keep.push(item);
                }
            }
            st.queued_prompts = keep;
            (out, st.queued_prompts.clone())
        };
        if !drained.is_empty() {
            save_queued_prompts(&self.config.data_root, &snapshot);
            self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": agent_key }));
        }
        drained
    }

    pub(crate) fn find_project_cwd(&self, project_id: &str) -> Option<String> {
        let st = self.read_state();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .find(|p| p.id == project_id)
            .map(|p| p.cwd.clone())
    }

    pub fn list_project_tickets(&self, project_id: &str) -> Vec<String> {
        let st = self.read_state();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .find(|p| p.id == project_id)
            .map(|p| p.tickets.clone())
            .unwrap_or_default()
    }

    pub fn add_project_board_item(&self, agent_key: &str, item: &str, is_ticket: bool) -> bool {
        let proj_id = agent_key
            .split(':')
            .next()
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let mut st = self.write_state();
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
        let ws_snap = if changed { Some(st.workspaces.clone()) } else { None };
        drop(st);
        if let Some(snap) = ws_snap {
            save_workspaces(&self.config.data_root, &snap);
        }
        changed
    }

    pub fn get_project_concurrency(&self, project_id: Option<&str>) -> ProjectConcurrencyConfig {
        let global_max = self.config.max_concurrent_tasks.max(1);
        if let Some(pid) = project_id {
            if let Some(ov) = self.read_state().project_overrides.get(pid) {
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
        let (mode, overrides, save_logs, busy_input_mode) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.project_overrides
                .insert(project_id.to_string(), cur.clone());
            (
                st.sandbox_mode,
                st.project_overrides.clone(),
                st.save_success_logs,
                st.busy_input_mode,
            )
        };
        save_runtime_settings(&self.config.data_root, mode, &overrides, save_logs, busy_input_mode);
        cur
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
                name: "隐式编排 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "CEO 内部执行队列".into(),
            },
        ]
    } else {
        vec![
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Explicit),
                role: "explicit".into(),
                name: "显式 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "工作区主会话".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Implicit),
                role: "implicit".into(),
                name: "隐式 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "内部执行队列".into(),
            },
            AgentNode {
                key: ha_types::agent_key_for_project(id, ha_types::ConsoleAgentRole::Memory),
                role: "memory".into(),
                name: "记忆 Agent".into(),
                live: true,
                runtime_status: Some(AgentRuntimeStatus::Idle),
                live_task_count: 0,
                report_channel: "独立记忆通道".into(),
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
        todos: vec!["待拆解".into()],
        tickets: vec!["待建档".into()],
        bugs: vec!["暂无".into()],
        agents,
    }
}

pub(crate) fn load_or_init_workspaces(cfg: &KernelRuntimeConfig) -> WorkspaceRegistry {
    let path = cfg.data_root.join("workspaces.json");
    match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<WorkspaceRegistry>(&raw) {
            Ok(mut reg) if !reg.global_projects.is_empty() => {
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
                        for role_suffix in ["ceo", "implicit", "memory"] {
                            let old_chat = cfg.data_root.join("chat").join(format!("{}_{role_suffix}.jsonl", ha_types::LEGACY_GLOBAL_PROJECT_ID));
                            let new_chat = cfg.data_root.join("chat").join(format!("{DEFAULT_GLOBAL_PROJECT_ID}_{role_suffix}.jsonl"));
                            if old_chat.exists() && !new_chat.exists() {
                                let _ = std::fs::rename(&old_chat, &new_chat);
                            }
                            let old_agent_dir = cfg.data_root.join("agents").join(format!("{}_{role_suffix}", ha_types::LEGACY_GLOBAL_PROJECT_ID));
                            let new_agent_dir = cfg.data_root.join("agents").join(format!("{DEFAULT_GLOBAL_PROJECT_ID}_{role_suffix}"));
                            if old_agent_dir.exists() && !new_agent_dir.exists() {
                                let _ = std::fs::rename(&old_agent_dir, &new_agent_dir);
                            }
                        }
                        migrated = true;
                    }
                    if p.name == "全局 MVP 总控" || p.name == "全局总控" {
                        p.name = ha_types::DEFAULT_GLOBAL_PROJECT_NAME.into();
                        migrated = true;
                    }
                    let imp_key = ha_types::agent_key_for_project(&p.id, ha_types::ConsoleAgentRole::Implicit);
                    if !p.agents.iter().any(|a| a.key == imp_key || a.role == "implicit") {
                        p.agents.push(AgentNode {
                            key: imp_key,
                            role: "implicit".into(),
                            name: "隐式编排 Agent".into(),
                            live: true,
                            runtime_status: Some(AgentRuntimeStatus::Idle),
                            live_task_count: 0,
                            report_channel: "CEO 内部执行队列".into(),
                        });
                        migrated = true;
                    }
                }
                if migrated {
                    save_workspaces(&cfg.data_root, &reg);
                }
                return reg;
            }
            Ok(_) | Err(_) => {
                // NEVER silently overwrite a corrupt workspaces.json; preserve backup first!
                let backup = cfg.data_root.join(format!(
                    "workspaces.json.corrupt-{}",
                    chrono::Utc::now().timestamp()
                ));
                let _ = std::fs::copy(&path, &backup);
                eprintln!(
                    "[ha-runtime] workspaces.json failed to parse; preserved corrupt copy at {}",
                    backup.display()
                );
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("[ha-runtime] failed to read {}: {e}", path.display());
        }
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

pub(crate) fn write_file_atomic(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    static PERSIST_LOCKS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>,
    > = std::sync::OnceLock::new();
    let path_lock = {
        let map = PERSIST_LOCKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
        std::sync::Arc::clone(
            guard
                .entry(path.to_path_buf())
                .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(()))),
        )
    };
    let _write_guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    let mut f = std::fs::File::create(&tmp)?;
    if let Err(e) = f.write_all(content.as_bytes()).and_then(|_| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub(crate) fn save_workspaces(data_root: &std::path::Path, reg: &WorkspaceRegistry) {
    if let Ok(json) = serde_json::to_string_pretty(reg) {
        if let Err(e) = write_file_atomic(&data_root.join("workspaces.json"), &json) {
            eprintln!("[ha-runtime] save_workspaces failed: {e}");
        }
    }
}

pub(crate) fn load_runtime_settings(
    data_root: &std::path::Path,
) -> (
    Option<SandboxMode>,
    std::collections::HashMap<String, ProjectConcurrencyConfig>,
    bool,
    ha_types::BusyInputMode,
) {
    let path = data_root.join("runtime-settings.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return (None, std::collections::HashMap::new(), false, ha_types::BusyInputMode::Queue);
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (None, std::collections::HashMap::new(), false, ha_types::BusyInputMode::Queue);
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
        .unwrap_or(ha_types::BusyInputMode::Queue);
    (mode, overrides, save_success_logs, busy_input_mode)
}

pub(crate) fn save_runtime_settings(
    data_root: &std::path::Path,
    mode: SandboxMode,
    overrides: &std::collections::HashMap<String, ProjectConcurrencyConfig>,
    save_success_logs: bool,
    busy_input_mode: ha_types::BusyInputMode,
) {
    let payload = serde_json::json!({
        "sandboxMode": mode,
        "projectOverrides": overrides,
        "saveSuccessLogs": save_success_logs,
        "busyInputMode": busy_input_mode,
    });
    if let Ok(json) = serde_json::to_string_pretty(&payload) {
        let _ = write_file_atomic(&data_root.join("runtime-settings.json"), &json);
    }
}

pub(crate) fn load_queued_prompts(data_root: &std::path::Path) -> Vec<ha_types::QueuedPromptItem> {
    let path = data_root.join("queued-prompts.json");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<ha_types::QueuedPromptItem>>(&raw).ok())
        .unwrap_or_default()
}

pub(crate) fn save_queued_prompts(
    data_root: &std::path::Path,
    items: &[ha_types::QueuedPromptItem],
) {
    if let Ok(json) = serde_json::to_string_pretty(items) {
        let _ = write_file_atomic(&data_root.join("queued-prompts.json"), &json);
    }
}

#[cfg(test)]
mod tests {
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn upsert_synced_workspace_preserves_ids_and_is_idempotent() {
        let base = std::env::temp_dir().join(format!(
            "ha-ws-sync-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let data_root = base.join("data");
        let ws_dir = base.join("net-patrol");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);

        let ws1 = rt
            .upsert_synced_workspace(
                Some("ws-0041e223"),
                "net-patrol",
                &ws_dir.display().to_string(),
                Some("proj-d2dc3313"),
                Some("homewrt 网络巡检"),
                true,
            )
            .expect("first upsert should succeed");
        assert!(ws_dir.is_dir(), "create_if_missing should create directory");
        assert_eq!(ws1.id, "ws-0041e223");
        assert_eq!(ws1.projects.len(), 1);
        assert_eq!(ws1.projects[0].id, "proj-d2dc3313");
        assert_eq!(ws1.projects[0].name, "homewrt 网络巡检");
        assert!(rt.project_exists("proj-d2dc3313"));

        // Second upsert with same cwd/ids must be idempotent and not duplicate workspaces or projects.
        let ws2 = rt
            .upsert_synced_workspace(
                Some("ws-0041e223"),
                "net-patrol",
                &ws_dir.display().to_string(),
                Some("proj-d2dc3313"),
                Some("homewrt 网络巡检"),
                true,
            )
            .expect("second upsert should succeed");
        assert_eq!(ws2.id, "ws-0041e223");
        assert_eq!(ws2.projects.len(), 1);
        assert_eq!(rt.list_workspaces().workspaces.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}
