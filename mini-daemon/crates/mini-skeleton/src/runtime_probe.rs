//! Active runtime drift, DAG integrity, and pipeline slot self-inspection probe.
//!
//! Strictly read-only & non-blocking: exposes `GET /api/runtime/probe`, injects
//! `"driftProbe"` into `/api/runtime/status`, and formats concise reminders for
//! `[Downstream Watchdog Snapshot]` wakes so Managers detect divergence early.

use crate::projection::is_task_archived;
use crate::runtime::MiniRuntime;
use crate::task_lifecycle::{find_nearest_live_ancestor, validate_safe_task_id_segment};
use axum::extract::State;
use axum::Json;
use mini_config::{TaskSnapshot, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriftSignalKind {
    ZombieRunning,
    OwnerlessCreated,
    PhantomDiskDir,
    BrokenDagLink,
    BlockedHoldingParent,
    WaitingAllChildrenTerminal,
    GlobalSlotSaturated,
    ProjectSlotSaturated,
}

struct DriftAdvisoryRule {
    kind: DriftSignalKind,
    code: &'static str,
    severity: &'static str,
    guidance: &'static str,
}

// @table:decisions object=DriftAdvisoryRule module=runtime_probe
const RUNTIME_DRIFT_ADVISORY_TABLE: &[DriftAdvisoryRule] = &[
    DriftAdvisoryRule {
        kind: DriftSignalKind::ZombieRunning,
        code: "STORED_ZOMBIE_RUNNING",
        severity: "warn",
        guidance: "Task is marked Running without an active scheduler execution; inspect stall and requeue or reconcile.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::OwnerlessCreated,
        code: "OWNERLESS_CREATED_TASK",
        severity: "info",
        guidance: "Created task has empty owner or directive; assign an owner/directive or archive if unused.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::PhantomDiskDir,
        code: "PHANTOM_DISK_TASK_DIR",
        severity: "info",
        guidance: "Directory under tasks/ is invalid or missing live snapshot/journal; verify before referencing or clean up.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::BrokenDagLink,
        code: "BROKEN_DAG_PARENT_LINK",
        severity: "warn",
        guidance: "Active child points to a missing, archived, or terminal parent; escalate handoff to nearestLiveAncestor or top-level leader.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::BlockedHoldingParent,
        code: "BLOCKED_DESCENDANT_HOLDING_PARENT",
        severity: "warn",
        guidance: "Non-terminal parent has Blocked descendant(s); inspect blocker cause, steer/retry/respawn, or advise human if truly external.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::WaitingAllChildrenTerminal,
        code: "WAITING_PARENT_ALL_CHILDREN_TERMINAL",
        severity: "warn",
        guidance: "Parent waits on waiting_children but all descendants are terminal; wake parent to review and settle.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::GlobalSlotSaturated,
        code: "PIPELINE_GLOBAL_SATURATED",
        severity: "warn",
        guidance: "Global pipeline concurrency slots are saturated while tasks remain queued; avoid spawning extra low-priority fan-out until slots drain.",
    },
    DriftAdvisoryRule {
        kind: DriftSignalKind::ProjectSlotSaturated,
        code: "PIPELINE_PROJECT_SATURATED",
        severity: "info",
        guidance: "Project concurrency slots are saturated with queued work; batch or serialize child dispatches inside this project.",
    },
];

fn lookup_advisory(kind: DriftSignalKind, count: usize, detail: Value) -> Option<Value> {
    if count == 0 {
        return None;
    }
    let rule = appsdk_table_engine::find_rule(RUNTIME_DRIFT_ADVISORY_TABLE, |r| r.kind == kind)
        .ok()
        .flatten()?;
    Some(json!({
        "code": rule.code,
        "severity": rule.severity,
        "count": count,
        "guidance": rule.guidance,
        "detail": detail,
        "nonBlocking": true,
    }))
}

fn is_terminal_status(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
    )
}

fn scan_disk_task_dirs(
    rt: &MiniRuntime,
    live_tasks: &BTreeMap<String, TaskSnapshot>,
) -> (usize, Vec<String>, Vec<String>) {
    let tasks_dir = rt.data_root().join("tasks");
    let Ok(entries) = std::fs::read_dir(&tasks_dir) else {
        return (0, Vec::new(), Vec::new());
    };
    let mut disk_total = 0usize;
    let mut phantom_or_invalid = Vec::new();
    let mut missing_from_live = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        disk_total += 1;
        let name = entry.file_name().to_string_lossy().to_string();
        if live_tasks.contains_key(&name) {
            continue;
        }
        let valid_id = validate_safe_task_id_segment(&name).is_ok();
        let has_files = path.join("snapshot.json").is_file() || path.join("journal.jsonl").is_file();
        if !valid_id || !has_files {
            if phantom_or_invalid.len() < 40 {
                phantom_or_invalid.push(name);
            }
        } else if missing_from_live.len() < 40 {
            missing_from_live.push(name);
        }
    }
    phantom_or_invalid.sort();
    missing_from_live.sort();
    (disk_total, phantom_or_invalid, missing_from_live)
}

