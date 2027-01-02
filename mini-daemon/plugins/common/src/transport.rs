//! Sidecar UDS/stdio transport server loop and RAII drain controller extracted from `lib.rs`.

use crate::{dispatch_rpc_line_with_flag, with_stream_notifier, SidecarCallContext, SidecarService};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, Notify};
use tokio::time::{timeout, Duration};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarTransportConfig {
    Stdio,
    Uds(PathBuf),
}

#[derive(Clone, Copy)]
enum CliArgKind {
    UdsFlag,
    UdsEq,
    Stdio,
}

// @table:protocols object=CliArgKind module=plugin_common dir=in
const CLI_ARG_TABLE: &[(&str, bool, CliArgKind)] = &[
    ("--uds", false, CliArgKind::UdsFlag),
    ("--socket", false, CliArgKind::UdsFlag),
    ("--uds=", true, CliArgKind::UdsEq),
    ("--socket=", true, CliArgKind::UdsEq),
    ("--stdio", false, CliArgKind::Stdio),
];

impl SidecarTransportConfig {
    /// Parse `--socket <path>` / `--uds <path>` / `--stdio` from argv, falling back to `MINI_PLUGIN_UDS` or stdio.
    pub fn from_env_and_args() -> Self {
        let args: Vec<String> = std::env::args().collect();
        Self::from_args_iter(args.iter().skip(1).map(String::as_str))
    }

    pub fn from_args_iter<'a>(args: impl IntoIterator<Item = &'a str>) -> Self {
        let items: Vec<&str> = args.into_iter().collect();
        let mut idx = 0;
        while idx < items.len() {
            let arg = items[idx];
            let matched = crate::find_rule(CLI_ARG_TABLE, |&(pat, is_prefix, _)| {
                if is_prefix {
                    arg.starts_with(pat)
                } else {
                    arg == pat
                }
            })
            .ok()
            .flatten()
            .copied();
            if let Some((pat, _, kind)) = matched {
                match kind {
                    CliArgKind::UdsFlag => {
                        if let Some(path) = items.get(idx + 1) {
                            return Self::Uds(PathBuf::from(path));
                        }
                    }
                    CliArgKind::UdsEq => {
                        if let Some(path) = arg.strip_prefix(pat) {
                            if !path.trim().is_empty() {
                                return Self::Uds(PathBuf::from(path.trim()));
                            }
                        }
                    }
                    CliArgKind::Stdio => return Self::Stdio,
                }
            }
            idx += 1;
        }
        if let Ok(path) = std::env::var("MINI_PLUGIN_UDS") {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                return Self::Uds(PathBuf::from(trimmed));
            }
        }
        Self::Stdio
    }
}

/// Shared graceful-drain & in-flight request coordinator.
#[derive(Debug, Default)]
pub struct DrainController {
    draining: AtomicBool,
    in_flight: AtomicU64,
    drained_notify: Notify,
    shutdown_notify: Notify,
}

impl DrainController {
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    pub fn in_flight(&self) -> u64 {
        self.in_flight.load(Ordering::Acquire)
    }

    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::Release);
        if self.in_flight() == 0 {
            self.drained_notify.notify_waiters();
        }
    }

    pub fn trigger_shutdown(&self) {
        self.begin_drain();
        self.shutdown_notify.notify_waiters();
    }

    pub async fn wait_drained(&self, max_wait_ms: u64) -> bool {
        if self.in_flight() == 0 {
            return true;
        }
        let fut = async {
            while self.in_flight() > 0 {
                self.drained_notify.notified().await;
            }
        };
        timeout(Duration::from_millis(max_wait_ms), fut)
            .await
            .is_ok()
    }

    pub async fn wait_shutdown(&self) {
        self.shutdown_notify.notified().await;
    }

    pub(crate) fn acquire(self: &Arc<Self>) -> InFlightGuard {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        InFlightGuard {
            ctrl: Arc::clone(self),
        }
    }
}

pub(crate) struct InFlightGuard {
    ctrl: Arc<DrainController>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let prev = self.ctrl.in_flight.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 && self.ctrl.is_draining() {
            self.ctrl.drained_notify.notify_waiters();
        }
    }
}

