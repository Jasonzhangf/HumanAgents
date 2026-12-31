//! Whitebox RED/GREEN regression suite for BUG-proj-787818a8-0243:
//! Append-only immutable checkpoint chain before trailing `Layer::Directive`
//! so lossless compaction never invalidates cached prefix `[System, Persona?, Memory?, Ckpt#1..#(K-1)]`.

use std::collections::BTreeMap;

use ha_operators::context_op::layers::{Layer, TURN_LAYERS};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, TurnContextPrefixContext, TurnContextPrefixRequest,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::wasm_chips::wire_encode::encode_wire_request_wasm;
use ha_types::{
    CheckpointData, CheckpointKind, CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord,
    GoalPatchEntry, GoalPatchMode, JournalEntry, MessageRole, ModelEndpointConfig, ModelMessage,
    ModelRequest, ProviderProtocol, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn make_ckpt(idx: usize, parent: Option<&str>) -> CheckpointData {
    let cid = format!("ckpt-{idx:02}");
    CheckpointData {
        checkpoint_id: cid,
        parent_checkpoint_id: parent.map(str::to_string),
        kind: CheckpointKind::AgentSave,
        outcome: "continued".into(),
        title: format!("Phase {idx} checkpoint"),
        summary: format!("Completed phase {idx} investigation and verified contracts"),
        detail: format!("Detail for phase {idx}"),
        created_at: format!("2026-12-30T10:{idx:02}:00Z"),
        turn_count: 1,
        journal_from_seq: Some((idx * 10) as u64),
        journal_to_seq: Some((idx * 10 + 9) as u64),
        lookup_history: vec![format!(
            "[seq={}->{}] read_file crates/mod_{idx:02}.rs (L1-40)",
            idx * 10 + 1,
            idx * 10 + 2
        )],
        compressed: Some(CompressedCheckpoint {
            summary: format!("Completed phase {idx}"),
            purpose: Some(format!("Phase {idx}")),
            process: Some(format!("Proceed to phase {}", idx + 1)),
            result: Some(format!("Phase {idx} done")),
            key_facts: vec![format!("FACT-PHASE-{idx:02}: verified invariant")],
            artifacts: vec![format!("crates/mod_{idx:02}.rs")],
            file_changes: vec![FileChangeRecord {
                path: format!("crates/mod_{idx:02}.rs"),
                added: 10,
                removed: 2,
                diff: None,
                byte_evidence: None,
            }],
        }),
        ..Default::default()
    }
}

fn make_journal_for_ckpts(count: usize) -> Vec<JournalEntry> {
    let mut entries = Vec::new();
    for idx in 1..=count {
        let base_seq = (idx * 10) as u64;
        entries.push(JournalEntry {
            seq: base_seq + 1,
            ts: format!("2026-12-30T10:{idx:02}:00Z"),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("user")),
                ("text".into(), json!(format!("User steer for phase {idx}"))),
            ]),
        });
        entries.push(JournalEntry {
            seq: base_seq + 9,
            ts: format!("2026-12-30T10:{idx:02}:00Z"),
            kind: "checkpoint".into(),
            data: BTreeMap::from([
                ("checkpointId".into(), json!(format!("ckpt-{idx:02}"))),
                ("outcome".into(), json!("continued")),
            ]),
        });
    }
    entries
}

fn assemble_prefix(
    ckpts: &[CheckpointData],
    entries: &[JournalEntry],
    patches: &[GoalPatchEntry],
) -> (Vec<ModelMessage>, usize, usize) {
    let active_id = ckpts.last().map(|c| c.checkpoint_id.clone());
    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-append-only-wb",
        "title": "Append-only checkpoint chain test",
        "directive": "Initial project directive",
        "agentKey": "proj-x:implicit",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-30T10:00:00Z",
        "updatedAt": "2026-12-30T10:10:00Z"
    }))
    .expect("valid snapshot");
    snap.checkpoints = ckpts.to_vec();
    snap.active_checkpoint_id = active_id;
    snap.checkpoint = ckpts.last().cloned();
    snap.goal_patches = patches.to_vec();
    snap.active_goal_patch_seq = patches.last().map_or(0, |p| p.patch_seq);

    let ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-x:implicit",
        role: ConsoleAgentRole::Implicit,
        journal_entries: entries,
        static_system_prompt: "SYS-STATIC-PREFIX".into(),
        memory_prompt: Some("MEM-STATIC-PREFIX".into()),
        persona_prompt: Some("PERSONA-STATIC-PREFIX".into()),
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    (
        plan.messages,
        plan.layout.frozen_len,
        plan.layout.history_boundary,
    )
}

