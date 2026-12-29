use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn send_json(stdin: &mut impl Write, val: &Value) {
    serde_json::to_writer(&mut *stdin, val).expect("write json");
    stdin.write_all(b"\n").expect("write newline");
    stdin.flush().expect("flush");
}

fn recv_id(reader: &mut impl BufRead, expected_id: u64) -> Value {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read line");
        assert!(n > 0, "unexpected EOF waiting for id {expected_id}");
        let msg: Value = serde_json::from_str(line.trim()).expect("parse response json");
        if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
            return msg;
        }
    }
}

#[test]
fn mcp_stdio_end_to_end() {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent")
        };
    let home = temp_root.join(format!(
        "ha-cua-mcp-e2e-{}",
        std::process::id()
    ));
    if home.exists() {
        fs::remove_dir_all(&home).expect("clean old test home");
    }
    fs::create_dir_all(&home).expect("create test home");

    let bin = env!("CARGO_BIN_EXE_ha-cua");
    let mut child = Command::new(bin)
        .arg("mcp")
        .env("HA_CUA_HOME", &home)
        .env("HA_CUA_CONSENT", "allow")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ha-cua mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "blackbox", "version": "1.0" }
            }
        }),
    );
    let init = recv_id(&mut reader, 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "ha_cua");

    send_json(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );

    send_json(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    );
    let tools = recv_id(&mut reader, 2);
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(names, vec!["cua_op", "cua_batch", "cua_reset"]);

    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "cua_op", "arguments": { "op": "help" } }
        }),
    );
    let help = recv_id(&mut reader, 3);
    assert_eq!(help["result"]["isError"], false);
    assert!(help["result"]["content"][0]["text"].as_str().expect("help text").contains("screenshot"));

    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "cua_op", "arguments": { "op": "capabilities" } }
        }),
    );
    let caps = recv_id(&mut reader, 4);
    assert_eq!(caps["result"]["isError"], false);
    let caps_json: Value = serde_json::from_str(caps["result"]["content"][0]["text"].as_str().expect("caps")).expect("json");
    assert_eq!(caps_json["platform"], std::env::consts::OS);
    assert!(caps_json["permissions"]["accessibility"].is_boolean());
    assert!(caps_json["permissions"]["screenRecording"].is_boolean());

    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "cua_op", "arguments": { "op": "find_apps", "params": { "query": "Finder" } } }
        }),
    );
    let find = recv_id(&mut reader, 5);
    if cfg!(target_os = "macos") {
        assert_eq!(find["result"]["isError"], false);
        assert!(find["result"]["content"][0]["text"].as_str().expect("find").contains("Finder"));
    } else {
        assert_eq!(find["result"]["isError"], true);
        assert!(find["result"]["content"][0]["text"].as_str().expect("find").contains("UNSUPPORTED_PLATFORM"));
    }

    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "cua_op", "arguments": { "op": "unknown_op" } }
        }),
    );
    let unk = recv_id(&mut reader, 6);
    assert_eq!(unk["result"]["isError"], true);
    assert!(unk["result"]["content"][0]["text"].as_str().expect("err").contains("UNKNOWN_OP"));

    let batch_ops = if cfg!(target_os = "macos") {
        json!([{ "op": "capabilities" }, { "op": "list_apps" }])
    } else {
        json!([{ "op": "capabilities" }])
    };
    let expected_steps = batch_ops.as_array().expect("batch ops").len();
    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "cua_batch",
                "arguments": { "ops": batch_ops }
            }
        }),
    );
    let batch = recv_id(&mut reader, 7);
    assert_eq!(batch["result"]["isError"], false);
    let batch_json: Value = serde_json::from_str(batch["result"]["content"][0]["text"].as_str().expect("batch")).expect("json");
    assert_eq!(batch_json["steps"].as_array().expect("steps").len(), expected_steps);

    send_json(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": { "name": "cua_reset", "arguments": {} }
        }),
    );
    let reset = recv_id(&mut reader, 8);
    assert_eq!(reset["result"]["isError"], false);

    drop(stdin);
    let status = child.wait().expect("wait exit");
    assert!(status.success(), "expected clean exit, got {status}");
    fs::remove_dir_all(&home).expect("cleanup test home");
}
