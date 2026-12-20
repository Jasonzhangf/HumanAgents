use super::*;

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
    if let Some((flag, keys)) = spec.primary_flag {
        let val = keys.iter().find_map(|k| arg_trimmed(call, k)).unwrap_or("");
        cli_args.extend([flag.into(), val.into()]);
    }
    for &(flag, key) in spec.str_flags {
        if let Some(v) = arg_trimmed(call, key) {
            cli_args.extend([flag.into(), v.into()]);
        }
    }
    for &(flag, key) in spec.num_flags {
        if let Some(n) = arg_usize(call, key) {
            cli_args.extend([flag.into(), n.to_string()]);
        }
    }
    let inc = call.arguments.get("includeText").and_then(|v| v.as_bool());
    if matches!(
        (spec.include_text, inc),
        (IncludeTextFlag::Always, _)
            | (IncludeTextFlag::WhenTrue, Some(true))
            | (IncludeTextFlag::UnlessFalse, None | Some(true))
    ) {
        cli_args.push("--include-text".into());
    }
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
    match rule.surface {
        ToolSurfaceKind::ReadFile => match arg_trimmed(&ctx.call, "path") {
            Some(p) => Ok(ClassifiedToolSurface::ReadFile {
                raw_path: p.to_string(),
            }),
            None => Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                "path is required for read_file".to_string(),
            ))),
        },
        ToolSurfaceKind::WriteFile => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Denied(
                    "sandbox: read-only mode forbids write_file".to_string(),
                )));
            }
            match arg_trimmed(&ctx.call, "path") {
                Some(p) => Ok(ClassifiedToolSurface::WriteFile {
                    raw_path: p.to_string(),
                }),
                None => Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                    "path is required for write_file".to_string(),
                ))),
            }
        }
        ToolSurfaceKind::EditFile => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Denied(
                    "sandbox: read-only mode forbids edit_file".to_string(),
                )));
            }
            match arg_trimmed(&ctx.call, "path") {
                Some(p) => Ok(ClassifiedToolSurface::EditFile {
                    raw_path: p.to_string(),
                }),
                None => Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                    "path is required for edit_file".to_string(),
                ))),
            }
        }
        ToolSurfaceKind::ExecShell => {
            let Some(cmd) = arg_trimmed(&ctx.call, "command")
                .or_else(|| arg_trimmed(&ctx.call, "cmd"))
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
            Ok(ClassifiedToolSurface::ExecShell {
                command: cmd.to_string(),
                timeout_ms,
            })
        }
        ToolSurfaceKind::CodeIntel(kind) => {
            let cli_args =
                build_code_intel_cli_args(kind, &ctx.canonical_workspace_repo, &ctx.call)?;
            Ok(ClassifiedToolSurface::CodeIntel { cli_args })
        }
    }
}

/// Chip 2: attributes ReadOnly literal `argv` plans and human-only `BlockedCapability::BulkDelete`
/// strictly BEFORE generic safety guards can mask capability tags.
pub(crate) fn attribute_readonly_and_capability(
    ctx: &ToolSandboxContext,
    surface: ClassifiedToolSurface,
) -> Result<CapabilityAttributedTool, String> {
    match surface {
        ClassifiedToolSurface::Rejected(rej) => Ok(CapabilityAttributedTool::Rejected(rej)),
        ClassifiedToolSurface::ReadFile { raw_path } => {
            Ok(CapabilityAttributedTool::ReadFile { raw_path })
        }
        ClassifiedToolSurface::WriteFile { raw_path } => {
            Ok(CapabilityAttributedTool::WriteFile { raw_path })
        }
        ClassifiedToolSurface::EditFile { raw_path } => {
            Ok(CapabilityAttributedTool::EditFile { raw_path })
        }
        ClassifiedToolSurface::CodeIntel { cli_args } => {
            Ok(CapabilityAttributedTool::CodeIntel { cli_args })
        }
        ClassifiedToolSurface::ExecShell {
            command,
            timeout_ms,
        } => {
            let is_readonly_mode = ctx.sandbox.mode == SandboxMode::ReadOnly;
            let readonly_plan = if is_readonly_mode {
                plan_readonly_exec(&command, &ctx.workspace_root)
            } else {
                None
            };
            if is_readonly_mode && readonly_plan.is_none() {
                return Ok(CapabilityAttributedTool::Rejected(RejectionOutcome::Denied(
                    READONLY_REFUSAL.to_string(),
                )));
            }
            let boundary = check_shell_command_workspace_paths(
                &command,
                &ctx.workspace_root,
                &ctx.sandbox,
            );
            let pending_path_rejection = match boundary {
                Ok(()) => None,
                Err(rej) if rej.capability.is_some() => {
                    return Ok(CapabilityAttributedTool::Rejected(
                        RejectionOutcome::Capability(rej),
                    ));
                }
                Err(rej) => Some(rej),
            };
            Ok(CapabilityAttributedTool::ExecShell {
                command,
                timeout_ms,
                readonly_plan,
                pending_path_rejection,
            })
        }
    }
}
