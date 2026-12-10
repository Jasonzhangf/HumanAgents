---
name: fsm-operator-architecture
description: "每项目标配唯一 table_engine 的表驱动 FSM 与行为算子架构规范：所有状态机先画图再填静态声明式迁移表（const TRANSITIONS），由统一操作 API 与前端纯查表渲染消费，Debug 优先查状态表，以最少代码消除规则漂移。"
---

# Table-Driven FSM Operator Architecture (每项目标配 Table Engine · 先画图再填表)

每个含状态的项目必须内置一个统一的零 IO `table_engine`（通用查表状态机引擎），尽量避免手写状态机 `if/match` 嵌套：
- 开发/重构：定 Object → 先画状态图再填静态声明式迁移表（`const TRANSITIONS`）→ 后端投影 `availableOperations` + 统一操作入口 `POST /api/op/{resource}/{id}` + 前端纯查表渲染（`op-table`）→ 单一职责行为算子 → 薄骨架单出口 `finalize`。
- Debug 优先查表：只要代码符合该标准，排障一律优先检查迁移表与使能表，再按 Object 折叠 → 行为算子 → 薄骨架 `finalize` 二分定位。

## 1. 适用边界

- 适用：拥有独立生命周期状态（尤其 3 个以上状态、多入口变更、恢复/重放逻辑或前端状态联动操作）的业务对象与异步/推理循环。
- 不适用：无状态纯变换、单次脚本、纯静态配置或简单透传查询（直接用单一行为算子，不强套状态机）。

## 2. 核心四件套契约（唯一真源）

每个核心对象在纯算子层（`operators/fsm/<object>_fsm_op`）只保留一个唯一文件：

1. 静态迁移表 + 通用 `table_engine`（零 IO）：
   - 先画图，再填表：`const TRANSITIONS: &[TransitionRule<State, Op>] = &[...];`
   - 由共享 `table_engine` 统一驱动：`table_enabled_operations`（输出 `availableOperations`）、`table_evaluate_transition`（返回 `Result<TransitionPlan, Refusal>`）与零分配断言 `is_<object>_op_enabled`。
   - 未知状态（`Unknown`）与未声明边必须 Fail-Closed 在任何写盘/入队/外呼之前拒绝（零副作用，错就错，严禁空 `_ => {}` 与静默兜底）。
2. 统一操作入口与前端纯查表渲染：
   - 后端动作收敛到统一分发入口（如 `POST /api/op/{resource}/{id}`），消除按操作逐个复制 handler/client 的样板。
   - 前端（如 `op-table.js`）仅维护静态展示映射表（`OP_UI_META` / `STATUS_META`）与通用渲染器（`renderOpButtons` / `resolveStatusMeta` / `isOpEnabled`），严禁前端手写第二份状态数组判断。
3. 确定性事件折叠器（`apply_<object>_event` / `fold_<object>_journal`）：
   - 零 IO 纯函数折叠快照与视图分桶（如 `classify_board_lane`）；写盘留在唯一存储 owner，读/重放/投影共享同一折叠算子。
4. 行为算子与薄骨架单出口：
   - 行为算子：承接获准的 `TransitionPlan`，只做单一职责计算或原子 IO/RPC，绝不私藏跨状态分支。
   - 薄骨架：外部信任边界一次校验 → `table_engine` 纯裁决 → 行为算子执行 → 唯一 `finalize` 出口释放并发锁、落盘与广播。

## 3. 异步与推理循环三条硬红线

1. 保护 KV Cache 前缀：单轮 `tools` 清单在入口固定一次，`messages` 严格只追加；权限门禁放在执行期授权算子。
2. 保护 `tool_call_id` 强配对：并行只读工具按原 `call_id` 顺序回填；越权拒绝、`stop` 或 `steer` 时补齐所有未执行 `call_id` 回执。
3. 单一收口漏斗（Single Finalize Funnel）：所有正常、异常、超时与取消分支必须汇聚到唯一 `finalize` 释放锁与句柄。

## 4. 开发与 Debug 落地 SOP

1. 开发/重构：定 Object → 画状态图并填 `const TRANSITIONS`（写零 IO 查表单测锁合法边与非法边零副作用）→ 写行为算子并接入薄骨架/统一 API/前端 `op-table` → 物理删除旧野生状态分支与重复包装 → 真实公开入口黑盒验收。
2. Debug（优先查表）：先查 `const TRANSITIONS` 与 `enabled_operations` 确认状态边和守卫是否正确，排查是否存在绕表野生判断 → 再依次二分定位 Object 折叠 → 行为算子 → 薄骨架 `finalize` / 配置，严禁在下游打补丁。

## 5. Review 与审计阻断清单（必须附「建议实现」）

1. 双重实现或手写状态机：是否未复用 `table_engine` / 静态迁移表，或在 handler、恢复器、前端残留第二份状态判断？
2. 未授权 Fallback / 防御性冗余：是否在表裁决前产生副作用，或在内部通道写了静默兜底/吞错/重复判空？
3. 硬编码：业务规则、路径/端口/状态魔法字符串是否未外置到静态表/类型枚举/配置？
4. 单出口与真实黑盒验收：是否漏走唯一 `finalize`，或缺少真实公开入口黑盒回归？
5. 建议实现硬要求：每条缺陷必须附 `file:line` 锚点、目标唯一表/算子替换方案与需物理删除的旧代码。
