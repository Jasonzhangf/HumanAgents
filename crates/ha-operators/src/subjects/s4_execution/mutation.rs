// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic};

// ---------------------------------------------------------------------------
// 3. S4_TASK_MUTATION
//    ValidateTaskMutationTarget -> PlanRunningDeliveryOrPatch -> AdmittedTaskMutation
// ---------------------------------------------------------------------------

/// Cold target snapshot & caller/origin scope supplied to `S4_TASK_MUTATION` via `&TaskMutationContext`.
#[derive(Debug, Clone, Copy)]
pub struct TaskMutationContext<'a> {
    pub target_snapshot: Option<&'a TaskSnapshot>,
    pub target_task_id: &'a str,
    pub caller_task_id: &'a str,
    pub caller_agent_key: &'a str,
    pub origin_anchor: Option<&'a str>,
    pub existing_queued_followup_id: Option<&'a str>,
    pub delivery_mode: Option<&'a str>,
}

/// Compact hot-port request (`<= 64B`) entering `S4_TASK_MUTATION`.
#[derive(Debug, Clone, Copy)]
pub struct TaskMutationRequest<'a> {
    pub title: Option<&'a str>,
    pub progress_note: Option<&'a str>,
    pub directive: Option<&'a str>,
    pub stage: Option<&'a str>,
}

/// Intermediate port emitted after confirming target existence and aligning directive with origin anchor.
#[derive(Debug, Clone)]
pub struct ValidatedTaskMutationTarget {
    pub task: TaskExecutionRef,
    pub title: Option<String>,
    pub progress_note: Option<String>,
    pub raw_directive: Option<String>,
    pub aligned_directive: Option<String>,
    pub stage: Option<String>,
    pub delivery_mode: Option<String>,
}

