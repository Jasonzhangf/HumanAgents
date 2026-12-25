use ha_config::{resolve_kernel_config, KernelRuntimeConfig};
use ha_runtime::KernelRuntime;
use ha_server::auth::AllowAllPolicy;
use ha_server::build_router_with_options;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const CLI_USAGE: &str = "Usage: humanagent-rs <serve|acp|compact|doctor|projects|workspace <list|show|create|create-project>|workspaces|status|send|history|bug <list|show|create|dispatch|update|close|reopen>|bugs|daemon <install|status|restart|uninstall|releases|upgrade|rollback>> [--url URL] [--port N] [--project ID|NAME|CWD] [--cwd PATH] [--name NAME] [--mkdir] [--message TEXT] [--file PATH] [--feedback TEXT] [--dispatch] [--stdin] [--wait] [--timeout SECS] [--limit N] [--json]";

fn read_arg(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerCliAction {
    Help,
    ClientProxy,
    ProbeTcc,
    DryrunCache,
    Compact,
    Doctor,
    Daemon,
    Acp,
    Serve,
}

const SERVER_CLI_COMMAND_TABLE: &[(&[&str], ServerCliAction)] = &[
    (&["--help", "-h", "help"], ServerCliAction::Help),
    (
        &["projects", "workspace", "workspaces", "status", "send", "history", "bug", "bugs"],
        ServerCliAction::ClientProxy,
    ),
    (&["probe-tcc"], ServerCliAction::ProbeTcc),
    (&["dryrun-cache"], ServerCliAction::DryrunCache),
    (&["compact"], ServerCliAction::Compact),
    (&["doctor"], ServerCliAction::Doctor),
    (&["daemon"], ServerCliAction::Daemon),
    (&["acp"], ServerCliAction::Acp),
    (&["serve"], ServerCliAction::Serve),
];

fn resolve_server_cli_action(cmd: &str) -> ServerCliAction {
    appsdk_table_engine::find_rule(SERVER_CLI_COMMAND_TABLE, |(names, _)| names.contains(&cmd))
        .expect("SERVER_CLI_COMMAND_TABLE must be conflict-free")
        .map(|(_, action)| *action)
        .unwrap_or(ServerCliAction::Serve)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DaemonCliAction {
    SetHeadless(bool),
    Stage,
    Upgrade,
    Rollback,
    LkgPromote,
    ServiceLifecycle,
}

// @table:protocols object=DaemonCliSubcommand module=main dir=cli
const DAEMON_CLI_SUBCOMMAND_TABLE: &[(&str, DaemonCliAction)] = &[
    ("enable-ui", DaemonCliAction::SetHeadless(false)),
    ("disable-ui", DaemonCliAction::SetHeadless(true)),
    ("stage", DaemonCliAction::Stage),
    ("upgrade", DaemonCliAction::Upgrade),
    ("rollback", DaemonCliAction::Rollback),
    ("lkg-promote", DaemonCliAction::LkgPromote),
];

fn resolve_daemon_cli_action(sub: &str) -> DaemonCliAction {
    appsdk_table_engine::find_rule(DAEMON_CLI_SUBCOMMAND_TABLE, |(name, _)| *name == sub)
        .expect("DAEMON_CLI_SUBCOMMAND_TABLE must be conflict-free")
        .map(|&(_, action)| action)
        .unwrap_or(DaemonCliAction::ServiceLifecycle)
}

struct RuntimeLockGuard {
    path: PathBuf,
}

impl Drop for RuntimeLockGuard {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_file(&self.path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-server][main] remove runtime lock failed: {err}");
            }
        }
    }
}

fn is_process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let Ok(pid_i32) = i32::try_from(pid) else {
            return false;
        };
        if pid_i32 <= 0 {
            return false;
        }
        // SAFETY: kill(pid, 0) probes process existence without delivering any signal.
        let rc = unsafe { kill(pid_i32, 0) };
        rc == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied
    }
    #[cfg(not(unix))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

