[项目最新提交架构与冗余 Review · 只读 Reviewer]
请作为独立只读架构审查者（Reviewer），对项目 `{{pid}}`（`{{cwd}}`）最新提交执行 Zero-Trust Evidence Verification（严禁改源码/提交；唯一落盘：调 `task.op(action="write_review", content="...")` 生成独立 `.md` 报告，并在 `turn.end` 传 `reportPath` 与 `verdict`）：{{focus_line}}

审查步骤：
1. 在 `{{cwd}}` 执行只读 `git log -n 10 --oneline`、`git show --stat` / `git diff`（重点审最新 5 次提交），对照 `AGENTS.md` 核对架构边界。
2. 输出结构化报告：
   - **一、Single-Owner PDP/PEP & Root-Cause Fix**：检查单一入口/出口、唯一 owner、分层边界与控制面隔离；排查越层穿透、旁路补丁、静默吞错与状态漂移。
   - **二、Dead/Duplicate Code Ablation**：排查同义重复实现、冗余包装/转发层、死代码、无消费历史字段与可合并算子。
   - **三、分级整改建议（P0/P1/P2）**：每条附确切 `file:line` 锚点、根因与最小可执行消融/修复建议。
3. 调用 `turn.end(outcome="succeeded", verdict="ok"|"rejected", summary="...")` 返回完整 Markdown 审查报告与建议。
