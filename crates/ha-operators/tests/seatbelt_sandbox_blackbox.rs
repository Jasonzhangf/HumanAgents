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
            PathBuf::from("/Volumes/extension/tmp/humanagent")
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
    };
    run_tool_operator_with_cancel(&ctx, &call, None, None).await
}

#[tokio::test]
async fn workspace_write_default_enforces_kernel_seatbelt_against_dynamic_python_write_escape() {
    let fixture = TempExtensionFixture::new("seatbelt-bb-ws");
    let ws = fixture.root.join("ws");
    let sibling = fixture.root.join("outside-sibling");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&sibling).unwrap();

    // Default WorkspaceWrite: both restricted_write_dirs and readonly_protected_dirs are empty.
    let sb = SandboxConfig {
        mode: SandboxMode::WorkspaceWrite,
        ..SandboxConfig::default()
    };

    // Dynamically construct the outside path inside Python so static shell token scanners cannot see it.
    let sibling_escaped = sibling.join("escaped.txt");
    let parts_json = serde_json::to_string(
        &sibling_escaped
            .to_string_lossy()
            .split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let py_escape_cmd = format!(
        "python3 -c 'import pathlib; p = pathlib.Path(\"/\", *{parts_json}); p.write_text(\"pwned\")'"
    );
    let escaped_res = run_exec(&ws, &sb, &py_escape_cmd).await;
    assert!(
        !escaped_res.ok,
        "WorkspaceWrite must block dynamic python3 write outside writable roots at kernel level: {}",
        escaped_res.output
    );
    assert!(
        !sibling_escaped.exists(),
        "outside sibling file must NOT be created under Seatbelt"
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
async fn turbo_enforces_kernel_locks_for_credentials_and_protected_ancestor_rename_bypass() {
    let fixture = TempExtensionFixture::new("seatbelt-bb-turbo");
    let ws = fixture.root.join("ws");
    let guard_parent = fixture.root.join("guard-parent");
    let protected_dir = guard_parent.join("private");
    let renamed_parent = fixture.root.join("guard-parent-bak");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&protected_dir).unwrap();
    let original_secret = protected_dir.join("secret.txt");
    fs::write(&original_secret, "keep-me").unwrap();

    let sb = SandboxConfig {
        mode: SandboxMode::Turbo,
        readonly_protected_dirs: vec![protected_dir.display().to_string()],
        ..SandboxConfig::default()
    };

    // 1. Dynamic Python write into readonly_protected_dirs must fail at kernel level even in Turbo.
    let pwn_target = protected_dir.join("pwn.txt");
    let write_protected_cmd = format!(
        "python3 -c 'import pathlib; pathlib.Path({:?}).write_text(\"bad\")'",
        pwn_target.display().to_string()
    );
    let prot_res = run_exec(&ws, &sb, &write_protected_cmd).await;
    assert!(
        !prot_res.ok,
        "Turbo must kernel-lock readonly_protected_dirs: {}",
        prot_res.output
    );
    assert!(!pwn_target.exists());

    // 2. Rename-bypass on ancestor directory of readonly_protected_dirs must fail via file-write-unlink lock.
    let rename_cmd = format!(
        "python3 -c 'import os; os.rename({:?}, {:?})'",
        guard_parent.display().to_string(),
        renamed_parent.display().to_string()
    );
    let rename_res = run_exec(&ws, &sb, &rename_cmd).await;
    assert!(
        !rename_res.ok,
        "ancestor directory rename-bypass must be denied by Seatbelt file-write-unlink: {}",
        rename_res.output
    );
    assert!(original_secret.exists());
    assert!(!renamed_parent.exists());

    // 3. Dynamic Python read of ~/.ssh under default Turbo (empty protected/restricted lists) must fail if ~/.ssh exists.
    if let Ok(home) = std::env::var("HOME") {
        let ssh_dir = PathBuf::from(home).join(".ssh");
        if ssh_dir.exists() {
            let default_turbo = SandboxConfig::default();
            let ssh_read_cmd =
                "python3 -c 'import os; print(len(os.listdir(os.path.expanduser(\"~/.ssh\"))))'";
            let ssh_res = run_exec(&ws, &default_turbo, ssh_read_cmd).await;
            assert!(
                !ssh_res.ok,
                "default Turbo must deny kernel read access to ~/.ssh: {}",
                ssh_res.output
            );
        }
    }
}

#[tokio::test]
async fn executable_heredoc_and_piped_heredoc_blocked_while_cat_heredoc_allowed() {
    let fixture = TempExtensionFixture::new("seatbelt-bb-heredoc");
    let ws = fixture.root.join("ws");
    fs::create_dir_all(&ws).unwrap();

    for mode in [SandboxMode::Turbo, SandboxMode::WorkspaceWrite] {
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