#[test]
fn turn_layers_places_checkpoints_before_directive() {
    let pos = |layer: Layer| {
        TURN_LAYERS
            .iter()
            .position(|r| r.layer == layer)
            .unwrap_or_else(|| panic!("missing layer {layer:?}"))
    };
    assert!(
        pos(Layer::System) < pos(Layer::Persona)
            && pos(Layer::Persona) < pos(Layer::Memory)
            && pos(Layer::Memory) < pos(Layer::Checkpoints)
            && pos(Layer::Checkpoints) < pos(Layer::Directive)
            && pos(Layer::Directive) < pos(Layer::Active),
        "expected System < Persona < Memory < Checkpoints < Directive < Active in TURN_LAYERS"
    );
}

#[test]
fn append_only_checkpoint_chain_preserves_byte_identical_prefix_across_six_saves_and_goal_updates() {
    let static_len = 3usize; // System + Persona + Memory
    let mut ckpts: Vec<CheckpointData> = Vec::new();
    let mut patches: Vec<GoalPatchEntry> = Vec::new();
    let mut prev_msgs: Option<Vec<ModelMessage>> = None;

    for k in 1..=6usize {
        let parent = ckpts.last().map(|c| c.checkpoint_id.as_str()).map(str::to_string);
        ckpts.push(make_ckpt(k, parent.as_deref()));
        if k % 2 == 0 {
            patches.push(GoalPatchEntry {
                patch_seq: k as u64,
                mode: GoalPatchMode::Append,
                text: format!("UPDATED-GOAL-AT-PHASE-{k}"),
                ts: format!("2026-12-30T10:{k:02}:30Z"),
                delivery_event_id: None,
                goal_id: None,
                goal_status: None,
                linked_task_ids: Vec::new(),
            });
        }
        let entries = make_journal_for_ckpts(k);
        let (msgs, frozen_len, history_boundary) = assemble_prefix(&ckpts, &entries, &patches);

        assert_eq!(history_boundary, 0, "no implicit sliding-window fold before budget fold at k={k}");
        assert_eq!(msgs.len(), frozen_len, "frozen_len must match prefix length at k={k}");
        assert_eq!(
            msgs.len(),
            static_len + k + 1,
            "expected static({static_len}) + {k} checkpoint entries + 1 trailing Directive at k={k}, got {}",
            msgs.len()
        );

        let directive_msg = &msgs[static_len + k];
        assert!(
            directive_msg.content.contains("Initial project directive"),
            "trailing Directive must carry base directive at k={k}: {}",
            directive_msg.content
        );
        if let Some(latest_patch) = patches.last() {
            assert!(
                directive_msg.content.contains(&latest_patch.text),
                "trailing Directive must contain latest goal patch at k={k}: {}",
                directive_msg.content
            );
        }

        if let Some(ref prev) = prev_msgs {
            let stable_end = static_len + (k - 1);
            assert_eq!(
                msgs[..stable_end],
                prev[..stable_end],
                "prefix [0..{stable_end}] (System+Persona+Memory+Ckpt#1..#{}) MUST stay byte-identical when appending Ckpt#{k} and updating Directive",
                k - 1
            );
        }

        prev_msgs = Some(msgs);
    }
}

#[test]
fn wire_encode_caches_append_only_checkpoint_chain_before_volatile_tail() {
    let user_msg = |content: &str| ModelMessage {
        role: MessageRole::User,
        content: content.to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    };
    let req = ModelRequest {
        endpoint: ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            base_url: "https://example.invalid".into(),
            api_key: None,
            model: "claude-sonnet-4".into(),
            timeout_ms: None,
            first_response_timeout_ms: 30_000,
            max_tokens: 4096,
            extra_headers: BTreeMap::new(),
            reasoning_effort: None,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
            user_msg("PERSONA"),
            user_msg("<checkpoint-entry id=\"ckpt-01\" outcome=\"continued\" ts=\"2026-12-30 10:01\">Phase 1</checkpoint-entry>"),
            user_msg("DIRECTIVE"),
        ],
        tools: Vec::new(),
        stream: false,
        session_id: Some("sess-1".into()),
        conversation_id: Some("conv-1".into()),
        cache_key: Some("cache-1".into()),
    };
    let env = encode_wire_request_wasm(&req, None, None).expect("encode anthropic request");
    let body: serde_json::Value = serde_json::from_str(env.body.get()).expect("json body");
    let msgs = body["messages"].as_array().expect("messages array");
    // BP3 should attach cache_control on the last stable User message (DIRECTIVE after <checkpoint-entry>).
    let last_cached = msgs.iter().any(|m| {
        m.get("content")
            .and_then(|c| c.as_array())
            .is_some_and(|arr| {
                arr.iter().any(|b| {
                    b.get("text").and_then(|t| t.as_str()) == Some("DIRECTIVE")
                        && b.get("cache_control").is_some()
                })
            })
    });
    assert!(
        last_cached,
        "expected BP3 cache_control on DIRECTIVE after <checkpoint-entry>, body={body}"
    );
}

