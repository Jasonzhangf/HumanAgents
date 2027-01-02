//! Real persistence handlers for Batch 2 kernel `/api/op/{resource}/{id}` ops
//! (workspaces/projects, runtime settings, bedrock tunables, agent paths, nodes, storage,
//! designs, bugs, memories, plugins, daemon controls, fs.open, system power mode).

use super::op_dispatch_table::{
    is_valid_busy_input_mode, resolve_design_op, resolve_misc_kernel_op, resolve_node_op,
    resolve_runtime_settings_op, resolve_storage_op, resolve_workspace_project_op, DesignOp,
    MiscKernelOp, NodeOp, RuntimeSettingsOp, StorageOp, WorkspaceProjectOp,
};
use crate::cluster;
use crate::host_ops::probe_macos_permissions;
use crate::runtime::MiniRuntime;
use crate::tools::{build_bug_record, check_path_safety};
use crate::util::{atomic_write_bytes, atomic_write_ptr, read_ptr};
use axum::http::StatusCode;
use mini_config::{DesignSession, DesignSessionStatus, WorkspaceRecord};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// Read `runtime-settings.json` as an object map (never fails on missing file).
pub(crate) fn load_settings_obj(rt: &MiniRuntime) -> Map<String, Value> {
    rt.store
        .load_runtime_settings()
        .ok()
        .flatten()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

fn mutate_settings<F>(rt: &MiniRuntime, f: F) -> Result<Value, (StatusCode, String)>
where
    F: FnOnce(&mut Map<String, Value>),
{
    rt.store
        .update_runtime_settings_locked(f)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Read persisted allowed paths for `agent_key` from `runtime-settings.json`.
pub(crate) fn load_agent_allowed_paths(rt: &MiniRuntime, agent_key: &str) -> Vec<String> {
    load_settings_obj(rt)
        .get("agentAllowedPaths")
        .and_then(Value::as_object)
        .and_then(|m| m.get(agent_key))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn save_workspaces_registry(rt: &MiniRuntime, reg: &Value) -> Result<(), (StatusCode, String)> {
    rt.store
        .save_json_locked(&rt.store.workspaces_json_path(), reg)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    rt.store.set_workspaces_registry_in_memory(reg.clone());
    Ok(())
}

fn json_merge_recursive(dst: &mut Value, src: &Value) {
    match (dst, src) {
        (Value::Object(dmap), Value::Object(smap)) => {
            for (k, v) in smap {
                json_merge_recursive(dmap.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (slot, other) => {
            *slot = other.clone();
        }
    }
}

fn copy_present_fields(dst: &mut Map<String, Value>, src: &Map<String, Value>, keys: &[&str]) {
    for &k in keys {
        if let Some(v) = src.get(k) {
            dst.insert(k.to_string(), v.clone());
        }
    }
}

fn matches_entity_id(item: &Value, id: &str) -> bool {
    item.get("id")
        .or_else(|| item.get("projectId"))
        .and_then(Value::as_str)
        .is_some_and(|s| s == id)
}

/// Handle `workspace.{create,update,create_project,delete}` and `project.{update,delete}`,
/// strictly preserving `{ "globalProjects": [...], "workspaces": [...] }` in `workspaces.json`.
pub(crate) fn handle_workspace_project_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
    ts: &str,
) -> Result<Value, (StatusCode, String)> {
    let mut reg = rt
        .store
        .load_workspaces_registry_json()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !reg.is_object() {
        reg = json!({ "globalProjects": [], "workspaces": [] });
    }
    let reg_obj = reg
        .as_object_mut()
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "invalid workspaces registry".to_string()))?;
    if !reg_obj.get("globalProjects").is_some_and(Value::is_array) {
        reg_obj.insert("globalProjects".to_string(), json!([]));
    }
    if !reg_obj.get("workspaces").is_some_and(Value::is_array) {
        reg_obj.insert("workspaces".to_string(), json!([]));
    }

    match resolve_workspace_project_op(op_key) {
        Some(WorkspaceProjectOp::UpsertWorkspace) => {
            let name = body.get("name").and_then(Value::as_str).unwrap_or(id);
            let cwd = body
                .get("cwd")
                .or_else(|| body.get("path"))
                .and_then(Value::as_str)
                .unwrap_or(".");
            let ws_arr = reg_obj
                .get_mut("workspaces")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "missing workspaces array".to_string()))?;
            if let Some(existing) = ws_arr.iter_mut().find(|w| matches_entity_id(w, id)) {
                if let Some(wm) = existing.as_object_mut() {
                    if body.get("name").is_some() {
                        wm.insert("name".to_string(), json!(name));
                    }
                    if body.get("cwd").is_some() || body.get("path").is_some() {
                        wm.insert("cwd".to_string(), json!(cwd));
                    }
                }
            } else {
                ws_arr.push(json!({
                    "id": id,
                    "name": name,
                    "cwd": cwd,
                    "createdAt": ts,
                    "projects": [],
                }));
            }
            save_workspaces_registry(rt, &reg)?;
            let rec = WorkspaceRecord {
                project_id: id.to_string(),
                name: name.to_string(),
                path: cwd.to_string(),
                created_at: ts.to_string(),
                extra: BTreeMap::new(),
            };
            rt.store
                .upsert_workspace(&rec)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "op": op_key, "workspace": rec }))
        }
        Some(WorkspaceProjectOp::CreateProject) => {
            let proj_id = body
                .get("projectId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
            let name = body.get("name").and_then(Value::as_str).unwrap_or(&proj_id);
            let cwd = body
                .get("cwd")
                .or_else(|| body.get("path"))
                .and_then(Value::as_str)
                .unwrap_or(".");
            let ws_arr = reg_obj
                .get_mut("workspaces")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "missing workspaces array".to_string()))?;
            let proj_entry = json!({
                "id": proj_id,
                "name": name,
                "cwd": cwd,
                "createdAt": ts,
            });
            if let Some(ws) = ws_arr.iter_mut().find(|w| matches_entity_id(w, id)) {
                let wm = ws
                    .as_object_mut()
                    .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "invalid workspace entry".to_string()))?;
                if !wm.get("projects").is_some_and(Value::is_array) {
                    wm.insert("projects".to_string(), json!([]));
                }
                if let Some(projects) = wm.get_mut("projects").and_then(Value::as_array_mut) {
                    if let Some(existing) = projects.iter_mut().find(|p| matches_entity_id(p, &proj_id)) {
                        if let Some(pm) = existing.as_object_mut() {
                            pm.insert("name".to_string(), json!(name));
                            pm.insert("cwd".to_string(), json!(cwd));
                        }
                    } else {
                        projects.push(proj_entry.clone());
                    }
                }
            } else {
                ws_arr.push(json!({
                    "id": id,
                    "name": id,
                    "cwd": cwd,
                    "createdAt": ts,
                    "projects": [proj_entry.clone()],
                }));
            }
            save_workspaces_registry(rt, &reg)?;
            Ok(json!({ "ok": true, "op": op_key, "workspaceId": id, "project": proj_entry }))
        }
        Some(WorkspaceProjectOp::DeleteWorkspace) => {
            let ws_arr = reg_obj
                .get_mut("workspaces")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "missing workspaces array".to_string()))?;
            let before = ws_arr.len();
            ws_arr.retain(|w| !matches_entity_id(w, id));
            let removed = before.saturating_sub(ws_arr.len());
            save_workspaces_registry(rt, &reg)?;
            Ok(json!({ "ok": true, "op": op_key, "id": id, "removed": removed }))
        }
        Some(WorkspaceProjectOp::UpdateProject) => {
            let src = body.as_object().ok_or_else(|| (StatusCode::BAD_REQUEST, "body must be object".to_string()))?;
            let allowed = [
                "name",
                "cwd",
                "nameLocked",
                "highConcurrency",
                "maxConcurrency",
                "berserkMode",
                "autoAuditEnabled",
                "autoAuditBugThreshold",
                "autoDispatchBugsEnabled",
                "autoDispatchIdleThreshold",
                "autoDispatchCooldownSecs",
            ];
            let mut updated_entry: Option<Value> = None;
            if let Some(gp) = reg_obj.get_mut("globalProjects").and_then(Value::as_array_mut) {
                for item in gp.iter_mut() {
                    if matches_entity_id(item, id) {
                        if let Some(pm) = item.as_object_mut() {
                            copy_present_fields(pm, src, &allowed);
                            updated_entry = Some(item.clone());
                        }
                    }
                }
            }
            if let Some(ws_arr) = reg_obj.get_mut("workspaces").and_then(Value::as_array_mut) {
                for ws in ws_arr.iter_mut() {
                    if let Some(projects) = ws.get_mut("projects").and_then(Value::as_array_mut) {
                        for item in projects.iter_mut() {
                            if matches_entity_id(item, id) {
                                if let Some(pm) = item.as_object_mut() {
                                    copy_present_fields(pm, src, &allowed);
                                    updated_entry = Some(item.clone());
                                }
                            }
                        }
                    }
                }
            }
            save_workspaces_registry(rt, &reg)?;

            let ov_keys = ["highConcurrency", "maxConcurrency", "berserkMode"];
            if ov_keys.iter().any(|k| src.contains_key(*k)) {
                mutate_settings(rt, |settings| {
                    let overrides = settings
                        .entry("projectOverrides".to_string())
                        .or_insert_with(|| json!({}));
                    if let Some(omap) = overrides.as_object_mut() {
                        let entry = omap.entry(id.to_string()).or_insert_with(|| json!({}));
                        if let Some(em) = entry.as_object_mut() {
                            copy_present_fields(em, src, &ov_keys);
                        }
                    }
                })?;
            }
            Ok(json!({ "ok": true, "op": op_key, "projectId": id, "project": updated_entry }))
        }
        Some(WorkspaceProjectOp::DeleteProject) => {
            let mut removed = 0usize;
            if let Some(gp) = reg_obj.get_mut("globalProjects").and_then(Value::as_array_mut) {
                let b = gp.len();
                gp.retain(|p| !matches_entity_id(p, id));
                removed += b.saturating_sub(gp.len());
            }
            if let Some(ws_arr) = reg_obj.get_mut("workspaces").and_then(Value::as_array_mut) {
                for ws in ws_arr.iter_mut() {
                    if let Some(projects) = ws.get_mut("projects").and_then(Value::as_array_mut) {
                        let b = projects.len();
                        projects.retain(|p| !matches_entity_id(p, id));
                        removed += b.saturating_sub(projects.len());
                    }
                }
            }
            save_workspaces_registry(rt, &reg)?;
            Ok(json!({ "ok": true, "op": op_key, "projectId": id, "removed": removed }))
        }
        None => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
    }
}

