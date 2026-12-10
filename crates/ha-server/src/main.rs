use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_server::auth::AllowAllPolicy;
use ha_server::{build_router_with_options};
use std::path::PathBuf;
use std::sync::Arc;

fn read_arg(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

struct RuntimeLockGuard {
    path: PathBuf,
}

impl Drop for RuntimeLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn acquire_runtime_lock(data_root: &std::path::Path) -> Result<RuntimeLockGuard, String> {
    let _ = std::fs::create_dir_all(data_root);
    let lock_path = data_root.join("runtime.lock");
    if lock_path.exists() {
        if let Ok(raw) = std::fs::read_to_string(&lock_path) {
            if let Some(pid) = raw.trim().parse::<u32>().ok() {
                let alive = std::process::Command::new("kill")
                    .args(["-0", &pid.to_string()])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if alive && pid != std::process::id() {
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

#[cfg(target_os = "macos")]
fn release_unused_allocator_pages() {
    // Public Apple libSystem API: returns freed empty MALLOC_SMALL/MALLOC_LARGE pages to the OS.
    unsafe {
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(not(target_os = "macos"))]
fn release_unused_allocator_pages() {}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let low_power = args.iter().any(|a| a == "--low-power");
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

    if matches!(cmd, "--help" | "-h" | "help") {
        println!("Usage: humanagent-rs <serve|acp|doctor|projects|status|send|history|bug <list|create|update|close|reopen>|bugs|daemon <install|status|restart|uninstall|releases|upgrade|rollback>> [--url URL] [--port N] [--project ID|NAME] [--message TEXT] [--stdin] [--wait] [--timeout SECS] [--limit N] [--json]");
        return;
    }

    if matches!(cmd, "projects" | "status" | "send" | "history" | "bug" | "bugs") {
        if let Err(err) = ha_server::cli_client::run_cli_subcommand(cmd, &args).await {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }

    if cmd == "probe-tcc" {
        println!("{}", ha_server::daemon::probe_tcc_in_current_process());
        return;
    }

    if cmd == "dryrun-cache" {
        let as_json = args.iter().any(|a| a == "--json");
        let synthetic = args.iter().any(|a| a == "--synthetic");
        let default_dir = std::env::var("HOME")
            .map(|h| PathBuf::from(h).join(".humanagent").join("debug").join("model-samples"))
            .unwrap_or_else(|_| PathBuf::from(".humanagent/debug/model-samples"));
        let report = if synthetic {
            let out_dir = read_arg(&args, "--out-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| default_dir.join("dryrun-synthetic"));
            ha_operators::model_sample_op::run_synthetic_cache_dryrun(&out_dir)
        } else {
            let dir = read_arg(&args, "--dir")
                .map(PathBuf::from)
                .unwrap_or(default_dir);
            ha_operators::model_sample_op::analyze_sample_dir(&dir)
        };
        if as_json {
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        } else {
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
        return;
    }

    let port_ov = read_arg(&args, "--port").and_then(|s| s.parse::<u16>().ok());
    let headless_flag = if args.iter().any(|a| a == "--headless") {
        Some(true)
    } else {
        None
    };
    let low_power_flag = if args.iter().any(|a| a == "--low-power") {
        Some(true)
    } else if args.iter().any(|a| a == "--no-low-power") {
        Some(false)
    } else {
        None
    };
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: read_arg(&args, "--data-root").map(PathBuf::from),
        rcc_base_url: read_arg(&args, "--rcc-url"),
        model: read_arg(&args, "--model"),
        provider: read_arg(&args, "--provider"),
        port: port_ov,
        host: read_arg(&args, "--host"),
        headless: headless_flag,
        low_power: low_power_flag,
        low_power_max_concurrency: read_arg(&args, "--low-power-max-concurrency").and_then(|s| s.parse::<usize>().ok()),
        low_power_memory_soft_limit_mb: read_arg(&args, "--low-power-memory-mb").and_then(|s| s.parse::<u64>().ok()),
        ceo_url: read_arg(&args, "--ceo-url"),
        advertise_url: read_arg(&args, "--advertise-url"),
        max_sessions_mb: read_arg(&args, "--max-sessions-mb").and_then(|s| s.parse::<u64>().ok()),
        auto_archive_after_days: read_arg(&args, "--auto-archive-days").and_then(|s| s.parse::<u64>().ok()),
        sessions_backup_dir: read_arg(&args, "--sessions-backup-dir").map(PathBuf::from),
        playground_dir: read_arg(&args, "--playground-dir").map(PathBuf::from),
    }));

    if cmd == "doctor" {
        println!("{}", serde_json::to_string_pretty(&cfg).unwrap_or_default());
        return;
    }

    let ui_root = read_arg(&args, "--ui-root")
        .or_else(|| std::env::var("HUMANAGENT_UI_ROOT").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.data_root.join("ui"));

    if cmd == "daemon" {
        let sub = args.get(1).map(String::as_str).unwrap_or("status");
        if sub == "enable-ui" {
            let from_url = read_arg(&args, "--from").or_else(|| cfg.ceo_url.clone());
            if let Some(base) = from_url {
                let bundle_url = format!("{}/api/daemon/releases/ui-bundle", base.trim_end_matches('/'));
                let resp = reqwest::Client::new()
                    .get(&bundle_url)
                    .timeout(std::time::Duration::from_secs(60))
                    .send()
                    .await;
                match resp {
                    Ok(r) if r.status().is_success() => {
                        if let Ok(v) = r.json::<serde_json::Value>().await {
                            if let Some(files) = v.get("files").and_then(|f| f.as_array()) {
                                for item in files {
                                    let rel = item.get("path").and_then(|x| x.as_str()).unwrap_or("");
                                    let content = item.get("content").and_then(|x| x.as_str()).unwrap_or("");
                                    if rel.is_empty() || rel.contains("..") || rel.starts_with('/') {
                                        continue;
                                    }
                                    let dest = ui_root.join(rel);
                                    if let Some(parent) = dest.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    if let Err(e) = std::fs::write(&dest, content) {
                                        eprintln!("enable-ui warning: failed to write {}: {e}", dest.display());
                                    }
                                }
                            }
                        }
                    }
                    Ok(r) => {
                        eprintln!("enable-ui warning: {bundle_url} returned HTTP {}", r.status());
                    }
                    Err(e) => {
                        eprintln!("enable-ui warning: failed to fetch {bundle_url}: {e}");
                    }
                }
            }
            if let Err(e) = ha_server::daemon::set_headless_in_config_toml(&cfg.data_root, false) {
                eprintln!("enable-ui error: {e}");
                std::process::exit(1);
            }
            let restart = ha_server::daemon::run_daemon_subcommand(
                "restart",
                &cfg.data_root,
                &ui_root,
                cfg.port,
                None,
                None,
            )
            .ok();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": true,
                    "mode": "embedded-ui",
                    "uiRoot": ui_root.display().to_string(),
                    "restart": restart,
                }))
                .unwrap_or_default()
            );
            return;
        }
        if sub == "disable-ui" {
            if let Err(e) = ha_server::daemon::set_headless_in_config_toml(&cfg.data_root, true) {
                eprintln!("disable-ui error: {e}");
                std::process::exit(1);
            }
            let restart = ha_server::daemon::run_daemon_subcommand(
                "restart",
                &cfg.data_root,
                &ui_root,
                cfg.port,
                None,
                None,
            )
            .ok();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": true,
                    "mode": "headless",
                    "restart": restart,
                }))
                .unwrap_or_default()
            );
            return;
        }
        if sub == "stage" {
            let Some(bin_path) = read_arg(&args, "--binary").map(PathBuf::from) else {
                eprintln!("Daemon stage error: --binary <PATH> is required");
                std::process::exit(1);
            };
            let staged_ui = read_arg(&args, "--ui-dir").map(PathBuf::from);
            let ver_tag = read_arg(&args, "--version");
            let notes = read_arg(&args, "--notes");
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
                    // Best-effort notify running daemon so connected Web/Android clients immediately
                    // render the top-bar "Restart to Update ->" pill via SSE without restarting now.
                    let notify_url = format!("http://127.0.0.1:{}/api/daemon/update/notify", cfg.port);
                    let notified = reqwest::Client::new()
                        .post(&notify_url)
                        .timeout(std::time::Duration::from_secs(3))
                        .send()
                        .await
                        .map(|r| r.status().is_success())
                        .unwrap_or(false);
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "staged": entry,
                            "notifiedRunningDaemon": notified,
                            "restartScheduled": false,
                        }))
                        .unwrap_or_default()
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("Daemon stage error: {e}");
                    std::process::exit(1);
                }
            }
        }
        if sub == "upgrade" {
            let Some(bin_path) = read_arg(&args, "--binary").map(PathBuf::from) else {
                eprintln!("Daemon upgrade error: --binary <PATH> is required");
                std::process::exit(1);
            };
            let ver_tag = read_arg(&args, "--version");
            match ha_server::daemon::stage_and_activate_release(&cfg.data_root, &bin_path, ver_tag.as_deref()) {
                Ok(staged) => {
                    let restart_res = ha_server::daemon::run_daemon_subcommand(
                        "restart",
                        &cfg.data_root,
                        &ui_root,
                        cfg.port,
                        None,
                        None,
                    );
                    let healthy = restart_res
                        .as_ref()
                        .ok()
                        .and_then(|v| v.get("health"))
                        .map(|h| !h.is_null())
                        .unwrap_or(false);
                    if !healthy && staged.get("canRollback").and_then(|v| v.as_bool()).unwrap_or(false) {
                        let rb = ha_server::daemon::rollback_daemon_release(&cfg.data_root).ok();
                        let _ = ha_server::daemon::run_daemon_subcommand(
                            "restart",
                            &cfg.data_root,
                            &ui_root,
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
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "staged": staged,
                            "restart": restart_res.ok(),
                        }))
                        .unwrap_or_default()
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("Daemon upgrade error: {e}");
                    std::process::exit(1);
                }
            }
        }
        let node_id_ov = read_arg(&args, "--node-id");
        let role_ov = read_arg(&args, "--role");
        if sub == "rollback" && args.iter().any(|a| a == "--reverse") {
            match ha_server::daemon::reverse_rollback_release(&cfg.data_root) {
                Ok(v) => {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    return;
                }
                Err(e) => {
                    eprintln!("Daemon reverse rollback error: {e}");
                    std::process::exit(1);
                }
            }
        }
        if sub == "lkg-promote" {
            match ha_server::daemon::promote_current_to_lkg(&cfg.data_root, "manual", 0, 0) {
                Ok(v) => {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    return;
                }
                Err(e) => {
                    eprintln!("Daemon LKG promote error: {e}");
                    std::process::exit(1);
                }
            }
        }
        match ha_server::daemon::run_daemon_subcommand(
            sub,
            &cfg.data_root,
            &ui_root,
            cfg.port,
            node_id_ov.as_deref(),
            role_ov.as_deref(),
        ) {
            Ok(v) => {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                return;
            }
            Err(e) => {
                eprintln!("Daemon error: {e}");
                std::process::exit(1);
            }
        }
    }

    if cmd == "acp" {
        let runtime = KernelRuntime::new(cfg.clone(), false);
        ha_server::acp::run_acp_stdio(runtime, Arc::new(AllowAllPolicy)).await;
        return;
    }

    let _ = ha_server::daemon::ensure_node_identity(&cfg.data_root, None, None, cfg.port);

    let _runtime_lock = match acquire_runtime_lock(&cfg.data_root) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Fatal: {e}");
            std::process::exit(1);
        }
    };

    // System-level disaster detection: >= 30 rapid starts in 5 minutes.
    // Defaults to DRY-RUN + logging (no auto-overwrite); set HUMANAGENT_AUTO_ROLLBACK_EXECUTE=1 to auto-rollback.
    if let Some(recovered) = ha_server::daemon::check_and_trigger_startup_disaster_recovery(&cfg.data_root) {
        let is_dry_run = recovered
            .get("dryRun")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if is_dry_run {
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

    // Strictly ONE KernelRuntime instance per serve process.
    let runtime = KernelRuntime::new(cfg.clone(), false);
    // Immediately return transient startup journal-replay pages to the OS.
    release_unused_allocator_pages();
    // Background LKG auto-backup watcher: promotes running version after 24h continuous uptime
    // OR 1,000 successful requests, retaining strictly the latest 2 verified LKG versions.
    {
        let rt_lkg = Arc::clone(&runtime);
        let lkg_data_root = cfg.data_root.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                release_unused_allocator_pages();
                let uptime = rt_lkg.uptime_secs();
                let ok_reqs = rt_lkg.successful_requests_count();
                if let Some(promoted) = ha_server::daemon::maybe_auto_promote_lkg(&lkg_data_root, uptime, ok_reqs) {
                    rt_lkg.broadcast_update("daemon.lkg_promoted", promoted);
                }
            }
        });
    }
    // Background WiFi-only OTA auto-downloader: checks upstream catalog on unmetered WiFi/wired
    // connections, downloads strictly the latest version into `releases/pending/`, and notifies
    // connected UIs via SSE (`daemon.update_ready`) so the user decides when to click Restart.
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
    let qqbot_rt = Arc::clone(&runtime);
    let qqbot_port = cfg.port;
    let effective_ui_root = if cfg.headless { None } else { Some(ui_root) };
    let app = build_router_with_options(runtime, effective_ui_root, Arc::new(AllowAllPolicy));
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("failed to bind TCP listener");
    let local = listener.local_addr().unwrap();
    // Auto-start integrated QQ Bot gateway on Active CEO when credentials are present.
    if qqbot_rt.is_active_ceo_node() {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let st = qqbot_rt.qqbot_status().await;
            if st.get("sdkInstalled").and_then(|v| v.as_bool()).unwrap_or(false)
                && st.get("hasCredentials").and_then(|v| v.as_bool()).unwrap_or(false)
                && !st.get("gatewayConnected").and_then(|v| v.as_bool()).unwrap_or(false)
            {
                let _ = qqbot_rt.qqbot_start_gateway(qqbot_port).await;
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
