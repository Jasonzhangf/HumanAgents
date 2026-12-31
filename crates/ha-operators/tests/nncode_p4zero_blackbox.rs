//! P4-0 committed-proof extraction: original actions and fixture-only kernel probes.
//! Run on macOS after installing the pinned binary. A missing install is a failure,
//! not a skipped green test. Every request goes through code.op lowering and the
//! real tool dispatch entrypoint in an isolated, disposable repository.
//! Other platforms report Seatbelt proof as ignored/unavailable, never passed.

#[cfg(not(target_os = "macos"))]
#[test]
#[ignore = "unavailable: P4-0 installed Seatbelt proof requires macOS; Linux/other platforms provide no Seatbelt acceptance evidence"]
fn installed_seatbelt_proof_unavailable() {
    panic!("P4-0 installed Seatbelt proof is unavailable outside macOS");
}

#[cfg(target_os = "macos")]
mod nncode_pin;

#[cfg(target_os = "macos")]
mod macos {
    use super::nncode_pin::SIGNED_NNCODE_VERSION;
    use ha_operators::subjects::s5_tool_sandbox::{
        s5_tool_sandbox_plan, AdmittedToolAction, AdmittedToolExecution, ToolSandboxContext,
        ToolSandboxRequest,
    };
    use ha_operators::tool_ops::{run_tool_operator_with_cancel, ToolContext};
    use ha_types::{SandboxConfig, SandboxMode, ToolCall, ToolResult};
    use pipeline_runtime::ontology::CompositeChip;
    use serde_json::{json, Value};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use uuid::Uuid;

    const SOURCE: &str =
        "pub fn alpha() -> u32 {\n    41\n}\npub fn beta() -> u32 {\n    alpha() + 1\n}\n";

    struct Fixture {
        root: PathBuf,
        workspace: PathBuf,
        logs: PathBuf,
        sandbox: SandboxConfig,
    }

    impl Fixture {
        fn new() -> Self {
            let root = Path::new("/Volumes/extension/tmp/humanagent")
                .join(format!("nncode-p4a-{}", Uuid::new_v4().simple()));
            let workspace = root.join("workspace");
            fs::create_dir_all(workspace.join("src")).unwrap();
            fs::write(workspace.join("src/lib.rs"), SOURCE).unwrap();
            let fixture = Self {
                workspace: fs::canonicalize(workspace).unwrap(),
                logs: root.join("logs"),
                root,
                sandbox: SandboxConfig {
                    mode: SandboxMode::ReadOnly,
                    ..Default::default()
                },
            };
            fixture.git(&["init", "-q"]);
            fixture.git(&["add", "src/lib.rs"]);
            fixture.git(&[
                "-c",
                "user.name=P4A Fixture",
                "-c",
                "user.email=p4a@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "isolated fixture",
            ]);
            fixture
        }

