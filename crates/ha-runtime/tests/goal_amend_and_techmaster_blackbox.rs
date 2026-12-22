use ha_config::{prompt_profile, resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{default_explicit_agent_for_project, ConsoleAgentRole, SubagentRole};
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        std::fs::create_dir_all(&base).expect("create extension tmp base");
        let path = base.join(format!("ha-goal-amend-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).expect("remove temp dir");
        }
    }
}

fn boot_runtime(root: &std::path::Path) -> Arc<KernelRuntime> {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

#[tokio::test]
async fn amend_task_goal_keeps_same_task_dedups_and_updates_patch_cursor() {
    let tmp = TempDirGuard::new("runtime");
    let rt = boot_runtime(&tmp.0);
    let ws = rt.create_workspace_with_machine("demo", tmp.0.to_str().expect("utf8 path"), None, None);
    let pid = &ws.projects[0].id;
    let exp = default_explicit_agent_for_project(pid);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "重构设置页".into(),
                directive: "先实现桌面端设置页".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                workspace_cwd: Some(tmp.0.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create root task");
    let tid = created.snapshot.task_id.clone();

    let amended1 = rt
        .amend_task_goal_with_delivery_id(
            &tid,
            "补充：还要兼容移动窄屏",
            vec![],
            Some("del-amend-001"),
        )
        .await
        .expect("first amend succeeds");
    assert_eq!(amended1.snapshot.task_id, tid);
    assert_eq!(amended1.snapshot.directive, "先实现桌面端设置页");
    assert_eq!(amended1.snapshot.active_goal_patch_seq, 1);
    assert_eq!(amended1.snapshot.goal_patches.len(), 1);

    // Idempotent replay with same delivery_event_id must not create patch #2.
    let replayed = rt
        .amend_task_goal_with_delivery_id(
            &tid,
            "补充：还要兼容移动窄屏",
            vec![],
            Some("del-amend-001"),
        )
        .await
        .expect("idempotent replay succeeds");
    assert_eq!(replayed.snapshot.active_goal_patch_seq, 1);
    assert_eq!(replayed.snapshot.goal_patches.len(), 1);

    // Second distinct supplement advances active_goal_patch_seq to 2 on the same task.
    let amended2 = rt
        .amend_task_goal_with_delivery_id(
            &tid,
            "补充：保持纯黑白灰配色",
            vec![],
            Some("del-amend-002"),
        )
        .await
        .expect("second amend succeeds");
    assert_eq!(amended2.snapshot.task_id, tid);
    assert_eq!(amended2.snapshot.directive, "先实现桌面端设置页");
    assert_eq!(amended2.snapshot.active_goal_patch_seq, 2);
    assert_eq!(amended2.snapshot.goal_patches.len(), 2);
    assert_eq!(rt.list_tasks(Some(pid)).len(), 1);
}

#[test]
fn tech_master_prompt_forbids_moral_or_non_technical_judgments() {
    for prompt in [
        prompt_profile(ConsoleAgentRole::TechMaster, None).prompt,
        prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::TechMaster)).prompt,
    ] {
        assert!(
            prompt.contains("technical boundaries") || prompt.contains("Technical Boundaries"),
            "TechMaster prompt must center on technical boundaries"
        );
        assert!(
            prompt.contains("moral") && prompt.contains("non-technical"),
            "TechMaster prompt must explicitly forbid moral and non-technical judgments"
        );
        assert!(
            prompt.contains("knife"),
            "TechMaster prompt must state tool neutrality (knife analogy)"
        );
    }
}

