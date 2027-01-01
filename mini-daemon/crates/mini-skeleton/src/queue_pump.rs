//! Background `queue_pump` scheduler automatically dispatching `Queued` non-archived
//! tasks through `MiniRuntime::run_multi_turn`, reconciling outcomes in memory without
//! polluting `tasks/<id>/snapshot.json`, and waking handoff follow-ups immediately.

use crate::pause_control::{infer_task_agent_key, is_task_gated, InferencePauseState, StartupInferenceGateState};
use crate::projection::is_task_archived;
use crate::runtime::MiniRuntime;
use crate::scheduler::{SlotPermits, TaskSignal};
use crate::turn_loop::{run_multi_turn_agent_with_permits, MultiTurnRequest};
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    ErrorRecoveryClass, EventScope, RetryDecisionAction, TaskErrorInfo, TaskSnapshot, TaskStage,
    TaskStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;
use tokio::time::{interval, Duration};

const RECONCILE_TICK_SECS: u64 = 2;
const STALLED_RECONCILE_EVERY_TICKS: u64 = 5;
const ZOMBIE_RUNNING_STALE_SECS: i64 = 10;
const IDLE_WAITING_STALE_SECS: i64 = 60;
const RECOVERABLE_BLOCKED_STALE_SECS: i64 = 30;
const MAX_AUTO_RECOVERY_WAVES: u64 = 3;

/// Shared predicate identifying `Blocked` tasks eligible for automatic transient recovery.
pub(crate) fn is_recoverable_blocked_task(task: &TaskSnapshot) -> bool {
    task.status == TaskStatus::Blocked
        && !task.quarantined
        && !task.directive.trim().is_empty()
        && task.last_error.as_ref().is_none_or(|err| {
            err.retryable
                && !matches!(
                    err.recovery_class,
                    Some(
                        ErrorRecoveryClass::TerminalLogic
                            | ErrorRecoveryClass::RequiresUserDecision
                    )
                )
        })
}

fn infer_agent_and_role(task: &TaskSnapshot) -> (String, String) {
    let agent_key = infer_task_agent_key(task);
    let role = task
        .extra
        .get("subagentRole")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            agent_key
                .rsplit(':')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("explicit")
                .to_string()
        });
    (agent_key, role)
}

fn publish_task_state(rt: &MiniRuntime, task: &TaskSnapshot) {
    rt.publish_task_updated_inline(task);
}

