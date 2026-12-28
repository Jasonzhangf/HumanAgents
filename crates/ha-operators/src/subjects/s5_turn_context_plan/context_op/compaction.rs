use super::*;

pub fn build_compaction_resume_instruction(checkpoint_id: &str, retained_steps: usize) -> String {
    format!(
        "<checkpoint-resume checkpointId=\"{checkpoint_id}\" retainedSteps=\"{retained_steps}\">\n前段已压缩到上述 Checkpoint，最近 {retained_steps} 轮按原样保留。请先查看交接中的已核验事实与文件查询历史，沿交接与后续原始记录继续执行，不重复已完成的工作；重新搜索或重读文件前，优先调用 `checkpoint.op(action=\"trace\", checkpointId=\"{checkpoint_id}\", keyword=\"...\")`、`checkpoint.op(action=\"trace\", seq=<seq>, full=true)` 或 `checkpoint.op(action=\"read\", checkpointId=\"{checkpoint_id}\", includeTrace=true)` 回查流水与原始输出；查兄弟/前任任务流水直接传 `taskId=\"task-...\"` 调用 `checkpoint.op(action=\"trace\", ...)`，禁止用 shell/python 手翻 `~/.humanagent/tasks/`，禁止盲猜或重跑重型命令。\n</checkpoint-resume>"
    )
}

/// Live-turn compaction summary instruction keeping `effective_root_goal` (Root Goal + folded patches)
/// explicitly anchored even when `latest_user_directive` is a brief sub-branch steering tweak.
pub fn build_live_turn_compaction_instruction_with_root_goal(
    effective_root_goal: &str,
    latest_user_directive: &str,
    completed_checkpoints: &[CheckpointData],
) -> String {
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
    format!(
        "正在执行轮内压缩（Live-Turn Compaction）。只总结本次提供的前段记录，合并上一份仍有效的交接。后续原始轮次由系统另行接回，不要推测其内容。按以下八节交接，空节写「无」，不得调用工具。\n\n         {goal_anchor_section}\n\n         ## 历史已完成任务摘要（已收口背景，不重复执行）\n         {completed_brief}\n\n         ## 已核验事实与实测证据\n         - [已核实的结论、精确文件路径:行号、关键符号、命令与实测输出]\n\n         ## 重要成果与产物\n         - [已完成的代码改动、提交/PR、构建或验证产物]\n\n         ## 文件与代码查询历史（供回查）\n         - [已查过的文件、检索关键词与关键命令摘要，提醒后续优先回查而非重复搜索]\n\n         ## 错误、修复与用户纠偏\n         - [遇到的报错、失败分支及已采取或需规避的方案]\n\n         ## 未完成事项与下一步（Pending & Next Step）\n         - [先对齐最近一次局部纠偏/追问，再完整列出原始主干总目标尚未完成的全部剩余主线事项与紧接着要执行的单步动作；严禁只保留局部小调整而丢弃原始大目标]\n\n         ## 关键约束与决策（Critical Context）\n         - [重要架构约束、已确认决策、待澄清问题]\n\n         只输出结构化交接。保留影响后续执行的事实、精确路径、符号、命令、关键结果和未解决错误。将有效的 Agent 定向指令标明为协作要求，与用户决定分开。勿抄录历史索引、通知列表或整段对话。"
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
