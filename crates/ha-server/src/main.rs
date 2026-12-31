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
    Guardian,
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
    (&["guardian"], ServerCliAction::Guardian),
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
        // EPERM indicates a different UID owns the recycled PID, so it cannot be our daemon instance.
        let rc = unsafe { kill(pid_i32, 0) };
        if rc != 0 {
            return false;
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
                if !cmdline.is_empty() {
                    let cmd = String::from_utf8_lossy(&cmdline);
                    if !cmd.contains("humanagent") {
                        return false;
                    }
                }
            }
        }
        true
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
                        let rb = ha_server::daemon::rollback_daemon_release_with_ui(
                            &cfg.data_root,
                            Some(ui_root),
                            "health_probe_failed_after_upgrade",
                            None,
                        )
                        .ok();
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
                ha_server::daemon::reverse_rollback_release_with_options(
                    &cfg.data_root,
                    Some(ui_root),
                    &ha_server::daemon::RollbackHooks::platform_default(),
                ),
                "Daemon reverse rollback error",
            );
        }
        DaemonCliAction::LkgPromote => {
            print_json_or_exit(
                ha_server::daemon::promote_current_to_lkg_with_ui(
                    &cfg.data_root,
                    ui_root,
                    "manual",
                    0,
                    0,
                ),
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

fn run_serve_isolated(
    cfg: KernelRuntimeConfig,
    ui_root: PathBuf,
    inference_rt: tokio::runtime::Runtime,
    control_rt: tokio::runtime::Runtime,
    housekeeping_rt: tokio::runtime::Runtime,
) {
    if let Err(err) = ha_server::daemon::ensure_node_identity(&cfg.data_root, None, None, cfg.port) {
        eprintln!("[ha-server][main] ensure_node_identity failed: {err}");
    }
    let _runtime_lock = acquire_runtime_lock(&cfg.data_root).unwrap_or_else(|e| {
        eprintln!("Fatal: {e}");
        std::process::exit(1);
    });

    if let Some(recovered) =
        ha_server::daemon::check_and_trigger_post_upgrade_watchdog(&cfg.data_root, &ui_root)
    {
        if recovered.get("rolledBack").and_then(|v| v.as_bool()).unwrap_or(false) {
            eprintln!("Post-upgrade boot watchdog triggered auto-rollback: {recovered}");
            drop(_runtime_lock);
            if let Err(err) = ha_server::daemon::run_daemon_subcommand(
                "restart",
                &cfg.data_root,
                &ui_root,
                cfg.port,
                None,
                None,
            ) {
                eprintln!("[ha-server][main] post-upgrade rollback restart failed: {err}");
            }
            return;
        }
    }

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

    // Bind the HTTP listener BEFORE replaying historical task WALs so macOS DaemonManager,
    // `daemon upgrade`, and `guardian` health probes (<15s deadline) never hit Connection Refused
    // during cold/OTA startup on multi-thousand-task data roots.
    // Isolate control-plane HTTP/SSE, inference turn execution, and background housekeeping
    // into 3 separate Tokio runtimes so blocking disk I/O in one plane never starves `/api/health`.
    let runtime = {
        let _enter = inference_rt.enter();
        KernelRuntime::new_deferred_boot_recovery(cfg.clone())
    };
    runtime.bind_inference_runtime(inference_rt.handle().clone());
    if let Err(err) = runtime.reload_runtime_settings_from_disk() {
        eprintln!("[ha-server][main] reload_runtime_settings_from_disk warning: {err}");
    }
    if let Err(err) = runtime.plugin_host.reconcile_legacy_overrides_on_boot() {
        eprintln!("[ha-server][main] plugin_host legacy override reconciliation failed: {err}");
    }
    let tier_profile = runtime.power_tier_profile();
    #[cfg(feature = "bundled-plugins")]
    {
        let _enter = inference_rt.enter();
        ha_plugins::install_default_plugins(&runtime);
    }
    eprintln!(
        "[ha-server][boot] ts={} version={} pid={} exe={}",
        chrono::Utc::now().to_rfc3339(),
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string()),
    );
    let qqbot_port = cfg.port;
    let effective_ui_root = if cfg.headless { None } else { Some(ui_root) };
    let app = build_router_with_options(
        Arc::clone(&runtime),
        effective_ui_root,
        Arc::new(AllowAllPolicy),
    );
    let inference_handle = inference_rt.handle().clone();
    let housekeeping_handle = housekeeping_rt.handle().clone();
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let serve_cfg = cfg.clone();
    control_rt.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
            Ok(l) => l,
            Err(err) => {
                eprintln!(
                    "humanagent-rs startup failed: failed to bind TCP listener on {bind_addr}: {err}"
                );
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
        let mode_label = if serve_cfg.headless { "headless" } else { "embedded-ui" };
        println!(
            "HumanAgent Rust Daemon listening on http://{local} [mode: {mode_label}, acp: /acp, concurrency: {}, context: {}, planes: control+inference+housekeeping]",
            serve_cfg.max_concurrent_tasks, serve_cfg.context_window_tokens
        );
        {
            let boot_rt = Arc::clone(&runtime);
            let boot_data_root = serve_cfg.data_root.clone();
            let hk_boot = housekeeping_handle.clone();
            inference_handle.spawn(async move {
                let boot_t0 = std::time::Instant::now();
                boot_rt.complete_deferred_boot_recovery().await;
                eprintln!(
                    "[ha-server][boot] deferred boot recovery completed in {}ms (bootReady={})",
                    boot_t0.elapsed().as_millis(),
                    boot_rt.is_boot_recovery_ready()
                );
                if !boot_rt.is_boot_recovery_ready() || boot_rt.is_restarting_freeze() {
                    return;
                }
                let hk_post = hk_boot.clone();
                hk_boot.spawn(async move {
                    if ha_server::daemon::confirm_post_upgrade_boot_healthy(&boot_data_root) {
                        println!("Post-upgrade boot verification succeeded; watchdog disarmed.");
                    }
                    match ha_runtime::plugin_host::SidecarPluginDiscovery::discover_and_start_active(
                        &boot_rt.plugin_host,
                    )
                    .await
                    {
                        Ok(report) => {
                            if !report.spawned.is_empty() || !report.errors.is_empty() {
                                eprintln!(
                                    "[ha-server][main] sidecar discovery: discovered={} spawned={} skipped={} errors={}",
                                    report.discovered,
                                    report.spawned.len(),
                                    report.skipped.len(),
                                    report.errors.len()
                                );
                            }
                            for err in report.errors {
                                eprintln!("[ha-server][main] sidecar discovery warning: {err}");
                            }
                        }
                        Err(err) => {
                            eprintln!("[ha-server][main] sidecar discovery failed: {err}");
                        }
                    }
                    if boot_rt.power_tier_profile().enable_patrol_comparator {
                        boot_rt.restore_and_spawn_patrol_jobs();
                    }
                    release_unused_allocator_pages();
                    if !boot_rt.get_startup_inference_gate().paused {
                        let proj_rt = Arc::clone(&boot_rt);
                        hk_post.spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                            if !proj_rt.is_restarting_freeze()
                                && !proj_rt.get_startup_inference_gate().paused
                            {
                                proj_rt.check_boot_projects().await;
                            }
                        });
                    }
                    if boot_rt.is_active_ceo_node() && boot_rt.is_peripheral_plugin_allowed("qqbot") {
                        let qqbot_rt = Arc::clone(&boot_rt);
                        hk_post.spawn(async move {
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
                });
            });
        }
        {
            let rt_lkg = Arc::clone(&runtime);
            let lkg_data_root = serve_cfg.data_root.clone();
            housekeeping_handle.spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    release_unused_allocator_pages();
                    if !rt_lkg.is_boot_recovery_ready() {
                        continue;
                    }
                    let rt_sweep = Arc::clone(&rt_lkg);
                    let root_sweep = lkg_data_root.clone();
                    let sweep_res = tokio::task::spawn_blocking(move || {
                        let plugins_res = if !rt_sweep.is_restarting_freeze() {
                            Some(rt_sweep.plugin_host.sweep_observing_plugins())
                        } else {
                            None
                        };
                        let uptime = rt_sweep.uptime_secs();
                        let ok_reqs = rt_sweep.successful_requests_count();
                        let lkg_promoted =
                            ha_server::daemon::maybe_auto_promote_lkg(&root_sweep, uptime, ok_reqs);
                        (plugins_res, lkg_promoted)
                    })
                    .await;
                    match sweep_res {
                        Ok((plugins_res, lkg_promoted)) => {
                            if let Some(res) = plugins_res {
                                match res {
                                    Ok(promoted) if !promoted.is_empty() => {
                                        eprintln!(
                                            "[plugin-host] auto-promoted observing plugins to LKG: {promoted:?}"
                                        );
                                    }
                                    Ok(_) => {}
                                    Err(err) => {
                                        eprintln!(
                                            "[plugin-host] sweep_observing_plugins failed: {err}"
                                        );
                                    }
                                }
                            }
                            if let Some(promoted) = lkg_promoted {
                                rt_lkg.broadcast_update("daemon.lkg_promoted", promoted);
                            }
                        }
                        Err(err) => {
                            eprintln!("[ha-server][housekeeping] lkg/plugin sweep join failed: {err}");
                        }
                    }
                }
            });
        }
        if tier_profile.enable_wifi_ota_auto_download {
            let rt_ota = Arc::clone(&runtime);
            housekeeping_handle.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                loop {
                    if rt_ota.is_boot_recovery_ready() {
                        drop(ha_server::node_proxy::run_wifi_ota_auto_download_once(&rt_ota).await);
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(120)).await;
                }
            });
        }
        {
            let rt_compact = Arc::clone(&runtime);
            housekeeping_handle.spawn(async move {
                // Low-peak daily maintenance: first pass after 6h, then every 24h.
                tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
                loop {
                    let rt_pass = Arc::clone(&rt_compact);
                    let result = tokio::task::spawn_blocking(move || {
                        let archive_days = rt_pass
                            .bedrock_tunables()
                            .storage_and_boot
                            .auto_archive_after_days;
                        rt_pass.run_compaction(archive_days, None, false)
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
                    let cadence_hours = rt_compact
                        .bedrock_tunables()
                        .storage_and_boot
                        .compaction_cadence_hours
                        .clamp(1, 168);
                    tokio::time::sleep(std::time::Duration::from_secs(cadence_hours * 3600)).await;
                }
            });
        }
        let lock_path = serve_cfg.data_root.join("runtime.lock");
        let shutdown = wait_for_shutdown_signal(Arc::clone(&runtime), lock_path);
        if let Err(err) = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown)
        .await
        {
            eprintln!("humanagent-rs startup failed: axum server failed: {err}");
            std::process::exit(1);
        }
    });
    housekeeping_rt.shutdown_timeout(std::time::Duration::from_secs(2));
    inference_rt.shutdown_timeout(std::time::Duration::from_secs(2));
    drop(control_rt);
}

