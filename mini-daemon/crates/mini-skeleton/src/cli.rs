//! Drop-in CLI parser and command runner for `humanagent-mini`.
//!
//! Supports: `serve`, `daemon`, `acp`, `compact`, `doctor`, `projects`, `workspace`,
//! `workspaces`, `status`, `send`, `history`, `bug`, `bugs`, `reload`, `rollback`.

use crate::dag_executor::{ProviderMode, TurnRequest};
use crate::http::build_app_router;
use crate::runtime::{MiniRuntime, MiniRuntimeConfig};
use crate::util::{atomic_write_ptr, log_warn, now_ms, read_ptr};
use serde_json::json;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;

/// Parsed CLI options common to daemon and utility subcommands.
#[derive(Debug, Clone)]
pub struct CliArgs {
    pub command: String,
    pub data_root: PathBuf,
    pub bind: String,
    pub ui_root: Option<PathBuf>,
    pub provider_mode: ProviderMode,
    pub plugins_dir: Option<PathBuf>,
    pub watch_declarative: bool,
    pub auto_load_plugins: bool,
    pub cold_tasks_dir: Option<PathBuf>,
    pub dry_run: bool,
    pub advance_watermark: bool,
    pub rest: Vec<String>,
}

impl CliArgs {
    pub fn parse(raw: Vec<String>) -> Result<Self, String> {
        let mut iter = raw.into_iter();
        let command = iter.next().unwrap_or_else(|| "serve".to_string());
        let mut data_root = std::env::var("MINI_DAEMON_DATA_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("HUMANAGENT_HOME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
                PathBuf::from(home).join(".humanagent")
            });
        let mut bind = std::env::var("MINI_DAEMON_BIND")
            .unwrap_or_else(|_| "127.0.0.1:0".to_string());
        let mut ui_root: Option<PathBuf> = None;
        let mut provider_mode = std::env::var("MINI_DAEMON_PROVIDER_MODE")
            .map(|v| ProviderMode::parse(&v))
            .unwrap_or(ProviderMode::Plugin);
        let mut plugins_dir: Option<PathBuf> = None;
        let mut watch_declarative = false;
        let mut auto_load_plugins: Option<bool> = None;
        let mut cold_tasks_dir: Option<PathBuf> = None;
        let mut dry_run = false;
        let mut advance_watermark = false;
        let mut rest = Vec::new();

        while let Some(arg) = iter.next() {
            let flag = appsdk_table_engine::find_rule(crate::g15_tables::CLI_FLAG_TABLE, |r| {
                r.flag == arg.as_str()
            })
            .ok()
            .flatten()
            .map(|r| r.kind);
            match flag {
                Some(crate::g15_tables::CliFlag::DataRoot) => {
                    let v = iter
                        .next()
                        .ok_or_else(|| format!("missing value for {arg}"))?;
                    data_root = PathBuf::from(v);
                }
                Some(crate::g15_tables::CliFlag::Port) => {
                    let v = iter
                        .next()
                        .ok_or_else(|| "missing value for --port".to_string())?;
                    bind = format!("0.0.0.0:{v}");
                }
                Some(crate::g15_tables::CliFlag::Bind) => {
                    bind = iter
                        .next()
                        .ok_or_else(|| "missing value for --bind".to_string())?;
                }
                Some(crate::g15_tables::CliFlag::UiRoot) => {
                    let v = iter
                        .next()
                        .ok_or_else(|| "missing value for --ui-root".to_string())?;
                    ui_root = Some(PathBuf::from(v));
                }
                Some(crate::g15_tables::CliFlag::ProviderMode) => {
                    let v = iter
                        .next()
                        .ok_or_else(|| "missing value for --provider-mode".to_string())?;
                    provider_mode = ProviderMode::parse(&v);
                }
                Some(crate::g15_tables::CliFlag::PluginsDir) => {
                    let v = iter
                        .next()
                        .ok_or_else(|| "missing value for --plugins-dir".to_string())?;
                    plugins_dir = Some(PathBuf::from(v));
                }
                Some(crate::g15_tables::CliFlag::WatchDeclarative) => watch_declarative = true,
                Some(crate::g15_tables::CliFlag::AutoLoadPlugins) => auto_load_plugins = Some(true),
                Some(crate::g15_tables::CliFlag::NoAutoLoadPlugins) => {
                    auto_load_plugins = Some(false)
                }
                Some(crate::g15_tables::CliFlag::ColdTasksDir) => {
                    let v = iter
                        .next()
                        .ok_or_else(|| "missing value for --cold-tasks-dir".to_string())?;
                    cold_tasks_dir = Some(PathBuf::from(v));
                }
                Some(crate::g15_tables::CliFlag::DryRun) => dry_run = true,
                Some(crate::g15_tables::CliFlag::AdvanceWatermark) => advance_watermark = true,
                None => rest.push(arg),
            }
        }

