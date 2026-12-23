---
name: concurrent-dag-scheduling
description: HumanAgent 隐式 Leader 按任务清晰度匹配调查深度，优先 Layer 1 MVP 直派快路径，按真实依赖并发调度并完成按层独立审查。
disable-model-invocation: true
user-invocable: true
---

# Concurrent DAG Scheduling

## 零、全链路并发协议（按清晰度分流：直派快路径 vs 最小探索 → 实施 → 按层验收）

内置角色规则与本协议**严格高于**工作区说明。Leader 仅做 1–2 次快速路径定位，**按任务清晰度动态匹配调查深度，不搞一刀切的前置大调研**，只在真实数据或写冲突迫使串行时才加 `dependsOn`：

1. **按清晰度分流（零前置大调研快路径 vs 最小解阻只读扇出）**：
   - **目标已明确（默认 Layer 1 快路径）**：小任务、follow-up 或目标文件与改法已明确的 `Layer 1 Core MVP`，**跳过前置只读调研波次**，直接用 `swarm.spawn(role="worker", ...)` 派出 1 个聚焦 Author Worker（或多模块无冲突 `shards`）一口气完成修改与核心测试。
   - **存在阻塞动工的未决设计决策**：仅针对做出当前决策所需的**最小缺失事实**，拆分为 2–5 个互不重叠的只读切片并发派出（`deliveryOutcome="investigated_only"`，多个 Worker 可并行读取同一文件），且**严禁在调研未完成前投机预入队实施 Worker**。
2. **紧凑四要素层合同与 `Re-plan if`（替代冗长防御清单）**：
   - Leader 是唯一 Coordinator（无独立 `Planner` 角色）。派发给每个 Worker 的合同只写清四件事：① 当前层（`Layer 1 MVP` / `Layer 2 Polish`）要改的文件与目标行为、② 唯一核心验活命令、③ 2–3 条硬停手交回条件（`Re-plan if`：连续失败 2 次 / 前提不成立 / 触碰越界设计决策）、④ 本层明确不做并延后到 Layer 2 的项（也不在合同里啰嗦教模型如何调基础工具）。
3. **Author 共享工作树并行写与按波次实时派发（Just-In-Time Wave Dispatch）**：
   - 在同一共享工作树 `workspaceCwd` 下，同一轮内用 `shards` 或批量 `swarm.spawn` 一次性派出全部当前就绪且 `writeScope` 无冲突的切片。
   - **支持中途变更与动态任务图三阶策略（首选纠偏、次选改图、最后停止）**：
     1. **首选纠偏（Steering）**：需求中途变化时，先评估在途 Worker 能否原地调整，优先用 `swarm.send(taskId, message, deliveryMode="steer"|"queue")` 注入变更指令，保住已完成工作与 KV 缓存。
     2. **次选改图（Live DAG）**：清晰的新增下游验证/审查/后续切片可直接 `swarm.spawn(dependsOn=[active_task_id], ...)` 挂入队列（上游完成后由内核自动拉起）；已有排队/阻塞节点的依赖与指令用 `swarm.rewire` 动态调整（仍拒绝死上游与环依赖；接口完全未知时再等调研结果）。
     3. **最后停止（Last-Resort Stop）**：仅当纠偏与改图均无法挽救过时分支时，才用 `swarm.stop(taskId, reason, cascadeQueuedDependents?)` 干净止损并重新派发。

## 一、最小并发路径裁决表

| 已确认的工作性质 | 最小并发执行路径 |
| --- | --- |
| 目标明确的单点/紧凑 Layer 1 MVP | 零前置调研，直接 `swarm.spawn` 派 1 个 Author Worker 完成修改与测试验活 |
| 存在未决设计分支或多模块未知根因 | 仅对最小未知点并发扇出只读 Reader `worker`（不预入队实施 Worker）；拿回证据后实时扇出无冲突 Author 波次 |
| 有多个独立模块可立即并行改写 | 共享 `workspaceCwd`、按不重叠 `writeScope` 用 `shards` 一次性并发扇出；重叠修改交一个集成人 |
| 当前层已完成执行与核心测试验活 | 实时派发独立只读 `reviewer` 按当前层合同核验（Layer 1 核心通过且零硬红线违规即放行，边缘完善归入 Layer 2） |

## 二、按事件推进 DAG 与零轮询收口

- 复用已有证据与回执，按 ID 引用（`swarm.list` / `swarm.read` / `swarm.board`），不重复探索或整套重验；不以工具数量、任务数量或槽位使用量为门禁。
- 所有当前就绪工作派出后，立即以 `deliveryOutcome="handed_off"` 结束本轮释放 Runtime，靠子任务完成或 `Re-plan if` 事件唤醒推进下一波，严禁原地轮询或发送例行 ACK。

## 三、按层独立审查与责任交回

- 工程修改交付须经独立只读 `reviewer` 签发绑定最新 `deliveryVersion` 的 `ReviewReceipt`（`review.write_report` + `turn.end` 携带 `verdict` 与 `reportPath`）。
- Reviewer 按当前层合同验收：`Layer 1 MVP` 只要核心主路径有真实运行证据且满足 4 项唯一性架构硬底线即签 `verdict="ok"` 放行，非阻断完善建议列入报告 `Layer 2 Follow-ups`，避免因次要打磨项把核心交付卡死在首层。
- 同一层连续 10 轮驳回仍未收敛时立即熔断并携带完整阻塞证据逐级上交上级协调者（Implicit -> Explicit -> CEO；CEO 连续 10 轮仍未收敛时交人类裁决）。
