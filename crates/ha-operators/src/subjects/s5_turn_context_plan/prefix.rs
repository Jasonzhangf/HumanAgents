// @chip:circuit-pure
use pipeline_runtime::operators::{cmp, logic, lut, mux};
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirectiveSourceFieldRule {
    entry_kind: &'static str,
    field_key: &'static str,
}

// @table:decisions object=TurnDirectiveJournalSource module=s5_turn_context_plan
const DIRECTIVE_SOURCE_FIELD_TABLE: &[DirectiveSourceFieldRule] = &[
    DirectiveSourceFieldRule {
        entry_kind: "task.created",
        field_key: "directive",
    },
    DirectiveSourceFieldRule {
        entry_kind: "task.updated",
        field_key: "directive",
    },
    DirectiveSourceFieldRule {
        entry_kind: "task.input",
        field_key: "text",
    },
];

type WarmPrefixLockEvalFn = fn(usize, &[ModelMessage], Option<&InboxNotices>) -> Option<usize>;

fn eval_exact_prefix_len(
    composed_prefix_len: usize,
    _cached_messages: &[ModelMessage],
    _inbox: Option<&InboxNotices>,
) -> Option<usize> {
    Some(composed_prefix_len)
}

fn eval_detect_locked_base_len(
    _composed_prefix_len: usize,
    cached_messages: &[ModelMessage],
    inbox: Option<&InboxNotices>,
) -> Option<usize> {
    detect_locked_base_prefix_len(cached_messages, inbox)
}

fn eval_no_match_prefix_len(
    _composed_prefix_len: usize,
    _cached_messages: &[ModelMessage],
    _inbox: Option<&InboxNotices>,
) -> Option<usize> {
    None
}

#[derive(Clone, Copy)]
struct WarmPrefixLockExecRule {
    strategy: WarmPrefixLockStrategy,
    eval_fn: WarmPrefixLockEvalFn,
}

// @table:decisions object=WarmPrefixLockExecution module=s5_turn_context_plan
const WARM_PREFIX_LOCK_EXEC_TABLE: &[WarmPrefixLockExecRule] = &[
    WarmPrefixLockExecRule {
        strategy: WarmPrefixLockStrategy::ExactPrefix,
        eval_fn: eval_exact_prefix_len,
    },
    WarmPrefixLockExecRule {
        strategy: WarmPrefixLockStrategy::DetectLockedBase,
        eval_fn: eval_detect_locked_base_len,
    },
    WarmPrefixLockExecRule {
        strategy: WarmPrefixLockStrategy::NoMatch,
        eval_fn: eval_no_match_prefix_len,
    },
];

type CachedResumeReconcileFn = fn(
    &mut ComposedPrefixAndHandoffPort,
    CachedLiveTurnContext,
    Option<usize>,
    usize,
) -> (usize, Vec<ModelMessage>, bool, Option<InboxNotices>);

fn apply_cached_resume_continue(
    prefix: &mut ComposedPrefixAndHandoffPort,
    mut cached: CachedLiveTurnContext,
    locked_prefix_len: Option<usize>,
    seen: usize,
) -> (usize, Vec<ModelMessage>, bool, Option<InboxNotices>) {
    let split_at = locked_prefix_len.unwrap_or(prefix.messages.len());
    prefix.layout.seen_goal_patch_seq = cached.seen_goal_patch_seq;
    prefix.layout.folded_goal_patch_seq = cached.folded_goal_patch_seq;
    let live = cached.messages.split_off(split_at);
    prefix.messages = cached.messages;
    prefix.layout.frozen_len = split_at;
    (seen, live, true, cached.inbox)
}

