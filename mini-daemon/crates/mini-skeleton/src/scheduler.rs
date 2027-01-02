//! `Run-to-Yield` scheduler with bounded global & per-project concurrency,
//! per-task `steer`/`stop` watch channels, chat queue management, parent wakeups,
//! and read-only `InspectStall` diagnostics.

use crate::util::{log_warn, now_ms};
pub use mini_config::QueuedChatItem;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

/// Permits held by a running task, ordered `project` before `global` to prevent
/// global-permit starvation when one project saturates its per-project limit.
pub struct SlotPermits {
    _project: Option<OwnedSemaphorePermit>,
    _global: OwnedSemaphorePermit,
}

/// RAII guard ensuring `unregister_active` always executes on every exit path
/// (including early errors) before semaphore permits are released.
pub struct ActiveTaskGuard {
    scheduler: Arc<RunToYieldScheduler>,
    task_id: String,
    _permits: Option<SlotPermits>,
}

impl ActiveTaskGuard {
    pub fn new(
        scheduler: Arc<RunToYieldScheduler>,
        task_id: String,
        permits: SlotPermits,
    ) -> Self {
        Self {
            scheduler,
            task_id,
            _permits: Some(permits),
        }
    }
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        self.scheduler.unregister_active(&self.task_id);
        drop(self._permits.take());
    }
}

/// Live control signal sent to an active task loop via `steer`/`stop`/`freeze`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskSignal {
    None,
    Steer(String),
    Stop(String),
    Freeze,
}

/// Runtime telemetry snapshot for one active task execution.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveTaskInfo {
    pub task_id: String,
    pub project_id: Option<String>,
    pub agent_key: String,
    pub started_at_ms: u64,
    pub last_activity_ms: u64,
    pub current_step: u32,
}

/// Bounded scheduler owning concurrency permits, per-task signals, and `chat_queue`.
pub struct RunToYieldScheduler {
    pub global_limit: usize,
    pub project_limit: usize,
    global_sem: Arc<Semaphore>,
    project_sems: Mutex<BTreeMap<String, Arc<Semaphore>>>,
    signals: Mutex<BTreeMap<String, watch::Sender<TaskSignal>>>,
    done_notifies: Mutex<BTreeMap<String, watch::Sender<bool>>>,
    active: Mutex<BTreeMap<String, ActiveTaskInfo>>,
    steer_inboxes: Mutex<BTreeMap<String, VecDeque<String>>>,
    chat_queues: Mutex<BTreeMap<String, VecDeque<QueuedChatItem>>>,
    store: Option<Arc<mini_store::JsonlStore>>,
}

impl Default for RunToYieldScheduler {
    fn default() -> Self {
        Self::new(32, 8)
    }
}

impl RunToYieldScheduler {
    pub fn new(global_limit: usize, project_limit: usize) -> Self {
        Self {
            global_limit: global_limit.max(1),
            project_limit: project_limit.max(1),
            global_sem: Arc::new(Semaphore::new(global_limit.max(1))),
            project_sems: Mutex::new(BTreeMap::new()),
            signals: Mutex::new(BTreeMap::new()),
            done_notifies: Mutex::new(BTreeMap::new()),
            active: Mutex::new(BTreeMap::new()),
            steer_inboxes: Mutex::new(BTreeMap::new()),
            chat_queues: Mutex::new(BTreeMap::new()),
            store: None,
        }
    }

