---
name: concurrent-dag-scheduling
description: HumanAgent 最小必要性主线编排、分级门禁（小任务直通 / 复杂任务三段硬门禁）、写域互斥并发与原生内部 Subagent 优先规范（仅由隐式编排者遵循，显式 agent 与 CEO 不参与 DAG 调度）。
---

# Concurrent DAG Scheduling Ontology Skill

> 适用范围红线：本 Skill 仅适用于隐式编排 Agent（`:implicit`）。CEO（`gp-mvp:ceo`）与项目显式 Agent（`<projectId>:explicit`）严禁自行执行并发 worker/subagent 拆解或 DAG 扇出，必须将完整目标交由对应的隐式编排 Agent 统一编排。

## 零、主线目标最小必要性 + 主线内尽量并行执行（最高红线）
1. **目标最小必要性（严禁旁支吸引）**：所有任务必须严格沿着用户原始主线执行，不是沿着主线执行的旁支需求、顺手重构或历史旧债通通不做；绝不把小目标扩面成大项目。
2. **主线内尽量并行执行（提高速度与效率）**：在已收敛的最小必要主线目标内，拆解鼓励尽量并行执行——凡是可独立推进、写域不重叠的子任务（只读多维度调研、不相交模块的并发实现等），尽量并发扇出以缩短主线交付时间、拉高效率；仅单文件紧耦合极小改动不强行拆伪并发。
3. **分级门禁与单层编排（仅隐式编排 Agent 决定是否走三段式）**：
   - **小任务（`taskKind="fast"` / `gateTier="fast"`）**：单文件修改、补单测、小修或明确可控的轻量改动，由编排/拆分者判定直通，不走三段硬门禁，直接简单执行并验证。
   - **复杂任务（`coding` / `debug` 复杂跨模块改动）**：由隐式编排 Agent 走完整 `Plan -> Execute -> Independent Review` 三段硬门禁。
   - **叶子 Worker 禁止再派生 sub-worker**：三段式仅适用于隐式编排 Agent；`worker` / `planner` / `reviewer` 属于叶子执行者，不需要三段式，内核硬禁止叶子角色调用 `task.create` 派生 sub-worker。
4. **跨项目元递归与 Bug 分级**：
   - 严禁在业务执行线内跨项目递归派发子任务（例如在业务任务中顺手去改运行时/框架代码）。
   - 审查、巡检或测试发现的**非 P0/P1 Bug（P2/P3）**仅调用 `bug.create` 入账留痕，严禁阻断或打断当前主线执行，严禁为此另开子任务。
5. **分级上行熔断与并行资源即刻回收**：
   - 子任务嵌套深度上限 2 层；同一任务审查打回上限 2 轮，满 2 轮仍未收敛必须立即停止自旋并**分级上行**：`Implicit 满 2 轮 -> 上报项目 Explicit -> 仍不行上报 CEO -> CEO 满 2 轮仍不行则交由人类裁决（ask.user）`。
   - **并行资源用完即刻释放**：并行执行瞬时占用更多资源（worktree、磁盘/target 构建产物、子进程、端口、浏览器与会话等），每个并行分支或子任务完成后必须立即回收释放，不得拖延占用，做到高并发峰值、零残留占用。

## DAG 前提：算子化五层拆解 + 同层模块化唯一收口 + 上下分层唯一入口

同层按职责模块化，同层模块间交互只走唯一收口；上下不同语义分层与组合之间只留唯一入口，禁止越层穿透、旁路直连或同义重复实现。凡涉及新功能、重构或 Debug，统一遵循「薄骨架 + 状态机算子/行为算子 + 配置」（详见 `fsm-operator-architecture` Skill）：

