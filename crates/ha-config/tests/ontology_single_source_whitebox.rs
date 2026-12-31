use ha_config::{
    export_ontology_schema_json, ha_ontology, HA_OBJECT_RULES, HA_RELATION_RULES,
    ONTOLOGY_OBJECTS_TABLE, ONTOLOGY_RELATIONS_TABLE,
};

#[test]
fn object_and_relation_tables_are_the_single_ontology_source() {
    assert_eq!(HA_OBJECT_RULES.len(), ONTOLOGY_OBJECTS_TABLE.len());
    assert_eq!(HA_RELATION_RULES.len(), ONTOLOGY_RELATIONS_TABLE.len());

    let exported = export_ontology_schema_json();
    let objects = exported["objects"].as_array().expect("objects array");
    let relations = exported["relations"].as_array().expect("relations array");
    assert_eq!(objects.len(), HA_OBJECT_RULES.len());
    assert_eq!(relations.len(), HA_RELATION_RULES.len());

    let board = HA_OBJECT_RULES
        .iter()
        .find(|rule| rule.object == "Board")
        .expect("Board ObjectRule must come from @table:objects");
    assert_eq!(
        board.authority_store,
        "~/.humanagent/swarm-boards/<root_task_id>.jsonl"
    );
    assert!(objects.iter().any(|row| row["object"] == "Board"));
    assert!(relations
        .iter()
        .any(|row| row["id"] == "workspace_owns_bug"));
    assert!(relations
        .iter()
        .any(|row| row["id"] == "task_projects_to_board"));
    assert!(ha_ontology().relation("Workspace", "owns", "Bug").is_ok());
    assert!(ha_ontology()
        .relation("Task", "projects_to", "Board")
        .is_ok());

    for (row, rule) in objects.iter().zip(HA_OBJECT_RULES.iter()) {
        assert_eq!(row["object"].as_str(), Some(rule.object));
        assert_eq!(row["idField"].as_str(), Some(rule.id_field));
        assert_eq!(row["owner"].as_str(), Some(rule.owner));
        assert_eq!(row["stateful"].as_bool(), Some(rule.stateful));
    }
}