fn apply_cached_resume_refresh(
    prefix: &mut ComposedPrefixAndHandoffPort,
    cached: CachedLiveTurnContext,
    _locked_prefix_len: Option<usize>,
    _seen: usize,
) -> (usize, Vec<ModelMessage>, bool, Option<InboxNotices>) {
    let first_assistant = cached
        .messages
        .iter()
        .position(|m| cmp::eq(m.role, MessageRole::Assistant))
        .unwrap_or(cached.messages.len());
    let prefix_len = prefix.messages.len();
    let has_inbox = cmp::is_some(&cached.inbox);
    mux::mux2_lazy(
        has_inbox,
        (cached.messages, cached.inbox),
        |(msgs, inbox_opt)| {
            let mut live = Vec::new();
            let next_inbox = inbox_opt.map(|mut inbox| {
                let mut directed = Vec::new();
                inbox.leading.retain_mut(|position| {
                    let valid_notice = msgs[..first_assistant]
                        .get(*position)
                        .filter(|notice| cmp::eq(notice.role, MessageRole::User))
                        .cloned();
                    let keep = cmp::is_some(&valid_notice);
                    valid_notice.into_iter().for_each(|notice| {
                        let next = prefix_len + live.len();
                        let is_directed = inbox.directed_positions.contains(position);
                        mux::mux2_lazy(
                            is_directed,
                            &mut directed,
                            |dir| dir.push(next),
                            |_| {},
                        );
                        *position = next;
                        live.push(notice);
                    });
                    keep
                });
                for (index, message) in msgs
                    .into_iter()
                    .enumerate()
                    .skip(first_assistant)
                    .filter(|(idx, _)| logic::not(inbox.rebuilt_positions.contains(idx)))
                {
                    let is_directed = inbox.directed_positions.contains(&index);
                    let next = prefix_len + live.len();
                    mux::mux2_lazy(
                        is_directed,
                        &mut directed,
                        |dir| dir.push(next),
                        |_| {},
                    );
                    live.push(message);
                }
                inbox.directed_positions = directed;
                inbox.rebuilt_positions.clear();
                inbox
            });
            (0, live, false, next_inbox)
        },
        |(msgs, _)| {
            let live: Vec<ModelMessage> = msgs.into_iter().skip(first_assistant).collect();
            (0, live, false, None)
        },
    )
}

fn apply_cached_resume_rebuild(
    _prefix: &mut ComposedPrefixAndHandoffPort,
    cached: CachedLiveTurnContext,
    _locked_prefix_len: Option<usize>,
    _seen: usize,
) -> (usize, Vec<ModelMessage>, bool, Option<InboxNotices>) {
    (0, Vec::new(), false, cached.inbox)
}

#[derive(Clone, Copy)]
struct CachedResumeReconcileRule {
    resume_mode: Resume,
    apply_fn: CachedResumeReconcileFn,
}

// @table:decisions object=CachedLiveResumeReconcile module=s5_turn_context_plan
const CACHED_RESUME_RECONCILE_TABLE: &[CachedResumeReconcileRule] = &[
    CachedResumeReconcileRule {
        resume_mode: Resume::Continue,
        apply_fn: apply_cached_resume_continue,
    },
    CachedResumeReconcileRule {
        resume_mode: Resume::Refresh,
        apply_fn: apply_cached_resume_refresh,
    },
    CachedResumeReconcileRule {
        resume_mode: Resume::Rebuild,
        apply_fn: apply_cached_resume_rebuild,
    },
];

// ---------------------------------------------------------------------------
// 4. Chip #1: S5TurnContextPrefixAndResumePlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5TurnContextPrefixAndResumePlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnContextPrefixRequest {
    pub has_candidate_tail: bool,
}

pub struct TurnContextPrefixContext<'a> {
    pub policy: &'a TurnContextPolicyTable,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub role: ConsoleAgentRole,
    pub journal_entries: &'a [JournalEntry],
    pub static_system_prompt: String,
    pub memory_prompt: Option<String>,
    pub persona_prompt: Option<String>,
    pub mail_history: &'a [JournalEntry],
    pub cached_live: Option<CachedLiveTurnContext>,
}

#[derive(Debug, Clone)]
pub struct ResolvedTurnDirectivePort {
    pub has_candidate_tail: bool,
    pub directive: String,
}

#[derive(Debug, Clone)]
pub struct ComposedPrefixAndHandoffPort {
    pub has_candidate_tail: bool,
    pub raw_base_directive: String,
    pub directive_msg_idx: usize,
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub handoff: Option<CheckpointData>,
}

#[derive(Debug, Clone)]
pub struct AdmittedTurnContextPrefixPlan {
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub journal_scan_start: usize,
    pub resumed_live: bool,
    pub handoff_tail_load: Option<(CheckpointData, bool)>,
}

