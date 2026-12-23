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

