//! Whitebox regression suite for BUG-proj-787818a8-0231:
//! 1. Non-concatenated state summary (active verifiedFacts/artifacts replace superseded prose)
//! 2. Canonical-path-keyed deduplicated Read/Written file working-set index (merged line ranges,
//!    zero inline unified diffs in prompt, bounded <= 5,500 chars while disk CheckpointData retains diffs)
//! 3. Instant structured DirectSaveAndReset + <=16K anti-thrash floor + older-step (>3) large tool output folding
//! 4. Proactive 35K / 48K (and 18 / 30 step) pacing nudges on 256K windows.

use std::collections::BTreeMap;

use ha_operators::checkpoint_op::{
    enrich_checkpoint_from_spine_and_journal, prepare_checkpoint, slice_agent_save_retained_tail,
    CommitCheckpointInput, AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS, AGENT_SAVE_MIN_COMPACT_TOKENS,
};
use ha_operators::context_op::render_handoff_parts;
use ha_operators::fsm::{evaluate_proactive_compaction_nudge, ContextWatermarkTelemetry};
use ha_types::{
    CheckpointData, CheckpointKind, CompressedCheckpoint, FileChangeRecord, JournalEntry,
    MessageRole, ModelMessage, SubagentRole, TaskSnapshot, ToolCall,
};
use serde_json::json;

fn assistant_tool_msg(call_id: &str, name: &str) -> ModelMessage {
    ModelMessage {
        role: MessageRole::Assistant,
        content: format!("calling {name} ({call_id})"),
        images: Vec::new(),
        tool_calls: vec![ToolCall {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments: Default::default(),
        }],
        tool_call_id: None,
    }
}

fn tool_result_msg(call_id: &str, content: &str) -> ModelMessage {
    ModelMessage {
        role: MessageRole::Tool,
        content: content.to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: Some(call_id.to_string()),
    }
}

