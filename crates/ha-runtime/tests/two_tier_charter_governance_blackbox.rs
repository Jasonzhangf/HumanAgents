use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::charter_op::CHARTER_EXPLORE_COOLDOWN_MS;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_dir(label: &str) -> PathBuf {
    let dir = PathBuf::from(ha_types::test_tmp_root())
        .join(format!("ha-{label}-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).expect("create temp dir");
    fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed active_ceo node.json");
    dir
}

fn make_fake_runtime(data_root: &PathBuf) -> Arc<KernelRuntime> {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

#[tokio::test]
async fn two_tier_charter_silent_bootstrap_24h_nudge_dual_authority_and_ceo_ssot_sync() {
    let root = make_temp_dir("two-tier-charter");
    let proj_a_dir = root.join("proj-a-repo");
    let proj_b_dir = root.join("proj-b-repo");
    let proj_c_dir = root.join("proj-c-repo");
    fs::create_dir_all(proj_a_dir.join(".git/info")).expect("create proj_a .git/info");
    fs::create_dir_all(&proj_b_dir).expect("create proj_b_dir");
    fs::create_dir_all(&proj_c_dir).expect("create proj_c_dir");

    let rt = make_fake_runtime(&root);
    let ws_a = rt.create_workspace_with_machine("AlphaRepo", &proj_a_dir.display().to_string(), None, None);
    let ws_b = rt.create_workspace_with_machine("BetaRepo", &proj_b_dir.display().to_string(), None, None);
    let pid_a = ws_a.projects[0].id.clone();
    let pid_b = ws_b.projects[0].id.clone();
    let exp_a = ha_types::agent_key_for_project(&pid_a, ConsoleAgentRole::Explicit);

    // 1. Project A silent default template materialization + first 24h exploration nudge
    let t0 = 1_750_000_000_000i64;
    let exp_a_prompt = rt
        .build_charter_governance_prompt(ConsoleAgentRole::Explicit, Some(&pid_a), t0)
        .expect("Explicit prompt must render charter section");
    assert!(
        proj_a_dir.join(".agents/CHARTER.md").is_file(),
        ".agents/CHARTER.md must materialize silently on first load"
    );
    let exclude_before = fs::read_to_string(proj_a_dir.join(".git/info/exclude"))
        .expect("template_default charter must register in .git/info/exclude");
    assert!(
        exclude_before.contains("/.agents/CHARTER.md"),
        "template_default charter must stay git-excluded to keep worktree clean: {exclude_before}"
    );
    assert!(
        exp_a_prompt.contains("<charter-exploration-nudge"),
        "uncustomized template_default charter must emit <=1/24h nudge: {exp_a_prompt}"
    );

    // 2. CEO always receives L1-A Global Base Charter + all projects' L1-B Sovereign Cards
    let ceo_prompt = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Ceo, None);
    assert!(
        ceo_prompt.contains("L1 全局基础协作宪章")
            && ceo_prompt.contains(&pid_a)
            && ceo_prompt.contains(&pid_b),
        "CEO must always receive L1 base charter and all project L1 cards: {ceo_prompt}"
    );

    // 3. Stamping explore prompt via ask.user silences nudge for 24h, then re-enables after 24h
    let task_a = rt
        .create_task(
            TaskCreateInput {
                title: "Explore charter".into(),
                directive: "check rules".into(),
                project_id: Some(pid_a.clone()),
                agent_key: Some(exp_a.clone()),
                initial_owner: Some(exp_a.clone()),
                workspace_cwd: Some(proj_a_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task_a");

    let record_res = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &task_a.snapshot,
            &exp_a,
            &ToolCall {
                call_id: "c-stamp".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("recordExplorePrompt".into(), Value::Bool(true)),
                    ("reason".into(), Value::String("daily opt-in prompt shown".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("charter.update recordExplorePrompt");
    assert!(record_res.ok, "recordExplorePrompt must succeed: {record_res:?}");

    let (_, stamped_doc) = rt.ensure_or_load_project_charter(&pid_a).expect("load stamped");
    let stamped_ts = stamped_doc.card.last_explore_prompt_at_ms.expect("timestamp set");
    let within_24h = rt
        .build_charter_governance_prompt(ConsoleAgentRole::Explicit, Some(&pid_a), stamped_ts + 3_600_000)
        .expect("render within 24h");
    assert!(
        !within_24h.contains("<charter-exploration-nudge"),
        "nudge must stay silent within 24h cooldown: {within_24h}"
    );
    let after_24h = rt
        .build_charter_governance_prompt(
            ConsoleAgentRole::Explicit,
            Some(&pid_a),
            stamped_ts + CHARTER_EXPLORE_COOLDOWN_MS,
        )
        .expect("render after 24h");
    assert!(
        after_24h.contains("<charter-exploration-nudge"),
        "nudge may fire again once 24h elapses while still template_default: {after_24h}"
    );

    // 4. Dual-authority guard: Project A Explicit can customize own charter, but CANNOT mutate Project B,
    //    base charter, or weaken redlines without humanApproved=true.
    let cross_deny = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &task_a.snapshot,
            &exp_a,
            &ToolCall {
                call_id: "c-cross".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("projectId".into(), Value::String(pid_b.clone())),
                    ("summary".into(), Value::String("hijack".into())),
                    ("reason".into(), Value::String("cross write attempt".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("cross project tool call");
    assert!(!cross_deny.ok, "cross-project charter write must be denied: {cross_deny:?}");

    let weaken_deny = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &task_a.snapshot,
            &exp_a,
            &ToolCall {
                call_id: "c-weaken".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("mutationKind".into(), Value::String("weaken_redline".into())),
                    ("body".into(), Value::String("# Relaxed gates".into())),
                    ("reason".into(), Value::String("skip tests".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("weaken redline call");
    assert!(!weaken_deny.ok, "unapproved redline weakening must be denied: {weaken_deny:?}");

    let own_ok = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &task_a.snapshot,
            &exp_a,
            &ToolCall {
                call_id: "c-own".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("summary".into(), Value::String("Alpha core transport engine.".into())),
                    ("exports".into(), json!(["alpha-rpc/v1"])),
                    ("downstreams".into(), json!([pid_b.clone()])),
                    ("reason".into(), Value::String("co-created with user".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("own charter update");
    assert!(own_ok.ok, "own project charter customization must succeed: {own_ok:?}");

    // Subagent Worker is denied write authority
    let mut worker_snap = task_a.snapshot.clone();
    worker_snap.subagent_role = Some(SubagentRole::Worker);
    let worker_deny = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &worker_snap,
            &exp_a,
            &ToolCall {
                call_id: "c-worker".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("summary".into(), Value::String("worker edit".into())),
                    ("reason".into(), Value::String("worker attempt".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("worker charter attempt");
    assert!(!worker_deny.ok, "leaf worker must not update charter: {worker_deny:?}");

    // 5. CEO Habit-Driven Autonomy SSOT Sync: CEO updates Project B autonomy switches -> syncs ProjectNode
    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "CEO habit governance".into(),
                directive: "enable auto bug healing on Beta".into(),
                project_id: Some("global".into()),
                agent_key: Some("global:ceo".into()),
                initial_owner: Some("global:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create ceo_task");

    let ceo_upd = rt
        .handle_kernel_tool(
            &ceo_task.snapshot.task_id,
            &ceo_task.snapshot,
            "global:ceo",
            &ToolCall {
                call_id: "c-ceo-auto".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("projectId".into(), Value::String(pid_b.clone())),
                    ("autoDiscoverBugs".into(), Value::Bool(true)),
                    ("autoHealBugs".into(), Value::Bool(true)),
                    ("crossProjectSync".into(), Value::String("auto_ticket_and_regression".into())),
                    ("reason".into(), Value::String("user habit: proactive bug discovery and healing on BetaRepo".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("ceo charter update");
    assert!(ceo_upd.ok, "CEO must be able to update project autonomy profile: {ceo_upd:?}");

    let node_b = rt.find_registered_project_node(&pid_b).expect("node_b exists");
    assert!(
        node_b.auto_audit_enabled && node_b.auto_dispatch_bugs_enabled,
        "ProjectNode runtime flags must sync SSOT with Charter autonomy profile: {node_b:?}"
    );
    let ceo_after = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Ceo, None);
    assert!(
        ceo_after.contains("alpha-rpc/v1")
            && ceo_after.contains("autoDiscover=true | autoHeal=true | crossSync=auto_ticket_and_regression"),
        "CEO L1 directory must immediately reflect updated exports and autonomy switches: {ceo_after}"
    );

    // 6. Customized charter clears temporary .git/info/exclude entry so repo can commit CHARTER.md,
    //    and Implicit/Reviewer receives own-project L1-B card + cross-sync policy.
    let exclude_after = fs::read_to_string(proj_a_dir.join(".git/info/exclude")).unwrap_or_default();
    assert!(
        !exclude_after.contains("/.agents/CHARTER.md"),
        "customized charter must be un-excluded from .git/info/exclude: {exclude_after}"
    );
    let implicit_a_prompt = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Implicit, Some(&pid_a));
    assert!(
        implicit_a_prompt.contains("exports=[alpha-rpc/v1]")
            && implicit_a_prompt.contains(&format!("downstreams=[{pid_b}]"))
            && implicit_a_prompt.contains("<charter-cross-sync-policy"),
        "Implicit/Reviewer context must project own-project L1-B card and cross-sync directive: {implicit_a_prompt}"
    );

    // 7. Bidirectional SSOT: toggling automation from UI/runtime writes back to on-disk CHARTER.md
    rt.update_project_with_automation(
        &pid_b,
        ha_runtime::ProjectAutomationPatch {
            auto_audit_enabled: Some(false),
            auto_dispatch_bugs_enabled: Some(true),
            ..Default::default()
        },
    )
    .expect("UI automation update");
    let raw_b_md = fs::read_to_string(proj_b_dir.join(".agents/CHARTER.md")).expect("read B CHARTER.md");
    assert!(
        raw_b_md.contains("auto_discover_bugs: false") && raw_b_md.contains("auto_heal_bugs: true"),
        "UI/runtime automation toggle must write back to on-disk CHARTER.md: {raw_b_md}"
    );

    // 8. Non-blocking 24h explore stamping on normal task close + shared-session TechMaster auth + sandbox file guard
    let ws_c = rt.create_workspace_with_machine("Gamma 项目", &proj_c_dir.display().to_string(), None, None);
    let pid_c = ws_c.projects[0].id.clone();
    let exp_c = ha_types::agent_key_for_project(&pid_c, ConsoleAgentRole::Explicit);
    let task_c = rt
        .create_task(
            TaskCreateInput {
                title: "Quick status check".into(),
                directive: "answer question".into(),
                project_id: Some(pid_c.clone()),
                agent_key: Some(exp_c.clone()),
                initial_owner: Some(exp_c.clone()),
                workspace_cwd: Some(proj_c_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task_c");
    // Mid-turn progress user.reply without charter mention does NOT consume daily nudge
    let prog_reply = rt
        .handle_kernel_tool(
            &task_c.snapshot.task_id,
            &task_c.snapshot,
            &exp_c,
            &ToolCall {
                call_id: "c-prog".into(),
                name: "user.reply".into(),
                arguments: BTreeMap::from([
                    ("message".into(), Value::String("收到，正在检查配置。".into())),
                    ("needsUserCorrection".into(), Value::Bool(false)),
                ]),
            },
            &[],
        )
        .await
        .expect("progress reply");
    assert!(prog_reply.ok);
    let (_, c_mid_doc) = rt.ensure_or_load_project_charter(&pid_c).expect("load c mid");
    assert!(
        c_mid_doc.card.last_explore_prompt_at_ms.is_none(),
        "mid-turn progress ack must not prematurely consume daily charter nudge"
    );
    // Normal non-blocking task.close stamps 24h cooldown without needing blocking ask.user
    let close_c = rt
        .handle_kernel_tool(
            &task_c.snapshot.task_id,
            &task_c.snapshot,
            &exp_c,
            &ToolCall {
                call_id: "c-close".into(),
                name: "task.close".into(),
                arguments: BTreeMap::from([
                    ("outcome".into(), Value::String("succeeded".into())),
                    ("summary".into(), Value::String("已完成检查".into())),
                    ("userReply".into(), Value::String("配置正常。顺便问一句：需要一起定制本项目的开发规范吗？".into())),
                    ("needsUserCorrection".into(), Value::Bool(false)),
                ]),
            },
            &[],
        )
        .await
        .expect("close task_c");
    assert!(close_c.ok, "task.close must succeed: {close_c:?}");
    let (_, c_after_doc) = rt.ensure_or_load_project_charter(&pid_c).expect("load c after");
    assert!(
        c_after_doc.card.last_explore_prompt_at_ms.is_some(),
        "non-blocking task.close must stamp 24h charter explore cooldown"
    );

    // Top-level shared-session TechMaster mode can update own project charter, while SubagentRole::TechMaster cannot
    let mut tm_main_snap = task_a.snapshot.clone();
    tm_main_snap.subagent_role = None;
    tm_main_snap.interactive_mode = Some(ha_types::InteractiveMode::TechMaster);
    let tm_main_ok = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &tm_main_snap,
            &exp_a,
            &ToolCall {
                call_id: "c-tm-main".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("deliveryStop".into(), Value::String("auto_close_when_gates_green".into())),
                    ("reason".into(), Value::String("shared-session TechMaster redline update".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("tm main charter update");
    assert!(tm_main_ok.ok, "top-level shared-session TechMaster must be able to update own charter: {tm_main_ok:?}");

    let mut tm_sub_snap = task_a.snapshot.clone();
    tm_sub_snap.subagent_role = Some(SubagentRole::TechMaster);
    let tm_sub_deny = rt
        .handle_kernel_tool(
            &task_a.snapshot.task_id,
            &tm_sub_snap,
            &exp_a,
            &ToolCall {
                call_id: "c-tm-sub".into(),
                name: "charter.update".into(),
                arguments: BTreeMap::from([
                    ("summary".into(), Value::String("subagent override".into())),
                    ("reason".into(), Value::String("subagent attempt".into())),
                ]),
            },
            &[],
        )
        .await
        .expect("tm subagent charter update");
    assert!(!tm_sub_deny.ok, "spawned SubagentRole::TechMaster must be denied charter.update: {tm_sub_deny:?}");

    // Sandbox safety_guard blocks raw write_file/edit_file on .agents/CHARTER.md and charters/base_charter.md
    let safety_cfg = ha_types::SafetyGuardConfig::default();
    assert!(
        ha_operators::tool_ops::detect_dangerous_file_write_with_workspace(
            &proj_a_dir.join(".agents/CHARTER.md"),
            &proj_a_dir,
            &safety_cfg,
        )
        .is_some(),
        "raw file-write tools must be blocked from mutating .agents/CHARTER.md directly"
    );
    assert!(
        ha_operators::tool_ops::detect_dangerous_file_write(
            &root.join("charters/base_charter.md"),
            &safety_cfg,
        )
        .is_some(),
        "raw file-write tools must be blocked from mutating charters/base_charter.md directly"
    );

    if let Err(err) = fs::remove_dir_all(&root) {
        eprintln!("cleanup temp dir warning: {err}");
    }
}
