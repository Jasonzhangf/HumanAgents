//! Whitebox contract for BUG-proj-787818a8-0165: `lower_high_density_tool_call` must resolve
//! double-underscore mux aliases strictly from `HIGH_DENSITY_MUX_OPERATORS` (single source),
//! never from a hand-written name list.

use ha_operators::tool_ops::vdag_op::{
    is_high_density_mux_operator, lookup_high_density_mux_alias, normalize_high_density_mux_alias,
    HIGH_DENSITY_MUX_OPERATORS,
};
use std::fs;
use std::path::Path;

#[test]
fn vdag_op_declares_alias_lookup_derived_from_mux_registry() {
    let src = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tool_ops/vdag_op.rs"),
    )
    .expect("vdag_op.rs must exist");
    for needle in [
        "pub fn lookup_high_density_mux_alias(",
        "pub fn normalize_high_density_mux_alias(",
        "let mux_op = normalize_high_density_mux_alias(&call.name);",
        "lookup_high_density_target(mux_op, action)",
    ] {
        assert!(src.contains(needle), "vdag_op.rs must declare `{needle}`");
    }
}

#[test]
fn alias_lookup_derives_every_mux_operator_and_rejects_others() {
    for op in HIGH_DENSITY_MUX_OPERATORS {
        let alias = op.replace('.', "__");
        assert_eq!(
            lookup_high_density_mux_alias(&alias),
            Some(*op),
            "alias {alias} must resolve to {op}"
        );
        // Canonical names are already mux operators: normalization is identity.
        assert_eq!(normalize_high_density_mux_alias(op), *op);
        assert!(is_high_density_mux_operator(normalize_high_density_mux_alias(op)));
    }
    // Unknown names never normalize into a real operator.
    for unknown in ["nonexistent__tool", "write", "exec", "exec_op", "exec.op.op"] {
        assert_eq!(lookup_high_density_mux_alias(unknown), None, "{unknown}");
        assert_eq!(normalize_high_density_mux_alias(unknown), unknown);
    }
}