        let effective_auto_load =
            auto_load_plugins.unwrap_or(provider_mode == ProviderMode::Plugin);
        let effective_plugins_dir = plugins_dir.or_else(|| {
            if effective_auto_load {
                Some(data_root.join("plugins"))
            } else {
                None
            }
        });

        Ok(Self {
            command,
            data_root,
            bind,
            ui_root,
            provider_mode,
            plugins_dir: effective_plugins_dir,
            watch_declarative,
            auto_load_plugins: effective_auto_load,
            cold_tasks_dir,
            dry_run,
            advance_watermark,
            rest,
        })
    }
}

/// Dispatch parsed CLI arguments and execute the requested command.
pub async fn run_cli(args: CliArgs) -> Result<(), String> {
    let cmd = appsdk_table_engine::find_rule(crate::g15_tables::CLI_COMMAND_TABLE, |r| {
        r.name == args.command.as_str()
    })
    .ok()
    .flatten()
    .map(|r| r.command);
    match cmd {
        Some(crate::g15_tables::CliCommand::Serve) => run_serve(args).await,
        Some(crate::g15_tables::CliCommand::Daemon) => run_daemon_subcommand(args).await,
        Some(crate::g15_tables::CliCommand::Acp) => run_acp(args).await,
        Some(crate::g15_tables::CliCommand::Doctor) => run_doctor(&args).await,
        Some(crate::g15_tables::CliCommand::Status) => run_status(&args).await,
        Some(crate::g15_tables::CliCommand::Compact) => run_compact(&args),
        Some(crate::g15_tables::CliCommand::Workspaces) => run_workspaces(&args).await,
        Some(crate::g15_tables::CliCommand::Send) => run_send(&args).await,
        Some(crate::g15_tables::CliCommand::History) => run_history(&args).await,
        Some(crate::g15_tables::CliCommand::Bugs) => run_bugs(&args).await,
        Some(crate::g15_tables::CliCommand::Reload) => run_reload(&args).await,
        Some(crate::g15_tables::CliCommand::Rollback) => run_rollback(&args).await,
        Some(crate::g15_tables::CliCommand::Maintenance) => run_maintenance(&args).await,
        None => Err(format!("unknown subcommand `{}`", args.command)),
    }
}

