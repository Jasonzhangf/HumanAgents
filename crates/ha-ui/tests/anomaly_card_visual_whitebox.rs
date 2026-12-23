use ha_types::{AgentRuntimeStatus, TaskSnapshot};
use ha_ui::{
    resolve_compact_card_status_visual, task_effective_status_short_label,
    COMPACT_CARD_STATUS_VISUAL_TABLE,
};
use serde_json::json;

fn sample_task(status: &str) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": "task-ui-anom-1",
        "title": "鸿蒙验证",
        "directive": "run",
        "agentKey": "proj-48522357:implicit",
        "ownerEpoch": 1,
        "status": status,
        "createdAt": "2026-12-23T01:00:00Z",
        "updatedAt": "2026-12-23T01:52:00Z"
    }))
    .expect("valid TaskSnapshot")
}

#[test]
fn compact_card_status_visual_table_separates_problem_active_and_problem_stalled() {
    for is_attn in [false, true] {
        for is_alert in [false, true] {
            for is_live in [false, true] {
                for is_handling in [false, true] {
                    let matched = COMPACT_CARD_STATUS_VISUAL_TABLE
                        .iter()
                        .filter(|r| {
                            r.is_attention.is_none_or(|v| v == is_attn)
                                && r.is_alert_dot.is_none_or(|v| v == is_alert)
                                && r.is_live_dot.is_none_or(|v| v == is_live)
                                && r.is_actively_handling.is_none_or(|v| v == is_handling)
                        })
                        .count();
                    assert_eq!(
                        matched, 1,
                        "COMPACT_CARD_STATUS_VISUAL_TABLE must match 1 row for attn={is_attn} alert={is_alert} live={is_live} handling={is_handling}"
                    );
                }
            }
        }
    }

    let problem_active = resolve_compact_card_status_visual(true, "alert", true);
    assert_eq!(problem_active.state_mod, " is-alert is-live");
    assert!(problem_active.always_scroll);
    assert_eq!(problem_active.dot_cls_override, Some("alert is-pulsing"));
    assert_eq!(problem_active.status_label_override, Some("异常处理中"));

    let problem_stalled = resolve_compact_card_status_visual(true, "alert", false);
    assert_eq!(problem_stalled.state_mod, " is-alert");
    assert!(!problem_stalled.always_scroll);
    assert_eq!(problem_stalled.dot_cls_override, None);

    let live_child = resolve_compact_card_status_visual(false, "wait", true);
    assert_eq!(live_child.state_mod, " is-live");
    assert!(live_child.always_scroll);
    assert_eq!(live_child.dot_cls_override, Some("live"));
    assert_eq!(live_child.status_label_override, Some("运行中"));

    let idle_wait = resolve_compact_card_status_visual(false, "wait", false);
    assert_eq!(idle_wait.state_mod, "");
    assert!(!idle_wait.always_scroll);
}

#[test]
fn blocked_and_failed_short_labels_reflect_runtime_busy_state() {
    let blocked = sample_task("blocked");
    let failed = sample_task("failed");

    assert_eq!(
        task_effective_status_short_label(&blocked, Some(AgentRuntimeStatus::Busy)),
        "异常处理中"
    );
    assert_eq!(
        task_effective_status_short_label(&failed, Some(AgentRuntimeStatus::Busy)),
        "异常处理中"
    );
    assert_eq!(
        task_effective_status_short_label(&blocked, Some(AgentRuntimeStatus::Idle)),
        "异常 · 未处理"
    );
    assert_eq!(
        task_effective_status_short_label(&failed, Some(AgentRuntimeStatus::Offline)),
        "异常 · 未处理"
    );
}
