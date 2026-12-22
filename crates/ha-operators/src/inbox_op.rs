// @chip:circuit-pure
//! Pure deterministic operators for the Agent Priority Inbox.
//! Zero filesystem or runtime side effects: owns priority/status/category ordering and retention pruning.

use ha_types::{AgentInboxItem, InboxCategory, InboxItemStatus};
use pipeline_runtime::operators::cmp;

/// Sorts inbox items in canonical presentation and claim order:
/// Status (`Queued` -> `Claimed` -> `Done` -> `Dismissed`), then Priority (`P0`..`P3`),
/// then Category (`Resource` -> `Approval` -> `Task` -> `Memory` -> `Watchdog`), then `created_at`.
pub fn sort_inbox_items(items: &mut [AgentInboxItem]) {
    items.sort_by(|a, b| {
        let status_rank = |s: InboxItemStatus| {
            cmp::eq(s, InboxItemStatus::Queued)
                .then_some(0u8)
                .or_else(|| cmp::eq(s, InboxItemStatus::Claimed).then_some(1))
                .or_else(|| cmp::eq(s, InboxItemStatus::Done).then_some(2))
                .unwrap_or(3)
        };
        let cat_rank = |c: InboxCategory| {
            cmp::eq(c, InboxCategory::Resource)
                .then_some(0u8)
                .or_else(|| cmp::eq(c, InboxCategory::Approval).then_some(1))
                .or_else(|| cmp::eq(c, InboxCategory::Task).then_some(2))
                .or_else(|| cmp::eq(c, InboxCategory::Memory).then_some(3))
                .unwrap_or(4)
        };
        status_rank(a.status)
            .cmp(&status_rank(b.status))
            .then_with(|| a.priority.rank().cmp(&b.priority.rank()))
            .then_with(|| cat_rank(a.category).cmp(&cat_rank(b.category)))
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::InboxPriority;

    fn mk(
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
    fn sorts_queued_p0_resource_ahead_of_claimed_and_lower_priority() {
        let mut items = vec![
            mk(
                "done-p0",
                InboxItemStatus::Done,
                InboxPriority::P0,
                InboxCategory::Resource,
            ),
            mk(
                "q-p2",
                InboxItemStatus::Queued,
                InboxPriority::P2,
                InboxCategory::Task,
            ),
            mk(
                "q-p0-watch",
                InboxItemStatus::Queued,
                InboxPriority::P0,
                InboxCategory::Watchdog,
            ),
            mk(
                "q-p0-res",
                InboxItemStatus::Queued,
                InboxPriority::P0,
                InboxCategory::Resource,
            ),
        ];
        sort_inbox_items(&mut items);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["q-p0-res", "q-p0-watch", "q-p2", "done-p0"]);
    }
}
