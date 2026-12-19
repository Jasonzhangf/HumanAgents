//! Tier-0 Operator `O08 scroll_anchor_op`: Stream Auto-Follow & Reading-Lock Scroll Operator.
//!
//! Unifies `docs/ui/operators/chat-scroll.js` and `scroll-preserve.js` into a single pure state
//! machine: sticks smoothly to bottom during live streaming unless the user scrolls upward beyond
//! the bottom snap threshold, automatically surfacing the floating "↓ 回到底部" pill.

use serde::{Deserialize, Serialize};

pub const BOTTOM_SNAP_THRESHOLD_PX: i32 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollViewportMetrics {
    pub scroll_top: i32,
    pub client_height: i32,
    pub scroll_height: i32,
}

impl ScrollViewportMetrics {
    pub fn distance_from_bottom(self) -> i32 {
        (self.scroll_height - (self.scroll_top + self.client_height)).max(0)
    }

    pub fn is_near_bottom(self) -> bool {
        self.distance_from_bottom() <= BOTTOM_SNAP_THRESHOLD_PX
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollAnchorDecision {
    StickToBottom,
    HoldReadingLock { show_jump_pill: bool },
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollAnchorState {
    pub reading_locked: bool,
    pub unread_below_count: u32,
}

impl ScrollAnchorState {
    /// Updates reading-lock state when the user scrolls the stream container.
    pub fn on_user_scroll(&mut self, metrics: ScrollViewportMetrics) -> ScrollAnchorDecision {
        if metrics.is_near_bottom() {
            self.reading_locked = false;
            self.unread_below_count = 0;
            ScrollAnchorDecision::StickToBottom
        } else {
            self.reading_locked = true;
            ScrollAnchorDecision::HoldReadingLock {
                show_jump_pill: true,
            }
        }
    }

    /// Evaluates what to do when a new streaming token or turn message arrives.
    pub fn on_stream_append(&mut self) -> ScrollAnchorDecision {
        if self.reading_locked {
            self.unread_below_count = self.unread_below_count.saturating_add(1);
            ScrollAnchorDecision::HoldReadingLock {
                show_jump_pill: true,
            }
        } else {
            ScrollAnchorDecision::StickToBottom
        }
    }

    /// Explicitly unlocks reading lock when the user sends a prompt or taps the `↓` pill.
    pub fn jump_to_bottom(&mut self) -> ScrollAnchorDecision {
        self.reading_locked = false;
        self.unread_below_count = 0;
        ScrollAnchorDecision::StickToBottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_on_upward_scroll_and_resumes_auto_follow_on_near_bottom_or_jump() {
        let mut st = ScrollAnchorState::default();
        assert_eq!(st.on_stream_append(), ScrollAnchorDecision::StickToBottom);

        // User scrolls up 200px above bottom
        let up = ScrollViewportMetrics {
            scroll_top: 300,
            client_height: 500,
            scroll_height: 1000,
        };
        assert_eq!(
            st.on_user_scroll(up),
            ScrollAnchorDecision::HoldReadingLock {
                show_jump_pill: true
            }
        );
        assert_eq!(
            st.on_stream_append(),
            ScrollAnchorDecision::HoldReadingLock {
                show_jump_pill: true
            }
        );
        assert_eq!(st.unread_below_count, 1);

        // User taps jump-to-bottom pill
        assert_eq!(st.jump_to_bottom(), ScrollAnchorDecision::StickToBottom);
        assert_eq!(st.unread_below_count, 0);
        assert!(!st.reading_locked);
    }
}
