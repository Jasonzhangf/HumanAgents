use ha_types::{
    BugArchiveRef, DesignSessionRef, EscalationTargetRef, MemorySettlementRef, PatrolSweepRef,
    ProjectScopeId, TaskExecutionRef, TicketCommitmentRef,
};
use std::fs;
use std::path::Path;

#[test]
fn ontology_id_types_support_explicit_egress_surface() {
    let project = ProjectScopeId::parse("  proj-g14 ").expect("parse ProjectScopeId");
    assert_eq!(project.as_str(), "proj-g14");
    assert_eq!(project.as_ref(), "proj-g14");
    assert_eq!(project.to_string(), "proj-g14");
    assert_eq!(
        serde_json::to_string(&project).expect("serialize ProjectScopeId"),
        r#""proj-g14""#
    );

    let cases: [(String, String, String, String); 7] = [
        {
            let r = TaskExecutionRef::new("task-1", Some(project.clone())).expect("TaskExecutionRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
        {
            let r = DesignSessionRef::new("design-1", project.clone()).expect("DesignSessionRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
        {
            let r = MemorySettlementRef::new("mem-1", Some(project.clone())).expect("MemorySettlementRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
        {
            let r = EscalationTargetRef::new("esc-1", Some(project.clone())).expect("EscalationTargetRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
        {
            let r = PatrolSweepRef::new("sweep-1", Some(project.clone())).expect("PatrolSweepRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
        {
            let r = BugArchiveRef::new("bug-1", project.clone()).expect("BugArchiveRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
        {
            let r = TicketCommitmentRef::new("tkt-1", project).expect("TicketCommitmentRef");
            (r.as_str().to_string(), r.as_ref().to_string(), r.to_string(), serde_json::to_string(&r).expect("ser"))
        },
    ];

    let expected = [
        "task-1",
        "design-1",
        "mem-1",
        "esc-1",
        "sweep-1",
        "bug-1",
        "tkt-1",
    ];
    for ((as_str, as_ref, disp, json), want) in cases.iter().zip(expected.iter()) {
        assert_eq!(as_str, want);
        assert_eq!(as_ref, want);
        assert_eq!(disp, want);
        assert_eq!(json, &format!(r#""{want}""#));
    }
}

#[test]
fn g14_ratchets_are_burned_to_zero_and_boxed_ports_are_sealed() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let build_rs = fs::read_to_string(manifest_dir.join("build.rs")).expect("read build.rs");
    assert!(
        build_rs.contains("const ALLOWED_G14_DEREF_TYPES: &[&str] = &[];"),
        "ALLOWED_G14_DEREF_TYPES must be burned down to &[]"
    );
    assert!(
        build_rs.contains("const ALLOWED_G14_STR_REF_MACRO_TYPES: &[&str] = &[];"),
        "ALLOWED_G14_STR_REF_MACRO_TYPES must be burned down to &[]"
    );

    let mod_rs = fs::read_to_string(manifest_dir.join("src/ontology/mod.rs"))
        .expect("read ontology/mod.rs");
    assert!(
        !mod_rs.contains("impl Deref for ProjectScopeId"),
        "ProjectScopeId must not impl Deref"
    );
    assert!(
        !mod_rs.contains("impl From<ProjectScopeId> for String"),
        "ProjectScopeId must not impl From<ProjectScopeId> for String"
    );
    assert!(
        !mod_rs.contains("impl Deref for $ty"),
        "ontology str-ref macro must not impl Deref"
    );
    assert!(
        !mod_rs.contains("impl From<$ty> for String"),
        "ontology str-ref macro must not impl From<$ty> for String"
    );
    assert!(
        !mod_rs.contains("impl_ontology_str_ref!"),
        "legacy impl_ontology_str_ref! macro must be removed"
    );
    assert!(
        mod_rs.contains("pub struct CloseTurnRequest<'a>(Box<CloseTurnRequestBody<'a>>);"),
        "CloseTurnRequest inner Box must be private"
    );
    assert!(
        !mod_rs.contains("impl<'a> std::ops::Deref for CloseTurnRequest<'a>"),
        "CloseTurnRequest must not impl Deref"
    );
    assert!(
        mod_rs.contains("pub fn body(&self) -> &CloseTurnRequestBody<'a>"),
        "CloseTurnRequest must expose explicit .body() accessor"
    );

    let s11_rs = fs::read_to_string(manifest_dir.join("src/ontology/s11_projection.rs"))
        .expect("read ontology/s11_projection.rs");
    assert!(
        s11_rs.contains("pub struct DeadUpstreamAuditProjection(Box<DeadUpstreamAuditProjectionBody>);"),
        "DeadUpstreamAuditProjection inner Box must be private"
    );
    assert!(
        !s11_rs.contains("impl Deref for DeadUpstreamAuditProjection"),
        "DeadUpstreamAuditProjection must not impl Deref"
    );
    assert!(
        !s11_rs.contains("impl DerefMut for DeadUpstreamAuditProjection"),
        "DeadUpstreamAuditProjection must not impl DerefMut"
    );
    assert!(
        s11_rs.contains("pub fn body(&self) -> &DeadUpstreamAuditProjectionBody"),
        "DeadUpstreamAuditProjection must expose explicit .body() accessor"
    );
    assert!(
        s11_rs.contains("pub fn body_mut(&mut self) -> &mut DeadUpstreamAuditProjectionBody"),
        "DeadUpstreamAuditProjection must expose explicit .body_mut() accessor"
    );
}