/// Handle `runtime.{set_mode,set_busy_input_mode,set_memory_audit_trigger_mode,set_bedrock_tunables,stop_intake}`.
pub(crate) fn handle_runtime_settings_op(
    rt: &MiniRuntime,
    op_key: &str,
    body: &Value,
) -> Result<Option<Value>, (StatusCode, String)> {
    match resolve_runtime_settings_op(op_key) {
        Some(RuntimeSettingsOp::SetMode) => {
            let mode = body
                .get("mode")
                .or_else(|| body.get("sandboxMode"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing mode".to_string()))?;
            mutate_settings(rt, |s| {
                s.insert("sandboxMode".to_string(), json!(mode));
            })?;
            Ok(Some(json!({ "ok": true, "op": op_key, "sandboxMode": mode })))
        }
        Some(RuntimeSettingsOp::SetBusyInputMode) => {
            let mode = body
                .get("mode")
                .or_else(|| body.get("busyInputMode"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| is_valid_busy_input_mode(s))
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "busyInputMode must be steer or queue".to_string()))?;
            mutate_settings(rt, |s| {
                s.insert("busyInputMode".to_string(), json!(mode));
            })?;
            Ok(Some(json!({ "ok": true, "op": op_key, "busyInputMode": mode })))
        }
        Some(RuntimeSettingsOp::SetMemoryAuditTriggerMode) => {
            let mode = body
                .get("mode")
                .or_else(|| body.get("memoryAuditTriggerMode"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing memoryAuditTriggerMode".to_string()))?;
            mutate_settings(rt, |s| {
                s.insert("memoryAuditTriggerMode".to_string(), json!(mode));
            })?;
            Ok(Some(json!({ "ok": true, "op": op_key, "memoryAuditTriggerMode": mode })))
        }
        Some(RuntimeSettingsOp::SetBedrockTunables) => {
            let incoming = body.get("tunables").unwrap_or(body);
            let mut merged_tunables = serde_json::to_value(&rt.declarative.snapshot().bundle.tunables)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            if let Value::Object(src) = incoming {
                let mut cleaned = src.clone();
                cleaned.remove("op");
                json_merge_recursive(&mut merged_tunables, &Value::Object(cleaned));
            } else {
                return Err((StatusCode::BAD_REQUEST, "tunables must be an object".to_string()));
            }
            // Validate strictly against `BedrockTunables` before touching disk.
            let validated: mini_config::tunables_sse::BedrockTunables =
                serde_json::from_value(merged_tunables.clone())
                    .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid tunables: {e}")))?;

            let overlay_path = rt.declarative.declarative_dir().join("overlay.json");
            let mut overlay: Value = if overlay_path.is_file() {
                let raw = fs::read_to_string(&overlay_path)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                serde_json::from_str(&raw).unwrap_or_else(|_| json!({}))
            } else {
                json!({})
            };
            if let Some(om) = overlay.as_object_mut() {
                om.insert("tunables".to_string(), serde_json::to_value(&validated).unwrap_or(merged_tunables));
            }
            let bytes = serde_json::to_vec_pretty(&overlay)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            atomic_write_bytes(&overlay_path, &bytes)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            let status = rt
                .declarative
                .reload()
                .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;
            Ok(Some(json!({
                "ok": true,
                "op": op_key,
                "declarative": status,
                "tunables": rt.declarative.snapshot().bundle.tunables,
            })))
        }
        Some(RuntimeSettingsOp::StopIntake) => {
            let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(true);
            mutate_settings(rt, |s| {
                s.insert("intakePaused".to_string(), json!(paused));
            })?;
            Ok(Some(json!({ "ok": true, "op": op_key, "intakePaused": paused })))
        }
        None => Ok(None),
    }
}

/// Handle `agent.add_path` and `agent.remove_path` with host safety guard.
pub(crate) fn handle_agent_path_op(
    rt: &MiniRuntime,
    op_key: &str,
    agent_key: &str,
    body: &Value,
) -> Result<Value, (StatusCode, String)> {
    let raw_path = body
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing path".to_string()))?
        .to_string();
    if op_key == "agent.add_path" {
        check_path_safety(&PathBuf::from(&raw_path))
            .map_err(|e| (StatusCode::FORBIDDEN, e.to_string()))?;
    }
    let mut updated = Vec::new();
    mutate_settings(rt, |s| {
        let map = s
            .entry("agentAllowedPaths".to_string())
            .or_insert_with(|| json!({}));
        if let Some(m) = map.as_object_mut() {
            let entry = m.entry(agent_key.to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = entry.as_array_mut() {
                if op_key == "agent.add_path" {
                    if !arr.iter().any(|v| v.as_str() == Some(raw_path.as_str())) {
                        arr.push(json!(raw_path));
                    }
                } else {
                    arr.retain(|v| v.as_str() != Some(raw_path.as_str()));
                }
                updated = arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect();
            }
        }
    })?;
    Ok(json!({ "ok": true, "op": op_key, "agentKey": agent_key, "allowedPaths": updated }))
}

/// Handle `node.{update_nickname,update_override,register_manual,archive}`.
pub(crate) fn handle_node_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
    ts: &str,
) -> Result<Value, (StatusCode, String)> {
    let mut rec = rt.store.load_cluster_state().unwrap_or_default();
    if rec.local_node_id.is_empty() {
        rec.local_node_id = rt.node_id.clone();
    }
    if rec.role.is_empty() {
        rec.role = rt.role.clone();
    }
    let target = body
        .get("nodeId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.trim());

    match resolve_node_op(op_key) {
        Some(NodeOp::UpdateNickname) => {
            let nickname = body.get("nickname").and_then(Value::as_str).unwrap_or("").trim();
            if target == rec.local_node_id || target == "local" {
                rec.extra.insert("localNickname".to_string(), json!(nickname));
            } else if let Some(peer) = rec
                .peers
                .iter_mut()
                .find(|p| cluster::extract_peer_id(p) == Some(target))
            {
                if let Some(pm) = peer.as_object_mut() {
                    pm.insert("nickname".to_string(), json!(nickname));
                }
            } else {
                return Err((StatusCode::NOT_FOUND, format!("NODE_NOT_FOUND:{target}")));
            }
            cluster::bump_sync_version(&mut rec);
            rec.updated_at = Some(ts.to_string());
        }
        Some(NodeOp::UpdateOverride) => {
            let Some(src) = body.as_object() else {
                return Err((StatusCode::BAD_REQUEST, "body must be object".to_string()));
            };
            let peer = rec
                .peers
                .iter_mut()
                .find(|p| cluster::extract_peer_id(p) == Some(target))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("NODE_NOT_FOUND:{target}")))?;
            if let Some(pm) = peer.as_object_mut() {
                for (k, v) in src {
                    if k != "op" {
                        pm.insert(k.clone(), v.clone());
                    }
                }
            }
            cluster::bump_sync_version(&mut rec);
            rec.updated_at = Some(ts.to_string());
        }
        Some(NodeOp::RegisterManual) => {
            let mut peer = body.get("peer").cloned().unwrap_or_else(|| body.clone());
            let pm = peer
                .as_object_mut()
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "peer must be object".to_string()))?;
            pm.remove("op");
            let pid = pm
                .get("nodeId")
                .or_else(|| pm.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| (!target.is_empty() && target != "global").then(|| target.to_string()))
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing peer nodeId".to_string()))?;
            pm.insert("nodeId".to_string(), json!(pid));
            if let Some(existing) = rec
                .peers
                .iter_mut()
                .find(|p| cluster::extract_peer_id(p) == Some(pid.as_str()))
            {
                if let Some(em) = existing.as_object_mut() {
                    for (k, v) in pm.iter() {
                        em.insert(k.clone(), v.clone());
                    }
                }
            } else {
                rec.peers.push(peer);
            }
            cluster::bump_sync_version(&mut rec);
            rec.updated_at = Some(ts.to_string());
        }
        Some(NodeOp::Archive) => {
            let archived = body.get("archived").and_then(Value::as_bool).unwrap_or(true);
            let peer = rec
                .peers
                .iter_mut()
                .find(|p| cluster::extract_peer_id(p) == Some(target))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("NODE_NOT_FOUND:{target}")))?;
            if let Some(pm) = peer.as_object_mut() {
                pm.insert("archived".to_string(), json!(archived));
            }
            cluster::bump_sync_version(&mut rec);
            rec.updated_at = Some(ts.to_string());
        }
        _ => return Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
    }
    rt.store
        .save_cluster_state(&rec)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(json!({ "ok": true, "op": op_key, "nodeId": target, "cluster": rec }))
}

