# HumanAgent 可升级能力审计与方向建议（2026-12-27）

- 审计性质：只读审计（未改动任何源码或运行时状态）
- 审计基准：`main` @ `40154b898`（`/Volumes/extension/code/humanagent`）
- 证据来源：`~/.humanagent` 与 `/Volumes/extension/offload/humanagent/tasks`（2,057 个任务 WAL journal）、`~/.humanagent/logs/errors/index.jsonl`、`~/.humanagent/stats/usage.jsonl`（163,051 条）、`~/.nn-node`（nn-code / nn-browser 现场）、源码静态核对

## 1. 审计口径

全部数字来自可复算的原始日志，不引用二手结论：

| 口径 | 样本 | 来源 |
| --- | --- | --- |
| 工具调用结构 | 全部 2,057 个任务，155,335 次 tool.call | offload `task-*/journal.jsonl` |
| 近期行为 | 最近 300 个 / 最近 100 个 / 最近 40 个任务 | 同上（按 mtime 排序） |
| 工具返回体量 | 最近 40 个任务 16.42M 字符 | 同上 tool.result |
| 失败面 | 最近 7 天 90 条 error 索引 + 669 次 task.closed | `logs/errors/index.jsonl` |
| 上下文成本 | 163,051 次模型调用 | `stats/usage.jsonl` |

## 2. 能力盘点（按可升级性排序）

### 2.1 代码智能（`code.*`，唯一 owner `crates/ha-operators/src/code_intel/`）

现状：

- 实现体量 1,832 行（`engine/{index,symbols,calls_flow}.rs`），子命令 search / symbols / calls / value-flow / query。
- 语言表 `CODE_INTEL_LANG_SPEC_TABLE` 仅 4 种代码语言（TsJs / Rust / Python / Cpp）+ Markdown / Text；仓库内 Swift 49 个文件、Kotlin / Java / Go 一律不覆盖。
- 检索是**大小写不敏感子串**（`search_text` → `to_ascii_lowercase().contains()`），**无正则**。
- **无索引**：每次调用 `collect_files` 全树重扫，硬上限 `MAX_SCANNED_DIRS=5_000` / `MAX_COLLECTED_FILES=15_000` / `MAX_SCAN_SECS=15`（`index.rs:61-63`）。
- 实测延迟（最近 300 任务 journal）：p50 14 ms、p95 2.7 s、max 19.4 s；历史 `logs/code-intel.jsonl`（12-03~12-05）p99 8.2 s，出现单次 1,425,611 ms。

份额：

| 指标 | 数值 |
| --- | --- |
| `code.*` 占全部工具调用 | 2,491 / 155,335 = **1.60%**（code.search 2,275、code.symbols 103、code.query 89、code.calls 18、code.value_flow 6、code.op 0） |
| 最近 300 任务 | exec_command 10,925 次 vs `code.*` 102 次 = **0.66%** |
| exec_command 占全部工具调用 | 83,280 / 155,335 = **53.6%** |
| 最近 40 任务 exec_command 形态 | 4,197 次中 78% 用到 cat/sed/head/tail，25% 用到 grep，8.5% 用到 rg |

结论：编程是主方向，但代码检索实际走的是 shell，内建代码智能只承担 1.6% 的调用。

### 2.2 上下文成本（与 2.1 同源）

- 最近 40 个任务工具返回 16.42M 字符，其中 **exec_command 13.38M = 81%**，read_file 1.40M = 9%。
- 最近 100 个任务：**24%** 的 exec_command 以只读命令起头（cat/sed/head/tail/grep/rg/ls/find/wc/git log…），这些调用产出 **4.44M 字符 = 全部工具返回的 22%**。
- 模型侧 163,051 次调用累计 input 7.89B token、cached 6.20B（**缓存命中 78.5%**；12-25 0.75、12-27 0.86）。

结论：上下文压力的第一大来源是 shell 只读输出，不是工具 schema。

### 2.3 nn-code（内部项目，未集成）

现场实测（本机 `~/.nn-node/bin/nn-code`，2.0.0-single-table，Mach-O arm64）：

