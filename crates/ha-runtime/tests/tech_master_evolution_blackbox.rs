//! Blackbox integration tests for TechMaster self-evolution:
//! 1. Strict role isolation (standalone & subagent TechMaster vs all other roles).
//! 2. Pre-promote test-first gate (missing tests / failing tests / passing tests + conflict lock).
//! 3. 30-minute dead-man's-switch auto-rollback (`verify_timeout_30m`) + boot history awareness.
//! 4. Confirm happy path + anti-test-deletion + proactive rollback + trace attribution.
//! 5. Daily 02:00 Asia/Shanghai retrospective trigger deduplication + markdown persistence.

use chrono::{Duration, TimeZone, Utc};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::{EvolutionStatus, TECH_MASTER_VERIFY_TIMEOUT_REASON};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::tech_master_evolution::TechMasterStageInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_isolated_runtime(label: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).expect("create extension tmp base");
    let dir = base.join(format!("ha-tm-evo-{label}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("create isolated data_root");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    (rt, dir)
}

fn cleanup_dir(dir: &PathBuf) {
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn tech_master_evolution_strict_isolation_and_tool_guard() {
    let (rt, dir) = make_isolated_runtime("isolation");
    let marker = "TM_ONLY_EVOLVED_MARKER_982341";
    let skill_slug = "tm-elf-probe";

    let staged = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "add isolated elf probe overlay and skill".into(),
            system_prompt_overlay: Some(format!("System tip: {marker}")),
            role_prompt_overlay: Some(format!("Role tip: {marker}")),
            skills: Some(BTreeMap::from([(
                skill_slug.into(),
                "---\nname: tm-elf-probe\ndescription: Isolated TechMaster ELF probe skill\n---\n# ELF\n".into(),
            )])),
            tests: Some(BTreeMap::from([(
                "check_marker.sh".into(),
                format!("#!/bin/sh\ngrep -q '{marker}' \"$HA_TM_EVO_ROLE_OVERLAY\"\n"),
            )])),
            allow_test_removal_reason: None,
        })
        .expect("stage succeeds");
    let ver = staged["version"].as_str().unwrap().to_string();

    let promoted = rt
        .promote_tech_master_evolution(&ver, Utc::now())
        .expect("promote succeeds");
    assert_eq!(promoted["state"]["status"], "verifying");
    assert!(promoted["verificationTaskId"].as_str().is_some());

    // Standalone TechMaster sees L0 base prompt followed by overlay + exclusive skill.
    let tm_proj = rt.debug_context_projection("proj:tech_master", None);
    let l0_idx = tm_proj
        .system_prompt
        .find("Crack Anything")
        .expect("immutable L0 base prompt present");
    let overlay_idx = tm_proj
        .system_prompt
        .find(marker)
        .expect("TechMaster overlay injected");
    assert!(
        overlay_idx > l0_idx,
        "overlay must be appended strictly AFTER immutable L0 base prompt"
    );
    assert!(tm_proj.system_prompt.contains(skill_slug));

    // SubagentRole::TechMaster also sees the evolved overlay & skill.
    let sub_tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "sub tech master probe".into(),
                directive: "inspect binary".into(),
                project_id: Some("proj".into()),
                subagent_role: Some(SubagentRole::TechMaster),
                initial_owner: Some("proj:implicit".into()),
                agent_key: Some("proj:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create subagent task");
    let sub_tm_proj = rt.debug_context_projection("proj:implicit", Some(&sub_tm_task));
    assert!(sub_tm_proj.system_prompt.contains(marker));
    assert!(sub_tm_proj.system_prompt.contains(skill_slug));

    // All non-TechMaster roles contain ZERO bytes of the overlay or evolved skill.
    for other in [
        "global:ceo",
        "proj:explicit",
        "proj:implicit",
        "global:memory",
        "global:patrol",
        "proj:auditor",
    ] {
        let proj = rt.debug_context_projection(other, None);
        assert!(
            !proj.system_prompt.contains(marker),
            "overlay leaked into `{other}`"
        );
        assert!(
            !proj.system_prompt.contains(skill_slug),
            "skill leaked into `{other}`"
        );
    }

    // Non-TechMaster caller attempting to invoke tool directly is rejected fail-closed.
    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "ceo task".into(),
                directive: "noop".into(),
                project_id: Some("global".into()),
                initial_owner: Some("global:ceo".into()),
                agent_key: Some("global:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create ceo task");
    let denied = rt
        .handle_kernel_tool(
            &ceo_task.snapshot.task_id,
            &ceo_task.snapshot,
            "global:ceo",
            &ToolCall {
                call_id: "c1".into(),
                name: "tech_master.evolution_inspect".into(),
                arguments: serde_json::from_value(json!({ "action": "status" })).unwrap(),
            },
            &[],
        )
        .await
        .expect("tool resolved");
    assert!(!denied.ok, "non-TechMaster tool call must fail closed");

    cleanup_dir(&dir);
}

