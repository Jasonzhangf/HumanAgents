// @chip:circuit-pure
use super::*;
use crate::tool_ops::fs_sandbox::{canonicalize_or_normalize, path_starts_with_root};
use pipeline_runtime::operators::{cmp, logic, mux};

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

fn arg_bool(call: &ToolCall, key: &str) -> Option<bool> {
    call.arguments.get(key).and_then(|v| v.as_bool())
}

fn arg_is_active(call: &ToolCall, key: &str) -> bool {
    arg_bool(call, key) == Some(true)
        || arg_trimmed(call, key).is_some()
        || arg_usize(call, key).is_some()
}

/// Repository-relative argument keys normalized (lowercased, no leading dashes) for boundary checks.
fn path_keys_for_subcmd(subcmd: &str) -> Vec<&'static str> {
    CODE_INTEL_PATH_KEY_TABLE
        .iter()
        .filter(|(s, _)| *s == subcmd)
        .map(|(_, k)| *k)
        .collect()
}

/// A repository-relative path is refused when it is absolute, contains `..`, or escapes the
/// workspace after symlink resolution. Reads are confined to the workspace for code-intel.
fn check_repo_relative_path(
    workspace_root: &Path,
    sandbox: &SandboxConfig,
    raw: &str,
) -> Result<(), String> {
    let candidate = raw.trim();
    mux::mux2_lazy(
        candidate.is_empty() || candidate == ".",
        candidate,
        |_| Ok(()),
        |candidate| {
            mux::require(
                !(Path::new(candidate).is_absolute() || candidate.starts_with('~')),
                "repository-relative path required",
            )
            .map_err(|_| format!("code-intel path must be repository-relative: `{raw}`"))?;
            mux::require(
                !candidate.split('/').any(|seg| seg == ".."),
                "path traversal rejected",
            )
            .map_err(|_| format!("code-intel path traversal rejected: `{raw}`"))?;
            let joined = workspace_root.join(candidate);
            let root_canon = canonicalize_or_normalize(workspace_root);
            let target_canon = canonicalize_or_normalize(&joined);
            mux::require(
                path_starts_with_root(&target_canon, &root_canon),
                "symlink escape rejected",
            )
            .map_err(|_| {
                format!(
                    "code-intel symlink escape rejected: `{raw}` resolves outside the workspace"
                )
            })?;
            check_workspace_boundary(workspace_root, candidate, sandbox, false).map(|_| ())
        },
    )
}

/// Validates one flat argument map (top-level or a nested batch request `args`) for option
/// injection and repository path escapes. `is_batch_child` also rejects boundary-override keys.
fn validate_arg_map<'a, I>(
    workspace_root: &Path,
    sandbox: &SandboxConfig,
    path_keys: &[&str],
    entries: I,
    is_batch_child: bool,
) -> Result<(), String>
where
    I: IntoIterator<Item = (&'a String, &'a serde_json::Value)>,
{
    entries.into_iter().try_for_each(|(key, value)| {
        let normalized = key.trim_start_matches('-').to_ascii_lowercase();
        let field = normalized.as_str();
        let permitted = !BATCH_FORBIDDEN_ARG_KEYS.contains(&field);
        let Some(()) = permitted.then_some(()) else {
            return Err(format!(
                "code-intel argument `{key}` may not override repository/database/driver boundaries"
            ));
        };
        let is_path = path_keys.contains(&field);
        let check = |raw: &str| {
            let option_value = raw.trim_start().starts_with("--");
            let injection = option_value
                && (is_batch_child || is_path || CODE_INTEL_OPTION_GUARD_KEYS.contains(&field));
            let Some(()) = (!injection).then_some(()) else {
                return Err(format!("option injection in `{key}`"));
            };
            let Some(()) = is_path.then_some(()) else {
                return Ok(());
            };
            mux::priority_mux_lazy(
                raw,
                [
                    (
                        ["scope", "path"].contains(&field),
                        (|raw: &str| raw.split(',').collect::<Vec<_>>()) as fn(&str) -> Vec<&str>,
                    ),
                    (["range", "ranges"].contains(&field), |raw: &str| {
                        vec![raw.rsplit_once(':').map_or(raw, |(path, _)| path)]
                    }),
                ],
                |raw| vec![raw],
            )
            .into_iter()
            .try_for_each(|part| check_repo_relative_path(workspace_root, sandbox, part))
        };
        mux::mux_opt_lazy(value.as_str(), check, || {
            mux::mux_opt_lazy(
                value.as_array(),
                |items| {
                    items.iter().try_for_each(|item| {
                        item.as_str()
                            .ok_or_else(|| format!("invalid item in `{key}`"))
                            .and_then(check)
                    })
                },
                || {
                    mux::select_result(
                        !is_path && (!is_batch_child || value.is_boolean() || value.is_number()),
                        (),
                        format!("invalid value for `{key}`"),
                    )
                },
            )
        })
    })
}