/// Handle `storage.set_default` and `storage.probe_node`.
pub(crate) async fn handle_storage_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
) -> Result<Value, (StatusCode, String)> {
    match resolve_storage_op(op_key) {
        Some(StorageOp::SetDefault) => {
            let scope = body.get("scope").and_then(Value::as_str).unwrap_or("global");
            let project_id = body.get("projectId").and_then(Value::as_str).unwrap_or("");
            let node_id = body.get("nodeId").cloned().unwrap_or(Value::Null);
            let key = if scope == "project" && !project_id.is_empty() {
                format!("project:{project_id}")
            } else {
                "global".to_string()
            };
            let saved = mutate_settings(rt, |s| {
                let sd = s.entry("storageDefaults".to_string()).or_insert_with(|| json!({}));
                if let Some(m) = sd.as_object_mut() {
                    m.insert(key.clone(), node_id.clone());
                }
            })?;
            Ok(json!({
                "ok": true,
                "op": op_key,
                "scope": scope,
                "projectId": project_id,
                "nodeId": node_id,
                "storageDefaults": saved.get("storageDefaults"),
            }))
        }
        Some(StorageOp::ProbeNode) => {
            let target = body
                .get("nodeId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.trim());
            if target.is_empty() || target == "local" || target == rt.node_id {
                let root = rt.data_root();
                let exists = root.is_dir();
                return Ok(json!({
                    "ok": true,
                    "op": op_key,
                    "nodeId": rt.node_id,
                    "reachable": exists,
                    "dataRoot": root.display().to_string(),
                }));
            }
            let summary = cluster::probe_all_peers(rt).await;
            let matched = summary
                .get("peers")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|p| cluster::extract_peer_id(p) == Some(target))
                        .cloned()
                });
            Ok(json!({
                "ok": true,
                "op": op_key,
                "nodeId": target,
                "peer": matched,
                "summary": summary,
            }))
        }
        None => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
    }
}

