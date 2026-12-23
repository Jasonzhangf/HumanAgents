use ha_operators::inbox_op::sort_inbox_items;
use ha_operators::patrol_pool_op::{
    clamp_silence_secs, compute_fingerprint, normalize_patrol_dedup_key, parse_severity,
    MAX_PATROL_SILENCE_SECS, MIN_PATROL_SILENCE_SECS,
};
use ha_operators::project_center_op::{
    evaluate_urgent_action_guidance, UrgentHandlerKind, UrgentItemKind,
};
use ha_types::{AgentInboxItem, InboxCategory, InboxItemStatus, InboxPriority};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

fn mk_inbox(
    id: &str,
    status: InboxItemStatus,
    priority: InboxPriority,
    category: InboxCategory,
) -> AgentInboxItem {
    AgentInboxItem {
        id: id.into(),
        target_agent_key: "proj:explicit".into(),
        project_id: Some("proj".into()),
        category,
        priority,
        status,
        title: id.into(),
        summary: String::new(),
        source: "test".into(),
        dedupe_key: None,
        ref_task_id: None,
        ref_ticket_id: None,
        claimed_by_task_id: None,
        claimed_at: None,
        created_at: "2026-12-09T00:00:00Z".into(),
        updated_at: "2026-12-09T00:00:00Z".into(),
    }
}

#[test]
fn z2z_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/codec_openai_chat.rs",
        "src/inbox_op.rs",
        "src/patrol_pool_op.rs",
        "src/subjects/s11_project_center/project_center_op/urgent_guidance.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2z_inbox_priority_ordering_preserved() {
    let mut items = vec![
        mk_inbox("done-p0", InboxItemStatus::Done, InboxPriority::P0, InboxCategory::Resource),
        mk_inbox("q-p2", InboxItemStatus::Queued, InboxPriority::P2, InboxCategory::Task),
        mk_inbox("q-p0-watch", InboxItemStatus::Queued, InboxPriority::P0, InboxCategory::Watchdog),
        mk_inbox("q-p0-res", InboxItemStatus::Queued, InboxPriority::P0, InboxCategory::Resource),
        mk_inbox("c-p0-res", InboxItemStatus::Claimed, InboxPriority::P0, InboxCategory::Resource),
    ];
    sort_inbox_items(&mut items);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["q-p0-res", "q-p0-watch", "q-p2", "c-p0-res", "done-p0"]);
}

#[test]
fn z2z_patrol_severity_and_urgent_guidance_preserved() {
    assert_eq!(parse_severity(Some("  critical ")), InboxPriority::P0);
    assert_eq!(parse_severity(Some("p0")), InboxPriority::P0);
    assert_eq!(parse_severity(Some("HIGH")), InboxPriority::P1);
    assert_eq!(parse_severity(Some("P2")), InboxPriority::P2);
    assert_eq!(parse_severity(Some("low")), InboxPriority::P3);
    assert_eq!(parse_severity(Some("unknown")), InboxPriority::P2);
    assert_eq!(parse_severity(None), InboxPriority::P2);
    assert_eq!(clamp_silence_secs(10), MIN_PATROL_SILENCE_SECS);
    assert_eq!(clamp_silence_secs(999_999_999), MAX_PATROL_SILENCE_SECS);
    assert_eq!(normalize_patrol_dedup_key(Some("  ")), "default");
    assert_eq!(normalize_patrol_dedup_key(Some(" k1 ")), "k1");
    assert_eq!(
        compute_fingerprint("alert", InboxPriority::P1, "  disk   full  ", None),
        "alert:P1:disk full"
    );
    assert_eq!(
        compute_fingerprint("alert", InboxPriority::P1, "ignored", Some(" fp-1 ")),
        "fp-1"
    );

    assert_eq!(UrgentItemKind::from_str_loose(" Ask_User "), Some(UrgentItemKind::AskUser));
    assert_eq!(UrgentItemKind::from_str_loose("failed"), Some(UrgentItemKind::Failed));
    assert_eq!(UrgentItemKind::from_str_loose("bogus"), None);
    assert_eq!(UrgentHandlerKind::Human.as_str(), "human");
    assert_eq!(UrgentHandlerKind::Agent.as_str(), "agent");
    let row = evaluate_urgent_action_guidance(UrgentItemKind::DeadUpstream).unwrap();
    assert_eq!(row.handler_kind, UrgentHandlerKind::Agent);
    assert!(row.read_only);
}
