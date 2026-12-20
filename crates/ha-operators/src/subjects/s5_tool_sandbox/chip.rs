use super::*;

/// Chip 4: synthesizes the final pure `AdmittedToolExecution` (`ImmediateResult` or `Execute` + `ToolSemantic`).
fn synthesize_tool_execution_plan(
    ctx: &ToolSandboxContext,
    cleared: BoundaryClearedTool,
) -> Result<AdmittedToolExecution, String> {
    let action = match cleared {
        BoundaryClearedTool::Rejected(rej) => {
            return Ok(AdmittedToolExecution::ImmediateResult(
                rej.into_tool_result(&ctx.call),
            ));
        }
        BoundaryClearedTool::ReadFile { resolved_path } => {
            AdmittedToolAction::ReadFile { resolved_path }
        }
        BoundaryClearedTool::WriteFile {
            raw_path,
            resolved_path,
        } => {
            let content = ctx
                .call
                .arguments
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            AdmittedToolAction::WriteFile {
                raw_path,
                resolved_path,
                content,
            }
        }
        BoundaryClearedTool::EditFile {
            raw_path,
            resolved_path,
        } => {
            let old_text = ctx
                .call
                .arguments
                .get("oldText")
                .or_else(|| ctx.call.arguments.get("old_text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let new_text = ctx
                .call
                .arguments
                .get("newText")
                .or_else(|| ctx.call.arguments.get("new_text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            AdmittedToolAction::EditFile {
                raw_path,
                resolved_path,
                old_text,
                new_text,
            }
        }
        BoundaryClearedTool::ExecReadonlyPlan { plan, timeout_ms } => {
            AdmittedToolAction::ExecReadonlyPlan { plan, timeout_ms }
        }
        BoundaryClearedTool::ExecBashShell {
            command,
            seatbelt_profile,
            timeout_ms,
        } => AdmittedToolAction::ExecBashShell {
            command,
            seatbelt_profile,
            timeout_ms,
        },
        BoundaryClearedTool::ExecCodeIntel { cli_args } => {
            AdmittedToolAction::ExecCodeIntel { cli_args }
        }
    };

    let name = ctx.call.name.as_str();
    let model_purpose = arg_trimmed(&ctx.call, "purpose");
    let parsed_shell = parse_shell_tool_call(&ctx.call);
    let (category, title, sem_action) = if let Some(ref sh) = parsed_shell {
        (
            classify_shell_tool_category(sh).to_string(),
            model_purpose.unwrap_or(&sh.display_name).to_string(),
            Some(sh.display_command.clone()),
        )
    } else {
        (
            classify_tool_category(name).to_string(),
            model_purpose.unwrap_or(name).to_string(),
            if model_purpose.is_some() {
                Some(name.into())
            } else {
                None
            },
        )
    };

    Ok(AdmittedToolExecution::Execute {
        action,
        semantic_meta: AdmittedToolSemanticMeta {
            category,
            title,
            action: sem_action,
            parsed_shell,
        },
    })
}

/// Compile-time wired S5 tool sandbox & shell semantic planner (`S5ToolSandboxPlan`).
#[compile_chips(typed)]
pub fn s5_tool_sandbox_plan(
) -> impl CompositeChip<ToolSandboxContext, ToolSandboxRequest, AdmittedToolExecution> {
    StaticChain::bind_chips(
        "S5ToolSandboxPlan",
        "tool_sandbox_request",
        "admitted_tool_execution",
        [
            Chip::new(
                "ClassifyToolSurface",
                "tool_sandbox_request",
                "classified_tool_surface",
                Effect::Pure,
                classify_tool_surface,
            ),
            Chip::new(
                "AttributeReadonlyAndCapability",
                "classified_tool_surface",
                "capability_attributed_tool",
                Effect::Pure,
                attribute_readonly_and_capability,
            ),
            Chip::new(
                "EnforceWorkspaceAndSafetyBoundary",
                "capability_attributed_tool",
                "boundary_cleared_tool",
                Effect::Pure,
                enforce_workspace_and_safety_boundary,
            ),
            Chip::new(
                "SynthesizeToolExecutionPlan",
                "boundary_cleared_tool",
                "admitted_tool_execution",
                Effect::Pure,
                synthesize_tool_execution_plan,
            ),
        ],
    )
}
