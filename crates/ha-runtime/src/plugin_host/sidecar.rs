//! Dual-version out-of-process Sidecar supervisor supporting both Unix Domain Socket
//! (`SidecarUds`) and stdio newline-delimited JSON-RPC 2.0 (`SidecarStdio`).
//!
//! Instances are keyed by `(plugin_id, version)` so `vCurrent` and `vNext` execute side-by-side.
//! In-flight RPC counters drive graceful drain (`drain_and_stop`), and `Drop` guarantees clean
//! subprocess and socket teardown with zero leaked orphans.

use ha_types::{
    PluginManifest, PluginTransport, SidecarHealthReply, SidecarRpcError, SidecarRpcRequest,
    SidecarRpcResponse, PLUGIN_PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Notify};
use tokio::task::JoinHandle;

/// Unique key allowing concurrent execution of multiple versions for the same plugin ID.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SidecarSlotKey {
    pub plugin_id: String,
    pub version: String,
}

impl SidecarSlotKey {
    pub fn new(plugin_id: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            version: version.into(),
        }
    }
}

type PendingMap = Arc<Mutex<BTreeMap<u64, oneshot::Sender<Result<Value, SidecarRpcError>>>>>;

struct InFlightGuard {
    in_flight: Arc<AtomicUsize>,
    drained_notify: Arc<Notify>,
}

impl InFlightGuard {
    fn acquire(instance: &SidecarInstance) -> Result<Self, String> {
        instance.in_flight.fetch_add(1, Ordering::AcqRel);
        if instance.draining.load(Ordering::Acquire) {
            let prev = instance.in_flight.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                instance.drained_notify.notify_waiters();
            }
            return Err("sidecar slot is draining and rejects new RPCs".to_string());
        }
        Ok(Self {
            in_flight: Arc::clone(&instance.in_flight),
            drained_notify: Arc::clone(&instance.drained_notify),
        })
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let prev = self.in_flight.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            self.drained_notify.notify_waiters();
        }
    }
}

struct SidecarInstance {
    key: SidecarSlotKey,
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Unpin + Send>>,
    pending: PendingMap,
    next_id: AtomicU64,
    in_flight: Arc<AtomicUsize>,
    drained_notify: Arc<Notify>,
    draining: AtomicBool,
    healthy: AtomicBool,
    child: Mutex<Option<Child>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    socket_path: Option<PathBuf>,
}

impl SidecarInstance {
    fn force_cleanup_sync(&self) {
        self.healthy.store(false, Ordering::Release);
        self.draining.store(true, Ordering::Release);
        if let Some(handle) = self
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            if let Err(err) = child.start_kill() {
                eprintln!(
                    "[plugin-host] start_kill failed for {}@{}: {err}",
                    self.key.plugin_id, self.key.version
                );
            }
        }
        if let Some(ref sock) = self.socket_path {
            if sock.exists() {
                if let Err(err) = std::fs::remove_file(sock) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!(
                            "[plugin-host] failed to remove UDS socket {}: {err}",
                            sock.display()
                        );
                    }
                }
            }
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.clear();
    }
}

impl Drop for SidecarInstance {
    fn drop(&mut self) {
        self.force_cleanup_sync();
    }
}

/// Supervises out-of-process Sidecar plugin instances across concurrent versions.
pub struct SidecarHost {
    socket_dir: PathBuf,
    slots: RwLock<BTreeMap<SidecarSlotKey, Arc<SidecarInstance>>>,
    tunables: Arc<RwLock<ha_types::BedrockTunables>>,
}

impl SidecarHost {
    pub fn new(socket_dir: impl Into<PathBuf>) -> Self {
        Self {
            socket_dir: socket_dir.into(),
            slots: RwLock::new(BTreeMap::new()),
            tunables: Arc::new(RwLock::new(ha_types::BedrockTunables::default())),
        }
    }

    pub fn attach_tunables_handle(&mut self, handle: Arc<RwLock<ha_types::BedrockTunables>>) {
        self.tunables = handle;
    }

    pub fn set_tunables(&self, next: &ha_types::BedrockTunables) {
        *self.tunables.write().unwrap_or_else(|e| e.into_inner()) = next.clone();
    }

    fn plugin_tunables(&self) -> ha_types::PluginHostTunables {
        self.tunables
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .plugin_host
            .clone()
    }

