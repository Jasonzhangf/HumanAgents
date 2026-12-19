# HumanAgent 原子语义与唯一边界审计

审计基准：`origin/main@820e1e7222ee283e9fdc2d60edcbfeb2dc33ba14`。范围：Rust runtime / store / dispatch，重点跟踪 Task、Ticket、Bug、定时器和 checkpoint 回退。基准是已提交源码，不是本机运行版本。未运行生产实例、未注入故障、未改实现或重启。下文“源码成立”指入口和分支可由该提交证实；用户影响与时序仍须在隔离环境复现。

## 审计判据与结论

唯一入口不是只允许一个 HTTP 路由。CLI、UI、内部工具可以分别适配，但必须在同一个领域命令收口；状态投影只消费已提交结果，不反向写真源。唯一出口也不是只能返回一种结果，而是成功、拒绝、重放、待恢复都从同一个 owner 按同一个契约结算。一个物理文件只有一个模块写，不代表其中每项状态迁移只有一个合法写入点。

| 语义 | 应有 owner 与收口 | 实际缺口 |
|---|---|---|
| Ticket 完成/退回 | runtime Ticket 终态命令；一次终态迁移，Bug/回交有可追踪结果 | 通用更新能写终态；正规结案也可能重复结算 |
| Ticket 建立及派工 | Ticket admission 决定身份和持久责任；Task owner 串行承接操作 | ID 分配和 Ticket 提交分离，Task 可能先启动 |
| Timer 到期 | Timer 识别同一 ID/代次，Task owner 持久接收恢复意图 | 命令接受、投递、删除、对外 fired 可以互相矛盾 |
| Checkpoint 回退 | 单一已验证的活动 head；失败轮仅留侧枝 | 已回执 committed，但 Journal 折叠和下一轮推理不切活动谱系 |

四项均为建议 P1；这是负责人的登记/去重优先级建议，不表示已确认的生产事故。

## HA-A01 · Ticket 终态可从通用更新旁路写入，重试也未证明幂等

**约束。** 根 `AGENTS.md` 的 Bug/Ticket/Task/Board 本体条款要求主、子票的关闭经单一出口，由该出口写终态、处理关联 Bug 并广播。推理工具只应观察该已接受决策，不能自己决定终态。

**证据与因果。**

1. `crates/ha-runtime/src/dispatch/ticket_bug.rs:336–349` 的 `ticket.update` 将传入 status 解析为完整 `TicketStatus`，直接交给 `update_structured_ticket`。工具 schema `crates/ha-operators/src/tool_ops/registry.rs:325–336` 只向模型公布 open/triaged/in_progress，但不能替代内核的运行时限制。同一分发文件 `:353–394` 的 `ticket.resolve/reject` 则走结果及审查门禁。
2. `crates/ha-runtime/src/tickets.rs:545–580` 允许序列化状态并持久化 `ticket.updated`；折叠器 `:36–50` 采用该状态，并可用 note 更新结果。该路径会广播更新，但不进入 `:612–731,735+` 的终态命令和 Bug／发起方交回路径。能形成“票面已关闭，但没有从关闭 owner 出口交出结果”的组合。
3. 该终态不是可靠的可恢复“半完成”。协调器 `tickets.rs:924–930` 看到终态会跳票；不应把其他全局 Bug 协调误当成发起方回调补偿。正式关闭同样只查存在性就 append（`:626–645`），未见此处拒绝旧代次／已终态；Bug 更新错误被忽略（`:697–705,715–723`）。具体重复回调与故障影响仍须隔离验证。

**建议归属。** `tickets.rs` 保有唯一终态入口和审查契约；常规编辑类别在类型上不携带终态。Ticket 已完成但派生效果未完成时，必须是可从同一提交恢复的状态，不允许通用协调器用另一个写口“修票”。

