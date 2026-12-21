use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwarmConcurrencyNoticeKind {
    SerialSingleLead,
    ParallelSingleLead,
    ParallelBerserk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProjectSwarmConcurrencyNoticeRule {
    allow_multi_worker_fanout: bool,
    berserk_mode: bool,
    kind: SwarmConcurrencyNoticeKind,
}

// @table:decisions object=ProjectSwarmConcurrencyNotice module=s5_turn_context_plan
const PROJECT_SWARM_CONCURRENCY_NOTICE_TABLE: &[ProjectSwarmConcurrencyNoticeRule] = &[
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: false,
        berserk_mode: false,
        kind: SwarmConcurrencyNoticeKind::SerialSingleLead,
    },
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: false,
        berserk_mode: true,
        kind: SwarmConcurrencyNoticeKind::SerialSingleLead,
    },
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: true,
        berserk_mode: false,
        kind: SwarmConcurrencyNoticeKind::ParallelSingleLead,
    },
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: true,
        berserk_mode: true,
        kind: SwarmConcurrencyNoticeKind::ParallelBerserk,
    },
];


// ---------------------------------------------------------------------------
// 5. Chip #2: S5TurnContextTailProjectionPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5TurnContextTailProjectionPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnContextTailRequest {
    pub include_manager_diagnosis: bool,
}

pub struct TurnContextTailContext<'a> {
    pub policy: &'a TurnContextPolicyTable,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub journal_entries: &'a [JournalEntry],
    pub mail_history: &'a [JournalEntry],
    pub active_failed_provider_children: &'a HashSet<String>,
    pub manager_diagnosis: Option<&'a ManagerScopeDiagnosis>,
    pub project_swarm_policy: Option<ProjectSwarmConcurrencyPolicy>,
    pub prefix_plan: AdmittedTurnContextPrefixPlan,
    pub saved_tail: Option<TurnCheckpointTail>,
}

#[derive(Debug, Clone)]
pub struct HandoffTailAppliedPort {
    pub include_manager_diagnosis: bool,
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub journal_scan_start: usize,
    pub resumed_live: bool,
}

