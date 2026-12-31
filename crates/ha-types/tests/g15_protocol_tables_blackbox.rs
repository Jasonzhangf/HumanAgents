use ha_types::{
    is_blocking_bug_severity, normalize_bug_severity, BugKind, BugStatus, DeliveryOutcome,
    GoalPatchMode, InboxCategory, InboxPriority, InteractiveMode, McpEventDeliveryMode,
    TaskCategory, TaskKind, UpgradeInboxStatus,
};

#[test]
fn identity_inbox_priority_and_category_aliases_and_defaults() {
    for raw in ["p0", "P0", " critical ", "URGENT"] {
        assert_eq!(InboxPriority::from_str_loose(raw), InboxPriority::P0, "{raw}");
    }
    for raw in ["p1", "P1", " high ", "HIGH"] {
        assert_eq!(InboxPriority::from_str_loose(raw), InboxPriority::P1, "{raw}");
    }
    for raw in ["p3", "P3", " low ", "LOW"] {
        assert_eq!(InboxPriority::from_str_loose(raw), InboxPriority::P3, "{raw}");
    }
    for raw in ["", "p2", "medium", "unknown"] {
        assert_eq!(InboxPriority::from_str_loose(raw), InboxPriority::P2, "{raw}");
    }

    for raw in ["resource", "RESOURCE", " infra "] {
        assert_eq!(InboxCategory::from_str_loose(raw), InboxCategory::Resource, "{raw}");
    }
    for raw in ["approval", "escalation", " ESCALATION "] {
        assert_eq!(InboxCategory::from_str_loose(raw), InboxCategory::Approval, "{raw}");
    }
    for raw in ["memory", " Memory "] {
        assert_eq!(InboxCategory::from_str_loose(raw), InboxCategory::Memory, "{raw}");
    }
    for raw in ["watchdog", "monitor", " MONITOR "] {
        assert_eq!(InboxCategory::from_str_loose(raw), InboxCategory::Watchdog, "{raw}");
    }
    for raw in ["", "task", "other"] {
        assert_eq!(InboxCategory::from_str_loose(raw), InboxCategory::Task, "{raw}");
    }
}

#[test]
fn mcp_event_delivery_mode_wire_aliases_and_none() {
    for raw in ["push", "PUSH", " stream ", "Stream"] {
        assert_eq!(
            McpEventDeliveryMode::from_wire_str(raw),
            Some(McpEventDeliveryMode::Push),
            "{raw}"
        );
    }
    assert_eq!(McpEventDeliveryMode::from_wire_str("poll"), Some(McpEventDeliveryMode::Poll));
    assert_eq!(
        McpEventDeliveryMode::from_wire_str(" WEBHOOK "),
        Some(McpEventDeliveryMode::Webhook)
    );
    assert_eq!(McpEventDeliveryMode::from_wire_str(""), None);
    assert_eq!(McpEventDeliveryMode::from_wire_str("sse"), None);
}

#[test]
fn upgrade_inbox_status_wire_is_case_sensitive() {
    assert_eq!(
        UpgradeInboxStatus::parse_wire("pendingApproval"),
        Some(UpgradeInboxStatus::PendingApproval)
    );
    assert_eq!(
        UpgradeInboxStatus::parse_wire(" pending_approval "),
        Some(UpgradeInboxStatus::PendingApproval)
    );
    assert_eq!(UpgradeInboxStatus::parse_wire("approved"), Some(UpgradeInboxStatus::Approved));
    assert_eq!(UpgradeInboxStatus::parse_wire("inProgress"), Some(UpgradeInboxStatus::InProgress));
    assert_eq!(UpgradeInboxStatus::parse_wire("in_progress"), Some(UpgradeInboxStatus::InProgress));
    assert_eq!(
        UpgradeInboxStatus::parse_wire("rehearsalPassed"),
        Some(UpgradeInboxStatus::RehearsalPassed)
    );
    assert_eq!(
        UpgradeInboxStatus::parse_wire("rehearsal_passed"),
        Some(UpgradeInboxStatus::RehearsalPassed)
    );
    assert_eq!(UpgradeInboxStatus::parse_wire("completed"), Some(UpgradeInboxStatus::Completed));
    assert_eq!(UpgradeInboxStatus::parse_wire("rejected"), Some(UpgradeInboxStatus::Rejected));
    // Must stay case-sensitive.
    assert_eq!(UpgradeInboxStatus::parse_wire("PENDINGAPPROVAL"), None);
    assert_eq!(UpgradeInboxStatus::parse_wire("Approved"), None);
    assert_eq!(UpgradeInboxStatus::parse_wire("unknown"), None);
    assert_eq!(UpgradeInboxStatus::parse_wire(""), None);
}

