use ha_config::{resolve_kernel_config, ConfigOverrides, KernelRuntimeConfig};
use ha_runtime::KernelRuntime;
use ha_server::auth::AllowAllPolicy;
use ha_server::build_router_with_options;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const CLI_USAGE: &str = "Usage: humanagent-rs <serve|acp|doctor|projects|status|send|history|bug <list|create|update|close|reopen>|bugs|daemon <install|status|restart|uninstall|releases|upgrade|rollback>> [--url URL] [--port N] [--project ID|NAME] [--message TEXT] [--stdin] [--wait] [--timeout SECS] [--limit N] [--json]";

fn read_arg(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

struct CliConfigFlagSpec {
    flag: &'static str,
    takes_value: bool,
    apply: fn(&mut ConfigOverrides, Option<&str>),
}

const fn vflag(flag: &'static str, apply: fn(&mut ConfigOverrides, Option<&str>)) -> CliConfigFlagSpec {
    CliConfigFlagSpec { flag, takes_value: true, apply }
}

const fn bflag(flag: &'static str, apply: fn(&mut ConfigOverrides, Option<&str>)) -> CliConfigFlagSpec {
    CliConfigFlagSpec { flag, takes_value: false, apply }
}

const CLI_CONFIG_FLAG_TABLE: &[CliConfigFlagSpec] = &[
    vflag("--data-root", |ov, v| ov.data_root = v.map(PathBuf::from)),
    vflag("--rcc-url", |ov, v| ov.rcc_base_url = v.map(ToString::to_string)),
    vflag("--model", |ov, v| ov.model = v.map(ToString::to_string)),
    vflag("--provider", |ov, v| ov.provider = v.map(ToString::to_string)),
    vflag("--port", |ov, v| ov.port = v.and_then(|s| s.parse::<u16>().ok())),
    vflag("--host", |ov, v| ov.host = v.map(ToString::to_string)),
    bflag("--headless", |ov, _| ov.headless = Some(true)),
    bflag("--low-power", |ov, _| ov.low_power = Some(true)),
    bflag("--no-low-power", |ov, _| ov.low_power = Some(false)),
    vflag("--low-power-max-concurrency", |ov, v| ov.low_power_max_concurrency = v.and_then(|s| s.parse::<usize>().ok())),
    vflag("--low-power-memory-mb", |ov, v| ov.low_power_memory_soft_limit_mb = v.and_then(|s| s.parse::<u64>().ok())),
    vflag("--ceo-url", |ov, v| ov.ceo_url = v.map(ToString::to_string)),
    vflag("--advertise-url", |ov, v| ov.advertise_url = v.map(ToString::to_string)),
    vflag("--max-sessions-mb", |ov, v| ov.max_sessions_mb = v.and_then(|s| s.parse::<u64>().ok())),
    vflag("--auto-archive-days", |ov, v| ov.auto_archive_after_days = v.and_then(|s| s.parse::<u64>().ok())),
    vflag("--sessions-backup-dir", |ov, v| ov.sessions_backup_dir = v.map(PathBuf::from)),
    vflag("--playground-dir", |ov, v| ov.playground_dir = v.map(PathBuf::from)),
];

fn parse_cli_config_overrides(args: &[String]) -> ConfigOverrides {
    let mut ov = ConfigOverrides::default();
    for spec in CLI_CONFIG_FLAG_TABLE {
        if spec.takes_value {
            if let Some(val) = read_arg(args, spec.flag) {
                (spec.apply)(&mut ov, Some(val.as_str()));
            }
        } else if args.iter().any(|a| a == spec.flag) {
            (spec.apply)(&mut ov, None);
        }
    }
    ov
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerCliAction {
    Help,
    ClientProxy,
    ProbeTcc,
    DryrunCache,
    Doctor,
    Daemon,
    Acp,
    Serve,
}

const SERVER_CLI_COMMAND_TABLE: &[(&[&str], ServerCliAction)] = &[
    (&["--help", "-h", "help"], ServerCliAction::Help),
    (
        &["projects", "status", "send", "history", "bug", "bugs"],
        ServerCliAction::ClientProxy,
    ),
    (&["probe-tcc"], ServerCliAction::ProbeTcc),
    (&["dryrun-cache"], ServerCliAction::DryrunCache),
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
        let _ = std::fs::remove_file(&self.path);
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
    let _ = std::fs::create_dir_all(data_root);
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
        let _ = std::fs::remove_file(&lock_path);
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .map_err(|e| format!("failed to create {}: {e}", lock_path.display()))?;
    use std::io::Write;
    let _ = writeln!(f, "{}", std::process::id());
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
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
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
                                            let _ = std::fs::create_dir_all(parent);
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
                        let _ = ha_server::daemon::run_daemon_subcommand(
                            "restart",
                            &cfg.data_root,
                            ui_root,
                            cfg.port,
                            None,
                            None,
                        );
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
    let _ = ha_server::daemon::ensure_node_identity(&cfg.data_root, None, None, cfg.port);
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
            let _ = ha_server::daemon::run_daemon_subcommand(
                "restart",
                &cfg.data_root,
                &ui_root,
                cfg.port,
                None,
                None,
            );
            return;
        }
    }

    let runtime = KernelRuntime::new(cfg.clone(), false);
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
                let _ = ha_server::node_proxy::run_wifi_ota_auto_download_once(&rt_ota).await;
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
            }
        });
    }
    let qqbot_port = cfg.port;
    let effective_ui_root = if cfg.headless { None } else { Some(ui_root) };
    let app = build_router_with_options(Arc::clone(&runtime), effective_ui_root, Arc::new(AllowAllPolicy));
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("failed to bind TCP listener");
    let local = listener.local_addr().unwrap();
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
    axum::serve(listener, app).await.expect("axum server failed");
}

fn detect_startup_low_power(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--no-low-power") {
        return false;
    }
    if args.iter().any(|a| a == "--low-power") {
        return true;
    }
    if let Ok(val) = std::env::var("HUMANAGENT_LOW_POWER") {
        let v = val.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
        if matches!(v.as_str(), "0" | "false" | "no" | "off") {
            return false;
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
                    if key == "low_power" || key == "lowPower" {
                        if v.trim() == "true" {
                            return true;
                        }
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
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .max_blocking_threads(max_blocking_threads)
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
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
        action @ (ServerCliAction::Doctor
        | ServerCliAction::Daemon
        | ServerCliAction::Acp
        | ServerCliAction::Serve) => {
            let cfg = resolve_kernel_config(Some(parse_cli_config_overrides(&args)));
            if action == ServerCliAction::Doctor {
                println!("{}", serde_json::to_string_pretty(&cfg).unwrap_or_default());
                return;
            }
            if action == ServerCliAction::Acp {
                let runtime = KernelRuntime::new(cfg, false);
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

