use super::*;

pub const BOOT_RECOVERY_NOTICE_PRESENTED_EVENT: &str = "boot.recovery_notice_presented";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootRecoveryResumeMode {
    WarmLivePreserved,
    ColdCheckpointResume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootRecoveryNoticeRule {
    pub has_unconsumed_startup_self_check: bool,
    pub is_planned_restart: bool,
    pub resume_mode: BootRecoveryResumeMode,
    pub restart_kind_attr: &'static str,
    pub resume_mode_attr: &'static str,
    pub restart_label: &'static str,
    pub resume_label: &'static str,
}

// @table:decisions object=BootRecoveryNotice module=context_op_compaction
pub const BOOT_RECOVERY_NOTICE_TABLE: &[BootRecoveryNoticeRule] = &[
    BootRecoveryNoticeRule {
        has_unconsumed_startup_self_check: true,
        is_planned_restart: true,
        resume_mode: BootRecoveryResumeMode::WarmLivePreserved,
        restart_kind_attr: "planned_ota",
        resume_mode_attr: "warm_live",
        restart_label: "计划内 OTA 重启",
        resume_label: "保留重启前热上下文直接恢复",
    },
    BootRecoveryNoticeRule {
        has_unconsumed_startup_self_check: true,
        is_planned_restart: true,
        resume_mode: BootRecoveryResumeMode::ColdCheckpointResume,
        restart_kind_attr: "planned_ota",
        resume_mode_attr: "cold_checkpoint",
        restart_label: "计划内 OTA 重启",
        resume_label: "已从最新 Checkpoint 与最近保留轮次恢复",
    },
    BootRecoveryNoticeRule {
        has_unconsumed_startup_self_check: true,
        is_planned_restart: false,
        resume_mode: BootRecoveryResumeMode::WarmLivePreserved,
        restart_kind_attr: "unexpected",
        resume_mode_attr: "warm_live",
        restart_label: "异常重启恢复",
        resume_label: "保留重启前热上下文直接恢复",
    },
    BootRecoveryNoticeRule {
        has_unconsumed_startup_self_check: true,
        is_planned_restart: false,
        resume_mode: BootRecoveryResumeMode::ColdCheckpointResume,
        restart_kind_attr: "unexpected",
        resume_mode_attr: "cold_checkpoint",
        restart_label: "异常重启恢复",
        resume_label: "已从最新 Checkpoint 与最近保留轮次恢复",
    },
];

pub fn unconsumed_boot_recovery_check(entries: &[ha_types::JournalEntry]) -> Option<(u64, bool)> {
    let startup_entry = entries
        .iter()
        .rev()
        .find(|e| e.kind == "task.startup_self_check")?;
    let last_presented_seq = entries
        .iter()
        .rev()
        .find(|e| e.kind == BOOT_RECOVERY_NOTICE_PRESENTED_EVENT)
        .and_then(|e| e.data.get("startupSeq").and_then(|v| v.as_u64()))
        .unwrap_or(0);
    if startup_entry.seq <= last_presented_seq {
        return None;
    }
    let is_planned = startup_entry
        .data
        .get("plannedRestart")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((startup_entry.seq, is_planned))
}

pub fn build_boot_recovery_notice(
    has_unconsumed_startup_self_check: bool,
    is_planned_restart: bool,
    resume_mode: BootRecoveryResumeMode,
    startup_seq: u64,
) -> Option<String> {
    let rule = appsdk_table_engine::find_rule(BOOT_RECOVERY_NOTICE_TABLE, |r| {
        r.has_unconsumed_startup_self_check == has_unconsumed_startup_self_check
            && r.is_planned_restart == is_planned_restart
            && r.resume_mode == resume_mode
    })
    .expect("BOOT_RECOVERY_NOTICE_TABLE must stay unique")?;
    Some(format!(
        "<boot-recovery-notice restartKind=\"{}\" resumeMode=\"{}\" startupSeq=\"{startup_seq}\">\n服务刚完成{}，当前任务{}。重启前尚未结束的外部托管命令可能已随旧进程退出，继续前请先核对外部命令或工作树状态，勿假定仍在后台运行。原始主干目标不变；如需按序回查重启前记录或原始工具输出，请调用 `checkpoint.op(action=\"trace\", ...)` 或 `checkpoint.op(action=\"read\", ...)`，禁止用 shell/python 手翻 `~/.humanagent/tasks/`。\n</boot-recovery-notice>",
        rule.restart_kind_attr,
        rule.resume_mode_attr,
        rule.restart_label,
        rule.resume_label,
    ))
}

#[derive(Debug, Clone, Copy)]
struct CompactionResumeTemplateRow {
    kind: crate::checkpoint_op::ReopenHandoffKind,
    header_note: &'static str,
}

// @table:decisions object=CompactionResumeTemplate module=context_op_compaction
const COMPACTION_RESUME_TEMPLATE_TABLE: &[CompactionResumeTemplateRow] = &[
    CompactionResumeTemplateRow {
        kind: crate::checkpoint_op::ReopenHandoffKind::ActiveContinuation,
        header_note: "前段已压缩到上述 Checkpoint，最近 {retained_steps} 轮按原样保留。请先查看交接中的已核验事实与文件查询历史，沿交接与后续原始记录继续执行，不重复已完成的工作",
    },
    CompactionResumeTemplateRow {
        kind: crate::checkpoint_op::ReopenHandoffKind::InterruptedResume,
        header_note: "任务上次在未完成状态下暂停或中断，原始主干目标尚未完成。前段已压缩到上述 Checkpoint，中断前最近 {retained_steps} 轮记录已按原样保留。请沿原始主干目标与已核验事实继续推进，不要当作已完成忽略",
    },
    CompactionResumeTemplateRow {
        kind: crate::checkpoint_op::ReopenHandoffKind::CompletedDeliveryReference,
        header_note: "前段已压缩到上述 Checkpoint，最近 {retained_steps} 轮按原样保留。请先查看交接中的已核验事实与文件查询历史，沿交接与后续原始记录继续执行，不重复已完成的工作",
    },
];

pub fn build_compaction_resume_instruction_with_kind(
    checkpoint_id: &str,
    retained_steps: usize,
    kind: crate::checkpoint_op::ReopenHandoffKind,
) -> String {
    let row = appsdk_table_engine::find_rule(COMPACTION_RESUME_TEMPLATE_TABLE, |r| r.kind == kind)
        .expect("COMPACTION_RESUME_TEMPLATE_TABLE must stay unique")
        .expect("total COMPACTION_RESUME_TEMPLATE_TABLE");
    let header = row
        .header_note
        .replace("{retained_steps}", &retained_steps.to_string());
    format!(
        "<checkpoint-resume checkpointId=\"{checkpoint_id}\" retainedSteps=\"{retained_steps}\">\n{header}；重新搜索或重读文件前，优先调用 `checkpoint.op(action=\"trace\", checkpointId=\"{checkpoint_id}\", keyword=\"...\")`、`checkpoint.op(action=\"trace\", seq=<seq>, full=true)` 或 `checkpoint.op(action=\"read\", checkpointId=\"{checkpoint_id}\", includeTrace=true)` 回查流水与原始输出；查兄弟/前任任务流水直接传 `taskId=\"task-...\"` 调用 `checkpoint.op(action=\"trace\", ...)`，禁止用 shell/python 手翻 `~/.humanagent/tasks/`，禁止盲猜或重跑重型命令。\n</checkpoint-resume>"
    )
}

pub fn build_compaction_resume_instruction(checkpoint_id: &str, retained_steps: usize) -> String {
    build_compaction_resume_instruction_with_kind(
        checkpoint_id,
        retained_steps,
        crate::checkpoint_op::ReopenHandoffKind::ActiveContinuation,
    )
}

fn format_compaction_goal_and_history_context(
    effective_root_goal: &str,
    latest_user_directive: &str,
    completed_checkpoints: &[CheckpointData],
) -> (String, String) {
    use crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE;
    let recent = completed_checkpoints
        .iter()
        .rev()
        .filter(|c| {
            appsdk_table_engine::find_rule(TASK_OUTCOME_CLASSIFICATION_TABLE, |row| {
                row.0 == c.outcome
            })
            .expect("unique table rule")
            .is_some_and(|row| !row.1)
        })
        .take(5)
        .collect::<Vec<_>>();
    let completed_brief = render_references(recent.into_iter().rev(), 0, true, &[]);
    let root_trimmed = effective_root_goal.trim();
    let latest_trimmed = latest_user_directive.trim();
    let goal_anchor_section = if !root_trimmed.is_empty() && root_trimmed != latest_trimmed {
        format!(
            "## 原始主干总目标与累计生效补丁（最高优先级锚点，未完主线严禁因局部追问而遗漏）\n{root_trimmed}\n\n## 用户最近一次局部追问 / Steering（在主干总目标下局部执行，处理后必须回归主干总目标）\n- 原文参考：{latest_user_directive}"
        )
    } else {
        let primary = if !root_trimmed.is_empty() {
            root_trimmed
        } else {
            latest_user_directive
        };
        format!(
            "## 任务主干总目标与用户最新指令（最高优先级，原样保留全部未完主线要求）\n- 原文参考：{primary}"
        )
    };
    (goal_anchor_section, completed_brief)
}

/// Live-turn compaction summary instruction keeping `effective_root_goal` (Root Goal + folded patches)
/// explicitly anchored even when `latest_user_directive` is a brief sub-branch steering tweak.
pub fn build_live_turn_compaction_instruction_with_root_goal(
    effective_root_goal: &str,
    latest_user_directive: &str,
    completed_checkpoints: &[CheckpointData],
) -> String {
    let (goal_anchor_section, completed_brief) = format_compaction_goal_and_history_context(
        effective_root_goal,
        latest_user_directive,
        completed_checkpoints,
    );
    format!(
        "正在执行轮内压缩（Live-Turn Compaction）。只总结本次提供的前段记录，合并上一份仍有效的交接。后续原始轮次由系统另行接回，不要推测其内容。按以下八节交接，空节写「无」，不得调用工具。\n\n         {goal_anchor_section}\n\n         ## 历史已完成任务摘要（已收口背景，不重复执行）\n         {completed_brief}\n\n         ## 已核验事实与实测证据\n         - [已核实的结论、精确文件路径:行号、关键符号、命令与实测输出]\n\n         ## 重要成果与产物\n         - [已完成的代码改动、提交/PR、构建或验证产物]\n\n         ## 文件与代码查询历史（供回查）\n         - [已查过的文件、检索关键词与关键命令摘要，提醒后续优先回查而非重复搜索]\n\n         ## 错误、修复与用户纠偏\n         - [遇到的报错、失败分支及已采取或需规避的方案]\n\n         ## 未完成事项与下一步（Pending & Next Step）\n         - [先对齐最近一次局部纠偏/追问，再完整列出原始主干总目标尚未完成的全部剩余主线事项与紧接着要执行的单步动作；严禁只保留局部小调整而丢弃原始大目标]\n\n         ## 关键约束与决策（Critical Context）\n         - [重要架构约束、已确认决策、待澄清问题]\n\n         只输出结构化交接。保留影响后续执行的事实、精确路径、符号、命令、关键结果和未解决错误。将有效的 Agent 定向指令标明为协作要求，与用户决定分开。勿抄录历史索引、通知列表或整段对话。"
    )
}

/// Atomic milestone `checkpoint.save` instruction asking the model for ONE structured JSON object.
pub fn build_atomic_checkpoint_save_instruction(
    effective_root_goal: &str,
    latest_user_directive: &str,
    completed_checkpoints: &[CheckpointData],
    reason_hint: Option<&str>,
    title_hint: Option<&str>,
    next_goal_hint: Option<&str>,
) -> String {
    let (goal_anchor_section, completed_brief) = format_compaction_goal_and_history_context(
        effective_root_goal,
        latest_user_directive,
        completed_checkpoints,
    );
    let mut hints = Vec::new();
    if let Some(r) = reason_hint.map(str::trim).filter(|s| !s.is_empty()) {
        hints.push(format!("- 保存原因/阶段里程碑：{r}"));
    }
    if let Some(t) = title_hint.map(str::trim).filter(|s| !s.is_empty()) {
        hints.push(format!("- 标题参考：{t}"));
    }
    if let Some(n) = next_goal_hint.map(str::trim).filter(|s| !s.is_empty()) {
        hints.push(format!("- 下一步参考：{n}"));
    }
    let hint_block = if hints.is_empty() {
        String::new()
    } else {
        format!("\n## 调用方补充线索\n{}\n", hints.join("\n"))
    };
    format!(
        "正在执行原子里程碑存档压缩（Atomic checkpoint.save）。请把当前已完成阶段的全部关键事实、结论、产物和未完主线浓缩成唯一一个合法 JSON 对象；必须重写、合并去重 verifiedFacts 并裁剪已过时/被取代的旧 artifacts（不要机械照抄历史条目）。严禁调用任何工具，严禁输出 JSON 以外的解释文字。\n\n{goal_anchor_section}{hint_block}\n## 历史已完成任务摘要（不重复执行）\n{completed_brief}\n\n请严格只输出以下结构的单个 JSON 对象：\n{{\n  \"title\": \"<=50字阶段标题\",\n  \"conclusion\": \"本阶段/里程碑事实核定结论与产出\",\n  \"verifiedFacts\": [\"去重后的精确文件路径:行号、关键符号、命令与实测结果（<=12条）\"],\n  \"artifacts\": [\"仅保留当前仍有效的代码改动、提交/PR、构建或验证产物（删除过时/被取代项）\"],\n  \"nextGoal\": \"紧接着要推进的下一步具体动作（未完原始主干总目标严禁丢失）\",\n  \"errorsAndCorrections\": [\"遇到的报错、失败分支及用户纠偏\"],\n  \"criticalContext\": [\"关键架构约束、已确认决策、待澄清项\"]\n}}"
    )
}

/// Backward-compatible 2-arg wrapper when caller has a single combined goal string.
pub fn build_live_turn_compaction_instruction(
    latest_user_directive: &str,
    completed_checkpoints: &[CheckpointData],
) -> String {
    build_live_turn_compaction_instruction_with_root_goal(
        latest_user_directive,
        latest_user_directive,
        completed_checkpoints,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_turn_compaction_anchors_both_root_goal_and_latest_steering_tweak() {
        let prompt = build_live_turn_compaction_instruction_with_root_goal(
            "构建跨项目自动化发布流水线并完成端到端回归测试",
            "先把日志里那个冗余时间戳去掉",
            &[],
        );
        assert!(prompt.contains("原始主干总目标与累计生效补丁"));
        assert!(prompt.contains("构建跨项目自动化发布流水线并完成端到端回归测试"));
        assert!(prompt.contains("用户最近一次局部追问 / Steering"));
        assert!(prompt.contains("先把日志里那个冗余时间戳去掉"));
        assert!(prompt.contains("严禁只保留局部小调整而丢弃原始大目标"));
    }
}
