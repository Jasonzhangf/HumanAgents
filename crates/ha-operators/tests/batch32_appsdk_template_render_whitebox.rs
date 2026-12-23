use pipeline_runtime::operators::parse_gate::render_template;

#[test]
fn appsdk_template_renderer_is_pinned_and_single_pass() {
    assert_eq!(
        render_template("role={role} body={body}", &[("role", "r1"), ("body", "{role}")]),
        Ok("role=r1 body={role}".to_string())
    );
    assert_eq!(
        render_template("{a}", &[("a", "1"), ("a", "2")]),
        Err("PARSE_TEMPLATE_DUPLICATE_KEY")
    );
}

#[test]
fn humanagent_template_expansions_delegate_to_appsdk_renderer() {
    let policies = include_str!("../src/runtime_policy_tables.rs");
    assert!(policies.contains("parse_gate::render_template"));
    assert!(!policies.contains("expand_template_placeholders"));
    assert!(!policies.contains(".replace(\"{id}\", id)"));
    assert!(!policies.contains(".replace(\"{device}\""));
    assert!(!policies.contains(".replace(\"{task_id}\""));

    let task_fsm = include_str!("../src/fsm/task_fsm_op.rs");
    assert!(task_fsm.contains("parse_gate::render_template"));
    assert!(!task_fsm.contains(".replace(\"{task_id}\""));
}

#[test]
fn server_daemon_permission_message_delegates_to_appsdk_renderer() {
    let server = include_str!("../../../crates/ha-server/src/daemon/service_install.rs");
    assert!(server.contains("parse_gate::render_template"));
    assert!(!server.contains(".replace(\"{target}\""));
}