- 语言覆盖 rust / ts / js / python / cpp / **swift / kotlin / java**（kotlin/java 走 JVM 适配器）。
- `--regex` 走 ripgrep；子命令含 symbols / calls / value-flow / search / **discover-verify / trace / table / flywheel**。
- 持久化索引：`~/.nn-node/nn_code_state.sqlite3` **557 MB**，带 runId 回执（可审计）。
- 延迟实测（本仓库）：全仓 search 0.43 s；带 scope 的 search 16 ms、symbols 单符号 136 ms。
- 飞轮现场：totalEpisodes 4,993、queued 90、ready 6、gateRefusals 69、labeledCandidateRows 15,228。

集成度：最近 300 个任务里 `nn-code` / `nn code` 的 shell 调用共 122 次，全部由模型自行在 exec_command 里拼命令行（参数写法在 journal 里出现 `--top` 被拒 `ARGUMENTS_INVALID` 的失败样例），无类型化契约、无参数校验、无权限面。

### 2.4 nn-browser / 浏览器面

- `browser.op` 全量仅 76 次（`browser.takeover` 0 次）；最近 300 任务里 shell 调 `nn-browser` 352 次、`ego-browser` 673 次。
- `browser.op` 权限面 `R::EDGE_EXEC.or(R::CEO)`（`op_contract_table.rs:1277`），多数角色够不着，只能退到 shell。

### 2.5 复杂执行（swarm / 任务收口）

最近 7 天 669 次 `task.closed`：

| outcome | 次数 | 占比 |
| --- | --- | --- |
| succeeded | 246 | 36.8% |
| stopped | 319 | 47.7% |
| failed | 104 | 15.5% |

主要非成功原因（`summary` 聚类）：父任务非成功关闭的级联收口 50+11、看门狗「等待/阻塞超时且无可等待对象」25+4、待验收超时 16、审批被拒 2。

### 2.6 Provider 可靠性

最近 7 天 90 条 error 索引：`provider.network` 55、`provider.parse` 18、`provider.error` 13、`provider.stream_error` 2、`agy.non_retryable` 2 —— **96% 是 provider 失败转移**，无一类是工具层失败。

### 2.7 遥测盲区

`~/.humanagent/logs/code-intel.jsonl` 最后写入 **2026-12-05 04:29**（301 条），此后再无 `code.*` 结构化遥测 → 代码智能的质量与延迟**已 3 周无法度量**。

### 2.8 其他已审计但优先级较低的面

- `cua.op` 126 次、`vscreen.*` 0 次；`mcp.call` 2 次（`~/.humanagent/mcp.json` 为空 `{}`）；`remote.exec` 177 次。
- UI V2：已有 2026-12-24 审计与原型（`docs/audits/2026-12-24-ui-v2-evolution-audit.md`，3 个 untracked 预览 HTML）。
- 自进化：TechMaster overlay 版本 v0010（confirmed，4/4 测试），`~/.humanagent/plugins/state.json` 仅 1 个插件（`override.skill.web-search`），无 `upgrade_inbox.json`（无待批请求）。

## 3. 建议方向：把 nn-code 接成 `code.*` 的唯一代码智能后端

一句话：**保持 `code.*` 契约与权限面不变，把引擎从进程内 `code_intel` 换成 nn-code（类型化窄腰适配），并把只读 shell 检索收回类型化调用。**

为什么是它：

