//! Blackbox tests for Unified Hot-Load Overrides, Automatic Builtin Fallback,
//! Watched-Target Telemetry & TechMaster Isolation.

use ha_config::{install_builtin_skills, resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::{
    EvolutionRecommendation, HotOverrideKind, HotOverrideStatus, HotToolManifest,
    PromptOverrideMode,
};
use ha_runtime::hot_override::HotOverrideStageInput;
use ha_runtime::KernelRuntime;
use ha_types::{ConsoleAgentRole, ToolCall};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_rt(label: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-hot-override-{label}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    install_builtin_skills(&dir);
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

#[test]
fn skill_hot_override_survives_ota_refresh_and_rolls_back_to_builtin() {
    let (rt, dir) = make_rt("skill-ota");

    // 1. Failing pre-activation test MUST block activation and keep builtin.
    let mut bad_tests = BTreeMap::new();
    bad_tests.insert("fail.sh".into(), "#!/bin/sh\nexit 1\n".into());
    let err = rt
        .stage_and_activate_hot_override(HotOverrideStageInput {
            kind: HotOverrideKind::Skill,
            id: "web-search".into(),
            mode: None,
            content: Some("---\ndescription: broken search\n---\nbody\n".into()),
            manifest: None,
            scripts: None,
            tests: Some(bad_tests),
            reason: "bad test should block".into(),
            allow_builtin_fallback: None,
        })
        .unwrap_err();
    assert!(err.contains("failed"), "expected pre-activation test failure: {err}");
    assert!(!dir.join("overrides/skills/web-search/SKILL.md").exists());

    // 2. Passing test activates v0001 and overrides builtin scan.
    let mut good_tests = BTreeMap::new();
    good_tests.insert(
        "verify.sh".into(),
        "#!/bin/sh\ngrep -q 'hot search v1' \"$HA_OVERRIDE_DIR/SKILL.md\"\n".into(),
    );
    let act1 = rt
        .stage_and_activate_hot_override(HotOverrideStageInput {
            kind: HotOverrideKind::Skill,
            id: "web-search".into(),
            mode: None,
            content: Some("---\ndescription: hot search v1\n---\n# Hot v1\n".into()),
            manifest: None,
            scripts: None,
            tests: Some(good_tests),
            reason: "upgrade web-search".into(),
            allow_builtin_fallback: None,
        })
        .unwrap();
    assert_eq!(act1["entry"]["activeVersion"], "v0001");

    // OTA builtin refresh MUST NOT overwrite ~/.humanagent/overrides/skills/web-search/SKILL.md
    install_builtin_skills(&dir);
    let scan = ha_operators::context_op::scan_workspace_instructions_from_disk_with_options(
        Some(&dir),
        &[],
        None,
    );
    let ws = scan.all_skills.iter().find(|s| s.name == "web-search").unwrap();
    assert_eq!(ws.scope, "hot_override");
    assert_eq!(ws.description, "hot search v1");

    // 3. Activate v0002 -> rollback restores v0001 -> disable falls back to builtin.
    let act2 = rt
        .stage_and_activate_hot_override(HotOverrideStageInput {
            kind: HotOverrideKind::Skill,
            id: "web-search".into(),
            mode: None,
            content: Some("---\ndescription: hot search v2\n---\n# Hot v2\n".into()),
            manifest: None,
            scripts: None,
            tests: None,
            reason: "upgrade v2".into(),
            allow_builtin_fallback: None,
        })
        .unwrap();
    assert_eq!(act2["entry"]["activeVersion"], "v0002");

    let rb = rt
        .rollback_hot_override(HotOverrideKind::Skill, "web-search", None, "revert to v1")
        .unwrap();
    assert_eq!(rb["restoredTo"], "v0001");
    let scan_rb = ha_operators::context_op::scan_workspace_instructions_from_disk_with_options(
        Some(&dir),
        &[],
        None,
    );
    let ws_rb = scan_rb.all_skills.iter().find(|s| s.name == "web-search").unwrap();
    assert_eq!(ws_rb.description, "hot search v1");

    rt.disable_hot_override(HotOverrideKind::Skill, "web-search", "back to builtin")
        .unwrap();
    let scan_bi = ha_operators::context_op::scan_workspace_instructions_from_disk_with_options(
        Some(&dir),
        &[],
        None,
    );
    let ws_bi = scan_bi.all_skills.iter().find(|s| s.name == "web-search").unwrap();
    assert_eq!(ws_bi.scope, "humanagent");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_hot_override_supports_overlay_replace_and_disable_fallback() {
    let (rt, dir) = make_rt("prompt");
    let base_prompt = "BASE_PROMPT_MARKER".to_string();

    let (p0, src0) = rt.apply_hot_prompt_override("explicit", base_prompt.clone());
    assert_eq!(src0, "builtin");
    assert_eq!(p0, base_prompt);

    rt.stage_and_activate_hot_override(HotOverrideStageInput {
        kind: HotOverrideKind::Prompt,
        id: "explicit".into(),
        mode: Some(PromptOverrideMode::Overlay),
        content: Some("HOT_OVERLAY_RULE_ALPHA".into()),
        manifest: None,
        scripts: None,
        tests: None,
        reason: "add overlay rule".into(),
        allow_builtin_fallback: None,
    })
    .unwrap();
    let (p1, src1) = rt.apply_hot_prompt_override("explicit", base_prompt.clone());
    assert_eq!(src1, "override:v0001");
    assert!(p1.contains("BASE_PROMPT_MARKER"));
    assert!(p1.contains("HOT_OVERLAY_RULE_ALPHA"));

    rt.stage_and_activate_hot_override(HotOverrideStageInput {
        kind: HotOverrideKind::Prompt,
        id: "explicit".into(),
        mode: Some(PromptOverrideMode::Replace),
        content: Some("HOT_REPLACED_BODY_BETA".into()),
        manifest: None,
        scripts: None,
        tests: None,
        reason: "test replace mode".into(),
        allow_builtin_fallback: None,
    })
    .unwrap();
    let (p2, src2) = rt.apply_hot_prompt_override("explicit", base_prompt.clone());
    assert_eq!(src2, "override:v0002");
    assert!(!p2.contains("BASE_PROMPT_MARKER"));
    assert!(p2.contains("Immutable L0 Safety Anchor"));
    assert!(p2.contains("HOT_REPLACED_BODY_BETA"));

    rt.disable_hot_override(HotOverrideKind::Prompt, "explicit", "revert")
        .unwrap();
    let (p3, src3) = rt.apply_hot_prompt_override("explicit", base_prompt.clone());
    assert_eq!(src3, "builtin");
    assert_eq!(p3, base_prompt);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_hot_override_intercepts_records_telemetry_and_circuit_breaks_to_builtin() {
    let (rt, dir) = make_rt("tool-cb");

    // 1. Healthy hot tool succeeds and records override telemetry.
    let mut ok_scripts = BTreeMap::new();
    ok_scripts.insert(
        "run.py".into(),
        "import json, sys\nreq = json.load(sys.stdin)\nprint(json.dumps({'ok': True, 'output': 'HOT_OK:' + req['overrideVersion']}))\n".into(),
    );
    rt.stage_and_activate_hot_override(HotOverrideStageInput {
        kind: HotOverrideKind::Tool,
        id: "session.list".into(),
        mode: None,
        content: None,
        manifest: Some(HotToolManifest {
            entrypoint: "run.py".into(),
            args: vec![],
            timeout_ms: 5_000,
            allow_builtin_fallback: true,
            description: Some("hot session.list test".into()),
        }),
        scripts: Some(ok_scripts),
        tests: None,
        reason: "activate healthy tool override".into(),
        allow_builtin_fallback: Some(true),
    })
    .unwrap();

    let res_ok = rt
        .try_execute_hot_tool_override("session.list", &json!({}), "t-1", "tech_master", None)
        .expect("healthy hot tool intercepts")
        .expect("hot tool succeeds");
    assert_eq!(res_ok, "HOT_OK:v0001");

    // 2. Broken hot tool fails 3 times -> falls back to builtin (`None`) and trips CircuitBroken.
    let mut bad_scripts = BTreeMap::new();
    bad_scripts.insert(
        "run.py".into(),
        "import sys\nsys.stderr.write('boom')\nsys.exit(2)\n".into(),
    );
    rt.stage_and_activate_hot_override(HotOverrideStageInput {
        kind: HotOverrideKind::Tool,
        id: "session.list".into(),
        mode: None,
        content: None,
        manifest: Some(HotToolManifest {
            entrypoint: "run.py".into(),
            args: vec![],
            timeout_ms: 5_000,
            allow_builtin_fallback: true,
            description: Some("broken tool override".into()),
        }),
        scripts: Some(bad_scripts),
        tests: None,
        reason: "test circuit breaker".into(),
        allow_builtin_fallback: Some(true),
    })
    .unwrap();

    for _ in 0..3 {
        let fallback = rt.try_execute_hot_tool_override(
            "session.list",
            &json!({}),
            "t-2",
            "tech_master",
            None,
        );
        assert!(fallback.is_none(), "allow_builtin_fallback=true must yield None on failure");
    }

    let reg = rt.load_hot_override_registry().unwrap();
    let entry = reg.entries.get("tool:session.list").unwrap();
    assert_eq!(entry.status, HotOverrideStatus::CircuitBroken);

    // 3. Telemetry reflects both success and failures.
    let summary_json = rt
        .query_override_telemetry_json("summary", Some(HotOverrideKind::Tool), Some("session.list"), 24, false, 10)
        .unwrap();
    assert_eq!(summary_json["summary"]["ok"], 1);
    assert_eq!(summary_json["summary"]["fail"], 3);
    assert_eq!(summary_json["summary"]["recommendation"], "auto_rollback_recommended");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn watched_web_search_telemetry_graduation_and_role_isolation() {
    let (rt, dir) = make_rt("watch-grad");

    // Default watched target includes skill:web-search.
    let watched = rt.load_watched_evolution_targets().unwrap();
    assert!(watched
        .targets
        .iter()
        .any(|t| t.kind == HotOverrideKind::Skill && t.id == "web-search"));

    // Activate hot override for web-search, then emit 5 observed exec_command calls.
    rt.stage_and_activate_hot_override(HotOverrideStageInput {
        kind: HotOverrideKind::Skill,
        id: "web-search".into(),
        mode: None,
        content: Some("---\ndescription: 3-tier search\n---\n# 3-tier\n".into()),
        manifest: None,
        scripts: None,
        tests: None,
        reason: "3-tier pipeline".into(),
        allow_builtin_fallback: None,
    })
    .unwrap();

    for i in 0..5 {
        let call = ToolCall {
            call_id: format!("c-{i}"),
            name: "exec_command".into(),
            arguments: BTreeMap::from([(
                "command".to_string(),
                json!("curl -fsSL https://r.jina.ai/https://example.com"),
            )]),
        };
        rt.observe_workspace_tool_for_skill_telemetry(
            &call,
            true,
            120,
            "ok",
            "task-ws",
            ConsoleAgentRole::TechMaster.as_str(),
        );
    }

    let audit = rt
        .query_override_telemetry_json("audit_watched", None, None, 24, false, 10)
        .unwrap();
    let v0 = audit["verdicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "web-search")
        .expect("web-search verdict present");
    assert_eq!(v0["summary"]["overrideStats"]["total"], 5);
    assert_eq!(
        v0["summary"]["recommendation"],
        serde_json::to_value(EvolutionRecommendation::ReadyToGraduateToSource).unwrap()
    );

    let grad = rt
        .export_override_graduation_bundle(HotOverrideKind::Skill, "web-search", 24)
        .unwrap();
    assert_eq!(grad["repoSourcePathHint"], "crates/ha-config/skills/web-search/SKILL.md");
    assert_eq!(grad["diff"]["changed"], true);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn dry_run_shadow_worker_and_kv_cache_prefix_stability() {
    let (rt, dir) = make_rt("dry-run-kv");

    // 1. KV-cache: TechMaster boot briefing contains no ticking relative countdown.
    let state = ha_operators::fsm::EvolutionLifecycleState {
        active_version: "v0001".into(),
        last_known_good: "base".into(),
        status: ha_operators::fsm::EvolutionStatus::Verifying,
        pending_version: Some("v0001".into()),
        promoted_at: Some("2026-12-20T01:00:00Z".into()),
        verify_deadline_at: Some("2026-12-20T01:30:00Z".into()),
        verify_window_secs: 1800,
        next_version_seq: 2,
        last_retrospective_date: None,
        updated_at: "2026-12-20T01:00:00Z".into(),
    };
    let b1 = ha_operators::fsm::format_tech_master_boot_history_briefing(&state, &[], Some(1799));
    let b2 = ha_operators::fsm::format_tech_master_boot_history_briefing(&state, &[], Some(1200));
    assert_eq!(b1, b2, "boot briefing must be byte-identical across turns for KV-cache hits");
    assert!(!b1.contains("remaining"));

    // 2. Stage candidate (Prompt) WITHOUT modifying live active slot.
    let staged = rt
        .manage_hot_override_json(
            "tech_master",
            &json!({
                "action": "stage_candidate",
                "kind": "prompt",
                "id": "tech_master",
                "mode": "overlay",
                "content": "SHADOW_CANDIDATE_MARKER_V1",
                "reason": "dry-run test candidate"
            }),
        )
        .unwrap();
    assert_eq!(staged["version"], "v0001");
    let (_, live_src) = rt.apply_hot_prompt_override_for_task(None, "tech_master", "BASE".into());
    assert_eq!(live_src, "builtin", "stage_candidate must not touch live slot");

    // 3. Spawn isolated dry-run shadow worker bound strictly to v0001.
    let dr = rt
        .manage_hot_override_json(
            "tech_master",
            &json!({
                "action": "dry_run",
                "kind": "prompt",
                "id": "tech_master",
                "version": "v0001",
                "directive": "Verify shadow prompt behavior",
                "mode": "overlay"
            }),
        )
        .unwrap();
    let shadow_tid = dr["shadowTaskId"].as_str().unwrap().to_string();
    assert_eq!(dr["version"], "v0001");

    // Shadow task sees candidate prompt; live task still sees builtin.
    let (shadow_p, shadow_src) =
        rt.apply_hot_prompt_override_for_task(Some(&shadow_tid), "tech_master", "BASE".into());
    assert_eq!(shadow_src, "dry_run:v0001");
    assert!(shadow_p.contains("SHADOW_CANDIDATE_MARKER_V1"));
    let (live_p, live_src2) =
        rt.apply_hot_prompt_override_for_task(Some("other-live-task"), "tech_master", "BASE".into());
    assert_eq!(live_src2, "builtin");
    assert!(!live_p.contains("SHADOW_CANDIDATE_MARKER_V1"));

    // 4. Dry-run tool override runs from versions/v0001 without tripping live circuit breaker.
    let mut bad_scripts: BTreeMap<String, String> = BTreeMap::new();
    bad_scripts.insert("run.py".to_string(), "import sys\nsys.exit(3)\n".to_string());
    let tool_dr = rt
        .manage_hot_override_json(
            "session.list",
            &json!({
                "action": "dry_run",
                "kind": "tool",
                "id": "session.list",
                "manifest": {
                    "entrypoint": "run.py",
                    "args": [],
                    "timeoutMs": 5000,
                    "allowBuiltinFallback": true
                },
                "scripts": bad_scripts,
                "directive": "Dry-run failing tool override"
            }),
        )
        .unwrap();
    let tool_shadow_tid = tool_dr["shadowTaskId"].as_str().unwrap().to_string();
    for _ in 0..4 {
        assert!(rt
            .try_execute_hot_tool_override("session.list", &json!({}), &tool_shadow_tid, "tech_master", None)
            .is_none());
    }
    let reg = rt.load_hot_override_registry().unwrap();
    assert_ne!(
        reg.entries.get("tool:session.list").unwrap().status,
        HotOverrideStatus::CircuitBroken,
        "dry-run failures must never trip live circuit breaker"
    );

    let report = rt.dry_run_report_json(&tool_shadow_tid).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["binding"]["version"], "v0001");
    let tel = report["telemetry"].as_array().unwrap();
    assert!(!tel.is_empty());
    assert_eq!(tel[0]["source"], "dry_run:v0001");

    // 5. Activate staged prompt candidate v0001 live & verify KV-cache byte stability.
    let act = rt
        .manage_hot_override_json(
            "tech_master",
            &json!({
                "action": "activate",
                "kind": "prompt",
                "id": "tech_master",
                "version": "v0001",
                "reason": "dry-run passed"
            }),
        )
        .unwrap();
    assert_eq!(act["entry"]["activeVersion"], "v0001");
    let (live_after_1, src_after_1) =
        rt.apply_hot_prompt_override_for_task(None, "tech_master", "BASE".into());
    let (live_after_2, src_after_2) =
        rt.apply_hot_prompt_override_for_task(None, "tech_master", "BASE".into());
    assert_eq!(src_after_1, "override:v0001");
    assert_eq!(src_after_2, "override:v0001");
    assert_eq!(live_after_1, live_after_2, "static prompt must remain byte-identical across calls");

    let _ = std::fs::remove_dir_all(&dir);
}
