# A/B 测量：nn-code 2.0.0-single-table vs HumanAgent 内建 code_intel

- 测量日期：2026-12-27（本机 macOS，工作树干净点 `493916c3e2d1ae9db4e388fb5c6246cdfd70921a`，仓库 `/Volumes/extension/code/humanagent`）
- nn-code 版本：`{"name":"nn-code","version":"2.0.0-single-table"}`，入口 `~/.nn-node/bin/nn-code`
- 被测内建引擎：`crates/ha-operators/src/code_intel/`（门面 `execute_with_logging`），源码零改动
- 测量脚本与原始数据：`/Volumes/extension/tmp/humanagent/ab-nncode-codeintel/`（`ab_measure.py`、`results.json`、`out/*.json`、`ci-driver`、`src/main.rs`）
- 环境变量注入：`NN_NODE_HOME=$HOME/.nn-node`、`NN_CALLER=humanagent`、`NN_TASK_ID=task-4dd65fe9`；全程未传 `--db-path`

## 0. 结论

一句话：nn-code 在「命中覆盖」与「大 scope 延迟」上显著胜出，在「输出体量」上不达标（compact 仍普遍比内建大一个量级），在「小 scope 延迟」上也不达标（10 条查询中 8 条 p50 慢于内建，中位 2.39 倍）。

三项量化对比（nn-code compact / nn-code full / 内建）：

| 维度 | 判据（本报告采用） | 实测 | 是否达标 |
| --- | --- | --- | --- |
| 延迟 | p50 逐条不劣于内建（nn-code compact ≤ 内建） | 10 条中仅 2 条更快（Q5 正则 0.16×、Q10 全仓 0.10×），8 条更慢；中位比值 2.39×，最差 Q7 14.31× | 不达标 |
| 命中覆盖 | 至少多出 1 类真实命中（语言/正则） | 多出 4 类：Swift(Q2 4 vs 0)、Kotlin(Q3 2 vs 0)、Java(Q4 1 vs 0)、正则(Q5 3 vs 0)，且 4 类均经 rg 独立核验为真命中 | 达标 |
| 输出体量 | compact ≤ 内建 | 10 条中 9 条更大；字符数中位比值 5.98×（Q2 15.8×、Q3 11.3×、Q4 10.2×、Q5 12.1×、Q7 9.4×）；仅 Q8 calls 更小（682 vs 7449） | 不达标 |

## 1. 方法

### 1.1 驱动方式（不修改生产源码）

- 内建引擎：临时 Rust 驱动 `/Volumes/extension/tmp/humanagent/ab-nncode-codeintel/src/main.rs`，`rustc --edition 2021` 直连已构建的 `target/debug/deps/libha_operators-*.rlib`，调用
  `ha_operators::code_intel::execute_with_logging(&args, None, None, None)`（`logs_root=None`，不落盘），stdout 原样打印引擎返回 JSON，stderr 打印 `INPROC_MS` 与 `CHARS`。编译命令见 `out/` 之外的构建记录；未跑全量 cargo 构建，未建 worktree。
- nn-code：直接子进程调用 `~/.nn-node/bin/nn-code`，注入上节三个环境变量，`--repo` 传绝对路径，未传 `--db-path`。
- 计时：Python `time.perf_counter()` 包住整个子进程（含进程启动），每条查询每变体 3 轮，取 min/median/max。内建引擎另外用 `INPROC_MS` 复核进程内耗时（与 wall-clock 同量级：Q1 17–42 ms，Q6 348–483 ms，Q10 1111–1523 ms）。

### 1.2 查询集（固定 10 条，全部参数见 `ab_measure.py::QUERIES` 与 `results.json` 的 `argv` 字段）

