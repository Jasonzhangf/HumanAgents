//! Owns runtime scope diagnostics and watchdog coordination for stalled work.
//! Startup diagnostics and the watchdog loop compose `anomaly_repair` and `stall_detect`.
//! Applies recovery through runtime lifecycle services; pure scope diagnosis stays
//! in `ha-operators`, separate from model turn execution.
use crate::CreateTrustLevel;
use super::*;

mod anomaly_repair;
mod stall_detect;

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
        let global_max = self.effective_max_concurrency().max(2);
        let global_free = global_max.saturating_sub(global_busy);
        let available_slots = global_free;
        let _ = (proj_cfg, project_busy);
        let scoped: HashMap<String, TaskSnapshot> = tasks
            .into_iter()
            .filter(|t| !t.snapshot.is_system_diagnostic())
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
                    if gp.cwd.trim().is_empty() {
                        None
                    } else {
                        Some(gp.cwd.clone())
                    },
                ));
            }
            for ws in &st.workspaces.workspaces {
                for p in &ws.projects {
                    let key = ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit);
                    out.push((
                        p.id.clone(),
                        p.name.clone(),
                        key,
                        if p.cwd.trim().is_empty() {
                            None
                        } else {
                            Some(p.cwd.clone())
                        },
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
                        && t.is_system_diagnostic()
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
                    task_category: Some(ha_types::TaskCategory::SystemDiagnostic),
                    ..Default::default()
                },
                true,
            CreateTrustLevel::Internal,
            ) {
                woken_tasks.push(created.snapshot.task_id);
            }
        }
        woken_tasks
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
            // Fast initial post-boot pass (3s settle): immediately reconcile any dead-process
            // ghost states and trigger enabled project auto-dispatch if idle & not storm-gated.
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            if !rt.read_state().startup_inference_gate.paused {
                let _ = rt.inspect_task_anomalies();
                let _ = rt.evaluate_project_automations();
            }
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.tick().await;
            loop {
                interval.tick().await;
                let _ = rt.detect_stalled_active_tasks(threshold_secs);
                let _ = rt.detect_zombie_lifecycle_tasks(threshold_secs);
                let _ = rt.inspect_task_anomalies();
                if !rt.read_state().startup_inference_gate.paused {
                    let _ = rt.evaluate_project_automations();
                }
            }
        });
    }
}
