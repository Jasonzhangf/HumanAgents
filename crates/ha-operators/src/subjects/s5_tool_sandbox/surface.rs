// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic};

pub(crate) fn arg_trimmed<'a>(call: &'a ToolCall, key: &str) -> Option<&'a str> {
    call.arguments
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn arg_usize(call: &ToolCall, key: &str) -> Option<usize> {
    call.arguments
        .get(key)
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok())
}

fn build_code_intel_cli_args(
    kind: CodeIntelToolKind,
    repo: &str,
    call: &ToolCall,
) -> Result<Vec<String>, String> {
    let spec = appsdk_table_engine::find_rule(CODE_INTEL_CLI_SPEC_TABLE, |s| s.kind == kind)
        .map_err(|code| format!("CODE_INTEL_CLI_SPEC_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("CODE_INTEL_CLI_SPEC_TABLE missing spec for {kind:?}"))?;
    let mut cli_args: Vec<String> = vec![spec.subcmd.into(), "--repo".into(), repo.to_string()];
    spec.primary_flag.map(|(flag, keys)| {
        let val = keys.iter().find_map(|k| arg_trimmed(call, k)).unwrap_or("");
        cli_args.extend([flag.into(), val.into()]);
    });
    for &(flag, key) in spec.str_flags {
        arg_trimmed(call, key).map(|v| cli_args.extend([flag.into(), v.into()]));
    }
    for &(flag, key) in spec.num_flags {
        arg_usize(call, key).map(|n| cli_args.extend([flag.into(), n.to_string()]));
    }
    let inc = call.arguments.get("includeText").and_then(|v| v.as_bool());
    let include_text = logic::or3(
        cmp::eq(spec.include_text, IncludeTextFlag::Always),
        logic::and(
            cmp::eq(spec.include_text, IncludeTextFlag::WhenTrue),
            inc == Some(true),
        ),
        logic::and(
            cmp::eq(spec.include_text, IncludeTextFlag::UnlessFalse),
            logic::or(inc.is_none(), inc == Some(true)),
        ),
    );
    include_text
        .then(|| cli_args.push("--include-text".into()))
        .unwrap_or(());
    Ok(cli_args)
}

/// Chip 1: classifies tool wire name via `TOOL_SURFACE_ROUTE_TABLE` and validates required arguments.
pub(crate) fn classify_tool_surface(
    ctx: &ToolSandboxContext,
    _req: ToolSandboxRequest,
) -> Result<ClassifiedToolSurface, String> {
    let name = ctx.call.name.as_str();
    let matched = appsdk_table_engine::find_rule(TOOL_SURFACE_ROUTE_TABLE, |r| r.wire_name == name)
        .map_err(|code| format!("TOOL_SURFACE_ROUTE_TABLE conflict: {code}"))?;
    let Some(rule) = matched else {
        return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
            format!("unknown tool: {name}"),
        )));
    };
    let ToolSurfaceKind::ReadFile = rule.surface else {
        let ToolSurfaceKind::WriteFile = rule.surface else {
            let ToolSurfaceKind::EditFile = rule.surface else {
                let ToolSurfaceKind::ExecShell = rule.surface else {
                    let ToolSurfaceKind::CodeIntel(kind) = rule.surface else {
                        return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                            format!("unknown tool surface: {name}"),
                        )));
                    };
                    let cli_args =
                        build_code_intel_cli_args(kind, &ctx.canonical_workspace_repo, &ctx.call)?;
                    return Ok(ClassifiedToolSurface::CodeIntel { cli_args });
                };
                let Some(cmd) =
                    arg_trimmed(&ctx.call, "command").or_else(|| arg_trimmed(&ctx.call, "cmd"))
                else {
                    return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                        "command is required for exec_command".to_string(),
                    )));
                };
                let explicit_timeout_ms = ctx
                    .call
                    .arguments
                    .get("timeoutMs")
                    .and_then(|v| v.as_u64())
                    .or_else(|| {
                        ctx.call
                            .arguments
                            .get("timeoutSecs")
                            .and_then(|v| v.as_u64())
                            .map(|s| s.saturating_mul(1000))
                    })
                    .or(ctx.shell_timeout_ms);
                let timeout_ms = explicit_timeout_ms
                    .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
                    .max(100);
                return Ok(ClassifiedToolSurface::ExecShell {
                    command: cmd.to_string(),
                    timeout_ms,
                });
            };
            let Some(()) =
                logic::not(cmp::eq(ctx.sandbox.mode, SandboxMode::ReadOnly)).then_some(())
            else {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Denied(
                    "sandbox: read-only mode forbids edit_file".to_string(),
                )));
            };
            let Some(p) = arg_trimmed(&ctx.call, "path") else {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                    "path is required for edit_file".to_string(),
                )));
            };
            return Ok(ClassifiedToolSurface::EditFile {
                raw_path: p.to_string(),
            });
        };
        let Some(()) = logic::not(cmp::eq(ctx.sandbox.mode, SandboxMode::ReadOnly)).then_some(())
        else {
            return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Denied(
                "sandbox: read-only mode forbids write_file".to_string(),
            )));
        };
        let Some(p) = arg_trimmed(&ctx.call, "path") else {
            return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                "path is required for write_file".to_string(),
            )));
        };
        return Ok(ClassifiedToolSurface::WriteFile {
            raw_path: p.to_string(),
        });
    };
    let Some(p) = arg_trimmed(&ctx.call, "path") else {
        return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
            "path is required for read_file".to_string(),
        )));
    };
    Ok(ClassifiedToolSurface::ReadFile {
        raw_path: p.to_string(),
    })
}