| ID | 类型 | nn-code 参数 | 内建参数 |
| --- | --- | --- | --- |
| Q1 | search 带 scope | `search --repo R --pattern handle_kernel_tool --scope crates/ha-runtime/src/dispatch` | `search --repo R --query handle_kernel_tool --scope crates/ha-runtime/src/dispatch` |
| Q2 | search Swift | `search --pattern bootstrapScriptSource --scope clients/ios` | 同左（`--query`） |
| Q3 | search Kotlin | `search --pattern buildBootstrapObject --scope clients/android` | 同左（`--query`） |
| Q4 | search Java | `search --pattern "class VScreenServer" --scope clients/android/vscreen-server` | 同左（`--query`） |
| Q5 | regex | `search --pattern "fn handle_\w+_tool" --scope crates/ha-runtime --regex` | `search --query "fn handle_\w+_tool" --scope crates/ha-runtime`（内建无正则，按字面量） |
| Q6 | symbols Rust | `symbols --symbol handle_kernel_tool --scope crates/ha-runtime --language rust` | `symbols --symbol handle_kernel_tool --scope crates/ha-runtime` |
| Q7 | symbols Swift | `symbols --symbol bootstrapScriptSource --scope clients/ios --language swift` | `symbols --symbol bootstrapScriptSource --scope clients/ios` |
| Q8 | calls | `calls --scope crates/ha-runtime/src/dispatch --language rust --symbol handle_kernel_tool --max-depth 1` | `calls --symbol handle_kernel_tool --scope crates/ha-runtime/src/dispatch`（默认 maxDepth=2） |
| Q9 | value-flow | `value-flow --scope crates/ha-runtime/src/dispatch/mod.rs --language rust --symbol effective_call --auto-anchor` | `value-flow --symbol effective_call --scope crates/ha-runtime/src/dispatch/mod.rs` |
| Q10 | 全仓大 scope | `search --pattern owner_epoch`（无 scope） | `search --query owner_epoch`（无 scope） |

nn-code 每条另跑带 `--compact` 的变体 3 轮（内建无 compact 模式，只有单一输出）。

### 1.3 命中数口径（有差异，需注意）

- nn-code `search`：`matchCount`（每条匹配一行/一处）；内建 `search`：`len(hits)`，默认 `--limit 80` 截断（见 §4 的 Q10 差异说明）。
- nn-code `symbols/calls/value-flow`：`verifiedCount`（含 declaration 与 call_reference 混合）；内建 `symbols`：`len(declarations)`；内建 `calls`：`len(known)+len(unresolved)`；内建 `value-flow`：`len(events)`。**口径不同，命中数不可直接比大小**，只用于说明覆盖有无。

## 2. 原始数字（3 轮，ms = min/median/max；chars 为单轮返回体字符数）

| ID | 类型 | nn compact ms | nn full ms | 内建 ms | nn compact hits | nn full hits | 内建 hits | nn compact chars | nn full chars | 内建 chars | rc(nn/bi) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Q1 | search | 30.1/41.7/42.4 | 28.5/29.4/32.3 | 23.5/24.4/49.3 | 5 | 5 | 5 | 1422 | 1465 | 759 | 0/0 |
| Q2 | search | 29.8/33.1/37.3 | 22.0/27.1/31.4 | 15.7/25.3/27.4 | 4 | 4 | 0 | 1426 | 1469 | 90 | 0/0 |
| Q3 | search | 53.2/61.7/64.7 | 42.5/46.7/53.2 | 17.1/17.5/17.7 | 2 | 2 | 0 | 1008 | 1051 | 89 | 0/0 |
| Q4 | search | 20.6/28.1/30.2 | 18.6/29.8/39.4 | 5.3/6.6/9.7 | 1 | 1 | 0 | 900 | 943 | 88 | 0/0 |
| Q5 | regex | 34.7/39.1/53.5 | 34.8/34.9/44.7 | 246.7/251.5/277.9 | 3 | 3 | 0 | 1092 | 1077 | 90 | 0/0 |
| Q6 | symbols | 922.7/953.1/953.5 | 960.1/989.9/2216.0 | 580.8/614.1/1026.2 | 172 | 172 | 1 | 30699 | 197864 | 11851 | 2/0 |
| Q7 | symbols | 98.9/156.0/214.9 | 140.5/208.5/318.5 | 10.8/10.9/12.0 | 4 | 4 | 0 | 1067 | 4120 | 114 | 0/0 |
| Q8 | calls | 206.0/288.7/480.1 | 143.1/149.9/237.3 | 22.8/93.8/101.5 | 2 | 2 | 36 | 682 | 29708 | 7449 | 0/0 |
| Q9 | value-flow | 106.3/116.5/219.1 | 53.4/101.1/109.1 | 19.2/20.2/20.9 | 1 | 1 | 2 | 666 | 23046 | 546 | 0/0 |
| Q10 | search 全仓 | 202.7/248.9/1304.8 | 208.4/219.6/396.7 | 1644.9/2470.8/2902.0 | 165 | 165 | 80 | 27310 | 27352 | 12581 | 0/0 |

