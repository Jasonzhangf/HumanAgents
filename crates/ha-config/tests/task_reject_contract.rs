use ha_config::lookup_op_contract;

#[test]
fn task_reject_documents_first_decision_and_replay_reason_rules() {
    let contract = lookup_op_contract("task.reject").expect("task.reject contract");
    let reason = contract
        .params
        .iter()
        .find(|param| param.name == "reason")
        .expect("reason parameter");

    // The schema stays optional because an idempotent replay may omit the reason. The first
    // decision path enforces presence before its CAS write.
    assert!(!reason.required);
    assert!(reason.desc.contains("Required for a first rejection"));
    assert!(reason.desc.contains("idempotently replaying the same recorded rejection tuple"));
    let full_doc = format!("{} {}", contract.description, contract.l2_guide);
    assert!(full_doc.contains("A first decision requires a reason"));
    assert!(full_doc.contains("reason may be omitted on that replay"));
}