#[tokio::test]
async fn tech_master_evolution_test_gate_30m_timeout_rollback_and_boot_briefing() {
    let (rt, dir) = make_isolated_runtime("timeout");
    let t0 = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();

    // 1. Missing tests -> promote rejected, state stays Base.
    let no_test = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "no tests".into(),
            role_prompt_overlay: Some("overlay without tests".into()),
            system_prompt_overlay: None,
            skills: None,
            tests: Some(BTreeMap::new()),
            allow_test_removal_reason: None,
        })
        .expect("stage succeeds");
    let v_no_test = no_test["version"].as_str().unwrap();
    assert!(rt.promote_tech_master_evolution(v_no_test, t0).is_err());
    assert_eq!(
        rt.load_tech_master_evolution_state().unwrap().status,
        EvolutionStatus::Base
    );

    // 2. Failing test -> promote rejected, state stays Base.
    let fail_test = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "failing test".into(),
            role_prompt_overlay: Some("overlay with failing test".into()),
            system_prompt_overlay: None,
            skills: None,
            tests: Some(BTreeMap::from([(
                "fail.sh".into(),
                "#!/bin/sh\necho boom >&2\nexit 1\n".into(),
            )])),
            allow_test_removal_reason: None,
        })
        .expect("stage succeeds");
    let v_fail = fail_test["version"].as_str().unwrap();
    assert!(rt.promote_tech_master_evolution(v_fail, t0).is_err());
    assert_eq!(
        rt.load_tech_master_evolution_state().unwrap().status,
        EvolutionStatus::Base
    );

    // 3. Passing test -> promote enters verifying for 30 minutes & locks concurrent promote.
    let pass_marker = "EVOLVED_TIMEOUT_TEST_MARKER";
    let ok_stage = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "add timeout marker".into(),
            role_prompt_overlay: Some(format!("Note: {pass_marker}")),
            system_prompt_overlay: None,
            skills: None,
            tests: Some(BTreeMap::from([(
                "ok.sh".into(),
                format!("#!/bin/sh\ngrep -q '{pass_marker}' \"$HA_TM_EVO_ROLE_OVERLAY\"\n"),
            )])),
            allow_test_removal_reason: None,
        })
        .expect("stage succeeds");
    let v_ok = ok_stage["version"].as_str().unwrap();
    let promo = rt.promote_tech_master_evolution(v_ok, t0).expect("promote ok");
    assert_eq!(promo["state"]["status"], "verifying");

    // Concurrent second promote is blocked by verifying lock.
    let second_stage = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "stacked change".into(),
            role_prompt_overlay: Some("stacked".into()),
            system_prompt_overlay: None,
            skills: None,
            tests: Some(BTreeMap::from([("ok.sh".into(), "#!/bin/sh\nexit 0\n".into())])),
            allow_test_removal_reason: None,
        })
        .expect("stage allowed");
    let v_second = second_stage["version"].as_str().unwrap();
    assert!(
        rt.promote_tech_master_evolution(v_second, t0 + Duration::minutes(5))
            .is_err(),
        "stacked promote during verifying window must be rejected"
    );

    // 4. Advance clock past 30 minutes without confirm -> auto-rollback with verify_timeout_30m.
    let after_30m = t0 + Duration::seconds(1801);
    let rb = rt
        .reconcile_tech_master_evolution_watchdog(after_30m)
        .expect("reconcile ok")
        .expect("timeout rollback entry emitted");
    assert_eq!(
        rb.rollback_trigger.as_deref(),
        Some(TECH_MASTER_VERIFY_TIMEOUT_REASON)
    );
    let st = rt.load_tech_master_evolution_state().unwrap();
    assert_eq!(st.active_version, "base");
    assert_eq!(st.status, EvolutionStatus::RolledBack);

    // 5. Boot briefing explicitly alerts TechMaster that the last upgrade rolled back on timeout.
    let (active_ver, briefing) = rt.build_tech_master_boot_briefing(after_30m).unwrap();
    assert_eq!(active_ver, "base");
    assert!(briefing.contains("ROLLBACK ALERT"));
    assert!(briefing.contains(TECH_MASTER_VERIFY_TIMEOUT_REASON));
    assert!(briefing.contains(v_ok));

    // Overlay is no longer loaded in TechMaster prompt after rollback.
    let tm_proj = rt.debug_context_projection("global:tech_master", None);
    assert!(!tm_proj.system_prompt.contains(pass_marker));

    cleanup_dir(&dir);
}