延迟比值（nn compact p50 / 内建 p50）：Q1 1.71、Q2 1.31、Q3 3.53、Q4 4.26、Q5 0.16、Q6 1.55、Q7 14.31、Q8 3.08、Q9 5.77、Q10 0.10。中位 2.39。

字符数比值（nn compact / 内建）：Q1 1.87、Q2 15.84、Q3 11.33、Q4 10.23、Q5 12.13、Q6 2.59、Q7 9.36、Q8 0.09、Q9 1.22、Q10 2.17。中位 5.98。

注：nn-code `--compact` 只做短键名压缩（`f/l/c/k` 等）且保留 `executionTrace`（约 560 字符），对 search/symbols 类输出压缩有限（Q1 1422 vs 1465）；对 calls/value-flow 类压缩显著（Q8 682 vs 29708，Q9 666 vs 23046）。

## 3. 逐条人工核验（3 条查询，以 `rg -n --no-config -F` 为 oracle）

### 3.1 Q1（Rust 子串，scope=dispatch）— 双方均全对

- oracle：5 行（`crates/ha-runtime/src/dispatch/mod.rs:287,295,299` + `escalation_comm.rs:1528,1565`）
- nn-code：5 命中，集合与 oracle 完全相等（0 误、0 漏）
- 内建：5 命中，集合与 oracle 完全相等（0 误、0 漏）
- 差异只在输出体量：内建 759 字符，nn compact 1422 字符（多出 `executionTrace`/`runId`/`dbPath`）。

### 3.2 Q5（正则 `fn handle_\w+_tool`，scope=crates/ha-runtime）— 内建全漏

- oracle：3 行（`dispatch/mod.rs:287 handle_kernel_tool`、`:299 handle_kernel_tool_with_save_tail`、`:415 handle_local_shell_tool`）
- nn-code：3 命中，与 oracle 完全相等（0 误、0 漏），`executionTrace.mode="regex"`，实际调用 `rg -e`。
- 内建：0 命中，`filesScanned=157`。原因：内建 `search` 无正则、按字面子串 `fn handle_\w+_tool` 匹配，必然 0 命中，且白扫 157 文件耗时 251.5 ms（比 nn-code 的 39.1 ms 慢 6.4 倍）。
- 结论：**语言缺失/无正则导致的漏检是内建的真实缺陷，不是参数问题**。

### 3.3 Q6（symbols `handle_kernel_tool`，scope=crates/ha-runtime）— 双方都有漏，量级不同

- oracle（rg 行数，含声明、调用、文档注释、测试）：193 行
- nn-code：`verifiedCount=172`，去重后 (file,line) 172 条，**全部是 oracle 子集（0 误命中）**；漏 21 行，其中：
  - 13 行在 `crates/ha-runtime/tests/ontology_gates.rs`（链式 `.handle_kernel_tool(` 调用）
  - 2 行 `dispatch/mod.rs:295,299`（`handle_kernel_tool_with_save_tail` 前缀串，非精确符号，漏检合理）
  - 2 行 `tests/turn_settlement_concurrency_model.rs:60,61`（在 `tokio::join!` 宏内，nn-code 已在 `gaps` 中显式报 `RUST_SITE_INSIDE_UNEXPANDED_MACRO`，属已知且自报）
  - 1 行 `turn_loop/tool_exec.rs:971`（`_with_save_tail` 前缀串，合理）
  - 1 行 `tests/managed_exec_rollout_blackbox.rs:1`（模块文档注释里的 `handle_kernel_tool`，合理）
  - 2 行 `tests/proactive_checkpoint_compaction_blackbox.rs:142,238`（`_with_save_tail` 前缀串，合理）
- 内建：`--limit 500` 时 `references=187`（含 1 export + 186 ref），去重 (file,line) 187 条，也全部是 oracle 子集；漏 6 行（`mod.rs:295,299`、`tool_exec.rs:971`、`managed_exec_rollout_blackbox.rs:1`、`proactive_checkpoint_compaction_blackbox.rs:142,238`）——内建漏的正是「前缀串」类，nn-code 多收回了 15 条（含 ontology_gates 13 条）。
- **内建默认 `--limit 80` 时只返回 80 条且 `truncated=false`**（`references` 80 条），即默认调用会静默丢掉 107 条真实命中（见 §4 的「内建静默截断」）。这是内建更大的问题。
- nn-code 的 `symbols` 退出码为 2（`status=incomplete`、`terminalReason=BLOCKING_SITE_GAP_PRESENT`），因为 `gaps` 非空；这是「有未展开宏」的语义化返回，非失败。测量时 rc=2 被记录，需调用方注意。