/// Build the full read-only drift, DAG integrity, and pipeline slot probe payload.
pub fn build_runtime_probe_json(rt: &MiniRuntime) -> Value {
    let snap = rt.store.snapshot();
    let live_tasks = &snap.tasks;
    let active_execs = rt.scheduler.active_tasks_snapshot();
    let active_ids: BTreeSet<&str> = active_execs.iter().map(|a| a.task_id.as_str()).collect();

    let (disk_total, phantom_dirs, missing_from_live) = scan_disk_task_dirs(rt, live_tasks);

    let mut zombie_running = Vec::new();
    let mut ownerless_created = Vec::new();
    let mut broken_dag_links = Vec::new();
    let mut blocked_by_parent: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut children_by_parent: BTreeMap<String, Vec<&TaskSnapshot>> = BTreeMap::new();
    let mut queued_by_project: BTreeMap<String, usize> = BTreeMap::new();
    let mut active_by_project: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_queued = 0usize;

    for info in &active_execs {
        let pkey = info.project_id.clone().unwrap_or_else(|| "global".to_string());
        *active_by_project.entry(pkey).or_insert(0) += 1;
    }

    for task in live_tasks.values() {
        if is_task_archived(task) {
            continue;
        }
        let pkey = task.project_id.clone().unwrap_or_else(|| "global".to_string());
        if task.status == TaskStatus::Queued && !task.directive.trim().is_empty() {
            total_queued += 1;
            *queued_by_project.entry(pkey.clone()).or_insert(0) += 1;
        }
        if task.status == TaskStatus::Running && !active_ids.contains(task.task_id.as_str()) {
            zombie_running.push(task.task_id.clone());
        }
        if task.status == TaskStatus::Created
            && (task.current_owner.trim().is_empty() || task.directive.trim().is_empty())
        {
            ownerless_created.push(task.task_id.clone());
        }
        if let Some(pid) = task
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            children_by_parent.entry(pid.to_string()).or_default().push(task);
            if !is_terminal_status(task.status) {
                let parent_broken = match live_tasks.get(pid) {
                    None => Some("missing"),
                    Some(p) if is_task_archived(p) => Some("archived"),
                    Some(p) if is_terminal_status(p.status) => Some("terminal"),
                    Some(_) => None,
                };
                if let Some(reason) = parent_broken {
                    let nearest = find_nearest_live_ancestor(live_tasks, pid);
                    broken_dag_links.push(json!({
                        "taskId": task.task_id,
                        "projectId": task.project_id,
                        "status": task.status,
                        "parentTaskId": pid,
                        "reason": reason,
                        "nearestLiveAncestor": nearest,
                    }));
                }
                if task.status == TaskStatus::Blocked {
                    blocked_by_parent
                        .entry(pid.to_string())
                        .or_default()
                        .push(task.task_id.clone());
                }
            }
        }
    }

    let mut blocked_holding_parent = Vec::new();
    for (pid, blocked_ids) in blocked_by_parent {
        if let Some(parent) = live_tasks.get(&pid) {
            if !is_task_archived(parent) && !is_terminal_status(parent.status) {
                blocked_holding_parent.push(json!({
                    "parentTaskId": pid,
                    "projectId": parent.project_id,
                    "parentStatus": parent.status,
                    "blockedChildren": blocked_ids,
                }));
            }
        }
    }

    let mut waiting_all_terminal = Vec::new();
    for task in live_tasks.values() {
        if is_task_archived(task) || task.status != TaskStatus::Waiting {
            continue;
        }
        if task.extra.get("waitingReason").and_then(Value::as_str) != Some("waiting_children") {
            continue;
        }
        if let Some(children) = children_by_parent.get(&task.task_id) {
            if !children.is_empty() && children.iter().all(|c| is_terminal_status(c.status)) {
                waiting_all_terminal.push(json!({
                    "parentTaskId": task.task_id,
                    "projectId": task.project_id,
                    "childCount": children.len(),
                }));
            }
        }
    }

    let global_cap = rt.scheduler.global_limit();
    let project_cap = rt.scheduler.project_limit();
    let global_active = active_execs.len();
    let global_saturated = global_active >= global_cap && total_queued > 0;

    let mut project_keys: BTreeSet<String> = BTreeSet::new();
    project_keys.extend(active_by_project.keys().cloned());
    project_keys.extend(queued_by_project.keys().cloned());
    let mut per_project = Vec::new();
    let mut saturated_projects = Vec::new();
    for pid in project_keys {
        let active = active_by_project.get(&pid).copied().unwrap_or(0);
        let queued = queued_by_project.get(&pid).copied().unwrap_or(0);
        let saturated = active >= project_cap && queued > 0;
        if saturated {
            saturated_projects.push(pid.clone());
        }
        per_project.push(json!({
            "projectId": pid,
            "active": active,
            "cap": project_cap,
            "queued": queued,
            "saturated": saturated,
        }));
    }

    let mut advisories = Vec::new();
    let checks = [
        (DriftSignalKind::ZombieRunning, zombie_running.len(), json!(&zombie_running)),
        (DriftSignalKind::OwnerlessCreated, ownerless_created.len(), json!(&ownerless_created)),
        (DriftSignalKind::PhantomDiskDir, phantom_dirs.len(), json!(&phantom_dirs)),
        (DriftSignalKind::BrokenDagLink, broken_dag_links.len(), json!(&broken_dag_links)),
        (DriftSignalKind::BlockedHoldingParent, blocked_holding_parent.len(), json!(&blocked_holding_parent)),
        (DriftSignalKind::WaitingAllChildrenTerminal, waiting_all_terminal.len(), json!(&waiting_all_terminal)),
        (
            DriftSignalKind::GlobalSlotSaturated,
            usize::from(global_saturated),
            json!({ "globalActive": global_active, "globalCap": global_cap, "totalQueued": total_queued }),
        ),
        (DriftSignalKind::ProjectSlotSaturated, saturated_projects.len(), json!(&saturated_projects)),
    ];
    for (kind, count, detail) in checks {
        if let Some(adv) = lookup_advisory(kind, count, detail) {
            advisories.push(adv);
        }
    }

    json!({
        "ok": true,
        "storedVsLive": {
            "diskTaskDirs": disk_total,
            "liveTaskCount": live_tasks.len(),
            "phantomOrInvalidDirs": phantom_dirs,
            "missingFromLiveDirs": missing_from_live,
            "zombieRunning": zombie_running,
            "ownerlessCreated": ownerless_created,
        },
        "dagIntegrity": {
            "brokenDagLinks": broken_dag_links,
            "blockedDescendantsHoldingParent": blocked_holding_parent,
            "waitingAllChildrenTerminal": waiting_all_terminal,
        },
        "pipelineSlots": {
            "globalActive": global_active,
            "globalCap": global_cap,
            "totalQueued": total_queued,
            "globalSaturated": global_saturated,
            "perProject": per_project,
        },
        "advisories": advisories,
    })
}