/// Chip 2: attributes ReadOnly literal `argv` plans and human-only `BlockedCapability::BulkDelete`
/// strictly BEFORE generic safety guards can mask capability tags.
pub(crate) fn attribute_readonly_and_capability(
    ctx: &ToolSandboxContext,
    surface: ClassifiedToolSurface,
) -> Result<CapabilityAttributedTool, String> {
    let ClassifiedToolSurface::Rejected(rej) = surface else {
        let ClassifiedToolSurface::ReadFile { raw_path } = surface else {
            let ClassifiedToolSurface::WriteFile { raw_path } = surface else {
                let ClassifiedToolSurface::EditFile { raw_path } = surface else {
                    let ClassifiedToolSurface::CodeIntel { cli_args } = surface else {
                        let ClassifiedToolSurface::ExecShell {
                            command,
                            timeout_ms,
                        } = surface
                        else {
                            return Err("unknown classified tool surface".to_string());
                        };
                        let is_readonly_mode = cmp::eq(ctx.sandbox.mode, SandboxMode::ReadOnly);
                        let readonly_plan = is_readonly_mode
                            .then(|| plan_readonly_exec(&command, &ctx.workspace_root))
                            .flatten();
                        let Some(()) =
                            logic::not(logic::and(is_readonly_mode, readonly_plan.is_none()))
                                .then_some(())
                        else {
                            return Ok(CapabilityAttributedTool::Rejected(
                                RejectionOutcome::Denied(READONLY_REFUSAL.to_string()),
                            ));
                        };
                        let boundary = check_shell_command_workspace_paths(
                            &command,
                            &ctx.workspace_root,
                            &ctx.sandbox,
                        );
                        let has_capability_rejection = boundary
                            .as_ref()
                            .err()
                            .is_some_and(|r| r.capability.is_some());
                        let Some(()) = logic::not(has_capability_rejection).then_some(()) else {
                            let rej = boundary.err().expect("capability rejection checked");
                            return Ok(CapabilityAttributedTool::Rejected(
                                RejectionOutcome::Capability(rej),
                            ));
                        };
                        let pending_path_rejection = boundary.err();
                        return Ok(CapabilityAttributedTool::ExecShell {
                            command,
                            timeout_ms,
                            readonly_plan,
                            pending_path_rejection,
                        });
                    };
                    return Ok(CapabilityAttributedTool::CodeIntel { cli_args });
                };
                return Ok(CapabilityAttributedTool::EditFile { raw_path });
            };
            return Ok(CapabilityAttributedTool::WriteFile { raw_path });
        };
        return Ok(CapabilityAttributedTool::ReadFile { raw_path });
    };
    Ok(CapabilityAttributedTool::Rejected(rej))
}