### 3.4 Q2/Q3/Q4/Q7 覆盖核验（跨语言）

| 查询 | oracle (rg) | nn-code | 内建 |
| --- | --- | --- | --- |
| Q2 Swift `bootstrapScriptSource` (clients/ios) | 4 行 | 4，全对 | 0（`filesScanned=3`，只扫到 .json/.plist 等受支持扩展） |
| Q3 Kotlin `buildBootstrapObject` (clients/android) | 2 行 | 2，全对 | 0（`filesScanned=6`） |
| Q4 Java `class VScreenServer` (clients/android/vscreen-server) | 1 行 | 1，全对 | 0（`filesScanned=0`，无受支持扩展） |
| Q7 Swift symbols `bootstrapScriptSource` | 4 处（1 声明 + 3 引用） | 4（`verifiedCount`，含 declaration 1） | 0（`filesScanned=0`） |

内建 `Lang::from_ext`（`crates/ha-operators/src/code_intel/engine/symbols.rs:23` `CODE_INTEL_LANG_SPEC_TABLE`）代码语言只有 4 种：TsJs(ts/tsx/mts/cts/js/jsx/mjs/cjs)、Rust(rs)、Python(py/pyi)、Cpp(cpp/cc/cxx/c++/hpp/hh/hxx/h/c)，另有非代码 Markdown 与 Text；Swift/Kotlin/Java 扩展不在表内，文件根本不进入扫描集。

### 3.5 Q10 全仓 `owner_epoch` — 双方一致，内建默认截断

- oracle：git 跟踪文件 167 次出现 / 44 文件；`rg --hidden` 行数 138 行 / 40 文件（nn 与 bi 都额外扫到 `.agents/skills/.../*.md` 两个隐藏文件）。
- nn-code：165 条（同一行多处出现会各计一条），去重 (file,line) = 138 行，**与 rg oracle 完全相等（0 误 0 漏）**。
- 内建默认：`--limit 80` → 80 条（`filesScanned=1293`）；`--limit 500` → 138 条，去重 (file,line) = 138 行，与 oracle 完全相等。
- 即：内建默认 80 条静默丢 58 条命中，且返回体里没有 truncated 标记（`search` 的 JSON 只有 `filesScanned` 与 `hits`）。

### 3.6 Q8 calls / Q9 value-flow — 双方语义不同，不能简单判优劣

- Q8 nn-code：`verifiedCount=2`，只给出 callers（`swarm_send_steer_returns_compact_task_receipt`，`escalation_comm.rs:1528,1565`）。**实测 `--direction callers|callees|both` 三次返回体完全相同**（均只给这 2 条 caller），callee 边（`handle_kernel_tool -> handle_kernel_tool_with_save_tail -> kernel_tool_catalog/invoke`）缺失 → nn-code calls 的 callee 方向存在缺陷，需另行报 Bug。
- Q8 内建：`known=3`（`handle_kernel_tool -> handle_kernel_tool_with_save_tail -> kernel_tool_catalog`、`-> invoke`）+ `unresolved=33`（`maxDepth=2`）；但 `--max-depth 1` 时 10 轮中 8 轮返回 `known=0`、2 轮 `known=1`（不稳定，深度边界处理缺陷）。
- Q9 nn-code：`verifiedCount=1`（`flow_origin_write`，`mod.rs:308` 的 `let effective_call`）；内建：`events=2`（`read` 两处：`mod.rs:308` 与 `:318`），内建覆盖更全（read+write 角色），nn-code 只报了写点。
- 口径不同 + 双方各有缺陷，**这两条不纳入三项达标的判定，仅作事实记录**。

### 3.7 上游已知缺陷 BUG-proj-cb4a27fd-0021 现场复测（单独记录，不计入命中质量分）

