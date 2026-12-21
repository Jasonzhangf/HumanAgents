use super::*;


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
        let key = match e.kind.as_str() {
            "task.created" | "task.updated" => "directive",
            "task.input" => "text",
            _ => return false,
        };
        e.data
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    });
    let is_live_input_directive = directive_source
        .filter(|e| {
            e.kind == "task.input"
                && e.data.get("text").and_then(Value::as_str) == Some(ctx.snap.directive.as_str())
        })
        .map(task_input_spec)
        .transpose()
        .map_err(|e| e.to_string())?
        .is_some_and(|spec| spec.live_delivery);

    let directive = if is_live_input_directive {
        String::new()
    } else if directive_source.is_some_and(|e| {
        let key = if e.kind == "task.input" {
            "text"
        } else {
            "directive"
        };
        e.data.get(key).and_then(Value::as_str) == Some(ctx.snap.directive.as_str())
            && legacy_mail_wake_pure(e, ctx.snap.directive.trim(), recipient, ctx.mail_history)
    }) {
        ctx.policy.legacy_wake_notice.to_owned()
    } else {
        ctx.snap.directive.clone()
    };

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
    if through_seq == 0 || patches.is_empty() {
        return base_directive.to_owned();
    }
    let mut selected: Vec<&ha_types::GoalPatchEntry> = patches
        .iter()
        .filter(|p| p.patch_seq <= through_seq)
        .collect();
    if selected.is_empty() {
        return base_directive.to_owned();
    }
    selected.sort_by_key(|p| p.patch_seq);
    let mut block = format!(
        "<folded-goal-patches through-seq=\"{through_seq}\">\n以下补充/变更已合入本任务目标（与原目标冲突处以编号更大的补充为准）："
    );
    for p in selected {
        block.push_str(&format!("\n- [Patch #{} @ {}] {}", p.patch_seq, p.ts, p.text));
    }
    block.push_str("\n</folded-goal-patches>");
    if base_directive.trim().is_empty() {
        block
    } else {
        format!("{base_directive}\n\n{block}")
    }
}

fn compose_frozen_prefix_and_handoff(
    ctx: &TurnContextPrefixContext<'_>,
    resolved: ResolvedTurnDirectivePort,
) -> Result<ComposedPrefixAndHandoffPort, String> {
    let (prefix_rules, _) = turn_sections();
    let mut layers = Layers::default();
    layers.put(Layer::System, ctx.static_system_prompt.clone(), vec![]);
    if ctx.snap.subagent_role.is_none() {
        if let Some(ref memory) = ctx.memory_prompt {
            if let Some(message) = build_memory_reference_message(memory) {
                layers.put(Layer::Memory, message, vec![]);
            }
        }
        if let Some(ref persona) = ctx.persona_prompt {
            layers.put(Layer::Persona, persona.clone(), vec![]);
        }
    }
    let candidate_folded_seq = if !resolved.has_candidate_tail {
        ctx.cached_live
            .as_ref()
            .map_or(ctx.snap.active_goal_patch_seq, |c| c.folded_goal_patch_seq)
    } else {
        ctx.snap.active_goal_patch_seq
    };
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
    let (history, handoff) = if resolved.has_candidate_tail {
        let current = ctx
            .snap
            .active_checkpoint_id
            .as_deref()
            .and_then(|aid| {
                ctx.snap
                    .checkpoints
                    .iter()
                    .find(|c| c.checkpoint_id == aid)
            })
            .or(ctx.snap.checkpoint.as_ref())
            .ok_or_else(|| "prepared handoff missing checkpoint".to_string())?;
        let (history, _) =
            render_handoff_parts(&ctx.snap.checkpoints, current, ctx.journal_entries);
        (history, Some(current.clone()))
    } else {
        let (h, c) = render_history_index_only(
            &ctx.snap.checkpoints,
            ctx.snap.active_checkpoint_id.as_deref(),
            history_boundary,
            ctx.journal_entries,
        );
        (h, c.cloned())
    };
    let has_handoff = handoff.is_some();
    if let Some(message) = history {
        layers.put(Layer::Checkpoints, message, vec![]);
    }
    let directive_msg_idx = prefix_rules
        .iter()
        .take_while(|r| r.layer != Layer::Directive)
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
        if b.len() == b"<project-swarm-concurrency".len() && b[1] == b'p' {
            found_concurrency = true;
        }
        if b.len() == b"<step-clock-anchor>".len() && b[1] == b's' && b[2] == b't' {
            found_clock = true;
        }
        i += 1;
    }
    assert!(found_concurrency && found_clock);
};

fn is_dynamic_tail_wrapper(content: &str) -> bool {
    appsdk_table_engine::find_rule(DYNAMIC_TAIL_WRAPPERS, |prefix| content.starts_with(*prefix))
        .expect("unique table rule")
        .is_some()
}

pub(super) fn detect_locked_base_prefix_len(
    messages: &[ModelMessage],
    inbox: Option<&InboxNotices>,
) -> Option<usize> {
    if messages.first().map(|m| m.role) != Some(MessageRole::System) {
        return None;
    }
    let (prefix_rules, _) = turn_sections();
    let max_prefix_len = messages.len().min(prefix_rules.len());
    let mut len = 1usize;
    while len < max_prefix_len {
        let msg = &messages[len];
        if msg.role != MessageRole::User {
            break;
        }
        if let Some(inbox) = inbox {
            if inbox.leading.contains(&len)
                || inbox.rebuilt_positions.contains(&len)
                || inbox.directed_positions.contains(&len)
            {
                break;
            }
        }
        if is_dynamic_tail_wrapper(&msg.content) {
            break;
        }
        len += 1;
    }
    Some(len)
}

