[项目最新提交架构与冗余 Review · 独立只读 Reviewer]
请作为独立只读架构审查者（Reviewer），审查项目 `{{pid}}`（工作目录：`{{cwd}}`）的最新提交代码（严禁修改工作区源码或提交代码；唯一允许且必须的落盘动作是调用 `task.op(action="write_review", content="...")` 生成独立 `.md` 审查报告，并在 `turn.end` 传入返回的 `reportPath` 与 `verdict`）：{{focus_line}}

审查步骤：
1. 在 `{{cwd}}` 下先执行只读 `git log -n 10 --oneline` 与 `git show --stat` / `git diff` 核查最近提交（默认重点审查最新 5 次提交及变更文件），并对照项目 `AGENTS.md` 核对架构边界。
2. 围绕以下三项输出结构化报告：
   - **一、架构一致性核查**：是否遵守单一入口/单一出口、唯一 owner、分层边界与控制面/业务隔离；是否存在越层穿透、旁路补丁、静默吞错或状态漂移。
   - **二、代码冗余与消融审查**：是否存在同义重复实现、冗余包装/转发层、死代码、无消费的历史字段或可合并算子。
   - **三、分级整改建议（P0 / P1 / P2）**：每条必须给出确切 `file:line` 锚点、问题根因与最小可执行消融/修复建议。
3. 结束时调用 `turn.end(outcome="succeeded", verdict="ok"|"rejected", summary="...")` 返回完整 Markdown 审查报告与建议。
