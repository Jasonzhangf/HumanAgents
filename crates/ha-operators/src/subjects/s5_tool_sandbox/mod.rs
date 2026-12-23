//! S5 Tool Sandbox & Shell Semantic Execution Planner (`S5ToolSandboxPlan`).
//!
//! Pure, zero-async `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuit
//! separating all filesystem/shell/code-intel admission, read-only `argv` planning, human-only
//! capability attribution (`BlockedCapability::BulkDelete`), workspace path sandboxing, safety
//! guards, and macOS Seatbelt profile generation from the thin host I/O executor.
//!
//! Pipeline topology (`S5ToolSandboxPlan`):
//! `ClassifyToolSurface -> AttributeReadonlyAndCapability -> EnforceWorkspaceAndSafetyBoundary -> SynthesizeToolExecutionPlan`

pub mod tool_action_tables;


use crate::tool_ops::{
    classify_shell_tool_category, detect_dangerous_file_write_with_workspace,
    detect_dangerous_shell_command_with_config, parse_shell_tool_call, plan_readonly_exec,
    ReadonlyExecPlan, ShellGuardRejection, DEFAULT_SHELL_TIMEOUT_MS,
};
use crate::tool_ops::fs_sandbox::{
    build_macos_seatbelt_profile, check_shell_command_workspace_paths, check_workspace_boundary,
    SeatbeltProfileMode,
};
use crate::tool_ops::readonly_plan::READONLY_REFUSAL;
use crate::tool_ops::shell_semantic::{
    classify_tool_category, denied_result, fail_result, fail_result_with_capability,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    FileChangeRecord, ParsedShellTool, SandboxConfig, SandboxMode, ToolCall, ToolResult,
    ToolSemantic,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::path::{Path, PathBuf};

pub mod policy;
pub mod types;
pub mod surface;
pub mod boundary;
pub mod chip;

pub use policy::*;
pub use types::*;
pub use chip::*;
pub(crate) use surface::*;
pub(crate) use boundary::*;

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::BlockedCapability;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn mk_call(name: &str, args: serde_json::Value) -> ToolCall {
        let arguments: BTreeMap<String, serde_json::Value> =
            serde_json::from_value(args).unwrap_or_default();
        ToolCall {
            call_id: "c-test".into(),
            name: name.into(),
            arguments,
        }
    }

    #[test]
    fn shell_refusal_precedence_table_covers_all_32_combinations_uniquely() {
        for ro in [false, true] {
            for ro_ok in [false, true] {
                for cap in [false, true] {
                    for safe in [false, true] {
                        for path in [false, true] {
                            let facts = ShellRefusalPrecedenceFacts {
                                is_readonly_mode: ro,
                                readonly_plan_admitted: ro_ok,
                                has_capability_rejection: cap,
                                has_safety_guard_hit: safe,
                                has_path_rejection: path,
                            };
                            let decision = evaluate_shell_refusal_precedence(facts)
                                .expect("unique match required for every boolean combination");
                            if ro && !ro_ok {
                                assert_eq!(decision, ShellGuardDecision::RefuseReadonlyMode);
                            } else if cap {
                                assert_eq!(decision, ShellGuardDecision::RefuseHumanCapability);
                            } else if safe {
                                assert_eq!(
                                    decision,
                                    ShellGuardDecision::RefuseDangerousSafetyGuard
                                );
                            } else if path {
                                assert_eq!(
                                    decision,
                                    ShellGuardDecision::RefuseWorkspacePathBoundary
                                );
                            } else if ro {
                                assert_eq!(decision, ShellGuardDecision::AllowReadonlyPlan);
                            } else {
                                assert_eq!(decision, ShellGuardDecision::AllowBashExecution);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn s5_tool_sandbox_plan_inspects_cleanly_and_preserves_capability_over_safety_guard() {
        let insp = s5_tool_sandbox_plan().inspect();
        assert_eq!(insp.graph.id, "S5ToolSandboxPlan");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ClassifyToolSurface",
                "AttributeReadonlyAndCapability",
                "EnforceWorkspaceAndSafetyBoundary",
                "SynthesizeToolExecutionPlan",
            ]
        );
        assert!(insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
        pipeline_runtime::graph_topology(&insp.graph).unwrap();

        let tmpdir = std::env::temp_dir();
        let ws = tmpdir.join(format!("ha-s5-chip-ws-{}", uuid::Uuid::new_v4().simple()));
        let victim = tmpdir.join(format!("ha-s5-chip-vic-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&victim).unwrap();

        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };
        let call = mk_call(
            "exec_command",
            json!({ "command": format!("rm -rf {}/*", victim.display()) }),
        );
        let ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            &ws,
            std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
            &sb,
            None,
            &call,
        );
        let planned = s5_tool_sandbox_plan()
            .run(&ctx, ToolSandboxRequest::default())
            .unwrap();
        let AdmittedToolExecution::ImmediateResult(res) = planned else {
            panic!("expected immediate refusal");
        };
        assert!(!res.ok);
        let sem = res.semantic.unwrap();
        assert!(sem.permission_blocked);
        assert_eq!(sem.blocked_capability, Some(BlockedCapability::BulkDelete));

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&victim);
    }

    #[test]
    fn os_seatbelt_enforcement_table_covers_all_64_combinations_uniquely() {
        for mask in 0u8..64 {
            let b = |bit: u8| (mask & (1 << bit)) != 0;
            let facts = OsSeatbeltEnforcementFacts {
                is_unrestricted_mode: b(0),
                has_restricted_write_dirs: b(1),
                has_readonly_protected_dirs: b(2),
                non_critical_writable_or_exempt: b(3),
                is_macos_host: b(4),
                macos_seatbelt_available: b(5),
            };
            let decision = evaluate_os_seatbelt_enforcement(facts)
                .expect("unique match required for every boolean combination");
            if facts.is_unrestricted_mode {
                assert_eq!(decision, OsSeatbeltEnforcementDecision::BypassUnrestricted);
            } else if !facts.macos_seatbelt_available {
                if facts.has_restricted_write_dirs
                    || facts.has_readonly_protected_dirs
                    || facts.is_macos_host
                {
                    assert_eq!(
                        decision,
                        OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable
                    );
                } else {
                    assert_eq!(
                        decision,
                        OsSeatbeltEnforcementDecision::BypassNonMacosNoHardScope
                    );
                }
            } else if facts.has_restricted_write_dirs {
                assert_eq!(
                    decision,
                    OsSeatbeltEnforcementDecision::EnforceRestrictedWriteAllowlist
                );
            } else if facts.non_critical_writable_or_exempt {
                assert_eq!(decision, OsSeatbeltEnforcementDecision::EnforceLocksOnly);
            } else {
                assert_eq!(
                    decision,
                    OsSeatbeltEnforcementDecision::EnforceWorkspaceWriteAllowlist
                );
            }
        }
    }

    #[test]
    fn s5_tool_sandbox_plan_emits_seatbelt_for_default_modes_and_refuses_missing_seatbelt_on_macos() {
        let ws = PathBuf::from("/Volumes/extension/tmp/ha-s5-seatbelt-unit");
        let call = mk_call("exec_command", json!({ "command": "echo ok" }));

        for (mode, exempt, expected_fragment) in [
            (SandboxMode::WorkspaceWrite, false, "(deny file-write*)"),
            (SandboxMode::ReAuto, false, "(deny file-write*)"),
            (SandboxMode::Turbo, false, "(deny file-read*"),
            (SandboxMode::ReAuto, true, "(deny file-read*"),
        ] {
            let sb = SandboxConfig {
                mode,
                workspace_path_prompt_exempt: exempt,
                ..SandboxConfig::default()
            };
            let mut ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
                &ws,
                std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
                &sb,
                None,
                &call,
            );
            ctx.is_macos_host = true;
            ctx.macos_seatbelt_available = true;
            let planned = s5_tool_sandbox_plan()
                .run(&ctx, ToolSandboxRequest::default())
                .unwrap();
            let AdmittedToolExecution::Execute { action, .. } = planned else {
                panic!("expected Execute for mode={mode:?} exempt={exempt}");
            };
            let AdmittedToolAction::ExecBashShell {
                seatbelt_profile: Some(profile),
                ..
            } = action
            else {
                panic!("default macOS mode={mode:?} must always emit Seatbelt profile");
            };
            assert!(
                profile.contains(expected_fragment),
                "profile for mode={mode:?} missing `{expected_fragment}`:\n{profile}"
            );
        }

        // Unrestricted bypasses Seatbelt
        let unrestricted_sb = SandboxConfig {
            mode: SandboxMode::Unrestricted,
            ..SandboxConfig::default()
        };
        let mut unrestricted_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            &ws,
            std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
            &unrestricted_sb,
            None,
            &call,
        );
        unrestricted_ctx.is_macos_host = true;
        unrestricted_ctx.macos_seatbelt_available = false;
        let planned_unrestricted = s5_tool_sandbox_plan()
            .run(&unrestricted_ctx, ToolSandboxRequest::default())
            .unwrap();
        assert!(matches!(
            planned_unrestricted,
            AdmittedToolExecution::Execute {
                action: AdmittedToolAction::ExecBashShell {
                    seatbelt_profile: None,
                    ..
                },
                ..
            }
        ));

        // Unavailable sandbox-exec on macOS fails closed even with empty restricted/protected lists
        let default_sb = SandboxConfig::default();
        let mut missing_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            &ws,
            std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
            &default_sb,
            None,
            &call,
        );
        missing_ctx.is_macos_host = true;
        missing_ctx.macos_seatbelt_available = false;
        let planned_denied = s5_tool_sandbox_plan()
            .run(&missing_ctx, ToolSandboxRequest::default())
            .unwrap();
        let AdmittedToolExecution::ImmediateResult(res) = planned_denied else {
            panic!("expected immediate denial when macOS sandbox-exec is unavailable");
        };
        assert!(!res.ok);
        assert!(res.output.contains("sandbox-exec"));
    }
}

#[cfg(test)]
mod tool_surface_contract_parity_tests {
    use super::TOOL_SURFACE_ROUTE_TABLE;
    use std::collections::BTreeSet;

    #[test]
    fn tool_surface_route_table_is_exact_bijection_with_workspace_tool_op_contracts() {
        let surface_names: BTreeSet<&str> = TOOL_SURFACE_ROUTE_TABLE
            .iter()
            .map(|r| r.wire_name)
            .collect();
        assert_eq!(
            surface_names.len(),
            TOOL_SURFACE_ROUTE_TABLE.len(),
            "TOOL_SURFACE_ROUTE_TABLE must contain zero duplicate wire names"
        );
        let mut contract_names: BTreeSet<&str> = ha_config::OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|op| op.backend == ha_config::OpBackend::WorkspaceToolOp)
            .flat_map(|op| {
                std::iter::once(op.name).chain(op.aliases.iter().copied())
            })
            .collect();
        contract_names.extend(
            crate::pi_cli_op::PI_GUARD_TOOL_MAPPING_TABLE
                .iter()
                .map(|row| row.ha_wire_name),
        );
        assert_eq!(
            surface_names, contract_names,
            "TOOL_SURFACE_ROUTE_TABLE must stay 1:1 with OPERATION_CONTRACT_TABLE WorkspaceToolOp + PI_GUARD_TOOL_MAPPING_TABLE"
        );
    }
}