fn resolve_turn_directive_from_journal(
    ctx: &TurnContextPrefixContext<'_>,
    req: TurnContextPrefixRequest,
) -> Result<ResolvedTurnDirectivePort, String> {
    let recipient = ctx.snap.agent_key.as_deref().unwrap_or(ctx.holder);
    let directive_source = ctx.journal_entries.iter().find(|e| {
        appsdk_table_engine::find_rule(DIRECTIVE_SOURCE_FIELD_TABLE, |r| {
            cmp::eq(r.entry_kind, e.kind.as_str())
        })
        .ok()
        .flatten()
        .and_then(|rule| e.data.get(rule.field_key).and_then(Value::as_str))
        .is_some_and(|s| logic::not(s.trim().is_empty()))
    });
    let is_live_input_directive = directive_source
        .filter(|e| {
            logic::and(
                cmp::eq(e.kind.as_str(), "task.input"),
                cmp::eq(
                    e.data.get("text").and_then(Value::as_str),
                    Some(ctx.snap.directive.as_str()),
                ),
            )
        })
        .map(task_input_spec)
        .transpose()
        .map_err(|e| e.to_string())?
        .is_some_and(|spec| spec.live_delivery);

    let is_legacy_wake_directive = logic::and(
        logic::not(is_live_input_directive),
        directive_source.is_some_and(|e| {
            let key = mux::mux2(cmp::eq(e.kind.as_str(), "task.input"), "text", "directive");
            logic::and(
                cmp::eq(
                    e.data.get(key).and_then(Value::as_str),
                    Some(ctx.snap.directive.as_str()),
                ),
                legacy_mail_wake_pure(e, ctx.snap.directive.trim(), recipient, ctx.mail_history),
            )
        }),
    );

    let directive = mux::mux2_lazy(
        is_live_input_directive,
        (),
        |_| String::new(),
        |_| {
            mux::mux2_lazy(
                is_legacy_wake_directive,
                ctx,
                |c| c.policy.legacy_wake_notice.to_owned(),
                |c| c.snap.directive.clone(),
            )
        },
    );

    Ok(ResolvedTurnDirectivePort {
        has_candidate_tail: req.has_candidate_tail,
        directive,
    })
}

pub(super) fn format_folded_directive_with_goal_patches(
    base_directive: &str,
    patches: &[ha_types::GoalPatchEntry],
    through_seq: u64,
) -> String {
    let active = logic::and(cmp::gt(through_seq, 0), logic::not(patches.is_empty()));
    mux::mux2_lazy(
        active,
        (),
        |_| {
            let mut selected: Vec<&ha_types::GoalPatchEntry> = patches
                .iter()
                .filter(|p| cmp::le(p.patch_seq, through_seq))
                .collect();
            mux::mux2_lazy(
                selected.is_empty(),
                &mut selected,
                |_| base_directive.to_owned(),
                |items| {
                    items.sort_by_key(|p| p.patch_seq);
                    let mut block = format!(
                        "<folded-goal-patches through-seq=\"{through_seq}\">\n以下补充/变更已合入本任务目标（与原目标冲突处以编号更大的补充为准）："
                    );
                    for p in items.iter() {
                        block.push_str(&format!("\n- [Patch #{} @ {}] {}", p.patch_seq, p.ts, p.text));
                    }
                    block.push_str("\n</folded-goal-patches>");
                    mux::mux2_lazy(
                        base_directive.trim().is_empty(),
                        block,
                        |b| b,
                        |b| format!("{base_directive}\n\n{b}"),
                    )
                },
            )
        },
        |_| base_directive.to_owned(),
    )
}

