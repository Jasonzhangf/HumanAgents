//! Zero-Logic Kernel skeleton (`humanagent-mini`):
//! - Declarative bundle host with `ArcSwap` hot-reload & in-flight epoch pinning
//! - SESE Reasoning DAG executor with zero-copy `Arc` Handle Arena & 21 tool primitives
//! - Unified `PluginHost`: Cordis fibers, dual-version Sidecar supervisor, fuel-metered
//!   zero-import `wasmi` sandbox, Gate 1/2 Upgrade Inbox, `--ui-only` swap & OTA pointers
//! - Drop-in HTTP/SSE gateway & CLI (`serve`, `daemon`, `acp`, `doctor`, etc.)

pub mod board_ticket;
pub mod board_visibility;
pub mod boot_recovery;
pub mod builtin_skills;
pub mod cli;
pub mod cluster;
pub mod context_assembly;
pub mod context_checkpoint_kv;
pub mod dag_executor;
pub mod declarative_host;
pub mod g15_tables;
pub mod host_ops;
pub mod http;
pub mod interactive_context;
pub(crate) mod memory_ops;
pub mod pause_control;
pub mod pause_state;
pub mod plugin_host;
pub mod projection;
pub mod projection_ui;
pub mod prompt_builder;
pub mod queue_pump;
pub mod queue_watchdog;
pub(crate) mod retention_scheduler;
pub mod runtime;
pub mod runtime_probe;
pub mod scheduler;
pub mod stage_checkpoint;
pub mod swarm_closure;
pub mod task_lifecycle;
mod tool_hooks;
mod tool_hooks_runtime;
pub(crate) mod tool_routing;
pub mod tool_schemas;
pub mod tools;
pub mod tools_exec_fs;
pub mod turn_loop;
mod turn_loop_backend;
pub mod turn_settlement;
pub mod turn_telemetry;
pub mod util;
pub mod watchdog_policy;
pub mod zterm_relay;

pub use board_ticket::{
    apply_ticket_op, dispatch_bug_to_ticket, parse_board_mentions, parse_board_screenshots,
    post_scoped_board_message, read_scoped_board_filtered, route_swarm_completion,
    viewer_mentions_from_agent_key, CompletionRouteReceipt, SwarmBoardQuery,
};
pub use cli::{run_cli, CliArgs};
pub use dag_executor::{
    check_command_safety, check_path_safety, execute_reasoning_turn, ArenaHandle, DagStepTrace,
    HandleArena, ProviderMode, ToolCallSpec, ToolExecReceipt, TurnExecError, TurnOutcome,
    TurnRequest,
};
pub use declarative_host::{
    validate_bundle, validate_dag_json, validate_policy_override, DeclarativeHost,
    DeclarativeSnapshot, DeclarativeStatus, ValidatedGraph,
};
pub use http::{build_app_router, SseBroadcaster};
pub use plugin_host::{
    CascadeMode, CordisRegistry, PluginHost, SidecarInstance, WasmAbiKind, WasmEvalResult,
    WasmHost,
};
pub use runtime::{BootRecoveryReport, MiniRuntime, MiniRuntimeConfig};
pub use scheduler::{ActiveTaskInfo, QueuedChatItem, RunToYieldScheduler, TaskSignal};
pub use tools::{execute_tool_v2, SpawnChildRequest, ToolDispatchResult, ToolExecContext, ToolRuntimeHooks};
pub use turn_loop::{run_multi_turn_agent, MultiTurnOutcome, MultiTurnRequest};