/// Step 1 of `s4_task_mutation`: validates target task existence and aligns directive with origin anchor.
fn validate_task_mutation_target<'a>(
    ctx: &TaskMutationContext<'a>,
    req: TaskMutationRequest<'a>,
) -> Result<ValidatedTaskMutationTarget, String> {
    let Some(snap) = ctx.target_snapshot else {
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {}", ctx.target_task_id),
        ));
    };
    let task = TaskExecutionRef::new(
        &snap.task_id,
        ProjectScopeId::parse_optional(snap.project_id.as_deref()),
    )?;
    let aligned_directive = req.directive.map(|d| {
        logic::not(d.contains("[原始需求锚点 · Origin Anchor"))
            .then(|| {
                ctx.origin_anchor.map(|anchor| {
                    format!(
                        "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
                    )
                })
            })
            .flatten()
            .unwrap_or_else(|| d.to_string())
    });
    let delivery_mode = ctx
        .delivery_mode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    Ok(ValidatedTaskMutationTarget {
        task,
        title: req.title.map(ToString::to_string),
        progress_note: req.progress_note.map(ToString::to_string),
        raw_directive: req.directive.map(ToString::to_string),
        aligned_directive,
        stage: req.stage.map(ToString::to_string),
        delivery_mode,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskMutationDeliveryRule {
    pub is_currently_running: Option<bool>,
    pub is_cross_task: Option<bool>,
    pub has_aligned_directive: Option<bool>,
    pub is_queue_mode: Option<bool>,
    pub mode: TaskMutationMode,
}

// @table:decisions object=TaskMutationDeliveryDecision module=s4_execution
pub const TASK_MUTATION_DELIVERY_DECISION_TABLE: &[TaskMutationDeliveryRule] = &[
    TaskMutationDeliveryRule {
        is_currently_running: Some(false),
        is_cross_task: None,
        has_aligned_directive: None,
        is_queue_mode: None,
        mode: TaskMutationMode::PatchInPlace,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(false),
        has_aligned_directive: None,
        is_queue_mode: None,
        mode: TaskMutationMode::PatchInPlace,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(true),
        has_aligned_directive: Some(false),
        is_queue_mode: None,
        mode: TaskMutationMode::PatchInPlace,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(true),
        has_aligned_directive: Some(true),
        is_queue_mode: Some(true),
        mode: TaskMutationMode::QueueFollowup,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(true),
        has_aligned_directive: Some(true),
        is_queue_mode: Some(false),
        mode: TaskMutationMode::SteerActive,
    },
];

/// Step 2 of `s4_task_mutation`: plans running cross-task `queue`/`steer` delivery vs in-place
/// patch via `TASK_MUTATION_DELIVERY_DECISION_TABLE` and validates stage updates via `evaluate_task_stage_update`.
fn plan_running_delivery_or_patch<'a>(
    ctx: &TaskMutationContext<'a>,
    validated: ValidatedTaskMutationTarget,
) -> Result<AdmittedTaskMutation, String> {
    let Some(snap) = ctx.target_snapshot else {
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {}", validated.task.task_id()),
        ));
    };
    let is_currently_running = logic::or(
        cmp::eq(snap.status, TaskStatus::Running),
        cmp::eq(snap.status, TaskStatus::Waiting),
    );
    let is_cross_task = snap.task_id != ctx.caller_task_id;
    let is_queue_mode = validated.delivery_mode.as_deref() == Some("queue");
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let delivery_mode =
        appsdk_table_engine::find_rule(TASK_MUTATION_DELIVERY_DECISION_TABLE, |r| {
            m(r.is_currently_running, is_currently_running)
                && m(r.is_cross_task, is_cross_task)
                && m(
                    r.has_aligned_directive,
                    validated.aligned_directive.is_some(),
                )
                && m(r.is_queue_mode, is_queue_mode)
        })
        .expect("TASK_MUTATION_DELIVERY_DECISION_TABLE rules must be disjoint")
        .expect("TASK_MUTATION_DELIVERY_DECISION_TABLE must be exhaustive")
        .mode;

    let Some(()) = cmp::ne(delivery_mode, TaskMutationMode::QueueFollowup).then_some(()) else {
        let dir_text = validated.aligned_directive.as_deref().unwrap_or("");
        let raw_for_title = validated.raw_directive.as_deref().unwrap_or(dir_text);
        let followup_title = validated
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                let clean_line = raw_for_title
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with("[原始需求锚点"))
                    .unwrap_or(raw_for_title);
                format!(
                    "后续排队：{}",
                    clean_line.chars().take(48).collect::<String>()
                )
            });
        return Ok(AdmittedTaskMutation::mint(
            __mint_seal(),
            AdmittedTaskMutationInput {
                task: validated.task,
                mode: TaskMutationMode::QueueFollowup,
                aligned_directive: validated.aligned_directive,
                title: validated.title,
                progress_note: validated.progress_note,
                followup_title: Some(followup_title),
                dedupe_followup_task_id: ctx.existing_queued_followup_id.map(ToString::to_string),
                patch_stage: None,
                unarchive_before_patch: false,
                reopen_before_patch: false,
                edited_in_queue: false,
            },
        ));
    };
    let Some(()) = cmp::ne(delivery_mode, TaskMutationMode::SteerActive).then_some(()) else {
        return Ok(AdmittedTaskMutation::mint(
            __mint_seal(),
            AdmittedTaskMutationInput {
                task: validated.task,
                mode: TaskMutationMode::SteerActive,
                aligned_directive: validated.aligned_directive,
                title: validated.title,
                progress_note: validated.progress_note,
                followup_title: None,
                dedupe_followup_task_id: None,
                patch_stage: None,
                unarchive_before_patch: false,
                reopen_before_patch: false,
                edited_in_queue: false,
            },
        ));
    };

    let edited_in_queue = logic::or(
        cmp::eq(snap.status, TaskStatus::Queued),
        cmp::eq(snap.status, TaskStatus::Created),
    );
    let stage_plan = validated
        .stage
        .as_ref()
        .map(
            |raw_stage| -> Result<(Option<String>, bool, bool), String> {
                let is_manager = lookup_role_policy_for_key(ctx.caller_agent_key, None, false)
                    .can_force_reopen_or_resume;
                let evaluated = evaluate_task_stage_update(snap, raw_stage);
                'stage: {
                    let Ok(outcome) = evaluated else {
                        let Err(msg) = evaluated else {
                            return Err("task stage update evaluation missing".to_string());
                        };
                        let Some(()) = is_manager.then_some(()) else {
                            return Err(msg);
                        };
                        break 'stage Ok((
                            Some(raw_stage.to_ascii_lowercase()),
                            snap.archived,
                            true,
                        ));
                    };
                    let Some(stage_str) = outcome else {
                        break 'stage Ok((None, false, false));
                    };
                    break 'stage Ok((Some(stage_str), false, false));
                }
            },
        )
        .transpose()?;
    let (patch_stage, unarchive_before_patch, reopen_before_patch) =
        stage_plan.unwrap_or((None, false, false));

    Ok(AdmittedTaskMutation::mint(
        __mint_seal(),
        AdmittedTaskMutationInput {
            task: validated.task,
            mode: TaskMutationMode::PatchInPlace,
            aligned_directive: validated.aligned_directive,
            title: validated.title,
            progress_note: validated.progress_note,
            followup_title: None,
            dedupe_followup_task_id: None,
            patch_stage,
            unarchive_before_patch,
            reopen_before_patch,
            edited_in_queue,
        },
    ))
}

pub const CHIP_CHAIN_S4_TASK_MUTATION: ChipChainSpec<2> = ChipChainSpec::new(
    "S4TaskMutation",
    "task_mutation_request",
    "admitted_task_mutation",
    [
        ChipStepSpec::new("ValidateTaskMutationTarget", "task_mutation_request", "validated_task_mutation_target", Effect::Pure),
        ChipStepSpec::new("PlanRunningDeliveryOrPatch", "validated_task_mutation_target", "admitted_task_mutation", Effect::Pure),
    ],
);

/// Compile-time wired S4 Task mutation planning chip (`S4TaskMutation`).

pub fn s4_task_mutation<'a>(
) -> impl CompositeChip<TaskMutationContext<'a>, TaskMutationRequest<'a>, AdmittedTaskMutation> {
    Chain2::new(
        &CHIP_CHAIN_S4_TASK_MUTATION,
        validate_task_mutation_target,
        plan_running_delivery_or_patch,
    )
}
