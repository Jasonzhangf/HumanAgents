//! Whitebox red-to-green tests for multi-session role policy and slash command planning.
//! Bug: BUG-2026-1221-MULTI-SESSION-AND-CEO-SUBSESSIONS
use std::sync::Arc;

use ha_operators::intake_op::{parse_session_slash_command, SessionSlashCommandKind};
use ha_operators::subjects::s6_intake_settlement::{
    plan_session_slash, SessionSlashContext, SessionSlashMutationKind, SessionSlashPlanRequest,
};
use ha_types::{
    lookup_chat_session_role_policy, lookup_chat_session_role_policy_by_key,
    ChatSessionDefaultEntryMode, ChatSessionRolePolicyMode, ChatSessionSlashNewAction,
    ChatSlashCommandKind, ConsoleAgentRole, DEFAULT_CEO_AGENT_KEY,
};

fn empty_ctx() -> SessionSlashContext<'static> {
    SessionSlashContext {
        chat_history: &[],
        all_tasks: &[],
        shared_main_tasks: &[],
        agent_is_busy: false,
    }
}

#[test]
fn chat_session_role_policy_table_covers_all_roles_and_matches_spec() {
    let ceo = lookup_chat_session_role_policy(ConsoleAgentRole::Ceo);
    assert_eq!(ceo.mode, ChatSessionRolePolicyMode::SingleMainWithSubs);
    assert_eq!(ceo.default_entry, ChatSessionDefaultEntryMode::AlwaysMain);
    assert_eq!(ceo.slash_new, ChatSessionSlashNewAction::ArchiveCurrent);
    assert!(ceo.allow_create_sub);
    assert!(!ceo.allow_create_new);
    assert!(!ceo.allow_archive_main);

    for role in [ConsoleAgentRole::Explicit, ConsoleAgentRole::TechMaster] {
        let p = lookup_chat_session_role_policy(role);
        assert_eq!(p.mode, ChatSessionRolePolicyMode::MultiSession);
        assert_eq!(p.default_entry, ChatSessionDefaultEntryMode::LastActiveOrMain);
        assert_eq!(p.slash_new, ChatSessionSlashNewAction::CreateNewSession);
        assert!(!p.allow_create_sub);
        assert!(p.allow_create_new);
        assert!(p.allow_archive_main);
    }

    for role in [
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
        ConsoleAgentRole::Auditor,
    ] {
        let p = lookup_chat_session_role_policy(role);
        assert_eq!(p.mode, ChatSessionRolePolicyMode::LegacySingle);
        assert_eq!(p.default_entry, ChatSessionDefaultEntryMode::AlwaysMain);
        assert_eq!(p.slash_new, ChatSessionSlashNewAction::ArchiveCurrent);
        assert!(!p.allow_create_sub);
        assert!(!p.allow_create_new);
    }

    assert_eq!(
        lookup_chat_session_role_policy_by_key(DEFAULT_CEO_AGENT_KEY).mode,
        ChatSessionRolePolicyMode::SingleMainWithSubs
    );
    assert_eq!(
        lookup_chat_session_role_policy_by_key("proj-a:explicit").mode,
        ChatSessionRolePolicyMode::MultiSession
    );
    assert_eq!(
        lookup_chat_session_role_policy_by_key("proj-a:tech_master").mode,
        ChatSessionRolePolicyMode::MultiSession
    );
}

