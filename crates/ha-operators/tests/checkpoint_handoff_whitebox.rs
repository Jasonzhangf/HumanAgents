use ha_operators::checkpoint_op::{
    derive_checkpoint_detail, enrich_checkpoint_from_spine_and_journal, prepare_checkpoint,
    CommitCheckpointInput,
};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, TurnContextPrefixContext, TurnContextPrefixRequest,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_types::{
    CheckpointData, CheckpointKind, CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord,
    JournalEntry, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::BTreeMap;

fn make_snap(task_id: &str, directive: &str) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": task_id,
        "title": "方向控件融入内容四边",
        "directive": directive,
        "agentKey": "proj-nm:explicit",
        "sessionId": "main",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-29T14:00:00Z",
        "updatedAt": "2026-12-29T14:16:03Z"
    }))
    .expect("construct TaskSnapshot")
}

#[test]
fn terminal_checkpoint_prioritizes_delivery_summary_over_stale_in_progress_facts_and_orders_sections() {
    let stale_parent = CheckpointData {
        checkpoint_id: "ckpt-inprog".into(),
        journal_from_seq: Some(1),
        journal_to_seq: Some(20),
        lookup_history: vec!["[seq=10->11] read_file docs/old.md".into()],
        compressed: Some(CompressedCheckpoint {
            summary: "排查中".into(),
            purpose: None,
            process: None,
            result: None,
            key_facts: vec!["执行中，尚无源码或真实界面交付结论。".into()],
            artifacts: vec![],
            file_changes: vec![FileChangeRecord {
                path: "docs/proto.html".into(),
                added: 120,
                removed: 0,
                diff: Some("+<div>edge-nav</div>".into()),
                byte_evidence: None,
            }],
        }),
        ..Default::default()
    };
    let mut snap = make_snap("task-term", "制作方向控件交互原型");
    snap.active_checkpoint_id = Some("ckpt-inprog".into());
    snap.checkpoints = vec![stale_parent];

    let mut prepared = prepare_checkpoint(CommitCheckpointInput {
        outcome: "succeeded".into(),
        summary: "已交付新版四边方向控件交互原型".into(),
        turn_count: 2,
        compressed: Some(CompressedCheckpoint {
            summary: "已交付新版四边方向控件交互原型".into(),
            purpose: Some("方向控件融入内容四边".into()),
            process: Some("task.close".into()),
            result: Some("已交付 /Volumes/extension/tmp/novelmobile/interface-prototype-edge-nav-20261229/index.html，包含完整四边手势交互。".into()),
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            file_changes: Vec::new(),
        }),
        recovery_state: None,
    });
    enrich_checkpoint_from_spine_and_journal(
        &mut prepared,
        &snap,
        &[],
        CheckpointKind::TurnTerminal,
        None,
    );

    let data = prepared.data();
    let comp = data.compressed.as_ref().expect("compressed");
    let first_fact = comp.key_facts.first().expect("leading key fact");
    assert!(
        first_fact.contains("interface-prototype-edge-nav-20261229/index.html")
            || first_fact.contains("已交付新版四边方向控件交互原型"),
        "terminal key_facts[0] must be delivery summary, got: {:?}",
        comp.key_facts
    );

    let detail = derive_checkpoint_detail(
        &data.summary,
        data.compressed.as_ref(),
        &data.lookup_history,
        &data.checkpoint_id,
        data.journal_from_seq,
        data.journal_to_seq,
    );
    let pos_summary = detail.find("### 事实核定总结").expect("summary section");
    let pos_artifacts = detail.find("### 重要成果与产物").expect("artifacts section");
    let pos_lookups = detail.find("### 文件与代码查询历史").expect("lookup section");
    let pos_facts = detail.find("### 已核验事实与实测证据").expect("facts section");
    assert!(
        pos_summary < pos_artifacts && pos_artifacts < pos_lookups && pos_lookups < pos_facts,
        "expected summary -> artifacts/files -> lookup_history -> facts order, got summary={pos_summary} artifacts={pos_artifacts} lookups={pos_lookups} facts={pos_facts}\n{detail}"
    );
}