- `search --context-lines 2`：**本次实测已修复**。返回 `contextLines` 数组 + `contextStartLine/contextEndLine`（`out/Q1-nn-ctx2.json`，5 条命中均带 5 行上下文）。
- `symbols --include-body`：**本次实测已修复**。`handle_kernel_tool` 返回 `bodyStartLine=287 / bodyEndLine=297 / bodyStatus=ok / bodyTruncated=false`，body 为完整 11 行签名+函数体（`out/Q6-nn-includebody.json`）。
- 即：报告该 Bug 为「现场不可复现 / 已修复」，与缺陷单状态需对照更新。

## 4. 关键差异事实清单

1. **覆盖差（内建硬缺口）**：内建 `code_intel` 代码语言只有 4 种（TsJs/Rust/Python/Cpp）、无正则、大小写不敏感子串；Swift/Kotlin/Java 与正则查询 100% 漏检（Q2/Q3/Q4/Q5/Q7 共 5 条 0 命中）。
2. **内建默认 limit=80 静默截断**：Q6（187 条真实命中→80）、Q10（138→80）均无 truncated 标记；nn-code 无默认条数上限（Q10 返回全部 165）。
3. **大 scope 延迟内建 10 倍差**：Q10 全仓 2470.8 ms（内建每次全树重扫）vs nn-code 248.9 ms（rg 后端）；Q5 正则内建 251.5 ms（白扫）vs nn-code 39.1 ms。
4. **小 scope 延迟 nn-code 慢**：nn-code 每次子进程启动 + policy 表求值有固定成本（~20–60 ms 基线），内建同进程内联（6.6–25 ms），故 Q1–Q4、Q7 均慢 1.3–14 倍。
5. **输出体量 nn-code 大**：`--compact` 仅短键名，且固定带 `executionTrace`（含完整 rg argv）、`runId`、`dbPath`、`provenanceCommand` 等元数据（约 500–700 字符/响应），小结果集时体量放大 10–16 倍。
6. **nn-code calls 方向参数失效**：`--direction` 三值返回体一致，callee 边缺失。
7. **nn-code symbols 退出码 2**：有 gaps 时 `status=incomplete` + rc=2，调用方需按 rc≠0 与 status 双判。

## 5. 复算方法

```bash
# 1) 编译临时驱动（不修改 crates/，不建 worktree）
cd /Volumes/extension/tmp/humanagent/ab-nncode-codeintel
rustc --edition 2021 -O src/main.rs \
  --extern ha_operators=/Volumes/extension/code/humanagent/target/debug/deps/libha_operators-*.rlib \
  -L dependency=/Volumes/extension/code/humanagent/target/debug/deps -o ci-driver

# 2) 重跑全部 10 条查询 × 3 轮
timeout 900 python3 ab_measure.py    # 输出 results.json + out/*.json + 摘要表

# 3) 单条复核示例
./ci-driver search --repo /Volumes/extension/code/humanagent \
  --query handle_kernel_tool --scope crates/ha-runtime/src/dispatch
NN_NODE_HOME=$HOME/.nn-node NN_CALLER=humanagent NN_TASK_ID=task-4dd65fe9 \
  ~/.nn-node/bin/nn-code search --repo /Volumes/extension/code/humanagent \
  --pattern handle_kernel_tool --scope crates/ha-runtime/src/dispatch --compact

# 4) oracle 对照
cd /Volumes/extension/code/humanagent
rg -n --no-config -F 'handle_kernel_tool' crates/ha-runtime | wc -l          # 193
rg -n --no-config -F 'owner_epoch' --hidden --glob '!target' --glob '!.git' | wc -l   # 138
rg -n --no-config 'fn handle_\w+_tool' crates/ha-runtime                      # 3
```

## 6. 未达标项（明确列出，不粉饰）

1. **延迟（小 scope）不达标**：10 条查询中 8 条 nn-code p50 慢于内建，中位 2.39×；Q7 symbols Swift 14.31×（156.0 vs 10.9 ms）、Q9 5.77×、Q4 4.26×、Q3 3.53×。仅 Q5（正则）与 Q10（全仓）显著更快。
2. **输出体量不达标**：compact 字符数中位 5.98× 于内建；9/10 条更大；跨语言类放大 9.4–15.8×。
3. **附带缺陷（不计入三项达标，但需登记）**：nn-code `calls --direction` 三值同体、callee 边缺失；nn-code `symbols` 在有 gaps 时 rc=2（需调用方适配）；内建 `symbols` 默认 limit 80 静默截断、内建 `calls --max-depth 1` 结果不稳定（10 轮 8 轮 0 条）。