    pub fn running_slots(&self) -> Vec<(String, String)> {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(|k| (k.plugin_id.clone(), k.version.clone()))
            .collect()
    }

    pub fn is_healthy(&self, plugin_id: &str, version: &str) -> bool {
        let key = SidecarSlotKey::new(plugin_id, version);
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .is_some_and(|inst| {
                inst.healthy.load(Ordering::Acquire) && !inst.draining.load(Ordering::Acquire)
            })
    }

    pub fn in_flight_count(&self, plugin_id: &str, version: &str) -> usize {
        let key = SidecarSlotKey::new(plugin_id, version);
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map_or(0, |inst| inst.in_flight.load(Ordering::Acquire))
    }

    /// Spawns a Sidecar subprocess for `(manifest.plugin_id, manifest.version)`, performs the
    /// `plugin.health` JSON-RPC handshake, and registers the slot without disturbing other versions.
    pub async fn spawn_sidecar(
        &self,
        manifest: &PluginManifest,
        working_dir: &Path,
        socket_path_override: Option<PathBuf>,
    ) -> Result<SidecarHealthReply, String> {
        let key = SidecarSlotKey::new(&manifest.plugin_id, &manifest.version);
        if self
            .slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&key)
        {
            return Err(format!(
                "sidecar slot {}@{} is already running",
                manifest.plugin_id, manifest.version
            ));
        }

        let entrypoint = Path::new(&manifest.entrypoint);
        let program = if entrypoint.is_absolute() {
            entrypoint.to_path_buf()
        } else {
            let local = working_dir.join(entrypoint);
            if local.exists() {
                local
            } else {
                entrypoint.to_path_buf()
            }
        };
        let rehearsal_mode = manifest
            .external_channel_rehearsal_mode
            .as_deref()
            .unwrap_or("production");
        let mut cmd = Command::new(&program);
        cmd.args(&manifest.args)
            .current_dir(working_dir)
            .env("HA_PLUGIN_ID", &manifest.plugin_id)
            .env("HA_PLUGIN_VERSION", &manifest.version)
            .env("HA_PLUGIN_DATA_DIR", working_dir)
            .env("HA_PLUGIN_REHEARSAL_MODE", rehearsal_mode)
            .env("HA_PLUGIN_PROTOCOL", manifest.protocol_version.to_string())
            .kill_on_drop(true);

