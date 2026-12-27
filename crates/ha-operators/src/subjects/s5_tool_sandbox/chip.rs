// @chip:circuit-pure
use super::*;

fn cleared_rejected(cleared: &BoundaryClearedTool) -> Option<&RejectionOutcome> {
    let BoundaryClearedTool::Rejected(rej) = cleared else {
        return None;
    };
    Some(rej)
}

fn cleared_non_rejection_action(
    ctx: &ToolSandboxContext,
    cleared: &BoundaryClearedTool,
) -> Option<AdmittedToolAction> {
    let read_file = || {
        let BoundaryClearedTool::ReadFile { resolved_path } = cleared else {
            return None;
        };
        Some(AdmittedToolAction::ReadFile {
            resolved_path: resolved_path.clone(),
        })
    };
    let write_file = || {
        let BoundaryClearedTool::WriteFile {
            raw_path,
            resolved_path,
        } = cleared
        else {
            return None;
        };
        let content = ctx
            .call
            .arguments
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Some(AdmittedToolAction::WriteFile {
            raw_path: raw_path.clone(),
            resolved_path: resolved_path.clone(),
            content,
        })
    };
    let edit_file = || {
        let BoundaryClearedTool::EditFile {
            raw_path,
            resolved_path,
        } = cleared
        else {
            return None;
        };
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
        Some(AdmittedToolAction::EditFile {
            raw_path: raw_path.clone(),
            resolved_path: resolved_path.clone(),
            old_text,
            new_text,
        })
    };
    let readonly_plan = || {
        let BoundaryClearedTool::ExecReadonlyPlan { plan, timeout_ms } = cleared else {
            return None;
        };
        Some(AdmittedToolAction::ExecReadonlyPlan {
            plan: plan.clone(),
            timeout_ms: *timeout_ms,
        })
    };
    let bash_shell = || {
        let BoundaryClearedTool::ExecBashShell {
            command,
            seatbelt_profile,
            timeout_ms,
        } = cleared
        else {
            return None;
        };
        Some(AdmittedToolAction::ExecBashShell {
            command: command.clone(),
            seatbelt_profile: seatbelt_profile.clone(),
            timeout_ms: *timeout_ms,
        })
    };
    let code_intel = || {
        let BoundaryClearedTool::ExecCodeIntel {
            cli_args,
            seatbelt_profile,
        } = cleared
        else {
            return None;
        };
        Some(AdmittedToolAction::ExecCodeIntel {
            cli_args: cli_args.clone(),
            seatbelt_profile: seatbelt_profile.clone(),
        })
    };
    read_file()
        .or_else(write_file)
        .or_else(edit_file)
        .or_else(readonly_plan)
        .or_else(bash_shell)
        .or_else(code_intel)
}

fn synthesize_execution_after_clear(
    ctx: &ToolSandboxContext,
    cleared: &BoundaryClearedTool,
) -> Result<AdmittedToolExecution, String> {
    let action = cleared_non_rejection_action(ctx, cleared)
        .ok_or_else(|| "unsupported boundary cleared tool variant".to_string())?;
    let name = ctx.call.name.as_str();
    let model_purpose = arg_trimmed(&ctx.call, "purpose");
    let parsed_shell = parse_shell_tool_call(&ctx.call);
    let parsed_semantic = parsed_shell.as_ref().map(|sh| {
        (
            classify_shell_tool_category(sh).to_string(),
            model_purpose.unwrap_or(&sh.display_name).to_string(),
            Some(sh.display_command.clone()),
        )
    });
    let fallback_semantic = || {
        (
            classify_tool_category(name).to_string(),
            model_purpose.unwrap_or(name).to_string(),
            model_purpose.is_some().then(|| name.to_string()),
        )
    };
    let (category, title, sem_action) = parsed_semantic.unwrap_or_else(fallback_semantic);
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

/// Chip 4: synthesizes the final pure `AdmittedToolExecution` (`ImmediateResult` or `Execute` + `ToolSemantic`).
fn synthesize_tool_execution_plan(
    ctx: &ToolSandboxContext,
    cleared: BoundaryClearedTool,
) -> Result<AdmittedToolExecution, String> {
    let rejected_result =
        cleared_rejected(&cleared).map(|rej| rej.clone().into_tool_result(&ctx.call));
    let Some(result) = rejected_result else {
        return synthesize_execution_after_clear(ctx, &cleared);
    };
    Ok(AdmittedToolExecution::ImmediateResult(result))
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