**验收。** 在隔离 daemon 从真实 task/tool 入口建立未通过审查的活票并关联 Bug，分别提交 `ticket.update(status=resolved|rejected)`、正规空 summary、正规通过审查的关闭；前两种不改终态或账本。合法关闭重放同一动作、并发解决与退回时只产生一条权威终态、一项匹配的回交语义，旧代不改新状态。注入关联 Bug 写失败后，重启正确补齐或显式保留待恢复。

## HA-A02 · Ticket 接单与 Task 执行发布顺序倒置

**证据与因果。**

1. `crates/ha-runtime/src/tickets.rs:97–151` 以账本最大序号 + 1 分配 Ticket ID；`:349–359,405–408` 查重和领取 ID 与 `:506–513` 写 `ticket.created` 是事实上的多个步骤。源码未见锁覆盖这些跨步骤的操作；物理 append 的串行不保护同一序号的领取。
2. 有自动派工的路径在 `:446–465,485–503` 创建／复用并入队，才写 `ticket.created`。独立 Task 持久化、通知、入队在 `crates/ha-runtime/src/task_lifecycle/create.rs:387–405`；因此 Task 已可运行时，Ticket 持久写还可能失败并向调用者返回错误。反向场景中，自动建 Task 的失败可能不阻止 Ticket 提交。Bug 更新与新票通知结果也不是成功出口的前置（`tickets.rs:515–541`）。
3. 同一分配域不同标题可跨过标题去重并取得同一序号；若发生，`tickets.rs:30–34` 同 key 的创建投影会覆盖前记录。是否能在安装态复现取决于请求调度；隔离并发是必要证据，不据此宣称线上记录丢失。

**建议归属。** 先由 Ticket admission 原子保留身份、幂等键和应完成的派工责任，再由 Task owner 按同一动作身份兑现；若存储不支持跨账本交易，则保持单一权威收据与可重放待办，而非用两个独立“成功”拼接。通知是投影，不发明新的 Ticket 身份。

**验收。** 同一分配域并发两张不同标题的票，两者只可获得不同 ID 或明确冲突；同一动作的标题重试不能生成第二个 Task。分别在 Ticket 提交前、提交后/Task 持久化前、Task 入队前注入失败并重启。预期为无提交无孤儿，或已提交、可追责且恰一次派工；不允许 2xx 的开放票无 owner，也不允许报错后已有未绑定 Task 执行。

## HA-A03 · Timer 的“接受”与“到期完成”均没有可靠的语义提交点

**证据与因果。**

1. `crates/ha-runtime/src/patrol_timer_runtime/timers.rs:14–28,172–202`：先改内存，再取全表快照并保存；失败只写 stderr，调用者仍拿到 TimerScheduleRecord，且进程内仍会启动 timer。 `crates/ha-store/src/document.rs:20–38` 的文档锁只覆盖物理写，不对锁外已获取快照排序；较旧快照在晚到锁时可以覆盖较新已确认状态。
2. `timers.rs:94–105` 忙时推迟；`:110–115,128–149` 的通讯、两条 Journal 写入及入队均可失败，结果均被丢弃；`:152–166` 却无条件移除、尝试保存并广播 `timer.fired`。若副作用成功但删除落盘失败，重启也可能重放已做过的副作用。单一 `timerId` 出现在通知文字，不等于结构化去重凭据。
3. 这里不重报已调整的“忙等前就删 timer”或“覆盖原 directive”：当前 `:94–105,128–141` 先等待并 append 输入。缺的是**提交被确认、恢复责任不断线**。独立的关闭任务边界在 `:76–92` 和 `:116–125` 检查；忙等后如状态已变，通用通知先于第二次任务检查，亦应进验收。

**建议归属。** 调度由 Timer owner 给出可持久验证的接受／失败；到期由一个 typed `timer due` 动作使 Task owner 接收，跨两个对象的状态变化可各有 owner，但跨层只通过稳定动作 ID 幂等协调；终态区分 delivered、cancelled、pending/retry，不靠字符串查重。不允许读投影负责补发。