/// SIGTERM/SIGINT handler for the `serve` loop owned by the macOS App: freeze new scheduling,
/// let active turns settle at their nearest safe boundary (flushing live-turn context and
/// journal), stop accepting new connections, then release `runtime.lock` and exit inside a
/// bounded drain window. Long-lived SSE streams would otherwise keep axum's graceful shutdown
/// waiting forever, so the drain window is bounded and the host App never needs SIGKILL.
fn wait_for_shutdown_signal(
    runtime: Arc<KernelRuntime>,
    lock_path: PathBuf,
) -> impl std::future::Future<Output = ()> {
    async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = match signal(SignalKind::terminate()) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("[ha-server][main] install SIGTERM handler failed: {err}");
                    return;
                }
            };
            let mut sigint = match signal(SignalKind::interrupt()) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("[ha-server][main] install SIGINT handler failed: {err}");
                    return;
                }
            };
            tokio::select! {
                _ = sigterm.recv() => {}
                _ = sigint.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            if let Err(err) = tokio::signal::ctrl_c().await {
                eprintln!("[ha-server][main] ctrl_c handler failed: {err}");
                return;
            }
        }
        eprintln!("[ha-server][main] termination signal received; freezing active turns for graceful shutdown");
        let freeze = runtime.freeze_for_graceful_restart("sigterm", 3000).await;
        eprintln!("[ha-server][main] freeze complete: {freeze}");
        let own_pid = std::process::id().to_string();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            eprintln!("[ha-server][main] graceful drain window elapsed; releasing runtime.lock and exiting");
            if let Ok(raw) = std::fs::read_to_string(&lock_path) {
                if raw.trim() == own_pid {
                    if let Err(err) = std::fs::remove_file(&lock_path) {
                        eprintln!("[ha-server][main] remove runtime lock failed: {err}");
                    }
                }
            }
            std::process::exit(0);
        });
    }
}

