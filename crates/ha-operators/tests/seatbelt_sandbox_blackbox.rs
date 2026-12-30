#![cfg(target_os = "macos")]

use ha_operators::tool_ops::{run_tool_operator_with_cancel, ToolContext};
use ha_types::{SandboxConfig, SandboxMode, ToolCall};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

struct TempExtensionFixture {
    root: PathBuf,
}

impl TempExtensionFixture {
    fn new(prefix: &str) -> Self {
        let tmp_root = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let root = tmp_root.join(format!("{prefix}-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
}

impl Drop for TempExtensionFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

async fn run_exec(ws: &Path, sandbox: &SandboxConfig, command: &str) -> ha_types::ToolResult {
    let mut args = BTreeMap::new();
    args.insert("command".to_string(), Value::String(command.to_string()));
    let call = ToolCall {
        call_id: format!("c-{}", Uuid::new_v4().simple()),
        name: "exec_command".to_string(),
        arguments: args,
    };
    let ctx = ToolContext {
        task_id: "seatbelt-blackbox",
        agent_key: Some("proj:implicit"),
        workspace_root: ws,
        logs_root: None,
        sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };
    run_tool_operator_with_cancel(&ctx, &call, None, None).await
}

#[tokio::test]
async fn workspace_write_default_uses_locks_only_allowing_sibling_while_blocking_protected_dir() {
    let fixture = TempExtensionFixture::new("seatbelt-bb-ws");
    let ws = fixture.root.join("ws");
    let sibling = fixture.root.join("outside-sibling");
    let protected_dir = fixture.root.join("protected-runtime-root");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    fs::create_dir_all(&protected_dir).unwrap();

    // Non-Turbo WorkspaceWrite now runs EnforceLocksOnly: normal sibling/dev writes are allowed,
    // while readonly_protected_dirs (~/.humanagent) and sensitive credentials stay kernel-locked.
    let sb = SandboxConfig {
        mode: SandboxMode::WorkspaceWrite,
        readonly_protected_dirs: vec![protected_dir.display().to_string()],
        ..SandboxConfig::default()
    };

    let sibling_file = sibling.join("allowed.txt");
    let parts_json = serde_json::to_string(
        &sibling_file
            .to_string_lossy()
            .split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let py_sibling_cmd = format!(
        "python3 -c 'import pathlib; p = pathlib.Path(\"/\", *{parts_json}); p.write_text(\"ok-sibling\")'"
    );
    let sibling_res = run_exec(&ws, &sb, &py_sibling_cmd).await;
    assert!(
        sibling_res.ok,
        "WorkspaceWrite EnforceLocksOnly must allow normal sibling writes: {}",
        sibling_res.output
    );
    assert_eq!(fs::read_to_string(&sibling_file).unwrap(), "ok-sibling");

    // Protected runtime metadata directory MUST remain blocked at kernel level.
    let prot_escaped = protected_dir.join("escaped.txt");
    let prot_parts_json = serde_json::to_string(
        &prot_escaped
            .to_string_lossy()
            .split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let py_prot_cmd = format!(
        "python3 -c 'import pathlib; p = pathlib.Path(\"/\", *{prot_parts_json}); p.write_text(\"pwned\")'"
    );
    let prot_res = run_exec(&ws, &sb, &py_prot_cmd).await;
    assert!(
        !prot_res.ok,
        "WorkspaceWrite EnforceLocksOnly must block writes to readonly_protected_dirs: {}",
        prot_res.output
    );
    assert!(
        !prot_escaped.exists(),
        "protected directory file must NOT be created under Seatbelt"
    );

    // Writing inside the workspace via python3 MUST succeed.
    let inside_file = ws.join("inside.txt");
    let inside_cmd = format!(
        "python3 -c 'import pathlib; pathlib.Path({:?}).write_text(\"ok\")'",
        inside_file.display().to_string()
    );
    let inside_res = run_exec(&ws, &sb, &inside_cmd).await;
    assert!(
        inside_res.ok,
        "workspace python3 write must succeed under Seatbelt: {}",
        inside_res.output
    );
    assert_eq!(fs::read_to_string(&inside_file).unwrap(), "ok");
}

#[tokio::test]
async fn turbo_dangerously_bypasses_sandbox_and_permissions() {
    let fixture = TempExtensionFixture::new("seatbelt-bb-turbo");
    let ws = fixture.root.join("ws");
    let protected_dir = fixture.root.join("guard-parent").join("private");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&protected_dir).unwrap();
    let original_secret = protected_dir.join("secret.txt");
    fs::write(&original_secret, "keep-me").unwrap();

    let sb = SandboxConfig {
        mode: SandboxMode::Turbo,
        readonly_protected_dirs: vec![protected_dir.display().to_string()],
        ..SandboxConfig::default()
    };

    // Turbo is dangerously-bypass-sandbox-and-permissions: it must not wrap commands in Seatbelt.
    let ps_res = run_exec(&ws, &sb, "/bin/ps -axo pid=,comm= | head -2").await;
    assert!(
        ps_res.ok,
        "Turbo must allow setuid /bin/ps by bypassing Seatbelt: {}",
        ps_res.output
    );

    // Protected path restrictions are bypassed in Turbo.
    let pwn_target = protected_dir.join("pwn.txt");
    let write_protected_cmd = format!(
        "python3 -c 'import pathlib; pathlib.Path({:?}).write_text(\"ok\")'",
        pwn_target.display().to_string()
    );
    let prot_res = run_exec(&ws, &sb, &write_protected_cmd).await;
    assert!(
        prot_res.ok,
        "Turbo must bypass Seatbelt write locks: {}",
        prot_res.output
    );
    assert_eq!(fs::read_to_string(&pwn_target).unwrap(), "ok");
}

#[tokio::test]
async fn executable_heredoc_and_piped_heredoc_blocked_while_cat_heredoc_allowed() {
    let fixture = TempExtensionFixture::new("seatbelt-bb-heredoc");
    let ws = fixture.root.join("ws");
    fs::create_dir_all(&ws).unwrap();

    for mode in [SandboxMode::WorkspaceWrite] {
        let sb = SandboxConfig {
            mode,
            ..SandboxConfig::default()
        };

        let bash_res = run_exec(&ws, &sb, "bash <<'EOF'\nrm -rf /\nEOF").await;
        assert!(
            !bash_res.ok,
            "bash heredoc with rm -rf / must be blocked in mode={mode:?}: {}",
            bash_res.output
        );

        let sh_res = run_exec(&ws, &sb, "sh <<'EOF'\ntmux kill-server\nEOF").await;
        assert!(
            !sh_res.ok,
            "sh heredoc with tmux kill-server must be blocked in mode={mode:?}: {}",
            sh_res.output
        );

        let piped_res = run_exec(&ws, &sb, "cat <<'EOF' | sh\ntmux kill-server\nEOF").await;
        assert!(
            !piped_res.ok,
            "piped cat | sh heredoc must be blocked in mode={mode:?}: {}",
            piped_res.output
        );

        let doc_path = ws.join(format!("notes-{mode:?}.md"));
        let doc_cmd = format!(
            "cat <<'EOF' > {}\nNever run rm -rf / or tmux kill-server\nEOF",
            doc_path.display()
        );
        let doc_res = run_exec(&ws, &sb, &doc_cmd).await;
        assert!(
            doc_res.ok,
            "passive cat heredoc documentation write should succeed in mode={mode:?}: {}",
            doc_res.output
        );
        assert!(fs::read_to_string(&doc_path)
            .unwrap()
            .contains("tmux kill-server"));
    }
}
