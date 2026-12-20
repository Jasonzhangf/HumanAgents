    use super::*;

    fn mk_journal(seq: u64, kind: &str, ts: &str, data: Value) -> JournalEntry {
        let map = data
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        JournalEntry {
            seq,
            ts: ts.to_string(),
            kind: kind.to_string(),
            data: map,
        }
    }

    #[test]
    fn chat_journal_fold_chip_applies_session_boundary_rollback_and_cold_window() {
        let raw = vec![
            mk_journal(1, "chat.message", "2026-12-16T00:00:00Z", json!({"role":"user","content":"old"})),
            mk_journal(2, "chat.session_new", "2026-12-16T00:01:00Z", json!({"sessionId":"s2"})),
            mk_journal(3, "chat.message", "2026-12-16T00:02:00Z", json!({"role":"user","content":"m1"})),
            mk_journal(4, "chat.message", "2026-12-16T00:03:00Z", json!({"role":"assistant","content":"r1"})),
            mk_journal(5, "chat.message", "2026-12-16T00:04:00Z", json!({"role":"user","content":"m2"})),
            mk_journal(6, "chat.rollback", "2026-12-16T00:05:00Z", json!({"beforeSeq": 5})),
        ];
        let custom_policy = ChatFoldAndRollbackPolicyTable {
            folded_tail_window: 2,
            chat_cache_capacity: 16,
            mirrored_input_window_ms: 5_000,
        };
        let ctx = ChatJournalFoldPlanContext {
            raw_entries: &raw,
            policy: &custom_policy,
        };
        let snap = s11_chat_journal_fold_and_dedupe_plan()
            .run(
                &ctx,
                ChatJournalFoldPlanRequest {
                    before_seq_cutoff: None,
                    apply_tail_window: true,
                },
            )
            .expect("chat fold chip succeeds");
        assert_eq!(snap.total_effective_len, 3); // seq 2, 3, 4
        assert_eq!(snap.tail_entries.len(), 2); // cold window=2 keeps seq 3, 4
        assert_eq!(snap.first_seq, 3);
        assert_eq!(snap.latest_seq, 4);
        assert_eq!(snap.latest_rollback_seq, 6);
        assert_eq!(
            snap.session_boundary_ts.as_deref(),
            Some("2026-12-16T00:01:00Z")
        );
    }

    #[test]
    fn session_rollback_chip_validates_role_inherits_provider_and_rewinds_mirrored_input() {
        let entries = vec![
            mk_journal(
                1,
                "chat.message",
                "2026-12-16T01:00:00Z",
                json!({"role":"user","content":"keep","providerId":"prov-1"}),
            ),
            mk_journal(
                2,
                "chat.message",
                "2026-12-16T01:05:00Z",
                json!({"role":"user","content":"rerun-me","providerId":"prov-entry","taskId":"t-2"}),
            ),
            mk_journal(
                3,
                "chat.message",
                "2026-12-16T01:06:00Z",
                json!({"role":"assistant","content":"drop-me","taskId":"t-sub"}),
            ),
        ];
        let owned = vec![
            ("t-main".to_string(), "2026-12-16T00:50:00Z".to_string(), true),
            ("t-sub".to_string(), "2026-12-16T01:01:00Z".to_string(), false),
        ];
        let tasks = HashMap::new();
        let ctx = SessionRollbackPlanContext {
            effective_entries: &entries,
            prevalidated_target: None,
            explicit_input: Some("  edited question  "),
            explicit_provider_id: None,
            explicit_images: &[],
            all_tasks: &tasks,
            owned_tasks: &owned,
        };
        let plan = s11_session_rollback_and_rerun_plan()
            .run(
                &ctx,
                SessionRollbackPlanRequest {
                    seq: 2,
                    require_user_role: true,
                },
            )
            .expect("rollback chip succeeds");
        assert_eq!(plan.kept_count, 1);
        assert_eq!(plan.inherited_provider.as_deref(), Some("prov-entry"));
        assert_eq!(plan.trimmed_rerun_input.as_deref(), Some("edited question"));
        assert_eq!(plan.initial_archive_task_ids, vec!["t-sub".to_string()]);
        assert_eq!(plan.shared_main_rewind_task_ids, vec!["t-main".to_string()]);

        // Mirrored task.input 200ms before cutoff + task.reopened is popped cleanly
        let main_journal = vec![
            mk_journal(1, "task.created", "2026-12-16T00:50:00Z", json!({})),
            mk_journal(2, "task.reopened", "2026-12-16T01:04:59.700Z", json!({})),
            mk_journal(
                3,
                "task.input",
                "2026-12-16T01:04:59.800Z",
                json!({"rawUserText":"rerun-me"}),
            ),
            mk_journal(4, "model.text", "2026-12-16T01:05:02Z", json!({"text":"later"})),
        ];
        let rewound = rewind_shared_main_journal_entries(
            main_journal,
            "2026-12-16T01:05:00Z",
            "rerun-me",
            5_000,
        );
        assert_eq!(rewound.len(), 1);
        assert_eq!(rewound[0].kind, "task.created");
    }

    #[test]
    fn session_live_repro_whitebox_last_step_must_not_lose_intent_or_object() {
        use crate::subjects::s11_session_live_projection::{
            advance_task_live_tool_step, s11_live_tool_step_plan, LiveToolStepPlanContext,
            LiveToolStepPlanRequest,
        };
        let mut args = BTreeMap::new();
        args.insert(
            "path".to_string(),
            json!("crates/ha-runtime/src/projection.rs"),
        );
        args.insert("purpose".to_string(), json!("核查 liveStats 字段结构"));
        let call = ha_types::ToolCall {
            call_id: "repro-1".into(),
            name: "read_file".into(),
            arguments: args,
        };
        let ctx = LiveToolStepPlanContext {
            call: &call,
            parsed_shell: None,
            semantic: None,
            output: Some("line1\nline2"),
            event_ts: "2026-12-18T00:00:00Z",
        };
        let out = s11_live_tool_step_plan()
            .run(
                &ctx,
                LiveToolStepPlanRequest {
                    phase: ha_types::LiveToolPhase::Ok,
                    duration_ms: Some(12),
                    step_label_max_chars: 120,
                },
            )
            .expect("live tool step chip");
        let mut stats = TaskLiveStats::default();
        advance_task_live_tool_step(&mut stats, out.step, 3, 120, &out.formatted_label);
        let v = serde_json::to_value(&stats).unwrap();
        assert_eq!(v["recentTools"][0]["intent"].as_str(), Some("核查 liveStats 字段结构"));
        assert_eq!(v["recentTools"][0]["target"].as_str(), Some("src/projection.rs"));
    }
