//! Black-box parity tests verifying:
//! 1. All 9 canonical roles compile full legacy prompts + proactive self-reflection + exact tool whitelists.
//! 2. BP1 shared prefix byte identity across roles & global-role project AGENTS.md isolation to tail.
//! 3. Structured Checkpoints layer + `HISTORY` policy (`turn.compacted` `historyThroughId`).
//! 4. Warm `LiveTurnContext` retention below 45% watermark and clearing on watermark/compaction/terminal.
//! 5. Deterministic 64-char clamped `prompt_cache_key` (FNV-1a suffix, zero SHA-256).

use mini_config::{
    default_embedded_bundle, CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData,
    CheckpointKind, CompressedCheckpoint, JournalEntry, ModelMessage,
    MINI_PROMPT_ITEM_TABLE, MINI_PROMPT_ROLE_COMPOSITION_TABLE,
};
use mini_skeleton::context_assembly::{
    assemble_or_resume_turn_context, attach_inline_skills_if_mentioned,
    build_checkpoints_reference_message, build_prompt_cache_key, finalize_live_turn_context,
    LiveTurnContext,
};
use mini_skeleton::prompt_builder::assemble_role_system_prompt;
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, MultiTurnOutcome, MultiTurnRequest, ProviderMode};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-kv-parity-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("mkdir tmp");
    dir
}

fn mk_cp(id: &str, turn: u64, summary: &str) -> CheckpointData {
    CheckpointData {
        checkpoint_id: id.to_string(),
        summary: summary.to_string(),
        detail: String::new(),
        created_at: "2027-01-01T00:00:00Z".to_string(),
        turn_count: turn,
        parent_checkpoint_id: None,
        kind: CheckpointKind::AutoRotation,
        compaction_status: CheckpointCompactionStatus::Compacted,
        branch_status: CheckpointBranchStatus::Active,
        journal_from_seq: None,
        journal_to_seq: None,
        tags: vec!["auto".to_string()],
        compressed: Some(CompressedCheckpoint {
            summary: summary.to_string(),
            purpose: Some(format!("purpose-{id}")),
            process: Some(format!("process-{id}")),
            result: Some(format!("result-{id}")),
            key_facts: vec![format!("fact-{id}")],
            artifacts: Vec::new(),
            extra: BTreeMap::new(),
        }),
        recovery_state: None,
        policy_version: None,
        tool_schema_version: None,
        extra: BTreeMap::new(),
    }
}