fn acquire_runtime_lock(data_root: &Path) -> Result<RuntimeLockGuard, String> {
    std::fs::create_dir_all(data_root)
        .map_err(|e| format!("failed to create {}: {e}", data_root.display()))?;
    let lock_path = data_root.join("runtime.lock");
    if lock_path.exists() {
        if let Ok(raw) = std::fs::read_to_string(&lock_path) {
            if let Ok(pid) = raw.trim().parse::<u32>() {
                if pid != std::process::id() && is_process_alive(pid) {
                    return Err(format!(
                        "Another humanagent-rs instance (PID {pid}) already holds {}",
                        lock_path.display()
                    ));
                }
            }
        }
        if let Err(err) = std::fs::remove_file(&lock_path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-server][main] remove stale lock failed: {err}");
            }
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .map_err(|e| format!("failed to create {}: {e}", lock_path.display()))?;
    use std::io::Write;
    writeln!(f, "{}", std::process::id())
        .map_err(|e| format!("failed to write {}: {e}", lock_path.display()))?;
    Ok(RuntimeLockGuard { path: lock_path })
}

#[cfg(target_os = "macos")]
extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

extern "C" {
    fn mi_collect(force: bool);
}

fn release_unused_allocator_pages() {
    // SAFETY: `mi_collect(true)` asks the active global mimalloc allocator to purge unused pages.
    unsafe {
        mi_collect(true);
    }
    #[cfg(target_os = "macos")]
    unsafe {
        let _ignored = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

fn print_json_or_exit(res: Result<serde_json::Value, String>, err_prefix: &str) {
    match res {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
        Err(e) => {
            eprintln!("{err_prefix}: {e}");
            std::process::exit(1);
        }
    }
}

fn require_binary_arg(args: &[String], sub: &str) -> PathBuf {
    read_arg(args, "--binary")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            eprintln!("Daemon {sub} error: --binary <PATH> is required");
            std::process::exit(1);
        })
}

fn run_dryrun_cache(args: &[String]) {
    let as_json = args.iter().any(|a| a == "--json");
    let synthetic = args.iter().any(|a| a == "--synthetic");
    let default_dir = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".humanagent").join("debug").join("model-samples"))
        .unwrap_or_else(|_| PathBuf::from(".humanagent/debug/model-samples"));
    let report = if synthetic {
        let out_dir = read_arg(args, "--out-dir")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_dir.join("dryrun-synthetic"));
        ha_operators::model_sample_op::run_synthetic_cache_dryrun(&out_dir)
    } else {
        let dir = read_arg(args, "--dir")
            .map(PathBuf::from)
            .unwrap_or(default_dir);
        ha_operators::model_sample_op::analyze_sample_dir(&dir)
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        return;
    }
    println!(
        "dryrun-cache: scanned={} valid={} groups={} pairs={} tools_match={}/{} instructions_match={}/{} avg_prefix_hit={:.1}%{}",
        report.scanned_files,
        report.valid_samples,
        report.cache_key_groups,
        report.compared_pairs,
        report.pairs_with_tools_match,
        report.compared_pairs,
        report.pairs_with_instructions_match,
        report.compared_pairs,
        report.avg_theoretical_prefix_hit_pct,
        report
            .avg_actual_cache_hit_pct
            .map(|v| format!(" avg_actual_cache_hit={v:.1}%"))
            .unwrap_or_default()
    );
    for p in &report.pairs {
        println!(
            "  [{}] tools={} instr={} msgs={}/{} prefix={:.1}%{} div={}",
            p.cache_key,
            p.tools_identical,
            p.instructions_identical,
            p.matched_input_messages,
            p.prev_input_messages,
            p.theoretical_prefix_hit_pct,
            p.actual_cache_hit_pct
                .map(|v| format!(" actual={v:.1}%"))
                .unwrap_or_default(),
            p.first_divergence.as_deref().unwrap_or("none (100% prefix match)")
        );
    }
}