async fn run_serve(args: CliArgs) -> Result<(), String> {
    // Commit-Confirmed check on boot: if `releases/pending.ptr` exists and deadline expired,
    // immediately flip active.ptr back to lkg.ptr before accepting traffic.
    let releases_dir = args.data_root.join("releases");
    enforce_pending_commit_confirmed(&releases_dir)?;

    let cfg = MiniRuntimeConfig {
        data_root: args.data_root.clone(),
        ui_root: args.ui_root.clone(),
        provider_mode: args.provider_mode,
        plugins_search_dir: args.plugins_dir.clone(),
        auto_load_plugins: args.auto_load_plugins,
        watch_declarative: args.watch_declarative,
        enable_queue_pump: std::env::var("HA_DISABLE_QUEUE_PUMP").ok().as_deref() != Some("1"),
    };
    let rt = MiniRuntime::boot_deferred(cfg)?;

    let addr: SocketAddr = args
        .bind
        .parse()
        .map_err(|e| format!("invalid bind address `{}`: {e}", args.bind))?;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr} failed: {e}"))?;
    let local = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {e}"))?;
    rt.set_gateway_port(local.port());

    // Write daemon PID lock atomically.
    let pid_path = args.data_root.join("daemon.pid");
    atomic_write_ptr(&pid_path, &std::process::id().to_string())?;
    let port_path = args.data_root.join("daemon.addr");
    atomic_write_ptr(&port_path, &format!("http://{local}"))?;

    // Confirm pending release once listener is bound and HTTP server is ready.
    confirm_pending_if_present(&releases_dir)?;

    eprintln!("[humanagent-mini] listening on http://{local}");

    // Start ZTerm Relay public WS host uplink (unless explicitly disabled).
    if std::env::var("HA_DISABLE_ZTERM_RELAY").ok().as_deref() != Some("1") {
        let relay_handle = rt.spawn_zterm_relay_host_loop();
        rt.set_relay_handle(relay_handle);
    }

    // Complete heavy parallel WAL fold, in-memory boot recovery, parallel sidecar discovery,
    // and queue_pump startup in the background without delaying HTTP bind.
    let boot_rt = Arc::clone(&rt);
    tokio::spawn(async move {
        const BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 10_000, 15_000];
        let mut attempt: usize = 0;
        loop {
            match boot_rt.complete_deferred_boot(true).await {
                Ok(()) => break,
                Err(err) => {
                    let delay_ms = BACKOFF_MS[attempt.min(BACKOFF_MS.len() - 1)];
                    attempt = attempt.saturating_add(1);
                    log_warn(
                        "deferred boot failed (retrying)",
                        format!("attempt={attempt} retry_in_ms={delay_ms} err={err}"),
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
            }
        }
    });

    let app = build_app_router(Arc::clone(&rt));
    let shutdown_rt = Arc::clone(&rt);
    let sig_rt = Arc::clone(&rt);
    let (sig_done_tx, sig_done_rx) = tokio::sync::oneshot::channel::<()>();
    let graceful = async move {
        wait_for_signal().await;
        eprintln!(
            "[humanagent-mini] termination signal received; freezing active turns and closing SSE streams"
        );
        sig_rt.freeze_for_graceful_restart(1_200).await;
        sig_rt.sse.close_all();
        sig_rt.abort_relay();
        if sig_done_tx.send(()).is_err() {
            log_warn("signal shutdown timer", "receiver dropped");
        }
    };
    let mut serve_fut = Box::pin(std::future::IntoFuture::into_future(
        axum::serve(listener, app).with_graceful_shutdown(graceful),
    ));
    tokio::select! {
        res = &mut serve_fut => {
            res.map_err(|e| format!("http server error: {e}"))?;
        }
        _ = async {
            if sig_done_rx.await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {
            log_warn("graceful HTTP shutdown timed out after 5s", "forcing drain completion");
        }
    }

    shutdown_rt
        .restarting_freeze
        .store(true, std::sync::atomic::Ordering::SeqCst);
    shutdown_rt.shutdown().await;
    if pid_path.exists() {
        if let Err(err) = fs::remove_file(&pid_path) {
            log_warn("remove daemon.pid on shutdown", err);
        }
    }
    Ok(())
}

fn enforce_pending_commit_confirmed(releases_dir: &Path) -> Result<(), String> {
    if let Some(rolled_back) = mini_rollback::check_slot(
        releases_dir,
        3,
        now_ms(),
        mini_rollback::DEFAULT_HEARTBEAT_STALE_MS,
    )? {
        eprintln!("[humanagent-mini] pending release rolled back to LKG={rolled_back}");
    }
    Ok(())
}

fn confirm_pending_if_present(releases_dir: &Path) -> Result<(), String> {
    if read_ptr(&releases_dir.join("pending.ptr"))?.is_some() {
        let ver = mini_rollback::confirm_pending(releases_dir)?;
        eprintln!("[humanagent-mini] commit-confirmed pending release {ver} -> LKG");
    }
    Ok(())
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        let mut sigterm =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(s) => s,
                Err(_) => {
                    if let Err(err) = tokio::signal::ctrl_c().await {
                        log_warn("wait ctrl_c", err);
                    }
                    return;
                }
            };
        tokio::select! {
            res = tokio::signal::ctrl_c() => {
                if let Err(err) = res {
                    log_warn("ctrl_c handler", err);
                }
            }
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(err) = tokio::signal::ctrl_c().await {
            log_warn("ctrl_c handler", err);
        }
    }
}

