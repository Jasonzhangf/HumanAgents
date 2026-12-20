//! Tier-0 Operator `O08 scroll_anchor_op`: Stream Auto-Follow & Reading-Lock Scroll Operator.

pub const BOTTOM_SNAP_THRESHOLD_PX: i32 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollViewportMetrics {
    pub scroll_top: i32,
    pub client_height: i32,
    pub scroll_height: i32,
}

impl ScrollViewportMetrics {
    fn distance_from_bottom(self) -> i32 {
        (self.scroll_height - (self.scroll_top + self.client_height)).max(0)
    }

    fn is_near_bottom(self) -> bool {
        self.distance_from_bottom() <= BOTTOM_SNAP_THRESHOLD_PX
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAnchorDecision {
    StickToBottom,
    HoldReadingLock { show_jump_pill: bool },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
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

    /// Explicitly unlocks reading lock when the user sends a prompt or taps the `↓` pill.
    pub fn jump_to_bottom(&mut self) -> ScrollAnchorDecision {
        self.reading_locked = false;
        ScrollAnchorDecision::StickToBottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_on_upward_scroll_and_resumes_auto_follow_on_near_bottom_or_jump() {
        let mut st = ScrollAnchorState::default();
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
        assert!(st.reading_locked);
        assert_eq!(st.jump_to_bottom(), ScrollAnchorDecision::StickToBottom);
        assert!(!st.reading_locked);
    }
}
