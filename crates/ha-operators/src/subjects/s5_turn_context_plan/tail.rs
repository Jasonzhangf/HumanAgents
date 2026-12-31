// @chip:circuit-pure
use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{arith, cmp, logic, lut, mux};
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwarmConcurrencyNoticeKind {
    SerialSingleLead,
    ParallelSingleLead,
    ParallelBerserk,
}

#[derive(Clone, Copy)]
struct ProjectSwarmConcurrencyNoticeRule {
    allow_multi_worker_fanout: bool,
    berserk_mode: bool,
    kind: SwarmConcurrencyNoticeKind,
    render: fn(ProjectSwarmConcurrencyPolicy) -> String,
}

fn render_serial_single_lead_notice(policy: ProjectSwarmConcurrencyPolicy) -> String {
    format!(
        "<project-swarm-concurrency mode=\"serial\" maxConcurrency=\"{}\" maxParallelFanout=\"1\" berserkMode=\"false\">\n当前项目已启用低并发/串行策略（总并发 {}，仅显式 Agent + 隐式 Agent 串行推进）。单条用户需求请整体交给 1 个隐式 Lead 统一推进与收口；严禁并行扇出多个 Worker 或批量 shards（多步工作请在当前 Worker 完成后再逐个派发下一步）。\n</project-swarm-concurrency>",
        policy.max_concurrency,
        policy.max_concurrency
    )
}

fn render_parallel_single_lead_notice(policy: ProjectSwarmConcurrencyPolicy) -> String {
    format!(
        "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"{}\" maxParallelFanout=\"{}\" berserkMode=\"false\">\n当前项目 Swarm 并发策略：总并发 {}，同时并行活跃 Worker 上限为 {} 路，狂暴模式已关闭（默认）。单条用户需求仍由 1 个 Lead 统一拆解与收口（不要把同一需求散出多个并行 Lead）；在 {} 路并行预算内，鼓励 Lead 对 2 路以上独立只读调研/验证或不重叠 writeScope 的改动主动通过 swarm.spawn(role=\"worker\", shards=[...]) 一轮并行扇出以提速（同 Git worktree 只要 writeScope 不重叠即可，不碰兄弟改动，必要时协调；简单单路任务则保持 1 个 Worker）。\n</project-swarm-concurrency>",
        policy.max_concurrency,
        policy.max_parallel_fanout,
        policy.max_concurrency,
        policy.max_parallel_fanout,
        policy.max_parallel_fanout
    )
}

fn render_parallel_berserk_notice(policy: ProjectSwarmConcurrencyPolicy) -> String {
    format!(
        "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"{}\" maxParallelFanout=\"{}\" berserkMode=\"true\">\n当前项目已开启狂暴模式（总并发 {}，同时并行活跃 Worker 上限为 {} 路）。允许显式 Agent 将大型用户需求直接拆分成多个并行 Lead，并由各 Lead 在总并发预算内并行扇出 Worker，追求极致吞吐爆发。\n</project-swarm-concurrency>",
        policy.max_concurrency,
        policy.max_parallel_fanout,
        policy.max_concurrency,
        policy.max_parallel_fanout
    )
}

// @table:decisions object=ProjectSwarmConcurrencyNotice module=s5_turn_context_plan
const PROJECT_SWARM_CONCURRENCY_NOTICE_TABLE: &[ProjectSwarmConcurrencyNoticeRule] = &[
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: false,
        berserk_mode: false,
        kind: SwarmConcurrencyNoticeKind::SerialSingleLead,
        render: render_serial_single_lead_notice,
    },
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: false,
        berserk_mode: true,
        kind: SwarmConcurrencyNoticeKind::SerialSingleLead,
        render: render_serial_single_lead_notice,
    },
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: true,
        berserk_mode: false,
        kind: SwarmConcurrencyNoticeKind::ParallelSingleLead,
        render: render_parallel_single_lead_notice,
    },
    ProjectSwarmConcurrencyNoticeRule {
        allow_multi_worker_fanout: true,
        berserk_mode: true,
        kind: SwarmConcurrencyNoticeKind::ParallelBerserk,
        render: render_parallel_berserk_notice,
    },
];

const SANDBOX_MODE_WIRE_NAMES: &[(ha_types::SandboxMode, &str)] = &[
    (ha_types::SandboxMode::Turbo, "turbo"),
    (ha_types::SandboxMode::ReAuto, "re-auto"),
    (ha_types::SandboxMode::WorkspaceWrite, "workspace-write"),
    (ha_types::SandboxMode::ReadOnly, "read-only"),
    (ha_types::SandboxMode::Unrestricted, "unrestricted"),
];