/// Format a concise scoped self-inspection reminder appended to `[Downstream Watchdog Snapshot]`.
pub fn format_manager_drift_probe_section(
    rt: &MiniRuntime,
    manager_task_id: &str,
    project_id: Option<&str>,
) -> Option<String> {
    let probe = build_runtime_probe_json(rt);
    let mut lines = Vec::new();
    let pid_scope = project_id.map(str::trim).filter(|s| !s.is_empty());

    let broken: Vec<&Value> = probe["dagIntegrity"]["brokenDagLinks"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|v| {
                    pid_scope.is_none_or(|p| v["projectId"].as_str() == Some(p))
                        || v["nearestLiveAncestor"].as_str() == Some(manager_task_id)
                })
                .collect()
        })
        .unwrap_or_default();
    if !broken.is_empty() {
        let sample = broken
            .iter()
            .take(5)
            .map(|v| {
                format!(
                    "{}->{}({})[nearest={}]",
                    v["taskId"].as_str().unwrap_or("?"),
                    v["parentTaskId"].as_str().unwrap_or("?"),
                    v["reason"].as_str().unwrap_or("?"),
                    v["nearestLiveAncestor"].as_str().unwrap_or("none")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- brokenDagLinks({}): {sample}", broken.len()));
    }

    let blocked: Vec<&Value> = probe["dagIntegrity"]["blockedDescendantsHoldingParent"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|v| {
                    v["parentTaskId"].as_str() == Some(manager_task_id)
                        || pid_scope.is_none_or(|p| v["projectId"].as_str() == Some(p))
                })
                .collect()
        })
        .unwrap_or_default();
    if !blocked.is_empty() {
        lines.push(format!("- blockedDescendantsHoldingParent={}", blocked.len()));
    }

    let zombies = probe["storedVsLive"]["zombieRunning"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    if zombies > 0 {
        lines.push(format!("- zombieRunning={zombies}"));
    }

    let slots = &probe["pipelineSlots"];
    let global_sat = slots["globalSaturated"].as_bool().unwrap_or(false);
    let proj_sat = pid_scope.and_then(|p| {
        slots["perProject"].as_array().and_then(|arr| {
            arr.iter()
                .find(|item| item["projectId"].as_str() == Some(p) && item["saturated"].as_bool() == Some(true))
        })
    });
    if global_sat || proj_sat.is_some() {
        lines.push(format!(
            "- pipelineSlots global={}/{} queued={} saturated={global_sat}{}",
            slots["globalActive"].as_u64().unwrap_or(0),
            slots["globalCap"].as_u64().unwrap_or(0),
            slots["totalQueued"].as_u64().unwrap_or(0),
            proj_sat
                .map(|p| format!(
                    " project={}/{} queued={}",
                    p["active"].as_u64().unwrap_or(0),
                    p["cap"].as_u64().unwrap_or(0),
                    p["queued"].as_u64().unwrap_or(0)
                ))
                .unwrap_or_default()
        ));
    }

    if lines.is_empty() {
        return None;
    }
    let mut out = vec!["[Active Drift / DAG / Slot Probe] (non-blocking — verify path & load):".to_string()];
    out.extend(lines);
    Some(out.join("\n"))
}

/// `GET /api/runtime/probe` HTTP handler.
pub async fn runtime_probe_handler(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(build_runtime_probe_json(&rt))
}
