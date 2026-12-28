// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, logic, lut, mux};
use super::*;

type AgyContextFailure = (&'static str, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgyResumeDeltaInclusion {
    Skip,
    ContentAndNote,
    NoteOnly,
}

type AgyResumeDeltaApplyFn = fn(&mut String, &str, Option<&str>);

fn apply_skip_resume_delta(_delta: &mut String, _content: &str, _note: Option<&str>) {}

fn apply_content_and_note_resume_delta(delta: &mut String, content: &str, note: Option<&str>) {
    delta.push_str("\n\n");
    delta.push_str(content);
    note.into_iter().for_each(|n| {
        delta.push_str("\n\n");
        delta.push_str(n);
    });
}

fn apply_note_only_resume_delta(delta: &mut String, _content: &str, note: Option<&str>) {
    note.into_iter().for_each(|n| {
        delta.push_str("\n\n");
        delta.push_str(n);
    });
}

#[derive(Clone, Copy)]
struct AgyResumeDeltaRule {
    is_user: bool,
    in_tail: Option<bool>,
    differs_from_latest: Option<bool>,
    task_switched: Option<bool>,
    inclusion: AgyResumeDeltaInclusion,
    apply: AgyResumeDeltaApplyFn,
}

// @table:decisions object=AgyResumeDeltaInclusion module=s5_turn_context_plan
const AGY_RESUME_DELTA_INCLUSION_TABLE: &[AgyResumeDeltaRule] = &[
    AgyResumeDeltaRule {
        is_user: false,
        in_tail: None,
        differs_from_latest: None,
        task_switched: None,
        inclusion: AgyResumeDeltaInclusion::Skip,
        apply: apply_skip_resume_delta,
    },
    AgyResumeDeltaRule {
        is_user: true,
        in_tail: Some(true),
        differs_from_latest: Some(true),
        task_switched: None,
        inclusion: AgyResumeDeltaInclusion::ContentAndNote,
        apply: apply_content_and_note_resume_delta,
    },
    AgyResumeDeltaRule {
        is_user: true,
        in_tail: Some(true),
        differs_from_latest: Some(false),
        task_switched: None,
        inclusion: AgyResumeDeltaInclusion::NoteOnly,
        apply: apply_note_only_resume_delta,
    },
    AgyResumeDeltaRule {
        is_user: true,
        in_tail: Some(false),
        differs_from_latest: None,
        task_switched: Some(true),
        inclusion: AgyResumeDeltaInclusion::NoteOnly,
        apply: apply_note_only_resume_delta,
    },
    AgyResumeDeltaRule {
        is_user: true,
        in_tail: Some(false),
        differs_from_latest: None,
        task_switched: Some(false),
        inclusion: AgyResumeDeltaInclusion::Skip,
        apply: apply_skip_resume_delta,
    },
];

// ---------------------------------------------------------------------------
// 7. Chip #4: S5AgyContextPreparationPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5AgyContextPreparationPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyContextPrepRequest {
    pub port: u16,
    pub is_native_mode: bool,
    pub readonly: bool,
}

pub struct AgyContextPrepContext<'a> {
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub mode: &'a str,
    pub cwd_name: &'a str,
    pub custom_system_prompt: Option<&'a str>,
    pub budget: &'a Budget,
    pub initial_layout: &'a TurnLayout,
    pub initial_messages: &'a [ModelMessage],
    pub initial_image_notes: &'a [Option<String>],
    pub reminder: Option<&'a ModelMessage>,
    pub reusable_session: Option<ReusableAgySessionSnapshot>,
    pub preloaded_inputs: &'a [PreloadedSwarmInputEntry],
    pub tail_last_seq: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct AgyFullPayloadCandidate {
    pub req: AgyContextPrepRequest,
    pub layout: TurnLayout,
    pub messages: Vec<ModelMessage>,
    pub envelope: ModelMessage,
    pub deferred: usize,
    pub pressure: usize,
}

#[derive(Debug, Clone)]
pub struct AgyResumeEvaluationPort {
    pub settled: Option<AdmittedAgyContextOutcome>,
    pub full_candidate: Option<AgyFullPayloadCandidate>,
}

