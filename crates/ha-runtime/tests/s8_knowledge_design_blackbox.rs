//! Public blackbox tests for S8 Knowledge & Design (`S8_MEMORY_SETTLEMENT` + `S8_DESIGN_ADMISSION`).
//!
//! Verifies end-to-end:
//! - Memory approval/rejection settlement across `ErpSkill`, `ProjectMemory`, meta-reflection,
//!   non-human approval guard, and missing entry handling via `resolve_pending_memory` and
//!   `settle_memory_via_chip`;
//! - Collaborative design session admission (`Ready -> Running -> Stopped -> Approved -> Revise`)
//!   with draft validation and `designs/` single-owner deliverable persistence via
//!   `transition_design_via_chip` and `finalize_design_via_chip`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::DesignOp;
use ha_runtime::subjects::s8_knowledge_design::{
    finalize_design_via_chip, settle_memory_via_chip, transition_design_via_chip,
};
use ha_runtime::KernelRuntime;
use ha_types::{
    DesignCreateInput, DesignParticipant, DesignSessionStatus, MemoryApprovalStatus,
    MemorySettlementTarget, MemoryTargetScope, DEFAULT_GLOBAL_PROJECT_ID,
};
use std::path::PathBuf;
use std::sync::Arc;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn s8_memory_settlement_handles_erp_standard_meta_and_missing_end_to_end() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s8-mem-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = Arc::new(KernelRuntime::new(cfg, true));
    let ws = rt.create_workspace("s8-mem-proj", ws_dir.to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();

    // Seed an ERP skill document so `erp_skill` settlement updates it on approval.
    let skill_path = dir
        .join("skills")
        .join("internal-collaboration-ticket")
        .join("SKILL.md");
    std::fs::create_dir_all(skill_path.parent().unwrap()).unwrap();
    std::fs::write(&skill_path, "# internal-collaboration-ticket\n\nBase content.\n").unwrap();

    // 1. Propose ERP skill improvement -> non-human approve must fail -> human approve syncs both
    //    `erp-improvements.md` and `SKILL.md` -> human reject cleans both and sets trackReflection.
    let erp_entry = rt.propose_memory_for_approval_with_skill(
        MemoryTargetScope::ErpSkill,
        Some(&proj_id),
        None,
        "禁止使用模糊任务类型",
        "所有工程任务必须明确 taskKind 与 bugIds。",
        Some("internal-collaboration-ticket"),
    );

    let non_human_err = settle_memory_via_chip(&rt, &erp_entry.id, true, false).unwrap_err();
    assert!(
        non_human_err.to_string().contains("人类终审"),
        "{non_human_err}"
    );
    assert!(
        !std::fs::read_to_string(&skill_path)
            .unwrap()
            .contains(&erp_entry.id),
        "rejected non-human approval must not mutate SKILL.md"
    );

    assert!(rt.resolve_pending_memory(&erp_entry.id, true));
    let skill_after_approve = std::fs::read_to_string(&skill_path).unwrap();
    assert!(skill_after_approve.contains(&erp_entry.id));
    assert!(skill_after_approve.contains("禁止使用模糊任务类型"));
    let erp_ledger = std::fs::read_to_string(dir.join("memory").join("erp-improvements.md")).unwrap();
    assert!(erp_ledger.contains(&erp_entry.id));

    // Re-approving an already approved entry fails closed.
    assert!(!rt.resolve_pending_memory(&erp_entry.id, true));

    // Rejecting/revoking the approved ERP skill entry strips both docs.
    let erp_revoked = settle_memory_via_chip(&rt, &erp_entry.id, false, true).unwrap();
    assert_eq!(erp_revoked.target, MemorySettlementTarget::ErpSkillLedger);
    assert_eq!(erp_revoked.next_status, MemoryApprovalStatus::Removed);
    assert!(erp_revoked.track_reflection);
    assert!(!std::fs::read_to_string(&skill_path)
        .unwrap()
        .contains(&erp_entry.id));
    assert!(!std::fs::read_to_string(dir.join("memory").join("erp-improvements.md"))
        .unwrap()
        .contains(&erp_entry.id));

    // 2. Standard project memory proposal -> approve writes project doc -> reject removes it.
    let std_entry = rt.propose_memory_for_approval(
        MemoryTargetScope::ProjectMemory,
        Some(&proj_id),
        None,
        "S8 单一存储归属",
        "memory/ 唯一拥有 pending.jsonl 与 MEMORY.md 持久化。",
    );
    let std_approved = settle_memory_via_chip(&rt, &std_entry.id, true, true).unwrap();
    assert_eq!(std_approved.target, MemorySettlementTarget::StandardMemoryDoc);
    assert_eq!(std_approved.ledger_event_kind, "memory.approved");
    assert!(!std_approved.track_reflection);
    let proj_doc = std::fs::read_to_string(&std_entry.target_file).unwrap();
    assert!(proj_doc.contains(&std_entry.id));
    assert!(rt.build_memory_context_prompt(Some(&proj_id)).contains("[已审批]"));

    assert!(rt.resolve_pending_memory(&std_entry.id, false));
    assert!(!std::fs::read_to_string(&std_entry.target_file)
        .unwrap()
        .contains(&std_entry.id));

    // Regular rejections above set `trackReflection: true` and trigger one reflection task.
    assert!(
        rt.trigger_rejection_habit_reflection().is_some(),
        "regular rejections must advance the reflection queue"
    );

    // 3. Meta-reflection rejection must NOT mark `trackReflection` or trigger recursive reflection.
    let meta_entry = rt.propose_memory_for_approval(
        MemoryTargetScope::UserPreference,
        Some(DEFAULT_GLOBAL_PROJECT_ID),
        None,
        "用户对记忆 Agent 的筛选习惯：禁止流水账",
        "仅保留长期可复用的规则。",
    );
    let meta_rejected = settle_memory_via_chip(&rt, &meta_entry.id, false, true).unwrap();
    assert!(meta_rejected.is_meta_reflection);
    assert!(!meta_rejected.track_reflection);
    assert!(rt.trigger_rejection_habit_reflection().is_none());

    // 4. Missing memory ID settles with `SkipMissing` without error.
    let missing_settled = settle_memory_via_chip(&rt, "mem-does-not-exist", false, true).unwrap();
    assert_eq!(missing_settled.target, MemorySettlementTarget::SkipMissing);
    assert_eq!(missing_settled.ledger_event_kind, "memory.removed");
    assert!(missing_settled.track_reflection);
}