fn detect_startup_power_tier(args: &[String]) -> ha_operators::system_metrics_op::PowerTier {
    use ha_operators::system_metrics_op::PowerTier;
    if args.iter().any(|a| a == "--ultra-low-power") {
        return PowerTier::UltraLowPower;
    }
    if let Ok(val) = std::env::var("HUMANAGENT_ULTRA_LOW_POWER") {
        if ha_types::is_truthy_flag(&val) {
            return PowerTier::UltraLowPower;
        }
    }
    if args.iter().any(|a| a == "--no-low-power") {
        return PowerTier::Normal;
    }
    if args.iter().any(|a| a == "--low-power") {
        return PowerTier::LowPower;
    }
    if let Ok(val) = std::env::var("HUMANAGENT_LOW_POWER") {
        if let Some(enabled) = ha_types::parse_bool_flag(&val) {
            return if enabled {
                PowerTier::LowPower
            } else {
                PowerTier::Normal
            };
        }
    }
    let data_root = read_arg(args, "--data-root")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".humanagent")));
    let is_small_host = {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let mem_mb = ha_runtime::detect_host_memory_mb();
        ha_operators::system_metrics_op::is_small_machine_for_throttling(cores, mem_mb)
    };
    if let Some(root) = data_root {
        if let Ok(raw) = std::fs::read_to_string(root.join("power-mode.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(t) = v.get("tier").and_then(|x| x.as_str()).and_then(PowerTier::parse_wire) {
                    if t == PowerTier::LowPower && !is_small_host {
                        return PowerTier::Normal;
                    }
                    return t;
                }
                if let Some(enabled) = v.get("enabled").and_then(|x| x.as_bool()) {
                    return if enabled && is_small_host {
                        PowerTier::LowPower
                    } else {
                        PowerTier::Normal
                    };
                }
            }
        }
        let cfg_path = read_arg(args, "--config")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("config.toml"));
        if let Ok(raw) = std::fs::read_to_string(cfg_path) {
            for line in raw.lines() {
                let trimmed = line.split('#').next().unwrap_or("").trim();
                if let Some((k, v)) = trimmed.split_once('=') {
                    let key = k.trim();
                    let val = v.trim().trim_matches('"').trim_matches('\'');
                    match ha_operators::server_wire_op::parse_startup_power_config_key(key) {
                        Some(ha_operators::server_wire_op::StartupPowerConfigKeyKind::UltraLowPowerFlag)
                            if val == "true" =>
                        {
                            return PowerTier::UltraLowPower;
                        }
                        Some(ha_operators::server_wire_op::StartupPowerConfigKeyKind::TierValue) => {
                            if let Some(t) = PowerTier::parse_wire(val) {
                                return t;
                            }
                        }
                        Some(ha_operators::server_wire_op::StartupPowerConfigKeyKind::LowPowerFlag)
                            if val == "true" =>
                        {
                            return PowerTier::LowPower;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    PowerTier::Normal
}

async fn run_guardian_cli(args: &[String]) {
    let sub = args.get(1).map(String::as_str).unwrap_or("status");
    let default_root = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".humanagent"))
        .unwrap_or_else(|| PathBuf::from(".humanagent"));
    let data_root = read_arg(args, "--data-root")
        .map(PathBuf::from)
        .unwrap_or(default_root);
    let port = read_arg(args, "--port")
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(10_086);
    let active_port = read_arg(args, "--active-port")
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(10_087);
    let canary_port = read_arg(args, "--canary-port")
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(10_088);

    let ultra_low_power = !args.iter().any(|a| a == "--normal-power");
    use ha_operators::server_wire_op::{parse_guardian_cli_subcommand, GuardianCliSubcommand};
    match parse_guardian_cli_subcommand(sub) {
        Some(GuardianCliSubcommand::SealBedrock) => {
            if !args.iter().any(|a| a == "--confirm") {
                eprintln!("guardian seal-bedrock requires explicit --confirm flag");
                std::process::exit(1);
            }
            let from_current = args.iter().any(|a| a == "--from-current");
            let bin = read_arg(args, "--binary").map(PathBuf::from);
            let cfg_ov = read_arg(args, "--config").map(PathBuf::from);
            let ver = read_arg(args, "--version");
            let safe_bp = ha_config::SafeBackupProviderConfig {
                provider_id: read_arg(args, "--safe-backup-provider"),
                base_url: read_arg(args, "--safe-backup-url"),
                protocol: read_arg(args, "--safe-backup-protocol"),
                model: read_arg(args, "--safe-backup-model"),
                api_key: None,
                label: read_arg(args, "--safe-backup-label"),
                max_tokens: read_arg(args, "--safe-backup-max-tokens")
                    .and_then(|v| v.parse::<u64>().ok()),
            };
            let safe_bp_opt = (!safe_bp.is_empty()).then_some(&safe_bp);
            print_json_or_exit(
                ha_server::guardian::seal_bedrock(
                    &data_root,
                    bin.as_deref(),
                    from_current,
                    cfg_ov.as_deref(),
                    active_port,
                    ver.as_deref(),
                    ultra_low_power,
                    safe_bp_opt,
                ),
                "guardian seal-bedrock error",
            );
        }
        Some(GuardianCliSubcommand::Status) => {
            let url = read_arg(args, "--url")
                .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
            print_json_or_exit(
                ha_server::guardian::fetch_guardian_status(&url).await,
                "guardian status error",
            );
        }
        Some(GuardianCliSubcommand::RenderSystemd) => {
            print!(
                "{}",
                ha_server::guardian::render_guardian_systemd_unit(
                    &data_root,
                    port,
                    active_port,
                    ultra_low_power,
                )
            );
        }
        Some(GuardianCliSubcommand::RenderOpenwrt) => {
            print!(
                "{}",
                ha_server::guardian::render_guardian_openwrt_init_script(
                    &data_root,
                    port,
                    active_port,
                    ultra_low_power,
                )
            );
        }
        Some(GuardianCliSubcommand::RenderLaunchd) => {
            let bin = read_arg(args, "--binary")
                .map(PathBuf::from)
                .unwrap_or_else(|| ha_server::guardian::audit::bedrock_binary_path(&data_root));
            print!(
                "{}",
                ha_server::guardian::render_guardian_launchd_plist(
                    &bin,
                    &data_root,
                    port,
                    active_port,
                    ultra_low_power,
                )
            );
        }
        Some(GuardianCliSubcommand::Install) => {
            print_json_or_exit(
                ha_server::guardian::install_guardian_service(
                    &data_root,
                    port,
                    active_port,
                    ultra_low_power,
                ),
                "guardian install error",
            );
        }
        Some(GuardianCliSubcommand::Run) => {
            let cfg = ha_server::guardian::supervisor::GuardianConfig {
                host: read_arg(args, "--host").unwrap_or_else(|| "0.0.0.0".to_string()),
                port,
                active_port,
                canary_port,
                data_root,
                ultra_low_power: args.iter().any(|a| a == "--ultra-low-power"),
                headless: !args.iter().any(|a| a == "--with-ui"),
                probation_secs: read_arg(args, "--probation-secs")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(120),
                canary_ttl_secs: read_arg(args, "--canary-ttl-secs")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(300),
                health_timeout_secs: read_arg(args, "--health-timeout-secs")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(15),
                active_rss_limit_mb: read_arg(args, "--active-rss-limit-mb")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(220),
            };
            if let Err(err) = ha_server::guardian::run_guardian_server(cfg).await {
                eprintln!("guardian run error: {err}");
                std::process::exit(1);
            }
        }
        None => {
            eprintln!("unknown guardian subcommand: {sub} (expected run|seal-bedrock|status|install|render-systemd|render-openwrt|render-launchd)");
            std::process::exit(1);
        }
    }
}

fn build_named_runtime(
    name: &'static str,
    worker_threads: usize,
    max_blocking_threads: usize,
) -> tokio::runtime::Runtime {
    match tokio::runtime::Builder::new_multi_thread()
        .thread_name(name)
        .worker_threads(worker_threads)
        .max_blocking_threads(max_blocking_threads)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(err) => {
            eprintln!("humanagent-rs startup failed: failed to build tokio runtime ({name}): {err}");
            std::process::exit(1);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("serve");
    let action = resolve_server_cli_action(cmd);
    if action == ServerCliAction::Serve {
        let power_tier = detect_startup_power_tier(&args);
        let (_tier, worker_threads, max_blocking_threads, _cache_cap) =
            ha_runtime::adaptive_host_profile_for_tier(power_tier);
        let (aux_workers, aux_blocking) =
            if power_tier == ha_operators::system_metrics_op::PowerTier::UltraLowPower {
                (1, 4)
            } else {
                (2, 8)
            };
        let inference_rt =
            build_named_runtime("ha-inference", worker_threads, max_blocking_threads);
        let housekeeping_rt = build_named_runtime("ha-housekeeping", aux_workers, aux_blocking);
        let control_rt = build_named_runtime("ha-control", aux_workers, aux_blocking);
        let cfg =
            resolve_kernel_config(Some(ha_server::cli_client::parse_cli_config_overrides(&args)));
        let ui_root = read_arg(&args, "--ui-root")
            .or_else(|| std::env::var("HUMANAGENT_UI_ROOT").ok())
            .map(PathBuf::from)
            .unwrap_or_else(|| cfg.data_root.join("ui"));
        run_serve_isolated(cfg, ui_root, inference_rt, control_rt, housekeeping_rt);
        return;
    }
    let is_guardian = action == ServerCliAction::Guardian;
    let (_tier, worker_threads, max_blocking_threads, _cache_cap) = if is_guardian {
        ("guardian", 1, 2, 1)
    } else {
        let power_tier = detect_startup_power_tier(&args);
        ha_runtime::adaptive_host_profile_for_tier(power_tier)
    };
    let rt = build_named_runtime("ha-cli", worker_threads, max_blocking_threads);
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
        ServerCliAction::Guardian => run_guardian_cli(&args).await,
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
                #[cfg(feature = "bundled-plugins")]
                ha_plugins::install_default_plugins(&runtime);
                if let Err(err) =
                    ha_runtime::plugin_host::SidecarPluginDiscovery::discover_and_start_active(
                        &runtime.plugin_host,
                    )
                    .await
                {
                    eprintln!("[ha-server][acp] sidecar discovery failed: {err}");
                }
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
            }
        }
    }
}

