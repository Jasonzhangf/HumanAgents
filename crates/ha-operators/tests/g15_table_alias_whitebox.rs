use ha_operators::charter_op::{CharterStatus, CHARTER_STATUS_ALIAS_TABLE};

#[test]
fn charter_status_alias_table_is_declarative() {
    assert!(CHARTER_STATUS_ALIAS_TABLE.iter().any(|(alias, status)| {
        *alias == "default" && *status == CharterStatus::TemplateDefault
    }));
    assert_eq!(
        CharterStatus::parse_str(" DEFAULT "),
        Some(CharterStatus::TemplateDefault)
    );
}