fn resolve_project_workspace_cwd(rt: &MiniRuntime, project_id: Option<&str>) -> Option<PathBuf> {
    let pid = project_id.filter(|s| !s.trim().is_empty())?;
    let snap = rt.store.snapshot();
    let find_in_list = |arr: Option<&Vec<Value>>| -> Option<PathBuf> {
        let items = arr?;
        for proj in items {
            if proj.get("id").and_then(Value::as_str) == Some(pid) {
                if let Some(p) = proj
                    .get("repoPath")
                    .or_else(|| proj.get("path"))
                    .or_else(|| proj.get("cwd"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    return Some(PathBuf::from(p));
                }
            }
        }
        None
    };
    if let Some(obj) = snap.workspaces_registry.as_object() {
        if let Some(p) = find_in_list(obj.get("globalProjects").and_then(Value::as_array)) {
            return Some(p);
        }
        if let Some(workspaces) = obj.get("workspaces").and_then(Value::as_array) {
            for ws in workspaces {
                if let Some(p) = find_in_list(ws.get("projects").and_then(Value::as_array)) {
                    return Some(p);
                }
            }
        }
    }
    snap.workspaces
        .get(pid)
        .map(|w| PathBuf::from(&w.path))
        .filter(|p| !p.as_os_str().is_empty())
}

fn append_lifecycle_event(rt: &MiniRuntime, task_id: &str, kind: &str, data: BTreeMap<String, Value>) {
    if let Err(err) = rt.store.append_journal_entry(task_id, kind, data) {
        log_warn(&format!("queue_pump append {kind} for {task_id}"), err);
    }
}

/// Check if a task is eligible for automatic dispatch right now.
fn is_dispatch_eligible(task: &TaskSnapshot, now: u64, cooldowns: &BTreeMap<String, u64>) -> bool {
    if task.status != TaskStatus::Queued || task.quarantined || is_task_archived(task) {
        return false;
    }
    if task.directive.trim().is_empty() {
        return false;
    }
    if let Some(until) = cooldowns.get(&task.task_id) {
        if now < *until {
            return false;
        }
    }
    true
}

/// Interleave eligible tasks across projects in round-robin order so one busy project
/// never starves others. Projects containing resumed tasks are ordered ahead in each round.
fn round_robin_by_project(
    eligible: Vec<TaskSnapshot>,
    resumed_set: &BTreeSet<String>,
) -> Vec<TaskSnapshot> {
    let mut by_proj: BTreeMap<String, Vec<TaskSnapshot>> = BTreeMap::new();
    for task in eligible {
        let pkey = task
            .project_id
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "global".to_string());
        by_proj.entry(pkey).or_default().push(task);
    }
    let mut groups: Vec<(bool, String, VecDeque<TaskSnapshot>)> = by_proj
        .into_iter()
        .map(|(pkey, mut tasks)| {
            tasks.sort_by(|a, b| {
                let ar = resumed_set.contains(&a.task_id);
                let br = resumed_set.contains(&b.task_id);
                br.cmp(&ar).then_with(|| b.updated_at.cmp(&a.updated_at))
            });
            let has_resumed = tasks.iter().any(|t| resumed_set.contains(&t.task_id));
            (has_resumed, pkey, VecDeque::from(tasks))
        })
        .collect();
    groups.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| {
            let at = a.2.front().map(|t| t.updated_at.as_str()).unwrap_or("");
            let bt = b.2.front().map(|t| t.updated_at.as_str()).unwrap_or("");
            bt.cmp(at).then_with(|| a.1.cmp(&b.1))
        })
    });
    let mut out = Vec::new();
    loop {
        let mut progressed = false;
        for (_, _, q) in &mut groups {
            if let Some(t) = q.pop_front() {
                out.push(t);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    out
}

async fn run_one_dispatched_task(
    rt: Arc<MiniRuntime>,
    task: TaskSnapshot,
    agent_key: String,
    role: String,
    permits: SlotPermits,
    sig_rx: watch::Receiver<TaskSignal>,
    cooldowns: Arc<Mutex<BTreeMap<String, u64>>>,
) {
    let task_id = task.task_id.clone();
    let workspace_root = task
        .extra
        .get("workspaceCwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| resolve_project_workspace_cwd(&rt, task.project_id.as_deref()))
        .or_else(|| Some(rt.data_root().to_path_buf()));
    let session_id = task
        .extra
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();

    let req = MultiTurnRequest {
        task_id: task_id.clone(),
        agent_key,
        session_id,
        role,
        project_id: task.project_id.clone(),
        message: task.directive.clone(),
        workspace_root,
        max_steps: 0,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(rt.kernel_config.load().context_window_tokens.max(1)),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };

    match run_multi_turn_agent_with_permits(Arc::clone(&rt), req, Some((permits, sig_rx))).await {
        Ok(outcome) => {
            cooldowns.lock().await.remove(&task_id);
            let mut latest = rt
                .store
                .snapshot()
                .tasks
                .get(&task_id)
                .cloned()
                .unwrap_or(task);
            // Respect explicit tool-driven transitions (`task.handoff`, `task.close`, etc.).
            if latest.status == TaskStatus::Running {
                latest.updated_at = now_rfc3339();
                if outcome.stopped {
                    // During graceful shutdown/restart freeze, leave task as `Running` so the
                    // next boot automatically resumes it instead of marking it `Stopped`.
                    if rt.restarting_freeze.load(Ordering::SeqCst) {
                        return;
                    }
                    latest.status = TaskStatus::Stopped;
                    if latest.stage == TaskStage::Closed {
                        latest.stage = TaskStage::Dispatching;
                    }
                    append_lifecycle_event(&rt, &task_id, "task.stopped", BTreeMap::new());
                } else if outcome.awaiting_human {
                    latest.status = TaskStatus::Waiting;
                    latest.stage = TaskStage::WaitingUser;
                    append_lifecycle_event(&rt, &task_id, "task.waiting", BTreeMap::new());
                } else {
                    let has_live_children = rt.store.snapshot().tasks.values().any(|c| {
                        c.parent_task_id.as_deref() == Some(task_id.as_str())
                            && !is_task_archived(c)
                            && !matches!(
                                c.status,
                                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                            )
                    });
                    let end_st = outcome.turn_end_status.as_deref().unwrap_or("");
                    let final_summary = outcome.final_reply.clone();
                    if !final_summary.is_empty() {
                        latest.extra.insert("summary".to_string(), Value::String(final_summary.clone()));
                    }
                    if matches!(end_st, "blocked" | "needs_human" | "paused") {
                        latest.status = TaskStatus::Blocked;
                        latest.stage = TaskStage::BlockedEscalated;
                        latest.last_error = Some(TaskErrorInfo {
                            code: "task_blocked".to_string(),
                            message: if final_summary.is_empty() { end_st.to_string() } else { final_summary.clone() },
                            retryable: false,
                            recovery_class: Some(ErrorRecoveryClass::RequiresUserDecision),
                            extra: BTreeMap::new(),
                        });
                        append_lifecycle_event(&rt, &task_id, "task.blocked", BTreeMap::from([("reason".to_string(), json!(final_summary)), ("recoveryClass".to_string(), json!("requires_user_decision")), ("retryable".to_string(), json!(false))]));
                        rt.store.update_task_in_memory(latest.clone());
                        rt.sync_active_tasks_index();
                        publish_task_state(&rt, &latest);
                        rt.handoff_completed_child_to_parent(&latest, "blocked", &final_summary);
                        cooldowns.lock().await.remove(&task_id);
                        rt.queue_notify.notify_one();
                        return;
                    }
                    let is_failed = matches!(end_st, "failed" | "error");
                    let yield_waiting = !is_failed && (has_live_children || matches!(end_st, "in_progress" | "active" | "waiting" | "waiting_children" | "pending" | "running" | "yield"));
                    if yield_waiting {
                        latest.status = TaskStatus::Waiting;
                        latest.stage = TaskStage::WaitingUser;
                        let reason = if end_st.is_empty() { "waiting_children" } else { end_st };
                        append_lifecycle_event(&rt, &task_id, "task.waiting", BTreeMap::from([("reason".to_string(), json!(reason))]));
                    } else {
                        let out_lbl = if is_failed { "failed" } else { "succeeded" };
                        latest.status = if is_failed { TaskStatus::Failed } else { TaskStatus::Succeeded };
                        latest.stage = TaskStage::Closed;
                        append_lifecycle_event(&rt, &task_id, "task.closed", BTreeMap::from([("outcome".to_string(), json!(out_lbl))]));
                        rt.store.update_task_in_memory(latest.clone());
                        rt.sync_active_tasks_index();
                        publish_task_state(&rt, &latest);
                        rt.handoff_completed_child_to_parent(&latest, out_lbl, &final_summary);
                        cooldowns.lock().await.remove(&task_id);
                        rt.queue_notify.notify_one();
                        return;
                    }
                }
                rt.store.update_task_in_memory(latest.clone());
                rt.sync_active_tasks_index();
                publish_task_state(&rt, &latest);
            }
        }
        Err(err) => {
            if rt.restarting_freeze.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            log_warn(&format!("queue_pump task {task_id} failed"), &err.message);
            let mut latest = rt
                .store
                .snapshot()
                .tasks
                .get(&task_id)
                .cloned()
                .unwrap_or(task);
            latest.retry_count = latest.retry_count.saturating_add(1);
            latest.updated_at = now_rfc3339();
            latest.last_error = Some(TaskErrorInfo {
                code: err.code.to_string(),
                message: err.message.clone(),
                retryable: true,
                recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
                extra: BTreeMap::new(),
            });
            let retry_verdict = mini_operators::eval_transient_retry(latest.retry_count);
            let retry_plan = match retry_verdict {
                Ok(out) if out.action != RetryDecisionAction::QuarantineTask => Some(out),
                Ok(_) => None,
                Err(_) => None,
            };
            if let Some(out) = retry_plan {
                let delay_ms = (out.delay_ms.saturating_mul(2)).clamp(5_000, 30_000);
                let action_str = match out.action {
                    RetryDecisionAction::FailoverBackend => "failover_backend",
                    _ => "retry_same_backend",
                };
                cooldowns
                    .lock()
                    .await
                    .insert(task_id.clone(), now_ms().saturating_add(delay_ms));
                latest.status = TaskStatus::Queued;
                latest.stage = TaskStage::Dispatching;
                append_lifecycle_event(
                    &rt,
                    &task_id,
                    "task.retry",
                    BTreeMap::from([
                        ("attempt".to_string(), json!(latest.retry_count)),
                        ("maxRetries".to_string(), json!(10)),
                        ("delayMs".to_string(), json!(delay_ms)),
                        ("action".to_string(), json!(action_str)),
                        ("error".to_string(), json!(err.message)),
                    ]),
                );
                let scope = EventScope::from_project_agent(
                    latest.project_id.as_deref(),
                    Some(&latest.current_owner),
                );
                if let Err(pub_err) = rt.sse.publish(
                    "task.retry",
                    scope,
                    &json!({
                        "taskId": task_id,
                        "attempt": latest.retry_count,
                        "maxRetries": 10,
                        "delayMs": delay_ms,
                        "action": action_str,
                        "error": err.message,
                    }),
                ) {
                    log_warn("publish queue_pump task.retry sse", pub_err);
                }
            } else {
                cooldowns.lock().await.remove(&task_id);
                latest.status = TaskStatus::Blocked;
                latest.stage = TaskStage::BlockedEscalated;
                append_lifecycle_event(
                    &rt,
                    &task_id,
                    "task.blocked",
                    BTreeMap::from([
                        ("reason".to_string(), json!(err.message)),
                        ("recoveryClass".to_string(), json!("recoverable_infra")),
                        ("retryable".to_string(), json!(true)),
                    ]),
                );
            }
            rt.store.update_task_in_memory(latest.clone());
            rt.sync_active_tasks_index();
            publish_task_state(&rt, &latest);
        }
    }
    rt.queue_notify.notify_one();
}

/// Periodically heal zombie-`Running` tasks (inactive >10s) and wake idle `Waiting`
/// tasks (no `pending_ask`/`pending_approval`, no live children, stale >60s).
pub(crate) fn reconcile_stalled_tasks(rt: &MiniRuntime) {
    let pause = InferencePauseState::load_from_store(&rt.store);
    let gate = StartupInferenceGateState::load_from_store(&rt.store);
    if pause.global_paused || gate.paused {
        return;
    }
    let now_utc = chrono::Utc::now();
    let snap = rt.store.snapshot();
    let parents_with_live_children: BTreeSet<String> = snap
        .tasks
        .values()
        .filter(|child| {
            !is_task_archived(child)
                && !matches!(
                    child.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                )
        })
        .filter_map(|child| child.parent_task_id.clone())
        .collect();

    let mut reconciled: Vec<(TaskSnapshot, &'static str)> = Vec::new();
    for task in snap.tasks.values() {
        if task.quarantined || is_task_archived(task) {
            continue;
        }
        let ak = infer_task_agent_key(task);
        if pause.is_task_paused(task, &ak) || is_task_gated(&gate, &task.task_id) {
            continue;
        }
        let Ok(updated) = chrono::DateTime::parse_from_rfc3339(&task.updated_at) else {
            continue;
        };
        let age_secs = now_utc
            .signed_duration_since(updated.with_timezone(&chrono::Utc))
            .num_seconds();
        let waves = task
            .extra
            .get("autoRecoveryWaves")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let reason = if task.status == TaskStatus::Running
            && !rt.scheduler.is_active(&task.task_id)
            && age_secs > ZOMBIE_RUNNING_STALE_SECS
        {
            Some("reconcile_zombie_running")
        } else if task.status == TaskStatus::Waiting
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !parents_with_live_children.contains(&task.task_id)
            && !task.directive.trim().is_empty()
            && age_secs > IDLE_WAITING_STALE_SECS
        {
            Some("reconcile_idle_waiting")
        } else if is_recoverable_blocked_task(task)
            && age_secs > RECOVERABLE_BLOCKED_STALE_SECS
            && waves < MAX_AUTO_RECOVERY_WAVES
        {
            Some("reconcile_recoverable_blocked")
        } else {
            None
        };
        if let Some(reason) = reason {
            reconciled.push((task.clone(), reason));
        }
    }

    if reconciled.is_empty() {
        return;
    }
    let stamp = now_rfc3339();
    for (mut task, reason) in reconciled {
        if reason == "reconcile_recoverable_blocked" {
            let next_wave = task
                .extra
                .get("autoRecoveryWaves")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .saturating_add(1);
            task.extra
                .insert("autoRecoveryWaves".to_string(), json!(next_wave));
            task.retry_count = 0;
        }
        task.status = TaskStatus::Queued;
        task.stage = TaskStage::Dispatching;
        task.updated_at = stamp.clone();
        rt.store.update_task_in_memory(task.clone());
        append_lifecycle_event(
            rt,
            &task.task_id,
            "task.queued",
            BTreeMap::from([("reason".to_string(), json!(reason))]),
        );
        publish_task_state(rt, &task);
    }
    rt.sync_active_tasks_index();
    rt.queue_notify.notify_one();
}

/// Extract `(max_concurrency, berserk_mode)` for `project_id` from `runtime-settings.json`.
pub(crate) fn extract_project_dispatch_override(
    settings: Option<&Value>,
    project_id: &str,
) -> (Option<usize>, bool) {
    let Some(root) = settings.and_then(Value::as_object) else {
        return (None, false);
    };
    let global_berserk = root
        .get("berserkMode")
        .or_else(|| root.get("berserk_mode"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let proj = root
        .get("projectOverrides")
        .or_else(|| root.get("project_overrides"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(project_id))
        .and_then(Value::as_object);
    let max_conc = proj
        .and_then(|p| p.get("maxConcurrency").or_else(|| p.get("max_concurrency")))
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let berserk = proj
        .and_then(|p| p.get("berserkMode").or_else(|| p.get("berserk_mode")))
        .and_then(Value::as_bool)
        .unwrap_or(global_berserk);
    (max_conc, berserk)
}

/// Spawn the background reconciliation loop dispatching queued tasks within scheduler bounds.
pub fn spawn_queue_pump(rt: Arc<MiniRuntime>) -> JoinHandle<()> {
    let cooldowns: Arc<Mutex<BTreeMap<String, u64>>> = Arc::new(Mutex::new(BTreeMap::new()));
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(RECONCILE_TICK_SECS));
        let mut tick_count: u64 = 0;
        loop {
            tokio::select! {
                _ = rt.queue_notify.notified() => {}
                _ = ticker.tick() => {
                    tick_count = tick_count.wrapping_add(1);
                    if tick_count % STALLED_RECONCILE_EVERY_TICKS == 0
                        && rt.boot_ready.load(Ordering::SeqCst)
                        && !rt.restarting_freeze.load(Ordering::SeqCst)
                    {
                        reconcile_stalled_tasks(&rt);
                    }
                }
            }
            if !rt.boot_ready.load(Ordering::SeqCst) || rt.restarting_freeze.load(Ordering::SeqCst) {
                continue;
            }
            let pause = InferencePauseState::load_from_store(&rt.store);
            let gate = StartupInferenceGateState::load_from_store(&rt.store);
            if pause.global_paused || gate.paused {
                continue;
            }
            if rt.config.provider_mode == crate::dag_executor::ProviderMode::Plugin
                && !rt.plugins.has_active_sidecar("plugin-http-llm").await
            {
                if !rt.ensure_http_llm_loaded().await {
                    continue;
                }
            }
            if rt.scheduler.global_semaphore().available_permits() == 0 {
                continue;
            }
            let now = now_ms();
            let cd = cooldowns.lock().await.clone();
            let resumed_set = rt
                .resumed_task_ids
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let snap = rt.store.snapshot();
            let eligible: Vec<TaskSnapshot> = snap
                .tasks
                .values()
                .filter(|t| {
                    let ak = infer_task_agent_key(t);
                    !rt.scheduler.is_active(&t.task_id)
                        && !pause.is_task_paused(t, &ak)
                        && !is_task_gated(&gate, &t.task_id)
                        && is_dispatch_eligible(t, now, &cd)
                })
                .cloned()
                .collect();
            let runtime_settings = rt.store.load_runtime_settings().ok().flatten();
            for mut task in round_robin_by_project(eligible, &resumed_set) {
                if rt.scheduler.global_semaphore().available_permits() == 0 {
                    break;
                }
                let pkey = task
                    .project_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("global");
                let (max_conc, berserk) =
                    extract_project_dispatch_override(runtime_settings.as_ref(), pkey);
                let Some(permits) = rt
                    .scheduler
                    .try_acquire_slot_with_limit(pkey, max_conc, berserk)
                else {
                    continue;
                };
                if let Ok(mut guard) = rt.resumed_task_ids.lock() {
                    guard.remove(&task.task_id);
                }
                let (agent_key, role) = infer_agent_and_role(&task);
                let sig_rx = rt.scheduler.register_active(
                    &task.task_id,
                    task.project_id.clone(),
                    agent_key.clone(),
                );
                task.status = TaskStatus::Running;
                task.stage = TaskStage::Executing;
                task.current_owner = agent_key.clone();
                task.owner_epoch = task.owner_epoch.saturating_add(1);
                task.updated_at = now_rfc3339();
                rt.store.update_task_in_memory(task.clone());
                append_lifecycle_event(
                    &rt,
                    &task.task_id,
                    "task.started",
                    BTreeMap::from([("holder".to_string(), json!(agent_key))]),
                );
                publish_task_state(&rt, &task);

                let rt_c = Arc::clone(&rt);
                let cd_c = Arc::clone(&cooldowns);
                tokio::spawn(run_one_dispatched_task(
                    rt_c, task, agent_key, role, permits, sig_rx, cd_c,
                ));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;

    #[tokio::test]
    async fn queue_pump_dispatches_queued_and_skips_archived() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "qp-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir root");
        let cfg = MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: true,
        };
        let rt = MiniRuntime::boot(cfg).await.expect("boot");

        let mut archived = rt
            .create_task("archived".into(), "do not run".into(), None, None)
            .expect("create archived");
        archived
            .extra
            .insert("archived".to_string(), Value::Bool(true));
        archived.stage = TaskStage::Closed;
        rt.store.update_task_in_memory(archived.clone());

        let live = rt
            .create_task("live".into(), "hello queue".into(), None, None)
            .expect("create live");

        let mut done = false;
        for _ in 0..40 {
            if let Some(t) = rt.store.snapshot().tasks.get(&live.task_id) {
                if t.status == TaskStatus::Succeeded {
                    done = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(done, "queue_pump must transition live queued task to succeeded");
        let arch_after = rt
            .store
            .snapshot()
            .tasks
            .get(&archived.task_id)
            .cloned()
            .expect("archived present");
        assert_eq!(arch_after.status, TaskStatus::Queued);
        assert!(is_task_archived(&arch_after));
        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup qp test dir");
    }

    #[test]
    fn pause_state_honors_global_project_and_agent_flags() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "qp-pause-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(
            root.join("inference-pause.json"),
            serde_json::to_vec(&json!({
                "globalPaused": true,
                "pausedProjects": { "proj-p": true },
                "pausedAgents": { "proj-a:explicit": true }
            }))
            .expect("json"),
        )
        .expect("write");
        let ps = InferencePauseState::load_from_store(&mini_store::JsonlStore::new(&root));
        assert!(ps.global_paused);
        assert!(ps.paused_projects.contains_key("proj-p"));
        assert!(ps.paused_agents.contains_key("proj-a:explicit"));

        std::fs::write(
            root.join("inference-pause.json"),
            serde_json::to_vec(&json!({
                "globalPaused": false,
                "pausedProjects": { "proj-p": true },
                "pausedAgents": { "proj-a:explicit": true }
            }))
            .expect("json"),
        )
        .expect("write");
        let ps2 = InferencePauseState::load_from_store(&mini_store::JsonlStore::new(&root));
        let mk = |proj: &str, owner: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": "t",
                "title": "t",
                "directive": "run",
                "projectId": proj,
                "currentOwner": owner,
                "status": "queued",
                "stage": "dispatching"
            }))
            .expect("task")
        };
        assert!(!ps2.global_paused);
        assert!(ps2.is_task_paused(&mk("proj-p", "proj-p:worker"), "proj-p:worker"));
        assert!(ps2.is_task_paused(&mk("proj-a", "proj-a:explicit"), "proj-a:explicit"));
        assert!(!ps2.is_task_paused(&mk("proj-ok", "proj-ok:explicit"), "proj-ok:explicit"));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn resumed_task_ids_prioritize_ahead_of_newer_queued_tasks() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "qp-prio-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        let cfg = MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        };
        let rt = MiniRuntime::boot(cfg).await.expect("boot");
        // Seed an older resumed task and a newer ordinary task; verify sort order directly.
        let mut older = rt
            .create_task("older-resumed".into(), "resume".into(), None, None)
            .expect("older");
        older.updated_at = "2026-01-01T00:00:00Z".to_string();
        let mut newer = rt
            .create_task("newer-normal".into(), "normal".into(), None, None)
            .expect("newer");
        newer.updated_at = "2026-12-31T00:00:00Z".to_string();

        let mut resumed = std::collections::BTreeSet::new();
        resumed.insert(older.task_id.clone());
        let mut list = vec![newer.clone(), older.clone()];
        list.sort_by(|a, b| {
            let ar = resumed.contains(&a.task_id);
            let br = resumed.contains(&b.task_id);
            br.cmp(&ar).then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        assert_eq!(list[0].task_id, older.task_id);
        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn try_acquire_slot_never_leaks_global_permit_when_project_saturated() {
        let sched = crate::scheduler::RunToYieldScheduler::new(2, 1);
        let p_a = sched.try_acquire_slot("proj-a").expect("slot A");
        // Second task in proj-a must fail project limit WITHOUT consuming global permit.
        assert!(sched.try_acquire_slot("proj-a").is_none());
        assert_eq!(sched.global_semaphore().available_permits(), 1);
        // Task in proj-b can acquire the remaining global permit cleanly.
        let p_b = sched.try_acquire_slot("proj-b").expect("slot B");
        assert_eq!(sched.global_semaphore().available_permits(), 0);
        // proj-c fails cleanly when global is full without leaking proj-c permit.
        assert!(sched.try_acquire_slot("proj-c").is_none());
        assert_eq!(sched.project_semaphore("proj-c").available_permits(), 1);
        drop(p_a);
        drop(p_b);
        assert_eq!(sched.global_semaphore().available_permits(), 2);
    }

    #[test]
    fn round_robin_by_project_interleaves_fairly() {
        let mk = |id: &str, proj: &str, ts: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": id,
                "title": id,
                "directive": "run",
                "projectId": proj,
                "currentOwner": format!("{proj}:explicit"),
                "status": "queued",
                "stage": "dispatching",
                "updatedAt": ts
            }))
            .expect("task")
        };
        let eligible = vec![
            mk("a1", "proj-a", "2027-01-01T00:05:00Z"),
            mk("a2", "proj-a", "2027-01-01T00:04:00Z"),
            mk("b1", "proj-b", "2027-01-01T00:03:00Z"),
            mk("c1", "proj-c", "2027-01-01T00:02:00Z"),
        ];
        let mut resumed = BTreeSet::new();
        resumed.insert("c1".to_string());
        let ordered = round_robin_by_project(eligible, &resumed);
        let ids: Vec<&str> = ordered.iter().map(|t| t.task_id.as_str()).collect();
        // Round 0: proj-c (resumed), proj-a (newest non-resumed), proj-b; Round 1: a2.
        assert_eq!(ids, vec!["c1", "a1", "b1", "a2"]);
    }

    #[tokio::test]
    async fn reconcile_stalled_tasks_heals_zombies_and_wakes_only_idle_waiters() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "qp-reconcile-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        let cfg = MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        };
        let rt = MiniRuntime::boot(cfg).await.expect("boot");
        let old_30s = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339();
        let old_90s = (chrono::Utc::now() - chrono::Duration::seconds(90)).to_rfc3339();

        // 1. Zombie Running (>10s, inactive) -> Queued
        let mut zombie = rt
            .create_task("zombie".into(), "run".into(), Some("p1".into()), None)
            .expect("zombie");
        zombie.status = TaskStatus::Running;
        zombie.stage = TaskStage::Executing;
        zombie.updated_at = old_30s.clone();
        rt.store.update_task_in_memory(zombie.clone());

        // 2. Idle Waiting (>60s, no pending_ask, no live child) -> Queued
        let mut idle_wait = rt
            .create_task("idle-wait".into(), "run".into(), Some("p1".into()), None)
            .expect("idle_wait");
        idle_wait.status = TaskStatus::Waiting;
        idle_wait.stage = TaskStage::WaitingUser;
        idle_wait.updated_at = old_90s.clone();
        rt.store.update_task_in_memory(idle_wait.clone());

        // 3. Waiting with live child (>60s) -> stays Waiting
        let mut parent_wait = rt
            .create_task("parent-wait".into(), "run".into(), Some("p1".into()), None)
            .expect("parent_wait");
        parent_wait.status = TaskStatus::Waiting;
        parent_wait.stage = TaskStage::WaitingUser;
        parent_wait.updated_at = old_90s.clone();
        rt.store.update_task_in_memory(parent_wait.clone());
        let mut child = rt
            .create_task("child".into(), "run".into(), Some("p1".into()), None)
            .expect("child");
        child.parent_task_id = Some(parent_wait.task_id.clone());
        child.status = TaskStatus::Queued;
        child.updated_at = old_30s;
        rt.store.update_task_in_memory(child);

        // 4. Waiting with pending_ask (>60s) -> stays Waiting
        let mut ask_wait = rt
            .create_task("ask-wait".into(), "run".into(), Some("p1".into()), None)
            .expect("ask_wait");
        ask_wait.status = TaskStatus::Waiting;
        ask_wait.stage = TaskStage::WaitingUser;
        ask_wait.updated_at = old_90s.clone();
        ask_wait.pending_ask = Some(mini_config::PendingAsk {
            question: "confirm?".to_string(),
            options: Vec::new(),
            asked_by: Some("p1:explicit".to_string()),
            multi_select: false,
            extra: BTreeMap::new(),
        });
        rt.store.update_task_in_memory(ask_wait.clone());

        // 5. Recoverable Blocked (>30s, wave 0) -> Queued (wave 1, retry_count=0)
        let mut rec_blk = rt
            .create_task("rec-blk".into(), "run".into(), Some("p1".into()), None)
            .expect("rec_blk");
        rec_blk.status = TaskStatus::Blocked;
        rec_blk.stage = TaskStage::BlockedEscalated;
        rec_blk.retry_count = 10;
        rec_blk.updated_at = old_90s.clone();
        rec_blk.last_error = Some(TaskErrorInfo {
            code: "BACKEND_RPC_FAILED".into(),
            message: "RCC restarting".into(),
            retryable: true,
            recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
            extra: BTreeMap::new(),
        });
        rt.store.update_task_in_memory(rec_blk.clone());

        // 6. Recoverable Blocked at max waves (3) -> stays Blocked
        let mut max_wave = rt
            .create_task("max-wave".into(), "run".into(), Some("p1".into()), None)
            .expect("max_wave");
        max_wave.status = TaskStatus::Blocked;
        max_wave.stage = TaskStage::BlockedEscalated;
        max_wave.updated_at = old_90s;
        max_wave.extra.insert("autoRecoveryWaves".into(), json!(3));
        max_wave.last_error = Some(TaskErrorInfo {
            code: "BACKEND_RPC_FAILED".into(),
            message: "still failing".into(),
            retryable: true,
            recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
            extra: BTreeMap::new(),
        });
        rt.store.update_task_in_memory(max_wave.clone());

        reconcile_stalled_tasks(&rt);

        let snap = rt.store.snapshot();
        assert_eq!(snap.tasks[&zombie.task_id].status, TaskStatus::Queued);
        assert_eq!(snap.tasks[&idle_wait.task_id].status, TaskStatus::Queued);
        assert_eq!(snap.tasks[&parent_wait.task_id].status, TaskStatus::Waiting);
        assert_eq!(snap.tasks[&ask_wait.task_id].status, TaskStatus::Waiting);
        assert_eq!(snap.tasks[&rec_blk.task_id].status, TaskStatus::Queued);
        assert_eq!(snap.tasks[&rec_blk.task_id].retry_count, 0);
        assert_eq!(
            snap.tasks[&rec_blk.task_id].extra.get("autoRecoveryWaves").and_then(Value::as_u64),
            Some(1)
        );
        assert_eq!(snap.tasks[&max_wave.task_id].status, TaskStatus::Blocked);

        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn extract_project_dispatch_override_reads_max_concurrency_and_berserk() {
        let settings = json!({
            "berserkMode": false,
            "projectOverrides": {
                "alpha": { "maxConcurrency": 2, "berserkMode": true },
                "beta": { "maxConcurrency": 1 }
            }
        });
        assert_eq!(extract_project_dispatch_override(Some(&settings), "alpha"), (Some(2), true));
        assert_eq!(extract_project_dispatch_override(Some(&settings), "beta"), (Some(1), false));
        assert_eq!(extract_project_dispatch_override(Some(&settings), "gamma"), (None, false));
        assert_eq!(extract_project_dispatch_override(None, "alpha"), (None, false));
    }
}