#[test]
fn handoff_prompt_replaces_superseded_facts_dedups_read_write_paths_and_omits_inline_diffs() {
    let big_diff = (1..=35)
        .map(|i| format!("-old_line_{i}\n+new_line_{i}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut checkpoints: Vec<CheckpointData> = Vec::new();
    let mut parent_id: Option<String> = None;
    for idx in 1..=20 {
        let cid = format!("ckpt-old-{idx:02}");
        checkpoints.push(CheckpointData {
            checkpoint_id: cid.clone(),
            parent_checkpoint_id: parent_id.clone(),
            kind: CheckpointKind::AgentSave,
            title: format!("Old milestone {idx}"),
            outcome: "continued".into(),
            summary: format!("Old summary {idx}"),
            detail: format!("Old detail {idx}"),
            created_at: "2026-12-30T01:00:00Z".into(),
            turn_count: 1,
            journal_from_seq: Some((idx * 10) as u64),
            journal_to_seq: Some((idx * 10 + 9) as u64),
            lookup_history: vec![
                format!("[seq={}->{}] read_file crates/ha-operators/src/checkpoint_op.rs (L1-50)", idx * 10 + 1, idx * 10 + 2),
                format!("[seq={}->{}] read_file ./crates/ha-operators/src/checkpoint_op.rs (L45-120)", idx * 10 + 3, idx * 10 + 4),
                format!("[seq={}->{}] exec_command cargo test -p ha-operators --lib", idx * 10 + 5, idx * 10 + 6),
            ],
            compressed: Some(CompressedCheckpoint {
                summary: format!("Old summary {idx}"),
                purpose: Some(format!("Old milestone {idx}")),
                process: Some("Old next step".into()),
                result: Some(format!("Old result {idx}")),
                key_facts: vec![
                    format!("OLD-SUPERSEDED-FACT-STEP-{idx:02}: padded historical prose {}", "x".repeat(160)),
                ],
                artifacts: vec![format!("OLD-SUPERSEDED-ARTIFACT-{idx:02}")],
                file_changes: vec![
                    FileChangeRecord {
                        path: "crates/ha-operators/src/checkpoint_op.rs".into(),
                        added: 12,
                        removed: 4,
                        diff: Some(big_diff.clone()),
                        byte_evidence: None,
                    },
                    FileChangeRecord {
                        path: format!("crates/mod_{idx:02}.rs"),
                        added: 8,
                        removed: 2,
                        diff: Some(big_diff.clone()),
                        byte_evidence: None,
                    },
                ],
            }),
            ..Default::default()
        });
        parent_id = Some(cid);
    }

    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-0231-wb",
        "title": "Checkpoint working-set index test",
        "directive": "Keep prompt compact without losing read/written file index",
        "currentOwner": "proj-a:implicit",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-30T01:00:00Z",
        "updatedAt": "2026-12-30T02:00:00Z",
        "activeCheckpointId": parent_id
    }))
    .expect("valid snapshot");
    snap.checkpoints = checkpoints.clone();

    let entries = vec![
        JournalEntry {
            seq: 211,
            ts: "2026-12-30T02:01:00Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("callId".into(), json!("c-read-tail")),
                ("name".into(), json!("read_file")),
                ("arguments".into(), json!({"path": "crates/ha-operators/src/checkpoint_op.rs", "startLine": 200, "endLine": 260})),
            ]),
        },
        JournalEntry {
            seq: 212,
            ts: "2026-12-30T02:01:01Z".into(),
            kind: "tool.result".into(),
            data: BTreeMap::from([("callId".into(), json!("c-read-tail"))]),
        },
        JournalEntry {
            seq: 213,
            ts: "2026-12-30T02:01:02Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("callId".into(), json!("c-code-q")),
                ("name".into(), json!("code.op")),
                ("arguments".into(), json!({"action": "search", "query": "render_handoff_parts", "scope": "crates/ha-operators"})),
            ]),
        },
        JournalEntry {
            seq: 214,
            ts: "2026-12-30T02:01:03Z".into(),
            kind: "tool.result".into(),
            data: BTreeMap::from([("callId".into(), json!("c-code-q"))]),
        },
    ];

    let mut prepared = prepare_checkpoint(CommitCheckpointInput {
        outcome: "continued".into(),
        summary: "Synthesized active milestone state".into(),
        turn_count: 1,
        compressed: Some(CompressedCheckpoint {
            summary: "Synthesized active milestone state".into(),
            purpose: Some("Active State Milestone".into()),
            process: Some("Wire blackbox verification and stage OTA".into()),
            result: Some("Synthesized active milestone state".into()),
            key_facts: vec![
                "CURRENT-ACTIVE-FACT-FINAL: path-keyed file working-set index verified".into(),
            ],
            artifacts: vec!["CURRENT-ACTIVE-ARTIFACT: design-v2".into()],
            file_changes: vec![FileChangeRecord {
                path: "./crates/ha-operators/src/checkpoint_op.rs".into(),
                added: 25,
                removed: 6,
                diff: Some(big_diff),
                byte_evidence: None,
            }],
        }),
        recovery_state: None,
    });
    enrich_checkpoint_from_spine_and_journal(
        &mut prepared,
        &snap,
        &entries,
        CheckpointKind::AgentSave,
        None,
    );
    let latest_ckpt = prepared.data().clone();

    // Disk CheckpointData.detail still preserves bounded diff snippets for UI & full=true inspection.
    assert!(
        latest_ckpt.detail.contains("```diff"),
        "disk CheckpointData.detail must retain diff snippets for UI / full=true inspection"
    );

    // 1. State replacement (no hard-concatenation of superseded prose across spine):
    let comp = latest_ckpt.compressed.as_ref().expect("compressed");
    assert!(
        comp.key_facts
            .iter()
            .any(|f| f.contains("CURRENT-ACTIVE-FACT-FINAL")),
        "active fact must be preserved"
    );
    assert!(
        !comp
            .key_facts
            .iter()
            .any(|f| f.contains("OLD-SUPERSEDED-FACT-STEP-01")),
        "AgentSave with explicit verifiedFacts must replace superseded prose facts instead of hard-concatenating spine: {:?}",
        comp.key_facts
    );

    // 2. Prompt handoff rendering is strictly bounded <= 5,500 chars, zero inline diffs,
    //    and deduplicates Read & Written files by canonical path key!
    checkpoints.push(latest_ckpt.clone());
    let (_history_opt, pointer) = render_handoff_parts(&checkpoints, &latest_ckpt, &entries);
    assert!(
        pointer.chars().count() <= 5_500,
        "rendered <current-checkpoint-handoff> must stay <= 5,500 chars, got {} chars:\n{}",
        pointer.chars().count(),
        pointer
    );
    assert!(
        !pointer.contains("```diff"),
        "prompt handoff must NEVER inline unified diff code blocks:\n{pointer}"
    );
    assert!(
        !pointer.contains("OLD-SUPERSEDED-FACT-STEP-01"),
        "prompt handoff must not carry superseded spine prose facts:\n{pointer}"
    );
    assert!(
        !pointer.contains("exec_command cargo test"),
        "prompt read-file working-set index must exclude noisy exec_command shell strings:\n{pointer}"
    );
    assert!(
        pointer.contains("L1-120") && pointer.contains("200-260"),
        "prompt read-file working-set index must merge overlapping/repeated line ranges per path:\n{pointer}"
    );
    assert!(
        pointer.contains("render_handoff_parts"),
        "recent code.search query must be preserved in working-set index:\n{pointer}"
    );
}