async fn run_daemon_cli(args: &[String], cfg: &KernelRuntimeConfig, ui_root: &Path) {
    let sub = args.get(1).map(String::as_str).unwrap_or("status");
    match resolve_daemon_cli_action(sub) {
        DaemonCliAction::SetHeadless(headless) => {
            if !headless {
                if let Some(base) = read_arg(args, "--from").or_else(|| cfg.ceo_url.clone()) {
                    let bundle_url =
                        format!("{}/api/daemon/releases/ui-bundle", base.trim_end_matches('/'));
                    match reqwest::Client::new()
                        .get(&bundle_url)
                        .timeout(std::time::Duration::from_secs(60))
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => {
                            if let Ok(v) = r.json::<serde_json::Value>().await {
                                if let Some(files) = v.get("files").and_then(|f| f.as_array()) {
                                    for item in files {
                                        let rel =
                                            item.get("path").and_then(|x| x.as_str()).unwrap_or("");
                                        let content = item
                                            .get("content")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("");
                                        if rel.is_empty()
                                            || rel.contains("..")
                                            || rel.starts_with('/')
                                        {
                                            continue;
                                        }
                                        let dest = ui_root.join(rel);
                                        if let Some(parent) = dest.parent() {
                                            if let Err(err) = std::fs::create_dir_all(parent) {
                                                eprintln!("[ha-server][main] create_dir_all failed: {err}");
                                            }
                                        }
                                        if let Err(e) = std::fs::write(&dest, content) {
                                            eprintln!(
                                                "enable-ui warning: failed to write {}: {e}",
                                                dest.display()
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        Ok(r) => eprintln!("enable-ui warning: {bundle_url} returned HTTP {}", r.status()),
                        Err(e) => eprintln!("enable-ui warning: failed to fetch {bundle_url}: {e}"),
                    }
                }
            }
            if let Err(e) = ha_server::daemon::set_headless_in_config_toml(&cfg.data_root, headless)
            {
                eprintln!("{sub} error: {e}");
                std::process::exit(1);
            }
            let restart = ha_server::daemon::run_daemon_subcommand(
                "restart",
                &cfg.data_root,
                ui_root,
                cfg.port,
                None,
                None,
            )
            .ok();
            let mut out = serde_json::json!({
                "ok": true,
                "mode": if headless { "headless" } else { "embedded-ui" },
                "restart": restart,
            });
            if !headless {
                out["uiRoot"] = serde_json::json!(ui_root.display().to_string());
            }
            print_json_or_exit(Ok(out), sub);
        }
        DaemonCliAction::Stage => {
            let bin_path = require_binary_arg(args, "stage");
            let staged_ui = read_arg(args, "--ui-dir").map(PathBuf::from);
            let ver_tag = read_arg(args, "--version");
            let notes = read_arg(args, "--notes");
            match ha_server::daemon::stage_pending_release(
                &cfg.data_root,
                &bin_path,
                staged_ui.as_deref(),
                ver_tag.as_deref(),
                notes.as_deref(),
                "local_stage",
                None,
            ) {
                Ok(entry) => {
                    let loopback = std::net::Ipv4Addr::LOCALHOST;
                    let notify_url =
                        format!("http://{loopback}:{}/api/daemon/update/notify", cfg.port);
                    let notified = reqwest::Client::new()
                        .post(&notify_url)
                        .timeout(std::time::Duration::from_secs(3))
                        .send()
                        .await
                        .map(|r| r.status().is_success())
                        .unwrap_or(false);
                    print_json_or_exit(
                        Ok(serde_json::json!({
                            "ok": true,
                            "staged": entry,
                            "notifiedRunningDaemon": notified,
                            "restartScheduled": false,
                        })),
                        "Daemon stage error",
                    );
                }
                Err(e) => print_json_or_exit(Err(e), "Daemon stage error"),
            }
        }
        DaemonCliAction::Upgrade => {
            let bin_path = require_binary_arg(args, "upgrade");
            let ver_tag = read_arg(args, "--version");
            match ha_server::daemon::stage_and_activate_release(
                &cfg.data_root,
                &bin_path,
                ver_tag.as_deref(),
            ) {
                Ok(staged) => {
                    let restart_res = ha_server::daemon::run_daemon_subcommand(
                        "restart",
                        &cfg.data_root,
                        ui_root,
                        cfg.port,
                        None,
                        None,
                    );
                    let healthy = restart_res
                        .as_ref()
                        .ok()
                        .and_then(|v| v.get("health"))
                        .is_some_and(|h| !h.is_null());
                    if !healthy
                        && staged
                            .get("canRollback")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                    {
                        let rb = ha_server::daemon::rollback_daemon_release(&cfg.data_root).ok();
                        if let Err(err) = ha_server::daemon::run_daemon_subcommand(
                            "restart",
                            &cfg.data_root,
                            ui_root,
                            cfg.port,
                            None,
                            None,
                        ) {
                            eprintln!("[ha-server][main] rollback restart failed: {err}");
                        }
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "ok": false,
                                "autoRolledBack": true,
                                "reason": "health_probe_failed_after_upgrade",
                                "staged": staged,
                                "rollback": rb,
                            }))
                            .unwrap_or_default()
                        );
                        std::process::exit(1);
                    }
                    print_json_or_exit(
                        Ok(serde_json::json!({
                            "ok": true,
                            "staged": staged,
                            "restart": restart_res.ok(),
                        })),
                        "Daemon upgrade error",
                    );
                }
                Err(e) => print_json_or_exit(Err(e), "Daemon upgrade error"),
            }
        }
        DaemonCliAction::Rollback if args.iter().any(|a| a == "--reverse") => {
            print_json_or_exit(
                ha_server::daemon::reverse_rollback_release(&cfg.data_root),
                "Daemon reverse rollback error",
            );
        }
        DaemonCliAction::LkgPromote => {
            print_json_or_exit(
                ha_server::daemon::promote_current_to_lkg(&cfg.data_root, "manual", 0, 0),
                "Daemon LKG promote error",
            );
        }
        DaemonCliAction::Rollback | DaemonCliAction::ServiceLifecycle => {
            let node_id_ov = read_arg(args, "--node-id");
            let role_ov = read_arg(args, "--role");
            print_json_or_exit(
                ha_server::daemon::run_daemon_subcommand(
                    sub,
                    &cfg.data_root,
                    ui_root,
                    cfg.port,
                    node_id_ov.as_deref(),
                    role_ov.as_deref(),
                ),
                "Daemon error",
            );
        }
    }
}

async fn run_serve(cfg: KernelRuntimeConfig, ui_root: PathBuf) {
    if let Err(err) = ha_server::daemon::ensure_node_identity(&cfg.data_root, None, None, cfg.port) {
        eprintln!("[ha-server][main] ensure_node_identity failed: {err}");
    }
    let _runtime_lock = acquire_runtime_lock(&cfg.data_root).unwrap_or_else(|e| {
        eprintln!("Fatal: {e}");
        std::process::exit(1);
    });

    if let Some(recovered) =
        ha_server::daemon::check_and_trigger_startup_disaster_recovery(&cfg.data_root)
    {
        if recovered.get("dryRun").and_then(|v| v.as_bool()).unwrap_or(true) {
            eprintln!("[DRY-RUN] System disaster crash-loop detected (no overwrite): {recovered}");
        } else {
            eprintln!("System disaster crash-loop detected; rolled back to LKG backup: {recovered}");
            drop(_runtime_lock);
            if let Err(err) = ha_server::daemon::run_daemon_subcommand(
                "restart",
                &cfg.data_root,
                &ui_root,
                cfg.port,
                None,
                None,
            ) {
                eprintln!("[ha-server][main] disaster recovery restart failed: {err}");
            }
            return;
        }
    }

    let runtime = KernelRuntime::new(cfg.clone(), false);
    ha_plugins::install_default_plugins(&runtime);
    runtime.restore_and_spawn_patrol_jobs();
    release_unused_allocator_pages();
    {
        let rt_lkg = Arc::clone(&runtime);
        let lkg_data_root = cfg.data_root.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                release_unused_allocator_pages();
                let uptime = rt_lkg.uptime_secs();
                let ok_reqs = rt_lkg.successful_requests_count();
                if let Some(promoted) =
                    ha_server::daemon::maybe_auto_promote_lkg(&lkg_data_root, uptime, ok_reqs)
                {
                    rt_lkg.broadcast_update("daemon.lkg_promoted", promoted);
                }
            }
        });
    }
    {
        let rt_ota = Arc::clone(&runtime);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            loop {
                drop(ha_server::node_proxy::run_wifi_ota_auto_download_once(&rt_ota).await);
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
            }
        });
    }
    {
        let rt_compact = Arc::clone(&runtime);
        tokio::spawn(async move {
            // Low-peak daily maintenance: first pass after 6h, then every 24h.
            tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
            loop {
                let rt_pass = Arc::clone(&rt_compact);
                let result = tokio::task::spawn_blocking(move || {
                    rt_pass.run_compaction(7, None, false)
                })
                .await;
                match result {
                    Ok(Ok(report)) => {
                        eprintln!(
                            "[compactor] daily compaction finished: tasks_packed={} tickets {}=>{} bugs {}=>{} bytes_saved~{}",
                            report.tasks_packed,
                            report.tickets_before_lines,
                            report.tickets_after_lines,
                            report.bugs_before_lines,
                            report.bugs_after_lines,
                            report.bytes_saved_estimate
                        );
                    }
                    Ok(Err(err)) => eprintln!("[compactor] daily compaction failed: {err}"),
                    Err(err) => eprintln!("[compactor] daily compaction join failed: {err}"),
                }
                tokio::time::sleep(std::time::Duration::from_secs(24 * 3600)).await;
            }
        });
    }
    let qqbot_port = cfg.port;
    let effective_ui_root = if cfg.headless { None } else { Some(ui_root) };
    let app = build_router_with_options(Arc::clone(&runtime), effective_ui_root, Arc::new(AllowAllPolicy));
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("humanagent-rs startup failed: failed to bind TCP listener on {bind_addr}: {err}");
            std::process::exit(1);
        }
    };
    let local = match listener.local_addr() {
        Ok(l) => l,
        Err(err) => {
            eprintln!("humanagent-rs startup failed: failed to get local address: {err}");
            std::process::exit(1);
        }
    };
    // Decide before serving the gate resolution endpoint. Deferring boot_graph
    // checks briefly keeps TCP bind + UI first-paint reconnect contention-free.
    if !runtime.get_startup_inference_gate().paused {
        let boot_rt = Arc::clone(&runtime);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            if !boot_rt.is_restarting_freeze() && !boot_rt.get_startup_inference_gate().paused {
                boot_rt.check_boot_projects().await;
            }
        });
    }
    if runtime.is_active_ceo_node() {
        let qqbot_rt = runtime;
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let st = qqbot_rt.qqbot_status().await;
            if st.get("sdkInstalled").and_then(|v| v.as_bool()).unwrap_or(false)
                && st.get("hasCredentials").and_then(|v| v.as_bool()).unwrap_or(false)
                && !st.get("gatewayConnected").and_then(|v| v.as_bool()).unwrap_or(false)
            {
                if let Err(err) = qqbot_rt.qqbot_start_gateway(qqbot_port).await {
                    eprintln!("[qqbot] background gateway auto-start failed: {err}");
                }
            }
        });
    }
    let mode_label = if cfg.headless { "headless" } else { "embedded-ui" };
    println!(
        "HumanAgent Rust Daemon listening on http://{local} [mode: {mode_label}, acp: /acp, concurrency: {}, context: {}]",
        cfg.max_concurrent_tasks, cfg.context_window_tokens
    );
    if let Err(err) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    {
        eprintln!("humanagent-rs startup failed: axum server failed: {err}");
        std::process::exit(1);
    }
}

