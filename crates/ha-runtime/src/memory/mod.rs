//! Owns runtime memory curation, approval, reconciliation, and progressive document views.
//! `scan`, `curation`, `approval`, and `reconcile` separate discovery and review workflows.
//! Coordinates scoped memory effects through runtime services; shared memory contracts
//! remain in `ha-types`, separate from task execution and provider protocols.
use crate::KernelRuntime;
use ha_types::{
    MemoryApprovalStatus, MemoryEntry, MemoryTargetScope, TaskStatus, DEFAULT_CEO_AGENT_KEY,
    DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;


mod approval;
mod curation;
mod reconcile;
mod scan;
///   1-based line numbers so agents can progressively expand sections via `read_file`.
pub(crate) fn format_two_tier_memory_doc(
    raw: &str,
    path: &std::path::Path,
    label: &str,
    head_byte_limit: usize,
) -> Option<String> {
    let path_str = path.display().to_string();
    ha_operators::subjects::s8_memory_approval_plan::format_two_tier_memory_doc_pure(
        raw,
        &path_str,
        label,
        head_byte_limit,
        ha_operators::subjects::s8_memory_approval_plan::DEFAULT_MEMORY_APPROVAL_POLICY_TABLE
            .core_memory_toc_max_items,
    )
}

impl KernelRuntime {
    /// Lists all already-committed (stored) memory entries from `<data_root>/memory/`.
    /// Driven by `MEMORY_SCOPE_SPEC_TABLE` so global/preference/ERP files and project files
    /// share a single declarative schema and parser.
    pub fn list_stored_memories(&self, project_id: Option<&str>) -> Value {
        use ha_operators::memory_lifecycle_op::{
            parse_stored_memory_markdown_entries, MEMORY_SCOPE_SPEC_TABLE,
        };

        let mem_dir = self.config.data_root.join("memory");
        let mut items: Vec<Value> = Vec::new();
        let proj_filter = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s));

        if proj_filter.is_none() {
            for spec in MEMORY_SCOPE_SPEC_TABLE {
                if let Some(rel_file) = spec.global_rel_file {
                    let full_path = mem_dir.join(rel_file);
                    if let Ok(raw) = std::fs::read_to_string(&full_path) {
                        let source_rel = format!("memory/{rel_file}");
                        items.extend(parse_stored_memory_markdown_entries(
                            &raw,
                            spec.wire_code,
                            None,
                            &source_rel,
                        ));
                    }
                }
            }
        }

        let proj_dir = mem_dir.join("projects");
        if let Ok(rd) = std::fs::read_dir(&proj_dir) {
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            paths.sort();
            for p in paths {
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                if stem.is_empty() {
                    continue;
                }
                if let Some(target) = proj_filter {
                    if stem != target {
                        continue;
                    }
                }
                if let Ok(raw) = std::fs::read_to_string(&p) {
                    let rel = format!("memory/projects/{stem}.md");
                    items.extend(parse_stored_memory_markdown_entries(
                        &raw,
                        "project_memory",
                        Some(&stem),
                        &rel,
                    ));
                }
            }
        }

        // Show newest appended entries first so recently committed memories appear at the top.
        items.reverse();
        json!({
            "ok": true,
            "total": items.len(),
            "items": items,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::CreateTrustLevel;
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn memory_reconcile_discovers_conflicts_and_adjudicates_bug_or_memory() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-reconcile-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = std::sync::Arc::new(KernelRuntime::new(cfg, false));
        let mem = rt.propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            None,
            None,
            "单入口规则",
            "所有编排请求必须走唯一入口",
        );
        assert!(rt.resolve_pending_memory(&mem.id, true));

        let started = rt.start_memory_reconcile(None).expect("start reconcile");
        let run_id = started["run"]["runId"].as_str().expect("runId").to_string();
        let reviewer_tid = started["run"]["reviewerTaskId"]
            .as_str()
            .expect("reviewerTaskId")
            .to_string();
        let snap = rt.get_task(&reviewer_tid).expect("reviewer snap");
        let summary = format!(
            "核对完成：\n```json\n{}\n```",
            json!({
                "checkedCount": 1,
                "summary": "发现 2 处冲突",
                "conflicts": [
                    {
                        "memoryId": mem.id,
                        "ruleSource": "单入口规则",
                        "ruleSummary": "所有编排请求必须走唯一入口",
                        "realitySummary": "foo.rs:42 存在旁路直连",
                        "severity": "high",
                        "suggestion": "fix_code"
                    },
                    {
                        "memoryId": "",
                        "ruleSource": "AGENTS.md",
                        "ruleSummary": "旧路径 docs/old.md",
                        "realitySummary": "已迁移至 docs/new.md",
                        "severity": "low",
                        "suggestion": "update_memory"
                    }
                ]
            })
        );
        assert!(rt.complete_memory_reconcile(&snap.snapshot, "succeeded", &summary));

        let state = rt.list_memory_reconcile_state(None);
        assert_eq!(state["latestRun"]["runId"], run_id);
        assert_eq!(state["latestRun"]["status"], "completed");
        assert_eq!(state["openCount"], 2);
        let conflicts = state["conflicts"].as_array().expect("conflicts array");
        let c1 = conflicts
            .iter()
            .find(|c| c["ruleSource"] == "单入口规则")
            .expect("c1");
        let c2 = conflicts
            .iter()
            .find(|c| c["ruleSource"] == "AGENTS.md")
            .expect("c2");

        // Adjudicate 1: fix_code -> creates real Bug
        let r1 = rt
            .resolve_memory_reconcile_conflict(
                c1["id"].as_str().unwrap(),
                "fix_code",
                Some("按规则修掉旁路"),
            )
            .expect("resolve fix_code")
            .expect("some");
        assert_eq!(r1["status"], "resolved_bug");
        assert!(r1["linkedBugId"].as_str().is_some());

        // Adjudicate 2: update_memory -> dispatches Memory Agent revision task
        let r2 = rt
            .resolve_memory_reconcile_conflict(
                c2["id"].as_str().unwrap(),
                "update_memory",
                Some("更新文档路径"),
            )
            .expect("resolve update_memory")
            .expect("some");
        assert_eq!(r2["status"], "resolved_memory");
        assert!(r2["linkedTaskId"].as_str().is_some());

        let state_after = rt.list_memory_reconcile_state(None);
        assert_eq!(state_after["openCount"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gate_memory_two_layer_approval() {
        let dir = std::env::temp_dir().join(format!("ha-mem-gate-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);

        // 1. Proposed memory defaults to [未审批] and is readable in prompt
        let e1 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t1"),
            "架构规则",
            "UI 与推理必须分层",
        );
        let prompt_before = rt.build_memory_context_prompt(Some("p1"));
        assert!(prompt_before.contains("[未审批]"), "Pending memory must be tagged [未审批]");
        assert!(prompt_before.contains("UI 与推理必须分层"));

        // 2. Approving turns it into [已审批]
        assert!(rt.resolve_pending_memory(&e1.id, true));
        let prompt_approved = rt.build_memory_context_prompt(Some("p1"));
        assert!(prompt_approved.contains("[已审批]"), "Approved memory must be tagged [已审批]");

        // 3. Proposing & removing removes it completely from memory context
        let e2 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t2"),
            "错误经验",
            "这条错误记忆应被移除",
        );
        assert!(rt.resolve_pending_memory(&e2.id, false));
        let prompt_after_remove = rt.build_memory_context_prompt(Some("p1"));
        assert!(!prompt_after_remove.contains("这条错误记忆应被移除"), "Removed memory must not remain in prompt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn scan_completed_task_never_auto_enqueues_pending_approval() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-no-autospam-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);

        let created = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "[启动诊断] 状态自检与异常修复".into(),
                    directive: "启动自检".into(),
                    project_id: Some("p1".into()),
                    task_category: Some(ha_types::TaskCategory::SystemDiagnostic),
                    ..Default::default()
                },
                false,
            CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = created.snapshot.task_id.clone();
        {
            let mut st = rt.write_state();
            if let Some(t) = st.tasks.get_mut(&tid) {
                t.status = TaskStatus::Succeeded;
                t.output = "启动诊断四步完成，本轮零派发。".into();
            }
        }

        // Routine / startup task scan writes stream memory only, zero pending approval items
        assert!(rt.scan_completed_task_for_memory(&tid).is_none());
        assert!(rt.is_task_memorized("p1", &tid));
        let grouped = rt.list_pending_memories_grouped(Some("p1"));
        assert_eq!(
            grouped
                .get("items")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(99),
            0,
            "routine task scan must never pollute pending approval queue"
        );
        // Midnight consolidation also excludes startup diagnostic tasks
        assert!(rt.run_daily_midnight_consolidation().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn post_rejection_habit_reflection_batches_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-reject-reflect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let e1 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t1"),
            "tkt-101 收尾状态播报",
            "PR #101 已合并，核对了 3 个文件，未抽象为通用规则。",
        );
        let e2 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t2"),
            "tkt-102 执行过程记录",
            "本轮派发了 2 个只读 worker 并跑了 cargo check。",
        );

        assert!(rt.resolve_pending_memory(&e1.id, false));
        assert!(rt.resolve_pending_memory(&e2.id, false));

        // 1. Trigger reflection after user finishes rejecting & leaves
        let reflect_tid = rt
            .trigger_rejection_habit_reflection()
            .expect("must dispatch [记忆偏好复盘] task for rejected batch");
        let reflect_task = rt.get_task(&reflect_tid).unwrap();
        assert!(reflect_task.snapshot.title.starts_with("[记忆偏好复盘]"));
        assert!(reflect_task.snapshot.directive.contains("tkt-101 收尾状态播报"));
        assert!(reflect_task.snapshot.directive.contains("tkt-102 执行过程记录"));
        assert!(reflect_task.snapshot.directive.contains("user_preference"));

        // 2. Idempotent watermark: calling again does not double-dispatch
        assert!(
            rt.trigger_rejection_habit_reflection().is_none(),
            "already reflected rejections must not re-trigger"
        );

        // 3. Rejecting a meta-reflection proposal itself does not recurse
        let meta = rt.propose_memory_for_approval(
            MemoryTargetScope::UserPreference,
            Some(DEFAULT_GLOBAL_PROJECT_ID),
            Some(&reflect_tid),
            "用户对记忆 Agent 的筛选习惯：禁止提交单次过程流水账",
            "仅提交抽象的共有行为规则。",
        );
        assert!(rt.resolve_pending_memory(&meta.id, false));
        assert!(
            rt.trigger_rejection_habit_reflection().is_none(),
            "rejecting a meta-reflection proposal must not recurse"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_tier_memory_md_loads_1000_byte_head_and_progressive_toc() {
        let dir = std::env::temp_dir().join(format!("ha-mem-idx-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("memory")).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let head_desc = "# 项目核心事实\nDescription: HumanAgent 是分布式长程自主 Agent 运行时。\n";
        let filler = "核心架构原则：骨架 + 算子 + 配置，状态由唯一真源驱动。\n".repeat(16);
        let tail = "\n## 部署与多机互联\n详细部署步骤正文不应该在首屏全量注入（SECRET_TAIL_BODY_MARKER）。\n- [网络拓扑](memory/network.md)\n\n## 故障排查手册\n更多排障细节。\n";
        let full_doc = format!("{head_desc}{filler}{tail}");
        assert!(full_doc.len() > 1000);
        std::fs::write(rt.global_memory_index_path(), &full_doc).unwrap();

        let ctx = rt.build_memory_context_prompt(None);
        assert!(ctx.contains("Description: HumanAgent 是分布式长程自主 Agent 运行时。"));
        assert!(ctx.contains("## 目录索引"));
        assert!(ctx.contains("## 部署与多机互联"));
        assert!(ctx.contains("## 故障排查手册"));
        assert!(ctx.contains("[网络拓扑](memory/network.md)"));
        assert!(
            !ctx.contains("SECRET_TAIL_BODY_MARKER"),
            "remainder body beyond 1000 bytes must not be eagerly dumped into context"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ceo_project_dispatched_memory_routes_to_project_memory_without_truncation() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-scope-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("routecodex");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("routecodex", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) CEO task dispatches a ticket to `proj_id`; proposing GlobalMemory on that CEO task
        //    MUST be reclassified to ProjectMemory for `proj_id` and preserve >800-char content.
        let ceo_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "CEO 派发 RouteCodex 任务".into(),
                    directive: "处理 routecodex 架构修复".into(),
                    project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.into()),
                    initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
            CreateTrustLevel::Internal,
            )
            .unwrap();
        let _ = rt
            .create_structured_ticket(
                &proj_id,
                "discussion",
                "U2-A 封口收敛",
                "仅单层封口",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                Some(&ceo_task.snapshot.task_id),
            )
            .unwrap();

        let long_content = format!("{}END_MARKER_1200", "架构不变量说明。".repeat(120));
        assert!(long_content.chars().count() > 800);
        let entry = rt.propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            Some(DEFAULT_GLOBAL_PROJECT_ID),
            Some(&ceo_task.snapshot.task_id),
            "单帧投影两阶段单一封口不变量",
            &long_content,
        );
        assert_eq!(entry.scope, MemoryTargetScope::ProjectMemory);
        assert_eq!(entry.project_id.as_deref(), Some(proj_id.as_str()));
        assert!(
            entry.target_file.contains(&proj_id),
            "target_file should route to project memory, got: {}",
            entry.target_file
        );
        assert!(
            entry.content.ends_with("END_MARKER_1200"),
            "approval proposal content must not be truncated at 800 chars"
        );

        // 2) Truly cross-project proposal (no dispatched project & no unique project name) stays GlobalMemory.
        let global_entry = rt.propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            None,
            None,
            "通用代码审查原则",
            "任何项目都应遵守骨架 + 算子 + 配置与唯一真源。",
        );
        assert_eq!(global_entry.scope, MemoryTargetScope::GlobalMemory);
        assert_eq!(
            global_entry.project_id.as_deref(),
            Some(DEFAULT_GLOBAL_PROJECT_ID)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_independent_review_auto_rejects_reject_and_holds_approve_for_human() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-ind-review-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("routecodex");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("routecodex", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Auto-reject mode + REJECT verdict => automatically rejected & removed from pending queue
        let bad = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some(&proj_id),
            None,
            "单次测试日志流水账",
            "今天跑了 cargo test 通过了。",
        );
        let res_bad = rt
            .request_memory_independent_review(&bad.id, true)
            .unwrap()
            .expect("should spawn reviewer task");
        let bad_tid = res_bad["reviewerTaskId"].as_str().unwrap().to_string();
        let bad_snap = rt.get_task(&bad_tid).unwrap().snapshot;
        assert_eq!(bad_snap.subagent_role, Some(ha_types::SubagentRole::Reviewer));
        assert_eq!(bad_snap.project_id.as_deref(), Some(proj_id.as_str()));
        assert!(rt.complete_memory_independent_review(
            &bad_snap,
            "succeeded",
            "VERDICT: REJECT\n属于单次过程流水账，无长期复用价值。"
        ));
        assert!(
            rt.list_pending_memories()
                .iter()
                .all(|m| m.get("id").and_then(|v| v.as_str()) != Some(bad.id.as_str())),
            "auto_reject=true with REJECT verdict must auto-reject and remove from pending"
        );

        // 2) Auto-reject mode + APPROVE verdict => NEVER auto-approves; stays Pending with recommend_approve
        let good = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some(&proj_id),
            None,
            "唯一真源状态机规则",
            "状态迁移仅通过 Organ Journal 追加事件驱动。",
        );
        let res_good = rt
            .request_memory_independent_review(&good.id, true)
            .unwrap()
            .expect("should spawn reviewer task");
        let good_tid = res_good["reviewerTaskId"].as_str().unwrap().to_string();
        let good_snap = rt.get_task(&good_tid).unwrap().snapshot;
        assert!(rt.complete_memory_independent_review(
            &good_snap,
            "succeeded",
            "VERDICT: APPROVE\n与代码库架构一致，建议人工确认后入库。"
        ));
        let pending_good = rt
            .list_active_memories(Some(&proj_id))
            .into_iter()
            .find(|m| m.id == good.id)
            .expect("APPROVE verdict must stay pending for human confirmation");
        assert!(!pending_good.approved);
        assert_eq!(pending_good.status, MemoryApprovalStatus::Pending);
        let advice = pending_good.review_advice.expect("reviewAdvice should be recorded");
        assert_eq!(advice.status, "recommend_approve");
        assert_eq!(advice.verdict, "approve");
        assert!(!advice.auto_rejected);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scoped_core_memory_and_persona_isolation_handles_missing_md_files() {
        let dir = std::env::temp_dir().join(format!(
            "ha-scoped-mem-persona-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1. When NO MD files exist: silently return empty/None without creating placeholder files
        assert!(rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Ceo, None).is_empty());
        assert!(rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Explicit, Some("proj-a")).is_empty());
        assert!(rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a")).is_empty());
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Ceo).is_none());
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Explicit).is_none());
        assert!(!rt.soul_md_path().exists());
        assert!(!rt.user_md_path().exists());

        // 2. Write global memory.md, proj-a memory.md, SOUL.md, USER.md
        let _ = std::fs::create_dir_all(dir.join("memory").join("projects").join("proj-a"));
        let _ = std::fs::write(rt.global_memory_index_path(), "# CEO Core\nGLOBAL_CEO_FACT");
        let _ = std::fs::write(
            dir.join("memory").join("projects").join("proj-a").join("memory.md"),
            "# Proj A Core\nPROJ_A_ONLY_FACT",
        );
        let _ = std::fs::write(rt.soul_md_path(), "SOUL_PERSONALITY_RULE");
        let _ = std::fs::write(rt.user_md_path(), "USER_HABIT_PREF");

        // CEO loads ONLY global memory.md + SOUL/USER
        let ceo_mem = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Ceo, Some("proj-a"));
        assert!(ceo_mem.contains("GLOBAL_CEO_FACT"));
        assert!(!ceo_mem.contains("PROJ_A_ONLY_FACT"));
        let ceo_pu = rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Ceo).unwrap();
        assert!(ceo_pu.contains("SOUL_PERSONALITY_RULE"));
        assert!(ceo_pu.contains("USER_HABIT_PREF"));

        // Project Explicit loads ONLY project memory.md + SOUL/USER
        let exp_mem = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Explicit, Some("proj-a"));
        assert!(exp_mem.contains("PROJ_A_ONLY_FACT"));
        assert!(!exp_mem.contains("GLOBAL_CEO_FACT"));
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Explicit).is_some());

        // Project Implicit loads ONLY project memory.md, NEVER SOUL/USER
        let imp_mem = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a"));
        assert!(imp_mem.contains("PROJ_A_ONLY_FACT"));
        assert!(!imp_mem.contains("GLOBAL_CEO_FACT"));
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Implicit).is_none());

        // Child tasks can run under the same console identity without inheriting its memory.
        let holder = "proj-a:implicit".to_owned();
        let mut snap: ha_types::TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "child", "title": "Assigned question", "directive": "Investigate X",
            "projectId": "proj-a", "agentKey": holder, "ownerEpoch": 1,
            "status": "running", "createdAt": "2026-12-12T00:00:00Z", "updatedAt": "2026-12-12T00:00:00Z"
        })).unwrap();
        for role in [None, Some(ha_types::SubagentRole::Worker), Some(ha_types::SubagentRole::Reviewer)] {
            snap.subagent_role = role;
            let (messages, _) = rt.assemble_turn_context(
                &snap.task_id, &snap, &holder, ha_types::ConsoleAgentRole::Implicit,
            ).unwrap();
            assert!(messages.iter().any(|m| m.content.contains("Investigate X")));
            assert_eq!(messages.iter().any(|m| m.content.contains("PROJ_A_ONLY_FACT")), role.is_none());
        }

        // 3. Adding volatile pending memory must NOT mutate scoped core memory prefix
        let before = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a"));
        let _ = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("proj-a"),
            Some("t-volatile"),
            "Volatile stream note",
            "SHOULD_NOT_BREAK_CACHE_PREFIX",
        );
        let after = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a"));
        assert_eq!(before, after, "unapproved/stream memory must never mutate cached core memory prefix");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_agent_erp_skill_proposal_updates_skill_doc_on_approval_and_survives_builtin_refresh() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-erp-skill-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws-erp");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("ErpWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let mem_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);

        // 1) Simulate a closed root task that hit an ERP gate rejection during execution
        let mut root_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "修复导出超时".into(),
                    directive: "根因修复并交付".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        root_task.snapshot.stage = Some(ha_types::TaskStage::Closed);
        root_task.snapshot.output = "已根因修复导出超时并完成交付".into();
        let mut tool_err = BTreeMap::new();
        tool_err.insert("name".into(), Value::String("ticket.create".into()));
        tool_err.insert("ok".into(), Value::Bool(false));
        tool_err.insert(
            "output".into(),
            Value::String("[ERP 派发门禁拒绝] 禁止使用模糊类型 kind=\"task\"".into()),
        );
        rt.store
            .append(&rt.store.journal_path(&root_task.snapshot.task_id), "tool.result", tool_err)
            .unwrap();

        let mem_tid = rt
            .activate_memory_agent_for_closed_task(&root_task.snapshot, "succeeded")
            .expect("memory agent should activate on closed user root task");
        let mem_snap = rt.get_task(&mem_tid).unwrap().snapshot;
        assert!(
            mem_snap.directive.contains("ERP 流程摩擦与执行错误信号")
                && mem_snap.directive.contains("禁止使用模糊类型 kind=\"task\"")
                && mem_snap.directive.contains("scope=\"erp_skill\""),
            "memory agent directive must surface ERP friction signals and erp_skill instructions"
        );

        let mk_args = |v: Value| -> BTreeMap<String, Value> {
            v.as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default()
        };

        // 2) Missing or path-traversal targetSkill MUST fail explicitly
        for bad_target in ["", "../escape", "foo/bar"] {
            let bad = rt
                .handle_kernel_tool(
                    &mem_tid,
                    &mem_snap,
                    &mem_key,
                    &ha_types::ToolCall {
                        call_id: "mem-bad-skill".into(),
                        name: "memory.propose_approval".into(),
                        arguments: mk_args(json!({
                            "scope": "erp_skill",
                            "targetSkill": bad_target,
                            "title": "非法路径",
                            "content": "should reject",
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(!bad.ok, "invalid targetSkill `{bad_target}` MUST be rejected");
        }

        // 3) Valid `scope="erp_skill"` proposal lands in pending memory WITHOUT editing SKILL.md yet
        let skill_path = dir.join("skills").join("internal-collaboration-ticket").join("SKILL.md");
        let before_skill = std::fs::read_to_string(&skill_path).unwrap();
        let prop = rt
            .handle_kernel_tool(
                &mem_tid,
                &mem_snap,
                &mem_key,
                &ha_types::ToolCall {
                    call_id: "mem-erp-prop".into(),
                    name: "memory.propose_approval".into(),
                    arguments: mk_args(json!({
                        "scope": "erp_skill",
                        "projectId": proj_id,
                        "targetSkill": "internal-collaboration-ticket",
                        "title": "建单前先区分轻任务与工程单，禁用 kind=task",
                        "content": "### 适用角色与阶段\nCEO / Explicit 建单阶段。\n### 明确动作与可选路径\n简单问答填 simple/fast；开发排障先 bug.create 再填 debug/dev/work + bugIds。",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(prop.ok, "valid erp_skill proposal must succeed: {}", prop.output);
        let entry_id = serde_json::from_str::<Value>(&prop.output).unwrap()["entry"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            std::fs::read_to_string(&skill_path).unwrap(),
            before_skill,
            "SKILL.md MUST NOT be modified before explicit user approval"
        );

        // 4) User approves -> updates BOTH memory/erp-improvements.md AND skills/internal-collaboration-ticket/SKILL.md!
        assert!(rt.resolve_pending_memory(&entry_id, true));
        let updated_skill = std::fs::read_to_string(&skill_path).unwrap();
        assert!(
            updated_skill.contains(ha_config::APPROVED_SKILL_UPDATES_MARKER)
                && updated_skill.contains(&format!("<!-- mem:{entry_id} -->"))
                && updated_skill.contains("建单前先区分轻任务与工程单，禁用 kind=task"),
            "approved erp_skill MUST update target SKILL.md"
        );
        let stored = rt.list_stored_memories(None);
        let stored_items = stored["items"].as_array().unwrap();
        assert!(
            stored_items.iter().any(|it| it["id"].as_str() == Some(entry_id.as_str())
                && it["scope"].as_str() == Some("erp_skill")),
            "approved erp_skill must appear in stored memories under memory/erp-improvements.md"
        );

        // 5) Builtin skill refresh on daemon restart / OTA upgrade MUST preserve user-approved ERP updates!
        ha_config::install_builtin_skills(&dir);
        let after_refresh = std::fs::read_to_string(&skill_path).unwrap();
        assert!(
            after_refresh.contains(ha_config::APPROVED_SKILL_UPDATES_MARKER)
                && after_refresh.contains(&format!("<!-- mem:{entry_id} -->"))
                && after_refresh.contains("建单前先区分轻任务与工程单，禁用 kind=task"),
            "install_builtin_skills refresh MUST preserve approved ERP skill updates"
        );

        // 6) Removing/revoking the entry cleanly strips it from BOTH SKILL.md and memory/erp-improvements.md
        assert!(rt.resolve_pending_memory(&entry_id, false));
        let cleaned_skill = std::fs::read_to_string(&skill_path).unwrap();
        assert!(
            !cleaned_skill.contains(&format!("<!-- mem:{entry_id} -->")),
            "revoking erp_skill must cleanly remove its block from SKILL.md"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_audit_directive_omits_host_resource_telemetry_and_old_chat_and_explicit_never_reads_user_preferences_md() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-isolation-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(dir.join("memory")).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let ws = rt.create_workspace("mem-iso", &dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj_id);

        // 1. Writing memory/user-preferences.md alone must NEVER leak into Explicit/CEO persona prompt
        std::fs::write(
            dir.join("memory").join("user-preferences.md"),
            "<!-- mem:mem-test -->\n- [已审批] 用户对记忆 Agent 的筛选习惯：SECRET_SCREENING_RULE",
        )
        .unwrap();
        assert!(
            rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Explicit)
                .is_none(),
            "Explicit agent prompt must NOT fall back to user-preferences.md"
        );
        assert!(
            rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Ceo)
                .is_none(),
            "CEO agent prompt must NOT fall back to user-preferences.md"
        );

        // 2. Old user message before task creation must NOT be stuffed into Memory Audit directive
        rt.append_chat(
            "user",
            "OLD_PRE_TASK_RANT_DO_NOT_LEAK",
            Some(&explicit),
            None,
            &[],
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        let root_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Read-only Audit Task".into(),
                    directive: "audit repository cleanly".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        crate::KernelRuntime::commit_terminal_summary(
            &rt.store,
            &root_task,
            "succeeded",
            "completed readonly audit",
            "readonly audit check",
            &[],
        )
        .unwrap();
        let closed = ha_operators::task_ops::task_close_with_delivery_op(
            &rt.store,
            &root_task.task_id,
            &explicit,
            &[],
            "succeeded",
            Some("completed readonly audit"),
            Some(ha_types::DeliveryOutcome::InvestigatedOnly),
        )
        .unwrap();

        let mem_tid = rt
            .activate_memory_agent_for_closed_task(&closed, "succeeded")
            .expect("closed top-level task should schedule memory audit");
        let mem_task = rt.get_task(&mem_tid).unwrap().snapshot;
        assert!(mem_task.is_memory_background());
        assert!(
            !mem_task.directive.contains("host-resource-summary")
                && !mem_task.directive.contains("本机资源状态")
                && !mem_task.directive.contains("Agent RSS"),
            "memory audit directive must never inject host CPU/GPU/RAM telemetry: {}",
            mem_task.directive
        );
        assert!(
            !mem_task.directive.contains("OLD_PRE_TASK_RANT_DO_NOT_LEAK"),
            "memory audit directive must not pull old chat from before closed.created_at"
        );
        assert!(
            mem_task.directive.contains("investigated_only"),
            "readonly delivery outcome scope hint should guide memory audit"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_audit_daily_mode_skips_per_task_close_and_audits_all_projects_once_per_day() {
        let dir = std::env::temp_dir().join(format!(
            "ha-daily-mem-audit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_a = dir.join("proj-a");
        let ws_b = dir.join("proj-b");
        let _ = std::fs::create_dir_all(&ws_a);
        let _ = std::fs::create_dir_all(&ws_b);
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        assert_eq!(
            rt.memory_audit_trigger_mode(),
            ha_types::MemoryAuditTriggerMode::Daily
        );
        let reg_a = rt.create_workspace("ProjA", ws_a.to_str().unwrap());
        let reg_b = rt.create_workspace("ProjB", ws_b.to_str().unwrap());
        let proj_a = reg_a.projects[0].id.clone();
        let proj_b = reg_b.projects[0].id.clone();

        let explicit_a =
            ha_types::agent_key_for_project(&proj_a, ha_types::ConsoleAgentRole::Explicit);
        let top_a = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Daily audit sample task".into(),
                    directive: "deliver".into(),
                    project_id: Some(proj_a.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_a.clone()),
                    agent_key: Some(explicit_a.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let closed_a = ha_operators::task_ops::task_close_with_delivery_op(
            &rt.store,
            &top_a.task_id,
            &explicit_a,
            &[],
            "succeeded",
            Some("delivered"),
            Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        )
        .unwrap();
        rt.write_state()
            .tasks
            .insert(top_a.task_id.clone(), closed_a.clone());

        // In default Daily mode, schedule_post_close_background_hooks must NOT create a per-task audit.
        rt.schedule_post_close_background_hooks(closed_a, "succeeded".into());
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let per_task_marker = format!("[记忆审计:{}]", top_a.task_id);
        assert!(
            !rt.list_tasks(Some(&proj_a))
                .iter()
                .any(|t| t.snapshot.title.starts_with(&per_task_marker)),
            "daily mode must skip per-task memory audit on task close"
        );

        // Triggering daily audit creates one audit task per project (ProjA, ProjB, global).
        let first_run = rt.run_daily_memory_audit();
        assert_eq!(first_run.len(), 3, "expected daily audit tasks for ProjA, ProjB, and global");
        let day_key = chrono::Local::now().format("%Y-%m-%d").to_string();
        let daily_marker = format!("[每日记忆审计:{day_key}]");
        let audit_a = rt
            .list_tasks(Some(&proj_a))
            .into_iter()
            .find(|t| t.snapshot.title.starts_with(&daily_marker))
            .expect("ProjA daily audit task")
            .snapshot;
        assert!(audit_a.directive.contains("Daily audit sample task"));
        assert!(rt
            .list_tasks(Some(&proj_b))
            .iter()
            .any(|t| t.snapshot.title.starts_with(&daily_marker)));
        assert!(rt
            .list_tasks(Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID))
            .iter()
            .any(|t| t.snapshot.title.starts_with(&daily_marker)));

        // Re-running on the same day must be idempotent (0 duplicates).
        let second_run = rt.run_daily_memory_audit();
        assert!(
            second_run.is_empty(),
            "same-day daily audit must not spawn duplicate tasks: {second_run:?}"
        );

        // Switching to PerTask suppresses run_daily_memory_audit.
        rt.set_memory_audit_trigger_mode(ha_types::MemoryAuditTriggerMode::PerTask);
        assert!(rt.run_daily_memory_audit().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
