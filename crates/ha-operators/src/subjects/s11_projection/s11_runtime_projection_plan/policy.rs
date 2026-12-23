/// Cold tunable policy parameters for callchain stall diagnosis and scope/board/session slicing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallChainProjectionPolicyTable {
    pub default_stall_suspect_secs: u64,
    pub step_label_max_chars: usize,
    pub scope_compact_tasks_limit: usize,
    pub scope_brief_max_chars: usize,
    pub scope_downstream_runtimes_limit: usize,
    pub board_completed_recent_limit: usize,
    pub agent_sessions_summary_limit: usize,
}

// Policy defaults for CallChainProjectionPolicy (single constant struct; not a row table).
pub const DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE: CallChainProjectionPolicyTable =
    CallChainProjectionPolicyTable {
        default_stall_suspect_secs: 300,
        step_label_max_chars: 120,
        scope_compact_tasks_limit: 30,
        scope_brief_max_chars: 120,
        scope_downstream_runtimes_limit: 16,
        board_completed_recent_limit: 12,
        agent_sessions_summary_limit: 20,
    };

/// Cold tunable policy parameters for chat journal folding and session rerun rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatFoldAndRollbackPolicyTable {
    pub folded_tail_window: usize,
    pub chat_cache_capacity: usize,
    pub mirrored_input_window_ms: i64,
}

// Policy defaults for ChatFoldAndRollbackPolicy (single constant struct; not a row table).
pub const DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE: ChatFoldAndRollbackPolicyTable =
    ChatFoldAndRollbackPolicyTable {
        folded_tail_window: 200,
        chat_cache_capacity: 128,
        mirrored_input_window_ms: 5_000,
    };

