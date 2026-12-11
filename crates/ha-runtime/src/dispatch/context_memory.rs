use crate::KernelRuntime;
use ha_types::{TaskSnapshot, ToolCall, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub(super) async fn handle_context_memory_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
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
                let vis = ha_operators::fsm::lookup_scope_visibility(
                    ha_types::ConsoleAgentRole::from_agent_key(holder),
                );
                let pid = if vis.can_query_foreign_project_scope {
                    call.arguments
                        .get("projectId")
                        .and_then(|v| v.as_str())
                        .or(snap.project_id.as_deref())
                } else {
                    snap.project_id.as_deref()
                };
                Some(ok(self.scope_status(holder, pid).to_string()))
            }
            "policy.manage" => {
                let actor_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(holder, None, false);
                let actor_role = actor_policy.base_role;
                let actor_pid = snap.project_id.as_deref().or_else(|| {
                    let p = ha_types::project_id_from_agent_key(holder);
                    if p.is_empty() {
                        None
                    } else {
                        Some(p)
                    }
                });
                let action = call
                    .arguments
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("inspect")
                    .trim();
                let requested_scope = call
                    .arguments
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or(if actor_policy.can_manage_global_workspace {
                        "global"
                    } else {
                        "project"
                    });
                let target_pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(actor_pid);

                if action == "inspect" {
                    let overrides = self.get_runtime_policy_overrides();
                    let ws_override = snap.workspace_cwd.as_deref().map(std::path::Path::new);
                    let view = self.resolve_effective_permission_view(
                        Some(holder),
                        target_pid,
                        ws_override,
                        snap.subagent_role,
                        snap.is_design_member(),
                        &snap.write_scope,
                        &snap.approved_extra_paths,
                    );
                    return Some(ok(json!({
                        "ok": true,
                        "actor": holder,
                        "actorRole": actor_role,
                        "actorProjectId": actor_pid,
                        "targetProjectId": target_pid,
                        "sandboxMode": view.sandbox_mode,
                        "turboOutsideWorkspaceWriteAllowed": view.turbo_outside_workspace_write_allowed,
                        "roleSandboxUnrestricted": view.role_sandbox_unrestricted,
                        "writeScopeExtendsSandbox": view.write_scope_extends_sandbox,
                        "projectWorkspaceCwd": view.primary_path,
                        "projectAllowedPaths": view.registered_allowed_paths,
                        "linkedGitWorktrees": view.linked_git_worktrees,
                        "effectiveAllowedPaths": view.effective_allowed_paths,
                        "policyTable": ha_operators::fsm::export_effective_policy_table_json(&overrides),
                    })
                    .to_string()));
                }

                let mutation_scope = match requested_scope {
                    "global" => ha_operators::fsm::PolicyMutationScope::Global,
                    "project" => {
                        let Some(pid) = target_pid else {
                            return Some(err(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::InvalidInput,
                                "policy.manage(scope=project) 必须指定有效的 projectId",
                            )));
                        };
                        ha_operators::fsm::PolicyMutationScope::Project(pid)
                    }
                    other => {
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            &format!("policy.manage: 未知 scope `{other}`（仅支持 global / project）"),
                        )));
                    }
                };

                if let Err(reason) = ha_operators::fsm::authorize_policy_table_mutation(
                    actor_role,
                    actor_pid,
                    mutation_scope,
                ) {
                    return Some(err(reason));
                }

                match action {
                    "add_allowed_path" => {
                        let Some(pid) = target_pid else {
                            return Some(err("add_allowed_path 仅支持绑定到具体 projectId".to_string()));
                        };
                        let Some(path) = call
                            .arguments
                            .get("path")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            return Some(err("add_allowed_path 缺少非空 path 参数".to_string()));
                        };
                        match self.register_project_worktree_path(pid, path) {
                            Ok(paths) => Some(ok(json!({
                                "ok": true,
                                "action": "add_allowed_path",
                                "projectId": pid,
                                "allowedPaths": paths,
                            })
                            .to_string())),
                            Err(e) => Some(err(e.to_string())),
                        }
                    }
                    "remove_allowed_path" => {
                        let Some(pid) = target_pid else {
                            return Some(err("remove_allowed_path 仅支持绑定到具体 projectId".to_string()));
                        };
                        let Some(path) = call
                            .arguments
                            .get("path")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            return Some(err("remove_allowed_path 缺少非空 path 参数".to_string()));
                        };
                        let explicit_key = ha_types::default_explicit_agent_for_project(pid);
                        match self.remove_agent_allowed_path(&explicit_key, path) {
                            Ok(paths) => Some(ok(json!({
                                "ok": true,
                                "action": "remove_allowed_path",
                                "projectId": pid,
                                "allowedPaths": paths,
                            })
                            .to_string())),
                            Err(e) => Some(err(e.to_string())),
                        }
                    }
                    "update_policy" => match mutation_scope {
                        ha_operators::fsm::PolicyMutationScope::Global => {
                            let mut cur = self.get_runtime_policy_overrides();
                            if let Some(m) = call.arguments.get("roleSandboxUnrestricted") {
                                match serde_json::from_value(m.clone()) {
                                    Ok(parsed) => cur.role_sandbox_unrestricted = parsed,
                                    Err(e) => return Some(err(format!("roleSandboxUnrestricted 格式错误：{e}"))),
                                }
                            }
                            if let Some(m) = call.arguments.get("roleWriteScopeExtendsSandbox") {
                                match serde_json::from_value(m.clone()) {
                                    Ok(parsed) => cur.role_write_scope_extends_sandbox = parsed,
                                    Err(e) => return Some(err(format!("roleWriteScopeExtendsSandbox 格式错误：{e}"))),
                                }
                            }
                            if let Some(m) = call.arguments.get("approvalRouteOverrides") {
                                match serde_json::from_value(m.clone()) {
                                    Ok(parsed) => cur.approval_route_overrides = parsed,
                                    Err(e) => return Some(err(format!("approvalRouteOverrides 格式错误：{e}"))),
                                }
                            }
                            match self.set_runtime_policy_overrides(cur, Some(holder)) {
                                Ok(saved) => Some(ok(json!({
                                    "ok": true,
                                    "scope": "global",
                                    "runtimeOverrides": saved,
                                })
                                .to_string())),
                                Err(e) => Some(err(e.to_string())),
                            }
                        }
                        ha_operators::fsm::PolicyMutationScope::Project(pid) => {
                            let cur_all = self.get_runtime_policy_overrides();
                            let mut pov = cur_all
                                .project_overrides
                                .get(pid)
                                .cloned()
                                .unwrap_or_default();
                            if let Some(m) = call.arguments.get("roleSandboxUnrestricted") {
                                match serde_json::from_value(m.clone()) {
                                    Ok(parsed) => pov.role_sandbox_unrestricted = parsed,
                                    Err(e) => return Some(err(format!("roleSandboxUnrestricted 格式错误：{e}"))),
                                }
                            }
                            if let Some(m) = call.arguments.get("roleWriteScopeExtendsSandbox") {
                                match serde_json::from_value(m.clone()) {
                                    Ok(parsed) => pov.role_write_scope_extends_sandbox = parsed,
                                    Err(e) => return Some(err(format!("roleWriteScopeExtendsSandbox 格式错误：{e}"))),
                                }
                            }
                            if let Some(m) = call.arguments.get("approvalRouteOverrides") {
                                match serde_json::from_value(m.clone()) {
                                    Ok(parsed) => pov.approval_route_overrides = parsed,
                                    Err(e) => return Some(err(format!("approvalRouteOverrides 格式错误：{e}"))),
                                }
                            }
                            match self.set_project_policy_override(pid, pov, Some(holder)) {
                                Ok(saved) => Some(ok(json!({
                                    "ok": true,
                                    "scope": "project",
                                    "projectId": pid,
                                    "projectOverride": saved.project_overrides.get(pid),
                                })
                                .to_string())),
                                Err(e) => Some(err(e.to_string())),
                            }
                        }
                    },
                    other => Some(err(format!(
                        "policy.manage: 未知 action `{other}`（仅支持 inspect / update_policy / add_allowed_path / remove_allowed_path）"
                    ))),
                }
            }
            "inbox.list" => {
                let category = call
                    .arguments
                    .get("category")
                    .and_then(|v| v.as_str())
                    .map(ha_types::InboxCategory::from_str_loose);
                let include_done = call
                    .arguments
                    .get("includeDone")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let items = self.list_inbox_items(Some(holder), category, include_done);
                Some(ok(json!({
                    "ok": true,
                    "agentKey": holder,
                    "count": items.len(),
                    "items": items,
                })
                .to_string()))
            }
            "inbox.claim" => {
                let ids: Vec<String> = call
                    .arguments
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                match self.claim_inbox_items(Some(holder), &ids, Some(task_id)) {
                    Ok(claimed) => Some(ok(json!({
                        "ok": true,
                        "claimedCount": claimed.len(),
                        "claimed": claimed,
                    })
                    .to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "inbox.complete" => {
                let ids: Vec<String> = call
                    .arguments
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let dismiss = call
                    .arguments
                    .get("dismiss")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match self.complete_inbox_items(&ids, dismiss) {
                    Ok(updated) => Some(ok(json!({
                        "ok": true,
                        "updatedCount": updated.len(),
                        "items": updated,
                    })
                    .to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "board.read" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(self.unified_state_snapshot(holder, pid).to_string()))
            }
            "session.list" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(self.list_agent_sessions_summary(holder, pid).to_string()))
            }
            "checkpoint.search" => {
                let kw = call.arguments.get("keyword").and_then(|v| v.as_str());
                let before = call.arguments.get("before").and_then(|v| v.as_str());
                let on_date = call.arguments.get("onDate").and_then(|v| v.as_str());
                let sort_asc = call.arguments.get("sort").and_then(|v| v.as_str()) == Some("asc");
                let results = self.search_checkpoints(Some(holder), kw, before, on_date, sort_asc);
                Some(ok(json!({ "count": results.len(), "checkpoints": results }).to_string()))
            }
            "checkpoint.edit" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                let cid = call.arguments.get("checkpointId").and_then(|v| v.as_str()).unwrap_or("");
                let title = call.arguments.get("title").and_then(|v| v.as_str());
                let summary = call.arguments.get("summary").and_then(|v| v.as_str());
                let detail = call.arguments.get("detail").and_then(|v| v.as_str());
                match self.edit_checkpoint(tid, cid, title, summary, detail) {
                    Ok(t) => Some(ok(json!({ "edited": true, "taskId": t.snapshot.task_id }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "checkpoint.prune" => {
                let ids: Vec<String> = call
                    .arguments
                    .get("checkpointIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                    .unwrap_or_default();
                let kw = call.arguments.get("keyword").and_then(|v| v.as_str());
                let before = call.arguments.get("before").and_then(|v| v.as_str());
                let on_date = call.arguments.get("onDate").and_then(|v| v.as_str());
                let dry_run = call.arguments.get("dryRun").and_then(|v| v.as_bool()).unwrap_or(false);
                let res = self.prune_checkpoints(Some(holder), &ids, kw, before, on_date, dry_run);
                Some(ok(res.to_string()))
            }
            "checkpoint.read" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let layers = self.store.get_checkpoint_index_layers(tid);
                let ckpts = self
                    .get_task(tid)
                    .map(|t| t.snapshot.checkpoints)
                    .unwrap_or_default();
                Some(ok(
                    json!({ "taskId": tid, "indexLayers": layers, "checkpoints": ckpts }).to_string(),
                ))
            }
            "workspace.create" => {
                if !ha_operators::fsm::lookup_role_policy_for_key(holder, None, false)
                    .can_manage_global_workspace
                {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                        &format!(
                            "角色边界拒绝：仅本地 CEO（{}）有权调用 workspace.create 创建工作区。",
                            ha_types::DEFAULT_CEO_AGENT_KEY
                        ),
                    )));
                }
                let raw_cwd = call
                    .arguments
                    .get("cwd")
                    .or_else(|| call.arguments.get("rootPath"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_cwd.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "workspace.create 必须提供非空 cwd 目录路径。",
                    )));
                }
                let name = call
                    .arguments
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let project_name = call
                    .arguments
                    .get("projectName")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let create_if_missing = call
                    .arguments
                    .get("createIfMissing")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let machine_id = call
                    .arguments
                    .get("machineId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "local")
                    .map(ToString::to_string);
                let machine_name = call
                    .arguments
                    .get("machineName")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);

                if machine_id.is_none() {
                    if self.is_inside_runtime_data_root(raw_cwd) {
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::SandboxPathOutsideWorkspace,
                            &format!(
                                "拒绝注册：路径「{raw_cwd}」位于 HumanAgent 内部运行态目录（{}）下，严禁将 task-notes/memory/tasks 等内部存储目录注册为用户工作区或项目。请直接读写文件，不要调用 workspace.create。",
                                self.config.data_root.display()
                            ),
                        )));
                    }
                    let path = std::path::Path::new(raw_cwd);
                    if !path.exists() {
                        if create_if_missing {
                            if let Err(e) = std::fs::create_dir_all(path) {
                                return Some(err(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                                    &format!("创建本地目录失败（{raw_cwd}）：{e}"),
                                )));
                            }
                        } else {
                            return Some(err(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                                &format!(
                                    "本地目录不存在：{raw_cwd}（如需自动建目录，请传 createIfMissing=true）"
                                ),
                            )));
                        }
                    } else if !path.is_dir() {
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            &format!("指定路径不是目录：{raw_cwd}"),
                        )));
                    }
                }

                // Idempotent lookup: if a workspace with the exact same (cwd, machineId) already exists, return it.
                let existing = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.workspaces
                        .workspaces
                        .iter()
                        .find(|w| w.cwd.trim() == raw_cwd && w.machine_id == machine_id)
                        .cloned()
                };
                if let Some(ws) = existing {
                    let remote_sync = if let Some(ref remote_id) = ws.machine_id {
                        Some(
                            self.sync_workspace_to_remote_node(remote_id, &ws, create_if_missing)
                                .await,
                        )
                    } else {
                        None
                    };
                    let proj_id = ws.projects.first().map(|p| p.id.clone());
                    let explicit_key = proj_id
                        .as_deref()
                        .map(|pid| ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Explicit));
                    return Some(ok(json!({
                        "ok": true,
                        "alreadyExists": true,
                        "workspace": ws,
                        "projectId": proj_id,
                        "explicitAgentKey": explicit_key,
                        "remoteSync": remote_sync,
                    })
                    .to_string()));
                }

                let mut ws = self.create_workspace_with_machine(
                    name,
                    raw_cwd,
                    machine_id.clone(),
                    machine_name,
                );
                if let (Some(pname), Some(first_proj)) = (project_name, ws.projects.first()) {
                    if let Ok(updated_proj) = self.update_project(&first_proj.id, Some(pname), None) {
                        if let Some(p0) = ws.projects.first_mut() {
                            *p0 = updated_proj;
                        }
                    }
                }
                let remote_sync = if let Some(ref remote_id) = machine_id {
                    Some(
                        self.sync_workspace_to_remote_node(remote_id, &ws, create_if_missing)
                            .await,
                    )
                } else {
                    None
                };
                let proj_id = ws.projects.first().map(|p| p.id.clone());
                let explicit_key = proj_id
                    .as_deref()
                    .map(|pid| ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Explicit));
                self.broadcast_update(
                    "workspaces.updated",
                    json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
                );
                self.record_dispatch_event(
                    task_id,
                    None,
                    None,
                    holder,
                    explicit_key.as_deref(),
                    None,
                    None,
                    "workspace.create",
                    "created",
                    None,
                    Some(&format!("{} ({})", ws.name, ws.cwd)),
                );
                Some(ok(json!({
                    "ok": true,
                    "alreadyExists": false,
                    "workspace": ws,
                    "projectId": proj_id,
                    "explicitAgentKey": explicit_key,
                    "remoteSync": remote_sync,
                })
                .to_string()))
            }
            "memory.commit_default" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&snap.title);
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                self.record_checkpoint_to_stream_memory(pid, task_id, &format!("mem-stream-{task_id}"), title, content);
                Some(ok(json!({ "committed": true, "projectId": pid, "layer": "stream" }).to_string()))
            }
            "memory.propose_approval" => {
                let scope_str = call
                    .arguments
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("project_memory");
                let scope = match scope_str {
                    "user_preference" => ha_types::MemoryTargetScope::UserPreference,
                    "global_memory" => ha_types::MemoryTargetScope::GlobalMemory,
                    "erp_skill" => ha_types::MemoryTargetScope::ErpSkill,
                    _ => ha_types::MemoryTargetScope::ProjectMemory,
                };
                let target_skill = if scope == ha_types::MemoryTargetScope::ErpSkill {
                    let raw_skill = call
                        .arguments
                        .get("targetSkill")
                        .or_else(|| call.arguments.get("target_skill"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    match crate::KernelRuntime::sanitize_erp_skill_slug(raw_skill) {
                        Ok(slug) => Some(slug),
                        Err(msg) => return Some(err(msg)),
                    }
                } else {
                    None
                };
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("语义与记忆待审提案");
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let conflict = call.arguments.get("conflict").and_then(|v| v.as_str());
                let full_content = if let Some(c) = conflict {
                    format!("{content}\n[冲突说明] {c}")
                } else {
                    content.to_string()
                };
                let entry = self.propose_memory_for_approval_with_skill(
                    scope,
                    pid,
                    Some(task_id),
                    title,
                    &full_content,
                    target_skill.as_deref(),
                );
                Some(ok(json!({ "proposed": true, "entry": entry }).to_string()))
            }
            _ => None,
        }
    }
}
