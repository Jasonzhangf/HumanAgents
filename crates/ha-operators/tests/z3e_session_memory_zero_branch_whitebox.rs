use std::collections::{BTreeMap, HashMap};

use ha_operators::subjects::s11_session_live_projection::{
    advance_task_live_tool_step, build_parent_child_outcome_progress_note,
    is_mechanical_progress_note, s11_live_tool_step_plan, s11_subagent_milestone_plan,
    select_settled_prose_updates, LiveToolStepPlanContext, LiveToolStepPlanRequest,
    SubagentMilestonePlanContext, SubagentMilestonePlanRequest,
};
use ha_operators::subjects::s8_memory_approval_plan::{
    build_memory_proposal_entry_pure, clip_markdown_chars_pure, format_two_tier_memory_doc_pure,
    s8_memory_curation_activation_plan, s8_pending_memory_projection_plan,
    MemoryCurationActivationContext, MemoryCurationActivationPlan,
    MemoryCurationActivationRequest, PendingMemoryProjectionContext,
    PendingMemoryProjectionMode, PendingMemoryProjectionOutput, PendingMemoryProjectionRequest,
    DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
};
use ha_types::{
    DeliveryOutcome, LiveToolPhase, MilestoneKind, MemoryApprovalStatus, MemoryTargetScope,
    ParsedShellTool, SubagentRole, TaskLiveStats, TaskProseUpdate, TaskSnapshot, TaskStage,
    TaskStatus, ToolCall,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn source_has_circuit_pure_header(rel: &str) -> bool {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel);
    std::fs::read_to_string(path)
        .map(|s| s.lines().take(5).any(|l| l.trim() == "// @chip:circuit-pure"))
        .unwrap_or(false)
}

#[test]
fn z3e_target_files_declare_circuit_pure_headers() {
    assert!(source_has_circuit_pure_header(
        "crates/ha-operators/src/subjects/s11_session_live_projection.rs"
    ));
    assert!(source_has_circuit_pure_header(
        "crates/ha-operators/src/subjects/s8_memory_approval_plan.rs"
    ));
}

#[test]
fn live_tool_step_and_milestone_contracts_preserved() {
    let mut args = BTreeMap::new();
    args.insert("command".into(), json!("cd repo && ls && cargo test -p ha-operators"));
    args.insert("purpose".into(), json!("验证投影纯芯片单测"));
    let call = ToolCall {
        call_id: "c-1".into(),
        name: "exec_command".into(),
        arguments: args,
    };
    let sh = ParsedShellTool {
        tool: "cargo".into(),
        subcommand: Some("test".into()),
        flags: vec!["-p".into()],
        args: vec!["ha-operators".into()],
        display_name: "ls -> echo -> cat -> cargo test".into(),
        args_preview: Some("-p ha-operators".into()),
        display_command: "cargo test -p ha-operators".into(),
        chain: vec!["ls".into(), "echo".into(), "cat".into(), "cargo test".into()],
    };
    let ctx = LiveToolStepPlanContext {
        call: &call,
        parsed_shell: Some(&sh),
        semantic: None,
        output: Some("ok"),
        event_ts: "2026-12-18T00:01:00Z",
    };
    let out = s11_live_tool_step_plan()
        .run(
            &ctx,
            LiveToolStepPlanRequest {
                phase: LiveToolPhase::Ok,
                duration_ms: Some(420),
                step_label_max_chars: 120,
            },
        )
        .expect("live tool step chip");
    assert_eq!(out.step.tool, "cargo test");
    assert_eq!(out.step.intent, "验证投影纯芯片单测");
    assert_eq!(out.step.target.as_deref(), Some("-p ha-operators"));
    let mut stats = TaskLiveStats::default();
    advance_task_live_tool_step(&mut stats, out.step, 3, 120, &out.formatted_label);
    assert!(stats.current_tool.is_none());
    assert_eq!(stats.recent_tools.len(), 1);

    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "w-1",
        "title": "Audit projection flow",
        "directive": "Inspect liveStats",
        "ownerEpoch": 1,
        "status": TaskStatus::Succeeded,
        "deliveryOutcome": DeliveryOutcome::VerifiedDelivered,
        "progressNote": "子任务 w-1 已完成",
        "stage": TaskStage::Closed,
        "agentKey": "humanagent:implicit",
        "subagentRole": SubagentRole::Worker,
        "createdAt": "2026-12-18T00:00:00Z",
        "updatedAt": "2026-12-18T00:01:00Z"
    }))
    .expect("snapshot");
    let stats = TaskLiveStats::default();
    let ctx = SubagentMilestonePlanContext {
        snap: &snap,
        live_stats: &stats,
        stall_diagnosis: None,
        semantic_stage: "已完成",
    };
    let milestone = s11_subagent_milestone_plan()
        .run(
            &ctx,
            SubagentMilestonePlanRequest {
                has_live_reviewer: false,
                waiting_on_timer: false,
                summary_max_chars: 240,
            },
        )
        .expect("milestone chip");
    assert_eq!(milestone.kind, MilestoneKind::Completed);
    assert_eq!(milestone.headline, "已验收交付");
    assert!(is_mechanical_progress_note("完成工具：ls"));
    assert!(!is_mechanical_progress_note("已定位根因"));

    let updates = vec![TaskProseUpdate {
        seq: 2,
        ts: "2026-12-18T00:00:10Z".into(),
        text: "我先排查 liveStats 的写入点。".into(),
        turn_count: 1,
    }];
    assert_eq!(select_settled_prose_updates(&updates, None, 8).len(), 1);
    let note = build_parent_child_outcome_progress_note(
        "修复工具意图投影",
        "已完成",
        "已写入 currentTool 与 recentTools",
        Some("已交回 Lead"),
    );
    assert!(note.contains("修复工具意图投影"));
    assert!(note.contains("已交回 Lead"));
}

