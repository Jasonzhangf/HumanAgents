//! P4-A public code.op acceptance: signed nn-code plus isolated negative probes.
//! Run on macOS after installing the pinned binary. A missing install is a failure,
//! not a skipped green test. Every request goes through code.op lowering and the
//! real tool dispatch entrypoint in an isolated, disposable repository.
//! Other platforms report Seatbelt proof as ignored/unavailable, never passed.

#[cfg(not(target_os = "macos"))]
#[test]
#[ignore = "unavailable: P4-A installed Seatbelt proof requires macOS; Linux/other platforms provide no Seatbelt acceptance evidence"]
fn installed_seatbelt_proof_unavailable() {
    panic!("P4-A installed Seatbelt proof is unavailable outside macOS");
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
    const PY_SOURCE: &str = "def gamma():\n    return 2\n";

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
            fs::create_dir_all(workspace.join("py")).unwrap();
            fs::write(workspace.join("py/mod.py"), PY_SOURCE).unwrap();
            fs::write(
                workspace.join("Cargo.toml"),
                "[package]\nname = \"p4a-fixture\"\nversion = \"0.1.0\"\n",
            )
            .unwrap();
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
            fixture.git(&["add", "-A"]);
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
            assert_eq!(
                call.name,
                format!(
                    "code.{}",
                    match action {
                        "diff_impact" => "diff-impact",
                        "locate_read" => "locate-read",
                        other => other,
                    }
                )
            );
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
            let plan = s5_tool_sandbox_plan().run(&plan_ctx, ToolSandboxRequest::default());
            if let Ok(AdmittedToolExecution::Execute {
                action:
                    AdmittedToolAction::ExecCodeIntel {
                        seatbelt_profile, ..
                    },
                ..
            }) = plan
            {
                let profile = seatbelt_profile.expect("real macOS dispatch must retain Seatbelt");
                assert!(profile.contains("(deny file-write*)"), "{profile}");
                assert!(profile.contains(".nn-node"), "{profile}");
            }
            run_tool_operator_with_cancel(&ctx, &call, None, None).await
        }

        async fn ok(&self, action: &str, args: Value) -> Value {
            let result = self.run(action, args).await;
            assert!(result.ok, "{action}: {}", result.output);
            let value: Value = serde_json::from_str(&result.output).unwrap();
            assert_eq!(value["backend"], "nn-code", "{value}");
            value
        }

        async fn refused(&self, action: &str, args: Value) -> ToolResult {
            let result = self.run(action, args).await;
            assert!(!result.ok, "{action} must be refused: {}", result.output);
            result
        }

        fn records(&self) -> Vec<Value> {
            fs::read_to_string(self.logs.join("code-intel.jsonl"))
                .unwrap()
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect()
        }

        fn outside_repo(&self) -> PathBuf {
            let outside = self.root.join("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(
                outside.join("leak.rs"),
                "pub const SECRET_ALPHA: u32 = 1;\n",
            )
            .unwrap();
            outside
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

    #[tokio::test]
    async fn files_slice_and_struct_execute_under_real_readonly_seatbelt() {
        let f = Fixture::new();
        let files = f.ok("files", json!({"scope":"src", "glob":"*.rs"})).await;
        assert_eq!(files["status"], "achieved", "{files}");
        assert_eq!(files["fileCount"], 1, "{files}");
        assert_eq!(files["files"][0]["path"], "src/lib.rs", "{files}");

        let slice = f.ok("slice", json!({"range":["src/lib.rs:1-3"]})).await;
        assert_eq!(slice["status"], "achieved", "{slice}");
        assert_eq!(slice["slices"][0]["file"], "src/lib.rs", "{slice}");
        assert_eq!(slice["slices"][0]["startLine"], 1, "{slice}");
        assert!(
            slice["slices"][0]["text"]
                .as_str()
                .unwrap()
                .contains("pub fn alpha"),
            "{slice}"
        );

        let structure = f
            .ok(
                "struct",
                json!({"file":"Cargo.toml", "path":"package.name"}),
            )
            .await;
        assert_eq!(structure["status"], "achieved", "{structure}");
        assert_eq!(structure["value"], "p4a-fixture", "{structure}");
        assert_eq!(structure["format"], "toml", "{structure}");
    }

    #[tokio::test]
    async fn extended_search_files_count_multiline_and_context_are_delivered() {
        let f = Fixture::new();
        let files_only = f
            .ok(
                "search",
                json!({"scope":"src", "pattern":"alpha", "filesOnly":true}),
            )
            .await;
        assert_eq!(files_only["status"], "achieved", "{files_only}");
        assert_eq!(files_only["files"], json!(["src/lib.rs"]), "{files_only}");
        assert_eq!(files_only["matchCount"], 1, "{files_only}");

        let count = f
            .ok(
                "search",
                json!({"scope":"src", "pattern":"alpha", "count":true}),
            )
            .await;
        assert_eq!(count["status"], "achieved", "{count}");
        assert_eq!(count["matchCount"], 1, "{count}");
        assert_eq!(count["matches"][0]["file"], "src/lib.rs", "{count}");

        let multiline = f
            .ok(
                "search",
                json!({
                    "scope":"src",
                    "pattern":"alpha\\(\\) -> u32 \\{\\n    41",
                    "regex":true,
                    "multiline":true
                }),
            )
            .await;
        assert_eq!(multiline["status"], "achieved", "{multiline}");
        assert_eq!(multiline["matchCount"], 1, "{multiline}");
        assert!(
            multiline["matches"][0]["snippet"]
                .as_str()
                .unwrap()
                .contains("41"),
            "{multiline}"
        );

        let context = f
            .ok(
                "search",
                json!({"scope":"src", "pattern":"beta", "contextLines":2}),
            )
            .await;
        assert_eq!(context["status"], "achieved", "{context}");
        let hit = &context["matches"][0];
        assert_eq!(hit["file"], "src/lib.rs", "{context}");
        assert!(hit["contextLines"].is_array(), "{context}");
        assert!(
            hit["contextLines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| line.as_str().unwrap().contains("alpha")),
            "{context}"
        );
    }

    #[tokio::test]
    async fn default_compact_not_found_keeps_bug0199_execution_trace() {
        let f = Fixture::new();
        let v = f
            .ok(
                "search",
                json!({"scope":"src/lib.rs", "pattern":"P4A_ABSENT_PATTERN"}),
            )
            .await;
        assert_eq!(v["status"], "not_found", "{v}");
        assert_eq!(v["rc"], 1, "{v}");
        assert_eq!(v["matchCount"], 0, "{v}");
        assert!(v["executionTrace"].is_object(), "{v}");
        assert!(v["provenanceCommand"].is_string(), "{v}");
        assert!(v["diagnosticHint"].is_string(), "{v}");
        f.equal_native_fields(&v, &["status", "executionTrace", "diagnosticHint"], None);
    }

    #[tokio::test]
    async fn compact_with_trace_preserves_provenance_and_full_mode_is_forwarded() {
        let f = Fixture::new();
        let traced = f
            .ok(
                "search",
                json!({"scope":"src", "pattern":"alpha", "withTrace":true}),
            )
            .await;
        assert_eq!(traced["status"], "achieved", "{traced}");
        assert!(traced["executionTrace"].is_object(), "{traced}");
        assert!(traced["provenanceCommand"].is_string(), "{traced}");
        assert!(
            traced["provenanceCommand"]
                .as_str()
                .unwrap()
                .ends_with(&format!(
                    "trace --run-id {}",
                    traced["runId"].as_str().unwrap()
                )),
            "{traced}"
        );
        f.equal_native_fields(&traced, &["executionTrace", "status"], None);

        // `compact=false` selects `--full`, which the native CLI records and returns.
        let full = f
            .ok(
                "search",
                json!({"scope":"src", "pattern":"alpha", "compact":false}),
            )
            .await;
        assert_eq!(full["status"], "achieved", "{full}");
        assert!(full["executionTrace"].is_object(), "{full}");
        f.equal_native_fields(&full, &["executionTrace", "status"], None);
        let record = f.records().pop().unwrap();
        assert!(
            record["args"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "--full"),
            "{record}"
        );
        let compact_record = f
            .records()
            .into_iter()
            .find(|r| {
                r["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|a| a == "--compact")
            })
            .expect("default compact flag recorded");
        assert!(
            compact_record["args"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "--with-trace"),
            "{compact_record}"
        );
    }

    #[tokio::test]
    async fn batch_writes_native_stdin_and_returns_ordered_successes_then_safe_refusal() {
        let f = Fixture::new();
        let v = f
            .ok(
                "batch",
                json!({"requests":[
                    {"id":"s1","cmd":"search","args":{"pattern":"alpha","scope":"src"}},
                    {"id":"sl","cmd":"slice","args":{"range":["src/lib.rs:1-2"]}},
                    {"id":"g1","cmd":"git","args":{"subcmd":"commit"}}
                ]}),
            )
            .await;
        assert_eq!(
            v["status"], "not_found",
            "partial batch must not report success: {v}"
        );
        assert_eq!(v["count"], 3, "{v}");
        assert_eq!(v["okCount"], 2, "{v}");
        assert_eq!(v["failedCount"], 1, "{v}");
        let results = v["results"].as_array().unwrap();
        assert_eq!(results.len(), 3, "{v}");
        assert_eq!(results[0]["id"], "s1", "{v}");
        assert_eq!(results[0]["ok"], true, "{v}");
        assert_eq!(results[0]["result"]["status"], "achieved", "{v}");
        assert_eq!(results[1]["id"], "sl", "{v}");
        assert_eq!(results[1]["ok"], true, "{v}");
        assert_eq!(results[2]["id"], "g1", "{v}");
        assert_eq!(results[2]["ok"], false, "{v}");
        assert_eq!(results[2]["errorCode"], "GIT_REQUEST_INVALID", "{v}");
        assert_eq!(results[2]["result"]["status"], "rejected", "{v}");
        let record = f.records().pop().unwrap();
        assert!(
            record["args"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "--stdin"),
            "{record}"
        );
    }

    #[tokio::test]
    async fn batch_stops_before_slice_if_refusal_precedes_it() {
        let f = Fixture::new();
        let v = f
            .ok(
                "batch",
                json!({"requests":[
                    {"id":"g1","cmd":"git","args":{"subcmd":"commit"}},
                    {"id":"sl","cmd":"slice","args":{"range":["src/lib.rs:1-2"]}},
                    {"id":"s1","cmd":"search","args":{"pattern":"alpha","scope":"src"}}
                ]}),
            )
            .await;
        assert_eq!(
            v["status"], "not_found",
            "refused batch must not report success: {v}"
        );
        assert_eq!(v["okCount"], 0, "{v}");
        assert_eq!(v["failedCount"], 1, "{v}");
        let results = v["results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{v}");
        assert_eq!(results[0]["id"], "g1", "{v}");
        assert_eq!(results[0]["ok"], false, "{v}");
        assert_eq!(results[0]["errorCode"], "GIT_REQUEST_INVALID", "{v}");
        // The later slice and search never ran: no payload was returned for them.
        let record = f.records().pop().unwrap();
        assert!(
            record["args"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "--stdin"),
            "{record}"
        );
    }

    #[tokio::test]
    async fn git_readonly_subcommands_and_diff_impact_preserve_repository() {
        let f = Fixture::new();
        for (subcmd, args) in [
            ("status", json!({"subcmd":"status"})),
            (
                "log",
                json!({"subcmd":"log", "rev":"HEAD", "path":"src/lib.rs"}),
            ),
            (
                "show",
                json!({"subcmd":"show", "rev":"HEAD", "path":"src/lib.rs"}),
            ),
            (
                "diff",
                json!({"subcmd":"diff", "rev":"HEAD", "path":"src/lib.rs"}),
            ),
            (
                "blame",
                json!({"subcmd":"blame", "rev":"HEAD", "path":"src/lib.rs"}),
            ),
        ] {
            let v = f.ok("git", args).await;
            assert_eq!(v["status"], "achieved", "{subcmd}: {v}");
            assert_eq!(v["subcmd"], subcmd, "{subcmd}: {v}");
            assert!(v["executionTrace"].is_object(), "{subcmd}: {v}");
        }
        let head = f.git(&["rev-parse", "HEAD"]);
        let impact = f.ok("diff_impact", json!({"rev":"HEAD"})).await;
        assert_eq!(impact["status"], "achieved", "{impact}");
        assert!(
            impact["schema"].as_str().unwrap().contains("nn-code"),
            "{impact}"
        );
        f.equal_native_fields(&impact, &["status", "schema"], None);
        assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
        assert!(f.git(&["status", "--porcelain"]).is_empty());
    }

    #[tokio::test]
    async fn locate_read_preserves_native_slices_and_budgets() {
        let f = Fixture::new();
        let v = f.ok("locate_read", json!({"pattern":"alpha"})).await;
        assert_eq!(v["status"], "achieved", "{v}");
        assert!(!v["slices"].as_array().unwrap().is_empty(), "{v}");
        assert!(v["totalLinesReturned"].as_u64().unwrap() > 0, "{v}");
        assert_eq!(v["truncated"], false, "{v}");

        let budgeted = f
            .ok("locate_read", json!({"pattern":"alpha", "maxTotalLines":2}))
            .await;
        assert_eq!(budgeted["truncated"], true, "{budgeted}");
        assert!(
            budgeted["totalLinesReturned"].as_u64().unwrap() <= 2,
            "{budgeted}"
        );
        assert_eq!(budgeted["status"], "incomplete", "{budgeted}");
    }

    #[tokio::test]
    async fn traversal_symlink_and_batch_repo_overrides_are_refused_without_payload() {
        let f = Fixture::new();
        let outside = f.outside_repo();
        std::os::unix::fs::symlink(&outside, f.workspace.join("link-out")).unwrap();

        let traversal = f
            .refused(
                "search",
                json!({"scope":"../outside", "pattern":"SECRET_ALPHA"}),
            )
            .await;
        assert!(
            traversal.output.contains("boundary") || traversal.output.contains("escape"),
            "{traversal:?}"
        );
        assert!(!traversal.output.contains("SECRET_ALPHA"), "{traversal:?}");

        let symlink = f
            .refused(
                "search",
                json!({"scope":"link-out", "pattern":"SECRET_ALPHA"}),
            )
            .await;
        assert!(
            symlink.output.contains("SYMLINK") || symlink.output.contains("boundary"),
            "{symlink:?}"
        );
        assert!(!symlink.output.contains("SECRET_ALPHA"), "{symlink:?}");

        let override_repo = f
            .refused(
                "batch",
                json!({"requests":[
                    {"id":"x","cmd":"search","args":{
                        "repo": outside.display().to_string(),
                        "pattern":"SECRET_ALPHA"
                    }}
                ]}),
            )
            .await;
        assert!(
            override_repo.output.contains("boundary")
                || override_repo.output.contains("may not override"),
            "{override_repo:?}"
        );
        assert!(
            !override_repo.output.contains("SECRET_ALPHA"),
            "{override_repo:?}"
        );
    }

    #[tokio::test]
    async fn trace_last_and_owned_run_id_are_workspace_and_humanagent_scoped() {
        use std::os::unix::fs::PermissionsExt;
        if let Some(root) = std::env::var_os("P4A_TRACE_PROBE_ROOT") {
            let root = PathBuf::from(root);
            let f = std::mem::ManuallyDrop::new(Fixture {
                workspace: root.join("workspace"),
                logs: root.join("logs"),
                root,
                sandbox: SandboxConfig {
                    mode: SandboxMode::ReadOnly,
                    ..Default::default()
                },
            });
            let seed = f
                .ok(
                    "search",
                    json!({"scope":"src", "pattern":"alpha", "withTrace":true}),
                )
                .await;
            let id = seed["runId"].as_str().unwrap();
            let result = f.refused("trace", json!({"runId":id})).await;
            assert_trace_error(&result, "P4A_PRIVATE_TRACE_BODY");
            // A preflight failure must not masquerade as response validation.
            assert!(
                f.records().iter().any(|record| record["subcmd"] == "trace"),
                "trace reply was not exercised"
            );
            return;
        }
        let f = Fixture::new();
        let foreign = Fixture::new();
        let foreign_run = foreign
            .ok(
                "search",
                json!({"scope":"src", "pattern":"beta", "withTrace":true}),
            )
            .await;
        let foreign_id = foreign_run["runId"].as_str().unwrap();
        let absent = f.refused("trace", json!({"last":true})).await;
        assert_trace_error(&absent, "\"pattern\":\"beta\"");
        // Scoped last can reach the native CLI; an unowned explicit ID must not.
        let before = f.records();
        let absent = f.refused("trace", json!({"runId":foreign_id})).await;
        assert_trace_error(&absent, "\"pattern\":\"beta\"");
        assert!(absent.output.contains("ownership not proven"), "{absent:?}");
        assert_eq!(f.records(), before, "unowned ID reached native trace");

        // First produce an owned run through public dispatch; do not seed an ownership DB.
        let search = f
            .ok(
                "search",
                json!({"scope":"src", "pattern":"alpha", "withTrace":true}),
            )
            .await;
        let id = search["runId"].as_str().unwrap();
        let native = f.native(
            &[
                "trace".into(),
                "--last".into(),
                "--repo".into(),
                f.workspace.display().to_string(),
                "--caller".into(),
                "humanagent".into(),
                "--compact".into(),
            ],
            None,
        );
        assert_eq!(native["runId"], id, "{native}");
        assert_eq!(native["telemetry"]["callerApp"], "humanagent", "{native}");
        for selector in [json!({"last":true}), json!({"runId":id})] {
            let result = f.run("trace", selector).await;
            assert!(result.ok, "trace: {}", result.output);
            let replay: Value = serde_json::from_str(&result.output).unwrap();
            assert_eq!(replay["telemetry"]["callerApp"], "humanagent");
            for key in [
                "runId",
                "status",
                "pattern",
                "executionTrace",
                "provenanceCommand",
                "matches",
            ] {
                assert!(
                    native.get(key).is_some(),
                    "native trace missing {key}: {native}"
                );
                assert_eq!(replay[key], native[key], "trace field {key}");
            }
        }

        // Deliberately return an otherwise successful native-shaped reply with one
        // mismatched ownership field. Keep the signed CLI for the seed and version check.
        for (repo, caller) in [
            (f.root.join("foreign-repo"), "humanagent"),
            (f.workspace.clone(), "foreign-caller"),
        ] {
            let wrapper = f.root.join("trace-forwarder");
            let bin = ha_operators::code_intel::nncode::resolve_binary().unwrap();
            let fields = json!({"status":"achieved", "repo":repo, "telemetry":{"callerApp":caller},
                "executionTrace":{"probe":"P4A_PRIVATE_TRACE_BODY"}});
            let fields = fields
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| format!("{}:{}", json!(key), value))
                .collect::<Vec<_>>()
                .join(",");
            fs::write(
                &wrapper,
                format!(
                    r#"#!/bin/sh
if [ "$1" = trace ]; then
    printf '{{"runId":"%s",%s}}\n' "$3" '{fields}'
    exit 0
fi
exec '{}' "$@"
"#,
                    bin.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "macos::trace_last_and_owned_run_id_are_workspace_and_humanagent_scoped",
                    "--nocapture",
                ])
                .env("NN_CODE_BIN", &wrapper)
                .env("P4A_FORWARDER", &wrapper)
                .env("P4A_TRACE_PROBE_ROOT", &f.root)
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "trace mismatch probe failed: {child:?}"
            );
        }
    }

    fn assert_trace_error(result: &ToolResult, sensitive: &str) {
        let diagnostic = result.output.to_ascii_lowercase();
        assert!(
            !result.ok
                && diagnostic.contains("trace")
                && (diagnostic.contains("ownership")
                    || diagnostic.contains("not found")
                    || diagnostic.contains("mismatch")),
            "{}",
            result.output
        );
        assert!(
            !result.output.contains(sensitive) && !result.output.contains("\"executionTrace\""),
            "trace payload escaped: {}",
            result.output
        );
    }

    #[tokio::test]
    async fn git_external_driver_cannot_execute_or_write_and_mutation_is_refused() {
        let f = Fixture::new();
        let marker = f.root.join("EXTERNAL_DRIVER_RAN");
        f.git(&[
            "config",
            "diff.external",
            &format!("sh -c 'touch {}; exit 0'", marker.display()),
        ]);
        fs::write(
            f.workspace.join("src/lib.rs"),
            format!("{SOURCE}\n// dirty fixture\n"),
        )
        .unwrap();
        let v = f.ok("git", json!({"subcmd":"diff", "rev":"HEAD"})).await;
        assert!(!v["hunks"].as_array().unwrap().is_empty(), "{v}");
        assert_eq!(v["status"], "achieved", "{v}");
        assert!(!marker.exists(), "external diff driver must not execute");
        let refused = f.refused("git", json!({"subcmd":"commit"})).await;
        assert!(
            refused.output.contains("invalid git subcmd") || refused.output.contains("read-only"),
            "{refused:?}"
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

    #[tokio::test]
    async fn fixture_only_rejected_and_error_precede_multilanguage_success() {
        let f = Fixture::new();
        let multi = f.ok("query", json!({"symbol":"beta"})).await;
        assert_eq!(multi["status"], "achieved", "{multi}");
        assert!(multi["totalVerified"].as_u64().unwrap() > 0, "{multi}");
        let langs = multi["resultsByLanguage"].as_array().unwrap();
        assert!(langs.len() >= 2, "{multi}");
        assert!(
            langs
                .iter()
                .any(|e| e["language"] == "rust" && e["status"] == "achieved"),
            "{multi}"
        );
        assert!(langs.iter().any(|e| e["language"] == "python"), "{multi}");

        let rejected = f
            .refused("query", json!({"symbol":"beta", "language":"klingon"}))
            .await;
        assert!(
            rejected.output.contains("rejected")
                && rejected.output.contains("UNSUPPORTED_LANGUAGE"),
            "{rejected:?}"
        );
        assert!(
            !rejected.output.contains("resultsByLanguage"),
            "{rejected:?}"
        );

        let error = f
            .refused("slice", json!({"range":["src/does-not-exist.rs:1-2"]}))
            .await;
        assert!(
            error.output.contains("rejected arguments") && error.output.contains("PATH_REJECTED"),
            "{error:?}"
        );
        assert!(!error.output.contains("achieved"), "{error:?}");
    }
}