        let p_tun = self.plugin_tunables();
        let health_timeout_ms = if manifest.health_timeout_ms > 0 {
            manifest.health_timeout_ms
        } else {
            p_tun.default_health_timeout_ms
        };
        let health_timeout = Duration::from_millis(health_timeout_ms.max(50));
        let uds_poll_interval = Duration::from_millis(p_tun.sidecar_uds_poll_interval_ms.max(5));
        let (child, reader, writer, socket_path): (
            Child,
            Box<dyn AsyncRead + Unpin + Send>,
            Box<dyn AsyncWrite + Unpin + Send>,
            Option<PathBuf>,
        ) = match manifest.transport {
            PluginTransport::SidecarStdio => {
                cmd.stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit());
                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("failed to spawn stdio sidecar {}: {e}", program.display()))?;
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| "stdio sidecar missing stdout pipe".to_string())?;
                let stdin = child
                    .stdin
                    .take()
                    .ok_or_else(|| "stdio sidecar missing stdin pipe".to_string())?;
                (child, Box::new(stdout), Box::new(stdin), None)
            }
            PluginTransport::SidecarUds => {
                let sock_path = match socket_path_override {
                    Some(p) => p,
                    None => {
                        std::fs::create_dir_all(&self.socket_dir).map_err(|e| {
                            format!(
                                "failed to create sidecar socket dir {}: {e}",
                                self.socket_dir.display()
                            )
                        })?;
                        self.socket_dir
                            .join(format!("{}-{}.sock", manifest.plugin_id, manifest.version))
                    }
                };
                if let Some(parent) = sock_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        format!("failed to create socket parent {}: {e}", parent.display())
                    })?;
                }
                if sock_path.exists() {
                    std::fs::remove_file(&sock_path).map_err(|e| {
                        format!("failed to remove stale socket {}: {e}", sock_path.display())
                    })?;
                }
                cmd.arg("--socket")
                    .arg(&sock_path)
                    .env("HA_PLUGIN_SOCKET", &sock_path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::inherit())
                    .stderr(Stdio::inherit());
                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("failed to spawn UDS sidecar {}: {e}", program.display()))?;
                let stream = wait_for_uds_connect(
                    &mut child,
                    &sock_path,
                    health_timeout,
                    uds_poll_interval,
                )
                .await?;
                let (read_half, write_half) = tokio::io::split(stream);
                (
                    child,
                    Box::new(read_half),
                    Box::new(write_half),
                    Some(sock_path),
                )
            }
            other => {
                return Err(format!(
                    "transport {:?} is not supported by SidecarHost",
                    other
                ));
            }
        };

        let pending: PendingMap = Arc::new(Mutex::new(BTreeMap::new()));
        let reader_task = spawn_jsonrpc_reader(reader, Arc::clone(&pending));

        let instance = Arc::new(SidecarInstance {
            key: key.clone(),
            writer: tokio::sync::Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
            in_flight: Arc::new(AtomicUsize::new(0)),
            drained_notify: Arc::new(Notify::new()),
            draining: AtomicBool::new(false),
            healthy: AtomicBool::new(false),
            child: Mutex::new(Some(child)),
            reader_task: Mutex::new(Some(reader_task)),
            socket_path,
        });

        let health_val = send_rpc_on_instance(&instance, "plugin.health", json!({}), health_timeout)
            .await
            .map_err(|e| {
                instance.force_cleanup_sync();
                format!(
                    "sidecar {}@{} health handshake failed: {e}",
                    manifest.plugin_id, manifest.version
                )
            })?;
        let reply: SidecarHealthReply = serde_json::from_value(health_val).map_err(|e| {
            instance.force_cleanup_sync();
            format!(
                "sidecar {}@{} returned invalid health reply: {e}",
                manifest.plugin_id, manifest.version
            )
        })?;
        if !reply.ok
            || !reply.ready
            || reply.plugin_id != manifest.plugin_id
            || reply.version != manifest.version
            || reply.protocol_version != PLUGIN_PROTOCOL_VERSION
        {
            instance.force_cleanup_sync();
            return Err(format!(
                "sidecar {}@{} reported unhealthy or mismatched handshake: {}",
                manifest.plugin_id,
                manifest.version,
                reply.detail.as_deref().unwrap_or("handshake mismatch")
            ));
        }

        instance.healthy.store(true, Ordering::Release);
        self.slots
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, instance);
        Ok(reply)
    }

    /// Invokes a JSON-RPC method on a live non-draining `(plugin_id, version)` slot with a bounded
    /// timeout while holding an in-flight guard so graceful drain waits for completion.
    pub async fn call_rpc(
        &self,
        plugin_id: &str,
        version: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let key = SidecarSlotKey::new(plugin_id, version);
        let instance = self
            .slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("sidecar slot {plugin_id}@{version} is not running"))?;
        let _guard = InFlightGuard::acquire(&instance)?;
        send_rpc_on_instance(&instance, method, params, timeout).await
    }

    /// Detaches `(plugin_id, version)` from new traffic, waits for in-flight RPCs up to `timeout`,
    /// sends best-effort `plugin.shutdown`, terminates the subprocess, and removes any UDS socket.
    pub async fn drain_and_stop(
        &self,
        plugin_id: &str,
        version: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        let key = SidecarSlotKey::new(plugin_id, version);
        let Some(instance) = self
            .slots
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key)
        else {
            return Ok(());
        };
        instance.draining.store(true, Ordering::Release);
        instance.healthy.store(false, Ordering::Release);

        let deadline = Instant::now() + timeout;
        loop {
            let notified = instance.drained_notify.notified();
            if instance.in_flight.load(Ordering::Acquire) == 0 {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            if tokio::time::timeout(deadline - now, notified).await.is_err() {
                break;
            }
        }

        let remaining_inflight = instance.in_flight.load(Ordering::Acquire);
        let shutdown_timeout = Duration::from_millis(
            self.plugin_tunables().sidecar_shutdown_rpc_timeout_ms.max(50),
        );
        // Best-effort graceful shutdown RPC before terminating the subprocess.
        if let Err(err) = send_rpc_on_instance(
            &instance,
            "plugin.shutdown",
            json!({ "reason": "graceful_drain" }),
            shutdown_timeout,
        )
        .await
        {
            eprintln!("[plugin-host] shutdown RPC for {plugin_id}@{version} ended with: {err}");
        }

        if let Some(handle) = instance
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        let child_opt = instance
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut child) = child_opt {
            if let Err(err) = child.start_kill() {
                eprintln!("[plugin-host] start_kill for {plugin_id}@{version} failed: {err}");
            }
            if let Err(err) = child.wait().await {
                eprintln!("[plugin-host] wait for {plugin_id}@{version} failed: {err}");
            }
        }
        if let Some(ref sock) = instance.socket_path {
            if sock.exists() {
                if let Err(err) = std::fs::remove_file(sock) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!(
                            "[plugin-host] failed to remove UDS socket {}: {err}",
                            sock.display()
                        );
                    }
                }
            }
        }

        if remaining_inflight > 0 {
            return Err(format!(
                "sidecar {plugin_id}@{version} drain timed out with {remaining_inflight} in-flight RPC(s)"
            ));
        }
        Ok(())
    }
}