/// Validates a `batch` request payload: `requests=[{id, cmd, args}]` with native hyphenated
/// child commands and CLI-style nested args (validated field-by-field, not just top-level flags).
pub(crate) fn validate_batch_requests(
    workspace_root: &Path,
    sandbox: &SandboxConfig,
    requests: &serde_json::Value,
) -> Result<(), String> {
    let Some(items) = requests.as_array() else {
        return Err("batch `requests` must be a JSON array of {id, cmd, args}".to_string());
    };
    items.iter().try_for_each(|item| {
        let obj = item
            .as_object()
            .ok_or("batch request entries must be JSON objects")?;
        obj.keys().try_for_each(|key| {
            ["id", "cmd", "args"]
                .contains(&key.as_str())
                .then_some(())
                .ok_or_else(|| format!("unsupported batch request field `{key}`"))
        })?;
        let id = obj.get("id").and_then(serde_json::Value::as_str);
        id.filter(|id| !id.trim().is_empty())
            .ok_or("batch child `id` must be a nonempty string")?;
        let cmd = obj
            .get("cmd")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let Some(()) = BATCH_CHILD_CMDS.contains(&cmd).then_some(()) else {
            return Err(format!("unsupported batch child cmd `{cmd}`"));
        };
        let path_keys = path_keys_for_subcmd(cmd);
        obj.get("args")
            .map(|args| {
                let args = args
                    .as_object()
                    .ok_or("batch child `args` must be an object")?;
                validate_arg_map(workspace_root, sandbox, &path_keys, args, true)
            })
            .transpose()
            .map(|_| ())
    })
}