1. **它正对着最大方向的最大浪费**。编程是主方向，但代码检索 53.6% 走 shell；其中约 1/4 是纯只读检索，产出 22% 的工具返回字符。收回这部分同时改善「检索质量」和「上下文成本」两件事。
2. **内建引擎的短板是结构性的、无法靠补丁抹平**：4 种语言、无正则、每次全树重扫无索引、硬上限截断。实测 p95 2.7 s、历史出现 1.4 ks 单次。nn-code 现场已具备索引（557 MB SQLite）、ripgrep 正则、8 种语言、calls/value-flow/discover-verify/trace 回执。
3. **nn-code 已是我们的手，只差一层契约**：它有 runId 回执与飞轮（4,993 episodes / 15,228 labeled rows），接入后可把代码检索质量变成可训练、可门禁的量，而不是感觉。
4. **风险与改动面最小**：`code.search/symbols/calls/value_flow/query` 契约、权限（`readonly_code_intel`）、角色工具面全部不动；变的是唯一 owner 的内部实现 + 一个子进程窄腰。可先在 2 个真实查询集上做 A/B（延迟、命中率、输出字符），不达标就回退。
5. **它顺带解掉遥测盲区**：`code-intel.jsonl` 已停 3 周，换后端时把回执与延迟落盘恢复成可度量。

设计上必须一起定的两件事（需要你点头）：

- **单一写入归属**：nn-code 的 SQLite 默认在 `~/.nn-node/nn_code_state.sqlite3`，跨项目共享、由 nn-code 自己写。HumanAgent 只做只读调用方还是接管其 db 路径，需要明确 single-writer 边界。
- **分发形态**：nn-code 是 TS 构建出的 Mach-O 二进制（非 crate）。接入即引入外部可执行依赖，需要固定版本 + 缺失时的 Fail-Closed 行为（不得静默退回旧引擎）。

备选方向（若你认为代码智能不急）：

- **B：复杂执行收口**。7 天非成功收口 63%（级联 61、看门狗超时 29、待验收超时 16）。收益大，但改的是运行时语义与收口策略，验证成本高于 A。
- **C：浏览器面收口**。`browser.op` 仅 76 次而 shell 调 nn-browser/ego-browser 1,025 次；改权限面（`R::EDGE_EXEC` 收窄）即可放大，改动小但天花板也小。

## 4. 未决与风险

- 尚未做 nn-code vs `code_intel` 的同查询集 A/B（延迟、命中、字符数）——这是 Gate 1 之后的第一件事，未达标即回退。
- nn-code 的 `--top`、`--repo` 等参数形态与现契约不同，映射层需要一次真实参数集核对（已见 1 次 `ARGUMENTS_INVALID` 失败样例）。
- 语言差异：HumanAgent 仓内 Swift 49 文件、Kotlin/Java 也有，但当前 `code.*` 完全覆盖不到，nn-code 覆盖得到；这会改变 `code.symbols` 的返回结构，需要契约层确认字段兼容。
- 本次审计未改动任何源码，因此未走 worktree / verify-humanagent 实证闭环。

## 4. 接入契约（2026-12-27 实测，nn-code 2.0.0-single-table，main @ `331df0914`）

### 4.1 工具 → nn-code 参数映射表

| code.* | nn-code 子命令 | 必填 | 可用可选参数 | 被拒参数（ARGUMENTS_INVALID 实测） |
| --- | --- | --- | --- | --- |
| code.search | `search` | `--pattern` | `--scope` `--language` `--regex` `--max-results`(须配 `--regex`) `--context-lines` `--compact` `--include-text` | `--query` `--limit` |
| code.symbols | `symbols` | `--symbol` 或 `--list` | `--scope` `--language` `--include-body` `--declarations-only` `--compact` `--max-results`(仅 `--list`) | `--file` `--limit` |
| code.calls | `calls` | `--symbol`（别名 `--entry-symbol`） | `--scope` `--direction` `--max-depth` `--compact` | `--entry-file` |
| code.value_flow | `value-flow` | `--symbol`（别名 `--anchor-symbol`） | `--scope` `--direction` `--max-depth` `--compact` | `--anchor-file` |
| code.query | `query` | `--symbol` | `--scope` `--max-depth` `--compact` | `--file` |

- 未知参数一律 `{"status":"rejected","reasonCode":"ARGUMENTS_INVALID","message":"unrecognized or incomplete flag: <flag>"}`，rc 仍为 0，必须在归一化层按 `status` 判定而非退出码。
- 现状偏差：`CODE_INTEL_CLI_SPEC_TABLE`（`crates/ha-operators/src/subjects/s5_tool_sandbox/policy.rs`）产出的是内置引擎私有方言（`--query` `--limit` `--file` `--entry-file` `--anchor-file`），与 nn-code 真实 CLI 不一致。接后端前必须先把该表改成 nn-code 方言（表驱动映射，不在 handler 写分支）。
- `--repo` 传工作区根绝对路径；日常调用禁传 `--db-path`（样本落 `~/.nn-node/`）。