fn compose_frozen_prefix_and_handoff(
    ctx: &TurnContextPrefixContext<'_>,
    resolved: ResolvedTurnDirectivePort,
) -> Result<ComposedPrefixAndHandoffPort, String> {
    let (prefix_rules, _) = turn_sections();
    let mut layers = Layers::default();
    layers.put(Layer::System, ctx.static_system_prompt.clone(), vec![]);
    mux::mux2_lazy(
        cmp::is_none(&ctx.snap.subagent_role),
        (ctx, &mut layers),
        |(c, ly)| {
            c.memory_prompt
                .as_deref()
                .and_then(build_memory_reference_message)
                .into_iter()
                .for_each(|message| ly.put(Layer::Memory, message, vec![]));
            c.persona_prompt
                .as_ref()
                .into_iter()
                .for_each(|persona| ly.put(Layer::Persona, persona.clone(), vec![]));
        },
        |_| {},
    );
    let candidate_folded_seq = mux::mux2(
        logic::not(resolved.has_candidate_tail),
        ctx.cached_live
            .as_ref()
            .map_or(ctx.snap.active_goal_patch_seq, |c| c.folded_goal_patch_seq),
        ctx.snap.active_goal_patch_seq,
    );
    let folded_directive = format_folded_directive_with_goal_patches(
        &resolved.directive,
        &ctx.snap.goal_patches,
        candidate_folded_seq,
    );
    layers.put(
        Layer::Directive,
        folded_directive,
        ctx.snap.images.clone(),
    );
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        &ctx.snap.checkpoints,
        ctx.snap.active_checkpoint_id.as_deref(),
    );
    let spine_owned: Vec<CheckpointData> =
        lineage.active_spine.iter().copied().cloned().collect();
    // The default expanded window is `HISTORY.recent` rows: older checkpoint detail is indexed only,
    // which keeps the frozen prefix stable. A pressure fold can still commit a smaller boundary.
    let history_boundary = committed_boundary(&spine_owned, ctx.journal_entries)
        .max(spine_owned.len().saturating_sub(HISTORY.recent));
    let (history, handoff) = mux::mux2_lazy(
        resolved.has_candidate_tail,
        ctx,
        |c| -> Result<(Option<String>, Option<CheckpointData>), String> {
            let current = c
                .snap
                .active_checkpoint_id
                .as_deref()
                .and_then(|aid| {
                    c.snap
                        .checkpoints
                        .iter()
                        .find(|ck| cmp::eq(ck.checkpoint_id.as_str(), aid))
                })
                .or(c.snap.checkpoint.as_ref())
                .ok_or_else(|| "prepared handoff missing checkpoint".to_string())?;
            let (hist, _) =
                render_handoff_parts(&c.snap.checkpoints, current, c.journal_entries);
            Ok((hist, Some(current.clone())))
        },
        |c| {
            let (h, ck) = render_history_index_only(
                &c.snap.checkpoints,
                c.snap.active_checkpoint_id.as_deref(),
                history_boundary,
                c.journal_entries,
            );
            Ok((h, ck.cloned()))
        },
    )?;
    let has_handoff = cmp::is_some(&handoff);
    history
        .into_iter()
        .for_each(|message| layers.put(Layer::Checkpoints, message, vec![]));
    let directive_msg_idx = prefix_rules
        .iter()
        .take_while(|r| cmp::ne(r.layer, Layer::Directive))
        .filter(|r| layers.contains(r.layer))
        .count();
    let messages = layers.compose(prefix_rules, vec![]);
    let inbox =
        InboxNotices::from_journal(ctx.journal_entries, ctx.holder).map_err(|e| e.to_string())?;
    let layout = TurnLayout {
        inbox,
        journal_len: ctx.journal_entries.len(),
        checkpoint_count: ctx.snap.checkpoints.len(),
        input_scan_seq: 0,
        seen_goal_patch_seq: candidate_folded_seq,
        folded_goal_patch_seq: candidate_folded_seq,
        frozen_len: messages.len(),
        history_boundary,
        has_handoff,
        token_cursor: Default::default(),
        retained_steps: 0,
        resume_prompt: None,
        latest_instruction: resolved.directive.clone(),
    };
    Ok(ComposedPrefixAndHandoffPort {
        has_candidate_tail: resolved.has_candidate_tail,
        raw_base_directive: resolved.directive,
        directive_msg_idx,
        messages,
        layout,
        handoff,
    })
}

const DYNAMIC_TAIL_WRAPPERS: &[&str] = &[
    "<runtime-inputs>",
    "<latest-user-decisions",
    "<runtime-executor-notice",
    "<runtime-provider-notice",
    "<goal-patch-pointer",
    "<manager-scope-diagnosis",
    "<manager-delivery-rejection",
    "<swarm-updates>",
    "<project-swarm-concurrency",
    "<step-clock-anchor>",
];

// Compile-time invariant: warm KV-cache prefix lock must always stop before
// dynamic concurrency and clock wrappers.
const _: () = {
    let mut found_concurrency = false;
    let mut found_clock = false;
    let mut i = 0;
    while i < DYNAMIC_TAIL_WRAPPERS.len() {
        let b = DYNAMIC_TAIL_WRAPPERS[i].as_bytes();
        found_concurrency |= (b.len() == b"<project-swarm-concurrency".len()) & (b[1] == b'p');
        found_clock |=
            (b.len() == b"<step-clock-anchor>".len()) & (b[1] == b's') & (b[2] == b't');
        i += 1;
    }
    assert!(found_concurrency && found_clock);
};