#[tokio::test]
async fn s8_design_admission_enforces_fsm_draft_guard_and_final_deliverable() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s8-design-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = Arc::new(KernelRuntime::new(cfg, true));
    let ws = rt.create_workspace("s8-design-proj", ws_dir.to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();

    let created = rt
        .create_design_session(DesignCreateInput {
            project_id: proj_id.clone(),
            title: Some("S8 Knowledge & Design 架构方案".into()),
            goal: "验证 S8_DESIGN_ADMISSION 状态机与单主文档定稿流转。".into(),
            participants: vec![
                DesignParticipant {
                    id: "arch".into(),
                    name: "Architect".into(),
                    provider_id: "fake".into(),
                    model: "fake-model".into(),
                    effort: None,
                },
                DesignParticipant {
                    id: "rev1".into(),
                    name: "Reviewer 1".into(),
                    provider_id: "fake".into(),
                    model: "fake-model".into(),
                    effort: None,
                },
                DesignParticipant {
                    id: "rev2".into(),
                    name: "Reviewer 2".into(),
                    provider_id: "fake".into(),
                    model: "fake-model".into(),
                    effort: None,
                },
            ],
            round_budget: Some(2),
            auto_start: Some(false),
            seed_docs: Vec::new(),
        })
        .unwrap();
    assert_eq!(created.status, DesignSessionStatus::Ready);

    // 1. Approving without a draft fails at both FSM guard and finalize entrypoint.
    let no_draft_err = transition_design_via_chip(
        &rt,
        &created.design_id,
        DesignOp::Approve,
        false,
        "should deny".into(),
    )
    .unwrap_err();
    assert!(no_draft_err.to_string().contains("草稿"), "{no_draft_err}");
    assert!(finalize_design_via_chip(&rt, &created.design_id).is_err());

    // 2. Start (`Ready -> Running`) then Stop (`Running -> Stopped`).
    let (running, started_admitted) = transition_design_via_chip(
        &rt,
        &created.design_id,
        DesignOp::Start,
        false,
        "启动第 1 轮".into(),
    )
    .unwrap();
    assert_eq!(running.status, DesignSessionStatus::Running);
    assert_eq!(started_admitted.event_type, "design.updated");
    assert!(started_admitted.clears_active_holder);

    // Deleting a running session is rejected by `S8_DESIGN_ADMISSION`, while `delete_design_session`
    // auto-stops first cleanly. Here we test `Stop` via chip explicitly.
    let (stopped, stopped_admitted) = transition_design_via_chip(
        &rt,
        &created.design_id,
        DesignOp::Stop,
        false,
        "人工暂停".into(),
    )
    .unwrap();
    assert_eq!(stopped.status, DesignSessionStatus::Stopped);
    assert_eq!(stopped_admitted.event_type, "design.updated");

    // 3. Materialize shared `design.md` draft and finalize via `S8_DESIGN_ADMISSION`.
    let doc_path = created.doc_path.as_deref().unwrap();
    std::fs::write(doc_path, "# S8 Design\n\nTyped domain ports + pure operators.\n").unwrap();

    let finalized = finalize_design_via_chip(&rt, &created.design_id).unwrap();
    assert_eq!(finalized.status, DesignSessionStatus::Approved);
    let final_path = finalized.final_design_path.as_deref().unwrap();
    assert!(std::fs::read_to_string(final_path)
        .unwrap()
        .contains("Typed domain ports + pure operators."));

    // 4. Revising an approved session transitions `Approved -> Running`.
    let (revised, revised_admitted) = transition_design_via_chip(
        &rt,
        &created.design_id,
        DesignOp::Revise,
        true,
        "开启修订轮次".into(),
    )
    .unwrap();
    assert_eq!(revised.status, DesignSessionStatus::Running);
    assert_eq!(revised_admitted.event_type, "design.updated");

    // 5. Deleting a running session auto-stops via `S8_DESIGN_ADMISSION` and cleans up disk state.
    rt.delete_design_session(&created.design_id).unwrap();
    assert!(rt.get_design_session(&created.design_id).is_err());
}
