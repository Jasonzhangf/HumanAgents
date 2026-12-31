// @chip:circuit-pure
use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, logic, lut, mux};
use super::*;

// @table:decisions object=TurnDirectiveJournalSource module=s5_turn_context_plan
const DIRECTIVE_SOURCE_FIELD_TABLE: &[(&'static str, &'static str)] = &[
    ("task.created", "directive"),
    ("task.updated", "directive"),
    ("task.input", "text"),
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

// @table:decisions object=WarmPrefixLockExecution module=s5_turn_context_plan
const WARM_PREFIX_LOCK_EXEC_TABLE: &[(WarmPrefixLockStrategy, WarmPrefixLockEvalFn)] = &[
    (WarmPrefixLockStrategy::ExactPrefix, eval_exact_prefix_len),
    (WarmPrefixLockStrategy::DetectLockedBase, eval_detect_locked_base_len),
    (WarmPrefixLockStrategy::NoMatch, eval_no_match_prefix_len),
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

// @table:decisions object=CachedLiveResumeReconcile module=s5_turn_context_plan
const CACHED_RESUME_RECONCILE_TABLE: &[(Resume, CachedResumeReconcileFn)] = &[
    (Resume::Continue, apply_cached_resume_continue),
    (Resume::Refresh, apply_cached_resume_refresh),
    (Resume::Rebuild, apply_cached_resume_rebuild),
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
    pub recent_session_handoff: Option<String>,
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
    pub recent_session_handoff: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AdmittedTurnContextPrefixPlan {
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub journal_scan_start: usize,
    pub resumed_live: bool,
    pub handoff_tail_load: Option<(CheckpointData, bool)>,
    pub recent_session_handoff: Option<String>,
}

fn resolve_turn_directive_from_journal(
    ctx: &TurnContextPrefixContext<'_>,
    req: TurnContextPrefixRequest,
) -> Result<ResolvedTurnDirectivePort, String> {
    let recipient = ctx.snap.agent_key.as_deref().unwrap_or(ctx.holder);
    let directive_source = ctx.journal_entries.iter().find(|e| {
        lut::lookup_unique(DIRECTIVE_SOURCE_FIELD_TABLE, |(entry_kind, _)| {
            cmp::eq(*entry_kind, e.kind.as_str())
        })
        .ok()
        .and_then(|(_, field_key)| e.data.get(*field_key).and_then(Value::as_str))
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
    crate::goal_patch_op::format_folded_directive(base_directive, patches, through_seq)
}

fn compose_frozen_prefix_and_handoff(
    ctx: &TurnContextPrefixContext<'_>,
    resolved: ResolvedTurnDirectivePort,
) -> Result<ComposedPrefixAndHandoffPort, String> {
    let (prefix_rules, _) = turn_sections();
    let mut layers = Layers::default();
    layers.put(Layer::System, ctx.static_system_prompt.clone(), vec![]);
    ctx.memory_prompt
        .as_deref()
        .and_then(build_memory_reference_message)
        .into_iter()
        .for_each(|message| layers.put(Layer::Memory, message, vec![]));
    ctx.persona_prompt
        .as_ref()
        .into_iter()
        .for_each(|persona| layers.put(Layer::Persona, persona.clone(), vec![]));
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
    let history_policy = ctx.policy.history_policy();
    // Only committed budget fold receipts advance `history_boundary`; ordinary appends
    // must NEVER move the sliding window and rewrite earlier checkpoint messages.
    let history_boundary = crate::context_op::committed_boundary_with_recent(
        &spine_owned,
        ctx.journal_entries,
        ctx.policy.history_recent,
    );
    let handoff = mux::mux2_lazy(
        resolved.has_candidate_tail,
        ctx,
        |c| -> Result<Option<CheckpointData>, String> {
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
            Ok(Some(current.clone()))
        },
        |c| {
            let ck = crate::context_op::layers::active_handoff(c.journal_entries)
                .and_then(|id| {
                    c.snap
                        .checkpoints
                        .iter()
                        .rev()
                        .find(|ck| cmp::eq(ck.checkpoint_id.as_str(), id))
                })
                .cloned();
            Ok(ck)
        },
    )?;
    let has_handoff = cmp::is_some(&handoff);
    let active_id_for_chain = handoff
        .as_ref()
        .map(|c| c.checkpoint_id.as_str())
        .or(ctx.snap.active_checkpoint_id.as_deref());
    let ckpt_msgs = crate::context_op::render_append_only_checkpoint_messages(
        &ctx.snap.checkpoints,
        active_id_for_chain,
        history_boundary,
        ctx.journal_entries,
        &history_policy,
    );
    let checkpoint_chain_start =
        layers.count(Layer::System) + layers.count(Layer::Persona) + layers.count(Layer::Memory);
    let checkpoint_chain_len = ckpt_msgs.len();
    layers.extend_messages(Layer::Checkpoints, ckpt_msgs);

    let own_terminal_handoff = logic::not(has_handoff)
        .then(|| {
            lineage
                .active_spine
                .last()
                .copied()
                .filter(|ck| cmp::ne(ck.outcome.as_str(), "continued"))
                .map(|ck| {
                    crate::context_op::render_recent_session_delivery_handoff(
                        &ctx.snap.task_id,
                        ck,
                        ctx.journal_entries,
                    )
                })
        })
        .flatten();
    let effective_recent_handoff = own_terminal_handoff.or_else(|| {
        logic::and(logic::not(has_handoff), cmp::eq(checkpoint_chain_len, 0))
            .then(|| ctx.recent_session_handoff.clone())
            .flatten()
    });
    let directive_msg_idx: usize = prefix_rules
        .iter()
        .take_while(|r| cmp::ne(r.layer, Layer::Directive))
        .map(|r| layers.count(r.layer))
        .sum();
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
        checkpoint_chain_start,
        checkpoint_chain_len,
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
        recent_session_handoff: effective_recent_handoff,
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
    "<checkpoint-pointer",
    "<current-checkpoint-handoff",
    "<recent-session-delivery-handoff",
    "<abandoned-branches>",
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
        let extra = (1..messages.len())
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
                cmp::eq(cached.interactive_mode, ctx.snap.interactive_mode),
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
            let static_len = prefix.layout.checkpoint_chain_start;
            let same_system = cmp::eq(
                cached.messages.get(..static_len),
                prefix.messages.get(..static_len),
            );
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
            let (_, eval_fn) = lut::lookup_unique(WARM_PREFIX_LOCK_EXEC_TABLE, |(strategy, _)| {
                cmp::eq(*strategy, lock_strategy)
            })
            .map_err(str::to_string)?;
            let locked_prefix_len =
                eval_fn(prefix.messages.len(), &cached.messages, cached.inbox.as_ref());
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
            let (_, apply_fn) = lut::lookup_unique(CACHED_RESUME_RECONCILE_TABLE, |(mode, _)| {
                cmp::eq(*mode, resume_mode)
            })
            .map_err(str::to_string)?;
            let (next_scan_start, mut next_live, next_resumed, remaining_inbox) =
                apply_fn(&mut prefix, cached, locked_prefix_len, seen);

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
        recent_session_handoff: prefix.recent_session_handoff,
    })
}

pub const CHIP_CHAIN_S5_TURN_CONTEXT_PREFIX_AND_RESUME_PLAN: ChipChainSpec<3> = ChipChainSpec::new(
    "S5TurnContextPrefixAndResumePlan",
    "prefix_req",
    "admitted_prefix_plan",
    [
        ChipStepSpec::new("ResolveTurnDirectiveFromJournal", "prefix_req", "resolved_directive", Effect::Pure),
        ChipStepSpec::new("ComposeFrozenPrefixAndHandoff", "resolved_directive", "composed_prefix", Effect::Pure),
        ChipStepSpec::new("ReconcileCachedLiveResumePrefix", "composed_prefix", "admitted_prefix_plan", Effect::Pure),
    ],
);

/// Compile-time validated pure circuit #1: resolves turn directive, frozen prefix layers,
/// and cached `LiveTurnContext` `Continue` / `Refresh` / `Rebuild` reconciliation.

pub fn s5_turn_context_prefix_and_resume_plan<'a>(
) -> impl CompositeChip<TurnContextPrefixContext<'a>, TurnContextPrefixRequest, AdmittedTurnContextPrefixPlan, > {
    Chain3::new(
        &CHIP_CHAIN_S5_TURN_CONTEXT_PREFIX_AND_RESUME_PLAN,
        resolve_turn_directive_from_journal,
        compose_frozen_prefix_and_handoff,
        reconcile_cached_live_resume_prefix,
    )
}