#[test]
fn all_9_roles_compile_full_prompts_self_reflection_and_tool_whitelists() {
    assert_eq!(MINI_PROMPT_ITEM_TABLE.len(), 25);
    assert_eq!(MINI_PROMPT_ROLE_COMPOSITION_TABLE.len(), 9);
    let bundle = default_embedded_bundle();
    assert_eq!(bundle.role_prompts.len(), 9);

    for role in ["ceo", "explicit", "implicit", "worker", "reviewer", "auditor", "tech_master", "memory", "patrol"] {
        let spec = bundle.role_prompts.get(role).expect("role present");
        assert!(spec.system_prefix.contains("Own-Fault First"), "role {role} missing Own-Fault First");
        assert!(spec.system_prefix.contains("Full Lifecycle Management"), "role {role} missing Full Lifecycle Management");
        assert!(spec.system_prefix.contains("RAII"), "role {role} missing RAII lifecycle rule");
        assert!(
            spec.system_prefix.contains("if omitting it will not collapse or break the system"),
            "role {role} missing bright-line defensive/SHA ban"
        );
        assert!(spec.system_prefix.contains("SHA-256"), "role {role} missing SHA-256 ban");
        if matches!(role, "ceo" | "explicit" | "implicit" | "worker" | "reviewer" | "auditor" | "tech_master") {
            assert!(
                spec.system_prefix.contains("lifecycle management in code"),
                "engineering role {role} missing code lifecycle discipline"
            );
            assert!(
                spec.system_prefix.contains("No Unnecessary Defensive Code or SHA"),
                "engineering role {role} missing No Unnecessary Defensive Code or SHA discipline"
            );
        }
        assert!(!spec.system_prefix.contains("{{RETRY_"), "role {role} has unresolved token");
        assert!(!spec.system_prefix.contains("{{REVIEW_"), "role {role} has unresolved token");
    }

    let explicit = bundle.role_prompts.get("explicit").expect("explicit");
    for tool in ["code.op", "ledger.op", "schedule.op", "task.op", "checkpoint.op", "tool.call", "exec.op", "swarm.spawn", "ask.user", "turn.end"] {
        assert!(explicit.allowed_tools.contains(&tool.to_string()), "explicit missing {tool}");
    }
    let worker = bundle.role_prompts.get("worker").expect("worker");
    for tool in ["code.op", "checkpoint.op", "swarm.send", "exec_command", "write_file", "edit_file", "turn.end"] {
        assert!(worker.allowed_tools.contains(&tool.to_string()), "worker missing {tool}");
    }
    assert!(!worker.allowed_tools.contains(&"ask.user".to_string()));
    assert!(!worker.allowed_tools.contains(&"swarm.spawn".to_string()));

    let reviewer = bundle.role_prompts.get("reviewer").expect("reviewer");
    assert!(reviewer.read_only);
    assert!(!reviewer.allowed_tools.contains(&"write_file".to_string()));
    assert!(!reviewer.allowed_tools.contains(&"edit_file".to_string()));

    let memory = bundle.role_prompts.get("memory").expect("memory");
    assert!(memory.read_only);
    assert!(!memory.allowed_tools.contains(&"write_file".to_string()));
    assert!(!memory.allowed_tools.contains(&"exec_command".to_string()));
}

#[test]
fn bp1_shared_prefix_identical_and_global_roles_defer_project_agents_to_tail() {
    let ws = tmp_dir("bp1");
    fs::write(ws.join("AGENTS.md"), "UNIQUE_PROJECT_RULE_XYZ").expect("write AGENTS.md");
    let decl = mini_skeleton::DeclarativeHost::boot(ws.clone()).expect("decl boot");
    let snap = decl.snapshot();

    let exp = assemble_role_system_prompt(&snap, "explicit", "p:explicit", &ws, &ws, &[]);
    let wrk = assemble_role_system_prompt(&snap, "worker", "p:worker", &ws, &ws, &[]);
    let rev = assemble_role_system_prompt(&snap, "reviewer", "p:reviewer", &ws, &ws, &[]);
    let ceo = assemble_role_system_prompt(&snap, "ceo", "global:ceo", &ws, &ws, &[]);
    let mem = assemble_role_system_prompt(&snap, "memory", "global:memory", &ws, &ws, &[]);

    assert_eq!(exp.shared_prefix, wrk.shared_prefix);
    assert_eq!(wrk.shared_prefix, rev.shared_prefix);
    assert!(exp.shared_prefix.contains("UNIQUE_PROJECT_RULE_XYZ"));
    assert!(exp.dynamic_project_agents_tail.is_none());

    assert!(!ceo.shared_prefix.contains("UNIQUE_PROJECT_RULE_XYZ"));
    assert!(ceo.dynamic_project_agents_tail.as_deref().is_some_and(|s| s.contains("UNIQUE_PROJECT_RULE_XYZ")));
    assert!(!mem.shared_prefix.contains("UNIQUE_PROJECT_RULE_XYZ"));
    assert!(mem.dynamic_project_agents_tail.as_deref().is_some_and(|s| s.contains("UNIQUE_PROJECT_RULE_XYZ")));

    if let Err(e) = fs::remove_dir_all(&ws) {
        eprintln!("cleanup warning: {e}");
    }
}

