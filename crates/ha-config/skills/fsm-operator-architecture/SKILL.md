---
name: fsm-operator-architecture
description: "多状态业务对象与异步/推理循环的状态机算子化设计、新功能开发与重构方法：按「定 Object → 定状态与转移 → 定各状态/条件下的允许操作表（enabled_operations） → 交行为算子执行 → 薄骨架单出口收口」分层落地，统一前后端与恢复路径唯一真源，并以真实入口黑盒测试验收。"
---

# State-Machine Operator Architecture (FSM & Behavior Operators)

无论开发新 Feature、重构还是排障，凡涉及有状态对象均按五层逐层理清：「定 Object → 定状态与状态机算子 → 定各状态与条件下的允许 Operation（`enabled_operations`） → 定具体干活的行为算子（Behavior Operators） → 薄骨架单出口执行」，根治后端路由、恢复器、异步循环与前端按钮之间的规则漂移。

## 1. 适用边界与触发时机

- 适用：新功能开发、日常编码与存量重构中，任何拥有独立生命周期状态（尤其 3 个以上状态、多入口变更、恢复/重放逻辑或前端状态联动操作）的业务对象（Task / Ticket / Bug / Order / Session / Board / Inference Turn Loop）。
- 不适用：无状态纯变换、单次脚本、纯静态配置或简单透传查询（直接用单一行为算子处理，不为无状态逻辑强套状态机）。

## 2. 核心四件套契约（每个领域对象唯一一套）

每个核心对象在纯算子层（例如 `operators/fsm/<object>_fsm_op`）只保留一个唯一文件，严格隔离四个纯函数面：

1. 操作使能表：`enabled_<object>_operations(state, ctx) -> List<EnabledOp<Op>>`
   - 每条返回 `{ op, enabled, reason? }`。
   - 唯一回答「处于当前状态时，每个操作能否执行、不能执行的原因是什么」。
   - 同时驱动：后端入口门禁、API 投影字段（`availableOperations`）、前端按钮显隐与禁用态。
   - 前端严禁手写第二份状态数组判断（例如 `['stopped', 'failed'].includes(status)`），只消费 `isOpEnabled(obj, opName)`。

2. 状态转移裁决器：`evaluate_<object>_transition(state, op_or_target, ctx) -> Result<TransitionPlan, Refusal>`
   - 内部直接调用 `enabled_<object>_operations` 判定准入，严禁手写第二套条件分支。
   - 合法时返回确定的转移计划（目标状态、事件名、附带字段变更如清空旧结案说明或退避延迟）。
   - 非法时直接返回显式拒绝原因（错就错，严禁静默兜底或自动转换成替代流程）。
   - 校验必须发生在任何写盘、写日志、入队或外部调用之前，保证被拒操作零副作用。

3. 确定性事件折叠器：`apply_<object>_event` / `fold_<object>_journal`
   - 零 IO 纯函数：按事件流确定性折叠出最新状态快照与视图投影（如看板泳道 `boardLane`）。
   - 写盘留在运行时的唯一存储 owner，读/重放/投影统一复用纯折叠算子，消灭多副本漂移。

4. 行为算子与薄骨架执行器（Behavior Operators + Runtime Skeleton）
   - 行为算子（Behavior Operators）：每个获准执行的 `Op` 由单一职责的行为算子承接确定的 `TransitionPlan`，只负责执行具体计算或原子 IO/RPC/持久化副作用，绝不在内部私写第二套跨状态流转分支。
   - 薄骨架（Thin Skeleton）：只做四件事：读取当前快照 -> 调状态机算子纯裁决拿 `Plan`（被拒直接返回，零副作用） -> 按配置调度行为算子执行 IO 副作用 -> 汇聚到唯一 `finalize` 出口释放并发锁、落盘与广播更新。
   - 严禁在异步流程的多处 `return Err` 中散落手工清理锁或状态。

## 3. 分层实施顺序与硬红线

### 3.1 第一阶段：上层业务对象与 UI 管理面

- 严格区分语义互斥的入口：例如活跃态恢复（`resume`）与终态重开（`reopen`）拆成独立操作与独立 API 端点，状态机在两种状态下互斥使能。
- 看板/列表分桶由后端纯算子产出 `lane`（如 `classify_board_lane`），前端直接按 `lane` 分组。
- 重启恢复与队列准入归并到同一 `fsm/` 算子目录，保证重启恢复与在线执行遵守同一套终态不变量。

### 3.2 第二阶段：异步循环与模型推理面（三条硬红线）

1. 保护上游 Prompt KV Cache 前缀
   - 发给模型的 `tools` 清单必须在单轮（turn）入口由唯一工具策略算子（如 `resolve_turn_tool_policy`）固定一次，`messages` 严格只追加。
   - 严禁在单轮多步中途按状态动态增删 `tools` schema；角色/状态级工具权限门禁放在执行期授权算子（`authorize_turn_tool_calls`）统一拦截。
2. 保护请求/响应与 `tool_call_id` 强配对
   - 并行只读工具按原 `call_id` 顺序回填。
   - 遇到工具越权拒绝、运行中中止（`stop`）或转向（`steer`）时，必须为每个被拒或未执行的 `call_id` 补齐成对结果，杜绝下一次恢复请求触发 400 协议报错。
3. 单一收口漏斗（Single Finalize Funnel）
   - 退避等待中止、上游解析失败、空响应耗尽、契约违规失败、防空转熔断与正常完成，必须全部收口到唯一 `finalize` 出口释放 `active` 锁、清理取消句柄并持久化恢复上下文。

## 4. 新功能开发、重构与 Debug 落地 SOP

1. 理清 Object 与状态模型（或 Debug 四层二分定位）：
   - 新功能/重构：明确目标 Object、离散状态、合法迁移与各状态允许的 Operation（同步盘点待删除的野生状态判断与冗余包装）。
   - Debug：按「Object 折叠快照 → 状态机算子（`enabled_operations` / 转移裁决） → 行为算子 → 薄骨架 `finalize` 与配置」逐层二分锁定首次偏离点，严禁在下游打补丁。
2. 先落纯状态机算子与单测：编写或扩展 `enabled_*_operations(state, ctx)` 与 `evaluate_*_transition`，用零 IO 纯单测锁住全部合法边与非法边拒绝（断言零副作用）。
3. 实现行为算子并由薄骨架接线：将具体动作写入单一职责行为算子；后端入口、API 投影、恢复器与前端组件统一接回唯一状态机算子，物理删除外层散落的状态 if-else 与重复折叠副本，所有退出路径收口到唯一 `finalize`。
4. 真实公开入口黑盒验收（不可跳过）：启动真实 HTTP/CLI 入口与本地 Mock 外部依赖，至少覆盖以下 5 类场景：
   - 正常多步流转（含请求前缀/缓存稳定与成对回执校验）；
   - 瞬态异常重试与自动恢复留痕；
   - 契约违规显式失败且零静默兜底；
   - 越权操作在产生磁盘/外部副作用前被唯一策略算子拦截；
   - 运行中 `stop` 释放并发锁 -> 拒绝非法 `resume` -> 显式 `reopen` 正常完成。

## 5. Review 阻断清单（4 条必查）

1. 后端门禁、恢复器、API 投影与前端按钮是否共用唯一 `enabled_*_operations`（零第二份状态数组）？
2. 非法转移是否在任何写盘/入队/外呼之前拒绝并保证零副作用？
3. 异步/推理执行路径的所有异常与提前返回是否全部释放并发锁并汇聚到唯一 `finalize`？
4. 是否具备覆盖真实公开入口的黑盒回归用例，而非仅靠白盒单测放行？
