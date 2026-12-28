//! Single authoritative owner for unified local & remote command execution and `ManagedExecJob`.
//!
//! Converges synchronous short-lived command execution and asynchronous background execution
//! into a single table-driven two-phase engine (`EXEC_WAIT_MODE_TABLE`):
//! 1. **Fast Sync Grace Window** (default `5_000ms`, `0ms` when `managed=true`): commands finishing
//!    within the grace window return standard synchronous tool output with zero `managed-exec-jobs.json`
//!    or disk log overhead.
//! 2. **Lossless Auto-Detach & Interrupt Delivery** (`> 5_000ms`): without killing or restarting the
//!    live subprocess group, attaches `~/.humanagent/logs/managed-exec/<jobId>.log`, registers
//!    `ManagedExecJobRecord(Running)` in `~/.humanagent/managed-exec-jobs.json`, returns captured
//!    `initialPreview` + `jobId` so the caller yields via `turn.end`, and wakes the sleeping task
//!    on completion via `MANAGED_EXEC_DELIVERY_TABLE`.

use crate::dispatch::{ok_json, KernelToolCtx};
use crate::{KernelRuntime, ManagedExecPoolState};
use ha_operators::fsm::{
    evaluate_exec_job_access, evaluate_exec_status_poll, evaluate_exec_wait_mode,
    evaluate_managed_exec_delivery, evaluate_managed_exec_transition,
    format_managed_exec_batch_notice, managed_exec_status_zh, validate_managed_exec_timeout_update,
    AgentErrorCode, ExecJobAccessAction, ExecJobAccessFacts,
    ExecStatusPollFacts, ExecWaitMode, ExecWaitModeFacts, ManagedExecDeliveryAction,
    ManagedExecDeliveryFacts, DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
    DEFAULT_MANAGED_EXEC_TIMEOUT_SECS, MAX_MANAGED_EXEC_TIMEOUT_SECS,
    MIN_MANAGED_EXEC_TIMEOUT_SECS,
};
use ha_operators::subjects::s5_tool_sandbox::{AdmittedToolAction, AdmittedToolSemanticMeta};
use ha_operators::tool_ops::{
    stop_process_group, DEFAULT_SHELL_TIMEOUT_MS, MAX_SHELL_PIPE_CAPTURE_BYTES,
};
use ha_types::{
    FileChangeRecord, ManagedExecJobRecord, ManagedExecKind, ManagedExecStatus,
    ManagedExecWakePolicy, SandboxConfig, TaskStage, TaskStatus, ToolCall, ToolResult, ToolSemantic,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{watch, Mutex};

pub(crate) mod async_tool_exec;
pub(crate) mod capture;
mod delivery;
pub(crate) mod exec_types;
mod local_exec;
mod ops;
pub(crate) mod remote_exec;
mod runtime_jobs;
pub(crate) use delivery::ManagedExecCompletionInput;
pub(crate) use local_exec::LocalShellExecutionInput;
pub(crate) use ops::{op_exec_cancel, op_exec_set_timeout, op_exec_status};