#[test]
fn explicit_fold_history_collapses_old_entries_and_stays_append_only_afterward() {
    use ha_operators::subjects::s5_turn_context_plan::TurnContextPolicyTable;
    let policy = TurnContextPolicyTable {
        history_recent: 2,
        ..DEFAULT_TURN_CONTEXT_POLICY_TABLE
    };
    let mut ckpts: Vec<CheckpointData> = Vec::new();
    for k in 1..=5usize {
        let parent = ckpts.last().map(|c| c.checkpoint_id.clone());
        ckpts.push(make_ckpt(k, parent.as_deref()));
    }
    let entries = make_journal_for_ckpts(5);
    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-fold-wb",
        "title": "Explicit fold test",
        "directive": "Base directive",
        "agentKey": "proj-x:implicit",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-30T10:00:00Z",
        "updatedAt": "2026-12-30T10:10:00Z"
    }))
    .expect("valid snapshot");
    snap.checkpoints = ckpts.clone();
    snap.active_checkpoint_id = Some("ckpt-05".into());
    snap.checkpoint = ckpts.last().cloned();

    let ctx = TurnContextPrefixContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-x:implicit",
        role: ConsoleAgentRole::Implicit,
        journal_entries: &entries,
        static_system_prompt: "SYS".into(),
        memory_prompt: Some("MEM".into()),
        persona_prompt: Some("PER".into()),
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let mut plan = s5_turn_context_prefix_and_resume_plan()
        .run(&ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    // 3 static + 5 ckpts + 1 Directive = 9
    assert_eq!(plan.messages.len(), 9);
    assert_eq!(plan.layout.frozen_len, 9);

    let through = plan
        .layout
        .fold_history_with_policy(&snap, &mut plan.messages, &policy);
    assert_eq!(through, Some("ckpt-03"));
    assert_eq!(plan.layout.history_boundary, 3);
    // 3 static + 1 folded + 2 kept + 1 Directive = 7
    assert_eq!(plan.messages.len(), 7);
    assert_eq!(plan.layout.frozen_len, 7);
    assert_eq!(plan.layout.checkpoint_chain_len, 3);
    assert!(plan.messages[3].content.contains("ref:ckpt-01"));
    assert!(plan.messages[4].content.contains("<checkpoint-entry id=\"ckpt-04\""));
    assert!(plan.messages[5].content.contains("<checkpoint-entry id=\"ckpt-05\""));
    assert!(plan.messages[6].content.contains("Base directive"));
}

#[test]
fn detect_locked_base_prefix_len_handles_more_than_five_prefix_messages() {
    let mut ckpts: Vec<CheckpointData> = Vec::new();
    for k in 1..=10usize {
        let parent = ckpts.last().map(|c| c.checkpoint_id.clone());
        ckpts.push(make_ckpt(k, parent.as_deref()));
    }
    let entries = make_journal_for_ckpts(10);
    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-warm-10",
        "title": "Warm 10 ckpts",
        "directive": "Base directive",
        "agentKey": "proj-x:worker-1",
        "subagentRole": "worker",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-30T10:00:00Z",
        "updatedAt": "2026-12-30T10:20:00Z"
    }))
    .expect("valid snapshot");
    snap.checkpoints = ckpts.clone();
    snap.active_checkpoint_id = Some("ckpt-10".into());
    snap.checkpoint = ckpts.last().cloned();

    let (base_msgs, base_frozen, _) = assemble_prefix(&ckpts, &entries, &[]);
    assert_eq!(base_frozen, 14, "expected 3 static + 10 ckpts + 1 Directive = 14");

    let mut cached_msgs = base_msgs.clone();
    cached_msgs.push(ModelMessage {
        role: MessageRole::Assistant,
        content: "assistant work".into(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
    // Mutate only Directive (index 13) so exact_prefix_match=false triggers DetectLockedBase.
    let mut mutated_snap = snap;
    mutated_snap.directive = "Base directive updated".into();
    let cached_live = ha_types::CachedLiveTurnContext {
        holder: "proj-x:worker-1".into(),
        role: ConsoleAgentRole::Implicit,
        interactive_mode: None,
        workspace_cwd: None,
        seen_journal_len: entries.len(),
        checkpoint_count: 10,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        messages: cached_msgs,
        inbox: None,
    };
    let ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &mutated_snap,
        holder: "proj-x:worker-1",
        role: ConsoleAgentRole::Implicit,
        journal_entries: &entries,
        static_system_prompt: "SYS-STATIC-PREFIX".into(),
        memory_prompt: Some("MEM-STATIC-PREFIX".into()),
        persona_prompt: Some("PERSONA-STATIC-PREFIX".into()),
        mail_history: &[],
        cached_live: Some(cached_live),
        recent_session_handoff: None,
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    assert!(plan.resumed_live, "must resume live via DetectLockedBase");
    assert_eq!(
        plan.layout.frozen_len, 14,
        "DetectLockedBase must lock all 14 prefix messages, not cap at prefix_rules.len()"
    );
}