#[test]
fn structured_checkpoints_fold_only_after_turn_compacted_event() {
    let cps: Vec<CheckpointData> = (1..=12)
        .map(|i| mk_cp(&format!("cp-{i}"), i as u64, &format!("summary-{i}")))
        .collect();
    // Without `turn.compacted`, all checkpoints stay expanded (no prefix churn).
    let raw = build_checkpoints_reference_message(&cps, &[]).expect("render checkpoints");
    assert!(raw.contains("purpose-cp-1"));
    assert!(raw.contains("purpose-cp-12"));

    // With `turn.compacted` anchoring through cp-2, cp-1..cp-2 fold to concise lines while cp-3..cp-12 stay expanded.
    let mut entries: Vec<JournalEntry> = (1..=12)
        .map(|i| JournalEntry {
            seq: i as u64,
            ts: "2027-01-01T00:00:00Z".to_string(),
            kind: "checkpoint".to_string(),
            data: BTreeMap::from([("checkpointId".to_string(), json!(format!("cp-{i}")))]),
            extra: BTreeMap::new(),
        })
        .collect();
    entries.push(JournalEntry {
        seq: 13,
        ts: "2027-01-01T00:00:01Z".to_string(),
        kind: "turn.compacted".to_string(),
        data: BTreeMap::from([("historyThroughId".to_string(), json!("cp-2"))]),
        extra: BTreeMap::new(),
    });
    let folded = build_checkpoints_reference_message(&cps, &entries).expect("render folded");
    assert!(folded.contains("- [cp-1] summary-1"));
    assert!(folded.contains("- [cp-2] summary-2"));
    assert!(!folded.contains("purpose-cp-1\n"));
    assert!(!folded.contains("purpose-cp-2\n"));
    assert!(folded.contains("purpose-cp-3\n"));
    assert!(folded.contains("purpose-cp-12\n"));
}