fn format_write_scope_bullets(write_scope: &[String]) -> String {
    write_scope
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn sandbox_mode_wire_name(mode: ha_types::SandboxMode) -> &'static str {
    lut::lookup_unique(SANDBOX_MODE_WIRE_NAMES, |r| cmp::eq(r.0, mode))
        .map(|r| r.1)
        .unwrap_or("unknown")
}

#[derive(Clone, Copy)]
struct TaskExecutionScopeNoticeRule {
    is_turbo: bool,
    has_write_scope: bool,
    render: fn(ha_types::SandboxMode, &[String]) -> Option<String>,
}

fn render_turbo_unrestricted_scope_notice(
    _mode: ha_types::SandboxMode,
    _write_scope: &[String],
) -> Option<String> {
    Some(
        "<task-execution-scope sandboxMode=\"turbo\" writeScope=\"unrestricted\">\n当前运行在 Turbo 模式：无需任何路径或写权限审批，严禁因写域、路径或权限确认调用 ask.agent。\n</task-execution-scope>"
            .to_string(),
    )
}

fn render_turbo_coordinated_scope_notice(
    _mode: ha_types::SandboxMode,
    write_scope: &[String],
) -> Option<String> {
    Some(format!(
        "<task-execution-scope sandboxMode=\"turbo\">\n当前运行在 Turbo 模式：无需任何路径或写权限审批，严禁因权限确认调用 ask.agent。\n以下持久化 writeScope 为建议分工路径（仅告知不硬拦截，请自觉避免改动兄弟 Worker 负责的文件）：\n{}\n</task-execution-scope>",
        format_write_scope_bullets(write_scope)
    ))
}

fn render_non_turbo_write_scope_notice(
    mode: ha_types::SandboxMode,
    write_scope: &[String],
) -> Option<String> {
    Some(format!(
        "<task-execution-scope sandboxMode=\"{}\">\n以下持久化 writeScope 为建议分工路径（仅告知不硬拦截，请自觉避免改动兄弟 Worker 负责的文件）：\n{}\n</task-execution-scope>",
        sandbox_mode_wire_name(mode),
        format_write_scope_bullets(write_scope)
    ))
}

fn render_no_execution_scope_notice(
    _mode: ha_types::SandboxMode,
    _write_scope: &[String],
) -> Option<String> {
    None
}

