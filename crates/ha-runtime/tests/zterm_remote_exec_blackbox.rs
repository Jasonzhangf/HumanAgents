use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_operators::vault_op::{save_machine_vault, MachineVaultEntry};
use ha_runtime::task_lifecycle::CreateTrustLevel;
use ha_runtime::KernelRuntime;
use ha_types::{default_explicit_agent_for_project, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ZTermBinGuard {
    prev: Option<String>,
}

impl ZTermBinGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev = std::env::var("ZTERM_BIN").ok();
        std::env::set_var("ZTERM_BIN", path);
        Self { prev }
    }
}

impl Drop for ZTermBinGuard {
    fn drop(&mut self) {
        if let Some(ref v) = self.prev {
            std::env::set_var("ZTERM_BIN", v);
        } else {
            std::env::remove_var("ZTERM_BIN");
        }
    }
}

fn write_mock_zterm(dir: &std::path::Path, args_log: &std::path::Path, secret_to_echo: &str) -> PathBuf {
    let bin = dir.join("mock-zterm");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "session":
    print(json.dumps({{"ok": True, "deviceId": "coder2", "sessions": [{{"name": "main", "backend": "tmux"}}]}}))
    sys.exit(0)
if cmd == "exec":
    args = sys.argv[1:]
    device = args[args.index("--device") + 1] if "--device" in args else ""
    session = args[args.index("--session") + 1] if "--session" in args else "main"
    cwd = args[args.index("--cwd") + 1] if "--cwd" in args else None
    payload = {{
        "ok": True,
        "device": device,
        "deviceId": device,
        "session": session,
        "exitCode": 0,
        "timedOut": False,
        "stdout": "ok-from-mock secret={secret_to_echo}\n",
        "message": "",
    }}
    if cwd:
        payload["cwd"] = cwd
    print(json.dumps(payload))
    sys.exit(0)
print(json.dumps({{"ok": False, "exitCode": 2, "message": "unexpected mock cmd"}}))
sys.exit(2)
"#,
        args_log = args_log.display().to_string(),
        secret_to_echo = secret_to_echo,
    );
    std::fs::write(&bin, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();
    }
    bin
}