#[test]
fn memory_activation_and_projection_contracts_preserved() {
    let mut closed: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-101",
        "title": "重构核心调度回路并完善门禁测试验证",
        "directive": "do work",
        "ownerEpoch": 1,
        "status": TaskStatus::Succeeded,
        "createdAt": "2026-12-15T00:00:00Z",
        "updatedAt": "2026-12-15T00:00:00Z"
    }))
    .expect("task");
    closed.stage = Some(TaskStage::Closed);
    closed.creator_id = Some("user".into());
    closed.project_id = Some("proj-alpha".into());
    closed.output = "完成全部芯片化重构并通过门禁测试".into();

    let policy = ha_operators::subjects::s8_memory_approval_plan::MemoryApprovalPolicyTable {
        audit_title_max_chars: 6,
        inbox_summary_max_chars: 8,
        ..DEFAULT_MEMORY_APPROVAL_POLICY_TABLE
    };
    let existing = HashMap::new();
    let ctx = MemoryCurationActivationContext {
        policy: &policy,
        closed: &closed,
        outcome: "succeeded",
        existing_tasks: &existing,
        resolved_cwd: Some("/tmp/proj-alpha"),
        user_signals: &["user: 注意零猜测".into()],
        erp_friction_signals: &["- [工具拒收] bad arg".into()],
    };
    let busy = s8_memory_curation_activation_plan()
        .run(&ctx, MemoryCurationActivationRequest { memory_agent_busy: true })
        .expect("busy plan");
    let MemoryCurationActivationPlan::EnqueueOnly { inbox } = busy else {
        panic!("expected EnqueueOnly");
    };
    assert_eq!(inbox.title, "[记忆审计:task-101] 重构核心调度");
    assert_eq!(inbox.summary.chars().count(), 8);

    let m_proj = build_memory_proposal_entry_pure(
        "mem-p1".into(),
        MemoryTargetScope::ProjectMemory,
        "proj-a".into(),
        Some("task-1"),
        Some("user"),
        "项目规则",
        "只走单入口",
        None,
        "/tmp/memory/projects/proj-a.md".into(),
        "2026-12-15T00:00:00Z".into(),
    );
    let m_glob = build_memory_proposal_entry_pure(
        "mem-g1".into(),
        MemoryTargetScope::GlobalMemory,
        "global".into(),
        None,
        None,
        "全局规则",
        "零双写",
        None,
        "/tmp/memory/global-memory.md".into(),
        "2026-12-15T00:00:00Z".into(),
    );
    let mut approved = m_glob.clone();
    approved.id = "mem-g2".into();
    approved.approved = true;
    approved.status = MemoryApprovalStatus::Approved;
    let entries = vec![m_proj, m_glob, approved];
    let ctx = PendingMemoryProjectionContext { active_memories: &entries };
    let PendingMemoryProjectionOutput::Summary(sum) = s8_pending_memory_projection_plan()
        .run(
            &ctx,
            PendingMemoryProjectionRequest { mode: PendingMemoryProjectionMode::SummaryBadgeCounts },
        )
        .expect("summary")
    else {
        panic!("expected Summary");
    };
    assert_eq!(sum["total"], 2);
    assert_eq!(sum["globalTotal"], 1);
    assert_eq!(sum["byProject"]["proj-a"], 1);

    assert_eq!(clip_markdown_chars_pure("  abcdef  ", 3).as_deref(), Some("abc\n...(truncated)"));
    assert!(format_two_tier_memory_doc_pure("# A\nbody", "p.md", "记忆", 10, 5).is_some());
}