/// Runtime context passed into plugin method handlers.
async fn serve_stream<R, W, S>(
    reader: R,
    mut writer: W,
    service: Arc<S>,
    ctx: SidecarCallContext,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    S: SidecarService,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<(String, bool)>();
    let drain_for_writer = Arc::clone(&ctx.drain);
    let writer_task = tokio::spawn(async move {
        while let Some((encoded, should_shutdown)) = rx.recv().await {
            if let Err(err) = writer.write_all(encoded.as_bytes()).await {
                return Err(err);
            }
            if let Err(err) = writer.write_all(b"\n").await {
                return Err(err);
            }
            if let Err(err) = writer.flush().await {
                return Err(err);
            }
            if should_shutdown {
                drain_for_writer.trigger_shutdown();
            }
        }
        Ok(())
    });

    let mut lines = BufReader::new(reader).lines();
    let mut in_flight_tasks = Vec::new();
    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_owned = trimmed.to_string();
        let svc = Arc::clone(&service);
        let call_ctx = ctx.clone();
        let out = tx.clone();
        let (notify_tx, mut notify_rx) = mpsc::unbounded_channel::<Value>();
        let out_for_notify = tx.clone();
        let notify_forwarder = tokio::spawn(async move {
            while let Some(params) = notify_rx.recv().await {
                let notif = json!({
                    "jsonrpc": "2.0",
                    "method": "stream.delta",
                    "params": params,
                });
                match serde_json::to_string(&notif) {
                    Ok(encoded) => {
                        if let Err(err) = out_for_notify.send((encoded, false)) {
                            eprintln!("[plugin-common] notification channel closed: {err}");
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("[plugin-common] serialize notification error: {err}");
                    }
                }
            }
        });
        let handle = tokio::spawn(async move {
            let (resp, should_shutdown) = with_stream_notifier(
                notify_tx,
                dispatch_rpc_line_with_flag(&line_owned, &svc, &call_ctx),
            )
            .await;
            if let Err(err) = notify_forwarder.await {
                eprintln!("[plugin-common] notify forwarder join error: {err}");
            }
            match serde_json::to_string(&resp) {
                Ok(encoded) => {
                    if let Err(err) = out.send((encoded, should_shutdown)) {
                        eprintln!("[plugin-common] response channel closed: {err}");
                    }
                }
                Err(err) => {
                    eprintln!("[plugin-common] serialize response error: {err}");
                }
            }
        });
        in_flight_tasks.push(handle);
    }

    for task in in_flight_tasks {
        if let Err(err) = task.await {
            eprintln!("[plugin-common] rpc task join error: {err}");
        }
    }
    drop(tx);
    match writer_task.await {
        Ok(res) => res,
        Err(err) => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("writer task join error: {err}"),
        )),
    }
}

/// Run the shared Sidecar JSON-RPC 2.0 server over UDS or stdio until EOF or shutdown.
pub async fn run_sidecar_server<S: SidecarService>(
    service: Arc<S>,
    transport: SidecarTransportConfig,
) -> std::io::Result<()> {
    let drain = Arc::new(DrainController::default());
    let ctx = SidecarCallContext {
        rehearsal_mode: std::env::var("HA_PLUGIN_REHEARSAL_MODE")
            .ok()
            .filter(|v| !v.trim().is_empty()),
        drain: Arc::clone(&drain),
    };

    match transport {
        SidecarTransportConfig::Stdio => {
            let stdin = tokio::io::stdin();
            let stdout = tokio::io::stdout();
            tokio::select! {
                res = serve_stream(stdin, stdout, service, ctx) => res,
                _ = drain.wait_shutdown() => {
                    // Tokio's stdin adapter runs on a blocking worker thread that won't unblock
                    // until fd 0 reaches EOF; response is already flushed before shutdown_notify.
                    std::process::exit(0);
                }
            }
        }
        SidecarTransportConfig::Uds(sock_path) => {
            if let Some(parent) = sock_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if sock_path.exists() {
                std::fs::remove_file(&sock_path)?;
            }
            let listener = UnixListener::bind(&sock_path)?;
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, _) = accepted?;
                        let (r, w) = stream.into_split();
                        let svc = Arc::clone(&service);
                        let call_ctx = ctx.clone();
                        tokio::spawn(async move {
                            if let Err(err) = serve_stream(r, w, svc, call_ctx).await {
                                eprintln!("[plugin-common] UDS client error: {}", err);
                            }
                        });
                    }
                    _ = drain.wait_shutdown() => {
                        break;
                    }
                }
            }
            if sock_path.exists() {
                std::fs::remove_file(&sock_path)?;
            }
            Ok(())
        }
    }
}

