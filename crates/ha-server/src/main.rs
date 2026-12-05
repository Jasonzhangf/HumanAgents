use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_server::build_router;
use std::path::PathBuf;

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

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("serve");

    if matches!(cmd, "--help" | "-h" | "help") {
        println!("Usage: humanagent-rs <serve|doctor|daemon <install|status|restart|uninstall>> [--port N] [--host HOST] [--data-root PATH] [--ui-root PATH] [--node-id NAME] [--role active_ceo|local_president]");
        return;
    }

    if cmd == "probe-tcc" {
        println!("{}", ha_server::daemon::probe_tcc_in_current_process());
        return;
    }

    let port_ov = read_arg(&args, "--port").and_then(|s| s.parse::<u16>().ok());
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: read_arg(&args, "--data-root").map(PathBuf::from),
        rcc_base_url: read_arg(&args, "--rcc-url"),
        model: read_arg(&args, "--model"),
        provider: read_arg(&args, "--provider"),
        port: port_ov,
        host: read_arg(&args, "--host"),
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
        let node_id_ov = read_arg(&args, "--node-id");
        let role_ov = read_arg(&args, "--role");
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

    let _ = ha_server::daemon::ensure_node_identity(&cfg.data_root, None, None, cfg.port);

    let _runtime_lock = match acquire_runtime_lock(&cfg.data_root) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Fatal: {e}");
            std::process::exit(1);
        }
    };

    // Strictly ONE KernelRuntime instance per serve process.
    let runtime = KernelRuntime::new(cfg.clone(), false);
    let app = build_router(runtime, ui_root);
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("failed to bind TCP listener");
    let local = listener.local_addr().unwrap();
    println!(
        "HumanAgent Rust Kernel listening on http://{local} [concurrency: {}, context: {}]",
        cfg.max_concurrent_tasks, cfg.context_window_tokens
    );
    axum::serve(listener, app).await.expect("axum server failed");
}
