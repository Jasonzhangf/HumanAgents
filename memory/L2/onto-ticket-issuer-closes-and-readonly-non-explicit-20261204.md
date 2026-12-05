# Ontology: 显式唯一交互、谁发 Ticket 谁收口与单次派发往前完成原则

- 日期：2026-12-04
- 可执行门禁：
  - `crates/ha-runtime/tests/ontology_gates.rs`：`gate_non_explicit_forbids_direct_user_chat_and_blocks_duplicate_dispatch`
  - `tests/release/status-selector-single-source.test.mjs`

## 核心不变量

1. 显式 Agent 唯一人机交互边界：只有 `CEO` 与项目显式 Agent（`Explicit`）向用户提供输入框并接受用户直接对话/命令；隐式编排 Agent（`Implicit`）与记忆 Agent（`Memory`）在 UI 上隐藏输入框并显示只读观测横幅，在后端 `/api/chat`（`receive_chat_with_provider`）硬拒绝用户直接输入。
2. 谁发 Ticket，谁收口：
   - 显式 Agent 可直接回答的问题自行回答并收口，不发出 Ticket；
   - 任何跨 Agent 委派（无论是跨项目 `CEO -> 目标项目 Explicit`，还是同项目内 `Explicit -> Implicit`）均以 Ticket / 任务契约传递，执行完毕或异常均回到发出者，由发出者验收与收口。
3. 单次派发往前完成（严禁同一任务派发两次）：
   - 即使历史遗留任务的派发路径不够理想，只要方向和目标正确，应让现有任务往前执行完毕并收口，下一次任务再按新路径派发；
   - 运行时在 `task.create` 与 `ticket.create` 拦截同项目下同标题的重复在途派发，防止双写冲突与资源浪费。
4. 任务默认 Skill 与 Git 提交/PR 权限边界：
   - 同一个任务派发出去的代码修改子任务（`worker`）改完代码后默认拥有本地 `git commit` 权限，但严禁执行 `git push`；
   - 最后由项目负责的隐式编排 Agent（`:implicit`）完成独立 review 后统一 `git push` 并提交 PR，再回传派发方验收收口。
