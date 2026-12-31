//! Whitebox regression test for configurable context assembly & budget bounds via `ContextTunables`.
//! Linked to `BUG-proj-787818a8-0189`.

use ha_operators::context_op::budget::Budget;
use ha_operators::context_op::{folded_history_with_policy, render_handoff_parts_with_policy};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, s5_turn_context_tail_projection_plan,
    turn_context_policy_from_tunables, TurnContextPrefixContext, TurnContextPrefixRequest,
    TurnContextTailContext, TurnContextTailRequest, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::wasm_chips::budget::{
    ha_budget_policy_with_reserve, ha_thinking_reserve_tokens_with_tunables,
};
use ha_types::{
    CheckpointBranchStatus, CheckpointData, ConsoleAgentRole, ContextTunables, JournalEntry,
    ModelEndpointConfig, ProviderProtocol, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

fn make_checkpoint(id: &str, turn: u64, title: &str, summary: &str, detail: &str) -> CheckpointData {
    CheckpointData {
        checkpoint_id: id.into(),
        outcome: "succeeded".into(),
        title: title.into(),
        summary: summary.into(),
        detail: detail.into(),
        created_at: format!("2026-12-26T00:{turn:02}:00Z"),
        turn_count: turn,
        ..Default::default()
    }
}

fn make_checkpoint_entry(seq: u64, ckpt_id: &str) -> JournalEntry {
    JournalEntry {
        seq,
        ts: format!("2026-12-26T00:{seq:02}:00Z"),
        kind: "checkpoint".into(),
        data: BTreeMap::from([
            ("checkpointId".into(), json!(ckpt_id)),
            ("outcome".into(), json!("succeeded")),
        ]),
    }
}

#[test]
fn policy_from_tunables_maps_all_context_quotas() {
    let defaults = turn_context_policy_from_tunables(&ContextTunables::default());
    assert_eq!(defaults, DEFAULT_TURN_CONTEXT_POLICY_TABLE);

    let custom = ContextTunables {
        recent_inputs_cap: 2,
        diagnosis_anomaly_cap: 3,
        diagnosis_runnable_cap: 2,
        rotation_short_summary_chars: 120,
        history_recent: 3,
        history_detail_chars: 300,
        history_title_chars: 24,
        history_summary_chars: 100,
        inbox_limit: 4,
        intake_recent: 2,
        intake_tasks: 5,
        abandoned_branches_cap: 2,
        max_summary_omissions: 2,
        ..ContextTunables::default()
    };
    let policy = turn_context_policy_from_tunables(&custom);
    assert_eq!(policy.recent_inputs_cap, 2);
    assert_eq!(policy.diagnosis_anomaly_cap, 3);
    assert_eq!(policy.diagnosis_runnable_cap, 2);
    assert_eq!(policy.rotation_short_summary_chars, 120);
    assert_eq!(policy.history_recent, 3);
    assert_eq!(policy.history_detail_chars, 300);
    assert_eq!(policy.history_title_chars, 24);
    assert_eq!(policy.history_summary_chars, 100);
    assert_eq!(policy.inbox_limit, 4);
    assert_eq!(policy.intake_recent, 2);
    assert_eq!(policy.intake_tasks, 5);
    assert_eq!(policy.abandoned_branches_cap, 2);
    assert_eq!(policy.max_summary_omissions, 2);
}

#[test]
fn prefix_and_tail_circuits_respect_custom_history_recent_inputs_and_abandoned_caps() {
    let tunables = ContextTunables {
        history_recent: 3,
        recent_inputs_cap: 2,
        abandoned_branches_cap: 2,
        history_title_chars: 20,
        history_summary_chars: 80,
        history_detail_chars: 256,
        ..ContextTunables::default()
    };
    let policy = turn_context_policy_from_tunables(&tunables);

    let mut checkpoints = Vec::new();
    let mut journal_entries = Vec::new();
    for i in 1..=8u64 {
        let id = format!("ckpt-{i:02}");
        let long_title = format!("title-{i:02}-abcdefghijklmnopqrstuvwxyz");
        let long_summary = format!("summary-{i:02}-{}", "S".repeat(120));
        let long_detail = format!("detail-{i:02}-{}", "D".repeat(400));
        let mut ck = make_checkpoint(&id, i, &long_title, &long_summary, &long_detail);
        if i > 1 {
            ck.parent_checkpoint_id = Some(format!("ckpt-{:02}", i - 1));
        }
        checkpoints.push(ck);
        journal_entries.push(make_checkpoint_entry(i, &id));
    }
    // Add 6 abandoned branches anchored on ckpt-08.
    for i in 1..=6u64 {
        checkpoints.push(CheckpointData {
            checkpoint_id: format!("ab-{i:02}"),
            outcome: "failed".into(),
            title: format!("ab-title-{i:02}"),
            summary: format!("ab-sum-{i:02}"),
            detail: format!("ab-det-{i:02}"),
            created_at: format!("2026-12-26T01:{i:02}:00Z"),
            turn_count: 10 + i,
            parent_checkpoint_id: Some("ckpt-08".into()),
            branch_status: CheckpointBranchStatus::Abandoned,
            abandoned_lesson: Some(format!("lesson-{i:02}")),
            ..Default::default()
        });
    }
    // Add 5 followup human inputs AFTER the last checkpoint (seq 9..=13).
    for i in 1..=5u64 {
        journal_entries.push(JournalEntry {
            seq: 8 + i,
            ts: format!("2026-12-26T02:{i:02}:00Z"),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("source".into(), json!("user_followup")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!(format!("followup-marker-{i:02}"))),
            ]),
        });
    }

    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-ctx-whitebox",
        "title": "Whitebox Context",
        "directive": "initial directive",
        "agentKey": "proj-x:explicit",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-26T00:00:00Z",
        "updatedAt": "2026-12-26T00:00:00Z"
    }))
    .expect("construct TaskSnapshot");
    snap.checkpoints = checkpoints.clone();
    snap.active_checkpoint_id = Some("ckpt-08".into());
    snap.checkpoint = checkpoints.iter().find(|c| c.checkpoint_id == "ckpt-08").cloned();

    let prefix_ctx = TurnContextPrefixContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-x:explicit",
        role: ConsoleAgentRole::Explicit,
        journal_entries: &journal_entries,
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let mut prefix_plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    // Without a committed fold receipt, append-only assembly keeps history_boundary at 0.
    assert_eq!(prefix_plan.layout.history_boundary, 0);
    // An explicit budget fold collapses older checkpoints (8 - 3 = 5 folded).
    let folded_through = prefix_plan
        .layout
        .fold_history_with_policy(&snap, &mut prefix_plan.messages, &policy);
    assert_eq!(folded_through, Some("ckpt-05"));
    assert_eq!(prefix_plan.layout.history_boundary, 5);

    let failed_children = HashSet::new();
    let tail_ctx = TurnContextTailContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-x:explicit",
        journal_entries: &journal_entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        swarm_roster: None,
        sandbox_mode: ha_types::SandboxMode::Turbo,
        prefix_plan,
        saved_tail: None,
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds");

    let joined = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    // Recent inputs cap = 2: only followup-marker-04 and -05 survive.
    for dropped in ["followup-marker-01", "followup-marker-02", "followup-marker-03"] {
        assert!(!joined.contains(dropped), "expected {dropped} to be trimmed by recent_inputs_cap=2: {joined}");
    }
    for kept in ["followup-marker-04", "followup-marker-05"] {
        assert!(joined.contains(kept), "expected {kept} to stay visible: {joined}");
    }

    // Abandoned branches cap = 2: only ab-05 and ab-06 survive.
    for dropped in ["ref:ab-01", "ref:ab-02", "ref:ab-03", "ref:ab-04"] {
        assert!(!joined.contains(dropped), "expected {dropped} to be trimmed by abandoned_branches_cap=2: {joined}");
    }
    for kept in ["ref:ab-05", "ref:ab-06"] {
        assert!(joined.contains(kept), "expected {kept} to stay visible: {joined}");
    }

    // History truncation caps verified via render_handoff_parts_with_policy.
    let current = checkpoints.iter().find(|c| c.checkpoint_id == "ckpt-08").unwrap();
    let (hist_opt, ptr) = render_handoff_parts_with_policy(
        &checkpoints,
        current,
        &journal_entries,
        &policy.history_policy(),
        policy.abandoned_branches_cap,
    );
    let hist = hist_opt.expect("history present");
    assert!(!hist.contains("ref:ckpt-04"), "older ancestor ckpt-04 must be omitted with history_recent=3: {hist}");
    assert!(hist.contains("ref:ckpt-05"), "ancestor ckpt-05 must stay visible: {hist}");
    assert!(!hist.contains("title-05-abcdefghijklmnopqrstuvwxyz"), "title must truncate to history_title_chars=20: {hist}");
    assert!(hist.contains("title-05-abcdefghijk"), "truncated title prefix missing: {hist}");
    assert!(!ptr.contains("ref:ab-04"), "ab-04 must be trimmed by abandoned_branches_cap=2: {ptr}");
    assert!(ptr.contains("ref:ab-06"), "ab-06 must stay visible: {ptr}");

    // Folded history respects history_recent=3 and history_summary_chars=80.
    let (through_id, folded) =
        folded_history_with_policy(&checkpoints[..8], 0, &policy.history_policy())
            .expect("folded history present");
    assert_eq!(through_id, "ckpt-05");
    assert!(!folded.contains(&"S".repeat(80)), "summary must truncate to 80 chars: {folded}");
    assert!(folded.contains(&format!("summary-05-{}", "S".repeat(69))), "summary prefix missing: {folded}");
}