#[test]
fn agent_save_low_watermark_floor_and_older_step_tool_folding_stay_bounded() {
    assert!(
        AGENT_SAVE_MIN_COMPACT_TOKENS <= 16_000,
        "anti-thrash compaction token floor must be <= 16,000 so 20K-58K proactive saves actually compact, got {AGENT_SAVE_MIN_COMPACT_TOKENS}"
    );

    let mut messages = vec![ModelMessage {
        role: MessageRole::User,
        content: "Root directive".into(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }];
    for idx in 1..=10 {
        let cid = format!("step-{idx}");
        let big_payload = format!(
            "HEAD-MARKER-{idx:02} {} TAIL-MARKER-{idx:02}",
            "payload_line ".repeat(240)
        );
        assert!(big_payload.chars().count() > 2_800);
        messages.push(assistant_tool_msg(&cid, "read_file"));
        messages.push(tool_result_msg(&cid, &big_payload));
    }

    let retained = slice_agent_save_retained_tail(
        &messages,
        1,
        messages.len(),
        AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS,
        10_000,
        None,
        "Root directive",
    );
    assert_eq!(retained.retained_steps, 10);

    let tool_msgs: Vec<&ModelMessage> = retained
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .collect();
    assert_eq!(tool_msgs.len(), 10);

    // Older retained steps (1..=7, i.e., steps 4..=10 back from head) must fold >1,200-char tool outputs
    // while keeping head + tail + 1:1 tool_call_id pairing intact.
    for older in &tool_msgs[..7] {
        assert!(
            older.content.chars().count() <= 1_200,
            "older retained step tool result must be folded <= 1,200 chars, got {}",
            older.content.chars().count()
        );
        assert!(
            older.content.contains("HEAD-MARKER-") && older.content.contains("TAIL-MARKER-"),
            "folded tool result must preserve head and tail markers: {}",
            older.content
        );
        assert!(
            older.content.contains("checkpoint.op(action=\"trace\""),
            "folded tool result must include journal trace retrieval hint: {}",
            older.content
        );
    }

    // Newest 3 steps (8..=10) must stay 100% verbatim.
    for recent in &tool_msgs[7..] {
        assert!(
            recent.content.chars().count() > 2_800,
            "newest 3 retained steps must remain verbatim, got {} chars",
            recent.content.chars().count()
        );
    }
}

#[test]
fn proactive_pacing_nudge_triggers_at_35k_and_48k_on_256k_window() {
    let mk_256k = |tokens: usize| ContextWatermarkTelemetry {
        estimated_tokens: tokens,
        window_tokens: 262_144,
        auto_rotate_percent: 75,
        can_proactive_save: true,
    };

    assert_eq!(
        evaluate_proactive_compaction_nudge(mk_256k(20_000), Some(SubagentRole::Worker), 5),
        None
    );

    let gentle = evaluate_proactive_compaction_nudge(mk_256k(36_000), None, 6)
        .expect("36K tokens on 262K window must emit gentle proactive milestone save nudge");
    assert!(gentle.contains("checkpoint.op(action=\"save\""));

    let strong = evaluate_proactive_compaction_nudge(mk_256k(50_000), None, 8)
        .expect("50K tokens on 262K window must emit strong proactive save & dispatch nudge");
    assert!(strong.contains("checkpoint.op(action=\"save\""));
    assert_ne!(gentle, strong);

    // Step-based trigger at >= 18 steps even when tokens are still low.
    let by_steps = evaluate_proactive_compaction_nudge(mk_256k(18_000), Some(SubagentRole::Worker), 18)
        .expect("18 tool steps must emit proactive milestone save nudge");
    assert!(by_steps.contains("checkpoint.op(action=\"save\""));
}
