use ha_cua::tables::{lookup_cli_subcommand, CuaCliSubcommand};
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
    let raw_sub = args.first().map(String::as_str);
    let Some(cmd) = lookup_cli_subcommand(raw_sub) else {
        print_usage();
        return Err(format!(
            "Unknown subcommand `{}`",
            raw_sub.unwrap_or_default()
        ));
    };
    if cmd == CuaCliSubcommand::Help {
        print_usage();
        return Ok(());
    }

    let cfg = build_config()?;
    let mut engine = CuaEngine::new(default_backend(), cfg).map_err(|e| e.to_string())?;

    match cmd {
        CuaCliSubcommand::Help => Ok(()),
        CuaCliSubcommand::Mcp => {
            ha_cua::mcp::run_stdio_server(&mut engine).map_err(|e| format!("MCP I/O error: {e}"))
        }
        CuaCliSubcommand::Capabilities => {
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
        CuaCliSubcommand::Op => {
            let raw = args
                .get(1)
                .ok_or_else(|| "ha-cua op requires a JSON argument".to_string())?;
            let req: OpRequest =
                serde_json::from_str(raw).map_err(|e| format!("Invalid op JSON: {e}"))?;
            let out = engine.execute_op(req).map_err(|e| e.to_string())?;
            let text = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(())
        }
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("ha-cua error: {err}");
        process::exit(1);
    }
}