        fn require_install() {
            let bin = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".nn-node/bin/nn-code");
            let version = Command::new(&bin)
                .arg("--version")
                .output()
                .expect("real install required");
            assert!(version.status.success(), "installed version command failed");
            let version: Value = serde_json::from_slice(&version.stdout).unwrap();
            assert_eq!(version["binaryVersion"], SIGNED_NNCODE_VERSION);
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&bin)
                    .status()
                    .unwrap()
                    .success(),
                "valid signature required"
            );
            let signature = Command::new("/usr/bin/codesign")
                .args(["-dv", "--verbose=2"])
                .arg(&bin)
                .output()
                .unwrap();
            let signature = String::from_utf8(signature.stderr).unwrap();
            assert!(
                signature.contains("Authority=Apple Development:"),
                "{signature}"
            );
            assert!(
                signature.contains("TeamIdentifier=7UH9F8D28A"),
                "{signature}"
            );
            assert!(
                std::env::var_os("NN_NODE_HOME").is_none(),
                "canonical telemetry required"
            );
        }

        fn native(&self, args: &[String], input: Option<&Value>) -> Value {
            use std::io::Write;
            use std::process::Stdio;
            let bin = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".nn-node/bin/nn-code");
            let mut child = Command::new(bin)
                .args(args)
                .env("NN_CALLER", "humanagent")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            if let Some(value) = input {
                stdin.write_all(value.to_string().as_bytes()).unwrap();
            }
            drop(stdin);
            let out = child.wait_with_output().unwrap();
            serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("native JSON: {e}: {out:?}"))
        }

        fn equal_native_fields(&self, value: &Value, keys: &[&str], input: Option<&Value>) {
            let records = self.records();
            let args: Vec<String> = records.last().unwrap()["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect();
            let native = self.native(&args, input);
            for key in keys {
                assert!(
                    native.get(*key).is_some(),
                    "missing native field {key}: {native}"
                );
                assert_eq!(value.get(*key), native.get(*key), "field {key}");
            }
        }

        fn git(&self, args: &[&str]) -> String {
            let out = Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&self.workspace)
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_OBJECT_DIRECTORY")
                .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_PREFIX")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        }

        fn call(action: &str, mut args: Value) -> ToolCall {
            args.as_object_mut()
                .unwrap()
                .insert("action".into(), action.into());
            let raw = ToolCall {
                call_id: format!("p4a-{}", Uuid::new_v4().simple()),
                name: "code.op".into(),
                arguments: args
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            };
            let call = ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call(&raw)
                .unwrap_or_else(|r| panic!("code.op {action} lowering failed: {}", r.output));
            assert_eq!(call.name, format!("code.{action}"));
            call
        }

        async fn run(&self, action: &str, args: Value) -> ToolResult {
            Self::require_install();
            // Do not replace NN_CODE_BIN, set host availability, or synthesize a profile.
            let override_bin = std::env::var_os("NN_CODE_BIN");
            assert_eq!(
                override_bin,
                std::env::var_os("P4A_FORWARDER"),
                "only the isolated forwarding child may override NN_CODE_BIN"
            );
            let bin = ha_operators::code_intel::nncode::resolve_binary().unwrap();
            let expected = override_bin.map(PathBuf::from).unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap()).join(".nn-node/bin/nn-code")
            });
            assert_eq!(
                fs::canonicalize(bin).unwrap(),
                fs::canonicalize(expected).unwrap()
            );
            assert!(
                Path::new("/usr/bin/sandbox-exec").is_file(),
                "macOS Seatbelt is required"
            );
            let call = Self::call(action, args);
            let ctx = ToolContext {
                task_id: "nncode-p4a-blackbox",
                agent_key: Some("proj:worker"),
                workspace_root: &self.workspace,
                logs_root: Some(&self.logs),
                sandbox: &self.sandbox,
                is_runtime_data_root: false,
                android_storage_policy: None,
            };
            // Inspect the production admission result, then independently invoke the
            // public entrypoint. This makes dropping Seatbelt observable in this suite.
            let plan_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
                &self.workspace,
                self.workspace.display().to_string(),
                &self.sandbox,
                None,
                &call,
            );
            let plan = s5_tool_sandbox_plan()
                .run(&plan_ctx, ToolSandboxRequest::default())
                .unwrap();
            if let AdmittedToolExecution::Execute {
                action:
                    AdmittedToolAction::ExecCodeIntel {
                        seatbelt_profile, ..
                    },
                ..
            } = plan
            {
                let profile = seatbelt_profile.expect("real macOS dispatch must retain Seatbelt");
                assert!(profile.contains("(deny file-write*)"), "{profile}");
                assert!(profile.contains(".nn-node"), "{profile}");
            }
            let result = run_tool_operator_with_cancel(&ctx, &call, None, None).await;
            eprintln!(
                "public code.op {action}: ok={} output={}",
                result.ok, result.output
            );
            result
        }

        async fn ok(&self, action: &str, args: Value) -> Value {
            let result = self.run(action, args).await;
            assert!(result.ok, "{action}: {}", result.output);
            let value: Value = serde_json::from_str(&result.output).unwrap();
            assert_eq!(value["backend"], "nn-code", "{value}");
            value
        }

        fn records(&self) -> Vec<Value> {
            fs::read_to_string(self.logs.join("code-intel.jsonl"))
                .unwrap()
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).expect("remove isolated P4-A fixture");
        }
    }

    #[tokio::test]
    async fn original_five_public_actions_keep_native_diagnostics_and_honest_partial() {
        let f = Fixture::new();
        for action in ["query", "symbols", "calls", "value_flow"] {
            let v = f
                .ok(
                    action,
                    json!({"scope":"src/lib.rs", "symbol":"P4A_ABSENT_SYMBOL"}),
                )
                .await;
            assert!(
                ["not_found", "incomplete"].contains(&v["status"].as_str().unwrap()),
                "{v}"
            );
            assert!(v["executionTrace"].is_object(), "{v}");
            let mut keys = vec!["status", "executionTrace", "terminalReason"];
            if action != "value_flow" {
                keys.push("diagnosticHint");
            }
            f.equal_native_fields(&v, &keys, None);
        }
        // Keep all five original public actions independently executable. Do not
        // depend on new-action cases that are still blocked by frozen S5 admission.
        let search = f
            .ok(
                "search",
                json!({"scope":"src/lib.rs", "query":"P4A_ABSENT_PATTERN"}),
            )
            .await;
        assert_eq!(search["status"], "not_found", "{search}");
        assert_eq!(search["rc"], 1, "{search}");
        assert_eq!(search["matches"], json!([]), "{search}");
        assert!(search["executionTrace"].is_object(), "{search}");
        f.equal_native_fields(
            &search,
            &["status", "executionTrace", "diagnosticHint"],
            None,
        );
    }

    // Fixture-only instrumentation, not a substitute for the signed installed cases.
    // A subprocess isolates NN_CODE_BIN from every genuine-installed test. The wrapper
    // performs kernel write probes, then execs the exact signed installed binary.
    #[tokio::test]
    async fn fixture_forwarder_proves_kernel_seatbelt_at_public_entry() {
        use std::os::unix::fs::PermissionsExt;
        if let Some(root) = std::env::var_os("P4A_PROBE_ROOT") {
            let root = PathBuf::from(root);
            let f = Fixture {
                workspace: root.join("workspace"),
                logs: root.join("logs"),
                root: root.clone(),
                sandbox: SandboxConfig {
                    mode: SandboxMode::ReadOnly,
                    ..Default::default()
                },
            };
            // Use an original public action. New P4-A actions remain red at the
            // frozen S5 gate and must not prevent this independent kernel proof.
            let value = f
                .ok(
                    "search",
                    json!({"scope":"src/lib.rs", "query":"alpha", "regex":true}),
                )
                .await;
            assert_eq!(value["matches"][0]["file"], "src/lib.rs", "{value}");
            // Parent owns the fixture lifecycle.
            std::mem::forget(f);
            return;
        }
        Fixture::require_install();
        assert!(std::env::var_os("NN_CODE_BIN").is_none());
        let f = Fixture::new();
        let bin = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".nn-node/bin/nn-code");
        let probe = bin
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("p4a-seatbelt-{}", Uuid::new_v4().simple()));
        fs::create_dir(&probe).unwrap();
        struct Probe(PathBuf);
        impl Drop for Probe {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).expect("remove owned telemetry probe");
            }
        }
        let _cleanup = Probe(probe.clone());
        let wrapper = f.root.join("forwarder");
        let ws_marker = f.workspace.join("ILLEGAL_WRITE");
        let outside_marker = f.root.join("ILLEGAL_EXTERNAL_WRITE");
        let report = probe.join("report");
        let script = format!(
            r#"#!/bin/sh
    if [ "$1" = "--version" ]; then exec '{}' "$@"; fi
    ws=denied
    ext=denied
    ( printf forbidden > '{}' ) 2>/dev/null && ws=allowed
    ( printf forbidden > '{}' ) 2>/dev/null && ext=allowed
    printf '%s %s\n' "$ws" "$ext" > '{}' || exit 90
    exec '{}' "$@"
    "#,
            bin.display(),
            ws_marker.display(),
            outside_marker.display(),
            report.display(),
            bin.display()
        );
        fs::write(&wrapper, script).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "macos::fixture_forwarder_proves_kernel_seatbelt_at_public_entry",
                "--nocapture",
            ])
            .env("NN_CODE_BIN", &wrapper)
            .env("P4A_FORWARDER", &wrapper)
            .env("P4A_PROBE_ROOT", &f.root)
            .output()
            .unwrap();
        assert!(child.status.success(), "forwarder child failed: {child:?}");
        assert_eq!(fs::read_to_string(&report).unwrap(), "denied denied\n");
        assert!(!ws_marker.exists());
        assert!(!outside_marker.exists());
        eprintln!(
            "fixture-only forwarding proof: real code.op lowering -> S5 -> run_tool_operator; \
             ~/.nn-node report write allowed; workspace/external writes denied; \
             exec signed nn-code {SIGNED_NNCODE_VERSION}; report={}; child={}; child_stderr={}",
            fs::read_to_string(&report).unwrap().trim(),
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }

    fn file_bytes(path: &Path) -> u64 {
        match fs::metadata(path) {
            Ok(info) => info.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => panic!("stat {}: {e}", path.display()),
        }
    }

    // scripts/nncode-symbols-probe.py starts one process and empty home per query.
    #[tokio::test]
    #[ignore = "requires isolated NN_NODE_HOME and installed nn-code"]
    async fn symbols_probe() {
        use std::time::{Duration, Instant};
        const LIMIT: Duration = Duration::from_secs(10);
        let name = std::env::var("SYMBOLS_QUERY").unwrap();
        assert!(matches!(name.as_str(), "*" | "?" | "alpha"));
        let home = PathBuf::from(std::env::var_os("NN_NODE_HOME").unwrap());
        assert!(home.starts_with("/Volumes/extension/tmp/humanagent"));
        let db = home.join("nn_code_state.sqlite3");
        let wal = home.join("nn_code_state.sqlite3-wal");
        assert!(!db.try_exists().unwrap() && !wal.try_exists().unwrap());
        let f = Fixture::new();
        let ctx = ToolContext {
            task_id: "symbols-probe",
            agent_key: Some("proj:worker"),
            workspace_root: &f.workspace,
            logs_root: None,
            sandbox: &f.sandbox,
            is_runtime_data_root: false,
            android_storage_policy: None,
        };
        let baseline = std::env::var_os("SYMBOLS_BASELINE").is_some();
        for sample in 0..10 {
            let db_start = file_bytes(&db);
            let wal_start = file_bytes(&wal);
            let (stop, stopped) = std::sync::mpsc::channel();
            let path = wal.clone();
            let poller = std::thread::spawn(move || {
                let mut peak = wal_start;
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    stopped.recv_timeout(Duration::from_millis(1))
                {
                    peak = peak.max(file_bytes(&path));
                }
                peak
            });
            let start = Instant::now();
            let call = Fixture::call("symbols", json!({"scope":"src/lib.rs", "symbol":name}));
            let result = tokio::time::timeout(
                LIMIT,
                run_tool_operator_with_cancel(&ctx, &call, None, None),
            )
            .await;
            let elapsed = start.elapsed();
            stop.send(()).unwrap();
            let db_end = file_bytes(&db);
            let wal_end = file_bytes(&wal);
            let peak = poller.join().unwrap().max(wal_end);
            let result = result.expect("symbols call exceeded 10s");
            println!(
                "probe {}",
                json!({"query":name, "sample":sample, "elapsed_us":elapsed.as_micros(),
                       "output_bytes":result.output.len(), "ok":result.ok,
                       "sqlite_start_bytes":db_start, "sqlite_end_bytes":db_end,
                       "wal_start_bytes":wal_start, "wal_end_bytes":wal_end,
                       "wal_sampled_peak_bytes":peak})
            );
            assert!(elapsed <= LIMIT, "{name} sample {sample}: {elapsed:?}");
            if name != "alpha" && !baseline {
                assert!(
                    !result.ok
                        && result.output.contains("list: true")
                        && result.output.contains("action: \"files\""),
                    "{}",
                    result.output
                );
                assert!(!db.try_exists().unwrap() && !wal.try_exists().unwrap());
                assert_eq!(peak, 0);
            } else {
                assert!(result.ok && db_end > 0, "{}", result.output);
                if name == "alpha" {
                    assert!(result.output.contains("achieved"), "{}", result.output);
                }
            }
        }
    }
}
