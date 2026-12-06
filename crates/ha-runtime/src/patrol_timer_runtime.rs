use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolTickOutcome {
    Sent,
    DeferredBusy,
    Inactive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerScheduleRecord {
    pub timer_id: String,
    pub holder_agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub delay_secs: u64,
    pub reason: String,
    pub fire_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSubscription {
    pub subscription_id: String,
    pub subscriber_agent: String,
    pub interval_secs: u64,
    pub task_ids: Vec<String>,
    pub reason: String,
    pub active: bool,
    pub created_at: String,
}

impl KernelRuntime {
    /// Computes the 4-step Manager Scope Diagnosis for a project (or global scope when `project_id` is None).
    pub fn diagnose_project_scope(
        &self,
        project_id: Option<&str>,
    ) -> ha_operators::dag_sched_op::ManagerScopeDiagnosis {
        let tasks = self.list_tasks(project_id);
        let proj_cfg = self.get_project_concurrency(project_id);
        let (global_busy, active_snapshot, queued_snapshot) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let qset: HashSet<String> = st.queue.iter().cloned().collect();
            (st.active.len(), st.active.clone(), qset)
        };
        let project_busy = tasks
            .iter()
            .filter(|t| t.runtime_status == AgentRuntimeStatus::Busy)
            .count();
        let global_free = self.config.max_concurrent_tasks.saturating_sub(global_busy);
        let project_free = proj_cfg.max_concurrency.saturating_sub(project_busy);
        let available_slots = global_free.min(project_free);
        let scoped: HashMap<String, TaskSnapshot> = tasks
            .into_iter()
            .filter(|t| !t.snapshot.title.starts_with("[启动诊断]"))
            .map(|t| (t.snapshot.task_id.clone(), t.snapshot))
            .collect();
        ha_operators::dag_sched_op::diagnose_manager_scope(
            &scoped,
            &active_snapshot,
            &queued_snapshot,
            available_slots,
        )
    }

    /// Startup Manager Self-Diagnosis: on startup, every project manager (CEO for global project,
    /// `<projectId>:explicit` for each workspace project) checks its scope for state anomalies or
    /// unscheduled runnable tasks. When found, the manager is woken with a structured 4-step
    /// diagnosis task (1. Locate state -> 2. Repair anomalies -> 3. Rank runnable tasks -> 4. Run concurrently).
    pub fn dispatch_manager_startup_diagnostics(self: &Arc<Self>) -> Vec<String> {
        let managers: Vec<(String, String, String, Option<String>)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for gp in &st.workspaces.global_projects {
                let key = if gp.id == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
                    ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                } else {
                    ha_types::agent_key_for_project(&gp.id, ConsoleAgentRole::Explicit)
                };
                out.push((
                    gp.id.clone(),
                    gp.name.clone(),
                    key,
                    if gp.cwd.trim().is_empty() { None } else { Some(gp.cwd.clone()) },
                ));
            }
            for ws in &st.workspaces.workspaces {
                for p in &ws.projects {
                    let key = ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit);
                    out.push((
                        p.id.clone(),
                        p.name.clone(),
                        key,
                        if p.cwd.trim().is_empty() { None } else { Some(p.cwd.clone()) },
                    ));
                }
            }
            out
        };

        let mut woken_tasks = Vec::new();
        for (pid, pname, manager_key, cwd) in managers {
            let diag_scope = if manager_key == ha_types::DEFAULT_CEO_AGENT_KEY {
                None
            } else {
                Some(pid.as_str())
            };
            let diag = self.diagnose_project_scope(diag_scope);
            if diag.anomalies.is_empty() && diag.prioritized_runnable.is_empty() {
                continue;
            }
            let existing_diag_id: Option<(String, bool)> = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.tasks.values().find_map(|t| {
                    if !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && t.title.starts_with("[启动诊断]")
                        && t.agent_key.as_deref() == Some(manager_key.as_str())
                    {
                        let busy = st.active.contains(&t.task_id)
                            || st.queue.iter().any(|q| q == &t.task_id);
                        Some((t.task_id.clone(), busy))
                    } else {
                        None
                    }
                })
            };
            if let Some((tid, already_busy)) = existing_diag_id {
                if !already_busy {
                    let _ = self.enqueue(&tid);
                    woken_tasks.push(tid);
                }
                continue;
            }

            let anomaly_lines: Vec<String> = diag
                .anomalies
                .iter()
                .take(15)
                .map(|a| {
                    format!(
                        "- [{}] {} ({:?}) — {} -> 建议：{}",
                        a.kind, a.task_id, a.status, a.reason, a.recommended_action
                    )
                })
                .collect();
            let runnable_lines: Vec<String> = diag
                .prioritized_runnable
                .iter()
                .take(10)
                .enumerate()
                .map(|(idx, r)| {
                    format!(
                        "{}. {} ({:?}, bottleneck={}) — {}",
                        idx + 1,
                        r.task_id,
                        r.status,
                        r.bottleneck_score,
                        r.title
                    )
                })
                .collect();
            let identity_line = if ha_types::is_global_project(&pid) {
                format!(
                    "你是「{pname}」节点（{manager_key}，全局协调与指挥中枢，非具体代码项目），拥有本全局作用域及跨项目协调任务状态的管理与修复权限。"
                )
            } else {
                format!(
                    "你是项目「{pname}」（{pid}）的显式 Manager（{manager_key}），拥有本项目作用域全部任务状态的管理与修复权限。"
                )
            };
            let directive = format!(
                "[启动诊断 · Manager 四步自检与异常修复]\n{identity_line}\n\n系统启动扫描发现：状态异常 {} 项、待执行/可恢复任务 {} 项、当前可用并发槽位 {}。\n\n【异常清单】\n{}\n\n【待执行任务优先级排序】\n{}\n\n【建议首波并发批次】\n{}\n\n请严格按以下四步顺序执行：\n1. 定位当前状态：调用 scope.status 核对本作用域实时活跃任务与依赖（跳过已完成、已审批、已过时的历史项，严禁反复审计或重复验收）；\n2. 自主修复与拍板：对孤儿/已吸收待验收任务调用 task.close 收口，对已解决 Ticket 分诊任务收口，对中断/卡死任务按需 task.resume 或 task.close；所有常规工程、审查、合并与收口决策一律按最正规、合架构、安全的方式由你自主拍板推进，严禁调用 ask.user 询问常规工程策略（仅当确实无法在正常正规安全条件下执行时，项目显式 Agent 上报 CEO，由 CEO 统一决定是否寻求人类裁决）；\n3. 确认待执行任务排序：按瓶颈度与依赖关系排序；\n4. 并发推进：在可用槽位与 writeScope 无冲突约束下并发恢复或派发任务，全部处理完毕后调用 task.close 输出本轮诊断修复摘要。",
                diag.anomalies.len(),
                diag.prioritized_runnable.len(),
                diag.available_slots,
                if anomaly_lines.is_empty() { "无".to_string() } else { anomaly_lines.join("\n") },
                if runnable_lines.is_empty() { "无".to_string() } else { runnable_lines.join("\n") },
                if diag.concurrent_batch_ids.is_empty() {
                    "无".to_string()
                } else {
                    diag.concurrent_batch_ids.join(", ")
                },
            );
            let title = format!("[启动诊断] {pname} 状态自检与异常修复");
            if let Ok(created) = self.create_task(
                TaskCreateInput {
                    title,
                    directive,
                    creator_id: Some("user".into()),
                    initial_owner: Some(manager_key.clone()),
                    project_id: Some(pid.clone()),
                    workspace_cwd: cwd,
                    agent_key: Some(manager_key.clone()),
                    ..Default::default()
                },
                true,
            ) {
                woken_tasks.push(created.snapshot.task_id);
            }
        }
        woken_tasks
    }

    fn save_patrol_subscriptions(&self) {
        let active_subs: Vec<PatrolSubscription> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .values()
            .filter(|s| s.active)
            .cloned()
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&active_subs) {
            let _ = write_file_atomic(&self.config.data_root.join("patrol-subscriptions.json"), &json);
        }
    }

    /// Returns `true` when `agent_key` is actively executing or queued for inference
    /// (request / response / tool execution). Waiting on a built-in timer is NOT busy.
    pub fn is_agent_busy(&self, agent_key: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.tasks.values().any(|t| {
            if t.archived || t.stage == Some(TaskStage::Closed) {
                return false;
            }
            let owned = t.agent_key.as_deref() == Some(agent_key)
                || t.current_owner.as_deref() == Some(agent_key);
            if !owned {
                return false;
            }
            if st.active.contains(&t.task_id) || st.queue.iter().any(|q| q == &t.task_id) {
                return true;
            }
            let waiting_on_timer = st
                .pending_timers
                .values()
                .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
            if waiting_on_timer {
                return false;
            }
            matches!(t.status, TaskStatus::Running | TaskStatus::Queued)
        })
    }

    /// Attempts to deliver a single patrol tick for `sid`.
    /// Strictly defers without sending (`DeferredBusy`) while the subscriber agent is busy.
    pub fn try_dispatch_patrol_tick(self: &Arc<Self>, sid: &str) -> PatrolTickOutcome {
        let sub_opt = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .get(sid)
            .filter(|s| s.active)
            .cloned();
        let Some(active_sub) = sub_opt else {
            return PatrolTickOutcome::Inactive;
        };
        if self.is_agent_busy(&active_sub.subscriber_agent) {
            return PatrolTickOutcome::DeferredBusy;
        }
        let report = self.inspect_task_anomalies();
        let summary = format!(
            "[主动巡航订阅 {} 报告] 监控原因：{}；当前状态检查结果：{}",
            active_sub.subscription_id, active_sub.reason, report
        );
        let _ = self.send_agent_comm(
            "patrol-subscription",
            &active_sub.subscriber_agent,
            "巡航订阅状态报告",
            &summary,
        );
        PatrolTickOutcome::Sent
    }

    fn spawn_patrol_loop(self: &Arc<Self>, sid: String, clamped_secs: u64) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            let defer_secs = (clamped_secs / 4).clamp(5, 30);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(clamped_secs)).await;
                    loop {
                        match rt.try_dispatch_patrol_tick(&sid) {
                            PatrolTickOutcome::Inactive => return,
                            PatrolTickOutcome::Sent => break,
                            PatrolTickOutcome::DeferredBusy => {
                                tokio::time::sleep(std::time::Duration::from_secs(defer_secs)).await;
                            }
                        }
                    }
                }
            });
        }
    }

    /// Returns `true` if `task_id` currently has an active built-in timer scheduled.
    pub fn has_pending_timer(&self, task_id: &str) -> bool {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pending_timers
            .values()
            .any(|tmr| tmr.task_id.as_deref() == Some(task_id))
    }

    fn save_pending_timers(&self) {
        let items: Vec<TimerScheduleRecord> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pending_timers
            .values()
            .cloned()
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&items) {
            let _ = write_file_atomic(&self.config.data_root.join("pending-timers.json"), &json);
        }
    }

    pub(crate) fn restore_pending_timers(self: &Arc<Self>) {
        let path = self.config.data_root.join("pending-timers.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(items) = serde_json::from_str::<Vec<TimerScheduleRecord>>(&raw) else {
            return;
        };
        let now = chrono::Utc::now();
        for rec in items {
            let remaining_secs = chrono::DateTime::parse_from_rfc3339(&rec.fire_at)
                .ok()
                .map(|dt| {
                    dt.with_timezone(&chrono::Utc)
                        .signed_duration_since(now)
                        .num_seconds()
                        .max(1) as u64
                })
                .unwrap_or(1);
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .insert(rec.timer_id.clone(), rec.clone());
            self.spawn_timer_task(rec, remaining_secs);
        }
    }

    fn spawn_timer_task(self: &Arc<Self>, rec: TimerScheduleRecord, wait_secs: u64) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
            // If this timer was replaced/cancelled by a newer schedule_timer call, exit cleanly.
            let still_registered = rt
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .contains_key(&rec.timer_id);
            if !still_registered {
                return;
            }
            // If the bound task is already closed/archived, retire the timer without spurious wakeup.
            if let Some(ref tid) = rec.task_id {
                let already_done = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks
                        .get(tid)
                        .map(|t| t.archived || t.stage == Some(TaskStage::Closed))
                        .unwrap_or(true)
                };
                if already_done {
                    {
                        let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                        st.pending_timers.remove(&rec.timer_id);
                    }
                    rt.save_pending_timers();
                    return;
                }
            }
            while rt.is_agent_busy(&rec.holder_agent) {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                let still_alive = rt
                    .state
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_timers
                    .contains_key(&rec.timer_id);
                if !still_alive {
                    return;
                }
            }
            let notice = format!(
                "[内置定时器唤醒 {}] 定时等待（{} 秒）已到期。等待原因：{}。请立即继续推进任务。",
                rec.timer_id, rec.delay_secs, rec.reason
            );
            let _ = rt.send_agent_comm(
                "timer-wakeup",
                &rec.holder_agent,
                "内置定时器到期唤醒",
                &notice,
            );
            if let Some(ref tid) = rec.task_id {
                let should_wake = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(tid).map(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && !st.active.contains(tid)
                            && !st.queue.iter().any(|q| q == tid)
                    })
                }
                .unwrap_or(false);
                if should_wake {
                    // Append wake notice as `task.input` — NEVER overwrite the task's original `directive`.
                    let mut inp = BTreeMap::new();
                    inp.insert("text".into(), Value::String(notice.clone()));
                    let _ = rt.store.append(&rt.store.journal_path(tid), "task.input", inp);
                    let mut upd = BTreeMap::new();
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!("内置定时器 {} 到期唤醒", rec.timer_id)),
                    );
                    let _ = rt.store.append(&rt.store.journal_path(tid), "task.updated", upd);
                    if let Some(rebuilt) = rt.store.rebuild_task_snapshot(tid) {
                        rt.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.clone(), rebuilt);
                    }
                    let _ = rt.enqueue(tid);
                }
            }
            // Remove timer from persistent store only AFTER wakeup delivery succeeds
            // so a crash during busy-deferral never loses the timer.
            {
                let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                st.pending_timers.remove(&rec.timer_id);
            }
            rt.save_pending_timers();
            rt.broadcast_update(
                "timer.fired",
                json!({
                    "timerId": rec.timer_id,
                    "holderAgent": rec.holder_agent,
                    "taskId": rec.task_id,
                }),
            );
        });
    }

    /// Built-in one-shot timer wakeup (replaces shell `sleep` for waits > 2 minutes).
    /// Persists across restarts and respects busy-deferral (busy -> defer until idle).
    pub fn schedule_timer(
        self: &Arc<Self>,
        holder_agent: &str,
        task_id: Option<String>,
        delay_secs: u64,
        reason: &str,
    ) -> TimerScheduleRecord {
        let clamped_secs = delay_secs.clamp(5, 86_400);
        let timer_id = format!("tmr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let fire_at = (chrono::Utc::now() + chrono::Duration::seconds(clamped_secs as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let rec = TimerScheduleRecord {
            timer_id: timer_id.clone(),
            holder_agent: holder_agent.to_string(),
            task_id: task_id.clone(),
            delay_secs: clamped_secs,
            reason: reason.to_string(),
            fire_at,
        };
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            // Deduplicate: replace any older pending timer for the same (holder_agent, task_id)
            // so timers never stack up and fight with task dispatch.
            st.pending_timers.retain(|_, existing| {
                !(existing.holder_agent == holder_agent && existing.task_id == task_id)
            });
            st.pending_timers.insert(timer_id, rec.clone());
        }
        self.save_pending_timers();
        self.spawn_timer_task(rec.clone(), clamped_secs);
        rec
    }

    /// Returns the timestamp of the latest REAL progress entry in `tid`'s journal
    /// (excluding framework `task.stall_self_wake` nudges so self-wakes never fake progress).
    fn last_real_progress_timestamp(
        &self,
        tid: &str,
        fallback_updated_at: &str,
    ) -> Option<(chrono::DateTime<chrono::Utc>, String)> {
        let entries = self.store.replay(&self.store.journal_path(tid));
        if let Some(ts_str) = entries
            .iter()
            .rev()
            .find(|e| !matches!(e.kind.as_str(), "task.stall_self_wake" | "task.queued"))
            .map(|e| e.ts.as_str())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts_str) {
                return Some((dt.with_timezone(&chrono::Utc), ts_str.to_string()));
            }
        }
        chrono::DateTime::parse_from_rfc3339(fallback_updated_at)
            .ok()
            .map(|dt| (dt.with_timezone(&chrono::Utc), fallback_updated_at.to_string()))
    }

    /// Framework-level active subagent stall detector (zero LLM tokens, no patrol required).
    /// Max tolerated Running period without real progress is 5 minutes (300s).
    pub fn detect_stalled_active_tasks(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
    ) -> Vec<String> {
        self.detect_stalled_active_tasks_at(stall_threshold_secs, chrono::Utc::now())
    }

    /// Deterministic real-progress stall detector parameterized by `now` for zero-sleep verification.
    /// Checks actual journal progress (excluding `task.stall_self_wake`). Resets stall strike count
    /// whenever real progress advances; otherwise performs Tier 1 self-wake (attempts 1..2) before
    /// Tier 2 escalation to parent/dispatcher (attempt >= 3).
    pub fn detect_stalled_active_tasks_at(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let candidates: Vec<(String, String, Option<String>, Option<String>, String, String)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter_map(|t| {
                    if t.archived || t.stage == Some(TaskStage::Closed) {
                        return None;
                    }
                    let is_active_running =
                        st.active.contains(&t.task_id) || t.status == TaskStatus::Running;
                    if !is_active_running {
                        return None;
                    }
                    let waiting_on_timer = !st.active.contains(&t.task_id)
                        && st
                            .pending_timers
                            .values()
                            .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
                    if waiting_on_timer {
                        return None;
                    }
                    let holder = t
                        .current_owner
                        .clone()
                        .or_else(|| t.agent_key.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((
                        t.task_id.clone(),
                        holder,
                        t.creator_id.clone(),
                        t.parent_task_id.clone(),
                        t.title.clone(),
                        t.updated_at.clone(),
                    ))
                })
                .collect()
        };

        let mut stalled = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, title, fallback_updated_at) in candidates {
            let Some((last_dt, last_ts)) = self.last_real_progress_timestamp(&tid, &fallback_updated_at) else {
                continue;
            };
            let idle_secs = now.signed_duration_since(last_dt).num_seconds();
            let progress_key = format!("stall-last-progress:{tid}");
            let count_key = format!("stall-count:{tid}");
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let prev_ts = st.patrol_woken_parents.get(&progress_key).cloned();
                if prev_ts.as_deref() != Some(last_ts.as_str()) {
                    st.patrol_woken_parents.insert(progress_key, last_ts.clone());
                    if prev_ts.is_some() {
                        // Real progress advanced -> reset consecutive stall strike count!
                        st.patrol_woken_parents.remove(&count_key);
                    }
                }
            }
            if idle_secs >= stall_threshold_secs as i64 {
                stalled.push((tid, holder, creator_opt, parent_tid_opt, title, idle_secs, last_ts));
            }
        }

        let mut alerted = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, title, idle_secs, updated_at) in stalled {
            let count_key = format!("stall-count:{tid}");
            let escalated_key = format!("stall-escalated:{tid}:{updated_at}");
            let attempt: u32 = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.get(&escalated_key).is_some() {
                    continue;
                }
                let prev = st
                    .patrol_woken_parents
                    .get(&count_key)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let next = prev + 1;
                st.patrol_woken_parents
                    .insert(count_key.clone(), next.to_string());
                if next >= 3 {
                    st.patrol_woken_parents
                        .insert(escalated_key, "escalated".into());
                }
                next
            };

            if attempt < 3 {
                // Tier 1 (attempts 1..2): wake the stalled task ITSELF first without disturbing parent.
                // Logged as `task.stall_self_wake` so it does NOT falsely count as real progress.
                let self_nudge = format!(
                    "[框架自愈唤醒 第 {attempt}/2 次] 当前任务「{title}」（{tid}）已停滞 {idle_secs} 秒无真实进展（最长容许 5 分钟）。请立即检查当前执行状态并继续推进，若遇到外部阻塞请按合同回报派发方。"
                );
                let mut upd = BTreeMap::new();
                upd.insert("directive".into(), Value::String(self_nudge.clone()));
                upd.insert("attempt".into(), Value::from(attempt as u64));
                upd.insert(
                    "progressNote".into(),
                    Value::String(format!("停滞 {idle_secs} 秒无真实进展，框架已发起第 {attempt} 次自愈唤醒")),
                );
                let _ = self
                    .store
                    .append(&self.store.journal_path(&tid), "task.stall_self_wake", upd);
                let _ = self.enqueue(&tid);
                self.broadcast_update(
                    "task.stall_self_wake",
                    json!({
                        "taskId": tid,
                        "attempt": attempt,
                        "idleSecs": idle_secs,
                    }),
                );
                alerted.push(tid);
                continue;
            }

            // Tier 2 (attempt >= 3): consecutive self-wakes failed -> escalate to parent/dispatcher.
            let notice = format!(
                "[框架卡死升级告警 · 连续自唤醒失败] 子任务「{title}」（{tid}）已停滞 {idle_secs} 秒且连续 {attempt} 次自愈唤醒均无进展。请派发方立即介入，决定调用 task.stop 终止并重派，或切换其他 Provider 重试。"
            );
            let mut parent_agent_opt = creator_opt
                .clone()
                .filter(|c| !c.trim().is_empty() && c != "user" && c != &holder);
            if parent_agent_opt.is_none() {
                if let Some(ref pid) = parent_tid_opt {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(pt) = st.tasks.get(pid) {
                        parent_agent_opt = pt
                            .current_owner
                            .clone()
                            .or_else(|| pt.agent_key.clone())
                            .filter(|a| a != "user");
                    }
                }
            }
            let target_agent = parent_agent_opt.unwrap_or_else(|| holder.clone());
            let _ = self.send_agent_comm(
                "framework-monitor",
                &target_agent,
                "子任务连续卡死升级通知",
                &notice,
            );
            self.broadcast_update(
                "task.stalled",
                json!({
                    "taskId": tid,
                    "parentTaskId": parent_tid_opt,
                    "targetAgent": target_agent,
                    "idleSecs": idle_secs,
                    "attempts": attempt,
                }),
            );

            // If the parent task exists and is currently idle, wake it immediately so it can act.
            let mut woke_parent = false;
            if let Some(ref pid) = parent_tid_opt {
                let should_wake_parent = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(pid).map(|p| {
                        !p.archived
                            && p.stage != Some(TaskStage::Closed)
                            && !st.active.contains(pid)
                            && !st.queue.iter().any(|q| q == pid)
                    })
                }
                .unwrap_or(false);
                if should_wake_parent {
                    let mut upd = BTreeMap::new();
                    upd.insert("directive".into(), Value::String(notice.clone()));
                    upd.insert("stage".into(), Value::String("executing".into()));
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!("子任务 {tid} 连续自唤醒失败，框架已升级唤醒父级处理")),
                    );
                    let _ = self.store.append(&self.store.journal_path(pid), "task.updated", upd);
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(pid) {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(pid.clone(), rebuilt);
                    }
                    let _ = self.enqueue(pid);
                    woke_parent = true;
                }
            }
            if !woke_parent {
                let snap_for_hub = {
                    self.state
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .get(&tid)
                        .cloned()
                };
                if let Some(snap_for_hub) = snap_for_hub {
                    let hub = self.resolve_registered_explicit_hub(&snap_for_hub);
                    if hub != holder {
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &hub,
                            "卡死任务兜底责任人唤醒",
                            &notice,
                        );
                        self.wake_explicit_hub_for_lifecycle(&hub, snap_for_hub.project_id.as_deref(), &notice);
                    }
                }
            }

            alerted.push(tid);
        }
        alerted
    }

    fn wake_explicit_hub_for_lifecycle(
        self: &Arc<Self>,
        hub_agent: &str,
        project_id: Option<&str>,
        notice: &str,
    ) {
        // Canonicalize `hub_agent`: NEVER spawn a local task keyed by `remote:...`.
        let canonical_hub = if hub_agent.starts_with("remote:") {
            project_id
                .filter(|p| !p.trim().is_empty() && *p != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                .map(ha_types::default_explicit_agent_for_project)
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
        } else {
            hub_agent.to_string()
        };
        let existing_main = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let found = st
                .tasks
                .values()
                .filter(|t| !t.archived && t.agent_key.as_deref() == Some(canonical_hub.as_str()))
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.clone());
            if let Some(ref tid) = found {
                if st.active.contains(tid) {
                    let mut inp = BTreeMap::new();
                    inp.insert("text".into(), Value::String(format!("[生命周期守护唤醒]\n{notice}")));
                    let _ = self.store.append(&self.store.journal_path(tid), "task.input", inp);
                    st.pending_requeue.insert(tid.clone());
                    return;
                }
            }
            found
        };
        if let Some(tid) = existing_main {
            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(format!("[生命周期守护唤醒]\n{notice}")));
            let _ = self.store.append(&self.store.journal_path(&tid), "task.input", inp);
            let mut upd = BTreeMap::new();
            upd.insert("stage".into(), Value::String("executing".into()));
            upd.insert("progressNote".into(), Value::String("框架生命周期守护唤醒责任人".into()));
            let _ = self.store.append(&self.store.journal_path(&tid), "task.updated", upd);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(tid.clone(), rebuilt);
            }
            let _ = self.enqueue(&tid);
        } else {
            let _ = self.create_task(
                TaskCreateInput {
                    title: "[生命周期守护唤醒]".into(),
                    directive: notice.to_string(),
                    project_id: project_id.map(ToString::to_string),
                    agent_key: Some(canonical_hub.clone()),
                    initial_owner: Some(canonical_hub),
                    creator_id: Some("framework-monitor".into()),
                    ..TaskCreateInput::default()
                },
                true,
            );
        }
    }

    /// Full-lifecycle zombie watchdog covering non-Running states (`Blocked`, `ReadyForReview`, `Queued`).
    /// Guarantees every live task has a live responsible owner that is woken automatically so no task
    /// can silently stall or become an unmonitored orphan.
    pub fn detect_zombie_lifecycle_tasks(self: &Arc<Self>, threshold_secs: u64) -> Vec<String> {
        self.detect_zombie_lifecycle_tasks_at(threshold_secs, chrono::Utc::now())
    }

    pub fn detect_zombie_lifecycle_tasks_at(
        self: &Arc<Self>,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.get_startup_inference_gate().paused {
            return Vec::new();
        }
        let snapshot_list: Vec<(TaskSnapshot, bool, bool)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    matches!(
                        t.status,
                        TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Queued
                    )
                })
                .map(|t| {
                    let in_active = st.active.contains(&t.task_id);
                    let in_queue = st.queue.iter().any(|q| q == &t.task_id);
                    (t.clone(), in_active, in_queue)
                })
                .collect()
        };

        let mut recovered = Vec::new();
        for (snap, in_active, in_queue) in snapshot_list {
            if in_active {
                continue;
            }
            let Ok(updated_dt) = chrono::DateTime::parse_from_rfc3339(&snap.updated_at) else {
                continue;
            };
            let idle_secs = now
                .signed_duration_since(updated_dt.with_timezone(&chrono::Utc))
                .num_seconds();
            if idle_secs < threshold_secs as i64 {
                continue;
            }
            let tid = snap.task_id.clone();
            match snap.status {
                TaskStatus::Blocked => {
                    // Only auto-wake Manager for internal Blocked tasks (not human-only WaitingUser).
                    if snap.pending_approval.as_ref().map(|a| a.requires_human).unwrap_or(false) {
                        continue;
                    }
                    let dedup_key = format!("zombie-blocked:{tid}:{}", snap.updated_at);
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        if st.patrol_woken_parents.contains_key(&dedup_key) {
                            continue;
                        }
                        st.patrol_woken_parents.insert(dedup_key, "woken".into());
                    }
                    let owner = snap
                        .current_owner
                        .as_deref()
                        .filter(|o| {
                            matches!(
                                ha_types::ConsoleAgentRole::from_agent_key(o),
                                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                            )
                        })
                        .map(ToString::to_string)
                        .unwrap_or_else(|| self.resolve_registered_explicit_hub(&snap));
                    let notice = format!(
                        "[生命周期守护 · 待裁决唤醒] 任务「{}」（{tid}）已在 Blocked 状态滞留 {idle_secs} 秒等待裁决。请按正规工程与架构规范立即审核并通过 approval.approve / approval.reject / task.close 推进。",
                        snap.title
                    );
                    let _ = self.send_agent_comm("framework-monitor", &owner, "待裁决任务超时提醒", &notice);
                    self.wake_explicit_hub_for_lifecycle(&owner, snap.project_id.as_deref(), &notice);
                    recovered.push(tid);
                }
                TaskStatus::ReadyForReview => {
                    let dedup_key = format!("zombie-rfr:{tid}:{}", snap.updated_at);
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        if st.patrol_woken_parents.contains_key(&dedup_key) {
                            continue;
                        }
                        st.patrol_woken_parents.insert(dedup_key, "woken".into());
                    }
                    let parent_alive = snap.parent_task_id.as_deref().and_then(|pid| {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.get(pid).and_then(|p| {
                            if !p.archived && p.stage != Some(TaskStage::Closed) {
                                Some(pid.to_string())
                            } else {
                                None
                            }
                        })
                    });
                    let notice = format!(
                        "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {idle_secs} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
                        snap.title
                    );
                    if let Some(pid) = parent_alive {
                        let mut upd = BTreeMap::new();
                        upd.insert("directive".into(), Value::String(notice));
                        upd.insert("stage".into(), Value::String("executing".into()));
                        let _ = self.store.append(&self.store.journal_path(&pid), "task.updated", upd);
                        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&pid) {
                            self.state
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .tasks
                                .insert(pid.clone(), rebuilt);
                        }
                        let _ = self.enqueue(&pid);
                    } else {
                        let hub = self.resolve_registered_explicit_hub(&snap);
                        let _ = self.send_agent_comm("framework-monitor", &hub, "孤儿待验收子任务收口提醒", &notice);
                        self.wake_explicit_hub_for_lifecycle(&hub, snap.project_id.as_deref(), &notice);
                    }
                    recovered.push(tid);
                }
                TaskStatus::Queued => {
                    let failed_deps: Vec<String> = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        snap.depends_on
                            .iter()
                            .filter(|dep| {
                                st.tasks
                                    .get(*dep)
                                    .map(|d| matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped))
                                    .unwrap_or(false)
                            })
                            .cloned()
                            .collect()
                    };
                    if !failed_deps.is_empty() {
                        let dedup_key = format!("zombie-queued-dep:{tid}:{}", snap.updated_at);
                        {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            if st.patrol_woken_parents.contains_key(&dedup_key) {
                                continue;
                            }
                            st.patrol_woken_parents.insert(dedup_key, "woken".into());
                        }
                        let hub = self.resolve_registered_explicit_hub(&snap);
                        let notice = format!(
                            "[生命周期守护 · 依赖失败阻塞] 排队任务「{}」（{tid}）前置依赖 {:?} 已失败/取消，滞留 {idle_secs} 秒。请裁决重试上游、改派或关闭。",
                            snap.title, failed_deps
                        );
                        let _ = self.send_agent_comm("framework-monitor", &hub, "排队任务依赖失败提醒", &notice);
                        self.wake_explicit_hub_for_lifecycle(&hub, snap.project_id.as_deref(), &notice);
                        recovered.push(tid);
                    } else if !in_queue {
                        let _ = self.enqueue(&tid);
                        recovered.push(tid);
                    }
                }
                _ => {}
            }
        }
        recovered
    }

    pub(crate) fn spawn_subagent_stall_watchdog(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let threshold_secs = std::env::var("HA_SUBAGENT_STALL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(300)
            .max(30);
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.tick().await;
            loop {
                interval.tick().await;
                let _ = rt.detect_stalled_active_tasks(threshold_secs);
                let _ = rt.detect_zombie_lifecycle_tasks(threshold_secs);
                let _ = rt.inspect_task_anomalies();
            }
        });
    }

    pub(crate) fn restore_patrol_subscriptions(self: &Arc<Self>) {
        let path = self.config.data_root.join("patrol-subscriptions.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(subs) = serde_json::from_str::<Vec<PatrolSubscription>>(&raw) else {
            return;
        };
        for sub in subs {
            if !sub.active {
                continue;
            }
            let sid = sub.subscription_id.clone();
            let secs = sub.interval_secs.clamp(15, 3600);
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .patrol_subscriptions
                .insert(sid.clone(), sub);
            self.spawn_patrol_loop(sid, secs);
        }
    }

    /// Agent-initiated periodic patrol subscription (active subscribe / active unsubscribe).
    pub fn subscribe_patrol(
        self: &Arc<Self>,
        subscriber_agent: &str,
        interval_secs: u64,
        task_ids: Vec<String>,
        reason: &str,
    ) -> PatrolSubscription {
        let clamped_secs = interval_secs.clamp(15, 3600);
        let sub_id = format!("patrol-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let sub = PatrolSubscription {
            subscription_id: sub_id.clone(),
            subscriber_agent: subscriber_agent.to_string(),
            interval_secs: clamped_secs,
            task_ids,
            reason: reason.to_string(),
            active: true,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        };
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .insert(sub_id.clone(), sub.clone());
        self.save_patrol_subscriptions();
        self.spawn_patrol_loop(sub_id, clamped_secs);
        sub
    }

    pub fn unsubscribe_patrol(&self, subscription_id: &str) -> bool {
        let changed = if let Some(sub) = self
            .state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .get_mut(subscription_id)
        {
            sub.active = false;
            true
        } else {
            false
        };
        if changed {
            self.save_patrol_subscriptions();
        }
        changed
    }

    pub fn list_patrol_subscriptions(&self) -> Vec<PatrolSubscription> {
        self.state
            .read()
            .unwrap()
            .patrol_subscriptions
            .values()
            .filter(|s| s.active)
            .cloned()
            .collect()
    }

    /// Framework state-anomaly & completion inspector:
    /// 1) Detects tasks whose persisted status is Running/Queued but not in live active/queue
    ///    and notifies their owner & dispatcher (does NOT blindly auto-mutate without agent awareness).
    /// 2) Detects parents whose dispatched child wave has all reached terminal state and notifies
    ///    the dispatcher once per wave so it never dead-waits.
    pub fn inspect_task_anomalies(self: &Arc<Self>) -> Value {
        let mut anomaly_ids: Vec<String> = Vec::new();
        let mut woken_parents: Vec<String> = Vec::new();

        // Phase 1: detect persisted Running/Queued tasks missing from live active/queue
        let orphans: Vec<(String, String, Option<String>, String)> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(t.status, TaskStatus::Running | TaskStatus::Queued)
                        && !st.active.contains(&t.task_id)
                        && !st.queue.iter().any(|q| q == &t.task_id)
                })
                .map(|t| {
                    let holder = t
                        .current_owner
                        .clone()
                        .filter(|o| o != "user")
                        .or_else(|| t.agent_key.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    (t.task_id.clone(), holder, t.creator_id.clone(), t.title.clone())
                })
                .collect()
        };
        for (tid, holder, creator_opt, title) in orphans {
            let sig = format!("anomaly:{tid}");
            let already = self
                .state
                .read()
                .unwrap()
                .patrol_woken_parents
                .get(&sig)
                .is_some();
            if already {
                continue;
            }
            self.state
                .write()
                .unwrap()
                .patrol_woken_parents
                .insert(sig, "notified".into());
            let notice = format!(
                "[任务状态异常通知] 任务「{title}」（{tid}）持久化状态为运行/排队中，但当前不在活跃执行池。请由派发者检查后决定调用 task.resume 恢复或重新派发。"
            );
            let _ = self.send_agent_comm("framework-monitor", &holder, "任务状态异常通知", &notice);
            if let Some(creator) = creator_opt {
                if creator != holder {
                    let _ = self.send_agent_comm("framework-monitor", &creator, "派发任务状态异常通知", &notice);
                }
            }
            self.broadcast_update("task.state_anomaly", json!({ "taskId": tid, "reason": "missing_from_live_pool" }));
            anomaly_ids.push(tid);
        }

        // Phase 1.5: immediately notify parent whenever ANY individual child enters Stopped/Failed
        // (do NOT wait for all sibling tasks to finish before alerting the dispatcher).
        let abnormal_children: Vec<(String, String, String, TaskStatus, String)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter_map(|child| {
                    if child.archived || !matches!(child.status, TaskStatus::Stopped | TaskStatus::Failed) {
                        return None;
                    }
                    let pid = child.parent_task_id.as_ref()?;
                    let parent = st.tasks.get(pid)?;
                    if parent.archived || parent.stage == Some(TaskStage::Closed) {
                        return None;
                    }
                    let target_agent = parent
                        .current_owner
                        .clone()
                        .or_else(|| parent.agent_key.clone())
                        .filter(|a| a != "user")
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((
                        child.task_id.clone(),
                        pid.clone(),
                        target_agent,
                        child.status,
                        child.title.clone(),
                    ))
                })
                .collect()
        };
        for (cid, pid, target_agent, status, title) in abnormal_children {
            let sig = format!("child-abnormal:{cid}:{status:?}");
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.get(&sig).is_some() {
                    continue;
                }
                st.patrol_woken_parents.insert(sig, "notified".into());
            }
            let st_label = if status == TaskStatus::Stopped { "已停止" } else { "已失败" };
            let notice = format!(
                "[子任务异常通知 · 无需巡航] 子任务「{title}」（{cid}）已变为「{st_label}」。请父任务（{pid}）立即检查并决定调用 task.resume 恢复、重派替代子任务，或将其收口。"
            );
            let _ = self.send_agent_comm("framework-monitor", &target_agent, "子任务异常停止/失败通知", &notice);
            self.broadcast_update(
                "task.child_abnormal",
                json!({ "childTaskId": cid, "parentTaskId": pid, "status": status, "targetAgent": target_agent }),
            );
            anomaly_ids.push(cid);
        }

        // Phase 2: wake parents whose child wave has all finished (succeeded/failed/stopped/blocked)
        let mut active_requeue_parents: Vec<String> = Vec::new();
        let parent_candidates: Vec<(TaskSnapshot, Vec<TaskSnapshot>, String)> = {
            let st = self.read_state();
            let mut by_parent: HashMap<String, Vec<TaskSnapshot>> = HashMap::new();
            for t in st.tasks.values() {
                if t.archived {
                    continue;
                }
                if let Some(pid) = t.parent_task_id.as_ref() {
                    by_parent.entry(pid.clone()).or_default().push(t.clone());
                }
            }
            let mut out = Vec::new();
            for (pid, mut kids) in by_parent {
                let Some(parent) = st.tasks.get(&pid) else {
                    continue;
                };
                if parent.archived
                    || parent.stage == Some(TaskStage::Closed)
                    || matches!(
                        parent.status,
                        TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview
                    )
                {
                    continue;
                }
                let all_terminal = !kids.is_empty()
                    && kids.iter().all(|k| {
                        matches!(
                            k.status,
                            TaskStatus::Succeeded
                                | TaskStatus::ReadyForReview
                                | TaskStatus::Failed
                                | TaskStatus::Stopped
                                | TaskStatus::Blocked
                        )
                    });
                if !all_terminal {
                    continue;
                }
                if st.active.contains(&pid) {
                    // Parent is still active (likely about to enter Delegated Standby): mark
                    // `pending_requeue` so it wakes immediately after its current turn ends.
                    active_requeue_parents.push(pid.clone());
                    continue;
                }
                if st.queue.iter().any(|q| q == &pid) {
                    continue;
                }
                let newest_child_ts = kids
                    .iter()
                    .map(|k| k.updated_at.as_str())
                    .max()
                    .unwrap_or("");
                // Only auto-wake recent waves (within 24h) so ancient historical tasks never re-trigger.
                if let Ok(parsed_ts) = chrono::DateTime::parse_from_rfc3339(newest_child_ts) {
                    let age_secs = (chrono::Utc::now() - parsed_ts.with_timezone(&chrono::Utc)).num_seconds();
                    if age_secs > 86_400 {
                        continue;
                    }
                }
                kids.sort_by(|a, b| a.task_id.cmp(&b.task_id));
                let sig = kids
                    .iter()
                    .map(|k| format!("{}:{:?}:{}", k.task_id, k.status, k.owner_epoch))
                    .collect::<Vec<_>>()
                    .join("|");
                if st.patrol_woken_parents.get(&pid).map(String::as_str) == Some(sig.as_str()) {
                    continue;
                }
                out.push((parent.clone(), kids, sig));
            }
            out
        };

        if !active_requeue_parents.is_empty() {
            let mut st = self.write_state();
            for pid in active_requeue_parents {
                st.pending_requeue.insert(pid);
            }
        }

        for (parent, kids, sig) in parent_candidates {
            {
                let mut st = self.write_state();
                st.patrol_woken_parents.insert(parent.task_id.clone(), sig.clone());
            }
            let ok_cnt = kids
                .iter()
                .filter(|k| matches!(k.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview))
                .count();
            let fail_cnt = kids.len() - ok_cnt;
            let child_lines: Vec<String> = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(260)
                        .collect();
                    format!("- {} ({:?}): {} — {}", k.task_id, k.status, k.title, sum)
                })
                .collect();
            let continuation_directive = format!(
                "[子任务回执回收 · 自动唤醒继续推进]\n父任务「{}」（{}）派发的全部 {} 个子任务已全部结束（成功 {} / 异常 {}）：\n{}\n\n请立即：\n1. 按需调用 checkpoint.read 核对关键子任务细节；\n2. 调用 plan.update 勾选已完成步骤并更新后续计划；\n3. 若仍有未完成缺口或下一波并发任务请继续派发，若目标已全部收口则调用 turn.end 输出最终交付结论。",
                parent.title,
                parent.task_id,
                kids.len(),
                ok_cnt,
                fail_cnt,
                child_lines.join("\n")
            );
            let mut wm = BTreeMap::new();
            wm.insert("signature".into(), Value::String(sig));
            wm.insert("childCount".into(), Value::from(kids.len() as u64));
            wm.insert("succeededCount".into(), Value::from(ok_cnt as u64));
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.patrol_wakeup",
                wm,
            );
            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(continuation_directive.clone()));
            inp.insert("source".into(), Value::String("framework-monitor".into()));
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.input",
                inp,
            );
            let mut upd = BTreeMap::new();
            upd.insert("stage".into(), Value::String("executing".into()));
            upd.insert(
                "progressNote".into(),
                Value::String(format!("已回收 {}/{} 个子任务回执，正在唤醒继续推进", ok_cnt, kids.len())),
            );
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.updated",
                upd,
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&parent.task_id) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(parent.task_id.clone(), rebuilt);
            }
            let target_agent = parent
                .current_owner
                .clone()
                .or_else(|| parent.agent_key.clone())
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            let _ = self.send_agent_comm("framework-monitor", &target_agent, "子任务已全部结束·自动唤醒", &continuation_directive);
            // Only emit a clean, structured human event card into the Explicit/CEO session —
            // NEVER leak internal agent directives (`checkpoint.read`, `plan.update`, `turn.end`).
            let human_items: Vec<Value> = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(220)
                        .collect();
                    let status_str = if matches!(k.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview) {
                        "succeeded"
                    } else {
                        "failed"
                    };
                    json!({
                        "taskId": k.task_id,
                        "title": k.title,
                        "status": status_str,
                        "summary": sum,
                        "agentKey": k.current_owner.as_deref().or(k.agent_key.as_deref()).unwrap_or(""),
                    })
                })
                .collect();
            let card_status = if fail_cnt > 0 { "failed" } else { "succeeded" };
            let human_summary = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(220)
                        .collect();
                    format!("- {}：{}", k.title, sum)
                })
                .collect::<Vec<_>>()
                .join("\n");
            let event_card = json!({
                "kind": "subtask_receipt",
                "status": card_status,
                "sourceAgent": kids.first().and_then(|k| k.current_owner.as_deref().or(k.agent_key.as_deref())).unwrap_or("implicit"),
                "taskId": parent.task_id,
                "taskTitle": parent.title,
                "projectId": parent.project_id,
                "projectDone": false,
                "succeededCount": ok_cnt,
                "failedCount": fail_cnt,
                "items": human_items,
                "summary": human_summary,
            });
            self.append_human_event_chat(
                &target_agent,
                Some(&parent.task_id),
                event_card,
                &human_summary,
            );
            self.broadcast_update(
                "patrol.wakeup",
                json!({
                    "parentTaskId": parent.task_id,
                    "targetAgent": target_agent,
                    "childCount": kids.len(),
                    "succeededCount": ok_cnt,
                    "failedCount": fail_cnt,
                }),
            );
            // Actually enqueue a continuation turn on the parent so it never dead-waits!
            let _ = self.enqueue(&parent.task_id);
            woken_parents.push(parent.task_id);
        }

        // Phase 3: wake CEO / Explicit owner when a task enters ReadyForReview so the
        // owner ALWAYS reports progress/results to the user and either closes or calls ask.user(options).
        // Covers both top-level tasks and orphan child tasks whose parent is already closed/terminal/missing:
        // if an orphan ReadyForReview child's owner is NOT Explicit/CEO (e.g. Implicit or unregistered),
        // fall back and hand it off to the project's registered Explicit Agent so Explicit can re-dispatch
        // to Implicit or close it cleanly.
        let review_candidates: Vec<(TaskSnapshot, String, String, bool)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| {
                    let parent_cannot_wake = match t.parent_task_id.as_deref() {
                        None => true,
                        Some(pid) => st
                            .tasks
                            .get(pid)
                            .map(|p| {
                                p.archived
                                    || p.stage == Some(TaskStage::Closed)
                                    || matches!(
                                        p.status,
                                        TaskStatus::Succeeded
                                            | TaskStatus::Failed
                                            | TaskStatus::Stopped
                                    )
                            })
                            .unwrap_or(true),
                    };
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::ReadyForReview
                        && parent_cannot_wake
                        && !st.active.contains(&t.task_id)
                        && !st.queue.iter().any(|q| q == &t.task_id)
                })
                .filter_map(|t| {
                    let raw_owner = t.current_owner.as_deref().unwrap_or("");
                    let is_explicit_owner = matches!(
                        ConsoleAgentRole::from_agent_key(raw_owner),
                        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                    );
                    let is_orphan_fallback = !is_explicit_owner;
                    if is_orphan_fallback && t.parent_task_id.is_none() && raw_owner.is_empty() {
                        return None;
                    }
                    if let Ok(parsed_ts) = chrono::DateTime::parse_from_rfc3339(&t.updated_at) {
                        if (chrono::Utc::now() - parsed_ts.with_timezone(&chrono::Utc)).num_seconds() > 86_400 {
                            return None;
                        }
                    }
                    let sig = format!("review:{}:{}", t.task_id, t.owner_epoch);
                    if st.patrol_woken_parents.get(&sig).is_some() {
                        return None;
                    }
                    Some((t.clone(), raw_owner.to_string(), sig, is_orphan_fallback))
                })
                .collect()
        };

        let mut woken_reviewers: Vec<String> = Vec::new();
        for (task, raw_owner, sig, is_orphan_fallback) in review_candidates {
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.patrol_woken_parents.insert(sig.clone(), "woken".into());
            }
            let owner = if is_orphan_fallback {
                let fallback_hub = self.resolve_registered_explicit_hub(&task);
                if let Ok(handed) = task_handoff_op(
                    &self.store,
                    &task.task_id,
                    if raw_owner.is_empty() { "framework-monitor" } else { &raw_owner },
                    &fallback_hub,
                    task.owner_epoch,
                    TaskStage::ReadyForReview,
                    Some("orphan_subagent_fallback_to_explicit"),
                    Some("父任务已关闭或不存在，自动兜底回流给显式 Agent 核查并重派或收口"),
                ) {
                    self.state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .insert(task.task_id.clone(), handed);
                }
                fallback_hub
            } else {
                raw_owner.clone()
            };
            let last_summary = task
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .unwrap_or("子执行已交回结果");
            let review_directive = if is_orphan_fallback {
                format!(
                    "[孤儿任务兜底 · 回流显式 Agent]\n子任务「{}」（{}）的父任务已关闭或不存在，原接收方（{}）未承接，框架已自动兜底回流给你（{}）。\n最新交回摘要：{}\n\n请立即核查并处理：\n1. 若该孤儿任务仍有未完成工作，请立即重新派发给本项目隐式 Agent（ticket.create / task.create）继续执行；\n2. 若目标已全部达成或已作废，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若确实需要用户拍板，调用 ask.user(question=\"...\", options=[...])。",
                    task.title, task.task_id, raw_owner, owner, last_summary, task.task_id
                )
            } else {
                format!(
                    "[待验收回执 · 自动唤醒发起人汇报与收口]\n任务「{}」（{}）执行已完成并将责任交回给你（{}），当前处于待验收状态。\n最新交回摘要：{}\n\n请立即完成收口：\n1. 向用户清晰汇报已完成的结果、关键产物与状态变化；\n2. 若目标已完全达成且无需用户额外确认，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若需要用户验收、确认或选择下一步，必须调用 ask.user(question=\"...\", options=[\"确认验收并关闭\", \"需要补充修改\", ...]) 向用户呈现清晰可点击的选项，严禁静默停在待验收状态。",
                    task.title, task.task_id, owner, last_summary, task.task_id
                )
            };
            let mut wm = BTreeMap::new();
            wm.insert("signature".into(), Value::String(sig));
            wm.insert("owner".into(), Value::String(owner.clone()));
            let _ = self
                .store
                .append(&self.store.journal_path(&task.task_id), "task.review_wakeup", wm);
            let mut upd = BTreeMap::new();
            upd.insert("directive".into(), Value::String(review_directive.clone()));
            upd.insert("progressNote".into(), Value::String("已唤醒发起人向用户汇报并验收收口".into()));
            let _ = self
                .store
                .append(&self.store.journal_path(&task.task_id), "task.updated", upd);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&task.task_id) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(task.task_id.clone(), rebuilt);
            }
            self.broadcast_update(
                "task.review_wakeup",
                json!({ "taskId": task.task_id, "owner": owner, "orphanFallback": is_orphan_fallback }),
            );
            let _ = self.enqueue(&task.task_id);
            woken_reviewers.push(task.task_id);
        }

        // Phase 4: detect orphan Open Tickets (no live linked task) created within 24h and
        // fall back to the project's Explicit Agent so no dispatched ticket is silently lost.
        let mut woken_orphan_tickets: Vec<String> = Vec::new();
        let open_tickets: Vec<ha_types::TicketRecord> = self
            .list_structured_tickets(None)
            .into_iter()
            .filter(|t| t.status == ha_types::TicketStatus::Open)
            .collect();
        for tkt in open_tickets {
            if let Ok(parsed_ts) = chrono::DateTime::parse_from_rfc3339(&tkt.created_at) {
                if (chrono::Utc::now() - parsed_ts.with_timezone(&chrono::Utc)).num_seconds() > 86_400 {
                    continue;
                }
            }
            let has_live_linked_task = tkt.linked_task_id.as_deref().map_or(false, |ltid| {
                let st = self.read_state();
                st.tasks.get(ltid).map_or(false, |snap| {
                    !snap.archived && snap.stage != Some(TaskStage::Closed)
                })
            });
            if has_live_linked_task {
                continue;
            }
            let sig = format!("orphan_ticket:{}", tkt.ticket_id);
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.contains_key(&sig) {
                    continue;
                }
                st.patrol_woken_parents.insert(sig, "woken".into());
            }
            let target_explicit = ha_types::default_explicit_agent_for_project(&tkt.project_id);
            let fallback_owner = if self.is_registered_agent(&target_explicit) {
                target_explicit
            } else {
                ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
            };
            let target_cwd = self.find_project_cwd(&tkt.project_id);
            let recovery_directive = format!(
                "[孤儿 Ticket 兜底唤醒 · {}]\n系统巡检发现工单「{}」（{}，指派目标：{}）仍处于 Open 状态，但没有任何在途执行任务。\n详情：{}\n\n请显式 Agent 立即核查：\n1. 若该工单仍有效且需执行，请立即调用 task.create 派发给本项目隐式 Agent（并更新工单关联）；\n2. 若该工单已被后续工单替代或作废，请调用 ticket.reject / ticket.resolve 关闭该工单并调用 task.close 收口。",
                tkt.ticket_id, tkt.title, tkt.ticket_id, tkt.assignee_agent_key, tkt.description
            );
            if let Ok(recovery_task) = self.create_task(
                TaskCreateInput {
                    title: format!("孤儿工单兜底 [{}] {}", tkt.ticket_id, tkt.title),
                    directive: recovery_directive,
                    project_id: Some(tkt.project_id.clone()),
                    parent_task_id: None,
                    ticket_id: Some(tkt.ticket_id.clone()),
                    creator_id: Some("framework-monitor".into()),
                    initial_owner: Some(fallback_owner.clone()),
                    agent_key: Some(fallback_owner),
                    workspace_cwd: target_cwd,
                    ..Default::default()
                },
                true,
            ) {
                let _ = self.update_structured_ticket(
                    &tkt.ticket_id,
                    "framework-monitor",
                    Some(ha_types::TicketStatus::InProgress),
                    Some(&recovery_task.snapshot.task_id),
                    Some("巡检发现孤儿 Open 工单（无在途任务），已自动兜底唤醒显式 Agent 核查并重派或收口"),
                );
                woken_orphan_tickets.push(tkt.ticket_id);
            }
        }

        json!({
            "ok": true,
            "anomalyIds": anomaly_ids,
            "wokenParents": woken_parents,
            "wokenReviewers": woken_reviewers,
            "wokenOrphanTickets": woken_orphan_tickets,
        })
    }

}