#[test]
fn reused_closed_main_session_renders_recent_delivery_handoff_without_truncating_files() {
    let long_report = "交付说明。".repeat(260); // > 1300 chars, exceeds 1024-char HISTORY.detail_chars
    let terminal_ckpt = CheckpointData {
        checkpoint_id: "ckpt-term-1".into(),
        title: "方向控件融入内容四边".into(),
        outcome: "succeeded".into(),
        summary: "已交付四边方向控件交互原型".into(),
        detail: long_report.clone(),
        created_at: "2026-12-29T14:16:03Z".into(),
        journal_from_seq: Some(1),
        journal_to_seq: Some(83),
        lookup_history: vec![
            "[task=task-child-1 seq=41->42] read_file prototypes/edge-nav.html".into(),
        ],
        compressed: Some(CompressedCheckpoint {
            summary: "已交付四边方向控件交互原型".into(),
            purpose: Some("方向控件融入内容四边".into()),
            process: Some("task.close".into()),
            result: Some(long_report),
            key_facts: vec!["已交付四边方向控件交互原型".into()],
            artifacts: vec![],
            file_changes: vec![FileChangeRecord {
                path: "prototypes/edge-nav/index.html".into(),
                added: 240,
                removed: 0,
                diff: Some("+<html></html>".into()),
                byte_evidence: None,
            }],
        }),
        ..Default::default()
    };

    let mut snap = make_snap("task-main-closed", "制作方向控件交互原型");
    snap.active_checkpoint_id = Some("ckpt-term-1".into());
    snap.checkpoints = vec![terminal_ckpt.clone()];
    snap.checkpoint = Some(terminal_ckpt);

    let journal_entries = vec![
        JournalEntry {
            seq: 83,
            ts: "2026-12-29T14:16:03Z".into(),
            kind: "checkpoint".into(),
            data: BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-term-1")),
                ("outcome".into(), json!("succeeded")),
            ]),
        },
        JournalEntry {
            seq: 84,
            ts: "2026-12-29T14:16:03Z".into(),
            kind: "task.closed".into(),
            data: BTreeMap::from([("outcome".into(), json!("succeeded"))]),
        },
        JournalEntry {
            seq: 88,
            ts: "2026-12-29T14:50:21Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("human")),
                ("text".into(), json!("这个UI的设计来完成第1版")),
            ]),
        },
    ];

    let prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-nm:explicit",
        role: ConsoleAgentRole::Explicit,
        journal_entries: &journal_entries,
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    let failed_children = std::collections::HashSet::new();
    let tail_ctx = ha_operators::subjects::s5_turn_context_plan::TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-nm:explicit",
        journal_entries: &journal_entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        swarm_roster: None,
        sandbox_mode: ha_types::SandboxMode::Turbo,
        prefix_plan: plan,
        saved_tail: None,
    };
    let assembled = ha_operators::subjects::s5_turn_context_plan::s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, ha_operators::subjects::s5_turn_context_plan::TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds");
    let joined = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        joined.contains("<recent-session-delivery-handoff"),
        "expected recent session delivery handoff after task.closed, got:\n{joined}"
    );
    assert!(
        joined.contains("prototypes/edge-nav/index.html"),
        "written file manifest must not be truncated away:\n{joined}"
    );
    assert!(
        joined.contains("[task=task-child-1 seq=41->42] read_file prototypes/edge-nav.html"),
        "child lookup history with task/seq anchor must be preserved:\n{joined}"
    );
    assert!(
        joined.contains("checkpoint.op(action=\"trace\""),
        "must include checkpoint trace command pointer:\n{joined}"
    );
}

#[test]
fn fresh_same_session_task_includes_cross_task_recent_session_handoff() {
    let snap = make_snap("task-new-empty", "这个UI的设计来完成第1版");
    let handoff = "<recent-session-delivery-handoff taskId=\"task-prev\" checkpointId=\"ckpt-1\" outcome=\"succeeded\" ts=\"2026-12-29 14:16\">\nprototypes/edge-nav/index.html\n</recent-session-delivery-handoff>".to_string();
    let prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-nm:explicit",
        role: ConsoleAgentRole::Explicit,
        journal_entries: &[],
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: Some(handoff),
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    let failed_children = std::collections::HashSet::new();
    let tail_ctx = ha_operators::subjects::s5_turn_context_plan::TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-nm:explicit",
        journal_entries: &[],
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        swarm_roster: None,
        sandbox_mode: ha_types::SandboxMode::Turbo,
        prefix_plan: plan,
        saved_tail: None,
    };
    let assembled = ha_operators::subjects::s5_turn_context_plan::s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, ha_operators::subjects::s5_turn_context_plan::TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds");
    let joined = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("<recent-session-delivery-handoff taskId=\"task-prev\""));
    assert!(joined.contains("prototypes/edge-nav/index.html"));
}