    /// Construct a scheduler backed by `JsonlStore` so `chat_queues` survive restarts.
    pub fn with_store(
        global_limit: usize,
        project_limit: usize,
        store: Arc<mini_store::JsonlStore>,
    ) -> Self {
        let loaded = store
            .load_chat_queues()
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, VecDeque::from(v)))
            .collect();
        Self {
            global_limit: global_limit.max(1),
            project_limit: project_limit.max(1),
            global_sem: Arc::new(Semaphore::new(global_limit.max(1))),
            project_sems: Mutex::new(BTreeMap::new()),
            signals: Mutex::new(BTreeMap::new()),
            done_notifies: Mutex::new(BTreeMap::new()),
            active: Mutex::new(BTreeMap::new()),
            steer_inboxes: Mutex::new(BTreeMap::new()),
            chat_queues: Mutex::new(loaded),
            store: Some(store),
        }
    }

    fn persist_chat_queues(&self, map: &BTreeMap<String, VecDeque<QueuedChatItem>>) {
        let Some(ref store) = self.store else {
            return;
        };
        let serializable: BTreeMap<String, Vec<QueuedChatItem>> = map
            .iter()
            .filter(|(_, q)| !q.is_empty())
            .map(|(k, q)| (k.clone(), q.iter().cloned().collect()))
            .collect();
        if let Err(err) = store.save_chat_queues(&serializable) {
            log_warn("save chat-queues.json", err);
        }
    }

    pub fn global_semaphore(&self) -> Arc<Semaphore> {
        Arc::clone(&self.global_sem)
    }

    pub fn project_semaphore(&self, project_id: &str) -> Arc<Semaphore> {
        match self.project_sems.lock() {
            Ok(mut map) => Arc::clone(
                map.entry(project_id.to_string())
                    .or_insert_with(|| Arc::new(Semaphore::new(self.project_limit))),
            ),
            Err(_) => Arc::new(Semaphore::new(self.project_limit)),
        }
    }

    /// Count active executions belonging to `project_id`.
    pub fn active_count_for_project(&self, project_id: &str) -> usize {
        self.active
            .lock()
            .map(|act| {
                act.values()
                    .filter(|info| info.project_id.as_deref().unwrap_or("global") == project_id)
                    .count()
            })
            .unwrap_or(0)
    }

    /// Non-blocking permit acquisition respecting optional per-project `maxConcurrency`
    /// and `berserkMode` overrides from `runtime-settings.json`.
    pub fn try_acquire_slot_with_limit(
        &self,
        project_id: &str,
        max_concurrency: Option<usize>,
        berserk: bool,
    ) -> Option<SlotPermits> {
        let effective = if berserk {
            self.global_limit
        } else {
            max_concurrency
                .map(|n| n.max(1).min(self.global_limit))
                .unwrap_or(self.project_limit)
        };
        if self.active_count_for_project(project_id) >= effective {
            return None;
        }
        if berserk || max_concurrency.is_some_and(|n| n > self.project_limit) {
            let global = self.global_semaphore().try_acquire_owned().ok()?;
            return Some(SlotPermits {
                _project: None,
                _global: global,
            });
        }
        self.try_acquire_slot(project_id)
    }

    /// Non-blocking permit acquisition: acquires per-project permit FIRST, then global.
    /// If global is full, the project permit drops immediately (zero deadlock/starvation).
    pub fn try_acquire_slot(&self, project_id: &str) -> Option<SlotPermits> {
        let proj = self.project_semaphore(project_id).try_acquire_owned().ok()?;
        let global = self.global_semaphore().try_acquire_owned().ok()?;
        Some(SlotPermits {
            _project: Some(proj),
            _global: global,
        })
    }

    /// Async permit acquisition in strict `project -> global` order so direct callers
    /// cannot hold a global permit hostage while blocked on a project limit.
    pub async fn acquire_slot(&self, project_id: &str) -> Result<SlotPermits, String> {
        let proj = self
            .project_semaphore(project_id)
            .acquire_owned()
            .await
            .map_err(|e| e.to_string())?;
        let global = self
            .global_semaphore()
            .acquire_owned()
            .await
            .map_err(|e| e.to_string())?;
        Ok(SlotPermits {
            _project: Some(proj),
            _global: global,
        })
    }

    /// Register a running task and obtain its `watch::Receiver<TaskSignal>`.
    pub fn register_active(
        &self,
        task_id: &str,
        project_id: Option<String>,
        agent_key: String,
    ) -> watch::Receiver<TaskSignal> {
        let (tx, rx) = watch::channel(TaskSignal::None);
        if let Ok(mut map) = self.signals.lock() {
            map.insert(task_id.to_string(), tx);
        }
        if let Ok(mut notifies) = self.done_notifies.lock() {
            let (done_tx, _done_rx) = watch::channel(false);
            notifies.insert(task_id.to_string(), done_tx);
        }
        let now = now_ms();
        if let Ok(mut act) = self.active.lock() {
            act.insert(
                task_id.to_string(),
                ActiveTaskInfo {
                    task_id: task_id.to_string(),
                    project_id,
                    agent_key,
                    started_at_ms: now,
                    last_activity_ms: now,
                    current_step: 0,
                },
            );
        }
        rx
    }

    pub fn mark_step(&self, task_id: &str, step: u32) {
        if let Ok(mut act) = self.active.lock() {
            if let Some(info) = act.get_mut(task_id) {
                info.current_step = step;
                info.last_activity_ms = now_ms();
            }
        }
    }

    pub fn unregister_active(&self, task_id: &str) {
        if let Ok(mut map) = self.signals.lock() {
            map.remove(task_id);
        }
        if let Ok(mut act) = self.active.lock() {
            act.remove(task_id);
        }
        if let Ok(mut notifies) = self.done_notifies.lock() {
            if let Some(tx) = notifies.remove(task_id) {
                tx.send_replace(true);
            }
        }
    }

    /// Broadcast `TaskSignal::Freeze` to all active tasks and return race-free sticky
    /// completion receivers resolved when each `ActiveTaskGuard` drops.
    pub fn signal_freeze_all(&self) -> Vec<(String, watch::Receiver<bool>)> {
        if let Ok(map) = self.signals.lock() {
            for tx in map.values() {
                tx.send_replace(TaskSignal::Freeze);
            }
        }
        self.done_notifies
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.subscribe())).collect())
            .unwrap_or_default()
    }

    /// Send a mid-run `steer` message (also queued in inbox if task is between steps).
    pub fn steer(&self, task_id: &str, message: &str) -> bool {
        if let Ok(mut inboxes) = self.steer_inboxes.lock() {
            inboxes
                .entry(task_id.to_string())
                .or_default()
                .push_back(message.to_string());
        }
        if let Ok(map) = self.signals.lock() {
            if let Some(tx) = map.get(task_id) {
                return tx.send(TaskSignal::Steer(message.to_string())).is_ok();
            }
        }
        false
    }

    /// Pop all pending steer messages injected for `task_id`.
    pub fn drain_steers(&self, task_id: &str) -> Vec<String> {
        self.steer_inboxes
            .lock()
            .ok()
            .and_then(|mut map| map.get_mut(task_id).map(|q| q.drain(..).collect()))
            .unwrap_or_default()
    }

    /// Signal an active task to stop and commit its closeout checkpoint.
    pub fn stop(&self, task_id: &str, reason: &str) -> bool {
        if let Ok(map) = self.signals.lock() {
            if let Some(tx) = map.get(task_id) {
                return tx.send(TaskSignal::Stop(reason.to_string())).is_ok();
            }
        }
        false
    }

    pub fn active_tasks(&self) -> Vec<ActiveTaskInfo> {
        self.active
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn is_active(&self, task_id: &str) -> bool {
        self.active
            .lock()
            .map(|m| m.contains_key(task_id))
            .unwrap_or(false)
    }

    pub fn active_count(&self) -> usize {
        self.active.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn global_limit(&self) -> usize {
        self.global_limit
    }

    pub fn project_limit(&self) -> usize {
        self.project_limit
    }

    pub fn active_tasks_snapshot(&self) -> Vec<ActiveTaskInfo> {
        self.active_tasks()
    }

    /// Read-only `InspectStall` diagnostic (never kills or mutates tasks).
    pub fn inspect_stall(&self, task_id: &str) -> Value {
        let now = now_ms();
        match self.active.lock().ok().and_then(|m| m.get(task_id).cloned()) {
            Some(info) => json!({
                "ok": true,
                "taskId": task_id,
                "active": true,
                "elapsedMs": now.saturating_sub(info.started_at_ms),
                "idleMs": now.saturating_sub(info.last_activity_ms),
                "currentStep": info.current_step,
                "action": "observe_only",
            }),
            None => json!({
                "ok": true,
                "taskId": task_id,
                "active": false,
                "action": "observe_only",
            }),
        }
    }

    // -----------------------------------------------------------------------
    // Chat Queue operations (`chat_queue.*` & `chat.queue`)
    // -----------------------------------------------------------------------

    pub fn enqueue_chat(&self, agent_key: &str, session_id: &str, message: &str) -> QueuedChatItem {
        let item = QueuedChatItem {
            item_id: format!("cq-{}", uuid::Uuid::new_v4().simple()),
            agent_key: agent_key.to_string(),
            session_id: session_id.to_string(),
            message: message.to_string(),
            created_at_ms: now_ms(),
        };
        if let Ok(mut q) = self.chat_queues.lock() {
            q.entry(agent_key.to_string())
                .or_default()
                .push_back(item.clone());
            self.persist_chat_queues(&q);
        }
        item
    }

    pub fn list_chat_queue(&self, agent_key: Option<&str>) -> Vec<QueuedChatItem> {
        let Ok(q) = self.chat_queues.lock() else {
            return Vec::new();
        };
        match agent_key {
            Some(k) => q.get(k).map(|d| d.iter().cloned().collect()).unwrap_or_default(),
            None => q.values().flat_map(|d| d.iter().cloned()).collect(),
        }
    }

    pub fn edit_chat_queue_item(&self, item_id: &str, new_message: &str) -> Option<QueuedChatItem> {
        let mut q = self.chat_queues.lock().ok()?;
        let mut edited = None;
        for deque in q.values_mut() {
            if let Some(item) = deque.iter_mut().find(|i| i.item_id == item_id) {
                item.message = new_message.to_string();
                edited = Some(item.clone());
                break;
            }
        }
        if edited.is_some() {
            self.persist_chat_queues(&q);
        }
        edited
    }

    pub fn delete_chat_queue_item(&self, item_id: &str) -> bool {
        let Ok(mut q) = self.chat_queues.lock() else {
            return false;
        };
        let mut removed = false;
        for deque in q.values_mut() {
            if let Some(pos) = deque.iter().position(|i| i.item_id == item_id) {
                deque.remove(pos);
                removed = true;
                break;
            }
        }
        if removed {
            self.persist_chat_queues(&q);
        }
        removed
    }

    pub fn merge_chat_queue(&self, agent_key: &str) -> Option<QueuedChatItem> {
        let mut q = self.chat_queues.lock().ok()?;
        let deque = q.get_mut(agent_key)?;
        if deque.is_empty() {
            return None;
        }
        let session_id = deque.front()?.session_id.clone();
        let merged_msg = deque
            .iter()
            .map(|i| i.message.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        deque.clear();
        let item = QueuedChatItem {
            item_id: format!("cq-{}", uuid::Uuid::new_v4().simple()),
            agent_key: agent_key.to_string(),
            session_id,
            message: merged_msg,
            created_at_ms: now_ms(),
        };
        deque.push_back(item.clone());
        self.persist_chat_queues(&q);
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scheduler_limits_match_legacy_concurrency_parity() {
        let sched = RunToYieldScheduler::default();
        assert_eq!(sched.global_limit, 32);
        assert_eq!(sched.project_limit, 8);
        assert_eq!(sched.global_semaphore().available_permits(), 32);
    }

    #[test]
    fn try_acquire_slot_with_limit_enforces_override_and_berserk() {
        let sched = RunToYieldScheduler::new(6, 2);
        let p1 = sched.try_acquire_slot_with_limit("alpha", Some(1), false).expect("first alpha");
        let _rx1 = sched.register_active("t1", Some("alpha".into()), "alpha:explicit".into());
        assert!(sched.try_acquire_slot_with_limit("alpha", Some(1), false).is_none());

        // Berserk lifts alpha above default project_limit=2 up to global_limit=6.
        let p2 = sched.try_acquire_slot_with_limit("alpha", Some(1), true).expect("berserk 2");
        let _rx2 = sched.register_active("t2", Some("alpha".into()), "alpha:explicit".into());
        let p3 = sched.try_acquire_slot_with_limit("alpha", Some(1), true).expect("berserk 3");
        let _rx3 = sched.register_active("t3", Some("alpha".into()), "alpha:explicit".into());
        assert_eq!(sched.active_count_for_project("alpha"), 3);
        drop((p1, p2, p3));
    }
}
