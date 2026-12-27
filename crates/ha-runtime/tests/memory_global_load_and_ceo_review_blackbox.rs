use ha_runtime::KernelRuntime;
use ha_types::{
    ConsoleAgentRole, MemoryAuditTriggerMode, MemoryTargetScope, TaskCategory, ToolCall,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_dir(prefix: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
        .join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_fake_runtime(dir: &PathBuf) -> Arc<KernelRuntime> {
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

#[test]
fn all_roles_receive_global_memory_project_memory_user_md_and_approved_preferences() {
    let dir = make_temp_dir("mem-global-roles");
    let mem_dir = dir.join("memory");
    let proj_dir = mem_dir.join("projects");
    fs::create_dir_all(&proj_dir).unwrap();

    fs::write(
        mem_dir.join("global-memory.md"),
        "<!-- mem:mem-g1 -->\n- [已审批] 全局自动登录铁律: 固定脚本齐备时直接自动执行。\n",
    )
    .unwrap();
    fs::write(
        mem_dir.join("user-preferences.md"),
        "<!-- mem:mem-u1 -->\n- [已审批] 用户核心纠偏偏好: 禁止拿人工登录当默认方案。\n",
    )
    .unwrap();
    fs::write(mem_dir.join("USER.md"), "# USER\nlocal-user-md-rule\n").unwrap();
    fs::write(
        mem_dir.join("proactive-preferences.md"),
        "# Proactive\nfrontstage-proactive-only\n",
    )
    .unwrap();
    fs::write(
        proj_dir.join("proj-demo.md"),
        "<!-- mem:mem-p1 -->\n- [已审批] 项目专属规则: proj-demo-specific-rule。\n",
    )
    .unwrap();

    let rt = make_fake_runtime(&dir);

    for role in [
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
    ] {
        let core = rt.build_scoped_core_memory_prompt(role, Some("proj-demo"));
        assert!(
            core.contains("全局自动登录铁律"),
            "role {role:?} must load global-memory.md even with project_id: {core}"
        );
        assert!(
            core.contains("proj-demo-specific-rule"),
            "role {role:?} must load project memory: {core}"
        );

        let persona = rt
            .build_explicit_persona_and_user_prompt(role)
            .expect("all roles must load USER.md + user-preferences.md");
        assert!(
            persona.contains("local-user-md-rule"),
            "role {role:?} must load USER.md: {persona}"
        );
        assert!(
            persona.contains("禁止拿人工登录当默认方案"),
            "role {role:?} must load user-preferences.md: {persona}"
        );
        if role == ConsoleAgentRole::Explicit {
            assert!(persona.contains("frontstage-proactive-only"));
        } else {
            assert!(
                !persona.contains("frontstage-proactive-only"),
                "non-frontstage role {role:?} must not load proactive-preferences.md"
            );
        }
    }

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn non_git_daily_audit_captures_user_corrections_and_updates_watermark() {
    let dir = make_temp_dir("mem-nongit-daily");
    let proj_dir = dir.join("non-git-proj");
    fs::create_dir_all(&proj_dir).unwrap();

    let rt = make_fake_runtime(&dir);
    let ws = rt.create_workspace_with_machine(
        "XingchiDemo",
        &proj_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    rt.pause_agent("global:memory").await;
    rt.pause_project(&proj_id).await;
    rt.set_memory_audit_trigger_mode(MemoryAuditTriggerMode::Daily);

    rt.append_chat_with_presentations(
        "user",
        "账号和密码都有固定脚本，不要再提示人工登录",
        Some(&explicit_key),
        None,
        &[],
        None,
        false,
    );

    let created = rt.run_daily_memory_audit();
    assert!(!created.is_empty(), "user correction messages must trigger daily audit for non-git project");

    let audit_task = rt
        .list_tasks(None)
        .into_iter()
        .find(|t| {
            t.snapshot.task_category == TaskCategory::MemoryAudit
                && t.snapshot.project_id.as_deref() == Some(proj_id.as_str())
        })
        .expect("daily audit task exists");
    assert!(
        audit_task.snapshot.directive.contains("不要再提示人工登录"),
        "daily audit directive must carry user correction signals: {}",
        audit_task.snapshot.directive
    );

    rt.record_completed_memory_audit_watermarks(&audit_task.snapshot);
    let wm_raw = fs::read_to_string(dir.join("memory").join("audit-watermarks.json"))
        .expect("non-git project must write audit-watermarks.json");
    assert!(
        wm_raw.contains(&proj_id) && wm_raw.contains("auditedAt"),
        "watermark must persist auditedAt for non-git project: {wm_raw}"
    );

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn ceo_delegated_review_auto_commits_and_user_can_remove_or_revise_stored_memory() {
    let dir = make_temp_dir("mem-ceo-auto-commit");
    let proj_dir = dir.join("proj-a");
    fs::create_dir_all(&proj_dir).unwrap();

    let rt = make_fake_runtime(&dir);
    let ws = rt.create_workspace_with_machine(
        "ProjA",
        &proj_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();

    let entry = rt.propose_memory_for_approval(
        MemoryTargetScope::ProjectMemory,
        Some(&proj_id),
        None,
        "固定脚本自动登录规则",
        "凭据齐备时必须直接执行自动登录脚本。",
    );
    let review = rt
        .request_memory_independent_review(&entry.id, true)
        .unwrap()
        .expect("review task created");
    let rev_tid = review["reviewerTaskId"].as_str().unwrap().to_string();
    let rev_snap = rt.get_task(&rev_tid).unwrap().snapshot;
    let holder = rev_snap.agent_key.clone().unwrap();

    let mut args = BTreeMap::new();
    args.insert("outcome".into(), Value::String("succeeded".into()));
    args.insert(
        "summary".into(),
        Value::String("VERDICT: APPROVE\n高价值长期规则，建议默认入库。".into()),
    );
    let res = rt
        .handle_kernel_tool(
            &rev_tid,
            &rev_snap,
            &holder,
            &ToolCall {
                call_id: "c-rev-approve".into(),
                name: "turn.end".into(),
                arguments: args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res.ok, "reviewer turn.end must succeed: {:?}", res);

    let proj_md = dir.join("memory").join("projects").join(format!("{proj_id}.md"));
    let written = fs::read_to_string(&proj_md).expect("CEO-approved memory must auto-commit to disk");
    assert!(
        written.contains(&format!("<!-- mem:{} -->", entry.id))
            && written.contains("固定脚本自动登录规则"),
        "project memory markdown must contain auto-committed entry: {written}"
    );

    // User post-hoc removal
    rt.settle_memory_via_chip(&entry.id, false, true)
        .expect("user can remove already-approved memory");
    let after_rm = fs::read_to_string(&proj_md).unwrap_or_default();
    assert!(
        !after_rm.contains(&entry.id),
        "removed entry must be stripped from disk: {after_rm}"
    );

    // User post-hoc revision on an already-approved memory entry
    let entry2 = rt.propose_memory_for_approval(
        MemoryTargetScope::GlobalMemory,
        None,
        None,
        "待修订全局规则",
        "初版内容",
    );
    rt.settle_memory_via_chip(&entry2.id, true, true).unwrap();
    let global_md = dir.join("memory").join("global-memory.md");
    assert!(fs::read_to_string(&global_md).unwrap().contains(&entry2.id));

    let revise_tid = rt
        .revise_pending_memory(&entry2.id, "精简表述并补充适用边界")
        .unwrap()
        .expect("user can revise already-approved memory");
    assert!(!revise_tid.is_empty());
    assert!(
        !fs::read_to_string(&global_md).unwrap_or_default().contains(&entry2.id),
        "old approved memory block must be stripped on revision"
    );

    drop(fs::remove_dir_all(&dir));
}
