//! Whitebox regression tests confirming complete retirement of the legacy ERP skill-append lane:
//! - Legacy `"scope": "erp_skill"` rows in `pending.jsonl` are safely ignored during replay.
//! - `s8_memory_settlement` routes present entries to `StandardMemoryDoc` and missing entries to `SkipMissing`.

use ha_operators::memory_lifecycle_op::fold_pending_memory_journal;
use ha_operators::subjects::s8_knowledge_design::{
    s8_memory_settlement, MemorySettlementRequest, DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
};
use ha_types::{
    JournalEntry, MemoryApprovalStatus, MemoryEntry, MemorySettlementTarget, MemoryTargetScope,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::BTreeMap;

fn pending_entry(seq: u64, data: serde_json::Value) -> JournalEntry {
    let map: BTreeMap<String, serde_json::Value> = data
        .as_object()
        .expect("object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    JournalEntry {
        seq,
        ts: "2026-12-26T00:00:00Z".into(),
        kind: "memory.pending".into(),
        data: map,
    }
}

#[test]
fn fold_pending_memory_journal_skips_legacy_erp_skill_entries_safely() {
    let proj = fold_pending_memory_journal(vec![
        pending_entry(
            1,
            json!({
                "id": "mem-legacy-erp",
                "scope": "erp_skill",
                "projectId": "global",
                "targetSkill": "internal-tools",
                "title": "Legacy ERP item",
                "content": "Should be ignored cleanly",
                "targetFile": "/tmp/erp-improvements.md",
                "status": "pending",
                "approved": false,
                "createdAt": "2026-12-20T00:00:00Z"
            }),
        ),
        pending_entry(
            2,
            json!({
                "id": "mem-proj-1",
                "scope": "project_memory",
                "projectId": "proj-demo",
                "title": "Project invariant",
                "content": "Keep single writer",
                "targetFile": "/tmp/proj-demo.md",
                "status": "pending",
                "approved": false,
                "createdAt": "2026-12-26T00:00:00Z"
            }),
        ),
        pending_entry(
            3,
            json!({
                "id": "mem-pref-1",
                "scope": "user_preference",
                "projectId": "global",
                "targetSkill": null,
                "title": "User pref with legacy field",
                "content": "Prefer concise reports",
                "targetFile": "/tmp/user-preferences.md",
                "status": "pending",
                "approved": false,
                "createdAt": "2026-12-26T00:00:00Z"
            }),
        ),
    ]);

    let active = proj.into_active_memories(None);
    let ids: Vec<&str> = active.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["mem-proj-1", "mem-pref-1"]);
}

#[test]
fn s8_memory_settlement_routes_present_entries_to_standard_doc_and_missing_to_skip() {
    let entry = MemoryEntry {
        id: "mem-1".into(),
        scope: MemoryTargetScope::ProjectMemory,
        project_id: Some("proj-demo".into()),
        task_id: None,
        checkpoint_id: None,
        title: "Rule".into(),
        content: "Body".into(),
        target_file: "/tmp/proj-demo.md".into(),
        status: MemoryApprovalStatus::Pending,
        approved: false,
        created_at: "2026-12-26T00:00:00Z".into(),
        review_advice: None,
        is_meta_reflection: false,
    };

    let present = s8_memory_settlement()
        .run(
            &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
            MemorySettlementRequest {
                memory_id: "mem-1".into(),
                approved: true,
                is_human_actor: true,
                is_ceo_delegated: false,
                entry: Some(Box::new(entry)),
            },
        )
        .expect("present settlement");
    assert_eq!(present.target(), MemorySettlementTarget::StandardMemoryDoc);

    let missing = s8_memory_settlement()
        .run(
            &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
            MemorySettlementRequest {
                memory_id: "mem-missing".into(),
                approved: false,
                is_human_actor: true,
                is_ceo_delegated: false,
                entry: None,
            },
        )
        .expect("missing settlement");
    assert_eq!(missing.target(), MemorySettlementTarget::SkipMissing);
}