#[tokio::test]
async fn live_turn_context_retained_below_45pct_and_cleared_on_watermark_compaction_or_terminal() {
    let root = tmp_dir("live-ctx");
    let skill_dir = root.join("skills").join("demo-skill");
    fs::create_dir_all(&skill_dir).expect("mkdir skill");
    fs::write(skill_dir.join("SKILL.md"), "DEMO_SKILL_BODY").expect("write skill");
    assert!(attach_inline_skills_if_mentioned(&root, "please use $demo-skill now").contains("DEMO_SKILL_BODY"));

    let mut cfg = MiniRuntimeConfig::for_data_root(root.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt: Arc<MiniRuntime> = MiniRuntime::boot(cfg).await.expect("boot");
    let task = rt.create_task("kv".into(), "initial".into(), Some("proj-kv".into()), None).expect("task");

    let pinned = rt.declarative.snapshot();
    let req = MultiTurnRequest {
        task_id: task.task_id.clone(),
        agent_key: "proj-kv:worker".into(),
        session_id: "main".into(),
        role: "worker".into(),
        project_id: Some("proj-kv".into()),
        message: "step 1 directive".into(),
        workspace_root: Some(root.clone()),
        max_steps: 4,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(100_000),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };
    let cold = assemble_or_resume_turn_context(&rt, &pinned, &req, &root, &[]);
    assert!(!cold.resumed_warm);

    let mk_outcome = |stopped: bool, status: Option<&str>| MultiTurnOutcome {
        ok: true,
        task_id: task.task_id.clone(),
        final_reply: "ok".into(),
        backend_used: "echo".into(),
        steps_executed: 1,
        tool_calls_executed: 0,
        stopped,
        awaiting_human: false,
        frozen_for_restart: !stopped && status.is_none(),
        hit_step_limit: false,
        turn_end_status: status.map(str::to_string),
        compacted_checkpoint_id: None,
        pinned_bundle_version: pinned.version.clone(),
        pinned_bundle_revision: pinned.revision,
        policy_version: "policy-v2".into(),
        tool_schema_version: "tool-schema-v2".into(),
    };
    let mk_live = |msgs: Vec<ModelMessage>| LiveTurnContext {
        system_prefix: cold.system.full_text.clone(),
        system_shared_prefix: cold.system.shared_prefix.clone(),
        system_role_suffix: cold.system.role_suffix.clone(),
        messages: msgs,
        checkpoint_count: cold.checkpoint_count,
        seen_journal_len: cold.seen_journal_len,
        prompt_cache_key: cold.prompt_cache_key.clone(),
        role: "worker".into(),
    };

    // 1. Non-terminal below 45% (10k / 100k) -> retained & next assemble is warm!
    finalize_live_turn_context(&rt, &task.task_id, &mk_outcome(false, Some("handed_off")), mk_live(cold.messages.clone()), 10_000, 100_000, false);
    let warm = assemble_or_resume_turn_context(&rt, &pinned, &req, &root, &[]);
    assert!(warm.resumed_warm, "expected warm LiveTurnContext resume below 45% watermark");
    assert_eq!(warm.messages[0].content, cold.messages[0].content);

    // 2. Above 45% watermark (50k / 100k) -> cleared!
    finalize_live_turn_context(&rt, &task.task_id, &mk_outcome(false, Some("handed_off")), mk_live(cold.messages.clone()), 50_000, 100_000, false);
    assert!(rt.live_turn_contexts.lock().expect("lock").is_empty());

    // 3. Compaction -> cleared!
    finalize_live_turn_context(&rt, &task.task_id, &mk_outcome(false, Some("handed_off")), mk_live(cold.messages.clone()), 1_000, 100_000, true);
    assert!(rt.live_turn_contexts.lock().expect("lock").is_empty());

    // 4. Terminal completed -> cleared!
    finalize_live_turn_context(&rt, &task.task_id, &mk_outcome(false, Some("completed")), mk_live(cold.messages.clone()), 1_000, 100_000, false);
    assert!(rt.live_turn_contexts.lock().expect("lock").is_empty());

    rt.shutdown().await;
    if let Err(e) = fs::remove_dir_all(&root) {
        eprintln!("cleanup warning: {e}");
    }
}

#[test]
fn prompt_cache_key_deterministic_and_clamped_to_64_chars() {
    let short = build_prompt_cache_key(Some("proj-a"), "worker", Some("task-123"));
    assert_eq!(short, "ha-task-task-123-worker");
    let long_id = "x".repeat(120);
    let k1 = build_prompt_cache_key(Some("proj-a"), "explicit", Some(&long_id));
    let k2 = build_prompt_cache_key(Some("proj-a"), "explicit", Some(&long_id));
    assert_eq!(k1, k2);
    assert!(k1.len() <= 64);
    assert!(k1.starts_with("ha-task-"));
}

#[tokio::test]
async fn compaction_preserves_full_bp1_bp3_prefix_memory_persona_checkpoints_and_directive() {
    let root = tmp_dir("anti-amnesia");
    let mut cfg = MiniRuntimeConfig::for_data_root(root.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt: Arc<MiniRuntime> = MiniRuntime::boot(cfg).await.expect("boot");
    let task = rt.create_task("aa".into(), "keep prefix".into(), Some("proj-aa".into()), None).expect("task");

    let mk = |role: mini_config::MessageRole, content: &str, tcs: Vec<mini_config::ModelToolCall>, tc_id: Option<&str>| ModelMessage {
        role,
        content: content.to_string(),
        images: Vec::new(),
        tool_calls: tcs,
        tool_call_id: tc_id.map(str::to_string),
        extra: BTreeMap::new(),
    };
    let tc = |id: &str| mini_config::ModelToolCall {
        id: id.to_string(),
        name: "read_file".to_string(),
        arguments: json!({"path": "a.rs"}),
        extra: BTreeMap::new(),
    };

    let mut msgs = vec![
        mk(mini_config::MessageRole::System, "SYS_BP0_BP1", vec![], None),
        mk(mini_config::MessageRole::User, "<project-memory-reference>MEM</project-memory-reference>", vec![], None),
        mk(mini_config::MessageRole::User, "<persona-and-user-profile>PERSONA</persona-and-user-profile>", vec![], None),
        mk(mini_config::MessageRole::User, "<historical-checkpoints-reference>CP</historical-checkpoints-reference>", vec![], None),
        mk(mini_config::MessageRole::User, "ORIGINAL_DIRECTIVE_KEEP_ME", vec![], None),
    ];
    for i in 1..=5 {
        let id = format!("c{i}");
        msgs.push(mk(mini_config::MessageRole::Assistant, &format!("step-{i}"), vec![tc(&id)], None));
        msgs.push(mk(mini_config::MessageRole::Tool, &format!("res-{i}"), vec![], Some(&id)));
    }

    let cp_id = mini_skeleton::context_assembly::compact_messages_and_commit_checkpoint(
        &rt,
        &task.task_id,
        &mut msgs,
        5,
        180_000,
        200_000,
    )
    .expect("must compact middle turns while keeping full prefix");

    assert_eq!(msgs[0].content, "SYS_BP0_BP1");
    assert_eq!(msgs[1].content, "<project-memory-reference>MEM</project-memory-reference>");
    assert_eq!(msgs[2].content, "<persona-and-user-profile>PERSONA</persona-and-user-profile>");
    assert_eq!(msgs[3].content, "<historical-checkpoints-reference>CP</historical-checkpoints-reference>");
    assert_eq!(msgs[4].content, "ORIGINAL_DIRECTIVE_KEEP_ME");
    assert!(msgs[5].content.contains(&cp_id));
    assert_ne!(msgs[6].role, mini_config::MessageRole::Tool, "no orphan tool message");

    rt.shutdown().await;
    if let Err(e) = fs::remove_dir_all(&root) {
        eprintln!("cleanup warning: {e}");
    }
}

#[tokio::test]
async fn warm_resume_never_duplicates_original_directive_and_guards_assistant_tail() {
    let root = tmp_dir("warm-dedup");
    let mut cfg = MiniRuntimeConfig::for_data_root(root.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt: Arc<MiniRuntime> = MiniRuntime::boot(cfg).await.expect("boot");
    let task = rt.create_task("wd".into(), "original directive".into(), Some("proj-wd".into()), None).expect("task");

    let pinned = rt.declarative.snapshot();
    let req = MultiTurnRequest {
        task_id: task.task_id.clone(),
        agent_key: "proj-wd:worker".into(),
        session_id: "main".into(),
        role: "worker".into(),
        project_id: Some("proj-wd".into()),
        message: "UNIQUE_ORIG_DIRECTIVE_987".into(),
        workspace_root: Some(root.clone()),
        max_steps: 4,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(100_000),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };
    let cold = assemble_or_resume_turn_context(&rt, &pinned, &req, &root, &[]);
    let mut with_assistant_tail = cold.messages.clone();
    with_assistant_tail.push(ModelMessage {
        role: mini_config::MessageRole::Assistant,
        content: "partial assistant turn".into(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        extra: BTreeMap::new(),
    });
    rt.live_turn_contexts.lock().expect("lock").insert(
        task.task_id.clone(),
        LiveTurnContext {
            system_prefix: cold.system.full_text.clone(),
            system_shared_prefix: cold.system.shared_prefix.clone(),
            system_role_suffix: cold.system.role_suffix.clone(),
            messages: with_assistant_tail,
            checkpoint_count: cold.checkpoint_count,
            seen_journal_len: cold.seen_journal_len,
            prompt_cache_key: cold.prompt_cache_key.clone(),
            role: "worker".into(),
        },
    );

    let warm = assemble_or_resume_turn_context(&rt, &pinned, &req, &root, &[]);
    assert!(warm.resumed_warm);
    let dup_count = warm
        .messages
        .iter()
        .filter(|m| m.content.contains("UNIQUE_ORIG_DIRECTIVE_987"))
        .count();
    assert_eq!(dup_count, 1, "original directive must not be duplicated on warm resume");
    assert_eq!(
        warm.messages.last().map(|m| m.role),
        Some(mini_config::MessageRole::User),
        "warm resume must not end with assistant message"
    );
    assert!(warm.messages.last().is_some_and(|m| m.content.contains("[Wakeup]")));

    rt.shutdown().await;
    if let Err(e) = fs::remove_dir_all(&root) {
        eprintln!("cleanup warning: {e}");
    }
}

#[tokio::test]
async fn checkpoint_op_save_appends_journal_entry_and_updates_active_checkpoint_id() {
    let root = tmp_dir("cp-save-journal");
    let mut cfg = MiniRuntimeConfig::for_data_root(root.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt: Arc<MiniRuntime> = MiniRuntime::boot(cfg).await.expect("boot");
    let task = rt.create_task("cp".into(), "save cp test".into(), Some("proj-cp".into()), None).expect("task");

    let ctx = mini_skeleton::ToolExecContext {
        task_id: task.task_id.clone(),
        agent_key: "proj-cp:worker".into(),
        project_id: Some("proj-cp".into()),
        workspace_root: root.clone(),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::ToolRuntimeHooks>,
    };
    let res = mini_skeleton::execute_tool_v2(
        "checkpoint.op",
        &json!({ "op": "save", "summary": "stage done", "purpose": "goal A", "process": "step 1", "result": "ok", "turnCount": 3 }),
        &ctx,
    )
    .await;
    assert!(res.ok, "checkpoint.op save failed: {:?}", res.output);
    let cp_id = res.output["checkpoint"]["checkpointId"].as_str().expect("cp id").to_string();

    let cps = rt.store.list_checkpoints(&task.task_id).expect("list cps");
    assert_eq!(cps.len(), 1);
    let journal = rt.store.read_journal(&task.task_id).expect("journal");
    assert!(journal.records.iter().any(|e| e.kind == "checkpoint" && e.data.get("checkpointId").and_then(|v| v.as_str()) == Some(&cp_id)));
    let snap_task = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("snap task");
    assert_eq!(snap_task.extra.get("activeCheckpointId").and_then(|v| v.as_str()), Some(cp_id.as_str()));

    rt.shutdown().await;
    if let Err(e) = fs::remove_dir_all(&root) {
        eprintln!("cleanup warning: {e}");
    }
}

#[tokio::test]
async fn empty_directive_queued_task_resolves_steered_directive_for_dispatch() {
    let root = tmp_dir("empty-dir");
    let mut cfg = MiniRuntimeConfig::for_data_root(root.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt: Arc<MiniRuntime> = MiniRuntime::boot(cfg).await.expect("boot");
    let task_steer = rt.create_task("fallback title".into(), String::new(), Some("proj-ed".into()), None).expect("task1");
    rt.store
        .append_journal_entry(
            &task_steer.task_id,
            "task.steered",
            BTreeMap::from([("message".to_string(), json!("STEERED_DIRECTIVE_BODY"))]),
        )
        .expect("append steer");
    let resolved_steer = mini_skeleton::context_assembly::resolve_effective_task_directive(&rt, &task_steer);
    assert_eq!(resolved_steer.as_deref(), Some("STEERED_DIRECTIVE_BODY"));

    let task_title = rt.create_task("TITLE_FALLBACK_ONLY".into(), String::new(), Some("proj-ed".into()), None).expect("task2");
    let resolved_title = mini_skeleton::context_assembly::resolve_effective_task_directive(&rt, &task_title);
    assert_eq!(resolved_title.as_deref(), Some("TITLE_FALLBACK_ONLY"));

    rt.shutdown().await;
    if let Err(e) = fs::remove_dir_all(&root) {
        eprintln!("cleanup warning: {e}");
    }
}

#[tokio::test]
async fn local_kv_prefix_telemetry_reports_stable_and_detects_unexpected_bp_shift() {
    let root = tmp_dir("kv-telemetry");
    let mut cfg = MiniRuntimeConfig::for_data_root(root.clone());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt: Arc<MiniRuntime> = MiniRuntime::boot(cfg).await.expect("boot");
    let task = rt.create_task("kvtel".into(), "check prefix".into(), Some("proj-kt".into()), None).expect("task");

    let mk_digest = |bp1: &str, bp3: &str| mini_skeleton::context_assembly::LocalKvPrefixDigest {
        bp1_hash: bp1.to_string(),
        bp2_hash: "tools-v1".to_string(),
        bp3_hash: bp3.to_string(),
        prompt_cache_key: "ha-task-1-worker".to_string(),
        resumed_warm: true,
        directive_present: true,
    };

    mini_skeleton::context_assembly::record_local_kv_prefix_check(&rt, &task.task_id, &mk_digest("sys-v1", "cp-v1"), false);
    mini_skeleton::context_assembly::record_local_kv_prefix_check(&rt, &task.task_id, &mk_digest("sys-v1", "cp-v1"), false);
    let t1 = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("t1");
    assert_eq!(t1.extra["localKvPrefix"]["localPrefixStable"], json!(true));
    assert_eq!(t1.extra["localKvPrefix"]["localPrefixShifts"], json!(0));
    assert_eq!(t1.extra["localKvPrefix"]["checks"], json!(2));

    // Unexpected BP1 change without compaction -> shift!
    mini_skeleton::context_assembly::record_local_kv_prefix_check(&rt, &task.task_id, &mk_digest("sys-v2", "cp-v1"), false);
    let t2 = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("t2");
    assert_eq!(t2.extra["localKvPrefix"]["localPrefixStable"], json!(false));
    assert_eq!(t2.extra["localKvPrefix"]["localPrefixShifts"], json!(1));

    // Intentional compaction changing BP3 -> compactions increments, shifts does NOT increase!
    mini_skeleton::context_assembly::record_local_kv_prefix_check(&rt, &task.task_id, &mk_digest("sys-v2", "cp-v2"), true);
    let t3 = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("t3");
    assert_eq!(t3.extra["localKvPrefix"]["compactions"], json!(1));
    assert_eq!(t3.extra["localKvPrefix"]["localPrefixShifts"], json!(1));

    rt.shutdown().await;
    if let Err(e) = fs::remove_dir_all(&root) {
        eprintln!("cleanup warning: {e}");
    }
}

#[test]
fn agents_md_and_skills_are_never_hard_truncated_and_show_ontology_triggers() {
    let ws = tmp_dir("no-trunc");
    let end_agents = "END_OF_FULL_AGENTS_MD_MARKER_999";
    let end_skill = "END_OF_FULL_SKILL_MD_MARKER_888";
    let long_agents = format!("{}\n{end_agents}", "A".repeat(12_500));
    fs::write(ws.join("AGENTS.md"), &long_agents).expect("write long AGENTS.md");

    let skill_dir = ws.join("skills").join("long-skill");
    fs::create_dir_all(&skill_dir).expect("mkdir skill");
    let long_skill = format!("{}\n{end_skill}", "S".repeat(8_500));
    fs::write(skill_dir.join("SKILL.md"), &long_skill).expect("write long SKILL.md");

    let decl = mini_skeleton::DeclarativeHost::boot(ws.clone()).expect("decl boot");
    let snap = decl.snapshot();
    let worker = assemble_role_system_prompt(&snap, "worker", "p:worker", &ws, &ws, &[]);
    assert!(
        worker.shared_prefix.contains(end_agents),
        "project AGENTS.md must not be hard truncated"
    );
    assert!(
        worker.role_suffix.contains("## Action Selection (Ontology Triggers)"),
        "role prompt must include Ontology trigger table"
    );
    assert!(
        worker.role_suffix.contains("(Writing or refactoring logic)"),
        "available skills must include Ontology trigger hints"
    );

    let attached = attach_inline_skills_if_mentioned(&ws, "apply $long-skill");
    assert!(
        attached.contains(end_skill),
        "inline SKILL.md must not be hard truncated"
    );

    if let Err(e) = fs::remove_dir_all(&ws) {
        eprintln!("cleanup warning: {e}");
    }
}