#[derive(Debug, Clone)]
pub enum AdmittedAgyContextOutcome {
    Admitted {
        layout: TurnLayout,
        messages: Vec<ModelMessage>,
        payload: String,
        resume_session: Option<ReusableAgySessionSnapshot>,
        fold_receipt: Option<FoldCommitReceipt>,
    },
    Rejected {
        code: &'static str,
        message: String,
    },
}

fn render_agy_payload_pure(
    ctx: &AgyContextPrepContext<'_>,
    req: AgyContextPrepRequest,
    rows: &[ModelMessage],
    notes: &[Option<String>],
    launch: Option<&ModelMessage>,
) -> String {
    let join = |system: bool| -> String {
        rows.iter()
            .enumerate()
            .map(|(i, m)| (m, notes.get(i).and_then(Option::as_deref)))
            .chain(launch.into_iter().map(|m| (m, None)))
            .chain(ctx.reminder.into_iter().map(|m| (m, None)))
            .filter(|(m, _)| cmp::eq(cmp::eq(m.role, MessageRole::System), system))
            .map(|(m, note)| {
                note.map_or_else(
                    || std::borrow::Cow::Borrowed(m.content.as_str()),
                    |n| {
                        mux::mux2_lazy(
                            logic::not(m.content.trim().is_empty()),
                            (m, n),
                            |(msg, nt)| std::borrow::Cow::Owned(format!("{}\n\n{nt}", msg.content)),
                            |(_, nt)| std::borrow::Cow::Owned(nt.to_string()),
                        )
                    },
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let mut system = join(true);
    let mut user = join(false);
    ctx.custom_system_prompt
        .map(str::trim)
        .filter(|s| logic::not(s.is_empty()))
        .into_iter()
        .for_each(|extra| {
            mux::mux2_lazy(
                req.is_native_mode,
                (&mut system, &mut user),
                |(_, usr)| *usr = format!("[深度客制化提示词]\n{extra}\n\n{usr}"),
                |(sys, _)| *sys = format!("{sys}\n\n[深度客制化提示词]\n{extra}"),
            );
        });
    build_agy_prompt_payload(
        ctx.mode,
        ctx.snap.subagent_role,
        req.readonly,
        ctx.task_id,
        ctx.holder,
        ctx.cwd_name,
        req.port,
        &system,
        &user,
    )
}

fn append_live_swarm_inputs_and_evaluate_resume_inner(
    ctx: &AgyContextPrepContext<'_>,
    req: AgyContextPrepRequest,
) -> Result<AgyResumeEvaluationPort, AgyContextFailure> {
    let mut layout = ctx.initial_layout.clone();
    let mut messages = ctx.initial_messages.to_vec();
    let envelope = ModelMessage {
        content: render_agy_payload_pure(ctx, req, &[], &[], None),
        role: MessageRole::System,
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
    };
    let deferred = append_preloaded_swarm_inputs_pure(
        ctx.task_id,
        ctx.preloaded_inputs,
        ctx.tail_last_seq,
        &mut layout,
        &mut messages,
        ctx.budget,
        Some(&envelope),
    )
    .map_err(|err| ("context.input_source", err.to_string()))?;

    let candidate_session = ctx
        .reusable_session
        .clone()
        .filter(|_| cmp::eq(deferred, 0));

    mux::mux2_lazy(
        cmp::is_some(&candidate_session),
        (candidate_session, layout, messages, envelope),
        |(rec_opt, lay, msgs, env)| {
            let rec = rec_opt.ok_or(("context.budget", "missing reusable session".to_string()))?;
            let mut delta = lay.latest_instruction.clone();
            let start = lay.frozen_len.saturating_sub(usize::from(lay.has_handoff));
            let task_switched = cmp::ne(rec.last_task_id.as_deref(), Some(ctx.task_id));
            for (idx, msg) in msgs.iter().enumerate() {
                let note = ctx.initial_image_notes.get(idx).and_then(Option::as_deref);
                let is_user = cmp::eq(msg.role, MessageRole::User);
                let in_tail = cmp::ge(idx, start);
                let differs_from_latest =
                    cmp::ne(msg.content.as_str(), lay.latest_instruction.as_str());
                let rule = lut::lookup_unique(AGY_RESUME_DELTA_INCLUSION_TABLE, |r| {
                    logic::and4(
                        cmp::eq(r.is_user, is_user),
                        lut::cell_eq(r.in_tail, in_tail),
                        lut::cell_eq(r.differs_from_latest, differs_from_latest),
                        lut::cell_eq(r.task_switched, task_switched),
                    )
                })
                .map_err(|code| ("context.budget", code.to_string()))?;
                let _inclusion = rule.inclusion;
                (rule.apply)(&mut delta, &msg.content, note);
            }
            let final_delta = mux::mux2_lazy(
                task_switched,
                delta,
                |d| {
                    let has_kernel_bridge = cmp::eq(
                        agy_prompt_template(ctx.mode, ctx.snap.subagent_role, req.readonly),
                        AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge,
                    );
                    mux::mux2_lazy(
                        has_kernel_bridge,
                        d,
                        |body| {
                            format!(
                                "[当前任务 ID: {}，kernel-tool 端点：http://127.0.0.1:{}/api/tasks/{}/kernel-tool]\n{body}",
                                ctx.task_id, req.port, ctx.task_id
                            )
                        },
                        |body| format!("[当前任务 ID: {}]\n{body}", ctx.task_id),
                    )
                },
                |d| d,
            );
            let admitted = ctx
                .budget
                .admits_resume(rec.cumulative_tokens, &final_delta);
            Ok(mux::mux2_lazy(
                admitted,
                (rec, lay, msgs, env, final_delta),
                |(session, layout_ok, messages_ok, _, payload)| AgyResumeEvaluationPort {
                    settled: Some(AdmittedAgyContextOutcome::Admitted {
                        layout: layout_ok,
                        messages: messages_ok,
                        payload,
                        resume_session: Some(session),
                        fold_receipt: None,
                    }),
                    full_candidate: None,
                },
                |(session, layout_full, messages_full, envelope_full, delta_rejected)| {
                    let pressure = (session.cumulative_tokens as usize)
                        .saturating_add(estimate(&delta_rejected));
                    AgyResumeEvaluationPort {
                        settled: None,
                        full_candidate: Some(AgyFullPayloadCandidate {
                            req,
                            layout: layout_full,
                            messages: messages_full,
                            envelope: envelope_full,
                            deferred,
                            pressure,
                        }),
                    }
                },
            ))
        },
        |(_, lay, msgs, env)| {
            Ok(AgyResumeEvaluationPort {
                settled: None,
                full_candidate: Some(AgyFullPayloadCandidate {
                    req,
                    layout: lay,
                    messages: msgs,
                    envelope: env,
                    deferred,
                    pressure: 0,
                }),
            })
        },
    )
}

fn append_live_swarm_inputs_and_evaluate_resume(
    ctx: &AgyContextPrepContext<'_>,
    req: AgyContextPrepRequest,
) -> Result<AgyResumeEvaluationPort, String> {
    Ok(
        append_live_swarm_inputs_and_evaluate_resume_inner(ctx, req).unwrap_or_else(
            |(code, message)| AgyResumeEvaluationPort {
                settled: Some(AdmittedAgyContextOutcome::Rejected { code, message }),
                full_candidate: None,
            },
        ),
    )
}

fn render_full_agy_payload_and_fold_inner(
    ctx: &AgyContextPrepContext<'_>,
    mut cand: AgyFullPayloadCandidate,
) -> Result<AdmittedAgyContextOutcome, AgyContextFailure> {
    let resume = cand.layout.resume_message().cloned();
    let initial_payload = render_agy_payload_pure(
        ctx,
        cand.req,
        &cand.messages,
        ctx.initial_image_notes,
        resume.as_ref(),
    );
    let deferred_floor = mux::mux2_lazy(
        cmp::gt(cand.deferred, 0),
        (&cand.layout, &cand.messages, &cand.envelope),
        |(lay, msgs, env)| lay.request_tokens(ctx.budget, msgs, Some(env)) + cand.deferred,
        |_| 0,
    );
    let before = cand
        .pressure
        .max(estimate(&initial_payload))
        .max(deferred_floor);

    let (payload, fold_receipt) = mux::mux2_lazy(
        cmp::eq(ctx.budget.decide(Stage::Live, before), Action::Fold),
        (initial_payload, &mut cand.layout, &mut cand.messages),
        |(_, lay, msgs)| -> Result<(String, Option<FoldCommitReceipt>), AgyContextFailure> {
            let through = lay.fold_history(ctx.snap, msgs).map(str::to_string);
            mux::mux2_lazy(
                cmp::gt(cand.deferred, 0),
                (&mut *lay, &mut *msgs),
                |(l_inner, m_inner)| -> Result<(), AgyContextFailure> {
                    let retry_deferred = append_preloaded_swarm_inputs_pure(
                        ctx.task_id,
                        ctx.preloaded_inputs,
                        ctx.tail_last_seq,
                        l_inner,
                        m_inner,
                        ctx.budget,
                        Some(&cand.envelope),
                    )
                    .map_err(|err| ("context.input_source", err.to_string()))?;
                    mux::mux2_lazy(
                        cmp::gt(retry_deferred, 0),
                        (),
                        |_| {
                            Err((
                                "context.budget",
                                "当前窗口无法完整容纳下一条协作输入".into(),
                            ))
                        },
                        |_| Ok(()),
                    )
                },
                |_| Ok(()),
            )?;
            let folded_payload = render_agy_payload_pure(
                ctx,
                cand.req,
                msgs,
                ctx.initial_image_notes,
                resume.as_ref(),
            );
            let after = estimate(&folded_payload);
            ctx.budget
                .require_final(after)
                .map_err(|err| ("context.budget", err.message))?;
            let receipt = build_fold_commit_receipt_pure(
                ctx.snap,
                lay.history_boundary,
                lay.has_handoff,
                before,
                after,
                through.as_deref(),
            );
            Ok((folded_payload, Some(receipt)))
        },
        |(p, _, _)| Ok((p, None)),
    )?;

    Ok(AdmittedAgyContextOutcome::Admitted {
        layout: cand.layout,
        messages: cand.messages,
        payload,
        resume_session: None,
        fold_receipt,
    })
}

fn render_full_agy_payload_and_fold_if_needed(
    ctx: &AgyContextPrepContext<'_>,
    eval_port: AgyResumeEvaluationPort,
) -> Result<AdmittedAgyContextOutcome, String> {
    eval_port
        .settled
        .or_else(|| {
            eval_port.full_candidate.map(|cand| {
                render_full_agy_payload_and_fold_inner(ctx, cand).unwrap_or_else(
                    |(code, message)| AdmittedAgyContextOutcome::Rejected { code, message },
                )
            })
        })
        .ok_or_else(|| "missing AGY resume evaluation port state".to_string())
}

pub const CHIP_CHAIN_S5_AGY_CONTEXT_PREPARATION_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S5AgyContextPreparationPlan",
    "agy_prep_req",
    "admitted_agy_context",
    [
        ChipStepSpec::new("AppendLiveSwarmInputsAndEvaluateResume", "agy_prep_req", "agy_resume_eval", Effect::Pure),
        ChipStepSpec::new("RenderFullAgyPayloadAndFoldIfNeeded", "agy_resume_eval", "admitted_agy_context", Effect::Pure),
    ],
);

/// Compile-time validated pure circuit #4: appends live swarm inputs, adjudicates AGY conversation
/// resume delta vs full payload rendering, and folds checkpoint history under pressure.

pub fn s5_agy_context_preparation_plan<'a>(
) -> impl CompositeChip<AgyContextPrepContext<'a>, AgyContextPrepRequest, AdmittedAgyContextOutcome> {
    Chain2::new(
        &CHIP_CHAIN_S5_AGY_CONTEXT_PREPARATION_PLAN,
        append_live_swarm_inputs_and_evaluate_resume,
        render_full_agy_payload_and_fold_if_needed,
    )
}
