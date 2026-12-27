//! Black-box integration tests for Dual-Runtime Immortal Guardian.
//!
//! Uses lightweight POSIX mock HTTP servers (python3) as Active/Candidate/Bedrock binaries
//! so every fault-injection path runs hermetically in seconds without spawning full daemons.

#[cfg(unix)]
mod unix_tests {
    use ha_server::guardian::audit::read_audit_events_tail;
    use ha_server::guardian::proxy::{build_guardian_router, GuardianAppState};
    use ha_server::guardian::seal_bedrock;
    use ha_server::guardian::supervisor::{GuardianConfig, GuardianState};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::sync::RwLock;

    fn pick_free_port() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        l.local_addr().expect("local addr").port()
    }

    fn temp_root(tag: &str) -> PathBuf {
        let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        let dir = base.join(format!("guardian-test-{tag}-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("create temp root");
        dir
    }

    fn write_mock_server_script(path: &Path, label: &str, require_good_config: bool) {
        let cfg_check = if require_good_config {
            r#"
cfg_arg = None
if "--config" in sys.argv:
    cfg_arg = sys.argv[sys.argv.index("--config") + 1]
else:
    data_root = sys.argv[sys.argv.index("--data-root") + 1]
    cfg_arg = os.path.join(data_root, "config.toml")
if cfg_arg and os.path.exists(cfg_arg):
    raw = open(cfg_arg, "r", encoding="utf-8").read()
    if "INVALID_TOML_BOOM" in raw:
        sys.stderr.write("fatal: broken config.toml\n")
        sys.stderr.flush()
        sys.exit(2)
"#
        } else {
            ""
        };
        let script = format!(
            r#"#!/usr/bin/env python3
import http.server, json, os, sys
{cfg_check}
port = int(sys.argv[sys.argv.index("--port") + 1])
label = "{label}"
using_bedrock_cfg = "--config" in sys.argv and "config.bedrock.toml" in sys.argv[sys.argv.index("--config") + 1]
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({{"ok": True, "label": label, "usingBedrockConfig": using_bedrock_cfg}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *args):
        pass
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#
        );
        fs::write(path, script).expect("write mock script");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod 755");
    }

    fn write_crash_script(path: &Path, stderr_msg: &str) {
        let script = format!("#!/bin/sh\necho '{stderr_msg}' >&2\nexit 1\n");
        fs::write(path, script).expect("write crash script");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod 755");
    }

    #[tokio::test]
    async fn guardian_canary_reject_probation_rollback_dispatch_and_bedrock_config_fallback() {
        let root = temp_root("e2e");
        let bin_dir = root.join("mock-bins");
        fs::create_dir_all(&bin_dir).expect("mkdir mock-bins");
        let bedrock_src = bin_dir.join("bedrock-mock");
        let v2_src = bin_dir.join("v2-mock");
        let crash_src = bin_dir.join("crash-mock");
        write_mock_server_script(&bedrock_src, "bedrock-v1", true);
        write_mock_server_script(&v2_src, "trial-v2", true);
        write_crash_script(&crash_src, "BOOM_INSTANT_CRASH");

        fs::write(root.join("config.toml"), "[serve]\nport = 10086\n").expect("write config.toml");
        let active_port = pick_free_port();
        let canary_port = pick_free_port();
        let public_port = pick_free_port();

        let sealed = seal_bedrock(
            &root,
            Some(&bedrock_src),
            false,
            None,
            active_port,
            Some("1.0.0"),
            true,
            None,
        )
        .expect("seal bedrock");
        assert!(Path::new(sealed["binaryPath"].as_str().unwrap()).exists());
        assert!(Path::new(sealed["configPath"].as_str().unwrap()).exists());

        // Set committed releases/current -> committed v1 copy
        let rel1_dir = root.join("releases").join("rel-v1");
        fs::create_dir_all(&rel1_dir).expect("mkdir rel-v1");
        let rel1_bin = rel1_dir.join("humanagent-rs");
        fs::copy(&bedrock_src, &rel1_bin).expect("copy rel1");
        fs::set_permissions(&rel1_bin, fs::Permissions::from_mode(0o755)).expect("chmod");
        std::os::unix::fs::symlink(&rel1_bin, root.join("releases").join("current"))
            .expect("symlink current");

        let cfg = GuardianConfig {
            host: "127.0.0.1".to_string(),
            port: public_port,
            active_port,
            canary_port,
            data_root: root.clone(),
            ultra_low_power: true,
            headless: true,
            probation_secs: 60,
            canary_ttl_secs: 60,
            health_timeout_secs: 5,
            active_rss_limit_mb: 256,
        };
        let state = Arc::new(RwLock::new(GuardianState::new(cfg)));
        state
            .write()
            .await
            .boot_active_with_fallback()
            .await
            .expect("boot active v1");

        let listener = TcpListener::bind(("127.0.0.1", public_port))
            .await
            .expect("bind guardian public port");
        let app = build_guardian_router(GuardianAppState {
            inner: Arc::clone(&state),
            proxy_client: reqwest::Client::new(),
        });
        let server_handle = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("guardian test server exited with error: {err}");
            }
        });
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{public_port}");

        // 1. Proxy health check reaches active v1
        let h1: serde_json::Value = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .expect("GET health")
            .json()
            .await
            .expect("json");
        assert_eq!(h1["label"], "bedrock-v1");
        assert_eq!(h1["guardian"]["inProbation"], false);

        // 2. Phase A rejects instant-crash binary without hurting Active
        let bad_resp = client
            .post(format!("{base}/api/guardian/canary"))
            .json(&serde_json::json!({
                "binaryPath": crash_src.display().to_string(),
                "version": "bad",
                "promote": true
            }))
            .send()
            .await
            .expect("POST canary bad");
        assert_eq!(bad_resp.status(), 502);
        let h_after_bad: serde_json::Value = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .expect("health after bad canary")
            .json()
            .await
            .expect("json");
        assert_eq!(h_after_bad["label"], "bedrock-v1");

        // 3. Versioned dispatch via X-HA-Runtime-Target routes to bedrock sandbox
        let disp: serde_json::Value = client
            .get(format!("{base}/api/health"))
            .header("X-HA-Runtime-Target", "bedrock")
            .send()
            .await
            .expect("dispatch bedrock")
            .json()
            .await
            .expect("json");
        assert_eq!(disp["label"], "bedrock-v1");
        assert_eq!(disp["guardian"]["routedReleaseId"], "bedrock-dispatch");

        // 4. Phase B Commit-Confirmed probation: NOT persisted to releases/current until commit!
        let promo: serde_json::Value = client
            .post(format!("{base}/api/guardian/canary"))
            .json(&serde_json::json!({
                "binaryPath": v2_src.display().to_string(),
                "version": "v2",
                "promote": true,
                "probationSecs": 120
            }))
            .send()
            .await
            .expect("POST canary v2")
            .json()
            .await
            .expect("json");
        assert_eq!(promo["ok"], true);
        assert_eq!(promo["phase"], "probation");
        assert_eq!(promo["persisted"], false);
        let link_during_prob = fs::read_link(root.join("releases").join("current")).expect("readlink");
        assert_eq!(link_during_prob, rel1_bin, "releases/current must stay unpersisted during probation");

        // Kill active v2 during probation -> tick_watchdog must auto-rollback to committed v1
        {
            let mut g = state.write().await;
            if let Some(ref mut ch) = g.active {
                ch.stop();
            }
            g.tick_watchdog().await;
        }
        let h_rolled: serde_json::Value = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .expect("health after probation rollback")
            .json()
            .await
            .expect("json");
        assert_eq!(h_rolled["label"], "bedrock-v1");
        assert_eq!(h_rolled["guardian"]["inProbation"], false);
        assert!(h_rolled["guardian"]["rollbackCount"].as_u64().unwrap_or(0) >= 1);

        // 5. Corrupt config.toml -> boot_active_with_fallback falls back to config.bedrock.toml!
        fs::write(root.join("config.toml"), "INVALID_TOML_BOOM").expect("break config.toml");
        {
            let mut g = state.write().await;
            g.boot_active_with_fallback()
                .await
                .expect("bedrock safe config fallback must succeed");
        }
        let h_safe: serde_json::Value = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .expect("health under safe config")
            .json()
            .await
            .expect("json");
        assert_eq!(h_safe["label"], "bedrock-v1");
        assert_eq!(h_safe["usingBedrockConfig"], true);

        // 6. Verify HTTP seal-bedrock gate (confirm=false rejected, confirm=true + safeBackupProvider persisted)
        let deny_seal = client
            .post(format!("{base}/api/guardian/seal-bedrock"))
            .json(&serde_json::json!({ "confirm": false }))
            .send()
            .await
            .expect("POST seal-bedrock deny");
        assert_eq!(deny_seal.status(), 400);

        let ok_seal = client
            .post(format!("{base}/api/guardian/seal-bedrock"))
            .json(&serde_json::json!({
                "confirm": true,
                "fromCurrent": true,
                "version": "1.0.1-safe",
                "safeBackupProvider": {
                    "providerId": "rcc-10000",
                    "baseUrl": "http://100.66.1.82:10000",
                    "protocol": "responses",
                    "model": "omlx/Qwen4-35B-A3B-oQ8e-mtp"
                }
            }))
            .send()
            .await
            .expect("POST seal-bedrock ok");
        assert_eq!(ok_seal.status(), 200);
        let bedrock_cfg_raw = fs::read_to_string(root.join("releases/bedrock/config.bedrock.toml"))
            .expect("read config.bedrock.toml");
        assert!(bedrock_cfg_raw.contains("[safe_backup_provider]"));
        assert!(bedrock_cfg_raw.contains("[providers.rcc-10000]"));
        assert!(bedrock_cfg_raw.contains("omlx/Qwen4-35B-A3B-oQ8e-mtp"));

        let g_status: serde_json::Value = client
            .get(format!("{base}/api/guardian/status"))
            .send()
            .await
            .expect("GET guardian status")
            .json()
            .await
            .expect("json");
        assert_eq!(
            g_status["safeBackupProvider"],
            "rcc-10000/omlx/Qwen4-35B-A3B-oQ8e-mtp"
        );
        assert_eq!(g_status["bedrockVersion"], "1.0.1-safe");

        // 7. Verify guardian-events.jsonl audit log captured rejection (with stderrTail!), probation, rollback, fallback, and seal
        let events = read_audit_events_tail(&root, 50);
        let names: Vec<&str> = events.iter().map(|e| e.event.as_str()).collect();
        assert!(names.contains(&"canary_rejected"), "missing canary_rejected in {names:?}");
        let crash_ev = events
            .iter()
            .find(|e| e.event == "canary_rejected")
            .expect("canary_rejected event");
        assert!(
            crash_ev
                .stderr_tail
                .as_deref()
                .is_some_and(|s| s.contains("BOOM_INSTANT_CRASH")),
            "expected BOOM_INSTANT_CRASH in stderr_tail, got {:?}",
            crash_ev.stderr_tail
        );
        assert!(names.contains(&"probation_started"), "missing probation_started in {names:?}");
        assert!(names.contains(&"probation_rollback"), "missing probation_rollback in {names:?}");
        assert!(names.contains(&"config_corrupt_bedrock_fallback"), "missing config_corrupt_bedrock_fallback in {names:?}");
        assert!(names.contains(&"boot_fallback_ok"), "missing boot_fallback_ok in {names:?}");
        assert!(names.contains(&"bedrock_sealed"), "missing bedrock_sealed in {names:?}");

        server_handle.abort();
        state.write().await.stop_candidate(true);
        if let Some(mut ch) = state.write().await.active.take() {
            ch.stop();
        }
        if let Err(err) = fs::remove_dir_all(&root) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("cleanup {} failed: {err}", root.display());
            }
        }
    }
}