fn detect_startup_low_power(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--no-low-power") {
        return false;
    }
    if args.iter().any(|a| a == "--low-power") {
        return true;
    }
    if let Ok(val) = std::env::var("HUMANAGENT_LOW_POWER") {
        if let Some(enabled) = ha_types::parse_bool_flag(&val) {
            return enabled;
        }
    }
    let data_root = read_arg(args, "--data-root")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".humanagent")));
    if let Some(root) = data_root {
        if let Ok(raw) = std::fs::read_to_string(root.join("power-mode.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(enabled) = v.get("enabled").and_then(|x| x.as_bool()) {
                    return enabled;
                }
            }
        }
        if let Ok(raw) = std::fs::read_to_string(root.join("config.toml")) {
            for line in raw.lines() {
                let trimmed = line.split('#').next().unwrap_or("").trim();
                if let Some((k, v)) = trimmed.split_once('=') {
                    let key = k.trim();
                    if (key == "low_power" || key == "lowPower") && v.trim() == "true" {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let low_power = detect_startup_low_power(&args);
    let (_tier, worker_threads, max_blocking_threads, _cache_cap) =
        ha_runtime::adaptive_host_profile(low_power);
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .max_blocking_threads(max_blocking_threads)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(err) => {
            eprintln!("humanagent-rs startup failed: failed to build tokio runtime: {err}");
            std::process::exit(1);
        }
    };
    rt.block_on(async_main(args));
}

async fn async_main(args: Vec<String>) {
    let cmd = args.first().map(String::as_str).unwrap_or("serve");
    match resolve_server_cli_action(cmd) {
        ServerCliAction::Help => println!("{CLI_USAGE}"),
        ServerCliAction::ClientProxy => {
            if let Err(err) = ha_server::cli_client::run_cli_subcommand(cmd, &args).await {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        ServerCliAction::ProbeTcc => {
            println!("{}", ha_server::daemon::probe_tcc_in_current_process())
        }
        ServerCliAction::DryrunCache => run_dryrun_cache(&args),
        action @ (ServerCliAction::Compact
        | ServerCliAction::Doctor
        | ServerCliAction::Daemon
        | ServerCliAction::Acp
        | ServerCliAction::Serve) => {
            let cfg = resolve_kernel_config(Some(ha_server::cli_client::parse_cli_config_overrides(&args)));
            if action == ServerCliAction::Compact {
                let root = read_arg(&args, "--data-root")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| cfg.data_root.clone());
                let days = read_arg(&args, "--days")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(7);
                let offload = read_arg(&args, "--offload-dir").map(PathBuf::from);
                let dry_run = args.iter().any(|a| a == "--dry-run");
                match ha_runtime::compactor::compact_data_root(&root, days, offload.as_deref(), dry_run) {
                    Ok(report) => {
                        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
                    }
                    Err(err) => {
                        eprintln!("compact error: {err}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            if action == ServerCliAction::Doctor {
                println!("{}", serde_json::to_string_pretty(&cfg).unwrap_or_default());
                return;
            }
            if action == ServerCliAction::Acp {
                let runtime = KernelRuntime::new(cfg, false);
                ha_plugins::install_default_plugins(&runtime);
                runtime.restore_and_spawn_patrol_jobs();
                ha_server::acp::run_acp_stdio(runtime, Arc::new(AllowAllPolicy)).await;
                return;
            }
            let ui_root = read_arg(&args, "--ui-root")
                .or_else(|| std::env::var("HUMANAGENT_UI_ROOT").ok())
                .map(PathBuf::from)
                .unwrap_or_else(|| cfg.data_root.join("ui"));
            if action == ServerCliAction::Daemon {
                run_daemon_cli(&args, &cfg, &ui_root).await;
            } else {
                run_serve(cfg, ui_root).await;
            }
        }
    }
}

