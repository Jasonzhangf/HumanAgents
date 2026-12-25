//! Batch 4 duplicate helper consolidation audit.
//!
//! Locks single ownership of shared CLI flag readers in `ha-config` and removes
//! the redundant AGY/Pi session-scope alias wrappers in favor of the common
//! `should_use_agent_cli_session_scope` operator.

const CLI_FLAG_TABLE: &str = include_str!("../../ha-config/src/cli_flag_table.rs");
const CLI_CLIENT: &str = include_str!("../../ha-server/src/cli_client.rs");
const STREAM_FOLD_OP: &str = include_str!("../../ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs");
const PI_CLI_OP: &str = include_str!("../../ha-operators/src/pi_cli_op.rs");
const CLI_BACKEND_OP: &str = include_str!("../../ha-operators/src/cli_backend_op.rs");
const AGY_CLI_ARGS: &str = include_str!("../../ha-plugins/src/agy_backend/cli_args.rs");
const PI_CLI_ARGS: &str = include_str!("../../ha-plugins/src/pi_backend/cli_args.rs");

#[test]
fn batch4_shared_cli_flags_and_session_scope_helpers_have_single_owners() {
    assert!(CLI_FLAG_TABLE.contains("pub fn read_flag("));
    assert!(CLI_FLAG_TABLE.contains("pub fn read_multi_flag("));
    assert!(CLI_FLAG_TABLE.contains("pub fn has_flag("));
    assert!(CLI_FLAG_TABLE.contains("pub fn read_project_flag("));

    assert!(!CLI_CLIENT.contains("fn read_flag("));
    assert!(!CLI_CLIENT.contains("fn read_multi_flag("));
    assert!(!CLI_CLIENT.contains("fn has_flag("));
    assert!(!CLI_CLIENT.contains("fn read_project_flag("));
    assert!(CLI_CLIENT.contains("read_project_flag(args)"));

    assert!(!STREAM_FOLD_OP.contains("pub fn should_use_agent_agy_session_scope("));
    assert!(!PI_CLI_OP.contains("pub fn should_use_agent_pi_session_scope("));
    assert!(CLI_BACKEND_OP.contains("pub fn should_use_agent_cli_session_scope("));

    assert!(!AGY_CLI_ARGS.contains("should_use_agent_agy_session_scope"));
    assert!(AGY_CLI_ARGS.contains("pub fn resolve_agy_session_scope"));
    assert!(AGY_CLI_ARGS.contains("resolve_ext_cli_session_scope("));
    assert!(!PI_CLI_ARGS.contains("should_use_agent_pi_session_scope"));
    assert!(PI_CLI_ARGS.contains("pub fn resolve_pi_session_scope"));
    assert!(PI_CLI_ARGS.contains("resolve_ext_cli_session_scope("));
}
