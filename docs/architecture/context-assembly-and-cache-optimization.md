# Context Assembly and Cache Optimization Architecture

Status: `FINAL / ARCHITECTURE-SPEC-V1`

本文档定义 HumanAgent 在长程器官式推理循环中，单次 LLM 请求的上下文装配（Context Assembly）架构、9层上下文逐层解剖、Prompt Cache 架构与稳定性不变量、温缓存续接（`LiveTurnContext`）、Token 预算与膨胀治理，以及 7 类缓存掉落遥测归因（`CACHE_DROP_CAUSE_SPEC_TABLE`）。

---

## 1. 9 层上下文逐层解剖与源码 Owner

HumanAgent 在构建发往 LLM Provider（Anthropic / OpenAI / Responses）的请求时，将上下文严格划分为 9 个层次。从前缀（Static Prefix）到后缀（Dynamic Transient Tail），各层的组装顺序、缓存策略与唯一源码 Owner 如下：

| 层级 (Layer) | 语义与内容 | 稳定性 | 源码 Owner |
|---|---|---|---|
| **1. Tool Definitions** | 工具声明（名称、参数 schema、描述） | 静态（会话内不变） | `crates/ha-config/src/op_contract_table.rs` & `ha-operators/src/tool_ops/registry.rs` |
| **2. System Role Prompt** | 角色系统提示词（CEO / Explicit / Implicit / Worker 等角色边界与硬红线） | 静态（版本级不变） | `crates/ha-config/prompts/*.md` & `ha-config/src/lib.rs` |
| **3. Global/Project AGENTS + Skills** | 全局与项目级 `AGENTS.md` 规则、绑定技能与操作流水线 | 静态/半静态（项目生命周期内稳定） | `AGENTS.md`, `crates/ha-config/skills/` |
| **4. Memory** | 层 1 流式记忆、长期记忆索引与核心事实回溯 | 半静态（按检索 Query 注入） | `crates/ha-store`, `crates/ha-runtime/src/memory/` |
| **5. Persona** | 核心人格与语气规范（ASD-STE100 规范、自然语言风格） | 静态 | `crates/ha-config/prompts/` |
| **6. Directive** | 当前任务的目标、约束、验收标准与作业边界 | 任务级稳定（生命周期更新） | `crates/ha-runtime/src/task_lifecycle/` |
| **7. Checkpoints** | 历史 Checkpoint 摘要、已完成步骤与结构化进展历史（`HISTORY.recent`） | 稳定（按 Checkpoint 轮转追加） | `crates/ha-store`, `crates/ha-runtime/src/turn_loop/context.rs` |
| **8. Active** | 当前轮次的活跃用户输入、消息序列、Tool Calls 与 Tool Results | 动态（每轮更新） | `crates/ha-runtime/src/turn_loop/` |
| **9. Dynamic Notices & Transient Tail** | 动态警告、空响应提示（Nudge）、重试/错误瞬态尾巴 | 实时动态 | `crates/ha-operators/src/context_op/` |

---

## 2. Prompt Cache 架构与稳定性不变量

为了最大化利用 Anthropic 与 OpenAI Provider 的 Prompt Caching 能力，HumanAgent 强制执行以下架构不变量：

1. **Anthropic BP1–BP4 断点控制**：
   - **BP1**：在 `System Role Prompt` 与 `Tool Definitions` 结束处放置 `cache_control: { type: "ephemeral" }`。
   - **BP2**：在静态 `Persona`、`Memory` 索引与 `Skills` 结束处放置第二处断点。
   - **BP3**：在历史 `Checkpoints` 尾部、紧邻 `<latest-user-decisions>` 之前放置第三处断点。禁止在 BP3 之前插入任何动态区块。
   - **BP4**：跳过尾部的 `EMPTY_RESPONSE_NUDGE_TEXT` 或瞬态错误提示，确保高频动态尾巴不破坏前置缓存。
2. **OpenAI / Responses 前缀复用**：
   - 保持前 7 层（Tool Definitions 到 Checkpoints）的字节级严格对齐与确定性序列化顺序。
3. **压缩期工具保护**：
   - 在 `RotateCheckpoint` 步骤或上下文折叠时，**严禁清空 `request.tools` 或改变工具声明顺序**，防止因工具列表变更触发整段前缀缓存掉落。

---

## 3. 共享主会话温缓存续接与前缀锁定

对于共享主会话（Explicit/CEO），HumanAgent 引入 `LiveTurnContext` 温缓存续接与会话内前缀锁定设计：
- **`CachedLiveTurnContext`**：记录当前任务已消费的 `seen_journal_len` 与会话状态。
- **续接判定**：当同一任务在相邻轮次继续时，复用已缓存的前缀状态，仅追加当前轮次的增量 Journal 事实与 Active 消息。
- **前缀锁定**：避免因 `completion_boundary`、`Memory` 动态检索、`Persona`、`Skills` 或新增 Checkpoint 的微小变动导致整个前缀失效，确保主会话多轮交互享受高命中率缓存。

---

## 4. Token 预算与膨胀治理

1. **Tool Schema 精简规范**：
   - 精简 `OPERATION_CONTRACT_TABLE` 中冗长的工具描述与参数描述，删除重复举例与大段操作指南（详细工作流统一留在 Skills 中），削减 35%–50% 以上的工具定义 Token 体积。
2. **Checkpoint 窗口收敛**：
   - 严格收敛 `HISTORY.recent` 展开窗口（默认最近 8 轮），超期历史折叠为摘要 Checkpoint。
3. **工具输出分级截断与落盘指针**：
   - 工具输出（Tool Result）按类型实行分级截断上限（例如文本输出超过 4KB 自动截断并生成 `.ha-scratch/` 溢出落盘指针），防止大文件或海量日志直接撑爆上下文窗口。

---

## 5. 缓存掉落 7 类遥测归因与回归验证

系统内置纯表驱动的根因分类器（`CACHE_DROP_CAUSE_SPEC_TABLE`），精确追踪 7 类缓存掉落归因：
1. `TOOL_SCHEMA_MUTATED`：工具定义文本或顺序发生非预期变更。
2. `SYSTEM_PROMPT_VERSION_CHANGED`：系统提示词版本不一致。
3. `CHECKPOINT_INJECTED_EARLY`：动态内容插入到 BP3 之前。
4. `LIVE_TURN_CONTEXT_EXPIRED`：温缓存过期或会话重建。
5. `CONTEXT_WINDOW_OVERFLOW`：上下文超出预算触发截断/折叠。
6. `TRANSIENT_TAIL_POLLUTION`：动态尾巴污染前置缓存。
7. `PROVIDER_EVICTION_FALLBACK`：Provider 端缓存驱逐回退。

### 回归验证门禁
每次发布前必须运行 `cargo test -p ha-operators` 及 `appsdk verify .`，验证 Prompt Cache 字节对齐、断点命中率与工具 Schema 压缩指标全部达标。