impl Drop for SidecarHost {
    fn drop(&mut self) {
        let slots = self.slots.get_mut().unwrap_or_else(|e| e.into_inner());
        for (_, instance) in slots.iter() {
            instance.force_cleanup_sync();
        }
        slots.clear();
    }
}

async fn wait_for_uds_connect(
    child: &mut Child,
    sock_path: &Path,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<UnixStream, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if sock_path.exists() {
            if let Ok(stream) = UnixStream::connect(sock_path).await {
                return Ok(stream);
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(format!(
                    "UDS sidecar exited before binding socket {} (status={status})",
                    sock_path.display()
                ));
            }
            Ok(None) => {}
            Err(err) => {
                return Err(format!("failed polling UDS sidecar process: {err}"));
            }
        }
        if Instant::now() >= deadline {
            if let Err(err) = child.start_kill() {
                eprintln!("[plugin-host] failed to kill timed-out UDS sidecar: {err}");
            }
            return Err(format!(
                "timed out waiting for UDS sidecar socket {}",
                sock_path.display()
            ));
        }
        tokio::time::sleep(poll_interval).await;
    }
}

fn spawn_jsonrpc_reader(
    reader: Box<dyn AsyncRead + Unpin + Send>,
    pending: PendingMap,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(resp) = serde_json::from_str::<SidecarRpcResponse>(trimmed) else {
                // Ignore unsolicited notifications or non-response frames safely in reader loop.
                continue;
            };
            let tx = pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&resp.id);
            if let Some(sender) = tx {
                let outcome = match resp.error {
                    Some(err) => Err(err),
                    None => Ok(resp.result.unwrap_or(Value::Null)),
                };
                if sender.send(outcome).is_err() {
                    // Caller timed out or was cancelled; ignore closed receiver.
                }
            }
        }
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        map.clear();
    })
}

async fn send_rpc_on_instance(
    instance: &SidecarInstance,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let req_id = instance.next_id.fetch_add(1, Ordering::Relaxed);
    let req = SidecarRpcRequest::new(req_id, method, params);
    let mut encoded = serde_json::to_string(&req)
        .map_err(|e| format!("failed to encode SidecarRpcRequest: {e}"))?;
    encoded.push('\n');

    let (tx, rx) = oneshot::channel();
    instance
        .pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(req_id, tx);

    let write_res = {
        let mut writer = instance.writer.lock().await;
        match writer.write_all(encoded.as_bytes()).await {
            Ok(()) => writer.flush().await,
            Err(err) => Err(err),
        }
    };
    if let Err(err) = write_res {
        instance
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&req_id);
        return Err(format!("sidecar RPC write failed for '{method}': {err}"));
    }

    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(Ok(val))) => Ok(val),
        Ok(Ok(Err(rpc_err))) => Err(format!(
            "sidecar RPC error ({}) for '{method}': {}",
            rpc_err.code, rpc_err.message
        )),
        Ok(Err(_)) => Err(format!(
            "sidecar RPC '{method}' closed before response (process exited)"
        )),
        Err(_) => {
            instance
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            Err(format!(
                "sidecar RPC '{method}' timed out after {}ms",
                timeout.as_millis()
            ))
        }
    }
}
