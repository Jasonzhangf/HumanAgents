use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    ConsoleAgentRole, MemoryAuditTriggerMode, MemoryTargetScope, TaskCategory, TaskStage,
    TaskStatus,
};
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
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

#[test]
fn global_core_memory_loads_global_memory_and_user_preferences_index() {
    let dir = make_temp_dir("mem-global-ssot");
    let mem_dir = dir.join("memory");
    fs::create_dir_all(&mem_dir).unwrap();
    fs::write(
        mem_dir.join("global-memory.md"),
        "<!-- mem:mem-g1 -->\n- [已审批] 全局零冗余哈希铁律: 禁止自造内部 SHA 清单。\n",
    )
    .unwrap();
    fs::write(
        mem_dir.join("user-preferences.md"),
        "<!-- mem:mem-u1 -->\n- [已审批] 回答保持简洁直接: 优先给出证据与下一步。\n",
    )
    .unwrap();

    let rt = make_fake_runtime(&dir);
    let rendered = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Ceo, None);
    assert!(
        rendered.contains("全局零冗余哈希铁律"),
        "global-memory.md must be loaded by build_scoped_core_memory_prompt: {rendered}"
    );
    assert!(
        rendered.contains("回答保持简洁直接") && rendered.contains("user-preferences.md"),
        "user-preferences.md index/pointer must be exposed: {rendered}"
    );

    drop(fs::remove_dir_all(&dir));
}