#[tokio::test]
async fn tech_master_evolution_confirm_anti_deletion_rollback_and_traces() {
    let (rt, dir) = make_isolated_runtime("confirm-trace");
    let t0 = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();

    let s1 = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "v1 upgrade".into(),
            role_prompt_overlay: Some("v1 checklist".into()),
            system_prompt_overlay: None,
            skills: None,
            tests: Some(BTreeMap::from([(
                "keep_me.sh".into(),
                "#!/bin/sh\ngrep -q 'v1\\|v2' \"$HA_TM_EVO_ROLE_OVERLAY\"\n".into(),
            )])),
            allow_test_removal_reason: None,
        })
        .unwrap();
    let v1 = s1["version"].as_str().unwrap();
    rt.promote_tech_master_evolution(v1, t0).unwrap();
    let confirmed = rt
        .confirm_tech_master_evolution(
            Some(v1),
            Some("smoke ok"),
            "checked live session output",
            t0 + Duration::minutes(3),
        )
        .unwrap();
    assert_eq!(confirmed["state"]["status"], "confirmed");
    assert_eq!(confirmed["state"]["lastKnownGood"], v1);

    // Dropping confirmed test without allowTestRemovalReason is rejected.
    let drop_attempt = rt.stage_tech_master_evolution(TechMasterStageInput {
        reason: "remove test sneakily".into(),
        role_prompt_overlay: Some("v2 checklist".into()),
        system_prompt_overlay: None,
        skills: None,
        tests: Some(BTreeMap::from([(
            "other.sh".into(),
            "#!/bin/sh\nexit 0\n".into(),
        )])),
        allow_test_removal_reason: None,
    });
    assert!(drop_attempt.is_err(), "dropping confirmed test must be rejected");

    // Trace attribution records evolutionVersion in journal.
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "attributed tm task".into(),
                directive: "check elf".into(),
                project_id: Some("global".into()),
                initial_owner: Some("global:tech_master".into()),
                agent_key: Some("global:tech_master".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    rt.record_task_evolution_version_if_missing(&task.snapshot.task_id, &[], v1)
        .unwrap();
    let traces: Value = rt.inspect_tech_master_evolution_traces(Some(v1), false, Some(24), 20);
    assert!(traces["count"].as_u64().unwrap() >= 1);
    assert_eq!(traces["traces"][0]["evolutionVersion"], v1);

    // Proactive rollback returns to base.
    let rb = rt
        .rollback_tech_master_evolution(None, "regression detected in traces", t0 + Duration::minutes(10))
        .unwrap();
    assert_eq!(rb["state"]["activeVersion"], "base");
    assert_eq!(rb["state"]["status"], "rolled_back");

    cleanup_dir(&dir);
}

#[tokio::test]
async fn tech_master_daily_0200_cst_retrospective_triggers_once_per_day() {
    let (rt, dir) = make_isolated_runtime("daily-retro");

    // 2026-12-19 17:59 UTC == 2026-12-20 01:59 Asia/Shanghai -> must skip.
    let before_0200 = Utc.with_ymd_and_hms(2026, 12, 19, 17, 59, 0).unwrap();
    assert!(rt
        .maybe_trigger_daily_tech_master_retrospective(before_0200)
        .unwrap()
        .is_none());

    // 2026-12-19 18:00 UTC == 2026-12-20 02:00 Asia/Shanghai -> must trigger!
    let at_0200 = Utc.with_ymd_and_hms(2026, 12, 19, 18, 0, 0).unwrap();
    let task_id = rt
        .maybe_trigger_daily_tech_master_retrospective(at_0200)
        .unwrap()
        .expect("02:00 CST must spawn retrospective task");
    let task = rt.get_task(&task_id).expect("retrospective task exists");
    assert_eq!(task.snapshot.agent_key.as_deref(), Some("global:tech_master"));

    // 2026-12-20 02:05 CST same day -> deduped, must NOT trigger again.
    let at_0205 = Utc.with_ymd_and_hms(2026, 12, 19, 18, 5, 0).unwrap();
    assert!(rt
        .maybe_trigger_daily_tech_master_retrospective(at_0205)
        .unwrap()
        .is_none());

    // Record retrospective markdown summary.
    let rec = rt
        .record_tech_master_retrospective(
            None,
            "All traces clean over last 24h.",
            Some("Zero timeout rollbacks."),
            Some("Kept base."),
            at_0205,
        )
        .unwrap();
    let md_path = PathBuf::from(rec["path"].as_str().unwrap());
    assert!(md_path.is_file());
    assert!(md_path.ends_with("retrospectives/2026-12-20.md"));
    let body = std::fs::read_to_string(&md_path).unwrap();
    assert!(body.contains("All traces clean over last 24h."));

    // Next day 2026-12-21 02:00 CST -> triggers again.
    let next_day_0200 = Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap();
    assert!(rt
        .maybe_trigger_daily_tech_master_retrospective(next_day_0200)
        .unwrap()
        .is_some());

    cleanup_dir(&dir);
}

