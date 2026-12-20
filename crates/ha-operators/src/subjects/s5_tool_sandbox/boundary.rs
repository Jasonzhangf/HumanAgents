use super::*;

/// Chip 3: enforces dangerous shell/file safety guards, workspace path boundaries via
/// `SHELL_REFUSAL_PRECEDENCE_TABLE`, and OS-level Seatbelt write-scope isolation profiles.
pub(crate) fn enforce_workspace_and_safety_boundary(
    ctx: &ToolSandboxContext,
    attributed: CapabilityAttributedTool,
) -> Result<BoundaryClearedTool, String> {
    match attributed {
        CapabilityAttributedTool::Rejected(rej) => Ok(BoundaryClearedTool::Rejected(rej)),
        CapabilityAttributedTool::CodeIntel { cli_args } => {
            Ok(BoundaryClearedTool::ExecCodeIntel { cli_args })
        }
        CapabilityAttributedTool::ReadFile { raw_path } => {
            match check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, false) {
                Ok(resolved_path) => Ok(BoundaryClearedTool::ReadFile { resolved_path }),
                Err(e) => Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e))),
            }
        }
        CapabilityAttributedTool::WriteFile { raw_path } => {
            match check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, true) {
                Ok(resolved_path) => {
                    if let Some(reason) = detect_dangerous_file_write_with_workspace(
                        &resolved_path,
                        &ctx.workspace_root,
                        &ctx.sandbox.safety_guard,
                    ) {
                        return Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                            format!("safety guard blocked file write: {reason}"),
                        )));
                    }
                    Ok(BoundaryClearedTool::WriteFile {
                        raw_path,
                        resolved_path,
                    })
                }
                Err(e) => Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e))),
            }
        }
        CapabilityAttributedTool::EditFile { raw_path } => {
            match check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, true) {
                Ok(resolved_path) => {
                    if let Some(reason) = detect_dangerous_file_write_with_workspace(
                        &resolved_path,
                        &ctx.workspace_root,
                        &ctx.sandbox.safety_guard,
                    ) {
                        return Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                            format!("safety guard blocked file edit: {reason}"),
                        )));
                    }
                    Ok(BoundaryClearedTool::EditFile {
                        raw_path,
                        resolved_path,
                    })
                }
                Err(e) => Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e))),
            }
        }
        CapabilityAttributedTool::ExecShell {
            command,
            timeout_ms,
            readonly_plan,
            pending_path_rejection,
        } => {
            let is_readonly_mode = ctx.sandbox.mode == SandboxMode::ReadOnly;
            let safety_hit = detect_dangerous_shell_command_with_config(
                &command,
                &ctx.sandbox.safety_guard,
            );
            let decision = evaluate_shell_refusal_precedence(ShellRefusalPrecedenceFacts {
                is_readonly_mode,
                readonly_plan_admitted: readonly_plan.is_some(),
                has_capability_rejection: pending_path_rejection
                    .as_ref()
                    .is_some_and(|r| r.capability.is_some()),
                has_safety_guard_hit: safety_hit.is_some(),
                has_path_rejection: pending_path_rejection.is_some(),
            })?;

            match decision {
                ShellGuardDecision::RefuseReadonlyMode => Ok(BoundaryClearedTool::Rejected(
                    RejectionOutcome::Denied(READONLY_REFUSAL.to_string()),
                )),
                ShellGuardDecision::RefuseHumanCapability => Ok(BoundaryClearedTool::Rejected(
                    RejectionOutcome::Capability(
                        pending_path_rejection.expect("capability rejection present"),
                    ),
                )),
                ShellGuardDecision::RefuseDangerousSafetyGuard => {
                    let reason = safety_hit.expect("safety hit present");
                    Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                        format!(
                            "safety guard blocked dangerous command (requires explicit refusal or authorization): {reason}"
                        ),
                    )))
                }
                ShellGuardDecision::RefuseWorkspacePathBoundary => Ok(
                    BoundaryClearedTool::Rejected(RejectionOutcome::Capability(
                        pending_path_rejection.expect("path rejection present"),
                    )),
                ),
                ShellGuardDecision::AllowReadonlyPlan => Ok(BoundaryClearedTool::ExecReadonlyPlan {
                    plan: readonly_plan.expect("readonly plan present"),
                    timeout_ms,
                }),
                ShellGuardDecision::AllowBashExecution => {
                    let mode_policy = crate::fsm::lookup_sandbox_mode_policy(ctx.sandbox.mode);
                    let seatbelt_decision = evaluate_os_seatbelt_enforcement(
                        OsSeatbeltEnforcementFacts {
                            is_unrestricted_mode: ctx.sandbox.mode == SandboxMode::Unrestricted,
                            has_restricted_write_dirs: !ctx
                                .sandbox
                                .restricted_write_dirs
                                .is_empty(),
                            has_readonly_protected_dirs: !ctx
                                .sandbox
                                .readonly_protected_dirs
                                .is_empty(),
                            non_critical_writable_or_exempt: mode_policy.non_critical_paths_writable
                                || ctx.sandbox.workspace_path_prompt_exempt,
                            is_macos_host: ctx.is_macos_host,
                            macos_seatbelt_available: ctx.macos_seatbelt_available,
                        },
                    )?;
                    let seatbelt_profile = match seatbelt_decision {
                        OsSeatbeltEnforcementDecision::BypassUnrestricted
                        | OsSeatbeltEnforcementDecision::BypassNonMacosNoHardScope => None,
                        OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable => {
                            let msg = if ctx.is_macos_host {
                                "sandbox: OS-level write-scope isolation (/usr/bin/sandbox-exec) is unavailable; refusing unsandboxed subprocess execution"
                            } else {
                                "sandbox: OS-level write-scope isolation is unavailable on this host; refusing unsandboxed subprocess execution"
                            };
                            return Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                                msg.to_string(),
                            )));
                        }
                        OsSeatbeltEnforcementDecision::EnforceRestrictedWriteAllowlist => {
                            match build_macos_seatbelt_profile(
                                &ctx.workspace_root,
                                &ctx.sandbox,
                                SeatbeltProfileMode::RestrictedWriteAllowlist,
                            ) {
                                Ok(profile) => Some(profile),
                                Err(e) => {
                                    return Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Fail(e),
                                    ));
                                }
                            }
                        }
                        OsSeatbeltEnforcementDecision::EnforceWorkspaceWriteAllowlist => {
                            match build_macos_seatbelt_profile(
                                &ctx.workspace_root,
                                &ctx.sandbox,
                                SeatbeltProfileMode::WorkspaceWriteAllowlist,
                            ) {
                                Ok(profile) => Some(profile),
                                Err(e) => {
                                    return Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Fail(e),
                                    ));
                                }
                            }
                        }
                        OsSeatbeltEnforcementDecision::EnforceLocksOnly => {
                            match build_macos_seatbelt_profile(
                                &ctx.workspace_root,
                                &ctx.sandbox,
                                SeatbeltProfileMode::LocksOnly,
                            ) {
                                Ok(profile) => Some(profile),
                                Err(e) => {
                                    return Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Fail(e),
                                    ));
                                }
                            }
                        }
                    };
                    Ok(BoundaryClearedTool::ExecBashShell {
                        command,
                        seatbelt_profile,
                        timeout_ms,
                    })
                }
            }
        }
    }
}
