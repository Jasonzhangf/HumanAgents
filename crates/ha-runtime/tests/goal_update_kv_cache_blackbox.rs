use ha_operators::context_op::layers::{Layer, TURN_LAYERS};
use ha_operators::goal_patch_op::{
    format_folded_directive, format_warm_tail_goal_patch_pointer,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{GoalPatchMode, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-goal-update-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn create_running_task(
    rt: &Arc<KernelRuntime>,
    holder: &str,
    project_id: &str,
    title: &str,
    directive: &str,
) -> (String, ha_types::TaskSnapshot) {
    let created = rt
        .create_task(
            TaskCreateInput {
                title: title.into(),
                directive: directive.into(),
                project_id: Some(project_id.into()),
                creator_id: Some(holder.into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let snap = rt
        .store
        .with_task_journal(&tid, |journal| {
            journal
                .append(
                    &journal.journal_path(&tid),
                    "task.started",
                    BTreeMap::from([("holder".into(), json!(holder))]),
                )
                .expect("append task.started");
            journal
                .rebuild_task_snapshot(&tid)
                .ok_or_else(|| "missing rebuilt snapshot".to_string())
        })
        .expect("with_task_journal")
        .expect("started snapshot");
    (tid, snap)
}

fn mk_call(call_id: &str, name: &str, args: Value) -> ToolCall {
    let map: BTreeMap<String, Value> = args
        .as_object()
        .expect("json object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ToolCall {
        call_id: call_id.into(),
        name: name.into(),
        arguments: map,
    }
}

#[test]
fn turn_layers_places_memory_before_directive_for_kv_cache_reuse() {
    let mem_pos = TURN_LAYERS
        .iter()
        .position(|r| r.layer == Layer::Memory)
        .expect("Memory layer present");
    let dir_pos = TURN_LAYERS
        .iter()
        .position(|r| r.layer == Layer::Directive)
        .expect("Directive layer present");
    let sys_pos = TURN_LAYERS
        .iter()
        .position(|r| r.layer == Layer::System)
        .expect("System layer present");
    let per_pos = TURN_LAYERS
        .iter()
        .position(|r| r.layer == Layer::Persona)
        .expect("Persona layer present");
    assert!(
        sys_pos < per_pos && per_pos < mem_pos && mem_pos < dir_pos,
        "expected System < Persona < Memory < Directive, got sys={sys_pos}, per={per_pos}, mem={mem_pos}, dir={dir_pos}"
    );
}

#[tokio::test]
async fn followup_delivery_writes_only_task_input_without_goal_amendment() {
    let (rt, dir) = make_temp_runtime("followup-only");
    let holder = "proj-fu:explicit";
    let (tid, snap) = create_running_task(
        &rt,
        holder,
        "proj-fu",
        "Original task",
        "Build login flow",
    );
    let jp = rt.store.journal_path(&tid);
    let baseline_patch_seq = snap.active_goal_patch_seq;
    let baseline_patch_count = snap.goal_patches.len();
    let baseline_goal_events = rt
        .store
        .replay(&jp)
        .iter()
        .filter(|e| e.kind == "task.goal_amended")
        .count();

    let delivered = rt
        .deliver_followup_input_with_delivery_id(
            &tid,
            "What is the current progress?",
            Vec::new(),
            Some("evt-fu-1"),
        )
        .await
        .expect("deliver followup");
    assert_eq!(delivered.snapshot.active_goal_patch_seq, baseline_patch_seq);
    assert_eq!(delivered.snapshot.goal_patches.len(), baseline_patch_count);
    assert_eq!(delivered.snapshot.directive, "Build login flow");

    let entries = rt.store.replay(&jp);
    assert!(
        entries
            .iter()
            .any(|e| e.kind == "task.input" && e.data.get("source") == Some(&json!("user"))),
        "followup must append task.input(source=user)"
    );
    assert_eq!(
        entries.iter().filter(|e| e.kind == "task.goal_amended").count(),
        baseline_goal_events,
        "regular followup must NOT auto-write task.goal_amended"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn task_op_update_goal_preserves_frozen_directive_and_folds_replace_then_append() {
    let (rt, dir) = make_temp_runtime("update-goal");
    let holder = "proj-ug:explicit";
    let (tid, snap) = create_running_task(
        &rt,
        holder,
        "proj-ug",
        "Initial title",
        "Original raw user directive",
    );

    // 1. Append distilled detail via task.op(action="update_goal", mode="append")
    let append_raw = mk_call(
        "c-ug-1",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "append",
            "goal": "Preserve backward compatibility for legacy checkpoints"
        }),
    );
    let append_lowered = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&append_raw)
        .expect("lower update_goal append");
    let append_res = rt
        .handle_kernel_tool(&tid, &snap, holder, &append_lowered, &[])
        .await
        .expect("update_goal append handled");
    assert!(append_res.ok, "update_goal append failed: {}", append_res.output);

    let base_goal_count = snap.goal_patches.len();
    let after_append = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    assert_eq!(after_append.directive, "Original raw user directive");
    assert_eq!(after_append.goal_patches.len(), base_goal_count + 1);
    assert_eq!(after_append.goal_patches[base_goal_count].mode, GoalPatchMode::Append);

    // 2. Replace with synthesized understood goal + new title
    let replace_raw = mk_call(
        "c-ug-2",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "replace",
            "confirmFullGoalPivot": true,
            "goal": "Deliver unified goal update with warm tail pointer and cold contiguous fold",
            "title": "Unified goal update flow"
        }),
    );
    let replace_lowered = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&replace_raw)
        .expect("lower update_goal replace");
    let replace_res = rt
        .handle_kernel_tool(&tid, &after_append, holder, &replace_lowered, &[])
        .await
        .expect("update_goal replace handled");
    assert!(replace_res.ok, "update_goal replace failed: {}", replace_res.output);

    let after_replace = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    assert_eq!(after_replace.directive, "Original raw user directive");
    assert_eq!(after_replace.title, "Unified goal update flow");
    assert_eq!(after_replace.goal_patches.len(), base_goal_count + 2);
    assert_eq!(after_replace.goal_patches[base_goal_count + 1].mode, GoalPatchMode::Replace);

    // 3. Append a new detail after the replace
    let append2_raw = mk_call(
        "c-ug-3",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "append",
            "goal": "Keep Memory layer ahead of Directive in TURN_LAYERS"
        }),
    );
    let append2_lowered = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&append2_raw)
        .expect("lower update_goal append2");
    let append2_res = rt
        .handle_kernel_tool(&tid, &after_replace, holder, &append2_lowered, &[])
        .await
        .expect("update_goal append2 handled");
    assert!(append2_res.ok, "update_goal append2 failed: {}", append2_res.output);

    let final_snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    assert_eq!(final_snap.active_goal_patch_seq, base_goal_count as u64 + 3);
    assert_eq!(final_snap.directive, "Original raw user directive");

    // Verify no synthetic user task.input was emitted by task.update_goal
    let entries = rt.store.replay(&rt.store.journal_path(&tid));
    assert!(
        !entries.iter().any(|e| e.kind == "task.input"),
        "task.update_goal must NOT emit synthetic task.input"
    );

    // Warm tail pointer carries the synthesized replacement + trailing append without mutating prefix
    let warm_ptr = format_warm_tail_goal_patch_pointer(
        &tid,
        0,
        final_snap.active_goal_patch_seq,
        &final_snap.goal_patches,
        0,
    )
    .expect("warm tail pointer emitted");
    assert!(warm_ptr.contains("patch-mode=\"replace\""), "ptr={warm_ptr}");
    assert!(warm_ptr.contains("Deliver unified goal update"), "ptr={warm_ptr}");
    assert!(warm_ptr.contains("Keep Memory layer ahead of Directive"), "ptr={warm_ptr}");
    assert!(!warm_ptr.contains("legacy checkpoints"), "older append superseded by replace: {warm_ptr}");

    // Cold fold produces a single contiguous effective-goal block + trailing detail
    let folded = format_folded_directive(
        &final_snap.directive,
        &final_snap.goal_patches,
        final_snap.active_goal_patch_seq,
    );
    assert!(!folded.contains("Original raw user directive"), "folded={folded}");
    assert!(!folded.contains("legacy checkpoints"), "folded={folded}");
    assert!(
        folded.contains(&format!(
            "<effective-goal patch-seq=\"{}\" mode=\"replace\">",
            base_goal_count + 3
        )),
        "folded={folded}"
    );
    assert!(folded.contains("Deliver unified goal update"), "folded={folded}");
    assert!(folded.contains("Keep Memory layer ahead of Directive"), "folded={folded}");

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn task_update_goal_returns_soft_inflight_task_and_resource_reconcile_advisory() {
    let (rt, dir) = make_temp_runtime("update-goal-soft-reconcile");
    let proj = "proj-soft";
    let explicit_key = "proj-soft:explicit";
    let implicit_key = "proj-soft:implicit";

    let (exp_tid, exp_snap) = create_running_task(
        &rt,
        explicit_key,
        proj,
        "旧验收协调",
        "做旧版 UI 验收",
    );
    let (imp_tid, _imp_snap) = create_running_task(
        &rt,
        implicit_key,
        proj,
        "后台编排旧验收",
        "编排旧版验收任务",
    );
    let worker_created = rt
        .create_task(
            TaskCreateInput {
                title: "旧验收浏览器子任务".into(),
                directive: "跑旧验收".into(),
                project_id: Some(proj.into()),
                creator_id: Some(implicit_key.into()),
                initial_owner: Some(implicit_key.into()),
                agent_key: Some(implicit_key.into()),
                parent_task_id: Some(imp_tid.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker");
    let worker_tid = worker_created.snapshot.task_id;
    rt.store
        .append(
            &rt.store.journal_path(&worker_tid),
            "task.started",
            BTreeMap::from([("holder".into(), json!(implicit_key))]),
        )
        .expect("start worker");
    let worker_snap = rt.store.rebuild_task_snapshot(&worker_tid).expect("rebuild worker");
    rt.cache_task_snapshot(&worker_tid, worker_snap);
    rt.cache_task_snapshot(&imp_tid, rt.store.rebuild_task_snapshot(&imp_tid).expect("rebuild imp"));
    rt.cache_task_snapshot(&exp_tid, exp_snap.clone());
    rt.enqueue_without_drain_for_plugin(&imp_tid).expect("queue imp");
    rt.enqueue_without_drain_for_plugin(&worker_tid).expect("queue worker");

    let replace_raw = mk_call(
        "c-ug-soft",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "replace",
            "confirmFullGoalPivot": true,
            "goal": "停止旧验收，改做上下文链 UI 呈现",
            "title": "转向上下文链呈现"
        }),
    );
    let lowered = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&replace_raw)
        .expect("lower update_goal");
    let res = rt
        .handle_kernel_tool(&exp_tid, &exp_snap, explicit_key, &lowered, &[])
        .await
        .expect("handle update_goal");
    assert!(res.ok, "update_goal failed: {}", res.output);

    let val: Value = serde_json::from_str(&res.output).expect("json receipt");
    assert_eq!(val["inflightTaskCount"], 2);
    let tasks = val["inflightTasks"].as_array().expect("inflightTasks array");
    assert_eq!(tasks[0]["taskId"].as_str(), Some(imp_tid.as_str()));
    assert_eq!(tasks[0]["isImplicitRoot"], Value::Bool(true));
    assert!(tasks.iter().any(|t| t["taskId"].as_str() == Some(worker_tid.as_str())));
    assert_eq!(val["reconcileAdvisoryKind"], "SoftReplaceReconcileTasks");
    assert!(val["reconcileAdvisory"].as_str().unwrap_or("").contains("未硬性中止"));

    // Soft handling: dispatched tasks remain in-flight (Queued, not hard-killed).
    let imp_after = rt.store.rebuild_task_snapshot(&imp_tid).expect("imp after");
    assert_eq!(imp_after.status, ha_types::TaskStatus::Queued);
    let worker_after = rt.store.rebuild_task_snapshot(&worker_tid).expect("worker after");
    assert_eq!(worker_after.status, ha_types::TaskStatus::Queued);

    // Zero synthetic task.input emitted on explicit task.
    let exp_entries = rt.store.replay(&rt.store.journal_path(&exp_tid));
    assert!(!exp_entries.iter().any(|e| e.kind == "task.input"));

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn swarm_send_self_task_id_with_implicit_target_routes_to_active_implicit_and_never_self_swallows() {
    let (rt, dir) = make_temp_runtime("swarm-send-self-route");
    let proj = "proj-ss";
    let explicit_key = "proj-ss:explicit";
    let implicit_key = "proj-ss:implicit";

    let (exp_tid, exp_snap) = create_running_task(
        &rt,
        explicit_key,
        proj,
        "Explicit coordinator",
        "Handle user pivot",
    );
    let (imp_tid, imp_snap) = create_running_task(
        &rt,
        implicit_key,
        proj,
        "Implicit orchestrator",
        "Old acceptance flow",
    );
    rt.cache_task_snapshot(&exp_tid, exp_snap.clone());
    rt.cache_task_snapshot(&imp_tid, imp_snap);
    rt.enqueue_without_drain_for_plugin(&imp_tid).expect("queue imp");

    // Exact novelmobile bug reproduction: taskId=SELF + toAgentKey="<proj>:implicit"
    let send_call = mk_call(
        "c-ss-pivot",
        "swarm.send",
        json!({
            "taskId": exp_tid,
            "toAgentKey": implicit_key,
            "deliveryMode": "steer",
            "message": "停旧验收",
            "body": "详细转向指令：停旧验收并清理浏览器，改为上下文链 UI",
            "wake": true
        }),
    );
    let res = rt
        .handle_kernel_tool(&exp_tid, &exp_snap, explicit_key, &send_call, &[])
        .await
        .expect("swarm.send redirect");
    assert!(res.ok, "swarm.send redirect failed: {}", res.output);
    let rv: Value = serde_json::from_str(&res.output).expect("json");
    assert_eq!(rv["taskId"].as_str(), Some(imp_tid.as_str()));

    let exp_entries = rt.store.replay(&rt.store.journal_path(&exp_tid));
    assert!(
        !exp_entries.iter().any(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(Value::as_str) == Some("swarm_directed")
        }),
        "explicit must NOT self-swallow swarm_directed message"
    );
    let imp_entries = rt.store.replay(&rt.store.journal_path(&imp_tid));
    assert!(
        imp_entries.iter().any(|e| {
            e.kind == "task.input"
                && e.data
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.contains("详细转向指令：停旧验收并清理浏览器"))
        }),
        "implicit must receive full steer body, entries={imp_entries:?}"
    );

    // Pure self-send with no external toAgentKey must fail closed with zero journal writes and list implicit_tid.
    let exp_len_before = exp_entries.len();
    let self_only = mk_call(
        "c-ss-self",
        "swarm.send",
        json!({
            "taskId": exp_tid,
            "deliveryMode": "steer",
            "message": "self message"
        }),
    );
    let self_res = rt
        .handle_kernel_tool(&exp_tid, &exp_snap, explicit_key, &self_only, &[])
        .await
        .expect("self send rejected");
    assert!(!self_res.ok, "pure self-send must fail closed");
    assert!(self_res.output.contains(&imp_tid), "error hint must mention implicit_tid: {}", self_res.output);
    let exp_entries_after = rt.store.replay(&rt.store.journal_path(&exp_tid));
    assert_eq!(exp_entries_after.len(), exp_len_before, "rejected self-send must write zero journal entries");

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn steering_minor_tweak_protects_root_goal_blocks_unconfirmed_replace_and_exposes_full_trajectory() {
    let (rt, dir) = make_temp_runtime("goal-trajectory-guard");
    let proj = "proj-traj";
    let holder = "proj-traj:explicit";
    let root_goal = "完成全仓 7500 条存量治理并合入主分支";
    let root_title = "全仓存量治理收口";
    let (tid, initial_snap) = create_running_task(&rt, holder, proj, root_title, root_goal);

    // Record two chronological human steering tweaks in the task journal.
    let jpath = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jpath,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("rawUserText".into(), json!("先把 shared_chips 里的参数缩进调对齐")),
                ("text".into(), json!("先把 shared_chips 里的参数缩进调对齐")),
            ]),
        )
        .expect("append steering 1");
    rt.store
        .append(
            &jpath,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("rawUserText".into(), json!("顺便把这一处告警日志修掉")),
                ("text".into(), json!("顺便把这一处告警日志修掉")),
            ]),
        )
        .expect("append steering 2");
    let snap_with_steering = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    rt.cache_task_snapshot(&tid, snap_with_steering.clone());

    // 1. `mode="append"` records durable sub-constraint while protecting established Root Goal & root title.
    let append_tweak = mk_call(
        "c-ug-append-tweak",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "append",
            "goal": "告警日志统一按结构化字段输出",
            "title": "修复告警日志"
        }),
    );
    let lowered_append =
        ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&append_tweak)
            .expect("lower append tweak");
    let append_res = rt
        .handle_kernel_tool(&tid, &snap_with_steering, holder, &lowered_append, &[])
        .await
        .expect("handle append tweak");
    assert!(append_res.ok, "append tweak failed: {}", append_res.output);

    let snap_after_append = rt.store.rebuild_task_snapshot(&tid).expect("rebuild after append");
    assert_eq!(
        snap_after_append.title, root_title,
        "append must NOT overwrite established root task title with a minor tweak title"
    );
    assert_eq!(snap_after_append.directive, root_goal);
    assert_eq!(snap_after_append.goal_patches.len(), initial_snap.goal_patches.len() + 1);

    let folded = format_folded_directive(
        &snap_after_append.directive,
        &snap_after_append.goal_patches,
        snap_after_append.active_goal_patch_seq,
    );
    assert!(folded.starts_with(root_goal));
    assert!(folded.contains("原始主干大目标保持不变"));
    assert!(folded.contains("告警日志统一按结构化字段输出"));

    // 3. Live-turn compaction instruction anchors BOTH Root Goal (+ folded patches) AND latest steering input.
    let compaction_prompt =
        ha_operators::context_op::build_live_turn_compaction_instruction_with_root_goal(
            &folded,
            "顺便把这一处告警日志修掉",
            &initial_snap.checkpoints,
        );
    assert!(compaction_prompt.contains(root_goal));
    assert!(compaction_prompt.contains("告警日志统一按结构化字段输出"));
    assert!(compaction_prompt.contains("顺便把这一处告警日志修掉"));
    assert!(compaction_prompt.contains("严禁只保留局部小调整而丢弃原始大目标"));

    // 4. Soft non-blocking management on `mode="replace"` without `confirmFullGoalPivot=true`:
    //    succeeds without hard framework error while returning `pivotReviewAdvisory` with full trajectory.
    let unconfirmed_replace = mk_call(
        "c-ug-unconfirmed",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "replace",
            "goal": "合并告警修复后继续完成全仓 7500 条存量治理"
        }),
    );
    let lowered_unconfirmed =
        ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&unconfirmed_replace)
            .expect("lower unconfirmed replace");
    let unconfirmed_res = rt
        .handle_kernel_tool(&tid, &snap_after_append, holder, &lowered_unconfirmed, &[])
        .await
        .expect("handle unconfirmed replace");
    assert!(
        unconfirmed_res.ok,
        "soft management must not hard-block replace: {}",
        unconfirmed_res.output
    );
    let receipt_val: Value = serde_json::from_str(&unconfirmed_res.output).expect("receipt json");
    let advisory = receipt_val["pivotReviewAdvisory"]
        .as_str()
        .expect("pivotReviewAdvisory emitted when confirmFullGoalPivot is omitted");
    assert!(advisory.contains(root_goal), "advisory={advisory}");
    assert!(
        advisory.contains("1. 先把 shared_chips 里的参数缩进调对齐")
            && advisory.contains("2. 顺便把这一处告警日志修掉"),
        "advisory must surface full ordered steering path: {advisory}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn multi_goal_portfolio_buoy_tagged_checkpoints_and_scope_bounded_stabilize() {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-goal-update-portfolio-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".to_string()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ceo = ha_types::DEFAULT_CEO_AGENT_KEY;

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "CEO 多目标统筹会话".to_string(),
                directive: "统筹多工作区并行需求与本机稳定性".to_string(),
                project_id: Some("global".to_string()),
                creator_id: Some("user".to_string()),
                initial_owner: Some(ceo.to_string()),
                agent_key: Some(ceo.to_string()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .expect("create ceo task");
    let tid = created.snapshot.task_id.clone();

    // 1. Mount Goal A and Goal B via dynamic buoy without mutating frozen base directive
    for (gid, status, linked, text) in [
        ("A", "active", json!(["ticket-ws1-a"]), "完成工作区 Alpha 登录重构"),
        ("goal:B", "waiting", json!(["ticket-ws2-b"]), "推进工作区 Beta 压测基线"),
    ] {
        let call = mk_call(
            &format!("ug-{gid}"),
            "task.op",
            json!({
                "action": "update_goal",
                "mode": "append",
                "goalId": gid,
                "goalStatus": status,
                "linkedTaskIds": linked,
                "goal": text,
            }),
        );
        let lowered =
            ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&call).expect("lower");
        let cur_snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");
        let res = rt
            .handle_kernel_tool(&tid, &cur_snap, ceo, &lowered, &[])
            .await
            .expect("dispatch update_goal");
        assert!(res.ok, "portfolio update_goal failed: {}", res.output);
    }

    // Scoped replace on goal:B must NOT overwrite goal:A or emit global full-pivot warning
    let replace_b = mk_call(
        "ug-replace-b",
        "task.op",
        json!({
            "action": "update_goal",
            "mode": "replace",
            "goalId": "goal:B",
            "goalStatus": "active",
            "goal": "推进工作区 Beta 压测基线并导出火焰图",
        }),
    );
    let lowered_b =
        ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&replace_b).expect("lower b");
    let snap_before_b = rt.store.rebuild_task_snapshot(&tid).expect("snap before b");
    let res_b = rt
        .handle_kernel_tool(&tid, &snap_before_b, ceo, &lowered_b, &[])
        .await
        .expect("replace goal:B");
    assert!(res_b.ok);
    let receipt_b: Value = serde_json::from_str(&res_b.output).expect("receipt_b json");
    assert!(
        receipt_b.get("pivotReviewAdvisory").is_none(),
        "scoped goalId replace must not trigger global pivot advisory"
    );
    assert_eq!(
        receipt_b["activePortfolioGoals"],
        json!(["goal:A", "goal:B"])
    );

    // 2. Save tagged checkpoints for Task A and Task B, then search `tags=["goal:A", "goal:B"]` sorted chronologically (`sort="asc"`)
    for (idx, gid, title, conclusion) in [
        (1, "goal:A", "Alpha 登录态切流", "Alpha Ticket 已派发并完成首轮核验"),
        (2, "goal:B", "Beta 压测火焰图采集", "Beta 压测 P99 达标"),
    ] {
        let save_call = mk_call(
            &format!("ckpt-save-{idx}"),
            "checkpoint.op",
            json!({
                "action": "save",
                "title": title,
                "conclusion": conclusion,
                "goalId": gid,
                "tags": [gid, format!("phase-{idx}")],
                "verifiedFacts": [conclusion],
            }),
        );
        let lowered_save =
            ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&save_call)
                .expect("lower save");
        let cur_snap = rt.store.rebuild_task_snapshot(&tid).expect("snap before save");
        let save_res = rt
            .handle_kernel_tool(&tid, &cur_snap, ceo, &lowered_save, &[])
            .await
            .expect("save ckpt");
        assert!(save_res.ok, "checkpoint.save failed: {}", save_res.output);
    }

    let search_ab = mk_call(
        "ckpt-search-ab",
        "checkpoint.op",
        json!({
            "action": "search",
            "tags": ["A", "B"],
            "sort": "asc",
        }),
    );
    let lowered_search =
        ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&search_ab)
            .expect("lower search");
    let snap_after_saves = rt.store.rebuild_task_snapshot(&tid).expect("snap after saves");
    let search_res = rt
        .handle_kernel_tool(&tid, &snap_after_saves, ceo, &lowered_search, &[])
        .await
        .expect("search ckpts");
    assert!(search_res.ok);
    let search_json: Value = serde_json::from_str(&search_res.output).expect("search json");
    assert_eq!(search_json["count"], 2);
    let arr = search_json["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(arr[0]["title"], "Alpha 登录态切流");
    assert_eq!(arr[1]["title"], "Beta 压测火焰图采集");

    // 3. Reversible cluster.stabilize obeys Big-Manager (CEO) vs Small-Manager (Explicit) Scope boundary
    let ceo_power = mk_call(
        "stab-ceo",
        "cluster.stabilize",
        json!({ "action": "set_power_mode", "tier": "low_power", "reason": "test_overload" }),
    );
    let ceo_stab_res = rt
        .handle_kernel_tool(&tid, &snap_after_saves, ceo, &ceo_power, &[])
        .await
        .expect("ceo set_power_mode");
    assert!(ceo_stab_res.ok, "CEO must govern host power tier: {}", ceo_stab_res.output);

    let mut exp_snap = snap_after_saves.clone();
    exp_snap.project_id = Some("proj-alpha".into());
    let exp_denied = rt
        .handle_kernel_tool(&tid, &exp_snap, "proj-alpha:explicit", &ceo_power, &[])
        .await
        .expect("explicit set_power_mode");
    assert!(
        !exp_denied.ok && exp_denied.output.contains("Scope"),
        "Small Manager (:explicit) must not mutate global host power mode across workspaces"
    );

    // 4. Close completed task with semantic tags -> slim cold RAM snapshot -> verify search still finds it via onlyCompleted=true & status:completed!
    let close_call = mk_call(
        "close-ceo",
        "task.op",
        json!({
            "action": "close",
            "outcome": "succeeded",
            "summary": "Alpha 登录与 Beta 压测双任务圆满收口",
            "userReply": "Alpha 登录重构与 Beta 压测均已完成验收。",
            "needsUserCorrection": false,
            "goalId": "goal:B",
            "tags": ["oauth-login", "perf-flamegraph"],
            "learned": "火焰图采样窗口设为 30s 最稳定",
        }),
    );
    let lowered_close =
        ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&close_call)
            .expect("lower close");
    let snap_before_close = rt.store.rebuild_task_snapshot(&tid).expect("snap before close");
    let close_res = rt
        .handle_kernel_tool(&tid, &snap_before_close, ceo, &lowered_close, &[])
        .await
        .expect("close task");
    assert!(close_res.ok, "task.close failed: {}", close_res.output);

    // Simulate non-main / cold task RAM slimming (`checkpoints` vector cleared, only `checkpoint` retained)
    {
        let mut closed_snap = rt.store.rebuild_task_snapshot(&tid).expect("closed snap");
        closed_snap.checkpoints.clear();
        rt.cache_task_snapshot(&tid, closed_snap);
    }

    let search_completed = mk_call(
        "search-completed",
        "checkpoint.op",
        json!({
            "action": "search",
            "onlyCompleted": true,
            "tags": ["oauth-login", "status:completed"],
            "tagMatch": "all",
        }),
    );
    let lowered_completed =
        ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&search_completed)
            .expect("lower search completed");
    let latest_closed_snap = rt.get_task(&tid).expect("get closed task").snapshot;
    assert!(
        latest_closed_snap.checkpoints.is_empty(),
        "precondition: cold slimmed task has empty RAM checkpoints vec"
    );
    let comp_res = rt
        .handle_kernel_tool(&tid, &latest_closed_snap, ceo, &lowered_completed, &[])
        .await
        .expect("search completed");
    assert!(comp_res.ok);
    let comp_json: Value = serde_json::from_str(&comp_res.output).expect("comp search json");
    assert_eq!(comp_json["count"], 1, "slimmed completed task must remain searchable: {comp_json}");
    assert_eq!(comp_json["checkpoints"][0]["isTaskCompleted"], true);
    assert_eq!(
        comp_json["checkpoints"][0]["learned"],
        "火焰图采样窗口设为 30s 最稳定"
    );

    drop(std::fs::remove_dir_all(&dir));
}