#[derive(Debug, Clone)]
pub struct FoldedJournalTailInputsPort {
    pub include_manager_diagnosis: bool,
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub resumed_live: bool,
    pub followup_inputs: Vec<(String, Vec<ha_types::ImageAttachment>)>,
    pub internal_inputs: Vec<(String, Vec<ha_types::ImageAttachment>)>,
    pub active_provider_notices: Vec<String>,
    pub executor_notices: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AdmittedTurnContextAssembly {
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
}

fn apply_saved_handoff_tail_to_live(
    ctx: &TurnContextTailContext<'_>,
    req: TurnContextTailRequest,
) -> Result<HandoffTailAppliedPort, String> {
    let messages = ctx.prefix_plan.messages.clone();
    let mut layout = ctx.prefix_plan.layout.clone();
    let mut live = ctx.prefix_plan.live.clone();
    let mut journal_scan_start = ctx.prefix_plan.journal_scan_start;

    if let Some(saved) = ctx.saved_tail.clone() {
        layout.retained_steps = saved.retained_steps;
        if saved.prompt_pending {
            let content =
                build_compaction_resume_instruction(&saved.checkpoint_id, saved.retained_steps);
            layout.resume_prompt = Some((
                saved.checkpoint_id,
                ModelMessage {
                    role: MessageRole::User,
                    content,
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ));
        }
        for message in saved.tail {
            if message.role == MessageRole::User {
                layout.inbox.directed_positions.push(messages.len() + live.len());
            }
            live.push(message);
        }
    }

    // Pre-upgrade live suffix migration: rebuild mixed Board/human `<latest-user-decisions>` wrapper.
    if layout.inbox.task_input_seq == 0
        && live.iter().any(|m| {
            m.role == MessageRole::User
                && m.content.starts_with("<latest-user-decisions count=\"")
                && ctx.journal_entries.iter().any(|e| {
                    e.kind == "task.input"
                        && task_input_spec(e).is_ok_and(|s| !s.is_human_origin)
                        && m.content.contains(&format!(" @ {}]\n", e.ts))
                })
        })
    {
        live.retain(|m| {
            !(m.role == MessageRole::User
                && m.content.starts_with("<latest-user-decisions count=\"")
                && m.content.ends_with("\n</latest-user-decisions>"))
        });
        journal_scan_start = 0;
    }

    Ok(HandoffTailAppliedPort {
        include_manager_diagnosis: req.include_manager_diagnosis,
        messages,
        layout,
        live,
        journal_scan_start,
        resumed_live: ctx.prefix_plan.resumed_live,
    })
}

fn fold_journal_followup_and_runtime_notices(
    ctx: &TurnContextTailContext<'_>,
    mut state: HandoffTailAppliedPort,
) -> Result<FoldedJournalTailInputsPort, String> {
    let recipient = ctx.snap.agent_key.as_deref().unwrap_or(ctx.holder);
    let last_checkpoint_seq = ctx
        .journal_entries
        .iter()
        .rev()
        .find(|e| e.kind == "checkpoint")
        .map(|e| e.seq)
        .unwrap_or(0);
    let mut followup_inputs = Vec::new();
    let mut internal_inputs = Vec::new();
    let mut active_provider_notices = Vec::new();

    for (position, entry) in ctx.journal_entries.iter().enumerate() {
        match input_source(&entry.kind) {
            None => continue,
            Some(source)
                if position < state.journal_scan_start && source != InputSource::Input =>
            {
                continue;
            }
            Some(InputSource::Input) => {
                let spec = task_input_spec(entry).map_err(|e| e.to_string())?;
                if spec.live_delivery {
                    continue;
                }
                if !spec.is_human_origin && entry.seq <= state.layout.inbox.notice_seq {
                    continue;
                }
                let text = if spec.is_human_origin {
                    extract_clean_human_input_text(entry)
                } else {
                    entry
                        .data
                        .get("text")
                        .or_else(|| entry.data.get("directive"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                };
                // A human input is always the newest user instruction, whether or not a
                // checkpoint already absorbed it into the handoff timeline; folding only
                // decides whether it is also re-appended to the live tail.
                if spec.is_human_origin && !text.is_empty() {
                    state.layout.latest_instruction = text.to_string();
                }
                if spec.is_human_origin
                    && matches!(
                        evaluate_human_input_timeline_placement(entry.seq <= last_checkpoint_seq)?,
                        HumanInputPlacement::FoldIntoCheckpointTimeline
                    )
                {
                    continue;
                }
                let text = if !spec.is_human_origin
                    && legacy_mail_wake_pure(entry, text, recipient, ctx.mail_history)
                {
                    ctx.policy.legacy_wake_notice
                } else {
                    text
                };
                if position < state.journal_scan_start {
                    continue;
                }
                let images = entry
                    .data
                    .get("images")
                    .and_then(|v| {
                        serde_json::from_value::<Vec<ha_types::ImageAttachment>>(v.clone()).ok()
                    })
                    .unwrap_or_default();
                let is_amend_source =
                    entry.data.get("source").and_then(Value::as_str) == Some("amend");
                if !text.is_empty() || !images.is_empty() {
                    if spec.is_human_origin {
                        if is_amend_source && ctx.snap.active_goal_patch_seq > 0 {
                            if !images.is_empty() {
                                followup_inputs.push((
                                    format!("[{} @ {}]\n（附带图片见本条）", spec.model_tag_zh, entry.ts),
                                    images,
                                ));
                            }
                        } else {
                            followup_inputs.push((
                                format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                                images,
                            ));
                        }
                    } else {
                        internal_inputs.push((
                            format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                            images,
                        ));
                        state.layout.inbox.notice_seq =
                            state.layout.inbox.notice_seq.max(entry.seq);
                        state.layout.inbox.pending = true;
                    }
                }
            }
            Some(InputSource::Wake) => {
                if entry.seq <= state.layout.inbox.notice_seq {
                    continue;
                }
                if let Some(txt) = entry
                    .data
                    .get("nudge")
                    .or_else(|| entry.data.get("directive"))
                    .and_then(Value::as_str)
                {
                    let t = txt.trim();
                    if !t.is_empty() {
                        internal_inputs
                            .push((format!("[框架自愈唤醒 @ {}]\n{}", entry.ts, t), vec![]));
                        state.layout.inbox.notice_seq =
                            state.layout.inbox.notice_seq.max(entry.seq);
                        state.layout.inbox.pending = true;
                    }
                }
            }
            Some(InputSource::Provider) => {
                let child_tid = entry
                    .data
                    .get("childTaskId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !child_tid.is_empty() && ctx.active_failed_provider_children.contains(child_tid)
                {
                    if let Some(txt) = entry.data.get("text").and_then(Value::as_str) {
                        active_provider_notices.push(txt.trim().to_string());
                    }
                }
            }
        }
    }

    let executor_notices: Vec<String> = ctx
        .snap
        .executor_notice
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != ctx.snap.directive.trim())
        .map(|t| vec![format!("[运行时阻断通知]\n{t}")])
        .unwrap_or_default();

    Ok(FoldedJournalTailInputsPort {
        include_manager_diagnosis: state.include_manager_diagnosis,
        messages: state.messages,
        layout: state.layout,
        live: state.live,
        resumed_live: state.resumed_live,
        followup_inputs,
        internal_inputs,
        active_provider_notices,
        executor_notices,
    })
}

fn compose_tail_layers_and_diagnosis(
    ctx: &TurnContextTailContext<'_>,
    mut folded: FoldedJournalTailInputsPort,
) -> Result<AdmittedTurnContextAssembly, String> {
    let (_, tail_rules) = turn_sections();
    let mut layers = Layers::default();

    let pointer_block = if folded.layout.has_handoff {
        let active_ckpt = ctx
            .snap
            .active_checkpoint_id
            .as_deref()
            .and_then(|aid| {
                ctx.snap
                    .checkpoints
                    .iter()
                    .find(|c| c.checkpoint_id == aid)
            })
            .or_else(|| {
                crate::context_op::layers::active_handoff(ctx.journal_entries)
                    .and_then(|id| ctx.snap.checkpoints.iter().rev().find(|c| c.checkpoint_id == id))
            })
            .or(ctx.snap.checkpoint.as_ref());
        active_ckpt.map(|current| {
            let (_, pointer) =
                render_handoff_parts(&ctx.snap.checkpoints, current, ctx.journal_entries);
            pointer
        })
    } else {
        render_abandoned_branches_for_active(
            &ctx.snap.checkpoints,
            ctx.snap.active_checkpoint_id.as_deref(),
        )
    };
    if let Some(pointer) = pointer_block {
        layers.put(Layer::CheckpointPointer, pointer, vec![]);
    }

    let goal_patch_mode = evaluate_goal_patch_projection_mode(
        !ctx.snap.goal_patches.is_empty(),
        folded.resumed_live,
        ctx.snap.active_goal_patch_seq > folded.layout.seen_goal_patch_seq,
    )?;
    if goal_patch_mode == GoalPatchProjectionMode::WarmTailPatchPointer {
        let mut unseen: Vec<&ha_types::GoalPatchEntry> = ctx
            .snap
            .goal_patches
            .iter()
            .filter(|p| p.patch_seq > folded.layout.seen_goal_patch_seq)
            .collect();
        unseen.sort_by_key(|p| p.patch_seq);
        if !unseen.is_empty() {
            let mut ptr = format!(
                "<goal-patch-pointer task-id=\"{}\" base-folded-seq=\"{}\" active-patch-seq=\"{}\" patch-count=\"{}\" cache-mode=\"warm_tail_patch\">\n当前任务目标已收到补充/变更（同一任务，热缓存前缀保持冻结，以下补丁指针指向最新生效目标，与原目标冲突处以最新补丁为准）：",
                ctx.snap.task_id,
                folded.layout.folded_goal_patch_seq,
                ctx.snap.active_goal_patch_seq,
                unseen.len()
            );
            for p in unseen {
                ptr.push_str(&format!("\n- [Patch #{} @ {}] {}", p.patch_seq, p.ts, p.text));
            }
            ptr.push_str("\n</goal-patch-pointer>");
            layers.put(Layer::GoalPatchPointer, ptr, vec![]);
        }
        folded.layout.seen_goal_patch_seq = ctx.snap.active_goal_patch_seq;
    }

    if let Some(reason) = ctx
        .snap
        .manager_rejection_reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        let submitted_result = ctx
            .snap
            .checkpoint
            .as_ref()
            .map(|checkpoint| {
                format!(
                    "提交事件：{}\n结果标题：{}\n结果摘要：{}\n结果详情：{}",
                    checkpoint.checkpoint_id,
                    checkpoint.title,
                    checkpoint.summary,
                    checkpoint.detail
                )
            })
            .unwrap_or_default();
        let rejection_msg = ModelMessage {
            role: MessageRole::User,
            content: format!(
                "<manager-delivery-rejection delivery-version=\"{}\">\nManager 驳回了你最近提交的结果。以下是原始提交内容和 Manager 提供的修订要求。请基于该提交继续修订；不得猜测或补写未提供的要求。\n\n<submitted-result>\n{}\n</submitted-result>\n\n<manager-reason>\n{}\n</manager-reason>\n</manager-delivery-rejection>",
                ctx.snap.delivery_version, submitted_result, reason
            ),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        if !folded.live.iter().any(|m| *m == rejection_msg) {
            folded.live.push(rejection_msg);
        }
    }

    for (layer, inputs) in [
        (Layer::Followup, folded.followup_inputs),
        (Layer::Internal, folded.internal_inputs),
    ] {
        if inputs.is_empty() {
            continue;
        }
        let start = inputs.len().saturating_sub(ctx.policy.recent_inputs_cap);
        let mut images = Vec::new();
        let mut recent = Vec::new();
        for (text, attachments) in inputs.into_iter().skip(start) {
            recent.push(text);
            images.extend(attachments);
        }
        let content = if layer == Layer::Followup {
            format!(
                "<latest-user-decisions count=\"{}\">\n以下为按时间排列的最新回复与补充指令，用户的最新决定优先。\n\n{}\n</latest-user-decisions>",
                recent.len(),
                recent.join("\n\n")
            )
        } else {
            format!("<runtime-inputs>\n{}\n</runtime-inputs>", recent.join("\n\n"))
        };
        layers.put(layer, content, images);
    }

    if !folded.executor_notices.is_empty() {
        layers.put(
            Layer::Executor,
            format!(
                "<runtime-executor-notice count=\"{}\">\n运行时阻断通知，禁止重试被拒的命令，其余工作继续推进，收口时登记待处理项。\n{}\n</runtime-executor-notice>",
                folded.executor_notices.len(),
                folded.executor_notices.join("\n\n")
            ),
            vec![],
        );
    }

    if !folded.active_provider_notices.is_empty() {
        layers.put(
            Layer::Provider,
            format!(
                "<runtime-provider-notice count=\"{}\">\n尚未收口的子任务 Provider 故障通知，不属于用户输入。\n{}\n</runtime-provider-notice>",
                folded.active_provider_notices.len(),
                folded.active_provider_notices.join("\n\n")
            ),
            vec![],
        );
    }

    if let Some(policy) = ctx.project_swarm_policy {
        let rule = appsdk_table_engine::find_rule(PROJECT_SWARM_CONCURRENCY_NOTICE_TABLE, |r| {
            r.allow_multi_worker_fanout == policy.allow_multi_worker_fanout
                && r.berserk_mode == policy.berserk_mode
        })
        .expect("PROJECT_SWARM_CONCURRENCY_NOTICE_TABLE rules must be disjoint")
        .expect("PROJECT_SWARM_CONCURRENCY_NOTICE_TABLE must cover all combinations");
        let concurrency_notice = match rule.kind {
            SwarmConcurrencyNoticeKind::SerialSingleLead => format!(
                "<project-swarm-concurrency mode=\"serial\" maxConcurrency=\"{}\" maxParallelFanout=\"1\" berserkMode=\"false\">\n当前项目已启用低并发/串行策略（总并发 {}，仅显式 Agent + 隐式 Agent 串行推进）。单条用户需求请整体交给 1 个隐式 Lead 统一推进与收口；严禁并行扇出多个 Worker 或批量 shards（多步工作请在当前 Worker 完成后再逐个派发下一步）。\n</project-swarm-concurrency>",
                policy.max_concurrency,
                policy.max_concurrency
            ),
            SwarmConcurrencyNoticeKind::ParallelSingleLead => format!(
                "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"{}\" maxParallelFanout=\"{}\" berserkMode=\"false\">\n当前项目 Swarm 并发策略：总并发 {}，同时并行活跃 Worker 上限为 {} 路，狂暴模式已关闭（默认）。显式 Agent 请将单条用户需求整体交给 1 个隐式 Lead 统一拆解、调度 Worker 并收口交付，不要把同一个用户需求散出多个并行 Lead（同项目内互相独立的多个用户需求仍可各自拥有 1 个 Lead）。\n</project-swarm-concurrency>",
                policy.max_concurrency,
                policy.max_parallel_fanout,
                policy.max_concurrency,
                policy.max_parallel_fanout
            ),
            SwarmConcurrencyNoticeKind::ParallelBerserk => format!(
                "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"{}\" maxParallelFanout=\"{}\" berserkMode=\"true\">\n当前项目已开启狂暴模式（总并发 {}，同时并行活跃 Worker 上限为 {} 路）。允许显式 Agent 将大型用户需求直接拆分成多个并行 Lead，并由各 Lead 在总并发预算内并行扇出 Worker，追求极致吞吐爆发。\n</project-swarm-concurrency>",
                policy.max_concurrency,
                policy.max_parallel_fanout,
                policy.max_concurrency,
                policy.max_parallel_fanout
            ),
        };
        let last_emitted = folded
            .messages
            .iter()
            .rev()
            .find(|m| m.content.starts_with("<project-swarm-concurrency "));
        if !folded.resumed_live || last_emitted.is_none_or(|m| m.content != concurrency_notice) {
            layers.put(Layer::SwarmConcurrency, concurrency_notice, vec![]);
        }
    }

    if !folded.resumed_live && folded.include_manager_diagnosis {
        if let Some(diag) = ctx.manager_diagnosis {
            if !diag.anomalies.is_empty()
                || (ctx.snap.turn_count > 1 && !diag.prioritized_runnable.is_empty())
            {
                let anom_lines: Vec<String> = diag
                    .anomalies
                    .iter()
                    .take(ctx.policy.diagnosis_anomaly_cap)
                    .map(|a| {
                        format!(
                            "- [{}] {} ({:?}): {} -> {}",
                            a.kind, a.task_id, a.status, a.reason, a.recommended_action
                        )
                    })
                    .collect();
                let run_lines: Vec<String> = diag
                    .prioritized_runnable
                    .iter()
                    .take(ctx.policy.diagnosis_runnable_cap)
                    .enumerate()
                    .map(|(i, r)| {
                        format!(
                            "{}. {} ({:?}, bottleneck={}): {}",
                            i + 1,
                            r.task_id,
                            r.status,
                            r.bottleneck_score,
                            r.title
                        )
                    })
                    .collect();
                layers.put(
                    Layer::Diagnosis,
                    format!(
                        "<manager-scope-diagnosis anomalies=\"{}\" runnable=\"{}\">\n\
                        启动/恢复推理四步自检快照（请先定位状态、修复异常、再按优先级并发推进）：\n\
                        [状态统计] total={} running={} queued={} ready_for_review={} waiting={} blocked={} stopped={} failed={}\n\
                        [异常任务]\n{}\n\
                        [待执行任务排序]\n{}\n\
                        [建议并发批次] {}\n\
                        </manager-scope-diagnosis>",
                        diag.anomalies.len(),
                        diag.prioritized_runnable.len(),
                        diag.state_counts.total,
                        diag.state_counts.running,
                        diag.state_counts.queued,
                        diag.state_counts.ready_for_review,
                        diag.state_counts.waiting,
                        diag.state_counts.blocked,
                        diag.state_counts.stopped,
                        diag.state_counts.failed,
                        if anom_lines.is_empty() {
                            "无".to_string()
                        } else {
                            anom_lines.join("\n")
                        },
                        if run_lines.is_empty() {
                            "无".to_string()
                        } else {
                            run_lines.join("\n")
                        },
                        if diag.concurrent_batch_ids.is_empty() {
                            "无".to_string()
                        } else {
                            diag.concurrent_batch_ids.join(", ")
                        },
                    ),
                    vec![],
                );
            }
        }
    }

    let projected_start = folded.messages.len() + folded.live.len();
    folded.messages.extend(layers.compose(tail_rules, folded.live));
    folded
        .layout
        .inbox
        .rebuilt_positions
        .extend(projected_start..folded.messages.len());

    Ok(AdmittedTurnContextAssembly {
        messages: folded.messages,
        layout: folded.layout,
    })
}

/// Compile-time validated pure circuit #2: applies handoff checkpoint tail, folds journal
/// follow-ups / wakes / provider escalations / manager delivery rejections / scope diagnosis,
/// and composes ordered `TURN_LAYERS` tail rules.
#[compile_chips(typed)]
pub fn s5_turn_context_tail_projection_plan<'a>(
) -> impl CompositeChip<TurnContextTailContext<'a>, TurnContextTailRequest, AdmittedTurnContextAssembly, > {
    StaticChain::bind_chips(
        "S5TurnContextTailProjectionPlan",
        "tail_req",
        "admitted_context_assembly",
        [
            Chip::new(
                "ApplySavedHandoffTailToLive",
                "tail_req",
                "handoff_applied",
                Effect::Pure,
                apply_saved_handoff_tail_to_live,
            ),
            Chip::new(
                "FoldJournalFollowupAndRuntimeNotices",
                "handoff_applied",
                "folded_tail_inputs",
                Effect::Pure,
                fold_journal_followup_and_runtime_notices,
            ),
            Chip::new(
                "ComposeTailLayersAndDiagnosis",
                "folded_tail_inputs",
                "admitted_context_assembly",
                Effect::Pure,
                compose_tail_layers_and_diagnosis,
            ),
        ],
    )
}