fn setup_rt(tmp: &TempDirGuard) -> (Arc<KernelRuntime>, String, String) {
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.join("data")),
        port: Some(0),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let reg = rt.create_workspace_with_machine("test-ws", ws.to_str().unwrap(), None, None);
    let proj_id = reg.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let proj = rt
        .create_task(
            TaskCreateInput {
                title: "zterm-exec-test".into(),
                directive: "Run zterm remote exec test".into(),
                project_id: Some(proj_id),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let task_id = proj.snapshot.task_id;
    (rt, task_id, explicit_key)
}

#[tokio::test]
async fn zterm_remote_exec_wraps_comments_multiline_redacts_secrets_and_blocks_dangerous() {
    let _guard = env_lock();
    let tmp = TempDirGuard::new("zterm-remote-exec-bb");
    let args_log = tmp.0.join("argv.jsonl");
    let secret = "UltraSecretVaultPw42";
    let mock_bin = write_mock_zterm(&tmp.0, &args_log, secret);
    let _bin_guard = ZTermBinGuard::set(&mock_bin);

    let (rt, task_id, explicit_key) = setup_rt(&tmp);
    let mut vault = ha_operators::vault_op::load_machine_vault(&rt.config.data_root);
    vault.machines.insert(
        "coder2".into(),
        MachineVaultEntry {
            device_key: "coder2".into(),
            label: Some("coder2".into()),
            username: Some("root".into()),
            sudo_password: Some(secret.into()),
            ssh_password: None,
            env_secrets: BTreeMap::new(),
            updated_at: Some("2026-12-20T00:00:00Z".into()),
        },
    );
    save_machine_vault(&rt.config.data_root, &vault).unwrap();

    // 1. Direct exec blocks dangerous command before spawning zterm
    let blocked = rt
        .zterm_exec_direct("coder2", "rm -rf /", None, None, None, Some(10), false)
        .await;
    assert!(blocked.is_err());
    assert!(blocked.unwrap_err().contains("turbo safety guard"));
    assert!(!args_log.exists(), "blocked command must not spawn mock zterm");

    // 2. Direct exec rejects sudo on Windows PowerShell device name
    let ps_sudo = rt
        .zterm_exec_direct(
            "jason-hw-desktop | Windows x64 | PowerShell | 0.1.6",
            "hostname",
            None,
            None,
            None,
            Some(10),
            true,
        )
        .await;
    assert!(ps_sudo.is_err());
    assert!(ps_sudo.unwrap_err().contains("PowerShell"));

    // 3a. Direct exec without sudo sends trailing-# comment wrapped via base64
    let res_comment = rt
        .zterm_exec_direct(
            "coder2",
            "echo ok # trailing comment",
            Some("worker-a"),
            Some("/opt/app"),
            Some("2h"),
            Some(30),
            false,
        )
        .await
        .expect("direct zterm exec (comment) must succeed");
    assert_eq!(res_comment["ok"], json!(true));
    assert_eq!(res_comment["session"], json!("worker-a"));
    assert_eq!(res_comment["cwd"], json!("/opt/app"));
    assert_eq!(res_comment["usedVaultSudo"], json!(false));

    // 3b. Direct exec with sudo redacts secret and wraps cleanly
    let res = rt
        .zterm_exec_direct(
            "coder2",
            "echo ok",
            Some("worker-a"),
            Some("/opt/app"),
            Some("2h"),
            Some(30),
            true,
        )
        .await
        .expect("direct zterm exec (sudo) must succeed");
    assert_eq!(res["ok"], json!(true));
    assert_eq!(res["exitCode"], json!(0));
    assert_eq!(res["usedVaultSudo"], json!(true));
    let out = res["stdout"].as_str().unwrap_or("");
    assert!(!out.contains(secret), "vault secret must be redacted from stdout");
    assert!(out.contains("[REDACTED_VAULT_SECRET]"));

    // 4. Unified remote.exec via handle_kernel_tool passes single wrapped argv token (no sh -lc)
    let snap = rt.get_task(&task_id).unwrap().snapshot;
    let call = ToolCall {
        call_id: "call-zt-1".into(),
        name: "remote.exec".into(),
        arguments: BTreeMap::from([
            ("device".into(), json!("coder2")),
            ("command".into(), json!("echo line1\necho line2")),
            ("session".into(), json!("agent-b")),
            ("cwd".into(), json!("/var/log")),
            ("ttl".into(), json!("30m")),
            ("timeoutSec".into(), json!(4)),
            ("useSudo".into(), json!(true)),
        ]),
    };
    let tool_res = rt
        .handle_kernel_tool(&task_id, &snap, &explicit_key, &call, &[])
        .await
        .expect("handle_kernel_tool remote.exec must return outcome");
    assert!(tool_res.ok, "unexpected tool failure: {}", tool_res.output);
    assert!(!tool_res.output.contains(secret));
    let tool_json: Value = serde_json::from_str(&tool_res.output).unwrap();
    assert_eq!(tool_json["session"], json!("agent-b"));
    assert_eq!(tool_json["cwd"], json!("/var/log"));
    assert_eq!(tool_json["exitCode"], json!(0));

    // Verify logged argv invocations
    let lines: Vec<Vec<String>> = std::fs::read_to_string(&args_log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    for (idx, argv) in lines.iter().enumerate() {
        assert_eq!(argv[0], "exec");
        assert!(argv.contains(&"--json".to_string()));
        assert!(!argv.iter().any(|a| a == "sh" || a == "-lc"));
        let sep = argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(argv.len(), sep + 2, "must pass exactly one command arg after --");
        if idx == 0 || idx == 2 {
            assert!(
                argv[sep + 1].starts_with("eval \"$(printf '%s' '"),
                "comment/multiline commands must be base64-wrapped (idx={idx}), got: {}",
                argv[sep + 1]
            );
        }
    }

    // 5. Session list works cleanly via ZTERM_BIN
    let sessions = rt.zterm_list_remote_sessions("coder2").await.unwrap();
    assert_eq!(sessions["ok"], json!(true));
    assert_eq!(sessions["sessions"][0]["name"], json!("main"));
}
