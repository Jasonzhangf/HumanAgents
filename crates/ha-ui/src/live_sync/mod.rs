//! Live Kernel Data-Plane Hydration, Effect Builder & SSE Delta Reducer for `crates/ha-ui` (`/v2/`).
//!
//! Connects `UiV2AppStore` (`store.rs`) end-to-end to the real `ha-server` HTTP/SSE endpoints via
//! `O03 http_op_client`, `O04 sse_delta_sync_op`, and `O05 client_bridge_op` with zero mock data
//! leakage in live mode, zero float formatting (`flt2dec`), and zero `TaskSnapshot::clone` bloat.

use crate::icons::DotSemantic;
use crate::micro_chips::{
    DiscoveredHostNode, McpCandidateRow, McpServerRow, PresentItem, ToolTraceItem,
};
use crate::ops::{
    build_query_get_request, build_raw_delete_request, build_raw_post_request,
    build_raw_put_request, build_sse_events_url, classify_http_response_issue,
    is_android_local_host_mode, is_bridge_command_supported, is_storage_bridge_client,
    normalize_daemon_endpoint,
    BootstrapEndpointEntry, BridgeCommand, ClientBootstrap, ClientCapabilities, ClientPlatform,
    ConnProfileKind, HostHttpEffect, CLIENT_BRIDGE_PROTOCOL_VERSION,
};
use crate::store::{
    ActiveIntakeEntry, AgentSessionEntry, AndroidStoragePolicyState, ApprovalInboxItem,
    AskUserCard, BrowserLiveState,
    BugLedgerItem, CheckpointNodeEntry, ConversationTurnEntry, DaemonPermissionRow,
    DesignSessionRow, LiveAskUser, LiveJournalStep, MemoryReviewItem, NodeMetricRow, PatrolStatusRow,
    ProviderPoolOption, QueuedPromptEntry, RoleRoutingSlot, TargetTaskRef, TaskDetailView,
    TaskLiveTelemetry, TicketLedgerRow, UiV2AppStore, UsageStatsSummary, VaultEntryRow,
    WorkspaceEntryRow, WorkspaceProjectEntry, MobileDeviceSecurityMode, PRootSandboxBindMountState,
    PRootSandboxExecResultState, PRootSandboxState, VScreenDisplayEntry,
    VScreenStatusState, ZTermAuthMode, ZTermExecResultState, ZTermMachineEntry, ZTermRemoteState,
};
use ha_types::{ReviewReceipt, SubagentRole, TaskCategory, TaskSnapshot, TaskStatus};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) fn urlencode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0f;
            out.push(char::from(if hi < 10 { b'0' + hi } else { b'A' + (hi - 10) }));
            out.push(char::from(if lo < 10 { b'0' + lo } else { b'A' + (lo - 10) }));
        }
    }
    out
}

pub(crate) fn effective_bearer(store: &UiV2AppStore) -> Option<&str> {
    let raw = store.conn.bearer_token.trim();
    if raw.is_empty() || raw.contains('•') {
        None
    } else {
        Some(raw)
    }
}

pub(crate) fn fmt_tenths_k(tokens: u64) -> String {
    let t = tokens / 100;
    format!("{}.{}K", t / 10, t % 10)
}

pub(crate) fn fmt_bytes_gb_int(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / (1024 * 1024 * 1024);
    format!("{}.{}", tenths / 10, tenths % 10)
}

pub(crate) fn fmt_compact_num(n: u64) -> String {
    if n >= 1_000_000 {
        let m_tenths = n / 100_000;
        format!("{}.{}M", m_tenths / 10, m_tenths % 10)
    } else if n >= 10_000 {
        fmt_tenths_k(n)
    } else {
        n.to_string()
    }
}

pub(crate) fn value_as_u64_rounded(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_i64()
            .and_then(|i| u64::try_from(i.max(0)).ok())
            .or_else(|| v.as_f64().map(|f| if f > 0.0 { f as u64 } else { 0 }))
    })
}

pub(crate) const SESSION_INITIAL_TAIL_LIMIT: usize = 15;
pub(crate) const SESSION_OLDER_CHUNK_LIMIT: usize = 15;
pub(crate) const SESSION_MAX_MEMORY_TURNS: usize = 400;

mod actions;
mod bootstrap;
mod generic_ops;
mod hydrate;
mod hydrate_extras;
mod task_detail;
mod wire_dto;

pub(crate) use actions::*;
pub(crate) use bootstrap::*;
pub(crate) use generic_ops::*;
pub(crate) use hydrate::*;
pub(crate) use hydrate_extras::*;
pub(crate) use task_detail::*;

#[cfg(test)]
mod tests;