#[tokio::test]
async fn concurrent_amend_task_goal_allocates_distinct_patch_seqs() {
    let tmp = TempDirGuard::new("concurrent");
    let rt = boot_runtime(&tmp.0);
    let ws = rt.create_workspace_with_machine("demo", tmp.0.to_str().expect("utf8 path"), None, None);
    let pid = &ws.projects[0].id;
    let exp = default_explicit_agent_for_project(pid);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "并发目标补充测试".into(),
                directive: "初始目标".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                workspace_cwd: Some(tmp.0.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create root task");
    let tid = created.snapshot.task_id.clone();

    let (r1, r2) = tokio::join!(
        rt.amend_task_goal_with_delivery_id(&tid, "并发补充 A", vec![], Some("ev-conc-1")),
        rt.amend_task_goal_with_delivery_id(&tid, "并发补充 B", vec![], Some("ev-conc-2")),
    );
    assert!(r1.is_ok(), "first concurrent amend failed: {r1:?}");
    assert!(r2.is_ok(), "second concurrent amend failed: {r2:?}");

    let final_task = rt.get_task(&tid).expect("task exists after concurrent amends");
    assert_eq!(final_task.snapshot.goal_patches.len(), 2);
    let seqs: Vec<u64> = final_task
        .snapshot
        .goal_patches
        .iter()
        .map(|p| p.patch_seq)
        .collect();
    assert_eq!(seqs, vec![1, 2]);
    assert_eq!(final_task.snapshot.active_goal_patch_seq, 2);
    let texts: Vec<&str> = final_task
        .snapshot
        .goal_patches
        .iter()
        .map(|p| p.text.as_str())
        .collect();
    assert!(texts.contains(&"并发补充 A"));
    assert!(texts.contains(&"并发补充 B"));
}

#[tokio::test]
async fn tech_master_set_title_checkpoint_title_sync_and_busy_supplement_classify() {
    use ha_operators::subjects::s6_escalation_intake::s6_chat_intake_route;
    use ha_types::{
        agent_key_for_project, ChatIntakeContext, ChatIntakeDispatchKind, ChatIntakeRouteRequest,
        ConsoleAgentRole, ToolCall, PENDING_REQUIREMENT_TITLE,
    };
    use pipeline_runtime::ontology::CompositeChip;
    use serde_json::json;

    // 1. task.set_title contract must include TECH_MASTER role.
    let contract = ha_config::lookup_op_contract("task.set_title")
        .expect("task.set_title op contract must exist");
    assert!(
        contract.roles.contains(ha_config::RoleSurfaceMask::TECH_MASTER),
        "task.set_title must be exposed to RoleSurfaceMask::TECH_MASTER"
    );

    let tmp = TempDirGuard::new("tm-title-sync");
    let rt = boot_runtime(&tmp.0);
    let ws = rt.create_workspace_with_machine("demo", tmp.0.to_str().expect("utf8 path"), None, None);
    let pid = &ws.projects[0].id;
    let tm = agent_key_for_project(pid, ConsoleAgentRole::TechMaster);

    // 2. Non-rollback checkpoint title promotes placeholder task title during snapshot rebuild.
    let ckpt_task = rt
        .create_task(
            TaskCreateInput {
                title: PENDING_REQUIREMENT_TITLE.into(),
                directive: "为什么谷歌和DuckDuckGo不行？".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tm.clone()),
                agent_key: Some(tm.clone()),
                workspace_cwd: Some(tmp.0.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create placeholder tech_master task");
    let ckpt_tid = ckpt_task.snapshot.task_id.clone();
    rt.store
        .append(
            &rt.store.journal_path(&ckpt_tid),
            "checkpoint",
            [
                ("checkpointId".into(), json!("ckpt-test-1")),
                ("outcome".into(), json!("succeeded")),
                ("title".into(), json!("实测确认 DDG 10/10 明文 URL")),
                ("summary".into(), json!("DDG 三轮全部返回明文 URL")),
            ]
            .into_iter()
            .collect(),
        )
        .expect("append checkpoint");
    let rebuilt = rt
        .store
        .rebuild_task_snapshot(&ckpt_tid)
        .expect("rebuild snapshot");
    assert_eq!(
        rebuilt.title, "实测确认 DDG 10/10 明文 URL",
        "non-rollback checkpoint title must promote placeholder title"
    );

    // 3. TechMaster calling task.set_title directly succeeds and updates persisted title.
    let set_title_task = rt
        .create_task(
            TaskCreateInput {
                title: PENDING_REQUIREMENT_TITLE.into(),
                directive: "直接验证浏览器后台模式".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tm.clone()),
                agent_key: Some(tm.clone()),
                workspace_cwd: Some(tmp.0.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create second placeholder tech_master task");
    let st_tid = set_title_task.snapshot.task_id.clone();
    let call = ToolCall {
        call_id: "c-tm-title".into(),
        name: "task.set_title".into(),
        arguments: [("title".into(), json!("验证浏览器后台模式搜索"))]
            .into_iter()
            .collect(),
    };
    let res = rt
        .handle_kernel_tool(&st_tid, &set_title_task.snapshot, &tm, &call, &[])
        .await
        .expect("task.set_title handled");
    assert!(res.ok, "tech_master task.set_title must succeed: {}", res.output);
    assert_eq!(
        rt.store.rebuild_task_snapshot(&st_tid).expect("rebuilt").title,
        "验证浏览器后台模式搜索"
    );

    // 4. Busy tech_master task routes deterministically without auxiliary LLM classification,
    //    while explicit mode="steer" routes straight to SteerTask.
    let mut running_tm = set_title_task.snapshot.clone();
    running_tm.status = ha_types::TaskStatus::Running;
    for mode in [None, Some("classify".to_string())] {
        let admitted = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    agent_live_tasks: vec![running_tm.clone()],
                    mode,
                    target_task_id: Some(st_tid.clone()),
                    target_task: Some(running_tm.clone()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "它有一个后台模式，直接用不可以吗？",
                    raw_agent_key: Some(&tm),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("route busy tech_master submit");
        assert!(matches!(
            admitted.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch { .. }
        ));
    }
    let explicit_steer = s6_chat_intake_route()
        .run(
            &ChatIntakeContext {
                agent_live_tasks: vec![running_tm.clone()],
                mode: Some("steer".to_string()),
                target_task_id: Some(st_tid.clone()),
                target_task: Some(running_tm),
                target_task_belongs_to_agent_project: true,
                ..Default::default()
            },
            ChatIntakeRouteRequest {
                text: "紧急停止当前路径",
                raw_agent_key: Some(&tm),
                provider_id: None,
                delivery_event_id: None,
            },
        )
        .expect("route explicit steer");
    assert_eq!(
        explicit_steer.dispatch,
        ChatIntakeDispatchKind::SteerTask { task_id: st_tid }
    );
}
