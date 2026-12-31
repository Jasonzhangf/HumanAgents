//! Blackbox verification for Wave 2 Batch 3 (`ha-runtime` G15 protocol & wire table burn-down).
//!
//! Exercises `KernelRuntime` chat session creation/search filters, pending memory journal
//! compaction, and `@table:protocols` rules in `ha_operators::runtime_wire_op`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::runtime_wire_op::{
    classify_auto_recovery_wave_journal_kind, classify_local_browser_backend,
    classify_swarm_member_alias_bucket, classify_trailing_retry_journal_kind,
    inbox_status_filter_includes_done, is_android_global_key_a11y_action,
    is_android_power_or_sleep_key_wire, is_chat_reset_boundary_journal_kind,
    is_checkpoint_human_input_source, is_checkpoint_steering_followup_source,
    is_empty_or_human_principal_key, is_exact_binary_relay_content_type,
    is_file_hub_transfer_action, is_file_sync_transfer_action, is_generated_image_file_ext,
    is_non_git_fingerprint_ignored_dir, is_one_strike_revoke_outcome_wire,
    is_plugin_discovery_reserved_dir, is_read_file_info_tool, is_resource_ledger_tracked_tool,
    is_responses_image_terminal_event, is_reviewer_turn_boundary_journal_kind,
    is_swarm_board_leader_like_mention, is_swarm_board_role_mention_token,
    is_swarm_read_transcript_journal_kind, is_task_inspect_step_journal_kind,
    is_task_recovery_attempt_journal_kind, is_tech_master_lineage_overridable_role_key,
    is_terminal_intake_stage_wire, is_tool_invocation_journal_kind,
    is_truthy_user_correction_wire, is_turn_execution_journal_kind,
    is_zterm_file_hub_sse_event, is_zterm_tunnel_forwarded_header,
    lookup_android_key_global_action_wire, parse_charter_read_scope_wire,
    parse_chat_session_search_state_wire, parse_chat_session_sub_override_wire,
    parse_compaction_transcript_journal_kind, parse_inbox_list_status_filter,
    parse_markdown_update_mode_wire, parse_mcp_events_manage_action,
    parse_memory_propose_scope_wire, parse_pending_memory_journal_kind,
    parse_user_habits_target_wire, parse_vscreen_act_sub_action, parse_wasm_operator_export_wire,
    parse_zterm_relay_peer_signal_kind, task_input_source_flag_key, AutoRecoveryWaveJournalKind,
    CharterReadScopeWire, ChatSessionSearchStateFilter, CompactionTranscriptJournalKind,
    InboxListStatusFilter, LocalBrowserBackendKind, MarkdownUpdateModeWire,
    McpEventsManageAction, MemoryProposeScopeWire, PendingMemoryJournalKind,
    SwarmMemberAliasBucket, TrailingRetryJournalKind, UserHabitsTargetKind, VScreenActSubAction,
    WasmOperatorExportKind, ZTermRelayPeerSignalKind,
};
use ha_runtime::KernelRuntime;
use ha_types::MemoryTargetScope;