#[test]
fn slash_side_parses_and_plans_ceo_sub_session_while_new_archives_ceo_and_creates_explicit() {
    let side = parse_session_slash_command("/side 架构拆解").expect("/side must parse");
    assert_eq!(side.kind, SessionSlashCommandKind::Side);
    assert_eq!(side.command, "side");
    assert_eq!(side.args, "架构拆解");

    let ctx = empty_ctx();

    // CEO /new -> ResetSession (archives/resets current session)
    let ceo_new = plan_session_slash(
        &ctx,
        SessionSlashPlanRequest {
            agent_key: DEFAULT_CEO_AGENT_KEY.into(),
            kind: ChatSlashCommandKind::New,
            args: "重置".into(),
            candidate_session_id: "sess-ceo-reset".into(),
        },
    )
    .expect("ceo /new");
    assert!(matches!(
        ceo_new.0.mutation,
        SessionSlashMutationKind::ResetSession { .. }
    ));

    // CEO /side -> CreateSession with is_sub_session = true
    let ceo_side = plan_session_slash(
        &ctx,
        SessionSlashPlanRequest {
            agent_key: DEFAULT_CEO_AGENT_KEY.into(),
            kind: ChatSlashCommandKind::Side,
            args: "专项子规划".into(),
            candidate_session_id: "sess-ceo-sub1".into(),
        },
    )
    .expect("ceo /side");
    assert!(matches!(
        ceo_side.0.mutation,
        SessionSlashMutationKind::CreateSession {
            is_sub_session: true,
            ..
        }
    ));

    // Explicit /new -> CreateSession with is_sub_session = false
    let exp_new = plan_session_slash(
        &ctx,
        SessionSlashPlanRequest {
            agent_key: "proj-a:explicit".into(),
            kind: ChatSlashCommandKind::New,
            args: "登录改造".into(),
            candidate_session_id: "sess-exp-new1".into(),
        },
    )
    .expect("explicit /new");
    assert!(matches!(
        exp_new.0.mutation,
        SessionSlashMutationKind::CreateSession {
            is_sub_session: false,
            ..
        }
    ));

    // TechMaster /new -> CreateSession with is_sub_session = false
    let tm_new = plan_session_slash(
        &ctx,
        SessionSlashPlanRequest {
            agent_key: "proj-a:tech_master".into(),
            kind: ChatSlashCommandKind::New,
            args: "性能调优".into(),
            candidate_session_id: "sess-tm-new1".into(),
        },
    )
    .expect("tech_master /new");
    assert!(matches!(
        tm_new.0.mutation,
        SessionSlashMutationKind::CreateSession {
            is_sub_session: false,
            ..
        }
    ));

    // Explicit /side -> rejected
    let exp_side = plan_session_slash(
        &ctx,
        SessionSlashPlanRequest {
            agent_key: "proj-a:explicit".into(),
            kind: ChatSlashCommandKind::Side,
            args: "x".into(),
            candidate_session_id: "sess-exp-side".into(),
        },
    );
    assert!(exp_side.is_err());
}

#[test]
fn s4_task_create_admission_isolates_control_plane_reuse_by_session_id() {
    use ha_operators::subjects::s4_execution::{
        s4_task_create_admission, TaskCreateAdmissionRequest,
    };
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{TaskCreateRoute, TaskCreateTrust, TaskSnapshot, TaskStage, TaskStatus};
    use pipeline_runtime::ontology::CompositeChip;
    use std::collections::HashMap;

    let mut tasks = HashMap::new();
    let main_task: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "task-main",
        "title": "Main session task",
        "directive": "old",
        "projectId": "proj-a",
        "agentKey": "proj-a:explicit",
        "currentOwner": "proj-a:explicit",
        "creatorId": "user",
        "status": TaskStatus::Running,
        "ownerEpoch": 0,
        "sessionId": "main",
        "createdAt": "2026-12-22T00:00:00Z",
        "updatedAt": "2026-12-22T00:00:00Z"
    }))
    .unwrap();
    let mut main_task = main_task;
    main_task.stage = Some(TaskStage::Executing);
    tasks.insert("task-main".into(), Arc::new(main_task));

    // Different session_id must NOT reuse task-main
    let req_other = TaskCreateAdmissionRequest {
        input: Box::new(TaskCreateInput {
            title: "Sub session task".into(),
            directive: "new".into(),
            project_id: Some("proj-a".into()),
            agent_key: Some("proj-a:explicit".into()),
            creator_id: Some("user".into()),
            session_id: Some("sess-b2".into()),
            ..Default::default()
        }),
        trust: TaskCreateTrust::Internal,
        auto_dispatch: true,
        pending_cross_ticket: false,
        fallback_task_id: "task-b2".into(),
        reviewer_parent_snapshot: None,
        bound_ticket: None,
    };
    let admitted_other = s4_task_create_admission()
        .run(&tasks, req_other)
        .expect("sub session chip must run")
        .expect("sub session admission must succeed");
    assert!(
        matches!(admitted_other.route, TaskCreateRoute::CreateNew),
        "different session_id must create a new task instead of reusing main session task"
    );

    // Matching session_id ("main") MUST reuse task-main
    let req_same = TaskCreateAdmissionRequest {
        input: Box::new(TaskCreateInput {
            title: "Main followup".into(),
            directive: "more".into(),
            project_id: Some("proj-a".into()),
            agent_key: Some("proj-a:explicit".into()),
            creator_id: Some("user".into()),
            session_id: Some("main".into()),
            ..Default::default()
        }),
        trust: TaskCreateTrust::Internal,
        auto_dispatch: true,
        pending_cross_ticket: false,
        fallback_task_id: "task-main-2".into(),
        reviewer_parent_snapshot: None,
        bound_ticket: None,
    };
    let admitted_same = s4_task_create_admission()
        .run(&tasks, req_same)
        .expect("same session chip must run")
        .expect("same session admission must succeed");
    assert!(
        matches!(admitted_same.route, TaskCreateRoute::ReuseExisting { .. }),
        "matching session_id must reuse the session's existing task"
    );
}
