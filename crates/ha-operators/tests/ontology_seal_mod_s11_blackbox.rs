use ha_operators::subjects::{
    s11_projection::{
        s11_board_projection, s11_bug_view_projection,
    },
    s1_governance::{
        s1_policy_governance, s1_workspace_create, DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
        DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
    },
    s2_archive::{s2_bug_create, BugCreateRequest, DEFAULT_S2_BUG_CREATE_POLICY_TABLE},
    s3_commitment::{
        s3_ticket_create_admission, TicketDispatchRequest, TicketDispatchRequestInput,
        TicketKindArchiveFacts, DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
    },
};
use ha_types::{
    BoardProjectionContext, BoardProjectionMode, BoardProjectionRequest, BugKind,
    BugViewProjectionContext, BugViewProjectionRequest, ConsoleAgentRole, PolicyActionKind,
    PolicyMutationRequest, PolicyScope, WorkspaceCreateRequest,
};
use pipeline_runtime::ontology::CompositeChip;
use std::fs;
use std::path::Path;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn mod_and_s11_producer_chips_emit_sealed_proofs() {
    // 1. Verify sealed structs in mod.rs and s11_projection.rs require SubjectMintSeal mint().
    let mod_src =
        fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/mod.rs")).unwrap();
    let s11_src =
        fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/s11_projection.rs"))
            .unwrap();
    for (label, src, name) in [
        ("mod.rs", mod_src.as_str(), "ValidatedPolicyScope"),
        ("mod.rs", mod_src.as_str(), "AuthorizedPolicyScope"),
        ("mod.rs", mod_src.as_str(), "AuthorizedPolicyPlan"),
        ("mod.rs", mod_src.as_str(), "ValidatedWorkspaceRole"),
        ("mod.rs", mod_src.as_str(), "AdmittedWorkspaceCreate"),
        ("mod.rs", mod_src.as_str(), "AdmittedBugCreate"),
        ("mod.rs", mod_src.as_str(), "AdmittedBugTransition"),
        ("mod.rs", mod_src.as_str(), "AdmittedBugDispatch"),
        ("mod.rs", mod_src.as_str(), "AdmittedTicketDispatch"),
        ("mod.rs", mod_src.as_str(), "AdmittedTicketSettlement"),
        ("mod.rs", mod_src.as_str(), "ValidatedCloseTurnOwnership"),
        ("mod.rs", mod_src.as_str(), "AdjudicatedCloseTurnConservation"),
        ("mod.rs", mod_src.as_str(), "AdmittedCloseTurn"),
        ("s11_projection.rs", s11_src.as_str(), "AuthoritativeStatusProjection"),
        ("s11_projection.rs", s11_src.as_str(), "ValidatedBoardProjectionScope"),
        ("s11_projection.rs", s11_src.as_str(), "AdmittedBoardProjection"),
        ("s11_projection.rs", s11_src.as_str(), "ValidatedBugViewInputs"),
        ("s11_projection.rs", s11_src.as_str(), "AdmittedBugViewProjection"),
    ] {
        let impl_marker = format!("impl {name} {{");
        let start = src
            .find(&impl_marker)
            .unwrap_or_else(|| panic!("{label}: missing `{impl_marker}`"));
        let block_end = src[start..]
            .find("\n}\n")
            .map(|offset| start + offset)
            .unwrap_or(src.len());
        let impl_block = &src[start..block_end];
        let explicit_mint =
            impl_block.contains("pub fn mint(") && impl_block.contains("SubjectMintSeal");
        let macro_mint = impl_block.contains("sealed_mint_fn!(");
        assert!(
            explicit_mint || macro_mint,
            "{label}: `{name}` must expose a sealed mint constructor"
        );
    }

    // 2. S1 policy governance chip emits sealed AuthorizedPolicyPlan.
    let policy_plan = s1_policy_governance()
        .run(
            &DEFAULT_S1_POLICY_GOVERNANCE_TABLE,
            PolicyMutationRequest::new(
                ConsoleAgentRole::Ceo,
                None,
                "global",
                None,
                "update_policy",
            ),
        )
        .expect("s1_policy_governance");
    let debug_plan = format!("{policy_plan:?}");
    assert!(debug_plan.contains("UpdatePolicy"));
    assert!(debug_plan.contains("UpdatePolicy"));
    let _ = (PolicyActionKind::UpdatePolicy, PolicyScope::Global);

    // 3. S1 workspace create chip emits sealed AdmittedWorkspaceCreate.
    let ws = s1_workspace_create()
        .run(
            &DEFAULT_S1_WORKSPACE_CREATE_POLICY_TABLE,
            WorkspaceCreateRequest {
                can_manage_global_workspace: true,
                ceo_agent_key: "global:ceo".into(),
                raw_cwd: "/Volumes/extension/code/demo".into(),
                name: "demo".into(),
                project_name: Some(Box::new("demo".into())),
                create_if_missing: false,
                machine_id: None,
                machine_name: None,
                is_inside_data_root: false,
                data_root_display: "~/.humanagent".into(),
                path_exists: true,
                path_is_dir: true,
            },
        )
        .expect("s1_workspace_create");
    assert!(format!("{ws:?}").contains("demo"));

    // 4. S2 bug create chip emits sealed AdmittedBugCreate.
    let bug = s2_bug_create()
        .run(
            &DEFAULT_S2_BUG_CREATE_POLICY_TABLE,
            BugCreateRequest {
                project_id: None,
                project_exists: true,
                kind: BugKind::Bug,
                title: "Sealed proof regression check".into(),
                description: "desc".into(),
                severity: Some("p1".into()),
                created_by: "global:ceo".into(),
            },
        )
        .expect("s2_bug_create");
    assert!(format!("{bug:?}").contains("Sealed proof regression check"));

    // 5. S3 ticket create admission chip emits sealed AdmittedTicketDispatch.
    let tkt = s3_ticket_create_admission()
        .run(
            &DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
            TicketDispatchRequest::new(TicketDispatchRequestInput {
                target_project_id: "proj-target",
                from_agent_key: "global:ceo",
                requested_assignee: Some("proj-target:explicit"),
                title: "Cross-project seal check",
                description: "verify sealed ticket dispatch",
                kind_archive: TicketKindArchiveFacts::Raw {
                    raw_kind: "simple".into(),
                    resolved_bug_facts: vec![],
                    missing_bug_ids: vec![],
                },
            }),
        )
        .expect("s3_ticket_create_admission");
    assert!(format!("{tkt:?}").contains("proj-target:explicit"));

    // 6. S11 board projection emits sealed AdmittedBoardProjection + AuthoritativeStatusProjection.
    let board = s11_board_projection()
        .run(
            &BoardProjectionContext {
                tasks_version: 7,
                known_project_ids: vec!["global".into()],
                known_agent_keys: vec!["global:ceo".into()],
                caller_agent_key: "global:ceo".into(),
                ..Default::default()
            },
            BoardProjectionRequest {
                mode: BoardProjectionMode::AuthoritativeStatus,
                boot_check: false,
                include_tickets: false,
                history_limit: None,
                history_offset: 0,
                done_limit: None,
                done_offset: 0,
                deliverables_limit: None,
            },
        )
        .expect("s11_board_projection");
    assert!(format!("{board:?}").contains("tasks_version: 7"));

    // 7. S11 bug view projection emits sealed AdmittedBugViewProjection.
    let bv = s11_bug_view_projection()
        .run(
            &BugViewProjectionContext::default(),
            BugViewProjectionRequest {
                project_id: None,
                status_group: None,
                query: "",
                limit: Some(10),
                offset: 0,
                kind_filter: None,
                include_closed: false,
            },
        )
        .expect("s11_bug_view_projection");
    assert!(format!("{bv:?}").contains("total_matched: 0"));
}
