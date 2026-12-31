use ha_types::{CloseStopReason, ProjectScopeId};
use std::fs;
use std::path::Path;

#[test]
fn project_scope_id_serde_enforces_parse_mediation() {
    assert!(
        serde_json::from_str::<ProjectScopeId>(r#""""#).is_err(),
        "empty JSON string must be rejected by ProjectScopeId deserialization"
    );
    assert!(
        serde_json::from_str::<ProjectScopeId>(r#""   ""#).is_err(),
        "whitespace-only JSON string must be rejected by ProjectScopeId deserialization"
    );

    let parsed: ProjectScopeId = serde_json::from_str(r#""  proj-1 ""#)
        .expect("padded valid JSON string must deserialize via try_from");
    assert_eq!(parsed.as_str(), "proj-1");
    assert_eq!(
        serde_json::to_string(&parsed).expect("serialize ProjectScopeId"),
        r#""proj-1""#
    );
}

#[test]
fn close_stop_reason_parse_str_uses_declarative_wire_table() {
    let cases = [
        ("completed", Some(CloseStopReason::Completed)),
        ("  COMPLETED  ", Some(CloseStopReason::Completed)),
        ("blocked", Some(CloseStopReason::Blocked)),
        ("Blocked", Some(CloseStopReason::Blocked)),
        ("failed", Some(CloseStopReason::Failed)),
        ("cancelled", Some(CloseStopReason::Cancelled)),
        ("canceled", Some(CloseStopReason::Cancelled)),
        ("  CANCELED ", Some(CloseStopReason::Cancelled)),
        ("", None),
        ("   ", None),
        ("unknown", None),
    ];
    for (raw, expected) in cases {
        assert_eq!(
            CloseStopReason::parse_str(raw),
            expected,
            "unexpected CloseStopReason::parse_str({raw:?})"
        );
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ontology_src = fs::read_to_string(manifest_dir.join("src/ontology/mod.rs"))
        .expect("read ontology/mod.rs");
    assert!(
        ontology_src.contains("// @table:protocols id=ha_types.close_stop_reason_wire object=CloseStopReason direction=inbound protocol=close-stop-reason-wire"),
        "CloseStopReason wire table must declare @table:protocols"
    );
    assert!(
        ontology_src.contains("CLOSE_STOP_REASON_WIRE_TABLE"),
        "CloseStopReason::parse_str must be backed by CLOSE_STOP_REASON_WIRE_TABLE"
    );
    let delegates_to_table_lookup = ontology_src
        .contains("appsdk_table_engine::find_rule(CLOSE_STOP_REASON_WIRE_TABLE")
        || ontology_src.contains("find_alias_ci(\n            CLOSE_STOP_REASON_WIRE_TABLE")
        || ontology_src.contains("find_alias_ci(CLOSE_STOP_REASON_WIRE_TABLE");
    assert!(
        delegates_to_table_lookup,
        "CloseStopReason::parse_str must query CLOSE_STOP_REASON_WIRE_TABLE via appsdk_table_engine or shared table_match alias lookup"
    );

    let build_rs = fs::read_to_string(manifest_dir.join("build.rs")).expect("read build.rs");
    assert!(
        build_rs.contains("const ALLOWED_G12_TRANSPARENT_ONTOLOGY_STRUCTS: &[&str] = &[];"),
        "ALLOWED_G12_TRANSPARENT_ONTOLOGY_STRUCTS must be burned down to empty"
    );
    assert!(
        !build_rs.contains("ontology/mod.rs::CloseStopReason::parse_str"),
        "ontology/mod.rs::CloseStopReason::parse_str must be removed from G15 allowlist"
    );
}
