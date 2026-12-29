# P4-A：code.op 扩充预留契约

- 关联：`FEAT-proj-787818a8-0008`。
- 状态：`reserved / not_applied`。本文不是已生效的工具 schema，也不表示上游已放行。
- 规划真源：`/Volumes/extension/code/NNAnything/docs/implementation/nncode-shell-replacement-roadmap.md` §5.4、§6 Step 4A、§7、§8。该文档由 NNAnything 维护；本文仅承接 HumanAgent 侧预留边界。

## 预留字段与动作

| 预留项 | 计划契约 | 当前边界 |
| --- | --- | --- |
| `withTrace: boolean` | 对应 `nn-code --with-trace`；可与 compact 组合，保留简洁答案并显式附带 `executionTrace` 与 `provenanceCommand` | 仅文档预留，不向现有生产 schema 或 adapter 添加参数 |
| `action="trace"`，`last:true` | 对应 `nn-code trace --last`，查看上一次调用流程与结果 | 仅文档预留，不作为当前可调用动作 |
| `action="trace"`，`runId: string` | 对应 `nn-code trace --run-id <runId>`，查看指定调用流程与结果 | 仅文档预留，不作为当前可调用动作 |

上述 trace 两种形式分别表示最近一次与指定回执；不在本阶段定义两者同时提供时的行为。

## 接线与放行边界

- S1–S9 未统一放行前不接线，不增加已生效动作，不修改生产 `op_contract_table.rs` schema 或 `code_intel/nncode.rs` adapter。
- 后续接入仍由既有唯一 owner 承担：`ha-config` 声明契约，`ha-operators` 完成参数映射与结果归一化；本文不另建执行实现。
- 现有 `query` / `search` / `symbols` / `calls` / `value_flow` 保持兼容。后续接线保持 `EXPECTED_NN_CODE_VERSION = "2.0.0-single-table"` 与 Seatbelt 写隔离边界。
- 放行须核对上游切片验收回执，并按路线图完成真实入口与 Seatbelt 黑盒验证。本文不代替验收回执。
- `BUG-proj-787818a8-0199` 的既有结果字段透传修复独立推进，不受 P4-A 等待上游的限制；透传修复不等于已启用 `withTrace` 或 `trace`。
- P4-B 的 72h 软引导与 P4-C 的硬拦截不在本次预留范围内。