#[tokio::test]
async fn tech_master_all_four_evolution_tools_execute_via_kernel_dispatch() {
    let (rt, dir) = make_isolated_runtime("dispatch-e2e");
    let tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "tm dispatch e2e".into(),
                directive: "exercise evolution tools".into(),
                project_id: Some("global".into()),
                initial_owner: Some("global:tech_master".into()),
                agent_key: Some("global:tech_master".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let call = |id: &str, name: &str, args: Value| {
        let rt = Arc::clone(&rt);
        let tid = tm_task.snapshot.task_id.clone();
        let snap = tm_task.snapshot.clone();
        let id = id.to_owned();
        let name = name.to_owned();
        async move {
            rt.handle_kernel_tool(
                &tid,
                &snap,
                "global:tech_master",
                &ToolCall {
                    call_id: id,
                    name,
                    arguments: serde_json::from_value(args).unwrap(),
                },
                &[],
            )
            .await
            .expect("tool resolved")
        }
    };

    // 1. stage
    let staged_res = call(
        "t1",
        "tech_master.evolution_stage",
        json!({
            "reason": "dispatch e2e stage",
            "rolePromptOverlay": "Prefer objdump -d for quick ELF disassembly.",
            "skills": {
                "objdump-quick": "---\nname: objdump-quick\ndescription: Quick ELF disassembly\n---\n# Objdump\n"
            },
            "tests": {
                "verify_objdump.sh": "#!/bin/sh\ngrep -q objdump \"$HA_TM_EVO_ROLE_OVERLAY\"\n"
            }
        }),
    )
    .await;
    assert!(staged_res.ok, "stage failed: {}", staged_res.output);
    let staged_json: Value = serde_json::from_str(&staged_res.output).unwrap();
    let ver = staged_json["version"].as_str().unwrap().to_string();

    // 2. promote
    let promo_res = call(
        "t2",
        "tech_master.evolution_transition",
        json!({ "action": "promote", "version": ver }),
    )
    .await;
    assert!(promo_res.ok, "promote failed: {}", promo_res.output);

    // 3. confirm
    let confirm_res = call(
        "t3",
        "tech_master.evolution_transition",
        json!({
            "action": "confirm",
            "version": ver,
            "summary": "dispatch e2e ok",
            "evidence": "verified overlay and skill active in debug-context"
        }),
    )
    .await;
    assert!(confirm_res.ok, "confirm failed: {}", confirm_res.output);

    // 4. inspect (status, history, diff, traces)
    for args in [
        json!({ "action": "status" }),
        json!({ "action": "history", "limit": 20 }),
        json!({ "action": "diff", "fromVersion": "base", "toVersion": ver }),
        json!({ "action": "traces", "sinceHours": 24, "limit": 20 }),
    ] {
        let r = call("t4", "tech_master.evolution_inspect", args).await;
        assert!(r.ok, "inspect failed: {}", r.output);
    }

    // 5. retrospective
    let retro_res = call(
        "t5",
        "tech_master.evolution_retrospective",
        json!({
            "summary": "Dispatch e2e retrospective ok",
            "findings": "No regressions observed",
            "actionsTaken": "Confirmed upgrade"
        }),
    )
    .await;
    assert!(retro_res.ok, "retrospective failed: {}", retro_res.output);

    // 6. inspect retrospectives
    let list_retro = call(
        "t6",
        "tech_master.evolution_inspect",
        json!({ "action": "retrospectives", "limit": 10 }),
    )
    .await;
    assert!(list_retro.ok, "list retrospectives failed: {}", list_retro.output);
    assert!(list_retro.output.contains("Dispatch e2e retrospective ok"));

    cleanup_dir(&dir);
}
