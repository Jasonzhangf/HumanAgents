use ha_cua::{default_backend, ConsentMode, CuaConfig, CuaEngine, OpRequest};
use serde_json::json;
use std::env;
use std::process;

fn build_config() -> Result<CuaConfig, String> {
    let mut cfg = CuaConfig::default();
    let raw_consent = env::var("HA_CUA_CONSENT").ok();
    cfg.consent_mode =
        ConsentMode::from_env_str(raw_consent.as_deref()).map_err(|e| e.to_string())?;
    Ok(cfg)
}

fn print_usage() {
    eprintln!("Usage:");
    eprintln!("  ha-cua mcp              Run MCP 2024-11-05 stdio server (cua_op, cua_batch, cua_reset)");
    eprintln!("  ha-cua op '<json>'      Execute one declarative op JSON (e.g. '{{\"op\":\"capabilities\"}}')");
    eprintln!("  ha-cua capabilities     Print macOS permissions, lock state, and op list");
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let sub = args.first().map(String::as_str).unwrap_or("mcp");
    if sub == "--help" || sub == "-h" || sub == "help" {
        print_usage();
        return Ok(());
    }

    let cfg = build_config()?;
    let mut engine = CuaEngine::new(default_backend(), cfg).map_err(|e| e.to_string())?;

    match sub {
        "mcp" => ha_cua::mcp::run_stdio_server(&mut engine).map_err(|e| format!("MCP I/O error: {e}")),
        "capabilities" => {
            let out = engine
                .execute_op(OpRequest {
                    op: "capabilities".to_string(),
                    params: json!({}),
                })
                .map_err(|e| e.to_string())?;
            let text = serde_json::to_string_pretty(&out.data).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(())
        }
        "op" => {
            let raw = args
                .get(1)
                .ok_or_else(|| "ha-cua op requires a JSON argument".to_string())?;
            let req: OpRequest = serde_json::from_str(raw).map_err(|e| format!("Invalid op JSON: {e}"))?;
            let out = engine.execute_op(req).map_err(|e| e.to_string())?;
            let text = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(())
        }
        other => {
            print_usage();
            Err(format!("Unknown subcommand `{other}`"))
        }
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("ha-cua error: {err}");
        process::exit(1);
    }
}
