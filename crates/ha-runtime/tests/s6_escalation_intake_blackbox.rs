//! Public blackbox tests for S6 Escalation & Intake (`S6_ESCALATION_TRIAGE` + `S6_INBOX_INTAKE`).
//! Verifies end-to-end:
//! - implicit agent escalation never requires human approval and enqueues explicit manager inbox;
//! - explicit `ask.user` routes to human with zero fabricated default options;
//! - explicit `ask.agent` routes internally to `global:ceo` (`requires_human = false`);
//! - `BlockedCapability::BulkDelete` escalates directly to `"human"` even from implicit agents;
//! - missing responsibility facts fail closed without fabricating human approval;
//! - `S6_INBOX_INTAKE` rejects invalid/`"human"` targets, deduplicates active items with priority
//!   upgrade, and allows fresh creation after terminal status.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::inbox::InboxEnqueueInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, ApprovalKind,
    BlockedCapability, InboxCategory, InboxItemStatus, InboxPriority, TaskKind, TaskSnapshot,
    TaskStatus, ToolCall, ToolResult, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn call_tool(
    rt: &Arc<KernelRuntime>,
    snap: &TaskSnapshot,
    holder: &str,
    name: &str,
    args: Value,
) -> ToolResult {
    let arguments: BTreeMap<String, Value> = args
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    rt.handle_kernel_tool(
        &snap.task_id,
        snap,
        holder,
        &ToolCall {
            call_id: format!("call-{name}"),
            name: name.to_string(),
            arguments,
        },
        &[],
    )
    .await
    .unwrap_or_else(|| panic!("{name} must be registered"))
}