**验收。** 用隔离 data root 注册、同 holder/task 替换、并发不同任务；旧快照不得覆盖成功响应。分别注入保存失败、通信失败、输入 append 失败、入队失败、完成后 timer 清理失败，然后重启核对：已接受 timer 不消失，一次到期最多产生一次有效恢复，原 directive、timer ID 和 reason 保持一致；在忙等期间关闭任务，最终不唤醒，且没有错误的 fired 证明。

## HA-A04 · Rollback 记录了失败枝，但没有迁移活动 checkpoint 与推理上下文

**违反用户已定义语义。** 回退前的失败轮保留为 side；下一轮必须从明确选中的有效 checkpoint 推理，不能把已放弃的分支继续塞入主线。记录父 ID 不是执行回退。

**证据与因果。** `crates/ha-runtime/src/dispatch/task/close_turn.rs:265–305` 接受 `rollbackToCheckpointId`，回退路径把它当作 `parentCheckpointId` 写到 `checkpoint.rollback`，这段未验证同任务可达祖先；`:434–439` 回 `committed:true`。`crates/ha-store/src/snapshot.rs:543–553` 仅建立 `FailedAttempt`，不更新活动 checkpoint；正常提交 `:484–489` 才更新 head/resume。`crates/ha-runtime/src/turn_loop/context.rs:99–139,183–211` 又分两条：同 holder 的 live resume 没见 rollback 代次门禁；fresh 使用整个 `snap.checkpoints`，未按选定祖先筛选。已有 `crates/ha-runtime/tests/ontology_gates.rs:208–230` 只验证侧枝标记，不看下一轮实际输入。

**可区分复现。** 先接受 A 和 B，C 失败并指明回到 A。当前源码能留下 C 的标签，却未切活动 head，fresh 仍可能含 B；取一个未知或跨任务 ID 作为负对照。默认“回到最后一次已接受 checkpoint”不够做测试，它不能区分“正确回退”与“始终沿用最后 checkpoint”。

**建议与验收。** 唯一 rollback 提交同时验证同任务祖先、记录失败 live term 引用、更新活动 head/上下文代次；历史仍可用明确的 side lookup 查询。用同 holder fake provider 实际抓取下一轮请求和重启后的第一轮：原 directive 保留，主线只有 A 的合法祖先，不含已放弃的 B/C；未知/跨任务目标不写事件、不切 head。重复相同动作无第二次迁移。先复用已有回退缺陷单（如存在），不要另立重叠 Task 状态 writer 票。

## 去重和后续

- 已在本机 Bug 查询中看见 `BUG-proj-787818a8-0019`（持久化 owner／部分吞错）及 `-0037`（HTTP 深度审计编排错层）为 resolved。它们不可当成本报告四项的生产验证；负责人需要用 Bug 正式入口查完整记录并逐项决定复用或新建。
- 独立检查 PR #9 当时的候选 `d29ee542cd8fbed5339eb710746ce0146575d918` 与其共同基点 `59fd530517c154bcf88ff40cc8e25cf7c4495812`：它聚焦 Task 状态 writer，改变部分读取／hydrate 和关联流程；Ticket 通用终态、创建顺序和 Timer 忽略投递结果的关键路径并未在该 diff 收口。不重报既有 Task 唯一 writer 工作；另核 PR #10 当时的候选 `40812592456a736d75efa4113d5e43833c64e366` 属 BUG-0040（Task update 身份与 directive），不改动 Ticket/Timer 入口；回退仍以活动谱系是否真的切换为验收，不与 Task writer 合并计算。若主线已前进，先在新 HEAD 复核各路径。
- 建议先封 HA-A01 的终态旁路和结算语义，再在 HA-A02 / HA-A03 各自 owner 收口并补真实入口、故障恢复和重放验证。无需为“唯一接口”另外制造一个通用编排层或给每个调用点打补丁。
- 只请负责人登记或关联现有票并回传编号；不授权修复、合并、发布、重启或生产故障注入。