fn reconcile_cached_live_resume_prefix(
    ctx: &TurnContextPrefixContext<'_>,
    mut prefix: ComposedPrefixAndHandoffPort,
) -> Result<AdmittedTurnContextPrefixPlan, String> {
    let mut journal_scan_start = 0;
    let mut live = Vec::new();
    let mut resumed_live = false;

    if !prefix.has_candidate_tail {
        if let Some(mut cached) = ctx.cached_live.clone() {
            let owner = crate::fsm::effective_runtime_slot(ctx.snap);
            let shared_main = crate::fsm::lookup_role_policy_for_key(
                owner,
                ctx.snap.subagent_role,
                ctx.snap.is_design_member(),
            )
            .is_control_plane_slot
                && ctx.snap.parent_task_id.is_none();
            let seen = cached.seen_journal_len;
            let journal_len_at_start = ctx.journal_entries.len();
            let valid = cached.holder == ctx.holder
                && cached.role == ctx.role
                && cached.workspace_cwd == ctx.snap.workspace_cwd
                && !cached.messages.is_empty()
                && seen <= journal_len_at_start
                && !(prefix.layout.has_handoff
                    && ctx.journal_entries[seen..]
                        .iter()
                        .any(|e| e.kind == "checkpoint"));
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
            let has_inbox = cached.inbox.is_some();
            let same_system = cached.messages.first() == prefix.messages.first();
            let lock_strategy = appsdk_table_engine::find_rule(WARM_PREFIX_LOCK_POLICY_TABLE, |r| {
                r.exact_prefix_match == exact_prefix_match
                    && r.shared_main.is_none_or(|v| v == shared_main)
                    && r.has_inbox.is_none_or(|v| v == has_inbox)
                    && r.same_system.is_none_or(|v| v == same_system)
            })
            .map_err(|code| code.to_string())?
            .ok_or_else(|| "missing warm prefix lock policy rule".to_string())?
            .strategy;
            let locked_prefix_len = match lock_strategy {
                WarmPrefixLockStrategy::ExactPrefix => Some(prefix.messages.len()),
                WarmPrefixLockStrategy::DetectLockedBase => {
                    detect_locked_base_prefix_len(&cached.messages, cached.inbox.as_ref())
                }
                WarmPrefixLockStrategy::NoMatch => None,
            };
            let prefix_matches = locked_prefix_len.is_some();

            match resume_for_session(
                valid,
                shared_main,
                ctx.snap.status,
                ctx.snap.stage,
                ctx.snap.archived,
                completed,
                prefix_matches,
            ) {
                Resume::Continue => {
                    let split_at = locked_prefix_len.expect("Continue requires locked_prefix_len");
                    journal_scan_start = seen;
                    resumed_live = true;
                    prefix.layout.seen_goal_patch_seq = cached.seen_goal_patch_seq;
                    prefix.layout.folded_goal_patch_seq = cached.folded_goal_patch_seq;
                    live = cached.messages.split_off(split_at);
                    prefix.messages = cached.messages;
                    prefix.layout.frozen_len = split_at;
                }
                Resume::Refresh => {
                    let first_assistant = cached
                        .messages
                        .iter()
                        .position(|m| m.role == MessageRole::Assistant)
                        .unwrap_or(cached.messages.len());
                    if let Some(inbox) = &mut cached.inbox {
                        let mut directed = Vec::new();
                        inbox.leading.retain_mut(|position| {
                            let Some(notice) = cached.messages[..first_assistant].get(*position)
                            else {
                                return false;
                            };
                            if notice.role != MessageRole::User {
                                return false;
                            }
                            let next = prefix.messages.len() + live.len();
                            if inbox.directed_positions.contains(position) {
                                directed.push(next);
                            }
                            *position = next;
                            live.push(notice.clone());
                            true
                        });
                        for (index, message) in
                            cached.messages.into_iter().enumerate().skip(first_assistant)
                        {
                            if inbox.rebuilt_positions.contains(&index) {
                                continue;
                            }
                            if inbox.directed_positions.contains(&index) {
                                directed.push(prefix.messages.len() + live.len());
                            }
                            live.push(message);
                        }
                        inbox.directed_positions = directed;
                        inbox.rebuilt_positions.clear();
                    } else {
                        live.extend(cached.messages.into_iter().skip(first_assistant));
                    }
                }
                Resume::Rebuild => {}
            }
            if let Some(inbox) = cached.inbox {
                if !live.is_empty() {
                    prefix.layout.inbox.merge_live(inbox);
                }
            } else {
                live.retain(|msg| !legacy_inbox_notice_pure(msg));
            }
            sanitize_tool_call_pairing(&mut live);
        }
    }

    if !resumed_live && prefix.layout.folded_goal_patch_seq < ctx.snap.active_goal_patch_seq {
        if let Some(dir_msg) = prefix.messages.get_mut(prefix.directive_msg_idx) {
            dir_msg.content = format_folded_directive_with_goal_patches(
                &prefix.raw_base_directive,
                &ctx.snap.goal_patches,
                ctx.snap.active_goal_patch_seq,
            );
        }
        prefix.layout.folded_goal_patch_seq = ctx.snap.active_goal_patch_seq;
        prefix.layout.seen_goal_patch_seq = ctx.snap.active_goal_patch_seq;
    }

    let handoff_tail_load = prefix.handoff.map(|ckpt| {
        let restore_tail = !live.iter().any(|m| m.role == MessageRole::Assistant);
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
