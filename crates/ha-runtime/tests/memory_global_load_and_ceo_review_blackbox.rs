use ha_runtime::ChatPresentationsAppendInput;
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
    let dir = PathBuf::from(ha_types::test_tmp_root())
        .join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_fake_runtime(dir: &PathBuf) -> Arc<KernelRuntime> {
    let node_cfg = dir.join("node.json");
    if !node_cfg.exists() {
        fs::write(
            &node_cfg,
            r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
        )
        .unwrap();
    }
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
        "<!-- mem:mem-g1 -->\n- [已审批] 全局自动登录铁律: BODY_MUST_NOT_BE_DUMPED_GLOBAL。\n",
    )
    .unwrap();
    fs::write(
        mem_dir.join("user-preferences.md"),
        "<!-- mem:mem-u1 -->\n- [已审批] 用户核心纠偏偏好: BODY_MUST_NOT_BE_DUMPED_PREF。\n",
    )
    .unwrap();
    fs::write(mem_dir.join("USER.md"), "# USER\nlocal-user-md-rule\n").unwrap();
    fs::write(mem_dir.join("memory.md"), "# MEMORY\nlocal-core-memory-rule\n").unwrap();
    fs::write(
        mem_dir.join("proactive-preferences.md"),
        "# Proactive\nfrontstage-proactive-only\n",
    )
    .unwrap();
    fs::write(
        proj_dir.join("proj-demo.md"),
        "<!-- mem:mem-p1 -->\n- [已审批] 项目专属规则: BODY_MUST_NOT_BE_DUMPED_PROJ。\n",
    )
    .unwrap();

    let rt = make_fake_runtime(&dir);

    for role in [
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
    ] {
        let core = rt.build_scoped_core_memory_prompt(role, Some("proj-demo"));
        assert!(
            core.contains("local-core-memory-rule") && core.contains("memory.md"),
            "role {role:?} must always load slim core memory.md with path: {core}"
        );
        assert!(
            core.contains("全局自动登录铁律") && core.contains("global-memory.md") && core.contains("- L"),
            "role {role:?} must load global-memory.md index even with project_id: {core}"
        );
        assert!(
            core.contains("项目专属规则") && core.contains("proj-demo.md") && core.contains("read_file"),
            "role {role:?} must load project memory index: {core}"
        );
        assert!(
            !core.contains("BODY_MUST_NOT_BE_DUMPED_GLOBAL"),
            "global-memory.md body prose must not be dumped: {core}"
        );
        assert!(
            !core.contains("BODY_MUST_NOT_BE_DUMPED_PROJ"),
            "project memory body prose must not be dumped: {core}"
        );

        let persona = rt
            .build_explicit_persona_and_user_prompt(role)
            .expect("all roles must load USER.md + user-preferences.md index");
        assert!(
            persona.contains("local-user-md-rule") && persona.contains("USER.md"),
            "role {role:?} must load USER.md with path: {persona}"
        );
        assert!(
            persona.contains("用户核心纠偏偏好") && persona.contains("user-preferences.md") && persona.contains("read_file"),
            "role {role:?} must load user-preferences.md index: {persona}"
        );
        assert!(
            !persona.contains("BODY_MUST_NOT_BE_DUMPED_PREF"),
            "user-preferences.md body prose must not be dumped: {persona}"
        );
        if matches!(role, ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo) {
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
async fn auto_creates_fixed_core_memory_and_user_md_and_supports_habits_target_memory() {
    let dir = make_temp_dir("mem-autocreate-core");
    let mem_dir = dir.join("memory");
    let rt = make_fake_runtime(&dir);

    let memory_md = mem_dir.join("memory.md");
    let user_md = mem_dir.join("USER.md");
    // Startup layout path (called when skip_recovery=false during daemon boot).
    rt.ensure_storage_layout_dirs();
    assert!(
        memory_md.exists(),
        "memory.md must be auto-created at fixed path {}",
        memory_md.display()
    );
    assert!(
        user_md.exists(),
        "USER.md must be auto-created at fixed path {}",
        user_md.display()
    );

    // Lazy creation path on load when either file is deleted.
    fs::remove_file(&memory_md).unwrap();
    fs::remove_file(&user_md).unwrap();
    let core_prompt = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Explicit, None);
    assert!(memory_md.exists(), "memory.md must be lazily recreated on load");
    assert!(
        core_prompt.contains(&memory_md.display().to_string()),
        "core memory prompt must expose fixed memory.md path: {core_prompt}"
    );
    let persona_prompt = rt
        .build_explicit_persona_and_user_prompt(ConsoleAgentRole::Explicit)
        .expect("persona prompt exists");
    assert!(user_md.exists(), "USER.md must be lazily recreated on load");
    assert!(
        persona_prompt.contains(&user_md.display().to_string()),
        "persona prompt must expose fixed USER.md path: {persona_prompt}"
    );

    // Exercise user.habits_save / user.habits_read with target="memory" and default target="user"
    let ws = rt.create_workspace_with_machine("CoreMemDemo", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "update core memory".into(),
                directive: "test".into(),
                project_id: Some(proj_id),
                initial_owner: Some(explicit_key.clone()),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let snap = task.snapshot;
    let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY;
    let ceo_snap = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "update core memory".into(),
                directive: "test".into(),
                creator_id: Some("user".into()),
                agent_key: Some(ceo_key.to_string()),
                initial_owner: Some(ceo_key.to_string()),
                workspace_cwd: Some(dir.display().to_string()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let mut save_mem_args = BTreeMap::new();
    save_mem_args.insert("target".into(), Value::String("memory".into()));
    save_mem_args.insert("section".into(), Value::String("跨项目核心原则".into()));
    save_mem_args.insert("content".into(), Value::String("- CORE_MEMORY_UPDATED_MARKER".into()));
    let save_mem_res = rt
        .handle_kernel_tool(
            &ceo_snap.task_id,
            &ceo_snap,
            ceo_key,
            &ToolCall {
                call_id: "c-save-mem".into(),
                name: "user.habits_save".into(),
                arguments: save_mem_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(save_mem_res.ok, "user.habits_save(target=memory) must succeed: {:?}", save_mem_res);

    let mut read_mem_args = BTreeMap::new();
    read_mem_args.insert("target".into(), Value::String("memory".into()));
    let read_mem_res = rt
        .handle_kernel_tool(
            &snap.task_id,
            &snap,
            &explicit_key,
            &ToolCall {
                call_id: "c-read-mem".into(),
                name: "user.habits_read".into(),
                arguments: read_mem_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        read_mem_res.ok && read_mem_res.output.contains("CORE_MEMORY_UPDATED_MARKER"),
        "user.habits_read(target=memory) must return updated content: {:?}",
        read_mem_res
    );

    let updated_core = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Explicit, None);
    assert!(
        updated_core.contains("CORE_MEMORY_UPDATED_MARKER"),
        "updated memory.md must appear immediately in always-loaded core memory: {updated_core}"
    );

    // Default target stays USER.md
    let mut save_user_args = BTreeMap::new();
    save_user_args.insert("content".into(), Value::String("- USER_MD_DEFAULT_TARGET_MARKER".into()));
    let save_user_res = rt
        .handle_kernel_tool(
            &ceo_snap.task_id,
            &ceo_snap,
            ceo_key,
            &ToolCall {
                call_id: "c-save-user".into(),
                name: "user.habits_save".into(),
                arguments: save_user_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(save_user_res.ok);
    assert!(fs::read_to_string(&user_md).unwrap().contains("USER_MD_DEFAULT_TARGET_MARKER"));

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

    rt.append_chat_with_presentations(ChatPresentationsAppendInput { role: "user", content: "账号和密码都有固定脚本，不要再提示人工登录", agent_key: Some(&explicit_key), task_id: None, images: &[], presentations: None, hide_fallback_content: false });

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
    ).expect("valid project memory proposal");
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
    ).expect("valid global memory proposal");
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

#[test]
fn needs_user_correction_schema_contract_and_bool_or_int_validation() {
    use ha_config::{compile_param_schema_for_mask, lookup_op_contract, validate_kernel_tool_args, RoleSurfaceMask};
    use serde_json::json;

    let user_facing_tools = ["user.reply", "user.present", "ask.user", "task.close", "turn.end"];
    for role_mask in [
        RoleSurfaceMask::CEO,
        RoleSurfaceMask::EXPLICIT,
        RoleSurfaceMask::TECH_MASTER,
    ] {
        for tool in user_facing_tools {
            let row = lookup_op_contract(tool).expect("tool contract exists");
            let schema = compile_param_schema_for_mask(row.params, role_mask);
            let required = schema["required"].as_array().expect("required array");
            assert!(
                required.iter().any(|v| v.as_str() == Some("needsUserCorrection")),
                "role {role_mask:?} tool {tool} must require needsUserCorrection: {schema}"
            );
        }
    }

    for non_user_mask in [
        RoleSurfaceMask::IMPLICIT,
        RoleSurfaceMask::SUB_WORKER,
        RoleSurfaceMask::MEMORY,
    ] {
        for tool in user_facing_tools {
            let row = lookup_op_contract(tool).expect("tool contract exists");
            let schema = compile_param_schema_for_mask(row.params, non_user_mask);
            let has_prop = schema["properties"]
                .as_object()
                .is_some_and(|p| p.contains_key("needsUserCorrection"));
            assert!(
                !has_prop,
                "non-user-facing role {non_user_mask:?} tool {tool} must not expose needsUserCorrection: {schema}"
            );
        }
    }

    for good in [json!(true), json!(false), json!(1), json!(0)] {
        let mut args = BTreeMap::new();
        args.insert("needsUserCorrection".into(), good.clone());
        assert!(
            validate_kernel_tool_args("user.reply", &args).is_ok(),
            "needsUserCorrection={good} must be accepted"
        );
    }
    let mut bad_args = BTreeMap::new();
    bad_args.insert("needsUserCorrection".into(), json!("bad"));
    assert!(
        validate_kernel_tool_args("user.reply", &bad_args).is_err(),
        "non-boolean non-0/1 needsUserCorrection must be rejected"
    );
}

#[tokio::test]
async fn needs_user_correction_flag_wakes_memory_agent_on_demand_and_dedupes() {
    let dir = make_temp_dir("mem-user-correction-flag");
    let proj_dir = dir.join("proj-uc");
    fs::create_dir_all(&proj_dir).unwrap();

    let rt = make_fake_runtime(&dir);
    let ws = rt.create_workspace_with_machine("UcDemo", &proj_dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    rt.pause_agent("global:memory").await;
    rt.pause_project(&proj_id).await;
    rt.set_memory_audit_trigger_mode(MemoryAuditTriggerMode::Daily);

    let task1 = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "处理用户登录投诉".into(),
                directive: "核实自动登录脚本并回复用户".into(),
                project_id: Some(proj_id.clone()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let snap1 = task1.snapshot;

    // 1. needsUserCorrection=false => does NOT wake global:memory
    let mut args_false = BTreeMap::new();
    args_false.insert("message".into(), Value::String("收到，我先核实。".into()));
    args_false.insert("needsUserCorrection".into(), Value::Bool(false));
    let res_false = rt
        .handle_kernel_tool(
            &snap1.task_id,
            &snap1,
            &explicit_key,
            &ToolCall {
                call_id: "c-uc-false".into(),
                name: "user.reply".into(),
                arguments: args_false,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res_false.ok);
    let count_after_false = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.task_category == TaskCategory::MemoryAudit)
        .count();
    assert_eq!(count_after_false, 0, "needsUserCorrection=false must not wake Memory Agent");

    // 2. Angry user message + needsUserCorrection=true => wakes global:memory immediately
    rt.append_chat_with_presentations(ChatPresentationsAppendInput { role: "user", content: "怎么又让我手动登录，明明有自动脚本！", agent_key: Some(&explicit_key), task_id: Some(&snap1.task_id), images: &[], presentations: None, hide_fallback_content: false });
    let mut args_true = BTreeMap::new();
    args_true.insert("message".into(), Value::String("马上修正，直接跑自动登录脚本。".into()));
    args_true.insert("needsUserCorrection".into(), Value::Bool(true));
    let res_true = rt
        .handle_kernel_tool(
            &snap1.task_id,
            &snap1,
            &explicit_key,
            &ToolCall {
                call_id: "c-uc-true".into(),
                name: "user.reply".into(),
                arguments: args_true,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res_true.ok, "user.reply(needsUserCorrection=true) must succeed: {:?}", res_true);
    let ack_true: Value = serde_json::from_str(&res_true.output).unwrap();
    let mem_tid_1 = ack_true["userCorrectionMemoryTaskId"]
        .as_str()
        .expect("ack must return userCorrectionMemoryTaskId")
        .to_string();
    let mem_task = rt.get_task(&mem_tid_1).expect("memory audit task exists").snapshot;
    assert_eq!(mem_task.agent_key.as_deref(), Some("global:memory"));
    assert_eq!(mem_task.task_category, TaskCategory::MemoryAudit);
    assert!(
        mem_task
            .dispatch_purpose
            .as_ref()
            .and_then(|d| d.target_id.as_deref())
            .is_some_and(|id| id.starts_with("user_correction:")),
        "dispatch target_id must start with user_correction:"
    );
    assert!(mem_task.directive.contains("怎么又让我手动登录"));
    assert!(mem_task.directive.contains("为什么用户现在这次表达了这个情绪"));
    assert!(mem_task.directive.contains("应该记在哪里"));

    // 3. task.close with needsUserCorrection=1 on the same task deduplicates against active queued task
    let mut close_args = BTreeMap::new();
    close_args.insert("taskId".into(), Value::String(String::new()));
    close_args.insert("outcome".into(), Value::String("succeeded".into()));
    close_args.insert("summary".into(), Value::String("已修正并回复".into()));
    close_args.insert("userReply".into(), Value::String("已直接执行自动登录脚本并确认正常。".into()));
    close_args.insert("needsUserCorrection".into(), Value::from(1));
    let latest_snap1 = rt.get_task(&snap1.task_id).unwrap().snapshot;
    let res_close = rt
        .handle_kernel_tool(
            &snap1.task_id,
            &latest_snap1,
            &explicit_key,
            &ToolCall {
                call_id: "c-uc-close".into(),
                name: "task.close".into(),
                arguments: close_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res_close.ok, "task.close(needsUserCorrection=1) must succeed: {:?}", res_close);
    let count_after_dedupe = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.task_category == TaskCategory::MemoryAudit)
        .count();
    assert_eq!(count_after_dedupe, 1, "active user_correction audit must dedupe per source task");

    // 4. Second project calling ask.user(needsUserCorrection=true) creates a new MemoryAudit task
    let proj_dir_2 = dir.join("proj-uc-2");
    fs::create_dir_all(&proj_dir_2).unwrap();
    let ws2 = rt.create_workspace_with_machine("UcDemo2", &proj_dir_2.display().to_string(), None, None);
    let proj_id_2 = ws2.projects[0].id.clone();
    let explicit_key_2 = ha_types::agent_key_for_project(&proj_id_2, ConsoleAgentRole::Explicit);
    rt.pause_project(&proj_id_2).await;
    let task2 = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "确认执行范围".into(),
                directive: "需要用户确认策略".into(),
                project_id: Some(proj_id_2),
                initial_owner: Some(explicit_key_2.clone()),
                agent_key: Some(explicit_key_2.clone()),
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let snap2 = task2.snapshot;
    let mut ask_args = BTreeMap::new();
    ask_args.insert("mode".into(), Value::String("spec_confirm".into()));
    ask_args.insert("specSummary".into(), Value::String("确认目标范围".into()));
    ask_args.insert("executionPlan".into(), Value::String("按默认执行".into()));
    ask_args.insert("acceptanceCriteria".into(), Value::String("测试通过".into()));
    ask_args.insert("options".into(), serde_json::json!(["批准", "取消"]));
    ask_args.insert("needsUserCorrection".into(), Value::Bool(true));
    let res_ask = rt
        .handle_kernel_tool(
            &snap2.task_id,
            &snap2,
            &explicit_key_2,
            &ToolCall {
                call_id: "c-uc-ask".into(),
                name: "ask.user".into(),
                arguments: ask_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res_ask.ok, "ask.user(needsUserCorrection=true) must succeed: {:?}", res_ask);
    let count_after_task2 = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.task_category == TaskCategory::MemoryAudit)
        .count();
    assert_eq!(count_after_task2, 2, "second task with needsUserCorrection=true must enqueue a new MemoryAudit task");

    drop(fs::remove_dir_all(&dir));
}


#[test]
fn memory_proposal_rejects_orphan_project_and_keeps_global_scope() {
    let dir = make_temp_dir("mem-scope-validation");
    let rt = make_fake_runtime(&dir);

    let err_missing = rt
        .propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            None,
            None,
            "无项目归属规则",
            "这条项目记忆无法确定归属项目。",
        )
        .expect_err("project memory without a valid project must be rejected");
    assert!(
        err_missing.contains("项目记忆提案无法归属"),
        "unexpected error: {err_missing}"
    );

    let err_invalid = rt
        .propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("proj-does-not-exist"),
            None,
            "无效项目规则",
            "显式传入了不存在的 projectId。",
        )
        .expect_err("invalid explicit projectId must be rejected");
    assert!(
        err_invalid.contains("不是已注册项目"),
        "unexpected error: {err_invalid}"
    );

    let global = rt
        .propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            None,
            None,
            "全局规则覆盖 proj-demo 项目",
            "提到项目名称也不能把全局记忆漂移到项目文件。",
        )
        .expect("global memory proposal must remain valid");
    assert_eq!(global.scope, MemoryTargetScope::GlobalMemory);
    assert_eq!(global.project_id.as_deref(), Some("global"));
    assert!(
        global.target_file.ends_with("memory/global-memory.md"),
        "unexpected global target: {}",
        global.target_file
    );
    assert!(
        !dir.join("memory").join("projects").join("global.md").exists()
            && !dir.join("memory").join("projects").join("proj-does-not-exist.md").exists(),
        "rejected/inferred orphan project memory files must not be created"
    );

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn unrecognized_auto_review_stays_pending_for_ceo_manual_audit() {
    let dir = make_temp_dir("mem-review-manual-fallback");
    let proj_dir = dir.join("proj-manual");
    fs::create_dir_all(&proj_dir).unwrap();

    let rt = make_fake_runtime(&dir);
    let ws = rt.create_workspace_with_machine(
        "ProjManual",
        &proj_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let entry = rt
        .propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some(&proj_id),
            None,
            "未识别结论测试规则",
            "此提案不能因 Reviewer 输出无法识别而自动入库或自动拒绝。",
        )
        .unwrap();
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
        Value::String("审核过程结束，但这里没有给出系统可识别的结构化结论。".into()),
    );
    let res = rt
        .handle_kernel_tool(
            &rev_tid,
            &rev_snap,
            &holder,
            &ToolCall {
                call_id: "c-rev-manual".into(),
                name: "turn.end".into(),
                arguments: args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res.ok, "reviewer turn.end must succeed: {:?}", res);

    let after = rt
        .list_active_memories(None)
        .into_iter()
        .find(|m| m.id == entry.id)
        .expect("proposal remains active");
    assert!(!after.approved, "unrecognized verdict must not auto-approve");
    assert_eq!(after.status, ha_types::MemoryApprovalStatus::Pending);
    let advice = after
        .review_advice
        .expect("review advice must be recorded for CEO manual audit");
    assert_eq!(advice.status, "manual_review_required");
    assert_eq!(advice.verdict, "manual_review");
    assert!(!advice.auto_rejected);
    let proj_md = dir.join("memory").join("projects").join(format!("{proj_id}.md"));
    assert!(
        !fs::read_to_string(&proj_md)
            .unwrap_or_default()
            .contains(&entry.id),
        "unrecognized verdict must not write project memory markdown"
    );

    drop(fs::remove_dir_all(&dir));
}