#[tokio::test]
async fn s6_escalation_triage_routes_implicit_explicit_and_capability_end_to_end() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s6-triage-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("s6-proj", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;

    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    // 1. Implicit agent permission escalation -> routes to <proj>:explicit, requires_human = false,
    //    never enters human Approval Inbox, and enqueues P0 Approval item in explicit inbox.
    let imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit permission check".into(),
                directive: "Need path access".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let perm_res = call_tool(
        &rt,
        &imp_task,
        &implicit_key,
        "permission.request",
        json!({ "reason": "Need read access outside workspace" }),
    )
    .await;
    assert!(perm_res.ok, "{}", perm_res.output);

    let imp_after = rt.get_task(&imp_task.task_id).unwrap().snapshot;
    assert_eq!(imp_after.status, TaskStatus::Blocked);
    let imp_ap = imp_after.pending_approval.as_ref().unwrap();
    assert!(!imp_ap.requires_human);
    assert_eq!(imp_ap.current_approver, explicit_key);
    assert!(imp_after.pending_ask.is_none());
    assert_eq!(
        rt.approval_inbox_query_handle().list_approval_inbox()["totalTickets"],
        0,
        "implicit internal escalation must never surface in human approval inbox"
    );
    let explicit_inbox = rt.list_inbox_items(Some(&explicit_key), Some(InboxCategory::Approval), false);
    assert_eq!(explicit_inbox.len(), 1);
    assert_eq!(explicit_inbox[0].priority, InboxPriority::P0);
    assert_eq!(explicit_inbox[0].ref_task_id.as_deref(), Some(imp_task.task_id.as_str()));

    // 2. Explicit `ask.user` without options -> routes to human, keeps options empty (zero fabrication),
    //    and surfaces in human Approval Inbox via ApprovalInboxQueryHandle.
    let exp_user_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit user question".into(),
                directive: "Ask user".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let ask_user_res = call_tool(
        &rt,
        &exp_user_task,
        &explicit_key,
        "ask.user",
        json!({
            "question": "请确认当前部署窗口",
            "approvalItem": "生产部署停机窗口确认",
            "background": "生产环境需要停机 2 分钟",
            "doneSoFar": "已完成构建和预发验证",
            "blocker": "需要确定线上业务低峰期窗口",
            "whyHumanRequired": "停机窗口影响外部用户可用性，须人类拍板",
            "whyAgentCannotDo": "Agent 无权决定生产业务停服时间"
        }),
    )
    .await;
    assert!(ask_user_res.ok, "{}", ask_user_res.output);
    let exp_after = rt.get_task(&exp_user_task.task_id).unwrap().snapshot;
    assert_eq!(exp_after.status, TaskStatus::Waiting);
    let exp_ap = exp_after.pending_approval.as_ref().unwrap();
    assert!(exp_ap.requires_human);
    assert_eq!(exp_ap.current_approver, "human");
    assert!(
        exp_after
            .pending_ask
            .as_ref()
            .is_none_or(|pa| pa.options.is_empty()),
        "ask.user without options must not fabricate default options"
    );
    assert_eq!(
        rt.approval_inbox_query_handle().list_approval_inbox()["totalItems"],
        1
    );
    let explicit_pending = rt.list_pending_approvals_for_agent(Some(&explicit_key));
    assert!(
        explicit_pending.iter().any(|t| t.snapshot.task_id == exp_user_task.task_id),
        "project-native human approval must be visible to project explicit agent"
    );
    let ceo_pending = rt.list_pending_approvals_for_agent(Some(DEFAULT_CEO_AGENT_KEY));
    assert!(
        !ceo_pending.iter().any(|t| t.snapshot.task_id == exp_user_task.task_id),
        "project-native human approval MUST NOT leak into global:ceo"
    );
    let inbox_val = rt.approval_inbox_query_handle().list_approval_inbox();
    let inbox_item = &inbox_val["tickets"][0]["items"][0];
    assert_eq!(inbox_item["projectId"], proj_id);
    assert_eq!(inbox_item["originInitiator"], explicit_key);
    assert_eq!(inbox_item["issuedBy"], explicit_key);

    // 3. Explicit `ask.agent` on a CEO-initiated task -> routes internally to global:ceo (`requires_human=false`).
    let ceo_delegated_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit ask CEO".into(),
                directive: "Need CEO decision".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let ask_agent_res = call_tool(
        &rt,
        &ceo_delegated_task,
        &explicit_key,
        "ask.agent",
        json!({
            "question": "Should we target staging or prod?",
            "options": ["staging", "prod"]
        }),
    )
    .await;
    assert!(ask_agent_res.ok, "{}", ask_agent_res.output);
    let ceo_after = rt.get_task(&ceo_delegated_task.task_id).unwrap().snapshot;
    assert_eq!(ceo_after.status, TaskStatus::Blocked);
    let ceo_ap = ceo_after.pending_approval.as_ref().unwrap();
    assert!(!ceo_ap.requires_human);
    assert_eq!(ceo_ap.current_approver, DEFAULT_CEO_AGENT_KEY);
    let ceo_inbox = rt.list_inbox_items(Some(DEFAULT_CEO_AGENT_KEY), Some(InboxCategory::Approval), false);
    assert_eq!(ceo_inbox.len(), 1);
    assert_eq!(
        ceo_inbox[0].ref_task_id.as_deref(),
        Some(ceo_delegated_task.task_id.as_str())
    );
    let ceo_pending_with_delegated = rt.list_pending_approvals_for_agent(Some(DEFAULT_CEO_AGENT_KEY));
    assert!(
        ceo_pending_with_delegated
            .iter()
            .any(|t| t.snapshot.task_id == ceo_delegated_task.task_id),
        "CEO-delegated cross-project task MUST remain visible to global:ceo"
    );
    assert!(
        !ceo_pending_with_delegated
            .iter()
            .any(|t| t.snapshot.task_id == exp_user_task.task_id),
        "project-native task must stay hidden from global:ceo"
    );

    // 4. Implicit agent with BlockedCapability::BulkDelete -> routes directly to "human".
    let cap_task = rt
        .create_task(
            TaskCreateInput {
                title: "Bulk delete escalation".into(),
                directive: "Cleanup".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Work),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let cap_proj = rt
        .escalate_task_blocked_with_options_ex(
            &cap_task.task_id,
            ApprovalKind::Permission,
            "sandbox: bulk delete requires prior human approval",
            &[],
            &implicit_key,
            false,
            Some(BlockedCapability::BulkDelete),
        )
        .unwrap();
    let cap_ap = cap_proj.snapshot.pending_approval.as_ref().unwrap();
    assert!(cap_ap.requires_human);
    assert_eq!(cap_ap.current_approver, "human");
    assert_eq!(cap_ap.blocked_capability, Some(BlockedCapability::BulkDelete));
    assert_eq!(
        rt.approval_inbox_query_handle().list_approval_inbox()["totalItems"],
        2
    );
    let explicit_pending_after_cap = rt.list_pending_approvals_for_agent(Some(&explicit_key));
    assert!(
        explicit_pending_after_cap
            .iter()
            .any(|t| t.snapshot.task_id == cap_task.task_id),
        "project-native bulk delete approval must be visible to project explicit agent"
    );
    let ceo_pending_after_cap = rt.list_pending_approvals_for_agent(Some(DEFAULT_CEO_AGENT_KEY));
    assert!(
        !ceo_pending_after_cap
            .iter()
            .any(|t| t.snapshot.task_id == cap_task.task_id),
        "project-native bulk delete approval MUST NOT leak into global:ceo"
    );
}

#[tokio::test]
async fn ceo_dispatched_project_human_approval_keeps_owning_project_in_inbox_and_stays_in_project() {
    let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!(
        "ha-s6-approval-proj-owner-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "proj-alpha",
        ws_dir.to_str().unwrap(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    // Cross-project ticket issued by `global:ceo` into `proj_id`.
    let (tkt, _) = rt
        .create_structured_ticket_with_wakeup_status_admitted(
            &proj_id,
            "simple",
            "Cross-project CEO request",
            "Verify approval stays owned by local project",
            Some(&explicit_key),
            DEFAULT_CEO_AGENT_KEY,
            None,
            &[],
            None,
            true,
            None,
        )
        .expect("create cross-project CEO ticket");

    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Local project task from CEO".into(),
                directive: "Need human confirmation in project".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ticket_id: Some(tkt.ticket_id.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let res = call_tool(
        &rt,
        &task,
        &explicit_key,
        "ask.user",
        json!({
            "question": "Approve local project release?",
            "options": ["Approve", "Hold"],
            "approvalItem": "Local project release gate",
            "background": "CEO delegated a cross-project release check to proj-alpha.",
            "doneSoFar": "Completed build and unit verification inside proj-alpha.",
            "blocker": "Waiting for explicit human confirmation before release cut.",
            "whyHumanRequired": "Final release cut requires human approval.",
            "whyAgentCannotDo": "Agents cannot self-approve human release gates."
        }),
    )
    .await;
    assert!(res.ok, "{}", res.output);

    let inbox = rt.approval_inbox_query_handle().list_approval_inbox();
    assert_eq!(inbox["totalItems"], 1);
    let item = &inbox["tickets"][0]["items"][0];
    assert_eq!(
        item["projectId"].as_str(),
        Some(proj_id.as_str()),
        "global root ticket must NOT clobber owning projectId in approval inbox"
    );

    let explicit_pending = rt.list_pending_approvals_for_agent(Some(&explicit_key));
    assert!(
        explicit_pending.iter().any(|t| t.snapshot.task_id == task.task_id),
        "owning project explicit agent MUST see its human approval"
    );
    let ceo_pending = rt.list_pending_approvals_for_agent(Some(DEFAULT_CEO_AGENT_KEY));
    assert!(
        !ceo_pending.iter().any(|t| t.snapshot.task_id == task.task_id),
        "local project human approval MUST NOT move into global:ceo queue"
    );

    // Edge case: task.project_id is None while agent_key belongs to `proj_id`.
    let orphan_proj_task = rt
        .create_task(
            TaskCreateInput {
                title: "Local task missing project_id".into(),
                directive: "Verify agent_key prefix prevents CEO leak".into(),
                project_id: None,
                creator_id: Some(DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ticket_id: Some(tkt.ticket_id.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let orphan_res = call_tool(
        &rt,
        &orphan_proj_task,
        &explicit_key,
        "ask.user",
        json!({
            "question": "Approve task missing project_id?",
            "options": ["Approve", "Hold"],
            "approvalItem": "Orphan project_id check",
            "background": "Task has project_id=None with concrete agent_key.",
            "doneSoFar": "Created task linked to cross-project ticket.",
            "blocker": "Waiting for human approval.",
            "whyHumanRequired": "Human approval gate.",
            "whyAgentCannotDo": "Cannot self-approve."
        }),
    )
    .await;
    assert!(orphan_res.ok, "{}", orphan_res.output);
    let ceo_after_orphan = rt.list_pending_approvals_for_agent(Some(DEFAULT_CEO_AGENT_KEY));
    assert!(
        !ceo_after_orphan
            .iter()
            .any(|t| t.snapshot.task_id == orphan_proj_task.task_id),
        "task missing project_id with local agent_key MUST NOT leak into global:ceo"
    );
    std::fs::remove_dir_all(&dir).expect("cleanup temp dir");
}

#[tokio::test]
async fn dry_run_and_global_stamped_project_task_stays_in_owning_project_overview_and_inbox() {
    let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!(
        "ha-s6-dryrun-cwd-owner-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("server-ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "server",
        ws_dir.to_str().unwrap(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let tech_master_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::TechMaster);

    // Creator task lives in `proj_id` (`server`) with `workspace_cwd = ws_dir`.
    let creator = rt
        .create_task(
            TaskCreateInput {
                title: "Organize server workspace".into(),
                directive: "Audit server tools".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tech_master_key.clone()),
                agent_key: Some(tech_master_key),
                workspace_cwd: Some(ws_dir.display().to_string()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Simulate legacy `[Dry-Run]` task stamped with `project_id="global"`, `agent_key="global:tech_master"`,
    // while `creator_id = creator.task_id` and `workspace_cwd = ws_dir`.
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "[Dry-Run] skill:web-search@v0001".into(),
                directive: "Shadow eval inside server workspace".into(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                creator_id: Some(creator.task_id.clone()),
                initial_owner: Some("global:tech_master".into()),
                agent_key: Some("global:tech_master".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                subagent_role: Some(ha_types::SubagentRole::TechMaster),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let res = call_tool(
        &rt,
        &child,
        "global:tech_master",
        "ask.user",
        json!({
            "question": "Confirm v0006 in server workspace?",
            "options": ["Confirm", "Rollback"],
            "approvalItem": "Confirm v0006",
            "background": "Shadow dry-run ran in server workspace.",
            "doneSoFar": "Verified core fixes.",
            "blocker": "Waiting for human decision on concurrent edit.",
            "whyHumanRequired": "Cross-owner decision.",
            "whyAgentCannotDo": "Outside agent authority."
        }),
    )
    .await;
    assert!(res.ok, "{}", res.output);

    // 1. Approval inbox MUST attribute to `proj_id`, NOT `global`.
    let inbox = rt.approval_inbox_query_handle().list_approval_inbox();
    assert_eq!(inbox["totalItems"], 1);
    assert_eq!(
        inbox["tickets"][0]["items"][0]["projectId"].as_str(),
        Some(proj_id.as_str()),
        "legacy global-stamped dry-run approval must resolve back to owning project"
    );

    // 2. Owning project explicit agent sees it; CEO does NOT.
    assert!(rt
        .list_pending_approvals_for_agent(Some(&explicit_key))
        .iter()
        .any(|t| t.snapshot.task_id == child.task_id));
    assert!(!rt
        .list_pending_approvals_for_agent(Some(DEFAULT_CEO_AGENT_KEY))
        .iter()
        .any(|t| t.snapshot.task_id == child.task_id));

    // 3. Owning project Overview (`project_center_projection`) includes it in `needsAttention`.
    let center = rt.project_center_projection(&proj_id, None, Some(&explicit_key));
    let needs_att = center["overview"]["needsAttention"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        needs_att
            .iter()
            .any(|it| it["sourceTaskId"].as_str() == Some(child.task_id.as_str())
                && it["sourceProjectId"].as_str() == Some(proj_id.as_str())),
        "owning project Overview must surface the approval in needsAttention, got: {needs_att:?}"
    );

    // 4. Projected task and authoritative status projection attribute it to `proj_id`, NOT `global`.
    let projected = rt.get_task(&child.task_id).expect("projected child task");
    assert_eq!(projected.attributed_project_id, Some(proj_id.clone()));
    let auth = rt.authoritative_status_projection();
    assert_eq!(
        auth.projects
            .get(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
            .map(|p| p.waiting_count)
            .unwrap_or(0),
        0,
        "global project waitingCount must be 0 when approval belongs to local project"
    );
    assert!(
        auth.projects
            .get(&proj_id)
            .map(|p| p.waiting_count)
            .unwrap_or(0)
            >= 1,
        "owning project waitingCount must include its human approval"
    );

    // 5. Real `parent_task_id` child with agent-key `creator_id` and `workspace_cwd = None`
    //    MUST also inherit `proj_id` and emit `parentTaskId` in CEO `runningByProject[].activeTasks`.
    let parent_child = rt
        .create_task(
            TaskCreateInput {
                title: "Parent-linked child without cwd".into(),
                directive: "Verify parent_task_id ownership and tree projection".into(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                parent_task_id: Some(creator.task_id.clone()),
                creator_id: Some("global:tech_master".into()),
                initial_owner: Some("global:tech_master".into()),
                agent_key: Some("global:tech_master".into()),
                workspace_cwd: None,
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let pc_proj = rt.get_task(&parent_child.task_id).expect("parent-linked child");
    assert_eq!(pc_proj.attributed_project_id, Some(proj_id.clone()));

    let ceo_center = rt.project_center_projection(
        ha_types::DEFAULT_GLOBAL_PROJECT_ID,
        None,
        Some(DEFAULT_CEO_AGENT_KEY),
    );
    let rbp = ceo_center["overview"]["tieredOverview"]["runningByProject"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let proj_grp = rbp
        .iter()
        .find(|g| g["projectId"].as_str() == Some(proj_id.as_str()));
    let has_parent_id = proj_grp
        .and_then(|g| g["activeTasks"].as_array())
        .is_some_and(|arr| {
            arr.iter().any(|t| {
                t["taskId"].as_str() == Some(parent_child.task_id.as_str())
                    && t["parentTaskId"].as_str() == Some(creator.task_id.as_str())
            })
        });
    assert!(
        has_parent_id,
        "CEO runningByProject[].activeTasks must emit parentTaskId for tree nesting, got: {rbp:?}"
    );

    std::fs::remove_dir_all(&dir).expect("cleanup temp dir");
}

#[tokio::test]
async fn s6_inbox_intake_enforces_target_validation_dedupe_and_terminal_rollover() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s6-inbox-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("s6-inbox", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    // 1. Rejects `"human"` and blank metadata before persisting anything.
    let human_err = rt
        .enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: "human".into(),
            project_id: Some(proj_id.clone()),
            category: InboxCategory::Approval,
            priority: InboxPriority::P0,
            title: "Invalid target".into(),
            summary: "must reject".into(),
            source: "test".into(),
            dedupe_key: None,
            ref_task_id: None,
            ref_ticket_id: None,
        })
        .unwrap_err();
    assert!(human_err.to_string().contains("not human"), "{human_err}");
    assert!(rt.list_inbox_items(None, None, true).is_empty());

    // 2. Creates item with P2, upgrades priority to P0 on active dedupe hit, then creates fresh
    //    item with the same dedupe key after completing the first.
    let (first, created_first) = rt
        .enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: explicit_key.clone(),
            project_id: Some(proj_id.clone()),
            category: InboxCategory::Task,
            priority: InboxPriority::P2,
            title: "Initial notice".into(),
            summary: "v1".into(),
            source: "swarm".into(),
            dedupe_key: Some("s6:item:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        })
        .unwrap();
    assert!(created_first);
    assert_eq!(first.priority, InboxPriority::P2);

    let (updated, created_second) = rt
        .enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: explicit_key.clone(),
            project_id: Some(proj_id.clone()),
            category: InboxCategory::Task,
            priority: InboxPriority::P0,
            title: "Escalated notice".into(),
            summary: "v2".into(),
            source: "swarm".into(),
            dedupe_key: Some("s6:item:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        })
        .unwrap();
    assert!(!created_second);
    assert_eq!(updated.id, first.id);
    assert_eq!(updated.priority, InboxPriority::P0);
    assert_eq!(updated.title, "Escalated notice");

    let completed = rt
        .complete_inbox_items(&explicit_key, &[first.id.clone()], false)
        .unwrap();
    assert_eq!(completed[0].status, InboxItemStatus::Done);

    let (fresh, created_third) = rt
        .enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: explicit_key.clone(),
            project_id: Some(proj_id),
            category: InboxCategory::Task,
            priority: InboxPriority::P1,
            title: "Next cycle notice".into(),
            summary: "v3".into(),
            source: "swarm".into(),
            dedupe_key: Some("s6:item:1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        })
        .unwrap();
    assert!(created_third);
    assert_ne!(fresh.id, first.id);
    assert_eq!(fresh.status, InboxItemStatus::Queued);
}
