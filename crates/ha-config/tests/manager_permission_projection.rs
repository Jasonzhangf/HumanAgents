use ha_config::{export_global_operation_catalog_json, lookup_op_contract, RoleSurfaceMask};

#[test]
fn manager_delivery_tools_project_to_each_supported_role_without_expanding_children() {
    for operation in ["task.accept", "task.reject"] {
        let contract = lookup_op_contract(operation).expect("registered manager operation");
        assert!(contract.roles.contains(RoleSurfaceMask::CEO));
        assert!(contract.roles.contains(RoleSurfaceMask::EXPLICIT));
        assert!(contract.roles.contains(RoleSurfaceMask::IMPLICIT));
        assert!(!contract.roles.contains(RoleSurfaceMask::SUB_WORKER));
        assert!(!contract.roles.contains(RoleSurfaceMask::SUB_REVIEWER));
    }

    let operation_catalog = export_global_operation_catalog_json();
    for operation in ["task.accept", "task.reject"] {
        let catalog_row = operation_catalog["agent"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == operation)
            .expect("manager operation in exported catalog");
        assert_eq!(catalog_row["actor"], "explicit");
        assert_eq!(catalog_row["additionalActors"], serde_json::json!(["implicit"]));
    }
}