// @table:decisions object=TaskExecutionScopeNotice module=s5_turn_context_plan
const TASK_EXECUTION_SCOPE_NOTICE_TABLE: &[TaskExecutionScopeNoticeRule] = &[
    TaskExecutionScopeNoticeRule {
        is_turbo: true,
        has_write_scope: false,
        render: render_turbo_unrestricted_scope_notice,
    },
    TaskExecutionScopeNoticeRule {
        is_turbo: true,
        has_write_scope: true,
        render: render_turbo_coordinated_scope_notice,
    },
    TaskExecutionScopeNoticeRule {
        is_turbo: false,
        has_write_scope: true,
        render: render_non_turbo_write_scope_notice,
    },
    TaskExecutionScopeNoticeRule {
        is_turbo: false,
        has_write_scope: false,
        render: render_no_execution_scope_notice,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskInputTailDisposition {
    Skip,
    EmitHumanImagePlaceholder,
    EmitHumanTextAndImages,
    EmitInternalRuntimeInput,
}

type TaskInputApplyFn = fn(
    &JournalEntry,
    &TaskInputSourceSpec,
    &str,
    Vec<ha_types::ImageAttachment>,
    &mut HandoffTailAppliedPort,
    &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
);

fn apply_skip_task_input(
    _entry: &JournalEntry,
    _spec: &TaskInputSourceSpec,
    _text: &str,
    _images: Vec<ha_types::ImageAttachment>,
    _state: &mut HandoffTailAppliedPort,
    _followups: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    _internals: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
) {
}

fn apply_human_image_placeholder_input(
    entry: &JournalEntry,
    spec: &TaskInputSourceSpec,
    _text: &str,
    images: Vec<ha_types::ImageAttachment>,
    _state: &mut HandoffTailAppliedPort,
    followups: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    _internals: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
) {
    followups.push((
        format!("[{} @ {}]\n（附带图片见本条）", spec.model_tag_zh, entry.ts),
        images,
    ));
}

fn apply_human_text_and_images_input(
    entry: &JournalEntry,
    spec: &TaskInputSourceSpec,
    text: &str,
    images: Vec<ha_types::ImageAttachment>,
    _state: &mut HandoffTailAppliedPort,
    followups: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    _internals: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
) {
    followups.push((
        format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
        images,
    ));
}

fn apply_internal_runtime_input(
    entry: &JournalEntry,
    spec: &TaskInputSourceSpec,
    text: &str,
    images: Vec<ha_types::ImageAttachment>,
    state: &mut HandoffTailAppliedPort,
    _followups: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    internals: &mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
) {
    internals.push((
        format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
        images,
    ));
    state.layout.inbox.notice_seq = arith::max_u64(state.layout.inbox.notice_seq, entry.seq);
    state.layout.inbox.pending = true;
}

#[derive(Clone, Copy)]
struct TaskInputTailDispositionRule {
    has_payload: bool,
    is_human_origin: Option<bool>,
    is_amend_with_active_patch: Option<bool>,
    has_images: Option<bool>,
    disposition: TaskInputTailDisposition,
    apply: TaskInputApplyFn,
}

// @table:decisions object=TaskInputTailDisposition module=s5_turn_context_plan
const TASK_INPUT_TAIL_DISPOSITION_TABLE: &[TaskInputTailDispositionRule] = &[
    TaskInputTailDispositionRule {
        has_payload: false,
        is_human_origin: None,
        is_amend_with_active_patch: None,
        has_images: None,
        disposition: TaskInputTailDisposition::Skip,
        apply: apply_skip_task_input,
    },
    TaskInputTailDispositionRule {
        has_payload: true,
        is_human_origin: Some(true),
        is_amend_with_active_patch: Some(true),
        has_images: Some(true),
        disposition: TaskInputTailDisposition::EmitHumanImagePlaceholder,
        apply: apply_human_image_placeholder_input,
    },
    TaskInputTailDispositionRule {
        has_payload: true,
        is_human_origin: Some(true),
        is_amend_with_active_patch: Some(true),
        has_images: Some(false),
        disposition: TaskInputTailDisposition::Skip,
        apply: apply_skip_task_input,
    },
    TaskInputTailDispositionRule {
        has_payload: true,
        is_human_origin: Some(true),
        is_amend_with_active_patch: Some(false),
        has_images: None,
        disposition: TaskInputTailDisposition::EmitHumanTextAndImages,
        apply: apply_human_text_and_images_input,
    },
    TaskInputTailDispositionRule {
        has_payload: true,
        is_human_origin: Some(false),
        is_amend_with_active_patch: None,
        has_images: None,
        disposition: TaskInputTailDisposition::EmitInternalRuntimeInput,
        apply: apply_internal_runtime_input,
    },
];

struct JournalFoldStepArgs<'a, 'b> {
    ctx: &'b TurnContextTailContext<'a>,
    position: usize,
    entry: &'b JournalEntry,
    recipient: &'b str,
    last_checkpoint_seq: u64,
    state: &'b mut HandoffTailAppliedPort,
    followup_inputs: &'b mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    internal_inputs: &'b mut Vec<(String, Vec<ha_types::ImageAttachment>)>,
    active_provider_notices: &'b mut Vec<String>,
}

type JournalEntryFoldFn = for<'a, 'b> fn(JournalFoldStepArgs<'a, 'b>) -> Result<(), String>;

#[derive(Clone, Copy)]
struct JournalInputSourceFoldRule {
    source: InputSource,
    allow_before_scan_start: bool,
    fold_fn: JournalEntryFoldFn,
}

// @table:decisions object=TurnContextJournalInputFold module=s5_turn_context_plan
const JOURNAL_INPUT_SOURCE_FOLD_TABLE: &[JournalInputSourceFoldRule] = &[
    JournalInputSourceFoldRule {
        source: InputSource::Input,
        allow_before_scan_start: true,
        fold_fn: fold_task_input_journal_entry,
    },
    JournalInputSourceFoldRule {
        source: InputSource::Wake,
        allow_before_scan_start: false,
        fold_fn: fold_wake_journal_entry,
    },
    JournalInputSourceFoldRule {
        source: InputSource::Provider,
        allow_before_scan_start: false,
        fold_fn: fold_provider_journal_entry,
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

/// Compact member entry rendered in `<swarm-roster>` so every member knows who works where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmRosterMemberInfo {
    pub task_id: String,
    pub role_label: String,
    pub title: String,
    pub write_scope: Vec<String>,
    pub is_self: bool,
    pub is_leader: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmRosterContext {
    pub root_task_id: String,
    pub leader_task_id: String,
    pub members: Vec<SwarmRosterMemberInfo>,
}

pub fn format_swarm_roster_notice(roster: &SwarmRosterContext) -> String {
    let mut lines = Vec::with_capacity(roster.members.len() + 3);
    lines.push(format!(
        "<swarm-roster rootTaskId=\"{}\" leaderTaskId=\"{}\">",
        roster.root_task_id, roster.leader_task_id
    ));
    lines.push("当前 Swarm 并行成员与分工（writeScope 仅告知不硬拦截）：".to_string());
    for m in &roster.members {
        let mut tags = Vec::new();
        m.is_self.then(|| tags.push("你"));
        m.is_leader.then(|| tags.push("Leader"));
        let tag_suffix = mux::mux2_owned(
            tags.is_empty(),
            String::new(),
            format!(" ({})", tags.join(", ")),
        );
        let scope_text = mux::mux2_owned(
            m.write_scope.is_empty(),
            "read-only / unrestricted".to_string(),
            m.write_scope.join(", "),
        );
        lines.push(format!(
            "- `{}` [{}]{} | title={} | scope=[{}]",
            m.task_id, m.role_label, tag_suffix, m.title, scope_text
        ));
    }
    lines.push(
        "协作协议：进度与笔记发 tool.call(name=\"swarm.post\", arguments={\"kind\":\"note\"|\"progress\",\"text\":\"...\"})；查看全员进度/笔记调 tool.call(name=\"swarm.board\", arguments={\"includeRoster\":true})；遇到问题直接 @<taskId> 告知对方怎么做，发生冲突或需协调时 @leader（Leader 全程可见并解决冲突）。"
            .to_string(),
    );
    lines.push("</swarm-roster>".to_string());
    lines.join("\n")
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
    pub swarm_roster: Option<&'a SwarmRosterContext>,
    pub sandbox_mode: ha_types::SandboxMode,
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

    ctx.saved_tail.clone().into_iter().for_each(|saved| {
        layout.retained_steps = saved.retained_steps;
        let handoff_kind = ctx
            .prefix_plan
            .handoff_tail_load
            .as_ref()
            .filter(|(ck, _)| cmp::eq(ck.checkpoint_id.as_str(), saved.checkpoint_id.as_str()))
            .map(|(ck, _)| crate::checkpoint_op::evaluate_reopen_handoff_kind(ck.outcome.as_str()))
            .unwrap_or(crate::checkpoint_op::ReopenHandoffKind::ActiveContinuation);
        mux::mux2_lazy(
            saved.prompt_pending,
            (saved.checkpoint_id, saved.retained_steps, handoff_kind, &mut layout),
            |(checkpoint_id, retained_steps, kind, lay)| {
                let content = crate::context_op::build_compaction_resume_instruction_with_kind(
                    &checkpoint_id,
                    retained_steps,
                    kind,
                );
                lay.resume_prompt = Some((
                    checkpoint_id,
                    ModelMessage {
                        role: MessageRole::User,
                        content,
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: None,
                    },
                ));
            },
            |_| {},
        );
        for message in saved.tail {
            let is_user = cmp::eq(message.role, MessageRole::User);
            let next_pos = messages.len() + live.len();
            mux::mux2_lazy(
                is_user,
                &mut layout.inbox.directed_positions,
                |directed| directed.push(next_pos),
                |_| {},
            );
            live.push(message);
        }
    });

    // Pre-upgrade live suffix migration: rebuild mixed Board/human `<latest-user-decisions>` wrapper.
    let needs_legacy_decisions_reset = logic::and(
        cmp::eq(layout.inbox.task_input_seq, 0),
        live.iter().any(|m| {
            logic::and3(
                cmp::eq(m.role, MessageRole::User),
                m.content.starts_with("<latest-user-decisions count=\""),
                ctx.journal_entries.iter().any(|e| {
                    logic::and3(
                        cmp::eq(e.kind.as_str(), "task.input"),
                        task_input_spec(e).is_ok_and(|s| logic::not(s.is_human_origin)),
                        m.content.contains(&format!(" @ {}]\n", e.ts)),
                    )
                }),
            )
        }),
    );
    mux::mux2_lazy(
        needs_legacy_decisions_reset,
        (&mut live, &mut journal_scan_start),
        |(lv, scan_start)| {
            lv.retain(|m| {
                logic::not(logic::and3(
                    cmp::eq(m.role, MessageRole::User),
                    m.content.starts_with("<latest-user-decisions count=\""),
                    m.content.ends_with("\n</latest-user-decisions>"),
                ))
            });
            *scan_start = 0;
        },
        |_| {},
    );

    Ok(HandoffTailAppliedPort {
        include_manager_diagnosis: req.include_manager_diagnosis,
        messages,
        layout,
        live,
        journal_scan_start,
        resumed_live: ctx.prefix_plan.resumed_live,
    })
}

fn fold_task_input_journal_entry(args: JournalFoldStepArgs<'_, '_>) -> Result<(), String> {
    let JournalFoldStepArgs {
        ctx,
        position,
        entry,
        recipient,
        last_checkpoint_seq,
        state,
        followup_inputs,
        internal_inputs,
        ..
    } = args;
    let spec = task_input_spec(entry).map_err(|e| e.to_string())?;
    let skip_early = logic::or(
        spec.live_delivery,
        logic::and(
            logic::not(spec.is_human_origin),
            cmp::le(entry.seq, state.layout.inbox.notice_seq),
        ),
    );
    mux::mux2_lazy(
        skip_early,
        (state, followup_inputs, internal_inputs),
        |_| Ok(()),
        |(st, followups, internals)| {
            let raw_text: &str = mux::mux2_lazy(
                spec.is_human_origin,
                entry,
                extract_clean_human_input_text,
                |e| {
                    e.data
                        .get("text")
                        .or_else(|| e.data.get("directive"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                },
            );
            // A human input is always the newest user instruction, whether or not a
            // checkpoint already absorbed it into the handoff timeline; folding only
            // decides whether it is also re-appended to the live tail.
            mux::mux2_lazy(
                logic::and(spec.updates_active_goal_anchor, logic::not(raw_text.is_empty())),
                &mut st.layout.latest_instruction,
                |latest| *latest = raw_text.to_string(),
                |_| {},
            );
            let placement = evaluate_human_input_timeline_placement(cmp::le(
                entry.seq,
                last_checkpoint_seq,
            ))?;
            let absorbed_by_ckpt = logic::and(
                spec.is_human_origin,
                cmp::eq(placement, HumanInputPlacement::FoldIntoCheckpointTimeline),
            );
            let before_scan = cmp::lt(position, st.journal_scan_start);
            mux::mux2_lazy(
                logic::or(absorbed_by_ckpt, before_scan),
                (st, followups, internals),
                |_| Ok(()),
                |(st_inner, followups_inner, internals_inner)| {
                    let is_legacy_wake = logic::and(
                        logic::not(spec.is_human_origin),
                        legacy_mail_wake_pure(entry, raw_text, recipient, ctx.mail_history),
                    );
                    let text = mux::mux2(is_legacy_wake, ctx.policy.legacy_wake_notice, raw_text);
                    let images = entry
                        .data
                        .get("images")
                        .and_then(|v| {
                            serde_json::from_value::<Vec<ha_types::ImageAttachment>>(v.clone()).ok()
                        })
                        .unwrap_or_default();
                    let is_amend_source =
                        cmp::eq(entry.data.get("source").and_then(Value::as_str), Some("amend"));
                    let is_amend_with_active_patch = logic::and(
                        is_amend_source,
                        cmp::gt(ctx.snap.active_goal_patch_seq, 0),
                    );
                    let has_images = logic::not(images.is_empty());
                    let has_payload = logic::or(logic::not(text.is_empty()), has_images);
                    let disp_rule = lut::lookup_unique(TASK_INPUT_TAIL_DISPOSITION_TABLE, |r| {
                        logic::and4(
                            cmp::eq(r.has_payload, has_payload),
                            lut::cell_eq(r.is_human_origin, spec.is_human_origin),
                            lut::cell_eq(r.is_amend_with_active_patch, is_amend_with_active_patch),
                            lut::cell_eq(r.has_images, has_images),
                        )
                    })
                    .map_err(str::to_string)?;
                    let _disp = disp_rule.disposition;
                    (disp_rule.apply)(
                        entry,
                        spec,
                        text,
                        images,
                        st_inner,
                        followups_inner,
                        internals_inner,
                    );
                    Ok(())
                },
            )
        },
    )
}

fn fold_wake_journal_entry(args: JournalFoldStepArgs<'_, '_>) -> Result<(), String> {
    let JournalFoldStepArgs {
        entry,
        state,
        internal_inputs,
        ..
    } = args;
    let is_unseen = cmp::gt(entry.seq, state.layout.inbox.notice_seq);
    let wake_text = entry
        .data
        .get("nudge")
        .or_else(|| entry.data.get("directive"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| logic::not(t.is_empty()));
    mux::mux2_lazy(
        is_unseen,
        (wake_text, state, internal_inputs),
        |(opt_txt, st, internals)| {
            opt_txt.into_iter().for_each(|t| {
                internals.push((format!("[框架自愈唤醒 @ {}]\n{}", entry.ts, t), vec![]));
                st.layout.inbox.notice_seq =
                    arith::max_u64(st.layout.inbox.notice_seq, entry.seq);
                st.layout.inbox.pending = true;
            });
        },
        |_| {},
    );
    Ok(())
}

fn fold_provider_journal_entry(args: JournalFoldStepArgs<'_, '_>) -> Result<(), String> {
    let JournalFoldStepArgs {
        ctx,
        entry,
        active_provider_notices,
        ..
    } = args;
    let child_tid = entry
        .data
        .get("childTaskId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_active_failed = logic::and(
        logic::not(child_tid.is_empty()),
        ctx.active_failed_provider_children.contains(child_tid),
    );
    mux::mux2_lazy(
        is_active_failed,
        active_provider_notices,
        |notices| {
            entry
                .data
                .get("text")
                .and_then(Value::as_str)
                .into_iter()
                .for_each(|txt| notices.push(txt.trim().to_string()));
        },
        |_| {},
    );
    Ok(())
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
        .find(|e| cmp::eq(e.kind.as_str(), "checkpoint"))
        .map(|e| e.seq)
        .unwrap_or(0);
    let mut followup_inputs = Vec::new();
    let mut internal_inputs = Vec::new();
    let mut active_provider_notices = Vec::new();

    for (position, entry) in ctx.journal_entries.iter().enumerate() {
        input_source(&entry.kind)
            .into_iter()
            .try_for_each(|source| -> Result<(), String> {
                let rule = lut::lookup_unique(JOURNAL_INPUT_SOURCE_FOLD_TABLE, |r| {
                    cmp::eq(r.source, source)
                })
                .map_err(str::to_string)?;
                let should_fold = logic::or(
                    rule.allow_before_scan_start,
                    cmp::ge(position, state.journal_scan_start),
                );
                mux::mux2_lazy(
                    should_fold,
                    (
                        &mut state,
                        &mut followup_inputs,
                        &mut internal_inputs,
                        &mut active_provider_notices,
                    ),
                    |(st, followups, internals, providers)| {
                        (rule.fold_fn)(JournalFoldStepArgs {
                            ctx,
                            position,
                            entry,
                            recipient,
                            last_checkpoint_seq,
                            state: st,
                            followup_inputs: followups,
                            internal_inputs: internals,
                            active_provider_notices: providers,
                        })
                    },
                    |_| Ok(()),
                )
            })?;
    }

    let executor_notices: Vec<String> = ctx
        .snap
        .executor_notice
        .as_deref()
        .map(str::trim)
        .filter(|t| {
            logic::and(
                logic::not(t.is_empty()),
                cmp::ne(*t, ctx.snap.directive.trim()),
            )
        })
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

    let pointer_block = mux::mux2_lazy(
        folded.layout.has_handoff,
        ctx,
        |c| {
            let active_ckpt = c
                .snap
                .active_checkpoint_id
                .as_deref()
                .and_then(|aid| {
                    c.snap
                        .checkpoints
                        .iter()
                        .find(|ck| cmp::eq(ck.checkpoint_id.as_str(), aid))
                })
                .or_else(|| {
                    crate::context_op::layers::active_handoff(c.journal_entries).and_then(|id| {
                        c.snap
                            .checkpoints
                            .iter()
                            .rev()
                            .find(|ck| cmp::eq(ck.checkpoint_id.as_str(), id))
                    })
                })
                .or(c.snap.checkpoint.as_ref());
            active_ckpt.map(|current| {
                crate::context_op::render_compact_checkpoint_pointer_with_policy(
                    &c.snap.checkpoints,
                    current,
                    c.journal_entries,
                    c.policy.abandoned_branches_cap,
                )
            })
        },
        |c| {
            let abandoned = crate::context_op::render_abandoned_branches_for_active_with_cap(
                &c.snap.checkpoints,
                c.snap.active_checkpoint_id.as_deref(),
                c.policy.abandoned_branches_cap,
            );
            let recent = ctx.prefix_plan.recent_session_handoff.clone();
            let both = logic::and(recent.is_some(), abandoned.is_some());
            mux::mux2_lazy(
                both,
                (recent, abandoned),
                |(r, a)| Some(format!("{}\n\n{}", r.unwrap_or_default(), a.unwrap_or_default())),
                |(r, a)| r.or(a),
            )
        },
    );
    pointer_block
        .into_iter()
        .for_each(|pointer| layers.put(Layer::CheckpointPointer, pointer, vec![]));

    let goal_patch_mode = evaluate_goal_patch_projection_mode(
        logic::not(ctx.snap.goal_patches.is_empty()),
        folded.resumed_live,
        cmp::gt(ctx.snap.active_goal_patch_seq, folded.layout.seen_goal_patch_seq),
    )?;
    mux::mux2_lazy(
        cmp::eq(goal_patch_mode, GoalPatchProjectionMode::WarmTailPatchPointer),
        (&mut layers, &mut folded.layout),
        |(ly, lay)| {
            crate::goal_patch_op::format_warm_tail_goal_patch_pointer(
                &ctx.snap.task_id,
                lay.folded_goal_patch_seq,
                ctx.snap.active_goal_patch_seq,
                &ctx.snap.goal_patches,
                lay.seen_goal_patch_seq,
            )
            .into_iter()
            .for_each(|ptr| ly.put(Layer::GoalPatchPointer, ptr, vec![]));
            lay.seen_goal_patch_seq = ctx.snap.active_goal_patch_seq;
        },
        |_| {},
    );

    ctx.snap
        .manager_rejection_reason
        .as_deref()
        .map(str::trim)
        .filter(|r| logic::not(r.is_empty()))
        .into_iter()
        .for_each(|reason| {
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
            let is_new = logic::not(folded.live.iter().any(|m| cmp::eq(m, &rejection_msg)));
            mux::mux2_lazy(
                is_new,
                (&mut folded.live, rejection_msg),
                |(lv, msg)| lv.push(msg),
                |_| {},
            );
        });

    for (layer, inputs) in [
        (Layer::Followup, folded.followup_inputs),
        (Layer::Internal, folded.internal_inputs),
    ]
    .into_iter()
    .filter(|(_, inputs)| logic::not(inputs.is_empty()))
    {
        let start = inputs.len().saturating_sub(ctx.policy.recent_inputs_cap);
        let mut images = Vec::new();
        let mut recent = Vec::new();
        for (text, attachments) in inputs.into_iter().skip(start) {
            recent.push(text);
            images.extend(attachments);
        }
        let content = mux::mux2_lazy(
            cmp::eq(layer, Layer::Followup),
            recent,
            |rec| {
                format!(
                    "<latest-user-decisions count=\"{}\">\n以下为按时间排列的最新回复与补充指令，用户的最新决定优先。\n\n{}\n</latest-user-decisions>",
                    rec.len(),
                    rec.join("\n\n")
                )
            },
            |rec| format!("<runtime-inputs>\n{}\n</runtime-inputs>", rec.join("\n\n")),
        );
        layers.put(layer, content, images);
    }

    mux::mux2_lazy(
        logic::not(folded.executor_notices.is_empty()),
        (&mut layers, &folded.executor_notices),
        |(ly, notices)| {
            ly.put(
                Layer::Executor,
                format!(
                    "<runtime-executor-notice count=\"{}\">\n运行时阻断通知，禁止重试被拒的命令，其余工作继续推进，收口时登记待处理项。\n{}\n</runtime-executor-notice>",
                    notices.len(),
                    notices.join("\n\n")
                ),
                vec![],
            );
        },
        |_| {},
    );

    mux::mux2_lazy(
        logic::not(folded.active_provider_notices.is_empty()),
        (&mut layers, &folded.active_provider_notices),
        |(ly, notices)| {
            ly.put(
                Layer::Provider,
                format!(
                    "<runtime-provider-notice count=\"{}\">\n尚未收口的子任务 Provider 故障通知，不属于用户输入。\n{}\n</runtime-provider-notice>",
                    notices.len(),
                    notices.join("\n\n")
                ),
                vec![],
            );
        },
        |_| {},
    );

    ctx.project_swarm_policy
        .into_iter()
        .try_for_each(|policy| -> Result<(), String> {
            let rule = lut::lookup_unique(PROJECT_SWARM_CONCURRENCY_NOTICE_TABLE, |r| {
                logic::and(
                    cmp::eq(r.allow_multi_worker_fanout, policy.allow_multi_worker_fanout),
                    cmp::eq(r.berserk_mode, policy.berserk_mode),
                )
            })
            .map_err(str::to_string)?;
            let _kind = rule.kind;
            let concurrency_notice = (rule.render)(policy);
            let last_emitted = folded
                .messages
                .iter()
                .rev()
                .find(|m| m.content.starts_with("<project-swarm-concurrency "));
            let should_emit = logic::or(
                logic::not(folded.resumed_live),
                last_emitted
                    .is_none_or(|m| cmp::ne(m.content.as_str(), concurrency_notice.as_str())),
            );
            mux::mux2_lazy(
                should_emit,
                (&mut layers, concurrency_notice),
                |(ly, notice)| ly.put(Layer::SwarmConcurrency, notice, vec![]),
                |_| {},
            );
            Ok(())
        })?;

    let is_turbo = cmp::eq(ctx.sandbox_mode, ha_types::SandboxMode::Turbo);
    let has_write_scope = logic::not(ctx.snap.write_scope.is_empty());
    let scope_rule = lut::lookup_unique(TASK_EXECUTION_SCOPE_NOTICE_TABLE, |r| {
        logic::and(
            cmp::eq(r.is_turbo, is_turbo),
            cmp::eq(r.has_write_scope, has_write_scope),
        )
    })
    .map_err(str::to_string)?;
    let mut scope_blocks: Vec<String> = Vec::new();
    (scope_rule.render)(ctx.sandbox_mode, &ctx.snap.write_scope)
        .into_iter()
        .for_each(|notice| scope_blocks.push(notice));
    ctx.swarm_roster
        .filter(|roster| {
            logic::or(
                cmp::ge(roster.members.len(), 2),
                ctx.snap.subagent_role.is_some(),
            )
        })
        .into_iter()
        .for_each(|roster| scope_blocks.push(format_swarm_roster_notice(roster)));
    logic::not(scope_blocks.is_empty()).then(|| {
        let combined_scope = scope_blocks.join("\n\n");
        let last_emitted = folded.messages.iter().rev().find(|m| {
            logic::or(
                m.content.starts_with("<task-execution-scope "),
                m.content.starts_with("<swarm-roster "),
            )
        });
        let should_emit = logic::or(
            logic::not(folded.resumed_live),
            last_emitted.is_none_or(|m| cmp::ne(m.content.as_str(), combined_scope.as_str())),
        );
        mux::mux2_lazy(
            should_emit,
            (&mut layers, combined_scope),
            |(ly, notice)| ly.put(Layer::ExecutionScope, notice, vec![]),
            |_| {},
        );
    });

    let allow_diagnosis = logic::and(
        logic::not(folded.resumed_live),
        folded.include_manager_diagnosis,
    );
    ctx.manager_diagnosis
        .filter(|_| allow_diagnosis)
        .into_iter()
        .for_each(|diag| {
            let has_diagnosis_items = logic::or(
                logic::not(diag.anomalies.is_empty()),
                logic::and(
                    cmp::gt(ctx.snap.turn_count, 1),
                    logic::not(diag.prioritized_runnable.is_empty()),
                ),
            );
            mux::mux2_lazy(
                has_diagnosis_items,
                &mut layers,
                |ly| {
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
                    let anom_section = mux::mux2_lazy(
                        anom_lines.is_empty(),
                        anom_lines,
                        |_| "无".to_string(),
                        |lines| lines.join("\n"),
                    );
                    let run_section = mux::mux2_lazy(
                        run_lines.is_empty(),
                        run_lines,
                        |_| "无".to_string(),
                        |lines| lines.join("\n"),
                    );
                    let batch_section = mux::mux2_lazy(
                        diag.concurrent_batch_ids.is_empty(),
                        &diag.concurrent_batch_ids,
                        |_| "无".to_string(),
                        |ids| ids.join(", "),
                    );
                    ly.put(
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
                            anom_section,
                            run_section,
                            batch_section,
                        ),
                        vec![],
                    );
                },
                |_| {},
            );
        });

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

pub const CHIP_CHAIN_S5_TURN_CONTEXT_TAIL_PROJECTION_PLAN: ChipChainSpec<3> = ChipChainSpec::new(
    "S5TurnContextTailProjectionPlan",
    "tail_req",
    "admitted_context_assembly",
    [
        ChipStepSpec::new("ApplySavedHandoffTailToLive", "tail_req", "handoff_applied", Effect::Pure),
        ChipStepSpec::new("FoldJournalFollowupAndRuntimeNotices", "handoff_applied", "folded_tail_inputs", Effect::Pure),
        ChipStepSpec::new("ComposeTailLayersAndDiagnosis", "folded_tail_inputs", "admitted_context_assembly", Effect::Pure),
    ],
);

/// Compile-time validated pure circuit #2: applies handoff checkpoint tail, folds journal
/// follow-ups / wakes / provider escalations / manager delivery rejections / scope diagnosis,
/// and composes ordered `TURN_LAYERS` tail rules.

pub fn s5_turn_context_tail_projection_plan<'a>(
) -> impl CompositeChip<TurnContextTailContext<'a>, TurnContextTailRequest, AdmittedTurnContextAssembly, > {
    Chain3::new(
        &CHIP_CHAIN_S5_TURN_CONTEXT_TAIL_PROJECTION_PLAN,
        apply_saved_handoff_tail_to_live,
        fold_journal_followup_and_runtime_notices,
        compose_tail_layers_and_diagnosis,
    )
}