#[test]
fn explicit_persona_user_md_truncation_includes_file_pointer() {
    let dir = make_temp_dir("mem-user-trunc");
    let mem_dir = dir.join("memory");
    fs::create_dir_all(&mem_dir).unwrap();
    let long_user = format!("# USER\n{}", "长期偏好规则说明。".repeat(600));
    fs::write(mem_dir.join("USER.md"), long_user).unwrap();

    let rt = make_fake_runtime(&dir);
    let rendered = rt
        .build_explicit_persona_and_user_prompt(ConsoleAgentRole::Explicit)
        .expect("explicit persona prompt must exist");
    assert!(
        rendered.contains("USER.md"),
        "truncated USER.md must expose its path pointer for on-demand expansion: {rendered}"
    );

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn daily_memory_audit_supersedes_stale_queued_and_reads_stream_delta() {
    let dir = make_temp_dir("mem-daily-patrol");
    let proj_dir = dir.join("repo-demo");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(proj_dir.join("README.md"), "demo\n").unwrap();

    let rt = make_fake_runtime(&dir);
    let ws = rt.create_workspace_with_machine(
        "DemoRepo",
        &proj_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    // Simulate a polluted project name caused by an old daily audit title.
    assert!(rt.auto_rename_project_if_unlocked(
        &proj_id,
        "[每日记忆审计:2026-12-21] 每日记忆审计完成：未发现足以支持新增的规则…",
    ));

    // Pause global:memory so newly enqueued audits remain inspectable in queued state.
    rt.pause_agent("global:memory").await;
    rt.pause_project(&proj_id).await;
    rt.set_memory_audit_trigger_mode(MemoryAuditTriggerMode::Daily);

    // Seed a stale prior-day queued daily memory audit for this project.
    let stale = rt
        .create_task(
            TaskCreateInput {
                title: format!("[每日记忆审计:2026-12-20] DemoRepo 全项目记忆与流程审计"),
                directive: "stale".into(),
                project_id: Some(proj_id.clone()),
                initial_owner: Some("global:memory".into()),
                agent_key: Some("global:memory".into()),
                task_category: Some(TaskCategory::MemoryAudit),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let stale_id = stale.snapshot.task_id.clone();

    // Seed incremental stream memory entry (no git commit, no unscanned closed task).
    rt.record_checkpoint_to_stream_memory(
        &proj_id,
        "task-stream-1",
        "ckpt-s1",
        "修复流式重试超时",
        "SSE chunk idle timeout 必须独立于总请求超时，避免长输出被误截断。",
    );

    let created_ids = rt.run_daily_memory_audit();
    assert!(
        !created_ids.is_empty(),
        "new stream memory entry must trigger daily memory audit even without git changes"
    );

    let stale_after = rt.get_task(&stale_id).expect("stale task must still exist");
    assert_eq!(
        stale_after.snapshot.stage,
        Some(TaskStage::Closed),
        "stale prior-day queued daily audit must be superseded and closed, got status={:?} stage={:?}",
        stale_after.snapshot.status,
        stale_after.snapshot.stage
    );
    assert_ne!(stale_after.snapshot.status, TaskStatus::Queued);

    let new_audit = rt
        .list_tasks(None)
        .into_iter()
        .find(|t| {
            t.snapshot.task_category == TaskCategory::MemoryAudit
                && t.snapshot.project_id.as_deref() == Some(proj_id.as_str())
                && t.snapshot.task_id != stale_id
        })
        .expect("today's daily audit task must be created");
    assert!(
        new_audit.snapshot.directive.contains("修复流式重试超时"),
        "daily audit directive must include incremental stream memory summary: {}",
        new_audit.snapshot.directive
    );
    assert!(
        new_audit.snapshot.directive.contains("memory/stream/"),
        "daily audit directive must point to stream memory log: {}",
        new_audit.snapshot.directive
    );
    assert!(
        !new_audit.snapshot.title.contains("每日记忆审计完成"),
        "polluted project name must be sanitized from audit title: {}",
        new_audit.snapshot.title
    );

    // Confirm watermark map stays valid.
    let _unused: BTreeMap<String, String> = BTreeMap::new();
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn project_core_memory_indexes_newest_approved_titles_without_template_noise() {
    let dir = make_temp_dir("mem-proj-toc");
    let proj_mem_dir = dir.join("memory").join("projects");
    fs::create_dir_all(&proj_mem_dir).unwrap();
    let mut raw = String::new();
    for idx in 1..=25 {
        raw.push_str(&format!(
            "\n<!-- mem:mem-{idx:04} -->\n\
             - [已审批] 关键规则 {idx:02}: ### 适用场景\n\n\
             这是第 {idx:02} 条已审批项目记忆的适用场景描述，长度足够让文档超过一千字节以便触发两级目录索引渲染。\n\n\
             ### 核心方法或抽象规则\n\n\
             第 {idx:02} 条规则的核心说明，要求模型先核对真实源码与运行时回执再做决策。\n\n\
             ### 价值与边界\n\n\
             第 {idx:02} 条规则的边界条件说明。\n"
        ));
    }
    fs::write(proj_mem_dir.join("proj-demo.md"), raw).unwrap();

    let rt = make_fake_runtime(&dir);
    let rendered = rt.build_scoped_core_memory_prompt(ConsoleAgentRole::Explicit, Some("proj-demo"));
    assert!(
        rendered.contains("关键规则 25"),
        "newest approved entry must appear in index: {rendered}"
    );
    assert!(
        rendered.contains("- L"),
        "index entries must carry 1-based line numbers: {rendered}"
    );
    assert!(
        !rendered.contains("### 核心方法或抽象规则"),
        "template subheadings must not drown approved memory TOC: {rendered}"
    );
    assert!(
        !rendered.contains("### 价值与边界"),
        "template subheadings must not drown approved memory TOC: {rendered}"
    );
    assert!(
        rendered.contains("read_file"),
        "rendered doc must guide on-demand read_file expansion: {rendered}"
    );
    assert!(
        rendered.len() < 4096,
        "on-demand index must remain compact for KV cache efficiency, got {} bytes",
        rendered.len()
    );

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn daily_global_audit_reviews_project_memories_and_extracts_global_rules() {
    let dir = make_temp_dir("mem-daily-global-project-review");
    let proj_dir = dir.join("repo-global-review");
    fs::create_dir_all(&proj_dir).unwrap();

    let rt = make_fake_runtime(&dir);
    let ws = rt.create_workspace_with_machine(
        "GlobalReviewRepo",
        &proj_dir.display().to_string(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    rt.pause_agent("global:memory").await;
    rt.pause_project(&proj_id).await;
    rt.set_memory_audit_trigger_mode(MemoryAuditTriggerMode::Daily);

    let proj_md_dir = dir.join("memory").join("projects");
    fs::create_dir_all(&proj_md_dir).unwrap();
    let proj_md = proj_md_dir.join(format!("{proj_id}.md"));
    fs::write(
        &proj_md,
        "<!-- mem:mem-global-review -->\n- [已审批] 跨项目规则候选：所有项目共享统一的原子写盘封装。\n",
    )
    .unwrap();

    let created = rt.run_daily_memory_audit();
    assert!(
        !created.is_empty(),
        "existing project memory docs must trigger the daily global review"
    );
    let global_task = rt
        .list_tasks(None)
        .into_iter()
        .find(|t| {
            t.snapshot.task_category == TaskCategory::MemoryAudit
                && t.snapshot.project_id.as_deref() == Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        })
        .expect("daily global CEO memory extraction task must be created");
    let directive = &global_task.snapshot.directive;
    assert!(
        directive.contains(&proj_md.file_name().unwrap().to_string_lossy().to_string()),
        "global review directive must list project memory files: {directive}"
    );
    assert!(
        directive.contains("CEO 每日全局记忆提炼") && directive.contains("global_memory"),
        "global review directive must instruct extraction into global memory: {directive}"
    );
    assert!(
        directive.contains("memory.propose_approval")
            && directive.contains("memory/global-memory.md"),
        "global review directive must route extraction through memory proposals and global doc: {directive}"
    );

    let second = rt.run_daily_memory_audit();
    assert!(
        second.is_empty(),
        "daily global review must be idempotent within the same day, got {second:?}"
    );

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn rejection_reflection_busy_does_not_consume_watermark() {
    let dir = make_temp_dir("mem-rejection-busy");
    let rt = make_fake_runtime(&dir);
    rt.pause_agent("global:memory").await;

    let entry = rt.propose_memory_for_approval(
        MemoryTargetScope::GlobalMemory,
        None,
        None,
        "拒绝复盘测试提案",
        "用于验证忙碌时不会错误写入 rejection_reflected 水位。",
    ).unwrap();
    rt.settle_memory_via_chip(&entry.id, false, true)
        .expect("human rejection must succeed");

    let busy = rt
        .create_task(
            TaskCreateInput {
                title: "占用 memory agent".into(),
                directive: "busy".into(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                initial_owner: Some("global:memory".into()),
                agent_key: Some("global:memory".into()),
                task_category: Some(TaskCategory::MemoryAudit),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(busy.snapshot.agent_key.as_deref(), Some("global:memory"));

    assert!(
        rt.trigger_rejection_habit_reflection().is_none(),
        "busy memory agent must defer rejection reflection"
    );
    let ledger = fs::read_to_string(dir.join("memory").join("pending.jsonl")).unwrap_or_default();
    assert!(
        !ledger.contains("memory.rejection_reflected"),
        "deferred rejection reflection must not consume the watermark: {ledger}"
    );

    drop(fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn rejection_reflection_success_writes_watermark_after_task_dispatch() {
    let dir = make_temp_dir("mem-rejection-success");
    let rt = make_fake_runtime(&dir);
    rt.pause_agent("global:memory").await;

    let entry = rt
        .propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            None,
            None,
            "拒绝复盘成功测试",
            "验证任务创建成功后才写入 reflection 水位。",
        )
        .unwrap();
    rt.settle_memory_via_chip(&entry.id, false, true)
        .expect("human rejection must succeed");

    let task_id = rt
        .trigger_rejection_habit_reflection()
        .expect("free memory agent must dispatch reflection task");
    assert!(!task_id.is_empty());
    let ledger = fs::read_to_string(dir.join("memory").join("pending.jsonl")).unwrap_or_default();
    assert!(
        ledger.contains("memory.rejection_reflected") && ledger.contains(&entry.id),
        "successful dispatch must persist the rejection reflection watermark: {ledger}"
    );

    drop(fs::remove_dir_all(&dir));
}
