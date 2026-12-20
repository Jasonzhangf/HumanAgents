use super::*;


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
pub enum AgyResumeEvaluationPort {
    Rejected {
        code: &'static str,
        message: String,
    },
    AdmittedResume {
        layout: TurnLayout,
        messages: Vec<ModelMessage>,
        payload: String,
        session: ReusableAgySessionSnapshot,
    },
    NeedsFullPayload {
        req: AgyContextPrepRequest,
        layout: TurnLayout,
        messages: Vec<ModelMessage>,
        envelope: ModelMessage,
        deferred: usize,
        pressure: usize,
    },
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
            .filter(|(m, _)| (m.role == MessageRole::System) == system)
            .map(|(m, note)| match note {
                Some(n) if !m.content.trim().is_empty() => {
                    std::borrow::Cow::Owned(format!("{}\n\n{n}", m.content))
                }
                Some(n) => std::borrow::Cow::Owned(n.to_string()),
                None => std::borrow::Cow::Borrowed(m.content.as_str()),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let mut system = join(true);
    let mut user = join(false);
    if let Some(extra) = ctx
        .custom_system_prompt
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if req.is_native_mode {
            user = format!("[深度客制化提示词]\n{extra}\n\n{user}");
        } else {
            system = format!("{system}\n\n[深度客制化提示词]\n{extra}");
        }
    }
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

fn append_live_swarm_inputs_and_evaluate_resume(
    ctx: &AgyContextPrepContext<'_>,
    req: AgyContextPrepRequest,
) -> Result<AgyResumeEvaluationPort, String> {
    let mut layout = ctx.initial_layout.clone();
    let mut messages = ctx.initial_messages.to_vec();
    let envelope = ModelMessage {
        content: render_agy_payload_pure(ctx, req, &[], &[], None),
        role: MessageRole::System,
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
    };
    let deferred = match append_preloaded_swarm_inputs_pure(
        ctx.task_id,
        ctx.preloaded_inputs,
        ctx.tail_last_seq,
        &mut layout,
        &mut messages,
        ctx.budget,
        Some(&envelope),
    ) {
        Ok(cost) => cost,
        Err(err) => {
            return Ok(AgyResumeEvaluationPort::Rejected {
                code: "context.input_source",
                message: err.to_string(),
            });
        }
    };

    let mut pressure = 0usize;
    if let Some(rec) = ctx.reusable_session.clone().filter(|_| deferred == 0) {
        let mut delta = layout.latest_instruction.clone();
        let start = layout.frozen_len - usize::from(layout.has_handoff);
        let task_switched = rec.last_task_id.as_deref() != Some(ctx.task_id);
        for (idx, msg) in messages.iter().enumerate() {
            let note = ctx.initial_image_notes.get(idx).and_then(Option::as_deref);
            let in_tail = idx >= start;
            if in_tail && msg.role == MessageRole::User && msg.content != layout.latest_instruction
            {
                delta.push_str("\n\n");
                delta.push_str(&msg.content);
                if let Some(n) = note {
                    delta.push_str("\n\n");
                    delta.push_str(n);
                }
            } else if msg.role == MessageRole::User && (in_tail || task_switched) {
                if let Some(n) = note {
                    delta.push_str("\n\n");
                    delta.push_str(n);
                }
            }
        }
        if task_switched {
            delta = if agy_prompt_template(ctx.mode, ctx.snap.subagent_role, req.readonly)
                == AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge
            {
                format!(
                    "[当前任务 ID: {}，kernel-tool 端点：http://127.0.0.1:{}/api/tasks/{}/kernel-tool]\n{delta}",
                    ctx.task_id, req.port, ctx.task_id
                )
            } else {
                format!("[当前任务 ID: {}]\n{delta}", ctx.task_id)
            };
        }
        if ctx.budget.admits_resume(rec.cumulative_tokens, &delta) {
            return Ok(AgyResumeEvaluationPort::AdmittedResume {
                layout,
                messages,
                payload: delta,
                session: rec,
            });
        }
        pressure = (rec.cumulative_tokens as usize).saturating_add(estimate(&delta));
    }

    Ok(AgyResumeEvaluationPort::NeedsFullPayload {
        req,
        layout,
        messages,
        envelope,
        deferred,
        pressure,
    })
}

fn render_full_agy_payload_and_fold_if_needed(
    ctx: &AgyContextPrepContext<'_>,
    eval_port: AgyResumeEvaluationPort,
) -> Result<AdmittedAgyContextOutcome, String> {
    match eval_port {
        AgyResumeEvaluationPort::Rejected { code, message } => {
            Ok(AdmittedAgyContextOutcome::Rejected { code, message })
        }
        AgyResumeEvaluationPort::AdmittedResume {
            layout,
            messages,
            payload,
            session,
        } => Ok(AdmittedAgyContextOutcome::Admitted {
            layout,
            messages,
            payload,
            resume_session: Some(session),
            fold_receipt: None,
        }),
        AgyResumeEvaluationPort::NeedsFullPayload {
            req,
            mut layout,
            mut messages,
            envelope,
            deferred,
            pressure,
        } => {
            let resume = layout.resume_message().cloned();
            let mut payload = render_agy_payload_pure(
                ctx,
                req,
                &messages,
                ctx.initial_image_notes,
                resume.as_ref(),
            );
            let before = pressure.max(estimate(&payload)).max(if deferred > 0 {
                layout.request_tokens(ctx.budget, &messages, Some(&envelope)) + deferred
            } else {
                0
            });
            let mut fold_receipt = None;

            if ctx.budget.decide(Stage::Live, before) == Action::Fold {
                let through = layout
                    .fold_history(ctx.snap, &mut messages)
                    .map(str::to_string);
                if deferred > 0 {
                    let retry_deferred = match append_preloaded_swarm_inputs_pure(
                        ctx.task_id,
                        ctx.preloaded_inputs,
                        ctx.tail_last_seq,
                        &mut layout,
                        &mut messages,
                        ctx.budget,
                        Some(&envelope),
                    ) {
                        Ok(cost) => cost,
                        Err(err) => {
                            return Ok(AdmittedAgyContextOutcome::Rejected {
                                code: "context.input_source",
                                message: err.to_string(),
                            });
                        }
                    };
                    if retry_deferred > 0 {
                        return Ok(AdmittedAgyContextOutcome::Rejected {
                            code: "context.budget",
                            message: "当前窗口无法完整容纳下一条协作输入".into(),
                        });
                    }
                }
                payload = render_agy_payload_pure(
                    ctx,
                    req,
                    &messages,
                    ctx.initial_image_notes,
                    resume.as_ref(),
                );
                let after = estimate(&payload);
                if let Err(err) = ctx.budget.require_final(after) {
                    return Ok(AdmittedAgyContextOutcome::Rejected {
                        code: "context.budget",
                        message: err.message,
                    });
                }
                fold_receipt = Some(build_fold_commit_receipt_pure(
                    ctx.snap,
                    layout.history_boundary,
                    layout.has_handoff,
                    before,
                    after,
                    through.as_deref(),
                ));
            }

            Ok(AdmittedAgyContextOutcome::Admitted {
                layout,
                messages,
                payload,
                resume_session: None,
                fold_receipt,
            })
        }
    }
}

/// Compile-time validated pure circuit #4: appends live swarm inputs, adjudicates AGY conversation
/// resume delta vs full payload rendering, and folds checkpoint history under pressure.
#[compile_chips(typed)]
pub fn s5_agy_context_preparation_plan<'a>(
) -> impl CompositeChip<AgyContextPrepContext<'a>, AgyContextPrepRequest, AdmittedAgyContextOutcome>
{
    StaticChain::bind_chips(
        "S5AgyContextPreparationPlan",
        "agy_prep_req",
        "admitted_agy_context",
        [
            Chip::new(
                "AppendLiveSwarmInputsAndEvaluateResume",
                "agy_prep_req",
                "agy_resume_eval",
                Effect::Pure,
                append_live_swarm_inputs_and_evaluate_resume,
            ),
            Chip::new(
                "RenderFullAgyPayloadAndFoldIfNeeded",
                "agy_resume_eval",
                "admitted_agy_context",
                Effect::Pure,
                render_full_agy_payload_and_fold_if_needed,
            ),
        ],
    )
}