### 4.2 统一传参集（上游 2026-12-27 同步 + 本地实测确认）

1. 五个子命令统一追加 `--compact`（字段名压缩为 `f` `l` `c` `k` `fn` 等短键）。
2. `code.symbols` 默认开启 `--include-body`（命中带 `body` / `bodyStartLine` / `bodyEndLine` / `bodyStatus`）。
3. `code.search` 与引用类查询（`calls` / `value-flow`）透传 `--context-lines`（建议默认 2），让一次返回自带上下文，消除 nn-code + sed 双跳。

### 4.3 前向兼容性

- nn-code CLI 参数名保持不变；`--include-body` 与 `--context-lines` 现均可直接传（全局 `~/.agents/skills/nn-code/SKILL.md` 过期兼容警告已删）。
- 当前透传完全向前兼容：0021 修复前后参数形态不变，修好即自动生效，无需二次改代码。

### 4.4 已知风险边界（BUG-proj-cb4a27fd-0021，修复前必读）

1. `search --context-lines N` 恒返回 `contextStatus: "digest_unavailable"` 且零行上下文（实测 `--scope crates/ha-runtime/src/dispatch --pattern handle_kernel_tool --context-lines 2`）。修复前 code.search 的上下文扩展无效，需 read_file 补读，且不得把 `contextStatus` 静默丢弃。
2. `symbols --include-body` 对签名跨度 >6 行的 Rust/TS/Swift/C++ 函数截断为 1 行却报 `bodyStatus: "ok"` / `bodyTruncated: false`（实测 `handle_kernel_tool` 返回 `bodyStartLine: 283, bodyEndLine: 283`，真实跨度 283–293）。code.symbols 默认开 `--include-body` 后会把截断体当完整体交付；归一化层须对 `bodyEndLine == bodyStartLine` 的声明标注 `bodySpanUnverified`，不得当作完整函数体。

修复排在 BUG-proj-cb4a27fd-0020 之后，无需另建工单。

### 4.5 集成侧硬约束（2026-12-27 契约补充，实现与验收必须覆盖）

1. 搜索不自研：HumanAgent 集成侧保持标准 `rg`，不再自造检索逻辑；nn-code 内部实现不属本侧。
2. 沙箱放行 `~/.nn-node` 读写；当 sandbox 改写 `HOME` 时，必须显式注入 `NN_NODE_HOME=$REAL_HOME/.nn-node`，不得依赖 `HOME` 推导。
3. 生产调用严禁传 `--db-path`；仅单测 / CI 隔离允许传临时路径。
4. 每个 nn-code 子进程注入 `NN_CALLER=humanagent`（或 `humanagent-code-intel`）与 `NN_TASK_ID=<当前 task_id>`，用于 nn-code 侧回执与样本归因。
5. 参数前向兼容必须透传：`--compact`、`symbols --include-body`、`search` 与引用查询的 `--context-lines`；三者均须出现在 `CODE_INTEL_CLI_SPEC_TABLE` 与 `build_code_intel_cli_args` 的断言中。

### 4.6 上游依赖风险与既有任务边界

| 项 | 归属 | 说明 |
| --- | --- | --- |
| BUG-proj-cb4a27fd-0021 | nn-code 上游（对方既有） | `search --context-lines` 恒 `contextStatus=digest_unavailable` 且零行上下文；长签名（>6 行）`symbols --include-body` 截断为 1 行却报 `bodyStatus=ok`。接入后属上游既有依赖风险，归一化层须标注 `bodySpanUnverified` 且不得静默丢弃 `contextStatus` |
| BUG-proj-cb4a27fd-0022 / 0023 | NNAnything 侧既有任务 | 已建，本次不另建工单 |