/// Handle `design.{delete,deliver_bug,interject,update_participants}` plus lifecycle ops.
pub(crate) fn handle_design_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
    ts: &str,
) -> Result<Value, (StatusCode, String)> {
    let Some(design_op) = resolve_design_op(op_key) else {
        return Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}")));
    };
    if design_op == DesignOp::Delete {
        let path = rt.store.designs_dir().join(format!("{id}.json"));
        if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        if let Some(mut d) = rt.store.snapshot().designs.get(id).cloned() {
            if let Err(err) = mini_operators::try_apply_design_event(
                &mut d.status,
                mini_operators::DesignEvent::Stop,
            ) {
                crate::util::log_warn("design.delete fsm transition rejected", err);
            }
            d.extra.insert("deleted".to_string(), json!(true));
            d.updated_at = ts.to_string();
            rt.store
                .upsert_design(&d)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        return Ok(json!({ "ok": true, "op": op_key, "deleted": id }));
    }
    let mut design = rt
        .store
        .snapshot()
        .designs
        .get(id)
        .cloned()
        .unwrap_or_else(|| DesignSession {
            design_id: id.to_string(),
            project_id: body.get("projectId").and_then(Value::as_str).unwrap_or("default").to_string(),
            title: body.get("title").and_then(Value::as_str).unwrap_or("Design").to_string(),
            goal: body.get("goal").and_then(Value::as_str).unwrap_or("").to_string(),
            current_round: 1,
            round_budget: 3,
            status: DesignSessionStatus::Ready,
            doc_path: None,
            final_design_markdown: None,
            created_at: ts.to_string(),
            updated_at: ts.to_string(),
            extra: BTreeMap::new(),
        });
    match design_op {
        DesignOp::LifecycleTransition => {
            if let Some(ev) = mini_operators::resolve_design_event(op_key) {
                mini_operators::try_apply_design_event(&mut design.status, ev)
                    .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
            }
        }
        DesignOp::Interject => {
            let msg = body.get("message").or_else(|| body.get("text")).and_then(Value::as_str).unwrap_or("");
            let list = design.extra.entry("interjections".to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = list.as_array_mut() {
                arr.push(json!({ "message": msg, "actor": body.get("actor").and_then(Value::as_str).unwrap_or("human"), "ts": ts }));
            }
        }
        DesignOp::UpdateParticipants => {
            if let Some(parts) = body.get("participants") {
                design.extra.insert("participants".to_string(), parts.clone());
            }
        }
        DesignOp::DeliverBug => {
            let bug_id = format!("BUG-DES-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let mut bug_args = body.clone();
            if let Some(bm) = bug_args.as_object_mut() {
                bm.entry("projectId".to_string()).or_insert_with(|| json!(design.project_id));
                bm.entry("title".to_string()).or_insert_with(|| json!(design.title));
                bm.entry("description".to_string()).or_insert_with(|| json!(design.goal));
                bm.entry("source".to_string()).or_insert_with(|| json!(format!("design:{id}")));
            }
            let bug = rt
                .append_bug(build_bug_record(bug_id, &bug_args))
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            return Ok(json!({ "ok": true, "op": op_key, "designId": id, "bug": bug }));
        }
        DesignOp::Create | DesignOp::Delete => {}
    }
    design.updated_at = ts.to_string();
    let saved = rt
        .append_design(design)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(json!({ "ok": true, "op": op_key, "entity": saved }))
}

/// Handle `bug.dispatch_batch`, `memory.revise`, `memory_conflict.resolve`, `plugin.*`, `daemon.*`, `fs.open`, `system.set_power_mode`.
pub(crate) fn handle_misc_kernel_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
    ts: &str,
) -> Result<Value, (StatusCode, String)> {
    match resolve_misc_kernel_op(op_key) {
        Some(MiscKernelOp::BugDispatchBatch) => {
            let ids = body
                .get("bugIds")
                .and_then(Value::as_array)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing bugIds array".to_string()))?;
            let mut dispatched = Vec::new();
            let mut errors = Vec::new();
            for item in ids {
                if let Some(bid) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    match crate::board_ticket::dispatch_bug_to_ticket(rt, bid, body) {
                        Ok(res) => dispatched.push(res),
                        Err(err) => errors.push(json!({ "bugId": bid, "error": err })),
                    }
                }
            }
            Ok(json!({ "ok": errors.is_empty(), "op": op_key, "dispatched": dispatched, "errors": errors }))
        }
        Some(MiscKernelOp::MemoryRevise { resolve_conflict }) => {
            let target_id = body
                .get("memoryId")
                .or_else(|| body.get("id"))
                .and_then(Value::as_str)
                .unwrap_or(id);
            let mut mem = rt
                .store
                .snapshot()
                .memory
                .get(target_id)
                .cloned()
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("MEMORY_NOT_FOUND:{target_id}")))?;
            if let Some(c) = body.get("content").and_then(Value::as_str) {
                mem.content = c.to_string();
            }
            if let Some(t) = body.get("title").and_then(Value::as_str) {
                mem.title = t.to_string();
            }
            if resolve_conflict {
                mini_operators::try_apply_memory_event(
                    &mut mem.status,
                    mini_operators::MemoryEvent::Approve,
                )
                .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
                if let Some(res) = body.get("resolution") {
                    mem.extra.insert("conflictResolution".to_string(), res.clone());
                }
            }
            mem.updated_at = ts.to_string();
            let saved = rt
                .append_memory(mem)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            Ok(json!({ "ok": true, "op": op_key, "entity": saved }))
        }
        Some(MiscKernelOp::PluginPromote) => {
            let version = body.get("version").and_then(Value::as_str).unwrap_or("1.0.0");
            let slot_dir = rt.data_root().join("plugins").join(id);
            let receipt_ok = |r: &mini_config::RehearsalReceipt| {
                r.plugin_id == id
                    && r.version == version
                    && r.deterministic_checks_passed
                    && r.e2e_task_passed
                    && r.crash_count == 0
                    && r.error_count == 0
            };
            let version_receipt_path = slot_dir
                .join("versions")
                .join(version)
                .join("rehearsal.receipt.json");
            let version_receipt_ok = mini_store::read_json_optional::<mini_config::RehearsalReceipt>(
                &version_receipt_path,
            )
            .ok()
            .flatten()
            .is_some_and(|r| receipt_ok(&r));
            let state_receipt_ok = rt
                .store
                .load_plugin_state()
                .ok()
                .and_then(|s| s.plugins.get(id).and_then(|p| p.last_receipt.clone()))
                .is_some_and(|r| receipt_ok(&r));
            let dir_receipt_ok = fs::read_dir(slot_dir.join("receipts"))
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| {
                    let path = entry.path();
                    path.extension().and_then(|e| e.to_str()) == Some("json")
                        && mini_store::read_json_optional::<mini_config::RehearsalReceipt>(&path)
                            .ok()
                            .flatten()
                            .is_some_and(|r| receipt_ok(&r))
                });
            if !version_receipt_ok && !state_receipt_ok && !dir_receipt_ok {
                return Err((
                    StatusCode::CONFLICT,
                    format!("REHEARSAL_RECEIPT_REQUIRED:{id}:{version}"),
                ));
            }
            if let Ok(Some(cur)) = read_ptr(&slot_dir.join("active.ptr")) {
                if cur != version {
                    atomic_write_ptr(&slot_dir.join("lkg.ptr"), &cur)
                        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
                }
            }
            atomic_write_ptr(&slot_dir.join("active.ptr"), version)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            Ok(json!({ "ok": true, "op": op_key, "pluginId": id, "activeVersion": version }))
        }
        Some(MiscKernelOp::PluginSetAutoEvolve) => {
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            mutate_settings(rt, |s| {
                let m = s.entry("pluginAutoEvolve".to_string()).or_insert_with(|| json!({}));
                if let Some(obj) = m.as_object_mut() {
                    obj.insert(id.to_string(), json!(enabled));
                }
            })?;
            Ok(json!({ "ok": true, "op": op_key, "pluginId": id, "enabled": enabled }))
        }
        Some(MiscKernelOp::DaemonPermissions { mark_complete }) => {
            let perms = probe_macos_permissions();
            if mark_complete {
                mutate_settings(rt, |s| {
                    s.insert("permissionsCompletedAt".to_string(), json!(ts));
                })?;
            }
            Ok(json!({ "ok": true, "op": op_key, "permissions": perms }))
        }
        Some(MiscKernelOp::DaemonApplyUpdateRestart) => {
            let ota = rt.plugins.upgrade.ota_status();
            let expected = body.get("expectedReleaseId").and_then(Value::as_str);
            if let Some(exp) = expected {
                if ota.pending_version.as_deref() != Some(exp) {
                    return Err((
                        StatusCode::CONFLICT,
                        format!("PENDING_RELEASE_MISMATCH:expected={exp},actual={:?}", ota.pending_version),
                    ));
                }
            }
            Ok(json!({
                "ok": true,
                "op": op_key,
                "staged": ota.pending_version.is_some(),
                "pendingRelease": ota.pending_version,
                "hint": "run staged drain switch via launchctl kickstart after confirming pending release",
                "ota": ota,
            }))
        }
        Some(MiscKernelOp::DaemonRestart) => Ok(json!({
            "ok": true,
            "op": op_key,
            "restartingFreeze": rt.restarting_freeze.load(std::sync::atomic::Ordering::SeqCst),
            "hint": "use launchctl kickstart or staged drain script to restart daemon cleanly",
            "ota": rt.plugins.upgrade.ota_status(),
        })),
        Some(MiscKernelOp::SystemSetPowerMode) => {
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let tier = body
                .get("tier")
                .and_then(Value::as_str)
                .unwrap_or(if enabled { "low_power" } else { "normal" });
            mutate_settings(rt, |s| {
                s.insert("powerMode".to_string(), json!({ "enabled": enabled, "tier": tier }));
            })?;
            Ok(json!({ "ok": true, "op": op_key, "enabled": enabled, "tier": tier }))
        }
        Some(MiscKernelOp::FsOpen) => {
            let raw = body
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing path".to_string()))?;
            let p = PathBuf::from(raw);
            check_path_safety(&p).map_err(|e| (StatusCode::FORBIDDEN, e.to_string()))?;
            let meta = fs::metadata(&p).map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
            Ok(json!({
                "ok": true,
                "op": op_key,
                "path": raw,
                "exists": true,
                "isDir": meta.is_dir(),
                "size": meta.len(),
            }))
        }
        None => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
    }
}

#[cfg(test)]
#[path = "op_kernel_handlers_tests.rs"]
mod tests;
