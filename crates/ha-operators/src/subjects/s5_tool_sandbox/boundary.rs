// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

/// Chip 3: enforces dangerous shell/file safety guards, workspace path boundaries via
/// `SHELL_REFUSAL_PRECEDENCE_TABLE`, and OS-level Seatbelt write-scope isolation profiles.
pub(crate) fn enforce_workspace_and_safety_boundary(
    ctx: &ToolSandboxContext,
    attributed: CapabilityAttributedTool,
) -> Result<BoundaryClearedTool, String> {
    let sandbox_mode_policy = crate::fsm::lookup_sandbox_mode_policy(ctx.sandbox.mode);
    'out: {
        let CapabilityAttributedTool::Rejected(rej) = attributed else {
            let CapabilityAttributedTool::CodeIntel { cli_args } = attributed else {
                let CapabilityAttributedTool::ReadFile { raw_path } = attributed else {
                    let CapabilityAttributedTool::WriteFile { raw_path } = attributed else {
                        let CapabilityAttributedTool::EditFile { raw_path } = attributed else {
                            let CapabilityAttributedTool::ExecShell {
                                command,
                                timeout_ms,
                                readonly_plan,
                                pending_path_rejection,
                            } = attributed
                            else {
                                return Err("unreachable capability attributed tool variant".into());
                            };
                            let is_readonly_mode = ctx.sandbox.mode == SandboxMode::ReadOnly;
                            let safety_hit = mux::mux2_owned(
                                sandbox_mode_policy.catastrophic_host_redline_blocked,
                                detect_dangerous_shell_command_with_config(
                                    &command,
                                    &ctx.sandbox.safety_guard,
                                ),
                                None,
                            );
                            let decision =
                                evaluate_shell_refusal_precedence(ShellRefusalPrecedenceFacts {
                                    is_readonly_mode,
                                    readonly_plan_admitted: readonly_plan.is_some(),
                                    has_capability_rejection: pending_path_rejection
                                        .as_ref()
                                        .is_some_and(|r| r.capability.is_some()),
                                    has_safety_guard_hit: safety_hit.is_some(),
                                    has_path_rejection: pending_path_rejection.is_some(),
                                })?;
                            let ShellGuardDecision::AllowBashExecution = decision else {
                                let ShellGuardDecision::RefuseReadonlyMode = decision else {
                                    let ShellGuardDecision::RefuseHumanCapability = decision else {
                                        let ShellGuardDecision::RefuseDangerousSafetyGuard =
                                            decision
                                        else {
                                            let ShellGuardDecision::AllowReadonlyPlan = decision
                                            else {
                                                break 'out Ok(BoundaryClearedTool::Rejected(
                                                    RejectionOutcome::Capability(
                                                        pending_path_rejection
                                                            .expect("path rejection present"),
                                                    ),
                                                ));
                                            };
                                            break 'out Ok(BoundaryClearedTool::ExecReadonlyPlan {
                                                plan: readonly_plan.expect("readonly plan present"),
                                                timeout_ms,
                                            });
                                        };
                                        let reason = safety_hit.expect("safety hit present");
                                        break 'out Ok(BoundaryClearedTool::Rejected(
                                            RejectionOutcome::Denied(format!(
                                                "safety guard blocked dangerous command (requires explicit refusal or authorization): {reason}"
                                            )),
                                        ));
                                    };
                                    break 'out Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Capability(
                                            pending_path_rejection
                                                .expect("capability rejection present"),
                                        ),
                                    ));
                                };
                                break 'out Ok(BoundaryClearedTool::Rejected(
                                    RejectionOutcome::Denied(READONLY_REFUSAL.to_string()),
                                ));
                            };
                            let mode_policy = sandbox_mode_policy;
                            let seatbelt_decision =
                                evaluate_os_seatbelt_enforcement(OsSeatbeltEnforcementFacts {
                                    is_unrestricted_mode: logic::not(
                                        mode_policy.enforce_workspace_path_and_seatbelt,
                                    ),
                                    has_restricted_write_dirs: !ctx
                                        .sandbox
                                        .restricted_write_dirs
                                        .is_empty(),
                                    has_readonly_protected_dirs: !ctx
                                        .sandbox
                                        .readonly_protected_dirs
                                        .is_empty(),
                                    non_critical_writable_or_exempt: mode_policy
                                        .non_critical_paths_writable
                                        || ctx.sandbox.workspace_path_prompt_exempt,
                                    is_macos_host: ctx.is_macos_host,
                                    macos_seatbelt_available: ctx.macos_seatbelt_available,
                                })?;
                            let deny_seatbelt = cmp::eq(
                                seatbelt_decision,
                                OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable,
                            );
                            let Some(()) = logic::not(deny_seatbelt).then_some(()) else {
                                let msg = mux::mux2(
                                    ctx.is_macos_host,
                                    "sandbox: OS-level write-scope isolation (/usr/bin/sandbox-exec) is unavailable; refusing unsandboxed subprocess execution",
                                    "sandbox: OS-level write-scope isolation is unavailable on this host; refusing unsandboxed subprocess execution",
                                );
                                break 'out Ok(BoundaryClearedTool::Rejected(
                                    RejectionOutcome::Denied(msg.to_string()),
                                ));
                            };
                            let profile_mode = mux::mux2_owned(
                                cmp::eq(
                                    seatbelt_decision,
                                    OsSeatbeltEnforcementDecision::EnforceRestrictedWriteAllowlist,
                                ),
                                Some(SeatbeltProfileMode::RestrictedWriteAllowlist),
                                mux::mux2_owned(
                                    cmp::eq(
                                        seatbelt_decision,
                                        OsSeatbeltEnforcementDecision::EnforceWorkspaceWriteAllowlist,
                                    ),
                                    Some(SeatbeltProfileMode::WorkspaceWriteAllowlist),
                                    mux::mux2_owned(
                                        cmp::eq(
                                            seatbelt_decision,
                                            OsSeatbeltEnforcementDecision::EnforceLocksOnly,
                                        ),
                                        Some(SeatbeltProfileMode::LocksOnly),
                                        None,
                                    ),
                                ),
                            );
                            let built = profile_mode
                                .map(|mode| {
                                    build_macos_seatbelt_profile(
                                        &ctx.workspace_root,
                                        &ctx.sandbox,
                                        mode,
                                    )
                                })
                                .transpose();
                            let Ok(seatbelt_profile) = built else {
                                let Err(e) = built else {
                                    return Err("seatbelt profile result missing".into());
                                };
                                break 'out Ok(BoundaryClearedTool::Rejected(
                                    RejectionOutcome::Fail(e),
                                ));
                            };
                            break 'out Ok(BoundaryClearedTool::ExecBashShell {
                                command,
                                seatbelt_profile,
                                timeout_ms,
                            });
                        };
                        let boundary = check_workspace_boundary(
                            &ctx.workspace_root,
                            &raw_path,
                            &ctx.sandbox,
                            true,
                        );
                        let Ok(resolved_path) = boundary else {
                            let Err(e) = boundary else {
                                return Err("workspace boundary result missing".into());
                            };
                            break 'out Ok(BoundaryClearedTool::Rejected(
                                RejectionOutcome::Denied(e),
                            ));
                        };
                        let danger = mux::mux2_owned(
                            sandbox_mode_policy.catastrophic_host_redline_blocked,
                            detect_dangerous_file_write_with_workspace(
                                &resolved_path,
                                &ctx.workspace_root,
                                &ctx.sandbox.safety_guard,
                            ),
                            None,
                        );
                        let Some(reason) = danger else {
                            break 'out Ok(BoundaryClearedTool::EditFile {
                                raw_path,
                                resolved_path,
                            });
                        };
                        break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                            format!("safety guard blocked file edit: {reason}"),
                        )));
                    };
                    let boundary = check_workspace_boundary(
                        &ctx.workspace_root,
                        &raw_path,
                        &ctx.sandbox,
                        true,
                    );
                    let Ok(resolved_path) = boundary else {
                        let Err(e) = boundary else {
                            return Err("workspace boundary result missing".into());
                        };
                        break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e)));
                    };
                    let danger = mux::mux2_owned(
                        sandbox_mode_policy.catastrophic_host_redline_blocked,
                        detect_dangerous_file_write_with_workspace(
                            &resolved_path,
                            &ctx.workspace_root,
                            &ctx.sandbox.safety_guard,
                        ),
                        None,
                    );
                    let Some(reason) = danger else {
                        break 'out Ok(BoundaryClearedTool::WriteFile {
                            raw_path,
                            resolved_path,
                        });
                    };
                    break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                        format!("safety guard blocked file write: {reason}"),
                    )));
                };
                let boundary =
                    check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, false);
                let Ok(resolved_path) = boundary else {
                    let Err(e) = boundary else {
                        return Err("workspace boundary result missing".into());
                    };
                    break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e)));
                };
                break 'out Ok(BoundaryClearedTool::ReadFile { resolved_path });
            };
            let path_check = cli_args.windows(2).try_for_each(|pair| {
                let is_path_flag = logic::or(
                    cmp::eq(pair[0].as_str(), "--scope"),
                    cmp::eq(pair[0].as_str(), "--anchor-file"),
                );
                let Some(()) = is_path_flag.then_some(()) else {
                    return Ok(());
                };
                check_workspace_boundary(&ctx.workspace_root, &pair[1], &ctx.sandbox, false)
                    .map(|_| ())
            });
            let Ok(()) = path_check else {
                let Err(e) = path_check else {
                    return Err("code-intel path boundary result missing".into());
                };
                break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e)));
            };
            let nn_node_access = evaluate_code_intel_sandbox_path_access(".nn-node")?;
            let seatbelt_needed = logic::and(
                sandbox_mode_policy.enforce_workspace_path_and_seatbelt,
                ctx.is_macos_host,
            );
            let deny_seatbelt = logic::and(seatbelt_needed, logic::not(ctx.macos_seatbelt_available));
            let Some(()) = logic::not(deny_seatbelt).then_some(()) else {
                break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                    "sandbox: OS-level write-scope isolation (/usr/bin/sandbox-exec) is unavailable; refusing unsandboxed subprocess execution".to_string(),
                )));
            };
            let built_profile = seatbelt_needed
                .then(|| build_code_intel_seatbelt_profile(nn_node_access))
                .transpose();
            let Ok(seatbelt_profile) = built_profile else {
                let Err(e) = built_profile else {
                    return Err("code-intel seatbelt profile result missing".into());
                };
                break 'out Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Fail(e)));
            };
            break 'out Ok(BoundaryClearedTool::ExecCodeIntel {
                cli_args,
                seatbelt_profile,
            });
        };
        break 'out Ok(BoundaryClearedTool::Rejected(rej));
    }
}