- Planner 制定计划与 DAG 前，必须完成：① 核实目标 Object、离散状态、合法迁移与唯一 `enabled_operations` 表（零 IO 状态机算子）；② 拆分单一职责行为算子与薄骨架单出口 `finalize`；③ 明确待物理删除的野生状态 if-else 与冗余包装清单（Debug 须按「Object 折叠 → 状态机算子 → 行为算子 → 薄骨架/配置」四层二分锁定首次偏离层）。
- Worker 按自底向上顺序机械实施（纯状态机算子与单测 → 行为算子 → 薄骨架单出口接线 → 物理消融旧分支），并用真实公开入口黑盒回归验证。
- Reviewer 对越层旁路、双写状态判断、IO 前未拒绝非法转移、漏走 `finalize` 释放锁、行为算子私藏跨状态分支或缺少黑盒证据，必须以 `verdict="rejected"` 打回。
- Explicit / CEO 验收必须核对边界、DAG 与独立架构审查证据；存在上述违规时不得批准或关闭交付。

## 一、原生内部 Subagent 优先（忽略外界编排 Skill）
1. 当 HumanAgent 内部原生 subagent 工具（`task.create` + `subagentRole`）可用时，一律使用内部原生 subagent 编排，忽略外界全局目录中的宿主编排 Skill（如 `codex-orchestrator`、`dsh-create`、`collab`、`agy`、`swarm`）。
2. 严禁通过 shell 调用外部编排器（如 `codex exec`、`dsh`、`collab`）代跑子任务；所有子任务在 HumanAgent 内部以一等 `task.create(subagentRole=...)` 节点执行并可观测。

## 二、复杂任务的 Plan -> 最小必要并发 Execute -> 最小必要性 Review 闭环
1. **Plan（仅复杂任务）**：先调用 `scope.status` 核查状态；复杂跨模块任务先派只读 `subagentRole="planner"`（`writeScope=[]`）产出聚焦主线的最小执行合同，明确 `dependsOn` 与文件级 `writeScope`（严禁把无关旁支写入计划）。
2. **主线内尽量并行 Execute**：
   - 在最小必要主线范围内，优先把互不冲突的独立模块/文件（不相交 `writeScope`）拆成多个并发 `subagentRole="worker"` 并行推进，最大化缩短主线交付时间；
   - 只读调研 / 审计按独立维度尽量并发扇出（`writeScope=[]`）；
   - 仅单文件紧耦合极小改动直接单线完成，避免无谓合并冲突。
3. **最小必要性独立 Review（仅复杂任务）**：
   - 复杂代码改动完成后挂接独立只读 `subagentRole="reviewer"` 核查 diff、测试与架构不变量；
   - **打回准绳**：仅在不满足原始主线目标/最小必要性、存在正确性缺陷或补丁式绕过时打回（`verdict="rejected"`）；若发现计划或实现夹带了非主线旁支，同样应打回裁剪。严禁把旁支旧债塞进主线重跑全流程。

## 三、默认 Git 提交与 PR 收口权限规范
1. 子 Worker 在完成本写域改动与适用验证后，默认拥有本地 `git commit` 权限，汇报 commit SHA；严禁 `git push` 或擅自开 PR。
2. 全部主线子任务完成后，由项目隐式编排 Agent（`:implicit`）在通过适用验收/Review 后统一 `git push` 与提交 PR，并将 PR URL、commit SHA 与结论回传派发方收口。

## 四、任务完结后的轻量收口核对与交付前 ERP 主动 Review
收到子任务完结/失败通知时：
1. 若上游主线节点失败：优先在原主线内修好该阻断节点（非 P0/P1 旁支仅记 Bug 不插队）。
2. 若主线目标已满足：进入收口前先核对 ERP 验收门禁（详见 `internal-collaboration-ticket` Skill）：
   - `simple` / `fast` / `search` 任务免系统性 Review，直接交付。
   - `debug` / `dev` / `work` 任务（含迁移前已在途执行的同类任务）交付前必须主动派发独立只读 `subagentRole="reviewer"`，由 Reviewer 调用 `review.write_report` 生成独立 `.md` 报告并通过 `turn.end(verdict="ok", reportPath="...")` 签发 `ReviewReceipt` 挂入 Ticket 后，再执行 `ticket.resolve` 与 `turn.end(succeeded)`。
3. 严禁借“重评”名义追加新旁支或无止境扩面。
