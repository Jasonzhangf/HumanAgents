# HumanAgent

器官式长程 Harness：每轮开始从 checkpoint recall 恢复，每轮结束以 checkpoint completion 收拢；后台器官持续承担恢复责任，前台显意识立即暴露错误。

## 当前状态

`MVP-IMPLEMENTATION`（2026-09-15）。已具备独立的启动/config/session 链、带
checkpoint 的本地编译链、真实单 DSH Agent 和 UI Provider Loop：DSH stdio
session、真实只读工具、RCC 4444 provider、同一 session continuation、
stop/settle、crash recovery、Runtime API、SSE、真实 Projection 和 UI stop
收拢已接通；两个候选已进入 main，production release 尚未完成。

## 核心决定

高层拥有自己的领域模型和 Organ Journal。HumanAgent 以 Cordis Host 组装固定 Harness Kernel 和可替换模块；Agent 通过统一的 Template + Driver + Runtime 抽象执行。DSH 只是一个可替换的 Agent/Execution provider，通过 `ExecutionRuntimePort` 接入，负责具体模型/工具执行和 DSH 原生 session 证据，但不拥有 HumanAgent 的任务状态、checkpoint 或恢复语义。

Memory 由用户可交互的 Memory Interaction Surface、后台 Memory Operations Backend 和受 Harness 控制的 Agent Context Injection 接口组成。Index 是可重建的查询投影，不是状态真源；基础检索、比较和按来源 inspect 不要求 AI 对话。

UI 采用同一边界：HumanAgent 自己拥有 Organ Console、状态投影和控制操作；DSH WebUI 不作为整套产品壳复用，只在版本和 license 证据通过后选择性复用纯视觉 primitives。

阅读顺序：

1. [初始报告](docs/initial-report.md)
2. [MVP → Milestone 1/2/3 计划](docs/goals/mvp-to-milestones.md)
3. [器官运行时架构](docs/architecture/organ-runtime.md)
4. [Agent 流程](docs/architecture/agent-flows.md)
5. [Agent 模板系统](docs/architecture/agent-templates.md)
6. [宿主、启动和 Cordis 插件化](docs/architecture/host-and-cordis.md)
7. [Memory System](docs/architecture/memory-system.md)
8. [生命周期与故障归属](docs/architecture/lifecycle-and-failure-ownership.md)
9. [DSH 基线与 Milestone 1 适配准备](docs/architecture/dsh-baseline.md)
10. [Context Events 事件统一抽象](docs/architecture/context-events.md)
11. [Context Assembly and Cache Optimization Architecture](docs/architecture/context-assembly-and-cache-optimization.md)
12. [项目规则](AGENTS.md)

## 当前收口

DSH 源码基线锁定到上游
`master@0d1f50007f9bca3f52b06e1c3074fa14d5fb0720`，并使用 clean detached
worktree 验证 commit/tree、源码 patch、真实 RCC 和真实 DSH 同入口。单 DSH
Agent candidate `287a2f61cdfac79d321166b201a36b438d9d374b` 已通过独立 review
（PASS，P0/P1 = 0）并入 main。候选绑定的 receipts、gate manifest、HumanAgent
checkpoint、DSH session log 和 UI 截图见
[`docs/evidence/real-single-dsh-agent/`](docs/evidence/real-single-dsh-agent/)，
计划见
[`docs/goals/real-single-dsh-agent-plan.md`](docs/goals/real-single-dsh-agent-plan.md)。

UI Provider Loop 已接入 Runtime API、fake/RCC provider、SSE projection 和标准
stop 收拢；`56840b3d62d1d9db943e4d5376ff3febe99d979c` 已通过独立 review
（PASS，P0/P1 = 0），当前证据和计划见
[`docs/evidence/ui-provider-loop/`](docs/evidence/ui-provider-loop/) 与
[`docs/goals/ui-provider-loop-goal.md`](docs/goals/ui-provider-loop-goal.md)。
两个候选均尚未形成 production release。

## 目录与架构概览

生产推理与运行时内核位于原生 Rust workspace `crates/ha-*`；WebUI 是 `docs/ui/` 下的原生 ES Module 呈现层，仅消费 server API projection。Cargo workspace、模块职责、单入口、允许依赖与禁止依赖的完整清单见 [模块图与依赖方向](docs/architecture/module-map.md)。

