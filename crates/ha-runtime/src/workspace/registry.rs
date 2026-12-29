use super::*;
impl KernelRuntime {
    pub fn list_workspaces(&self) -> WorkspaceRegistry {
        let (mut reg, live_tasks, active_ids) = {
            let cfg = self.read_config();
            let ws_st = self.read_workspaces();
            let mut reg = ws_st.workspaces.clone();
            drop(ws_st);
            for p in &mut reg.global_projects {
                let conc = self.resolve_project_concurrency_in_state(&cfg, Some(&p.id));
                p.high_concurrency = conc.high_concurrency;
                p.max_concurrency = conc.max_concurrency;
                p.berserk_mode = conc.berserk_mode;
            }
            for w in &mut reg.workspaces {
                for p in &mut w.projects {
                    let conc = self.resolve_project_concurrency_in_state(&cfg, Some(&p.id));
                    p.high_concurrency = conc.high_concurrency;
                    p.max_concurrency = conc.max_concurrency;
                    p.berserk_mode = conc.berserk_mode;
                }
            }
            drop(cfg);
            let st = self.read_scheduler();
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
                    let mut cloned = t.as_ref().clone();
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
        let configured_self_source = self.read_config().self_source_repo_path.clone();
        let self_source_repo_path = effective_self_source_repo_path(configured_self_source.as_deref());
        let ws = WorkspaceNode {
            id: ws_id,
            name: resolved_name,
            cwd: cwd.trim().to_string(),
            machine_id: norm_machine_id,
            machine_name: norm_machine_name,
            projects: vec![make_project(&proj_id, "新项目", cwd.trim(), false)],
        };
        let ws_snap = {
            let mut st = self.write_workspaces();
            st.workspaces.workspaces.push(ws.clone());
            reconcile_self_source_projects(
                &mut st.workspaces,
                self_source_repo_path.as_deref(),
                configured_self_source.is_none(),
            );
            st.workspaces.clone()
        };
        save_workspaces(&self.config.data_root, &ws_snap);
        ws_snap
            .workspaces
            .into_iter()
            .find(|w| w.id == ws.id)
            .unwrap_or(ws)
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
                ha_types::atomic_fs::ensure_dir(path).map_err(|e| {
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
            let mut st = self.write_workspaces();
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
            let st = self.read_config();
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

fn migrate_legacy_global_chat_and_agent_files(cfg: &KernelRuntimeConfig) {
    for role_suffix in ha_operators::runtime_policy_tables::legacy_global_migration_role_suffixes() {
        let old_chat = cfg.data_root.join("chat").join(format!("{}_{role_suffix}.jsonl", ha_types::LEGACY_GLOBAL_PROJECT_ID));
        let new_chat = cfg.data_root.join("chat").join(format!("{DEFAULT_GLOBAL_PROJECT_ID}_{role_suffix}.jsonl"));
        if old_chat.exists() && !new_chat.exists() {
            if let Err(err) = ha_types::atomic_fs::rename_path(&old_chat, &new_chat) {
                eprintln!("[ha-runtime][workspace] migrate legacy chat {} -> {} failed: {err}", old_chat.display(), new_chat.display());
            }
        }
        let old_agent_dir = cfg.data_root.join("agents").join(format!("{}_{role_suffix}", ha_types::LEGACY_GLOBAL_PROJECT_ID));
        let new_agent_dir = cfg.data_root.join("agents").join(format!("{DEFAULT_GLOBAL_PROJECT_ID}_{role_suffix}"));
        if old_agent_dir.exists() && !new_agent_dir.exists() {
            if let Err(err) = ha_types::atomic_fs::rename_path(&old_agent_dir, &new_agent_dir) {
                eprintln!("[ha-runtime][workspace] migrate legacy agent dir {} -> {} failed: {err}", old_agent_dir.display(), new_agent_dir.display());
            }
        }
    }
}

pub(crate) fn compiled_self_source_repo_root() -> Option<String> {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_string_lossy().into_owned())
}

pub(crate) fn effective_self_source_repo_path(configured: Option<&str>) -> Option<String> {
    configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(compiled_self_source_repo_root)
}

fn canonicalize_path_for_match(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::Path::new(trimmed);
    std::fs::canonicalize(path)
        .ok()
        .or_else(|| path.is_absolute().then(|| path.to_path_buf()))
}

fn is_humanagent_self_source_checkout(cwd: &str) -> bool {
    let root = std::path::Path::new(cwd.trim());
    root.is_absolute()
        && root.join("crates/ha-runtime/Cargo.toml").is_file()
        && root.join("crates/ha-server/Cargo.toml").is_file()
        && root.join("crates/ha-ui/Cargo.toml").is_file()
}

pub(crate) fn reconcile_self_source_projects(
    reg: &mut WorkspaceRegistry,
    effective_repo_path: Option<&str>,
    allow_checkout_fallback: bool,
) -> bool {
    let target_canon = effective_repo_path.and_then(canonicalize_path_for_match);
    let mut changed = false;
    for p in &mut reg.global_projects {
        if p.is_self_source {
            p.is_self_source = false;
            changed = true;
        }
        if ha_operators::runtime_policy_tables::reconcile_default_agents_scoped(
            &mut p.agents,
            &p.id,
            true,
            false,
        ) {
            changed = true;
        }
    }
    let matched_id: Option<String> = reg
        .workspaces
        .iter()
        .flat_map(|w| w.projects.iter())
        .find(|p| {
            if let (Some(ref target), Some(ref cwd)) =
                (&target_canon, canonicalize_path_for_match(&p.cwd))
            {
                cwd == target
            } else {
                false
            }
        })
        .or_else(|| {
            allow_checkout_fallback.then(|| {
                reg.workspaces
                    .iter()
                    .flat_map(|w| w.projects.iter())
                    .find(|p| is_humanagent_self_source_checkout(&p.cwd))
            })?
        })
        .map(|p| p.id.clone());
    for ws in &mut reg.workspaces {
        for p in &mut ws.projects {
            let is_match = matched_id.as_deref() == Some(p.id.as_str());
            if p.is_self_source != is_match {
                p.is_self_source = is_match;
                changed = true;
            }
            if ha_operators::runtime_policy_tables::reconcile_default_agents_scoped(
                &mut p.agents,
                &p.id,
                false,
                is_match,
            ) {
                changed = true;
            }
        }
    }
    changed
}

pub(crate) fn make_project(id: &str, name: &str, cwd: &str, is_global: bool) -> ProjectNode {
    let agents = ha_operators::runtime_policy_tables::default_agent_nodes_for_project_scoped(
        id, is_global, false,
    );
    ProjectNode {
        id: id.into(),
        name: name.into(),
        cwd: cwd.into(),
        name_locked: is_global,
        is_self_source: false,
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

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct RuntimeSettingsDocument {
    pub sandbox_mode: Option<SandboxMode>,
    pub project_overrides: std::collections::HashMap<String, ProjectConcurrencyConfig>,
    pub save_success_logs: bool,
    pub busy_input_mode: ha_types::BusyInputMode,
    pub stats_timezone: String,
    pub memory_audit_trigger_mode: Option<ha_types::MemoryAuditTriggerMode>,
    pub self_source_repo_path: Option<String>,
    pub rsi_auto_evolve_enabled: bool,
    pub bedrock_tunables: ha_types::BedrockTunables,
    /// Optional per-model context window overrides. Keys may be `"provider/model"`,
    /// `"model"`, or `"provider"`; values below 16K are ignored. Falls back to the
    /// global `context_window_tokens` when no key matches.
    pub model_context_windows: std::collections::BTreeMap<String, usize>,
}

impl Default for RuntimeSettingsDocument {
    fn default() -> Self {
        Self {
            sandbox_mode: None,
            project_overrides: std::collections::HashMap::new(),
            save_success_logs: false,
            busy_input_mode: ha_types::BusyInputMode::Steer,
            stats_timezone: ha_operators::stats_op::DEFAULT_STATS_TIMEZONE.to_string(),
            memory_audit_trigger_mode: None,
            self_source_repo_path: None,
            rsi_auto_evolve_enabled: false,
            bedrock_tunables: ha_types::BedrockTunables::default(),
            model_context_windows: std::collections::BTreeMap::new(),
        }
    }
}

static RUNTIME_SETTINGS_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn runtime_settings_table(
    data_root: &std::path::Path,
) -> ha_store::TypedStateTable<RuntimeSettingsDocument> {
    ha_store::TypedStateTable::new(data_root.join("runtime-settings.json"))
}

fn normalize_runtime_settings_doc(mut doc: RuntimeSettingsDocument) -> RuntimeSettingsDocument {
    let tz = doc.stats_timezone.trim();
    doc.stats_timezone = if tz.is_empty() {
        ha_operators::stats_op::DEFAULT_STATS_TIMEZONE.to_string()
    } else {
        tz.to_string()
    };
    doc.self_source_repo_path = doc
        .self_source_repo_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    doc.bedrock_tunables =
        ha_operators::bedrock_tunables_op::clamp_bedrock_tunables(doc.bedrock_tunables);
    doc.model_context_windows = doc
        .model_context_windows
        .into_iter()
        .filter_map(|(key, window)| {
            let key = key.trim().to_ascii_lowercase();
            if key.is_empty() || window < 16_384 {
                None
            } else {
                Some((key, window))
            }
        })
        .collect();
    doc
}

fn queued_prompts_table(
    data_root: &std::path::Path,
) -> ha_store::TypedStateTable<Vec<ha_types::QueuedPromptItem>> {
    ha_store::TypedStateTable::new(data_root.join("queued-prompts.json"))
}

pub(crate) fn load_or_init_workspaces(
    cfg: &KernelRuntimeConfig,
    configured_self_source_repo_path: Option<&str>,
) -> WorkspaceRegistry {
    let effective_repo = effective_self_source_repo_path(configured_self_source_repo_path);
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
                        migrate_legacy_global_chat_and_agent_files(cfg);
                        migrated = true;
                    }
                    if let Some(canonical_name) = ha_operators::runtime_policy_tables::canonical_global_project_name(&p.name) {
                        p.name = canonical_name.into();
                        migrated = true;
                    }
                }
                if reconcile_self_source_projects(
                    &mut reg,
                    effective_repo.as_deref(),
                    configured_self_source_repo_path.is_none(),
                ) {
                    migrated = true;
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
                if let Err(err) = ha_types::atomic_fs::copy_file(path, &backup) {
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

pub(crate) fn load_runtime_settings_doc(
    data_root: &std::path::Path,
) -> RuntimeSettingsDocument {
    match runtime_settings_table(data_root).read_optional() {
        Ok(Some(doc)) => normalize_runtime_settings_doc(doc),
        Ok(None) => RuntimeSettingsDocument::default(),
        Err(err) => {
            eprintln!("[ha-runtime] load_runtime_settings_doc failed: {err}");
            RuntimeSettingsDocument::default()
        }
    }
}

pub(crate) fn read_runtime_settings_doc_strict(
    data_root: &std::path::Path,
) -> Result<RuntimeSettingsDocument, String> {
    let table = runtime_settings_table(data_root);
    let doc = table
        .read_optional()
        .map_err(|e| format!("failed to read {}: {e}", table.path().display()))?
        .unwrap_or_default();
    Ok(normalize_runtime_settings_doc(doc))
}

pub(crate) fn update_runtime_settings_doc(
    data_root: &std::path::Path,
    mutate: impl FnOnce(&mut RuntimeSettingsDocument),
) -> Result<RuntimeSettingsDocument, String> {
    let _guard = RUNTIME_SETTINGS_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let table = runtime_settings_table(data_root);
    let mut doc = table
        .read_optional()
        .map_err(|e| format!("failed to read {}: {e}", table.path().display()))?
        .unwrap_or_default();
    mutate(&mut doc);
    table
        .write(&doc)
        .map_err(|e| format!("failed to persist {}: {e}", table.path().display()))?;
    Ok(doc)
}

pub(crate) struct RuntimeSettingsSaveValues<'a> {
    pub mode: SandboxMode,
    pub overrides: &'a std::collections::HashMap<String, ProjectConcurrencyConfig>,
    pub save_success_logs: bool,
    pub busy_input_mode: ha_types::BusyInputMode,
    pub stats_timezone: &'a str,
    pub memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
    pub self_source_repo_path: Option<&'a str>,
}

pub(crate) fn save_runtime_settings(
    data_root: &std::path::Path,
    values: RuntimeSettingsSaveValues<'_>,
) -> Result<(), String> {
    update_runtime_settings_doc(data_root, |doc| {
        doc.sandbox_mode = Some(values.mode);
        doc.project_overrides = values.overrides.clone();
        doc.save_success_logs = values.save_success_logs;
        doc.busy_input_mode = values.busy_input_mode;
        doc.stats_timezone = values.stats_timezone.to_string();
        doc.memory_audit_trigger_mode = Some(values.memory_audit_trigger_mode);
        doc.self_source_repo_path = values
            .self_source_repo_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        // Existing `doc.rsi_auto_evolve_enabled` and `doc.bedrock_tunables` are preserved atomically.
    })
    .map(|_| ())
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


impl KernelRuntime {
    pub fn base_charter_md_path(&self) -> std::path::PathBuf {
        self.config.data_root.join("charters").join("base_charter.md")
    }

    pub fn ensure_or_read_base_charter_md(&self) -> (std::path::PathBuf, String) {
        let path = self.base_charter_md_path();
        if let Ok(existing) = std::fs::read_to_string(&path) {
            if !existing.trim().is_empty() {
                return (path, existing);
            }
        }
        let default_md = ha_config::default_base_charter_md().to_string();
        if let Err(err) = ha_store::write_file_atomic(&path, &default_md) {
            eprintln!(
                "[ha-runtime][charter] failed to initialize base_charter.md at {}: {err}",
                path.display()
            );
        }
        (path, default_md)
    }

    pub fn update_base_charter_md(&self, body: &str) -> Result<std::path::PathBuf, String> {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err("charter.update(scope=\"base\") body 不能为空".to_string());
        }
        let path = self.base_charter_md_path();
        let normalized = format!("{trimmed}\n");
        ha_store::write_file_atomic(&path, &normalized)
            .map_err(|e| format!("无法写入全局基础宪章 {}: {e}", path.display()))?;
        Ok(path)
    }

    pub fn find_registered_project_node(&self, project_id: &str) -> Option<crate::ProjectNode> {
        let target_trim = project_id.trim();
        if target_trim.is_empty() || ha_types::is_global_project(target_trim) {
            return None;
        }
        let target_canon = ha_types::canonical_project_id(target_trim);
        let ws_st = self.read_workspaces();
        ws_st
            .workspaces
            .global_projects
            .iter()
            .chain(ws_st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .find(|p| {
                !ha_types::is_global_project(&p.id)
                    && (p.id == target_trim
                        || ha_types::canonical_project_id(&p.id) == target_canon)
            })
            .cloned()
    }

    pub fn ensure_or_load_project_charter(
        &self,
        project_id: &str,
    ) -> Option<(std::path::PathBuf, ha_operators::charter_op::ProjectCharterDoc)> {
        let node = self.find_registered_project_node(project_id)?;
        let cwd_trimmed = node.cwd.trim();
        if cwd_trimmed.is_empty() {
            return None;
        }
        let cwd_dir = std::path::Path::new(cwd_trimmed);
        if !cwd_dir.is_dir() {
            return None;
        }
        let charter_path = cwd_dir.join(".agents").join("CHARTER.md");
        if charter_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&charter_path) {
                let mut doc = ha_operators::charter_op::parse_project_charter_md(
                    &raw,
                    &node.id,
                    &node.name,
                    node.auto_audit_enabled,
                    node.auto_dispatch_bugs_enabled,
                );
                // SSOT sync: runtime ProjectNode automation flags remain authoritative on load.
                doc.card.autonomy.auto_discover_bugs = node.auto_audit_enabled;
                doc.card.autonomy.auto_heal_bugs = node.auto_dispatch_bugs_enabled;
                Self::reconcile_git_exclude_for_charter_status(cwd_dir, doc.card.charter_status);
                return Some((charter_path, doc));
            }
        }
        // Zero-block silent default template materialization when .agents/CHARTER.md is absent.
        let doc = ha_operators::charter_op::build_default_project_charter(
            &node.id,
            &node.name,
            node.auto_audit_enabled,
            node.auto_dispatch_bugs_enabled,
        );
        let serialized = ha_operators::charter_op::serialize_project_charter_md(&doc);
        if let Err(err) = ha_store::write_file_atomic(&charter_path, &serialized) {
            eprintln!(
                "[ha-runtime][charter] failed to materialize default CHARTER.md at {}: {err}",
                charter_path.display()
            );
        } else {
            Self::reconcile_git_exclude_for_charter_status(cwd_dir, doc.card.charter_status);
        }
        Some((charter_path, doc))
    }

    pub(crate) fn resolve_git_common_dir(cwd_dir: &std::path::Path) -> Option<std::path::PathBuf> {
        let dot_git = cwd_dir.join(".git");
        let git_dir = if dot_git.is_dir() {
            dot_git
        } else if dot_git.is_file() {
            let raw = std::fs::read_to_string(&dot_git).ok()?;
            let rel = raw.trim().strip_prefix("gitdir:")?.trim();
            let p = std::path::Path::new(rel);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd_dir.join(p)
            }
        } else {
            return None;
        };
        let commondir_file = git_dir.join("commondir");
        if commondir_file.is_file() {
            if let Ok(raw_common) = std::fs::read_to_string(&commondir_file) {
                let trimmed = raw_common.trim();
                if !trimmed.is_empty() {
                    let cp = std::path::Path::new(trimmed);
                    return Some(if cp.is_absolute() {
                        cp.to_path_buf()
                    } else {
                        git_dir.join(cp)
                    });
                }
            }
        }
        Some(git_dir)
    }

    pub(crate) fn reconcile_git_exclude_for_charter_status(
        cwd_dir: &std::path::Path,
        status: ha_operators::charter_op::CharterStatus,
    ) {
        const MARKER: &str = "# humanagent-template-charter";
        const ENTRY: &str = "/.agents/CHARTER.md";
        let Some(common_dir) = Self::resolve_git_common_dir(cwd_dir) else {
            return;
        };
        let exclude_path = common_dir.join("info").join("exclude");
        let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
        match status {
            ha_operators::charter_op::CharterStatus::TemplateDefault
            | ha_operators::charter_op::CharterStatus::Muted => {
                if existing.lines().any(|l| l.trim() == ENTRY || l.trim() == ".agents/CHARTER.md") {
                    return;
                }
                let mut next = existing;
                if !next.is_empty() && !next.ends_with('\n') {
                    next.push('\n');
                }
                next.push_str(MARKER);
                next.push('\n');
                next.push_str(ENTRY);
                next.push('\n');
                if let Err(err) = ha_store::write_file_atomic(&exclude_path, &next) {
                    eprintln!(
                        "[ha-runtime][charter] failed to update git exclude {}: {err}",
                        exclude_path.display()
                    );
                }
            }
            ha_operators::charter_op::CharterStatus::Customized => {
                if !existing.contains(MARKER) {
                    return;
                }
                let mut kept = Vec::new();
                let mut skip_next_entry = false;
                for line in existing.lines() {
                    if line.trim() == MARKER {
                        skip_next_entry = true;
                        continue;
                    }
                    if skip_next_entry && line.trim() == ENTRY {
                        skip_next_entry = false;
                        continue;
                    }
                    skip_next_entry = false;
                    kept.push(line);
                }
                let mut next = kept.join("\n");
                if !next.is_empty() {
                    next.push('\n');
                }
                if let Err(err) = ha_store::write_file_atomic(&exclude_path, &next) {
                    eprintln!(
                        "[ha-runtime][charter] failed to clean git exclude {}: {err}",
                        exclude_path.display()
                    );
                }
            }
        }
    }

    pub fn collect_all_project_charter_cards(
        &self,
    ) -> Vec<ha_operators::charter_op::ProjectCharterCard> {
        let nodes: Vec<crate::ProjectNode> = {
            let ws_st = self.read_workspaces();
            ws_st
                .workspaces
                .global_projects
                .iter()
                .chain(ws_st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .filter(|p| !ha_types::is_global_project(&p.id))
                .cloned()
                .collect()
        };
        let mut cards: Vec<ha_operators::charter_op::ProjectCharterCard> = nodes
            .into_iter()
            .map(|node| {
                if let Some((_, doc)) = self.ensure_or_load_project_charter(&node.id) {
                    doc.card
                } else {
                    ha_operators::charter_op::build_default_project_charter(
                        &node.id,
                        &node.name,
                        node.auto_audit_enabled,
                        node.auto_dispatch_bugs_enabled,
                    )
                    .card
                }
            })
            .collect();
        cards.sort_by(|a, b| a.project_id.cmp(&b.project_id));
        cards.dedup_by(|a, b| a.project_id == b.project_id);
        cards
    }

    pub fn apply_project_charter_update(
        &self,
        project_id: &str,
        patch: ha_operators::charter_op::CharterPatchInput,
    ) -> Result<(std::path::PathBuf, ha_operators::charter_op::ProjectCharterDoc), String> {
        let node = self
            .find_registered_project_node(project_id)
            .ok_or_else(|| format!("未找到已注册项目 `{project_id}`"))?;
        let (charter_path, mut doc) = self
            .ensure_or_load_project_charter(&node.id)
            .ok_or_else(|| format!("项目 `{}` 工作目录不存在或不可写，无法落盘 .agents/CHARTER.md", node.id))?;
        let next_auto_discover = patch.auto_discover_bugs;
        let next_auto_heal = patch.auto_heal_bugs;
        ha_operators::charter_op::apply_charter_patch(&mut doc, patch);
        if next_auto_discover.is_some() || next_auto_heal.is_some() {
            let updated_node = self
                .update_project_with_automation(
                    &node.id,
                    super::ProjectAutomationPatch {
                        auto_audit_enabled: next_auto_discover,
                        auto_dispatch_bugs_enabled: next_auto_heal,
                        ..Default::default()
                    },
                )
                .map_err(|e| format!("同步项目内核自治开关失败：{e}"))?;
            doc.card.autonomy.auto_discover_bugs = updated_node.auto_audit_enabled;
            doc.card.autonomy.auto_heal_bugs = updated_node.auto_dispatch_bugs_enabled;
        }
        let serialized = ha_operators::charter_op::serialize_project_charter_md(&doc);
        ha_store::write_file_atomic(&charter_path, &serialized)
            .map_err(|e| format!("写入项目协作宪章 {} 失败：{e}", charter_path.display()))?;
        Self::reconcile_git_exclude_for_charter_status(
            std::path::Path::new(node.cwd.trim()),
            doc.card.charter_status,
        );
        Ok((charter_path, doc))
    }

    pub(crate) fn maybe_stamp_charter_explore_on_user_output(
        &self,
        caller_role: ha_types::ConsoleAgentRole,
        is_subagent_or_tech_master: bool,
        project_id: &str,
        user_text: &str,
        is_terminal_close_or_yield: bool,
    ) {
        if is_subagent_or_tech_master
            || caller_role != ha_types::ConsoleAgentRole::Explicit
            || ha_types::is_global_project(project_id)
            || user_text.trim().is_empty()
        {
            return;
        }
        let Some((_, doc)) = self.ensure_or_load_project_charter(project_id) else {
            return;
        };
        if doc.card.charter_status != ha_operators::charter_op::CharterStatus::TemplateDefault {
            return;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let matches_charter_topic = ha_operators::charter_op::is_charter_explore_text(user_text);
        let nudge_was_active_on_terminal_turn = is_terminal_close_or_yield
            && ha_operators::charter_op::should_emit_charter_explore_nudge(
                caller_role,
                true,
                doc.card.charter_status,
                doc.card.last_explore_prompt_at_ms,
                now_ms,
            );
        if !matches_charter_topic && !nudge_was_active_on_terminal_turn {
            return;
        }
        if let Err(err) = self.apply_project_charter_update(
            project_id,
            ha_operators::charter_op::CharterPatchInput {
                stamp_explore_prompt_at_ms: Some(now_ms),
                ..Default::default()
            },
        ) {
            eprintln!(
                "[ha-runtime][charter] failed to stamp 24h explore prompt cooldown for {project_id}: {err}"
            );
        }
    }

    pub fn build_charter_governance_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        self.build_charter_governance_prompt_with_nudge(role, project_id, now_ms, true)
    }

    pub(crate) fn build_charter_governance_prompt_with_nudge(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
        now_ms: i64,
        allow_nudge: bool,
    ) -> Option<String> {
        let vis = ha_operators::charter_op::lookup_charter_context_visibility(role);
        if !vis.include_l1_base && !vis.include_l1_cards_directory && !vis.include_own_l2_body {
            return None;
        }
        let concrete_pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s));
        let own_loaded = concrete_pid.and_then(|pid| self.ensure_or_load_project_charter(pid));
        let all_cards = if vis.include_l1_cards_directory {
            self.collect_all_project_charter_cards()
        } else {
            Vec::new()
        };
        // For non-CEO roles on synthetic/unregistered project scopes with zero registered projects,
        // skip emitting standalone boilerplate so isolated memory unit tests remain clean.
        if role != ha_types::ConsoleAgentRole::Ceo && own_loaded.is_none() && all_cards.is_empty() {
            return None;
        }
        let (base_path, base_md) = if vis.include_l1_base {
            let (p, md) = self.ensure_or_read_base_charter_md();
            (p.display().to_string(), md)
        } else {
            (String::new(), String::new())
        };
        let emit_nudge = allow_nudge
            && own_loaded.as_ref().is_some_and(|(_, doc)| {
                ha_operators::charter_op::should_emit_charter_explore_nudge(
                    role,
                    true,
                    doc.card.charter_status,
                    doc.card.last_explore_prompt_at_ms,
                    now_ms,
                )
            });
        let own_path_owned = own_loaded.as_ref().map(|(p, _)| p.display().to_string());
        let own_ref_clean = own_loaded
            .as_ref()
            .zip(own_path_owned.as_deref())
            .map(|((_, doc), path_str)| (path_str, doc));
        ha_operators::charter_op::render_charter_context_section(
            role,
            &base_path,
            &base_md,
            &all_cards,
            own_ref_clean,
            emit_nudge,
        )
    }

    pub(crate) fn build_charter_explore_nudge_tail(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
        now_ms: i64,
    ) -> Option<String> {
        let vis = ha_operators::charter_op::lookup_charter_context_visibility(role);
        if !vis.allow_explore_nudge {
            return None;
        }
        let concrete_pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))?;
        let (charter_path, doc) = self.ensure_or_load_project_charter(concrete_pid)?;
        if !ha_operators::charter_op::should_emit_charter_explore_nudge(
            role,
            true,
            doc.card.charter_status,
            doc.card.last_explore_prompt_at_ms,
            now_ms,
        ) {
            return None;
        }
        let charter_path_str = charter_path.display();
        Some(format!(
            "<charter-exploration-nudge projectId=\"{}\" path=\"{charter_path_str}\" frequency=\"max_once_per_24h\">\n本项目当前使用默认协作宪章模板（`charter_status=template_default`），且今日尚未提醒。请先正常完成并收口用户当前核心诉求（勿因宪章提醒把已完成任务挂起为 `ask.user` 阻塞态）；仅在收尾回复（`task.op(action=\"close\", userReply=...)` / `turn.end(userSummary=...)` / `user.reply`）末尾附一句轻量询问：是否需要一起定制本项目的专属协作宪章（开发边界与 Non-Goals、演进契约、解 Bug 归因与自治开关）。待用户下一轮确认同意后，再按 `grill-me` 通过 `ask.user` 逐项定规并调 `tool.call(name=\"charter.update\", arguments={{\"charterStatus\":\"customized\", ...}})` 落盘；若用户明确永久不再提醒，调 `charter.update` 设 `charterStatus=\"muted\"`。\n</charter-exploration-nudge>",
            doc.card.project_id
        ))
    }
}