fn is_dynamic_tail_wrapper(content: &str) -> bool {
    appsdk_table_engine::find_rule(DYNAMIC_TAIL_WRAPPERS, |prefix| content.starts_with(*prefix))
        .ok()
        .flatten()
        .is_some()
}

pub(super) fn detect_locked_base_prefix_len(
    messages: &[ModelMessage],
    inbox: Option<&InboxNotices>,
) -> Option<usize> {
    cmp::eq(messages.first().map(|m| m.role), Some(MessageRole::System)).then(|| {
        let (prefix_rules, _) = turn_sections();
        let max_prefix_len = messages.len().min(prefix_rules.len());
        let extra = (1..max_prefix_len)
            .take_while(|&idx| {
                let msg = &messages[idx];
                let in_inbox = inbox.is_some_and(|ib| {
                    logic::or3(
                        ib.leading.contains(&idx),
                        ib.rebuilt_positions.contains(&idx),
                        ib.directed_positions.contains(&idx),
                    )
                });
                logic::and3(
                    cmp::eq(msg.role, MessageRole::User),
                    logic::not(in_inbox),
                    logic::not(is_dynamic_tail_wrapper(&msg.content)),
                )
            })
            .count();
        1 + extra
    })
}

fn reconcile_cached_live_resume_prefix(
    ctx: &TurnContextPrefixContext<'_>,
    mut prefix: ComposedPrefixAndHandoffPort,
) -> Result<AdmittedTurnContextPrefixPlan, String> {
    let mut journal_scan_start = 0;
    let mut live = Vec::new();
    let mut resumed_live = false;

    ctx.cached_live
        .clone()
        .filter(|_| logic::not(prefix.has_candidate_tail))
        .into_iter()
        .try_for_each(|cached| -> Result<(), String> {
            let owner = crate::fsm::effective_runtime_slot(ctx.snap);
            let shared_main = logic::and(
                crate::fsm::lookup_role_policy_for_key(
                    owner,
                    ctx.snap.policy_subagent_role(),
                    ctx.snap.is_design_member(),
                )
                .is_control_plane_slot,
                cmp::is_none(&ctx.snap.parent_task_id),
            );
            let seen = cached.seen_journal_len;
            let journal_len_at_start = ctx.journal_entries.len();
            let seen_in_bounds = cmp::le(seen, journal_len_at_start);
            let has_unseen_checkpoint = logic::and(
                seen_in_bounds,
                ctx.journal_entries.get(seen..).is_some_and(|tail| {
                    tail.iter().any(|e| cmp::eq(e.kind.as_str(), "checkpoint"))
                }),
            );
            let valid = logic::all(&[
                cmp::eq(cached.holder.as_str(), ctx.holder),
                cmp::eq(cached.role, ctx.role),
                cmp::eq(&cached.workspace_cwd, &ctx.snap.workspace_cwd),
                logic::not(cached.messages.is_empty()),
                seen_in_bounds,
                logic::not(logic::and(prefix.layout.has_handoff, has_unseen_checkpoint)),
            ]);
            let completed = ctx
                .journal_entries
                .iter()
                .take(seen)
                .rev()
                .find_map(|entry| completion_boundary_for_session(entry, shared_main).transpose())
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            let exact_prefix_match = cached.messages.starts_with(&prefix.messages);
            let has_inbox = cmp::is_some(&cached.inbox);
            let same_system = cmp::eq(cached.messages.first(), prefix.messages.first());
            let lock_strategy = lut::lookup_unique(WARM_PREFIX_LOCK_POLICY_TABLE, |r| {
                logic::and4(
                    cmp::eq(r.exact_prefix_match, exact_prefix_match),
                    lut::cell_eq(r.shared_main, shared_main),
                    lut::cell_eq(r.has_inbox, has_inbox),
                    lut::cell_eq(r.same_system, same_system),
                )
            })
            .map_err(str::to_string)?
            .strategy;
            let lock_exec = lut::lookup_unique(WARM_PREFIX_LOCK_EXEC_TABLE, |r| {
                cmp::eq(r.strategy, lock_strategy)
            })
            .map_err(str::to_string)?;
            let locked_prefix_len =
                (lock_exec.eval_fn)(prefix.messages.len(), &cached.messages, cached.inbox.as_ref());
            let prefix_matches = cmp::is_some(&locked_prefix_len);

            let resume_mode = resume_for_session(
                valid,
                shared_main,
                ctx.snap.status,
                ctx.snap.stage,
                ctx.snap.archived,
                completed,
                prefix_matches,
            );
            let resume_rule = lut::lookup_unique(CACHED_RESUME_RECONCILE_TABLE, |r| {
                cmp::eq(r.resume_mode, resume_mode)
            })
            .map_err(str::to_string)?;
            let (next_scan_start, mut next_live, next_resumed, remaining_inbox) =
                (resume_rule.apply_fn)(&mut prefix, cached, locked_prefix_len, seen);

            let has_remaining_inbox = cmp::is_some(&remaining_inbox);
            mux::mux2_lazy(
                has_remaining_inbox,
                (remaining_inbox, &mut next_live, &mut prefix.layout.inbox),
                |(inbox_opt, lv, layout_inbox)| {
                    let non_empty_live = logic::not(lv.is_empty());
                    inbox_opt
                        .filter(|_| non_empty_live)
                        .into_iter()
                        .for_each(|inbox| layout_inbox.merge_live(inbox));
                },
                |(_, lv, _)| {
                    lv.retain(|msg| logic::not(legacy_inbox_notice_pure(msg)));
                },
            );
            sanitize_tool_call_pairing(&mut next_live);
            journal_scan_start = next_scan_start;
            live = next_live;
            resumed_live = next_resumed;
            Ok(())
        })?;

    let needs_cold_goal_patch_fold = logic::and(
        logic::not(resumed_live),
        cmp::lt(
            prefix.layout.folded_goal_patch_seq,
            ctx.snap.active_goal_patch_seq,
        ),
    );
    mux::mux2_lazy(
        needs_cold_goal_patch_fold,
        (&mut prefix, ctx),
        |(pf, c)| {
            pf.messages
                .get_mut(pf.directive_msg_idx)
                .into_iter()
                .for_each(|dir_msg| {
                    dir_msg.content = format_folded_directive_with_goal_patches(
                        &pf.raw_base_directive,
                        &c.snap.goal_patches,
                        c.snap.active_goal_patch_seq,
                    );
                });
            pf.layout.folded_goal_patch_seq = c.snap.active_goal_patch_seq;
            pf.layout.seen_goal_patch_seq = c.snap.active_goal_patch_seq;
        },
        |_| {},
    );

    let handoff_tail_load = prefix.handoff.map(|ckpt| {
        let restore_tail = logic::not(live.iter().any(|m| cmp::eq(m.role, MessageRole::Assistant)));
        (ckpt, restore_tail)
    });

    Ok(AdmittedTurnContextPrefixPlan {
        messages: prefix.messages,
        layout: prefix.layout,
        live,
        journal_scan_start,
        resumed_live,
        handoff_tail_load,
    })
}

/// Compile-time validated pure circuit #1: resolves turn directive, frozen prefix layers,
/// and cached `LiveTurnContext` `Continue` / `Refresh` / `Rebuild` reconciliation.
#[compile_chips(typed)]
pub fn s5_turn_context_prefix_and_resume_plan<'a>(
) -> impl CompositeChip<TurnContextPrefixContext<'a>, TurnContextPrefixRequest, AdmittedTurnContextPrefixPlan, > {
    StaticChain::bind_chips(
        "S5TurnContextPrefixAndResumePlan",
        "prefix_req",
        "admitted_prefix_plan",
        [
            Chip::new(
                "ResolveTurnDirectiveFromJournal",
                "prefix_req",
                "resolved_directive",
                Effect::Pure,
                resolve_turn_directive_from_journal,
            ),
            Chip::new(
                "ComposeFrozenPrefixAndHandoff",
                "resolved_directive",
                "composed_prefix",
                Effect::Pure,
                compose_frozen_prefix_and_handoff,
            ),
            Chip::new(
                "ReconcileCachedLiveResumePrefix",
                "composed_prefix",
                "admitted_prefix_plan",
                Effect::Pure,
                reconcile_cached_live_resume_prefix,
            ),
        ],
    )
}
