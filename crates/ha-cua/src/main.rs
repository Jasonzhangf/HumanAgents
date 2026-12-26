use ha_cua::{default_backend, ConsentMode, CuaConfig, CuaEngine, CuaError, OpRequest};
use serde_json::{json, Value};
use std::env;
use std::io::{self, Read};
use std::process;

fn build_config() -> Result<CuaConfig, String> {
    let mut cfg = CuaConfig::default();
    let raw_consent = env::var("HA_CUA_CONSENT").ok();
    cfg.consent_mode =
        ConsentMode::from_env_str(raw_consent.as_deref()).map_err(|e| e.to_string())?;
    Ok(cfg)
}

fn read_json_arg(arg: Option<&String>, cmd: &str) -> Result<String, String> {
    let raw = arg.ok_or_else(|| format!("ha-cua {cmd} requires a JSON argument (or `-` for stdin)"))?;
    if raw == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("Failed to read stdin: {e}"))?;
        Ok(buf)
    } else {
        Ok(raw.clone())
    }
}

fn print_usage() {
    eprintln!("Usage:");
    eprintln!("  ha-cua mcp                   Run MCP 2024-11-05 stdio server (cua_op, cua_batch, cua_reset)");
    eprintln!("  ha-cua op '<json|->'         Execute one declarative op JSON (compact JSON stdout)");
    eprintln!("  ha-cua run-goal '<json|->'   Execute single-request desktop goal (exit 0 ok/noop, 2 abstain, 3 no_effect, 1 err)");
    eprintln!("  ha-cua teach-and-act '<json|->' Execute Teacher action + delta + conditional sample record (exit 0 ok, 3 no_effect, 1 err)");
    eprintln!("  ha-cua read-messages '<json|->' Read active chat messages and @mentions (compact JSON stdout)");
    eprintln!("  ha-cua detect-mentions '<json|->' Detect @mentions in session_list and/or active chat (compact JSON stdout)");
    eprintln!("  ha-cua capabilities          Print macOS permissions, lock state, and op list");
    eprintln!("Env:");
    eprintln!("  HA_CUA_CONSENT               allow (default) | strict");
    eprintln!("  HA_NN_SIDECAR_URL            Loopback NNBIN v2 sidecar URL (e.g. http://127.0.0.1:17890)");
    eprintln!("  HA_NN_SIDECAR_PORT           Loopback NNBIN v2 sidecar port (default 17890)");
}

fn format_cua_err(err: &CuaError) -> String {
    serde_json::to_string(&json!({ "error": err })).unwrap_or_else(|_| err.to_string())
}

fn run() -> Result<i32, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let sub = args.first().map(String::as_str).unwrap_or("mcp");
    if sub == "--help" || sub == "-h" || sub == "help" {
        print_usage();
        return Ok(0);
    }

    let cfg = build_config()?;
    let mut engine = CuaEngine::new(default_backend(), cfg).map_err(|e| format_cua_err(&e))?;

    match sub {
        "mcp" => ha_cua::mcp::run_stdio_server(&mut engine)
            .map(|()| 0)
            .map_err(|e| format!("MCP I/O error: {e}")),
        "capabilities" => {
            let out = engine
                .execute_op(OpRequest {
                    op: "capabilities".to_string(),
                    params: json!({}),
                })
                .map_err(|e| format_cua_err(&e))?;
            let text = serde_json::to_string(&out.data).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(0)
        }
        "op" => {
            let raw = read_json_arg(args.get(1), "op")?;
            let req: OpRequest =
                serde_json::from_str(&raw).map_err(|e| format!("Invalid op JSON: {e}"))?;
            let out = engine.execute_op(req).map_err(|e| format_cua_err(&e))?;
            let text = serde_json::to_string(&out).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(0)
        }
        "run-goal" => {
            let raw = read_json_arg(args.get(1), "run-goal")?;
            let params: Value =
                serde_json::from_str(&raw).map_err(|e| format!("Invalid run-goal JSON: {e}"))?;
            let out = engine
                .execute_op(OpRequest {
                    op: "run_goal".to_string(),
                    params,
                })
                .map_err(|e| format_cua_err(&e))?;
            let text = serde_json::to_string(&out.data).map_err(|e| e.to_string())?;
            println!("{text}");
            let status = out.data.get("status").and_then(Value::as_str);
            let exit_code = match status {
                Some("abstained_needs_teacher") | Some("abstained") => 2,
                Some("no_effect") => 3,
                _ => 0,
            };
            Ok(exit_code)
        }
        "teach-and-act" => {
            let raw = read_json_arg(args.get(1), "teach-and-act")?;
            let params: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid teach-and-act JSON: {e}"))?;
            let out = engine
                .execute_op(OpRequest {
                    op: "teach_and_act".to_string(),
                    params,
                })
                .map_err(|e| format_cua_err(&e))?;
            let text = serde_json::to_string(&out.data).map_err(|e| e.to_string())?;
            println!("{text}");
            let status = out.data.get("status").and_then(Value::as_str);
            let exit_code = match status {
                Some("no_effect") => 3,
                _ => 0,
            };
            Ok(exit_code)
        }
        "read-messages" => {
            let raw = read_json_arg(args.get(1), "read-messages")?;
            let params: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid read-messages JSON: {e}"))?;
            let out = engine
                .execute_op(OpRequest {
                    op: "read_chat_messages".to_string(),
                    params,
                })
                .map_err(|e| format_cua_err(&e))?;
            let text = serde_json::to_string(&out.data).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(0)
        }
        "detect-mentions" => {
            let raw = read_json_arg(args.get(1), "detect-mentions")?;
            let params: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid detect-mentions JSON: {e}"))?;
            let out = engine
                .execute_op(OpRequest {
                    op: "detect_mentions".to_string(),
                    params,
                })
                .map_err(|e| format_cua_err(&e))?;
            let text = serde_json::to_string(&out.data).map_err(|e| e.to_string())?;
            println!("{text}");
            Ok(0)
        }
        other => {
            print_usage();
            Err(format!("Unknown subcommand `{other}`"))
        }
    }
}

fn main() {
    match run() {
        Ok(code) => {
            if code != 0 {
                process::exit(code);
            }
        }
        Err(err) => {
            eprintln!("{err}");
            process::exit(1);
        }
    }
}