#[test]
fn budget_and_thinking_reserve_honor_custom_tunables() {
    let endpoint = ModelEndpointConfig {
        protocol: ProviderProtocol::Anthropic,
        base_url: "https://example.invalid".into(),
        api_key: Some("dummy".into()),
        model: "claude-sonnet-4".into(),
        timeout_ms: None,
        first_response_timeout_ms: 0,
        max_tokens: 4096,
        extra_headers: BTreeMap::new(),
        reasoning_effort: Some("high".into()),
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    };
    let custom = ContextTunables {
        output_reserve_tokens: 8_192,
        thinking_budget_low: 1_024,
        thinking_budget_medium: 6_144,
        thinking_budget_high: 24_576,
        thinking_budget_max: 49_152,
        ..ContextTunables::default()
    };

    assert_eq!(ha_thinking_reserve_tokens_with_tunables(&endpoint, &custom), 24_576);
    let bp = ha_budget_policy_with_reserve(200_000, 90, 24_576, 0, 20, false, 8_192);
    assert_eq!(bp.output_reserve_tokens, 8_192);
    assert_eq!(bp.thinking_reserve_tokens, 24_576);

    let default_budget = Budget::new_with_tunables(200_000, 90, &endpoint, &[], &ContextTunables::default());
    let custom_budget = Budget::new_with_tunables(200_000, 90, &endpoint, &[], &custom);
    // Default: limit = 200_000 - (4_096 + 16_384) = 179_520; trigger = min(180_000, 179_520) = 179_520.
    assert_eq!(default_budget.limit, 179_520);
    assert_eq!(default_budget.trigger, 179_520);
    // Custom: limit = 200_000 - (8_192 + 24_576) = 167_232; trigger = min(180_000, 167_232) = 167_232.
    assert_eq!(custom_budget.limit, 167_232);
    assert_eq!(custom_budget.trigger, 167_232);
}
