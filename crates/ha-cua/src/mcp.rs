//! Minimal MCP 2024-11-05 JSON-RPC 2.0 stdio server exposing `cua_op`, `cua_batch`, `cua_reset`.

use crate::engine::CuaEngine;
use crate::platform::PlatformBackend;
use crate::tables::{lookup_mcp_method, lookup_mcp_tool, CuaMcpMethodKind, CuaMcpToolKind};
use crate::types::{CuaError, CuaErrorCode, OpOutput, OpRequest};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn tool_definitions() -> Value {
    json!([
        {
            "name": "cua_op",
            "description": "Execute one declarative desktop Computer Use operation via native Rust macOS APIs. Call {\"op\":\"help\"} first for the full operation and parameter table, or {\"op\":\"capabilities\"} to check Accessibility, Screen Recording, and lock state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "description": "Operation name from the CUA op table (e.g. help, capabilities, list_apps, find_apps, get_app, launch_app, list_windows, ax_tree, invoke, set_value, click, type_text, press_key, paste, screenshot)."
                    },
                    "params": {
                        "type": "object",
                        "description": "Optional operation parameters matching the op table."
                    }
                },
                "required": ["op"],
                "additionalProperties": false
            }
        },
        {
            "name": "cua_batch",
            "description": "Execute a sequence of declarative CUA operations in order within the same session. Stops on the first error by default and automatically releases any held keys/mouse buttons on failure.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": { "type": "string" },
                                "params": { "type": "object" }
                            },
                            "required": ["op"]
                        },
                        "description": "Ordered list of { op, params? } calls."
                    },
                    "stopOnError": { "type": "boolean", "description": "Default true." },
                    "releaseHeldOnError": { "type": "boolean", "description": "Default true." }
                },
                "required": ["ops"],
                "additionalProperties": false
            }
        },
        {
            "name": "cua_reset",
            "description": "Release all held keyboard keys and mouse buttons in LIFO order and clear session app bindings and AX snapshots. Saved durable grants in grants.json are preserved.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }
    ])
}

fn error_tool_result(err: &CuaError) -> Value {
    json!({
        "isError": true,
        "content": [
            {
                "type": "text",
                "text": serde_json::to_string_pretty(err).unwrap_or_else(|_| err.to_string())
            }
        ]
    })
}

fn op_output_to_mcp(out: OpOutput) -> Value {
    let mut content = vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&out.data).unwrap_or_else(|_| out.data.to_string())
    })];
    if let Some(shot) = out.screenshot {
        content.push(json!({
            "type": "image",
            "mimeType": shot.mime_type,
            "data": shot.data_base64
        }));
    }
    json!({
        "isError": false,
        "content": content
    })
}

fn handle_tool_call<B: PlatformBackend>(engine: &mut CuaEngine<B>, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    match lookup_mcp_tool(name) {
        Some(CuaMcpToolKind::Op) => {
            let op = match args.get("op").and_then(Value::as_str) {
                Some(s) => s.to_string(),
                None => return error_tool_result(&CuaError::invalid("cua_op requires string `op`")),
            };
            let op_params = args.get("params").cloned().unwrap_or_else(|| json!({}));
            match engine.execute_op(OpRequest { op, params: op_params }) {
                Ok(out) => op_output_to_mcp(out),
                Err(err) => error_tool_result(&err),
            }
        }
        Some(CuaMcpToolKind::Batch) => {
            let raw_ops = match args.get("ops").and_then(Value::as_array) {
                Some(arr) => arr,
                None => return error_tool_result(&CuaError::invalid("cua_batch requires array `ops`")),
            };
            let mut ops = Vec::with_capacity(raw_ops.len());
            for item in raw_ops {
                let req: OpRequest = match serde_json::from_value(item.clone()) {
                    Ok(r) => r,
                    Err(err) => {
                        return error_tool_result(&CuaError::invalid(format!(
                            "Invalid batch op item: {err}"
                        )));
                    }
                };
                ops.push(req);
            }
            let stop_on_error = args.get("stopOnError").and_then(Value::as_bool).unwrap_or(true);
            let release_held_on_error = args
                .get("releaseHeldOnError")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let batch = engine.execute_batch(ops, stop_on_error, release_held_on_error);
            let is_error = !batch.ok;
            let summary = json!({
                "ok": batch.ok,
                "stoppedEarly": batch.stopped_early,
                "releasedHeldInputs": batch.released_held_inputs,
                "steps": batch.steps,
            });
            let mut content = vec![json!({
                "type": "text",
                "text": serde_json::to_string_pretty(&summary).unwrap_or_else(|_| summary.to_string())
            })];
            for step in batch.steps {
                if let Some(shot) = step.screenshot {
                    content.push(json!({
                        "type": "image",
                        "mimeType": shot.mime_type,
                        "data": shot.data_base64
                    }));
                }
            }
            json!({
                "isError": is_error,
                "content": content
            })
        }
        Some(CuaMcpToolKind::Reset) => {
            let res = engine.reset();
            json!({
                "isError": false,
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string())
                }]
            })
        }
        None => error_tool_result(&CuaError::new(
            CuaErrorCode::UnknownOp,
            format!("Unknown MCP tool `{name}`"),
        )),
    }
}

fn write_json_line(out: &mut impl Write, val: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, val)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    out.write_all(b"\n")?;
    out.flush()
}

pub fn run_stdio_server<B: PlatformBackend>(engine: &mut CuaEngine<B>) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                });
                write_json_line(&mut out, &err_resp)?;
                continue;
            }
        };

        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications carry no `id` and expect no response.
        let Some(req_id) = id else {
            continue;
        };

        let response = match lookup_mcp_method(method) {
            Some(CuaMcpMethodKind::Initialize) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "ha_cua",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Native Rust macOS Computer Use server. Call cua_op with {\"op\":\"help\"} before issuing desktop operations, or {\"op\":\"capabilities\"} to check permissions."
                }
            }),
            Some(CuaMcpMethodKind::Ping) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            Some(CuaMcpMethodKind::ToolsList) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": tool_definitions() }
            }),
            Some(CuaMcpMethodKind::ToolsCall) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": handle_tool_call(engine, &params)
            }),
            None => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        write_json_line(&mut out, &response)?;
    }

    let released = engine.reset();
    eprintln!("ha-cua mcp shutdown: {released}");
    Ok(())
}
