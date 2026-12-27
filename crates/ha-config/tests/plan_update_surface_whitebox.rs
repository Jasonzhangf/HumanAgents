//! Whitebox regression test asserting `plan.update` stays Layer-2 inside the fixed 20-primitive
//! model surface while remaining reachable through compatible `task.op(action="plan")`, with
//! clear schema descriptions and positive prompt guidance.
//! Linked to `BUG-proj-787818a8-0191` and `BUG-proj-787818a8-0180`.

use ha_config::{
    compile_param_schema_for_mask, lookup_op_contract, RoleSurfaceMask,
};
use std::path::Path;

#[test]
fn plan_update_is_hot_exposed_to_all_roles_with_focus_and_steps_schema() {
    let row = lookup_op_contract("plan.update").expect("plan.update contract must exist");
    assert_eq!(
        row.hot_roles,
        RoleSurfaceMask::NONE,
        "`plan.update` must stay Layer-2 so the model surface remains the fixed 20 primitives"
    );
    assert!(
        !row.expose_to_model,
        "`plan.update` must not consume a model tool slot; use task.op(action=\"plan\")"
    );

    let all_roles = [
        RoleSurfaceMask::CEO,
        RoleSurfaceMask::EXPLICIT,
        RoleSurfaceMask::PATROL,
        RoleSurfaceMask::IMPLICIT,
        RoleSurfaceMask::MEMORY,
        RoleSurfaceMask::AUDITOR,
        RoleSurfaceMask::TECH_MASTER,
        RoleSurfaceMask::SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER,
        RoleSurfaceMask::SUB_TECH_MASTER,
        RoleSurfaceMask::DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY,
    ];
    for mask in all_roles {
        assert!(
            row.roles.contains(mask),
            "role mask {mask:?} must authorize `plan.update` for compat dispatch"
        );
        let schema = compile_param_schema_for_mask(row.params, mask);
        let props = schema["properties"].as_object().expect("schema properties");
        assert!(props.contains_key("focus"), "`plan.update` must expose `focus`");
        assert!(props.contains_key("steps"), "`plan.update` must expose `steps`");
        let step_desc = props["steps"]["description"].as_str().unwrap_or("");
        assert!(!step_desc.is_empty(), "`plan.update.steps` must have a description");
        let item_props = props["steps"]["items"]["properties"]
            .as_object()
            .expect("steps.items.properties");
        assert!(item_props.contains_key("title"));
        assert!(item_props.contains_key("status"));
        assert!(
            !item_props["title"]["description"].as_str().unwrap_or("").is_empty(),
            "`plan.update.steps[].title` must have a description"
        );
    }

    let task_op = lookup_op_contract("task.op").expect("task.op contract");
    let task_props = compile_param_schema_for_mask(task_op.params, RoleSurfaceMask::EXPLICIT)["properties"]
        .as_object()
        .cloned()
        .expect("task.op properties");
    assert!(
        task_props.contains_key("focus"),
        "compat `task.op(action=\"plan\")` must also expose `focus`"
    );
}

#[test]
fn prompts_encourage_live_plan_updates_without_broad_suppression() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core_identity = std::fs::read_to_string(manifest_dir.join("prompts/items/core_identity.md"))
        .expect("read core_identity.md");
    assert!(
        core_identity.contains("task.op(action=\"plan\""),
        "core_identity.md must positively guide agents to call `task.op(action=\"plan\")` on multi-step tasks"
    );

    let board_monitor =
        std::fs::read_to_string(manifest_dir.join("prompts/items/board_monitor_implicit.md"))
            .expect("read board_monitor_implicit.md");
    assert!(
        !board_monitor.contains("swarm.list` / `swarm.read` / `plan.update"),
        "board_monitor_implicit.md must not broadly discourage plan updates"
    );
}