```text
crates/
  ha-types/        领域值、身份、状态与错误契约
  ha-compile-gate/ 编译期门禁共享扫描原语
  ha-config/       配置 schema、loader、prompt 与工具白名单
  ha-store/        Organ Journal、checkpoint 与 snapshot 持久化
  ha-operators/    runtime 调用的纯算子、code_intel/ 与显式副作用算子
  ha-runtime/      KernelRuntime、dispatch、turn、任务生命周期、patrol 与边缘服务
  ha-server/       humanagent-rs、HTTP/SSE、routes、daemon 与 node proxy

docs/ui/
  api/             daemon HTTP/SSE transport 与 node pool
  state/           共享状态与选择规则
  operators/       状态投影、任务树与显示算子
  components/      可复用组件与 modal
  views/           页面与会话视图
  events/          用户事件与控制请求
  dom-events.js    DOM event registration facade
  app.js           顶层组合根与启动入口

clients/           macOS、Android、HarmonyOS 原生外壳与共享 native bridge
contracts/         跨层协议资源
docs/              架构、目标、验收与证据
scripts/           构建、DAG 校验、CI 与部署脚本
tests/             Rust、release gate 与真实入口验收
```

`~/.humanagent` 是运行时数据、配置、session 与已部署 UI 的唯一 root；开发仓库只承载源码、文档和测试。当前运行入口、启动方式和受影响的验收命令见下文。

Web 没有单独的壳工程：浏览器直接加载 `humanagent-rs` 托管的 `docs/ui/`。macOS 和 Android 原生外壳加载同一 UI，并分别注入自己的 `window.__HA_CLIENT_BOOTSTRAP__`。

## 本地构建与运行

构建原生二进制，并明确把源码中的 WebUI 指给 Daemon：

```sh
cargo build --release --bin humanagent-rs
HUMANAGENT_UI_ROOT="$PWD/docs/ui" ./target/release/humanagent-rs serve
```

`serve` 输出实际监听地址；二进制本身不内嵌 UI，未设置 `--ui-root` 或
`HUMANAGENT_UI_ROOT` 时会查找 `~/.humanagent/ui`。默认数据 root 是 `~/.humanagent`，默认端口是
`10086`，默认监听 `127.0.0.1`。可用 `--port`、`--host`、`--data-root`、
`--ui-root` 与 `--provider` 覆盖。非 fake 模式通过 `--rcc-url` 或在
`~/.humanagent/config.toml` 的 `[provider] baseUrl` 指定 RCC 地址，例如
`http://127.0.0.1:4444`。RCC 失败会显式投影 owner 和 next action，不会回退到
fake。

RCC 是透明代理。当前验收覆盖 `responses -> /v1/responses` 和
`openai -> /v1/chat/completions`；`anthropic -> /v1/messages` 保留入口能力，但
不属于当前 UI Provider Loop 验收范围。`providerId` 是 HumanAgent 本地
binding / 入口标签，不代表 RCC 最终上游身份，也不会作为 route selector 写入
请求体。

常用命令：

```sh
./target/release/humanagent-rs doctor
./target/release/humanagent-rs serve --rcc-url http://127.0.0.1:4444
./target/release/humanagent-rs projects
./target/release/humanagent-rs status --project <project>
./target/release/humanagent-rs history --project <project>
```

需要常驻运行时，使用 Daemon 正式生命周期入口：

```sh
./target/release/humanagent-rs daemon install
./target/release/humanagent-rs daemon status
./target/release/humanagent-rs daemon restart
```

`daemon install` 会注册当前平台的用户服务并启动 `serve`；命令返回的 JSON
包含二进制、健康状态与 permissions setup URL。运行时日志位于
`~/.humanagent/humanagent-rs.log` 和 `~/.humanagent/daemon.err.log`。

## 验证

Rust 与 WebUI 的开发、发布门禁使用：

```sh
pnpm run test:rust
pnpm run test:gates
pnpm run test:quality
pnpm run test:chip-docs-drift
appsdk verify .
pnpm run test:ui:syntax
pnpm run verify:self-proof
pnpm run e2e:ui:v2
```

`pnpm run ci:full` 按顺序执行以上完整链路；`pnpm run ci` 按改动文件选择受影响的
Rust crate、门禁、UI、平台构建和实证验收，没有受影响模块时会明确跳过。
`verify:self-proof` 通过 `verify-humanagent.sh` 完成隔离实例的
Launch -> Doctor -> Drive -> Evidence -> Cleanup。`e2e:ui:v2`（`e2e:mia:rust`
为兼容别名）使用独立临时数据目录和 `serve --provider fake --port 0` 启动真实
Rust 入口，打开 `/v2/` WASM 壳层提交聊天并核对真实结案卡与普通进度消息的渲染
门禁；fake 仅供内部测试，不属于普通用户运行模式。`pnpm run verify:empirical`
一次跑完 self-proof 与 e2e:ui:v2。局部开发按受影响行为选测，已有有效结果直接复用。
