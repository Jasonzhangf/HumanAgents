# P4-A：code.op 扩充生效契约

- 关联：`FEAT-proj-787818a8-0008`。
- 状态：`candidate / not_applied`。本文描述集成候选的 `code.op` 契约；当前树须完成 S1–S9 与签名安装版 Seatbelt 验收后才可认定生效，历史来源的绿测不替代当前证明。
- 规划真源：`/Volumes/extension/code/NNAnything/docs/implementation/nncode-shell-replacement-roadmap.md` §5.4、§6 Step 4A、§7、§8。该文档由 NNAnything 维护；本文承接 HumanAgent 侧已落地的契约边界。
- 契约真源：`crates/ha-config/src/op_contract_table.rs` 的 `code.op` 行；执行侧真源：`crates/ha-operators/src/subjects/s5_tool_sandbox/policy.rs` 的 `CODE_INTEL_CLI_SPEC_TABLE`（13 条）。

## 动作表

`code.op` 的 `action` 枚举共 13 项，原有 5 项保持兼容，新增 8 项：

| action | 对应原生 CLI 子命令 | 主要嵌套 params |
| --- | --- | --- |
| `query` | `query` | `maxDepth` / `maxSteps` / `contextLines` |
| `search` | `search` | `pattern`、`regex`、`word`、`filesOnly`、`count`、`multiline`、`contextLines`、`maxResults` |
| `symbols` | `symbols` | `list`、`declarationsOnly`、`includeBody`、`contextLines`、`maxResults` |
| `calls` | `calls` | `direction`、`maxDepth`、`maxSteps`、`contextLines` |
| `value_flow` | `value-flow` | `direction`、`anchorFile`、`anchorLine`、`anchorColumn`、`maxDepth`、`maxSteps`、`autoAnchor` |
| `files` | `files` | `glob`、`ext`、`depth`、`tree`、`stat`、`hidden`、`maxResults` |
| `slice` | `slice` | `ranges`、`maxTotalLines` |
| `git` | `git` | `subcmd`、`rev`、`path`、`maxEntries` |
| `struct` | `struct` | `file`、`path`、`format` |
| `batch` | `batch` | `requests=[{id,cmd,args}]`，序列化到 stdin JSON |
| `diff_impact` | `diff-impact` | `rev`、`scope`、`maxDepth` |
| `locate_read` | `locate-read` | `pattern` / `symbol`、`regex`、`word`、`contextLines`、`maxTotalLines` |
| `trace` | `trace` | `last` 或 `runId` |

- `batch` 子项的 `cmd` 使用原生 CLI 的连字符名（`value-flow`、`diff-impact`），子项 `args` 使用 CLI 风格键（`range`、`max-total-lines`、`max-results`）。
- `batch` 不接受外层 `compact`。

## 顶层可选参数

| 参数 | 类型 | 语义 |
| --- | --- | --- |
| `filesOnly` | bool | `search`：仅列出命中的文件路径 |
| `count` | bool | `search`：仅返回命中计数 |
| `multiline` | bool | `search`：允许跨行模式 |
| `withTrace` | bool | 对应 `nn-code --with-trace`；可与 compact 组合，保留简洁答案并显式附带 `executionTrace` 与 `provenanceCommand` |
| `compact` | bool | 紧凑输出模式（`code.op` 默认），`batch` 不可组合 |
| `last` | bool | `trace`：查看最近一次调用流程与结果（`nn-code trace --last`） |
| `runId` | string | `trace`：查看指定回执的调用流程与结果（`nn-code trace --run-id <runId>`） |

`trace` 必须且只能提供 `last: true` 与 `runId` 其中之一；两者同时提供或都不提供均被拒绝。

## 搜索默认语义

`search` 的 `pattern` 默认按字面量匹配；正则语法（`|`、`.*`、`\.`、`^`）需显式传 `params.regex: true`。该说明同时存在于 `code.op` 行描述与 `params` 参数描述中（`BUG-proj-787818a8-0213`）。

## 接线与边界

- 唯一 owner 分工不变：`ha-config` 声明契约，`ha-operators` 完成参数映射与结果归一化；本文不另建执行实现。
- 既有 `query` / `search` / `symbols` / `calls` / `value_flow` 保持兼容；`EXPECTED_NN_CODE_VERSION = "2.0.0-single-table"` 与 Seatbelt 写隔离边界保持不变。
- 验收走 `scripts/verify-p4a-code-intel.mjs` 真实入口与 Seatbelt 黑盒验证（见 `.agents/skills/verify-humanagent/features/code-intel.md`）。
- `BUG-proj-787818a8-0199` 的结果字段透传修复独立于 P4-A，`withTrace` 与 `trace` 不得回退该透传语义。
- P4-B 的 72h 软引导与 P4-C 的硬拦截不在本次契约范围内。