/// Validates every path-bearing and guarded argument for a code-intel call (top-level, plus
/// nested batch requests for `batch`).
pub(crate) fn validate_code_intel_arguments(
    workspace_root: &Path,
    sandbox: &SandboxConfig,
    kind: CodeIntelToolKind,
    call: &ToolCall,
) -> Result<(), String> {
    let spec = appsdk_table_engine::find_rule(CODE_INTEL_CLI_SPEC_TABLE, |s| s.kind == kind)
        .map_err(|code| format!("CODE_INTEL_CLI_SPEC_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("CODE_INTEL_CLI_SPEC_TABLE missing spec for {kind:?}"))?;
    let path_keys = path_keys_for_subcmd(spec.subcmd);
    let is_batch = cmp::eq(kind, CodeIntelToolKind::Batch);
    validate_arg_map(
        workspace_root,
        sandbox,
        &path_keys,
        call.arguments
            .iter()
            .filter(|(key, _)| logic::not(logic::and(is_batch, cmp::eq(key.as_str(), "requests")))),
        false,
    )?;
    is_batch
        .then(|| {
            let requests = call
                .arguments
                .get("requests")
                .ok_or("batch requires `requests`")?;
            validate_batch_requests(workspace_root, sandbox, requests)
        })
        .unwrap_or(Ok(()))
}

/// Serializes `batch.requests` to the native stdin JSON array payload (`[{id, cmd, args}]`).
pub(crate) fn build_batch_stdin_json(call: &ToolCall) -> Option<String> {
    let requests = call.arguments.get("requests")?;
    let items = requests.as_array()?;
    let payload: Vec<serde_json::Value> = items
        .iter()
        .map(|item| {
            let id = item.get("id").cloned().unwrap_or(serde_json::Value::Null);
            let cmd = item.get("cmd").cloned().unwrap_or(serde_json::Value::Null);
            let args = item
                .get("args")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            serde_json::json!({"id": id, "cmd": cmd, "args": args})
        })
        .collect();
    serde_json::to_string(&payload).ok()
}

pub(crate) fn build_code_intel_cli_args(
    kind: CodeIntelToolKind,
    repo: &str,
    call: &ToolCall,
) -> Result<Vec<String>, String> {
    let Some(()) = (kind != CodeIntelToolKind::Trace).then_some(()) else {
        return Err("code.trace requires typed selector admission".into());
    };
    let spec = appsdk_table_engine::find_rule(CODE_INTEL_CLI_SPEC_TABLE, |s| s.kind == kind)
        .map_err(|code| format!("CODE_INTEL_CLI_SPEC_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("CODE_INTEL_CLI_SPEC_TABLE missing spec for {kind:?}"))?;
    let mut cli_args: Vec<String> = vec![spec.subcmd.into(), "--repo".into(), repo.to_string()];

    // `git` takes the allowlisted read-only verb before `--repo`.
    let git_subcmd = (kind == CodeIntelToolKind::Git)
        .then(|| {
            arg_trimmed(call, "subcmd")
                .filter(|s| GIT_READ_COMMANDS.iter().any(|c| c.eq_ignore_ascii_case(s)))
                .map(|s| s.to_ascii_lowercase())
        })
        .flatten();
    let invalid_git_subcmd = (kind == CodeIntelToolKind::Git)
        .then(|| {
            git_subcmd.is_none().then(|| {
                let raw = arg_trimmed(call, "subcmd").unwrap_or("");
                format!(
                    "invalid git subcmd '{raw}' (valid read-only: [{}])",
                    GIT_READ_COMMANDS.join(", ")
                )
            })
        })
        .flatten();
    let None = invalid_git_subcmd else {
        return Err(invalid_git_subcmd.expect("invalid git subcmd message present"));
    };
    git_subcmd.map(|s| cli_args.insert(1, s));

    // Validate direction enum strictly per subcommand (no cross-subcommand reuse).
    let invalid_direction = arg_trimmed(call, "direction").and_then(|dir| {
        let valid = spec
            .direction_enum
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(dir));
        logic::not(valid).then(|| {
            format!(
                "invalid --direction '{dir}' for {} (valid: [{}])",
                spec.subcmd,
                spec.direction_enum.join(", ")
            )
        })
    });
    let None = invalid_direction else {
        return Err(invalid_direction.expect("invalid direction message present"));
    };

    // Enforce `--compact` vs `--full` mutual exclusion.
    let compact_arg = arg_bool(call, "compact");
    let full_arg = arg_bool(call, "full");
    let both_output_modes = logic::and(compact_arg == Some(true), full_arg == Some(true));
    let Some(()) = logic::not(both_output_modes).then_some(()) else {
        return Err("--compact and --full are mutually exclusive".to_string());
    };

    // `batch` forbids an outer `compact` flag (native stdin contract).
    let batch_with_compact = logic::and(
        cmp::eq(kind, CodeIntelToolKind::Batch),
        compact_arg.is_some(),
    );
    let Some(()) = logic::not(batch_with_compact).then_some(()) else {
        return Err("batch does not accept an outer --compact".to_string());
    };

    spec.primary_flag.map(|(flag, keys)| {
        let val = keys.iter().find_map(|k| arg_trimmed(call, k)).unwrap_or("");
        cli_args.extend([flag.into(), val.into()]);
    });
    spec.str_flags.iter().for_each(|&(flag, key)| {
        arg_trimmed(call, key).map(|v| cli_args.extend([flag.into(), v.into()]));
    });
    spec.repeatable_str_flags
        .iter()
        .for_each(|&(flag_kind, flag, key)| {
            mux::mux2_lazy(
                flag_kind == RepeatableStrFlag::Range,
                &mut cli_args,
                |cli_args| {
                    // `--range` repeats per array element, with the legacy scalar alias preserved.
                    let values: Vec<String> = call
                        .arguments
                        .get(key)
                        .or_else(|| call.arguments.get("range"))
                        .and_then(|v| v.as_array())
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|v| v.as_str())
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect()
                        })
                        .unwrap_or_else(|| {
                            arg_trimmed(call, key)
                                .or_else(|| arg_trimmed(call, "range"))
                                .map(|v| vec![v.to_string()])
                                .unwrap_or_default()
                        });
                    values
                        .iter()
                        .for_each(|v| cli_args.extend([flag.into(), v.clone()]));
                },
                |cli_args| {
                    // `--scope` remains a single comma-separated value.
                    arg_trimmed(call, key).map(|v| cli_args.extend([flag.into(), v.into()]));
                },
            )
        });
    spec.bool_flags.iter().for_each(|&(flag, key)| {
        (arg_bool(call, key) == Some(true)).then(|| cli_args.push(flag.into()));
    });
    spec.num_flags.iter().for_each(|&(flag, key)| {
        arg_usize(call, key).map(|n| cli_args.extend([flag.into(), n.to_string()]));
    });
    spec.gated_num_flags
        .iter()
        .for_each(|&(flag, key, required_any)| {
            let gate_open = required_any
                .iter()
                .any(|req| arg_bool(call, req) == Some(true));
            gate_open
                .then(|| arg_usize(call, key))
                .flatten()
                .map(|n| cli_args.extend([flag.into(), n.to_string()]));
        });
    spec.default_bool_flags.iter().for_each(|rule| {
        let suppressed = rule
            .suppress_if_any_present
            .iter()
            .any(|k| arg_is_active(call, k));
        let explicit = arg_bool(call, rule.key);
        let emit = logic::and(
            logic::not(suppressed),
            logic::or(
                explicit == Some(true),
                logic::and(explicit.is_none(), rule.default_when_absent),
            ),
        );
        emit.then(|| cli_args.push(rule.flag.into()));
    });

    let use_full = logic::and(
        cmp::eq(
            spec.output_mode,
            OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
        ),
        logic::or(full_arg == Some(true), compact_arg == Some(false)),
    );
    // `Native` subcommands (`struct`, `batch`) take no output-mode flag at all.
    let has_output_mode = logic::not(cmp::eq(spec.output_mode, OutputModePolicy::Native));
    has_output_mode.then(|| {
        let output_flag = use_full.then_some("--full").unwrap_or("--compact");
        cli_args.push(output_flag.into());
    });

    // `--with-trace` is accepted only by the compact-default family; `batch` forbids outer compact.
    let with_trace = logic::and(
        arg_bool(call, "withTrace") == Some(true),
        WITH_TRACE_OUTPUT_MODES
            .iter()
            .any(|m| cmp::eq(spec.output_mode, *m)),
    );
    with_trace.then(|| cli_args.push("--with-trace".into()));

    // `batch` reads requests from stdin: emit `--stdin` and no outer output-mode flag.
    let batch_stdin = cmp::eq(kind, CodeIntelToolKind::Batch);
    batch_stdin.then(|| cli_args.push("--stdin".into()));

    Ok(cli_args)
}

