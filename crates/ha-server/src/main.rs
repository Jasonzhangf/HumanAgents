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

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("serve");

    if matches!(cmd, "--help" | "-h" | "help") {
        println!("Usage: humanagent-rs <serve|doctor> [--port N] [--host HOST] [--data-root PATH] [--ui-root PATH] [--provider rcc|fake] [--model NAME]");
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
        .unwrap_or_else(|| {
            let installed_ui = cfg.data_root.join("ui");
            if installed_ui.join("index.html").exists() {
                installed_ui
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join("docs")
                    .join("ui")
            }
        });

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