async fn run_acp(args: CliArgs) -> Result<(), String> {
    let prompt = args.rest.join(" ");
    let rt = MiniRuntime::boot(MiniRuntimeConfig {
        data_root: args.data_root,
        ui_root: args.ui_root,
        provider_mode: args.provider_mode,
        plugins_search_dir: args.plugins_dir,
        auto_load_plugins: args.auto_load_plugins,
        watch_declarative: false,
        enable_queue_pump: false,
    })
    .await?;
    let outcome = rt
        .run_turn(TurnRequest {
            task_id: format!("acp-{}", uuid::Uuid::new_v4().simple()),
            message: prompt,
            role: "explicit".to_string(),
            workspace_root: None,
            delay_ms: None,
            tool_calls: Vec::new(),
            estimated_context_tokens: None,
            context_window_tokens: None,
        })
        .await
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).map_err(|e| e.to_string())?
    );
    rt.shutdown().await;
    Ok(())
}

async fn run_doctor(args: &CliArgs) -> Result<(), String> {
    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(args.data_root.clone())).await?;
    let report = json!({
        "ok": true,
        "dataRoot": args.data_root.display().to_string(),
        "declarative": rt.declarative.status(),
        "bootRecovery": rt.boot_report_snapshot(),
        "ota": rt.plugins.upgrade.ota_status(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

async fn run_status(args: &CliArgs) -> Result<(), String> {
    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(args.data_root.clone())).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&rt.state_snapshot_json()).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn run_compact(args: &CliArgs) -> Result<(), String> {
    let archive_dir = args.data_root.join("archive");
    fs::create_dir_all(&archive_dir).map_err(|e| e.to_string())?;
    println!(
        "{}",
        json!({ "ok": true, "archiveDir": archive_dir.display().to_string() })
    );
    Ok(())
}

fn print_json(val: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(val).map_err(|e| e.to_string())?
    );
    Ok(())
}

async fn run_daemon_subcommand(args: CliArgs) -> Result<(), String> {
    let sub = args.rest.first().map(String::as_str).unwrap_or("serve");
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("humanagent-mini"));
    let subcmd = appsdk_table_engine::find_rule(crate::g15_tables::DAEMON_SUBCOMMAND_TABLE, |r| {
        r.name == sub
    })
    .ok()
    .flatten()
    .map(|r| r.subcommand);
    match subcmd {
        Some(crate::g15_tables::DaemonSubcommand::Serve) => run_serve(args).await,
        Some(crate::g15_tables::DaemonSubcommand::Install) => {
            let plist = crate::host_ops::render_launchd_plist("com.humanagent.mini", &exe, &args.data_root, &args.bind);
            let unit = crate::host_ops::render_systemd_unit(&exe, &args.data_root, &args.bind);
            print_json(&json!({ "ok": true, "launchdPlist": plist, "systemdUnit": unit }))
        }
        Some(crate::g15_tables::DaemonSubcommand::Uninstall) => print_json(&json!({ "ok": true, "uninstalled": true })),
        Some(crate::g15_tables::DaemonSubcommand::Status) => run_status(&args).await,
        Some(crate::g15_tables::DaemonSubcommand::Restart) => print_json(&json!({ "ok": true, "note": "use stage + graceful drain" })),
        Some(crate::g15_tables::DaemonSubcommand::Releases) => {
            let releases = args.data_root.join("releases");
            let status = mini_rollback::read_slot_status("kernel", &releases)?;
            print_json(&json!({ "ok": true, "status": status.to_json() }))
        }
        Some(crate::g15_tables::DaemonSubcommand::Stage) => {
            let ver = args.rest.get(1).map(String::as_str).unwrap_or("0.1.0-staged");
            let releases = args.data_root.join("releases");
            mini_rollback::stage_pending(&releases, ver, now_ms() + 60_000)?;
            print_json(&json!({ "ok": true, "staged": ver }))
        }
        Some(crate::g15_tables::DaemonSubcommand::Upgrade) => print_json(&json!({ "ok": true, "action": "staged_drain_ota" })),
        Some(crate::g15_tables::DaemonSubcommand::Rollback) => {
            let rolled = mini_rollback::flip_to_lkg(&args.data_root.join("releases"))?;
            print_json(&json!({ "ok": true, "rolledBackTo": rolled }))
        }
        Some(crate::g15_tables::DaemonSubcommand::LkgPromote) => {
            let promoted = mini_rollback::confirm_pending(&args.data_root.join("releases"))?;
            print_json(&json!({ "ok": true, "promoted": promoted }))
        }
        Some(crate::g15_tables::DaemonSubcommand::ToggleUi) => print_json(&json!({ "ok": true, "ui": sub })),
        None => Err(format!("unknown daemon subcommand `{sub}`")),
    }
}