#[derive(Debug, PartialEq, Eq)]
struct TraceSelector<'a> {
    run_id: Option<&'a str>,
}

impl<'a> TraceSelector<'a> {
    fn plan_args(self, repo: &str) -> Vec<String> {
        use crate::code_intel::nncode::NN_CODE_CALLER;
        let mut args = vec!["trace".to_string()];
        args.extend(mux::mux_opt_lazy(
            self.run_id,
            |id| vec!["--run-id".to_string(), id.to_string()],
            || vec!["--last".to_string()],
        ));
        // Internal plan retains ownership scope until the adapter proves the explicit run ID.
        args.extend(["--repo", repo, "--caller", NN_CODE_CALLER, "--compact"].map(String::from));
        args
    }

    fn parse(call: &'a ToolCall) -> Result<Self, String> {
        let caller_supplied = call
            .arguments
            .keys()
            .any(|key| key.trim_start_matches('-').eq_ignore_ascii_case("caller"));
        (!caller_supplied)
            .then_some(())
            .ok_or("code.trace caller is fixed to humanagent")?;
        let invalid = || {
            "code.trace requires exactly one selector: last=true or a nonempty runId".to_string()
        };
        let last = call
            .arguments
            .get("last")
            .map(|v| v.as_bool().ok_or_else(invalid))
            .transpose()?;
        let run_id = call
            .arguments
            .get("runId")
            .map(|v| {
                v.as_str()
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(invalid)
            })
            .transpose()?;
        mux::select_result(
            (last == Some(true) && run_id.is_none()) || (last != Some(true) && run_id.is_some()),
            Self { run_id },
            invalid(),
        )
    }
}

