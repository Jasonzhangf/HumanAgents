use std::path::Path;

fn read_file(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .unwrap_or_else(|err| panic!("read {rel}: {err}"))
}

#[test]
fn ontology_sealed_mint_and_into_parts_use_shared_macros() {
    for (rel, pairs) in [
        (
            "src/ontology/mod.rs",
            &[
                (
                    "AdmittedWorkspaceCreateInput",
                    "AdmittedWorkspaceCreateInput",
                ),
                (
                    "ValidatedCloseTurnOwnershipInput",
                    "ValidatedCloseTurnOwnershipInput",
                ),
                (
                    "AdjudicatedCloseTurnConservationInput",
                    "AdjudicatedCloseTurnConservationInput",
                ),
                ("AdmittedCloseTurnInput", "AdmittedCloseTurnInput"),
            ][..],
        ),
        (
            "src/ontology/s11_projection.rs",
            &[
                (
                    "ValidatedBoardProjectionScopeInput",
                    "ValidatedBoardProjectionScopeInput",
                ),
                (
                    "AdmittedBoardProjectionInput",
                    "AdmittedBoardProjectionInput",
                ),
                ("ValidatedBugViewInput", "ValidatedBugViewInput"),
                (
                    "AdmittedBugViewProjectionInput",
                    "AdmittedBugViewProjectionInput",
                ),
            ][..],
        ),
        (
            "src/ontology/s4_execution.rs",
            &[
                ("AdmittedTaskCreateInput", "TaskCreateParts"),
                ("AdmittedTaskWakeupInput", "TaskWakeupParts"),
                ("AdmittedTaskMutationInput", "TaskMutationParts"),
            ][..],
        ),
    ] {
        let source = read_file(rel);
        assert!(
            !source.contains("pub fn mint(_seal: SubjectMintSeal, input:"),
            "{rel} must not hand-write duplicate single-input mint constructor"
        );
        for (input_ty, parts_ty) in pairs {
            let mint_macro = format!("sealed_mint_fn!({input_ty}");
            let parts_macro = format!("sealed_into_parts_fn!({parts_ty}");
            assert!(
                source.contains(&mint_macro),
                "{rel} must use shared macro: {mint_macro}"
            );
            assert!(
                source.contains(&parts_macro),
                "{rel} must use shared macro: {parts_macro}"
            );
            let manual_parts = format!("pub fn into_parts(self) -> {parts_ty}");
            assert!(
                !source.contains(&manual_parts),
                "{rel} must not hand-write duplicate into_parts projection: {manual_parts}"
            );
        }
    }
}
