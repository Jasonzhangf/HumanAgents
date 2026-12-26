use super::*;

pub(crate) enum Phase1WaitOutcome {
    Exited(std::process::ExitStatus),
    GraceElapsed,
    TurnAborted,
    TimedOut,
    WaitError(String),
}

pub(crate) struct ManagedJobSeed<'a> {
    pub(crate) task_id: &'a str, pub(crate) holder: &'a str, pub(crate) kind: ManagedExecKind, pub(crate) command: String,
    pub(crate) device: Option<String>, pub(crate) cwd: String, pub(crate) purpose: Option<String>,
    pub(crate) timeout_secs: u64, pub(crate) wake_policy: ManagedExecWakePolicy,
}

impl<'a> ManagedJobSeed<'a> {
    pub(crate) fn local(task_id: &'a str, holder: &'a str, command: String, ws_root: &std::path::Path, purpose: Option<String>, timeout_secs: u64, wake_policy: ManagedExecWakePolicy) -> Self {
        Self { task_id, holder, kind: ManagedExecKind::LocalShell, command, device: None, cwd: ws_root.display().to_string(), purpose, timeout_secs, wake_policy }
    }
    pub(crate) fn remote(task_id: &'a str, holder: &'a str, raw_cmd: &str, device: &str, purpose: Option<String>, timeout_secs: u64, wake_policy: ManagedExecWakePolicy) -> Self {
        Self { task_id, holder, kind: ManagedExecKind::RemoteExec, command: raw_cmd.trim().to_string(), device: Some(device.to_string()), cwd: format!("remote:{device}"), purpose, timeout_secs, wake_policy }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn async_tool(
        task_id: &'a str,
        holder: &'a str,
        kind: ManagedExecKind,
        command_label: String,
        device: Option<String>,
        cwd: String,
        purpose: Option<String>,
        timeout_secs: u64,
        wake_policy: ManagedExecWakePolicy,
    ) -> Self {
        Self { task_id, holder, kind, command: command_label, device, cwd, purpose, timeout_secs, wake_policy }
    }
}