#[test]
fn task_protocol_parsers_cover_all_aliases_and_defaults() {
    assert_eq!(TaskCategory::parse_loose(" STANDARD "), Some(TaskCategory::Standard));
    for raw in ["design_member", "designmember", "DESIGN"] {
        assert_eq!(TaskCategory::parse_loose(raw), Some(TaskCategory::DesignMember), "{raw}");
    }
    for raw in ["deep_audit", "deepaudit"] {
        assert_eq!(TaskCategory::parse_loose(raw), Some(TaskCategory::DeepAudit), "{raw}");
    }
    for raw in ["memory_audit", "memoryaudit"] {
        assert_eq!(TaskCategory::parse_loose(raw), Some(TaskCategory::MemoryAudit), "{raw}");
    }
    for raw in ["system_diagnostic", "systemdiagnostic"] {
        assert_eq!(TaskCategory::parse_loose(raw), Some(TaskCategory::SystemDiagnostic), "{raw}");
    }
    for raw in ["system_notice", "systemnotice"] {
        assert_eq!(TaskCategory::parse_loose(raw), Some(TaskCategory::SystemNotice), "{raw}");
    }
    for raw in ["wakeup_relay", "wakeuprelay"] {
        assert_eq!(TaskCategory::parse_loose(raw), Some(TaskCategory::WakeupRelay), "{raw}");
    }
    assert_eq!(TaskCategory::parse_loose("other"), None);

    assert_eq!(InteractiveMode::parse_wire(None), Ok(None));
    assert_eq!(InteractiveMode::parse_wire(Some("   ")), Ok(None));
    assert_eq!(
        InteractiveMode::parse_wire(Some(" TECH_MASTER ")),
        Ok(Some(InteractiveMode::TechMaster))
    );
    assert_eq!(
        InteractiveMode::parse_wire(Some("INVALID_Mode")),
        Err("invalid interactiveMode: invalid_mode".to_string())
    );
    assert_eq!(InteractiveMode::parse_loose(" tech_master "), Some(InteractiveMode::TechMaster));
    assert_eq!(InteractiveMode::parse_loose("TECH_MASTER"), Some(InteractiveMode::TechMaster));
    assert_eq!(InteractiveMode::parse_loose("normal"), None);

    for raw in ["simple", "simple_task", "simple-task", "DISCUSSION"] {
        assert_eq!(TaskKind::parse_loose(raw), Some(TaskKind::Simple), "{raw}");
    }
    for raw in ["fast", "small", "minor", "quick"] {
        assert_eq!(TaskKind::parse_loose(raw), Some(TaskKind::Fast), "{raw}");
    }
    for raw in ["search", "research", "readonly", "audit"] {
        assert_eq!(TaskKind::parse_loose(raw), Some(TaskKind::Search), "{raw}");
    }
    for raw in ["coding", "dev", "code", "implement", "refactor", "feature"] {
        assert_eq!(TaskKind::parse_loose(raw), Some(TaskKind::Coding), "{raw}");
    }
    for raw in ["debug", "fix", "bugfix", "bug"] {
        assert_eq!(TaskKind::parse_loose(raw), Some(TaskKind::Debug), "{raw}");
    }
    assert_eq!(TaskKind::parse_loose(" WORK "), Some(TaskKind::Work));
    assert_eq!(TaskKind::parse_loose("unknown"), None);

    for raw in ["investigated_only", "investigatedonly"] {
        assert_eq!(
            DeliveryOutcome::parse_loose(raw),
            Some(DeliveryOutcome::InvestigatedOnly),
            "{raw}"
        );
    }
    for raw in ["plan_proposed", "planproposed"] {
        assert_eq!(
            DeliveryOutcome::parse_loose(raw),
            Some(DeliveryOutcome::PlanProposed),
            "{raw}"
        );
    }
    for raw in ["executed_pending_review", "executedpendingreview"] {
        assert_eq!(
            DeliveryOutcome::parse_loose(raw),
            Some(DeliveryOutcome::ExecutedPendingReview),
            "{raw}"
        );
    }
    for raw in ["verified_delivered", "verifieddelivered"] {
        assert_eq!(
            DeliveryOutcome::parse_loose(raw),
            Some(DeliveryOutcome::VerifiedDelivered),
            "{raw}"
        );
    }
    assert_eq!(DeliveryOutcome::parse_loose("REJECTED"), Some(DeliveryOutcome::Rejected));
    for raw in ["handed_off", "handedoff"] {
        assert_eq!(DeliveryOutcome::parse_loose(raw), Some(DeliveryOutcome::HandedOff), "{raw}");
    }
    assert_eq!(DeliveryOutcome::parse_loose("other"), None);

    for raw in ["replace", "reset", "rewrite", " OVERRIDE "] {
        assert_eq!(GoalPatchMode::parse_loose(raw), GoalPatchMode::Replace, "{raw}");
    }
    for raw in ["", "append", "other"] {
        assert_eq!(GoalPatchMode::parse_loose(raw), GoalPatchMode::Append, "{raw}");
    }
}

