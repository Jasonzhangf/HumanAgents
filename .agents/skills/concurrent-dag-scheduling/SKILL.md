---
name: concurrent-dag-scheduling
description: HumanAgent execution owner selects the needed planning, parallel work, and independent acceptance from current evidence and task risk.
---

# Concurrent DAG Scheduling Ontology Skill

The project Explicit hands off each execution request to one Implicit Leader. The Leader dispatches ready independent work to Workers in the same Git worktree and coordinates dependencies.

## 零、主线目标最小必要性 + 主线内尽量并行执行（最高红线）
1. **目标最小必要性（严禁旁支吸引）**：所有任务必须严格沿着用户原始主线执行，不是沿着主线执行的旁支需求、顺手重构或历史旧债通通不做；绝不把小目标扩面成大项目。
2. **按真实独立性选择并发**：并行仅用于可独立推进且能改善交付的工作。`writeScope` 说明责任与可能冲突，不是工作区内的逐文件权限表。出现冲突时协调责任并按顺序交接；接手者先重读当前文件。
3. **按需规划与验收**：
   - **小任务**：不可再分的轻量任务交一个 Worker 执行并验证，无需额外 Planner。
   - **复杂任务或未知根因**：执行负责人根据尚未解决的决策缺口决定是否使用 Planner；适用的独立审查仍须由独立 Reviewer 完成。
   - **叶子 Worker 禁止再派生 sub-worker**：三段式仅适用于隐式编排 Agent；`worker` / `planner` / `reviewer` 属于叶子执行者，不需要三段式，内核硬禁止叶子角色调用 `task.create` 派生 sub-worker。
4. **跨项目元递归与 Bug 分级**：
   - 严禁在业务执行线内跨项目递归派发子任务（例如在业务任务中顺手去改运行时/框架代码）。
   - 审查、巡检或测试发现的**非 P0/P1 Bug（P2/P3）**仅调用 `bug.create` 入账留痕，严禁阻断或打断当前主线执行，严禁为此另开子任务。
5. **等待与资源**：等待必须对应真实对象和解除条件。没有新事实或到期条件时，不轮询、不重复发 ACK、不启动空转 Runtime。完成后按任务资源清单回收本任务创建的资源。

## DAG 前提：算子化五层拆解 + 同层模块化唯一收口 + 上下分层唯一入口

同层按职责模块化，同层模块间交互只走唯一收口；上下不同语义分层与组合之间只留唯一入口，禁止越层穿透、旁路直连或同义重复实现。凡涉及新功能、重构或 Debug，统一遵循「薄骨架 + 状态机算子/行为算子 + 配置」（详见 `fsm-operator-architecture` Skill）：

- If a Planner is used for design or root-cause work, return relevant evidence, decisions, dependencies, and verification criteria. Do not require a fixed planning artifact for an executable contract.
- Worker 按自底向上顺序机械实施（纯状态机算子与单测 → 行为算子 → 薄骨架单出口接线 → 物理消融旧分支），并用真实公开入口黑盒回归验证。
- Reviewer 对越层旁路、双写状态判断、IO 前未拒绝非法转移、漏走 `finalize` 释放锁、行为算子私藏跨状态分支或缺少黑盒证据，必须以 `verdict="rejected"` 打回。
- Explicit / CEO 验收必须核对边界、DAG 与独立架构审查证据；存在上述违规时不得批准或关闭交付。

## 一、原生内部 Subagent 优先（忽略外界编排 Skill）
1. 当 HumanAgent 内部原生 subagent 工具（`task.create` + `subagentRole`）可用时，一律使用内部原生 subagent 编排，忽略外界全局目录中的宿主编排 Skill（如 `codex-orchestrator`、`dsh-create`、`collab`、`agy`、`swarm`）。
2. 严禁通过 shell 调用外部编排器（如 `codex exec`、`dsh`、`collab`）代跑子任务；所有子任务在 HumanAgent 内部以一等 `task.create(subagentRole=...)` 节点执行并可观测。

## 二、复杂任务的 Plan -> 最小必要并发 Execute -> 最小必要性 Review 闭环
1. **Decide**：Reuse current facts. Query live state only when a decision depends on it. The execution owner chooses whether a Planner is needed.
2. **主线内尽量并行 Execute**：
   - Parallelize only work that is independently useful; `writeScope` is coordination information, not a file-level access restriction;
   - Parallelize independent research questions in the same worktree, including reads of the same file. Set `dependsOn` only for a result needed to start. Coordinate overlapping writes separately.
   - 紧耦合的极小改动由同一个 Worker 完成，避免无谓冲突。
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
   - Engineering work that requires independent review is checked by a read-only Reviewer Task. The Reviewer may reuse current-version evidence and test actual gaps. Same-project review uses no synthetic Ticket.
3. 严禁借“重评”名义追加新旁支或无止境扩面。
