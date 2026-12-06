//! Owns runtime patrol subscriptions, delayed wakeups, and watchdog scheduling.
//! `patrol_sub`, `timers`, and `watchdog` implement the three scheduling paths.
//! Integrates scheduled work with runtime task lifecycle; shared domain contracts
//! and pure scheduling decisions remain in `ha-types` and `ha-operators`.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolTickOutcome {
    Sent,
    DeferredBusy,
    Inactive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerScheduleRecord {
    pub timer_id: String,
    pub holder_agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub delay_secs: u64,
    pub reason: String,
    pub fire_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSubscription {
    pub subscription_id: String,
    pub subscriber_agent: String,
    pub interval_secs: u64,
    pub task_ids: Vec<String>,
    pub reason: String,
    pub active: bool,
    pub created_at: String,
}

mod patrol_sub;
mod timers;
mod watchdog;