#[test]
fn wave2_batch3_kernel_runtime_session_and_memory_flows_are_table_mediated() {
    let tmp = tempfile::Builder::new()
        .prefix("ha-wave2-batch3-")
        .tempdir_in(ha_types::test_tmp_root())
        .expect("create tempdir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path().to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);

    // 1. Chat session creation kind overrides (`sub`/`side` vs `new`/`session`) & state search
    let sub_err = rt
        .create_chat_session("proj-alpha:explicit", Some("Alpha Sub Session"), Some("SIDE"))
        .expect_err("explicit role forbids sub/side session override");
    assert!(sub_err.to_string().contains("子会话"));

    let main_rec_1 = rt
        .create_chat_session("proj-alpha:explicit", Some("Alpha Primary Session 1"), Some("new"))
        .expect("create primary session 1");
    assert!(!main_rec_1.is_sub_session);

    let main_rec_2 = rt
        .create_chat_session(
            "proj-alpha:explicit",
            Some("Alpha Primary Session 2"),
            Some("SESSION"),
        )
        .expect("create primary session 2");
    assert!(!main_rec_2.is_sub_session);

    let history_hits = rt.search_chat_sessions("Alpha", Some("proj-alpha"), "HISTORY", false, 20);
    assert_eq!(history_hits["state"], "history");
    let history_arr = history_hits["hits"]
        .as_array()
        .expect("search_chat_sessions hits array");
    assert!(history_arr.len() >= 2);

    let active_hits = rt.search_chat_sessions("Alpha", Some("proj-alpha"), "active", false, 20);
    assert_eq!(active_hits["state"], "active");
    let active_arr = active_hits["hits"]
        .as_array()
        .expect("search_chat_sessions active hits array");
    assert!(active_arr.is_empty());

    // 2. Pending memory proposal + settlement + journal compaction + markdown update modes
    let ws_dir = tmp.path().join("alpha-ws");
    std::fs::create_dir_all(&ws_dir).expect("create workspace dir");
    let ws = rt.create_workspace_with_machine("Alpha", ws_dir.to_str().expect("ws path"), None, None);
    let proj_id = ws.projects[0].id.clone();
    let proposed = rt.propose_memory_for_approval(
        MemoryTargetScope::ProjectMemory,
        Some(&proj_id),
        None,
        "Wave2 Batch3 Rule",
        "Always route protocol wire strings through @table:protocols.",
    )
    .expect("propose memory for approval");
    assert!(rt.resolve_pending_memory(&proposed.id, true));
    let (expired, _pruned) = rt.expire_and_compact_pending_memories(chrono::Utc::now());
    assert_eq!(expired, 0);

    let habits_path = rt
        .update_user_habits_md("append", Some("通用工程与沟通习惯"), "- 优先查表驱动")
        .expect("append user habits");
    let (_, habits_body) = rt.read_user_habits_md();
    assert!(habits_path.exists());
    assert!(habits_body.contains("优先查表驱动"));
}

#[test]
fn wave2_batch3_runtime_wire_protocol_tables_cover_all_runtime_discriminators() {
    assert_eq!(
        classify_local_browser_backend("ego-browser"),
        LocalBrowserBackendKind::EgoBrowser
    );
    assert_eq!(
        classify_local_browser_backend("android-webview"),
        LocalBrowserBackendKind::AndroidWebview
    );
    assert_eq!(
        classify_local_browser_backend("chrome-cdp"),
        LocalBrowserBackendKind::ChromeCdp
    );

    assert_eq!(parse_chat_session_sub_override_wire(Some("sub")), Some(true));
    assert_eq!(parse_chat_session_sub_override_wire(Some("SESSION")), Some(false));
    assert_eq!(
        parse_chat_session_search_state_wire("history"),
        ChatSessionSearchStateFilter::History
    );
    assert!(is_non_git_fingerprint_ignored_dir("target"));

    assert!(inbox_status_filter_includes_done(Some("DONE")));
    assert_eq!(
        parse_inbox_list_status_filter("active"),
        InboxListStatusFilter::Active
    );
    assert!(is_checkpoint_human_input_source(Some("user_followup")));
    assert!(is_checkpoint_steering_followup_source(Some("user_followup")));
    assert!(is_swarm_read_transcript_journal_kind("checkpoint.rollback"));

    assert_eq!(
        parse_memory_propose_scope_wire("erp_skill"),
        MemoryProposeScopeWire::RetiredErpSkill
    );
    assert_eq!(
        parse_user_habits_target_wire("memory"),
        Some(UserHabitsTargetKind::Memory)
    );
    assert_eq!(
        parse_charter_read_scope_wire("directory"),
        Some(CharterReadScopeWire::Directory)
    );

    assert!(is_file_hub_transfer_action("pull"));
    assert!(is_file_sync_transfer_action("publish"));
    assert_eq!(
        parse_mcp_events_manage_action("pause"),
        Some(McpEventsManageAction::Pause)
    );
    assert!(is_truthy_user_correction_wire("true"));
    assert!(is_one_strike_revoke_outcome_wire("stopped"));
    assert!(is_task_recovery_attempt_journal_kind("task.queued"));
    assert!(is_task_inspect_step_journal_kind("task.blocked"));
    assert_eq!(task_input_source_flag_key("steer"), Some("isSteer"));
    assert!(is_empty_or_human_principal_key("user"));
    assert!(is_generated_image_file_ext("jpg"));
    assert!(is_responses_image_terminal_event("response.done"));
    assert!(is_terminal_intake_stage_wire("failed"));

    assert_eq!(
        parse_pending_memory_journal_kind("memory.removed"),
        Some(PendingMemoryJournalKind::Removed)
    );
    assert_eq!(
        parse_markdown_update_mode_wire(""),
        Some(MarkdownUpdateModeWire::Append)
    );
    assert_eq!(lookup_android_key_global_action_wire("223"), Some("lock_screen"));
    assert!(is_android_power_or_sleep_key_wire("POWER"));
    assert!(is_android_global_key_a11y_action("global_action"));
    assert_eq!(
        parse_vscreen_act_sub_action("set_text"),
        Some(VScreenActSubAction::SetText)
    );

    assert_eq!(
        classify_auto_recovery_wave_journal_kind("task.failed"),
        Some(AutoRecoveryWaveJournalKind::TaskError)
    );
    assert!(is_turn_execution_journal_kind("tool.call"));
    assert_eq!(
        classify_trailing_retry_journal_kind("tool.result"),
        Some(TrailingRetryJournalKind::HealthyProgress)
    );
    assert!(is_plugin_discovery_reserved_dir("run"));
    assert_eq!(
        parse_wasm_operator_export_wire("memory"),
        Some(WasmOperatorExportKind::Memory)
    );
    assert!(is_tech_master_lineage_overridable_role_key("implicit"));
    assert!(is_chat_reset_boundary_journal_kind("chat.session_new"));
    assert!(is_swarm_board_role_mention_token("auditor"));
    assert_eq!(
        classify_swarm_member_alias_bucket("reviewer"),
        SwarmMemberAliasBucket::Reviewer
    );
    assert!(is_swarm_board_leader_like_mention("leader"));
    assert!(is_reviewer_turn_boundary_journal_kind("task.started"));
    assert_eq!(
        parse_compaction_transcript_journal_kind("model.text"),
        Some(CompactionTranscriptJournalKind::ModelText)
    );
    assert!(is_resource_ledger_tracked_tool("edit_file"));
    assert!(is_read_file_info_tool("read_file"));
    assert!(is_tool_invocation_journal_kind("tool.result"));
    assert!(is_exact_binary_relay_content_type("application/pdf"));
    assert!(is_zterm_file_hub_sse_event("file_hub_item_removed"));
    assert!(is_zterm_tunnel_forwarded_header("if-none-match"));
    assert_eq!(
        parse_zterm_relay_peer_signal_kind("ha-http-req"),
        Some(ZTermRelayPeerSignalKind::HaHttpReq)
    );
}
