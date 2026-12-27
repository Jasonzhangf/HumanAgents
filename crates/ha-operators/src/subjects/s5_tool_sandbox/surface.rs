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

fn arg_bool(call: &ToolCall, key: &str) -> Option<bool> {
    call.arguments.get(key).and_then(|v| v.as_bool())
}

fn arg_is_active(call: &ToolCall, key: &str) -> bool {
    arg_bool(call, key) == Some(true)
        || arg_trimmed(call, key).is_some()
        || arg_usize(call, key).is_some()
}

pub(crate) fn build_code_intel_cli_args(
    kind: CodeIntelToolKind,
    repo: &str,
    call: &ToolCall,
) -> Result<Vec<String>, String> {
    let spec = appsdk_table_engine::find_rule(CODE_INTEL_CLI_SPEC_TABLE, |s| s.kind == kind)
        .map_err(|code| format!("CODE_INTEL_CLI_SPEC_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("CODE_INTEL_CLI_SPEC_TABLE missing spec for {kind:?}"))?;
    let mut cli_args: Vec<String> = vec![spec.subcmd.into(), "--repo".into(), repo.to_string()];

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

    spec.primary_flag.map(|(flag, keys)| {
        let val = keys.iter().find_map(|k| arg_trimmed(call, k)).unwrap_or("");
        cli_args.extend([flag.into(), val.into()]);
    });
    spec.str_flags.iter().for_each(|&(flag, key)| {
        arg_trimmed(call, key).map(|v| cli_args.extend([flag.into(), v.into()]));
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
            let gate_open = required_any.iter().any(|req| arg_bool(call, req) == Some(true));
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
    let output_flag = use_full.then_some("--full").unwrap_or("--compact");
    cli_args.push(output_flag.into());
    Ok(cli_args)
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
            Path::new("/tmp/repo"),
            "/tmp/repo".to_string(),
            &SandboxConfig::default(),
            None,
            &call,
        );
        let exec = s5_tool_sandbox_plan().run(&ctx, ToolSandboxRequest { call_index: 0 });
        exec.expect("s5_tool_sandbox_plan should succeed")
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
        let argv = build_code_intel_cli_args(CodeIntelToolKind::Search, "/repo", &full_only).unwrap();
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
