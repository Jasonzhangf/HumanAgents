use std::sync::Arc;
use super::*;

impl KernelRuntime {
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
        if let Err(e) = ha_store::write_json_document(
            &self.config.data_root.join("patrol-subscriptions.json"),
            &active_subs,
        ) {
            eprintln!("[ha-runtime] save_patrol_subscriptions failed: {e}");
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
            let waiting_on_managed_exec = st.managed_exec_jobs.values().any(|job| {
                job.task_id == t.task_id
                    && (job.status == ha_types::ManagedExecStatus::Running || !job.delivered)
            });
            if waiting_on_timer || waiting_on_managed_exec {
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
        let report = self.diagnose_task_anomalies_readonly();
        let summary = format!(
            "[主动巡航订阅 {} 报告] 监控原因：{}；当前状态检查结果：{}",
            active_sub.subscription_id, active_sub.reason, report
        );
        if let Err(err) = self.send_agent_comm(
            "patrol-subscription",
            &active_sub.subscriber_agent,
            "巡航订阅状态报告",
            &summary,
        ) {
            eprintln!("[ha-runtime][patrol_sub] send_agent_comm failed: {err}");
        }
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
                                tokio::time::sleep(std::time::Duration::from_secs(defer_secs))
                                    .await;
                            }
                        }
                    }
                }
            });
        }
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
}
