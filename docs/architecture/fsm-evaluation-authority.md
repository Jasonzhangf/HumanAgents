# FSM Evaluation Authority

Audit item **U8**（`docs/audits/2026-12-18-architecture-appsdk-conformance-audit.md`）要求先核对
AppSDK Table Engine v1 的 FSM 入口能力，再决定是否把手写迁移收敛到 `TableFsmSpec` / `transition`。
本文记录核对结果、唯一求值入口与门禁。

## 1. 能力核对（引擎源码同名 rev）

| API | 位置 | 语义 | 唯一性校验时机 |
|---|---|---|---|
| `TableFsmSpec::{enabled_operations,evaluate}` + `TableFsmDriver` | `routecodex-v3-fsm/src/lib.rs` | 单一 spec 同时产出「可用操作投影」和「执行结果」，两者共享 guard | 投影遍历 `rules`（每 op 一条），无 (state, op) 去重校验 |
| `transition(rows, state, op, facts)` | `routecodex-v3-fsm/src/table.rs` | 线性查找唯一 `(from, op)` 行，跑 guard，返回 `Option<to>` | 求值时 `find_rule` 检出重复边 → `TABLE_RULE_AMBIGUOUS` |
| `execute(steps, ctx, state)` | `routecodex-v3-fsm/src/table.rs` | 顺序执行 `Step` 函数指针链，`Break` 即终止 | 不涉及边唯一性 |
| `Ontology::transitions(name, rows) -> Transitions` | `dagpipe/src/ontology/index.rs` | 绑定期建立 `(state, action) -> &TransitionRule` 索引；`transition()` 命中即跑 guard | **绑定期**建索引，重复边在 `expect(...)` 处直接绑定失败 |

结论：`appsdk_table_engine::transition` 与项目现用的 `pipeline_runtime::ontology::Transitions::transition`
是同一语义的两个入口，而 Ontology 版本把唯一性校验提前到绑定期（构造即失败），比运行期线性扫描更强；
`TableFsmSpec` 是"投影 + 执行"合一的另一种声明形态，但与 Ontology 表不共享声明。

## 2. 现状盘点（本次核对实测）

- 生产代码中 `TableFsmSpec` / `appsdk_table_engine::transition` / `appsdk_table_engine::execute`：**0 处**。
- 生产代码中 Ontology 迁移表：`ha_ontology()` 26 处、`ontology_enabled_operations` / `ontology_evaluate_transition` 24 处引用，
  覆盖 `circuit_fsm_op`、`task_fsm_op`、`ticket_fsm_op`、`turn_fsm_op`、`design_fsm_op`、`bug_fsm_op` 等对象。
- `TableFsmSpec` / `transition` / `execute` 只出现在 `crates/ha-operators/tests/table_binding.rs`，
  作为引擎绑定兼容性验证的消费方。

## 3. 决策

1. **生产 FSM 唯一求值入口 = `pipeline_runtime::ontology::Transitions`**（经 `fsm::table_engine` 的
   `ontology_enabled_operations` / `ontology_evaluate_transition` / `ontology_is_op_enabled` 薄封装）。
   理由：绑定期唯一性校验 + 投影/执行共享同一张表 + 已是现网唯一形态。
2. **决策表求值 = `appsdk_table_engine::{decide, find_rule, authorize}`**（`Mode::{Unique,Ordered,All}`）。
3. **不引入第二套 FSM 声明**：`TableFsmSpec`、`appsdk_table_engine::transition`、`appsdk_table_engine::execute`
   不得进入任何 crate 的 `src/`。它们仍作为引擎公开 API 由 `tests/table_binding.rs` 验证绑定可用，
   但一旦生产代码同时存在 Ontology 声明与 `TableFsmSpec` 声明，就会出现"两个 spec、两套 guard"的双写状态机，
   违反项目"严禁双写状态机"红线。
4. 该约束由编译门 `ha-operators` **G8** 机械强制（`crates/ha-operators/build.rs`），并有
   `crates/ha-runtime/tests/compile_gate_contract.rs` 的正负用例覆盖。

## 4. 后续若要采用 `TableFsmSpec`

必须先做一次性迁移而不是并存：选一个对象，先在 `appsdk` 侧确认 `TableFsmSpec` 能表达该对象全部
`(state, op, guard, plan)`，再把该对象的 Ontology 声明与 `ha_ontology()` 绑定同批删除，并在同一提交内
替换其 `enabled_operations` 投影消费点，最后加断言"该对象不再存在于 `ha_ontology()`"。在此之前，
G8 会拒绝任何 `TableFsmSpec` 生产落地。