#[test]
fn ticket_bug_protocol_parsers_cover_all_aliases_and_defaults() {
    for raw in ["feature", "feat", "req", "requirement", " ENHANCEMENT "] {
        assert_eq!(BugKind::parse_loose(raw), BugKind::Feature, "{raw}");
    }
    for raw in ["", "bug", "defect"] {
        assert_eq!(BugKind::parse_loose(raw), BugKind::Bug, "{raw}");
    }

    assert_eq!(BugStatus::parse_loose("OPEN"), Some(BugStatus::Open));
    for raw in ["in_progress", "in-progress", "fixing"] {
        assert_eq!(BugStatus::parse_loose(raw), Some(BugStatus::InProgress), "{raw}");
    }
    for raw in ["reopened", "reopen"] {
        assert_eq!(BugStatus::parse_loose(raw), Some(BugStatus::Reopened), "{raw}");
    }
    for raw in ["resolved", "fixed"] {
        assert_eq!(BugStatus::parse_loose(raw), Some(BugStatus::Resolved), "{raw}");
    }
    for raw in ["closed", "done"] {
        assert_eq!(BugStatus::parse_loose(raw), Some(BugStatus::Closed), "{raw}");
    }
    assert_eq!(BugStatus::parse_loose("invalid"), None);

    for raw in ["p0", "P0", " critical ", "s0"] {
        assert_eq!(normalize_bug_severity(Some(raw)), "P0", "{raw}");
        assert!(is_blocking_bug_severity(Some(raw)), "{raw}");
    }
    for raw in ["p1", "P1", " high ", "s1"] {
        assert_eq!(normalize_bug_severity(Some(raw)), "P1", "{raw}");
        assert!(is_blocking_bug_severity(Some(raw)), "{raw}");
    }
    for raw in ["p2", "P2", " medium ", "s2"] {
        assert_eq!(normalize_bug_severity(Some(raw)), "P2", "{raw}");
        assert!(!is_blocking_bug_severity(Some(raw)), "{raw}");
    }
    for raw in ["p3", "P3", " low ", "s3"] {
        assert_eq!(normalize_bug_severity(Some(raw)), "P3", "{raw}");
        assert!(!is_blocking_bug_severity(Some(raw)), "{raw}");
    }
    assert_eq!(normalize_bug_severity(None), "P2");
    assert_eq!(normalize_bug_severity(Some("")), "P2");
    assert_eq!(normalize_bug_severity(Some("unknown")), "P2");
}