/// Chip 1: classifies tool wire name via `TOOL_SURFACE_ROUTE_TABLE` and validates required arguments.
pub(crate) fn classify_tool_surface(
    ctx: &ToolSandboxContext,
    _req: ToolSandboxRequest,
) -> Result<ClassifiedToolSurface, String> {
    let name = ctx.call.name.as_str();
    let matched = appsdk_table_engine::find_rule(TOOL_SURFACE_ROUTE_TABLE, |r| r.0 == name)
        .map_err(|code| format!("TOOL_SURFACE_ROUTE_TABLE conflict: {code}"))?;
    let Some(rule) = matched else {
        return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
            format!("unknown tool: {name}"),
        )));
    };
    let ToolSurfaceKind::ReadFile = rule.1 else {
        let ToolSurfaceKind::WriteFile = rule.1 else {
            let ToolSurfaceKind::EditFile = rule.1 else {
                let ToolSurfaceKind::ExecShell = rule.1 else {
                    let ToolSurfaceKind::CodeIntel(kind) = rule.1 else {
                        return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                            format!("unknown tool surface: {name}"),
                        )));
                    };
                    let trace = cmp::eq(kind, CodeIntelToolKind::Trace).then(|| {
                        validate_code_intel_arguments(
                            &ctx.workspace_root,
                            &ctx.sandbox,
                            kind,
                            &ctx.call,
                        )
                        .and_then(|()| TraceSelector::parse(&ctx.call))
                        .map(|selector| selector.plan_args(&ctx.canonical_workspace_repo))
                        .map_err(RejectionOutcome::Fail)
                    });
                    let Some(trace) = trace else {
                        validate_code_intel_arguments(
                            &ctx.workspace_root,
                            &ctx.sandbox,
                            kind,
                            &ctx.call,
                        )
                        .map_err(|e| format!("code-intel boundary rejected: {e}"))?;
                        let cli_args = build_code_intel_cli_args(
                            kind,
                            &ctx.canonical_workspace_repo,
                            &ctx.call,
                        )?;
                        let stdin_json = cmp::eq(kind, CodeIntelToolKind::Batch)
                            .then(|| build_batch_stdin_json(&ctx.call))
                            .flatten();
                        return Ok(ClassifiedToolSurface::CodeIntel {
                            cli_args,
                            stdin_json,
                        });
                    };
                    return Ok(
                        trace.map_or_else(ClassifiedToolSurface::Rejected, |cli_args| {
                            ClassifiedToolSurface::CodeIntel {
                                cli_args,
                                stdin_json: None,
                            }
                        }),
                    );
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
                    let ClassifiedToolSurface::CodeIntel {
                        cli_args,
                        stdin_json,
                    } = surface
                    else {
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
                    return Ok(CapabilityAttributedTool::CodeIntel {
                        cli_args,
                        stdin_json,
                    });
                };
                return Ok(CapabilityAttributedTool::EditFile { raw_path });
            };
            return Ok(CapabilityAttributedTool::WriteFile { raw_path });
        };
        return Ok(CapabilityAttributedTool::ReadFile { raw_path });
    };
    Ok(CapabilityAttributedTool::Rejected(rej))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn make_code_call(name: &str, pairs: &[(&str, Value)]) -> ToolCall {
        let mut arguments = BTreeMap::new();
        for (k, v) in pairs {
            arguments.insert((*k).to_string(), v.clone());
        }
        ToolCall {
            call_id: "call-test-1".to_string(),
            name: name.to_string(),
            arguments,
        }
    }

    fn run_plan(call: ToolCall) -> AdmittedToolExecution {
        let ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            Path::new("/Volumes/extension/tmp/humanagent"),
            "/Volumes/extension/tmp/humanagent".to_string(),
            &SandboxConfig::default(),
            None,
            &call,
        );
        let exec = s5_tool_sandbox_plan().run(&ctx, ToolSandboxRequest { call_index: 0 });
        exec.expect("s5_tool_sandbox_plan should succeed")
    }

    #[test]
    fn trace_selector_admits_only_scoped_last_or_internal_exact_id() {
        for (selector, expected) in [
            (
                ("last", json!(true)),
                vec![
                    "trace",
                    "--last",
                    "--repo",
                    "/Volumes/extension/tmp/humanagent",
                    "--caller",
                    "humanagent",
                    "--compact",
                ],
            ),
            (
                ("runId", json!("request-1")),
                vec![
                    "trace",
                    "--run-id",
                    "request-1",
                    "--repo",
                    "/Volumes/extension/tmp/humanagent",
                    "--caller",
                    "humanagent",
                    "--compact",
                ],
            ),
        ] {
            let call = make_code_call("code.trace", &[selector]);
            let AdmittedToolExecution::Execute {
                action: AdmittedToolAction::ExecCodeIntel { cli_args, .. },
                ..
            } = run_plan(call)
            else {
                panic!("valid trace selector must reach the sandboxed adapter");
            };
            assert_eq!(cli_args, expected);
        }
        for args in [
            vec![],
            vec![("last", json!(false))],
            vec![("last", json!("true"))],
            vec![("runId", json!(" "))],
            vec![("last", json!(true)), ("runId", json!("request-1"))],
            vec![("last", json!(true)), ("repo", json!("/foreign"))],
            vec![("last", json!(true)), ("caller", json!("foreign"))],
        ] {
            let AdmittedToolExecution::ImmediateResult(result) =
                run_plan(make_code_call("code.trace", &args))
            else {
                panic!("invalid or substituted trace selector reached the execution boundary");
            };
            assert!(!result.ok);
        }
    }

    #[test]
    fn batch_admits_request_objects_as_native_stdin() {
        let requests = json!([{"id":"one","cmd":"search","args":{"pattern":"needle","scope":"."}}]);
        let call = make_code_call("code.batch", &[("requests", requests.clone())]);
        let AdmittedToolExecution::Execute {
            action:
                AdmittedToolAction::ExecCodeIntel {
                    cli_args,
                    stdin_json: Some(stdin),
                    ..
                },
            ..
        } = run_plan(call)
        else {
            panic!("valid batch request must reach the sandboxed adapter");
        };
        assert_eq!(
            cli_args,
            [
                "batch",
                "--repo",
                "/Volumes/extension/tmp/humanagent",
                "--stdin"
            ]
        );
        assert_eq!(serde_json::from_str::<Value>(&stdin).unwrap(), requests);
    }

    #[test]
    fn only_exact_batch_requests_uses_the_object_array_parser() {
        let root = Path::new("/Volumes/extension/tmp/humanagent");
        let sandbox = SandboxConfig::default();
        let items = json!([{"id":"one","cmd":"search"}]);
        for (kind, name, key) in [
            (CodeIntelToolKind::Batch, "code.batch", "--requests"),
            (CodeIntelToolKind::Batch, "code.batch", "Requests"),
            (CodeIntelToolKind::Search, "code.search", "requests"),
        ] {
            let call = make_code_call(name, &[(key, items.clone())]);
            assert_eq!(
                validate_code_intel_arguments(root, &sandbox, kind, &call),
                Err(format!("invalid item in `{key}`"))
            );
        }
    }

    #[test]
    fn argument_value_routes_preserve_top_level_and_batch_contracts() {
        let root = Path::new("/Volumes/extension/tmp/humanagent");
        let sandbox = SandboxConfig::default();
        for (key, value, batch, allowed) in [
            ("scope", json!("."), false, true),
            ("scope", json!(".,../outside"), false, false),
            ("scope", json!("/outside"), false, false),
            ("scope", json!("~/outside"), false, false),
            ("scope", json!("--repo"), false, false),
            ("scope", json!(true), false, false),
            (
                "ranges",
                json!(["src/lib.rs:1-2", "../outside:3-4"]),
                false,
                false,
            ),
            (
                "ranges",
                json!(["src/lib.rs:1-2", "src/main.rs:3-4"]),
                true,
                true,
            ),
            ("pattern", json!("--repo"), false, true),
            ("pattern", json!("--repo"), true, false),
            ("regex", json!(true), true, true),
            ("maxResults", json!(2), true, true),
            ("unknown", json!(null), false, true),
            ("unknown", json!({}), false, true),
            ("unknown", json!(null), true, false),
            ("unknown", json!({}), true, false),
            ("unknown", json!([true]), false, false),
            ("--repo", json!("."), false, false),
        ] {
            let call = make_code_call("code.search", &[(key, value)]);
            assert_eq!(
                validate_arg_map(root, &sandbox, &["scope", "ranges"], &call.arguments, batch)
                    .is_ok(),
                allowed,
                "key={key} batch={batch} args={:?}",
                call.arguments,
            );
        }
    }

    #[test]
    fn git_read_verb_precedes_repo_flag() {
        let call = make_code_call("code.git", &[("subcmd", json!("STATUS"))]);
        let argv = build_code_intel_cli_args(CodeIntelToolKind::Git, "/repo", &call).unwrap();
        assert_eq!(&argv[..4], ["git", "status", "--repo", "/repo"]);
    }

    #[test]
    fn batch_rejects_nested_boundary_overrides_and_invalid_fields() {
        let root = Path::new("/Volumes/extension/tmp/humanagent");
        let sandbox = SandboxConfig::default();
        for args in [
            json!({"repo":"."}),
            json!({"--db-path":"scratch.db"}),
            json!({"external-driver":"driver"}),
            json!({"scope":".,../outside"}),
            json!({"scope":{"path":"."}}),
            json!({"pattern":"--repo"}),
            json!({"requests":[{"id":"two","cmd":"search"}]}),
            json!(["--repo", "."]),
        ] {
            let requests = json!([{"id":"one","cmd":"search","args":args}]);
            let reason = validate_batch_requests(root, &sandbox, &requests).unwrap_err();
            let call = make_code_call("code.batch", &[("requests", requests)]);
            assert_eq!(
                validate_code_intel_arguments(root, &sandbox, CodeIntelToolKind::Batch, &call),
                Err(reason)
            );
        }
    }

    #[test]
    fn slice_emits_one_range_flag_per_flat_ranges_item() {
        let call = make_code_call(
            "code.slice",
            &[("ranges", json!(["src/lib.rs:1-2", "src/lib.rs:5-6"]))],
        );
        let argv = build_code_intel_cli_args(CodeIntelToolKind::Slice, "/repo", &call).unwrap();
        assert_eq!(
            argv,
            [
                "slice",
                "--repo",
                "/repo",
                "--range",
                "src/lib.rs:1-2",
                "--range",
                "src/lib.rs:5-6",
                "--compact"
            ]
        );
    }

    #[test]
    fn four_subcommands_argv_snapshots() {
        let search_call = make_code_call(
            "code.search",
            &[
                ("pattern", json!("fn handle_\\w+")),
                ("scope", json!("crates/ha-runtime")),
                ("language", json!("rust")),
                ("regex", json!(true)),
                ("maxResults", json!(25)),
                ("contextLines", json!(2)),
            ],
        );
        let search_argv =
            build_code_intel_cli_args(CodeIntelToolKind::Search, "/repo", &search_call).unwrap();
        assert_eq!(
            search_argv,
            vec![
                "search",
                "--repo",
                "/repo",
                "--pattern",
                "fn handle_\\w+",
                "--scope",
                "crates/ha-runtime",
                "--language",
                "rust",
                "--regex",
                "--context-lines",
                "2",
                "--max-results",
                "25",
                "--compact",
            ]
        );

        let symbols_call = make_code_call(
            "code.symbols",
            &[
                ("symbol", json!("handle_kernel_tool")),
                ("scope", json!("crates/ha-runtime")),
                ("language", json!("rust")),
            ],
        );
        let symbols_argv =
            build_code_intel_cli_args(CodeIntelToolKind::Symbols, "/repo", &symbols_call).unwrap();
        assert_eq!(
            symbols_argv,
            vec![
                "symbols",
                "--repo",
                "/repo",
                "--scope",
                "crates/ha-runtime",
                "--language",
                "rust",
                "--symbol",
                "handle_kernel_tool",
                "--include-body",
                "--compact",
            ]
        );

        let symbols_list_call = make_code_call(
            "code.symbols",
            &[
                ("scope", json!("crates/ha-operators")),
                ("list", json!(true)),
                ("maxResults", json!(50)),
            ],
        );
        let symbols_list_argv =
            build_code_intel_cli_args(CodeIntelToolKind::Symbols, "/repo", &symbols_list_call)
                .unwrap();
        assert_eq!(
            symbols_list_argv,
            vec![
                "symbols",
                "--repo",
                "/repo",
                "--scope",
                "crates/ha-operators",
                "--list",
                "--max-results",
                "50",
                "--compact",
            ]
        );

        let calls_call = make_code_call(
            "code.calls",
            &[
                ("entrySymbol", json!("handle_kernel_tool")),
                ("scope", json!("crates/ha-runtime/src/dispatch")),
                ("direction", json!("callees")),
                ("maxDepth", json!(2)),
            ],
        );
        let calls_argv =
            build_code_intel_cli_args(CodeIntelToolKind::Calls, "/repo", &calls_call).unwrap();
        assert_eq!(
            calls_argv,
            vec![
                "calls",
                "--repo",
                "/repo",
                "--symbol",
                "handle_kernel_tool",
                "--scope",
                "crates/ha-runtime/src/dispatch",
                "--direction",
                "callees",
                "--max-depth",
                "2",
                "--compact",
            ]
        );

        let vf_call = make_code_call(
            "code.value_flow",
            &[
                ("anchorSymbol", json!("effective_call")),
                ("scope", json!("crates/ha-runtime/src/dispatch/mod.rs")),
                ("direction", json!("sink")),
            ],
        );
        let vf_argv =
            build_code_intel_cli_args(CodeIntelToolKind::ValueFlow, "/repo", &vf_call).unwrap();
        assert_eq!(
            vf_argv,
            vec![
                "value-flow",
                "--repo",
                "/repo",
                "--symbol",
                "effective_call",
                "--scope",
                "crates/ha-runtime/src/dispatch/mod.rs",
                "--direction",
                "sink",
                "--auto-anchor",
                "--compact",
            ]
        );
    }

    #[test]
    fn direction_enums_cannot_be_cross_used() {
        for bad_for_calls in ["origin", "sink", "bogus", "forward"] {
            let call = make_code_call(
                "code.calls",
                &[
                    ("symbol", json!("foo")),
                    ("direction", json!(bad_for_calls)),
                ],
            );
            let err = build_code_intel_cli_args(CodeIntelToolKind::Calls, "/repo", &call)
                .expect_err("calls must reject non-calls direction");
            assert!(err.contains("invalid --direction"), "err={err}");
        }

        for bad_for_vf in ["callers", "callees", "bogus", "forward"] {
            let call = make_code_call(
                "code.value_flow",
                &[("symbol", json!("foo")), ("direction", json!(bad_for_vf))],
            );
            let err = build_code_intel_cli_args(CodeIntelToolKind::ValueFlow, "/repo", &call)
                .expect_err("value-flow must reject non-value-flow direction");
            assert!(err.contains("invalid --direction"), "err={err}");
        }

        for ok_calls in ["callers", "callees", "both", "CALLERS"] {
            let call = make_code_call(
                "code.calls",
                &[("symbol", json!("foo")), ("direction", json!(ok_calls))],
            );
            assert!(
                build_code_intel_cli_args(CodeIntelToolKind::Calls, "/repo", &call).is_ok(),
                "calls should accept {ok_calls}"
            );
        }

        for ok_vf in ["origin", "sink", "both", "SINK"] {
            let call = make_code_call(
                "code.value_flow",
                &[("symbol", json!("foo")), ("direction", json!(ok_vf))],
            );
            assert!(
                build_code_intel_cli_args(CodeIntelToolKind::ValueFlow, "/repo", &call).is_ok(),
                "value-flow should accept {ok_vf}"
            );
        }
    }

    #[test]
    fn compact_and_full_are_mutually_exclusive() {
        let both = make_code_call(
            "code.search",
            &[
                ("pattern", json!("foo")),
                ("compact", json!(true)),
                ("full", json!(true)),
            ],
        );
        let err = build_code_intel_cli_args(CodeIntelToolKind::Search, "/repo", &both)
            .expect_err("compact + full must be rejected");
        assert!(err.contains("mutually exclusive"));

        let full_only = make_code_call(
            "code.search",
            &[("pattern", json!("foo")), ("full", json!(true))],
        );
        let argv =
            build_code_intel_cli_args(CodeIntelToolKind::Search, "/repo", &full_only).unwrap();
        assert!(argv.contains(&"--full".to_string()));
        assert!(!argv.contains(&"--compact".to_string()));

        let compact_false = make_code_call(
            "code.search",
            &[("pattern", json!("foo")), ("compact", json!(false))],
        );
        let argv =
            build_code_intel_cli_args(CodeIntelToolKind::Search, "/repo", &compact_false).unwrap();
        assert!(argv.contains(&"--full".to_string()));
        assert!(!argv.contains(&"--compact".to_string()));
    }

    #[test]
    fn forbidden_legacy_flags_are_never_emitted() {
        let forbidden = [
            "--query",
            "--top",
            "--limit",
            "--file",
            "--entry-file",
            "--include-text",
        ];
        for (kind, name) in [
            (CodeIntelToolKind::Search, "code.search"),
            (CodeIntelToolKind::Symbols, "code.symbols"),
            (CodeIntelToolKind::Calls, "code.calls"),
            (CodeIntelToolKind::ValueFlow, "code.value_flow"),
            (CodeIntelToolKind::Query, "code.query"),
        ] {
            let call = make_code_call(
                name,
                &[
                    ("query", json!("needle")),
                    ("symbol", json!("needle")),
                    ("top", json!(10)),
                    ("limit", json!(20)),
                    ("file", json!("src/lib.rs")),
                    ("entryFile", json!("src/lib.rs")),
                    ("includeText", json!(true)),
                    ("maxResults", json!(30)),
                ],
            );
            let argv = build_code_intel_cli_args(kind, "/repo", &call).unwrap();
            for bad in forbidden {
                assert!(
                    !argv.iter().any(|a| a == bad),
                    "{name} must never emit {bad}, got {argv:?}"
                );
            }
            // `--max-results` without `--regex` or `--list` must also not be emitted.
            assert!(
                !argv.iter().any(|a| a == "--max-results"),
                "{name} must not emit --max-results without --regex/--list: {argv:?}"
            );
        }
    }

    #[test]
    fn sandbox_policy_allows_nn_node_readwrite_and_plan_admits_code_intel() {
        assert_eq!(
            evaluate_code_intel_sandbox_path_access(".nn-node").unwrap(),
            Some(SandboxPathAccessKind::ReadWrite)
        );
        let call = make_code_call(
            "code.value_flow",
            &[("symbol", json!("cli_args")), ("scope", json!("crates"))],
        );
        match run_plan(call) {
            AdmittedToolExecution::Execute {
                action: AdmittedToolAction::ExecCodeIntel { cli_args, .. },
                ..
            } => {
                assert_eq!(cli_args[0], "value-flow");
                assert!(cli_args.contains(&"--auto-anchor".to_string()));
                assert!(cli_args.contains(&"--compact".to_string()));
            }
            other => panic!("expected ExecCodeIntel, got {other:?}"),
        }
    }
}