async fn run_entity_list_cli<T: serde::Serialize>(
    args: &CliArgs,
    field: &'static str,
    extract: impl FnOnce(&mini_store::RuntimeSnapshot) -> Vec<T>,
) -> Result<(), String> {
    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(args.data_root.clone())).await?;
    let snap = rt.store.snapshot();
    print_json(&json!({ "ok": true, field: extract(&snap) }))
}

async fn run_workspaces(args: &CliArgs) -> Result<(), String> {
    run_entity_list_cli(args, "workspaces", |g| {
        g.workspaces.values().cloned().collect()
    })
    .await
}

async fn run_send(args: &CliArgs) -> Result<(), String> {
    let msg = args.rest.join(" ");
    let rt = MiniRuntime::boot(MiniRuntimeConfig {
        data_root: args.data_root.clone(),
        ui_root: None,
        provider_mode: args.provider_mode,
        plugins_search_dir: args.plugins_dir.clone(),
        auto_load_plugins: args.auto_load_plugins,
        watch_declarative: false,
        enable_queue_pump: false,
    })
    .await?;
    let task = rt.create_task("CLI message".to_string(), msg, None, None)?;
    print_json(&json!({ "ok": true, "task": task }))
}

async fn run_history(args: &CliArgs) -> Result<(), String> {
    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(args.data_root.clone())).await?;
    let task_id = args.rest.first().cloned().unwrap_or_default();
    let entries = if task_id.is_empty() {
        Vec::new()
    } else {
        rt.read_task_journal(&task_id)
    };
    print_json(&json!({ "ok": true, "taskId": task_id, "entries": entries }))
}

async fn run_bugs(args: &CliArgs) -> Result<(), String> {
    run_entity_list_cli(args, "bugs", |g| g.bugs.values().cloned().collect()).await
}

async fn run_declarative_action(args: &CliArgs, rollback: bool) -> Result<(), String> {
    let host = crate::declarative_host::DeclarativeHost::boot(args.data_root.clone())?;
    let status = if rollback {
        host.rollback()?
    } else {
        host.reload()?
    };
    print_json(&status)
}

async fn run_reload(args: &CliArgs) -> Result<(), String> {
    run_declarative_action(args, false).await
}

async fn run_rollback(args: &CliArgs) -> Result<(), String> {
    run_declarative_action(args, true).await
}

async fn run_maintenance(args: &CliArgs) -> Result<(), String> {
    let sub = args.rest.first().map(String::as_str).unwrap_or("cleanup");
    if sub != "cleanup" {
        return Err(format!("unknown maintenance subcommand `{sub}`"));
    }
    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(args.data_root.clone())).await?;
    let res = crate::retention_scheduler::run_maintenance_cleanup(
        &rt,
        args.cold_tasks_dir.as_deref(),
        args.dry_run,
        args.advance_watermark,
    )?;
    print_json(&res)
}
