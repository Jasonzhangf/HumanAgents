# 重启无损恢复修复执行计划（基于 2026-12-29 状态机审计报告）

- 依据：`docs/audits/2026-12-29-restart-recovery-state-machine-audit.md`
- 分支：`fix/restart-recovery-state-machine-20261229`（worktree 独占，基线 `origin/main`）
- 交付：按顺序完成 F1–F7 → 测试/质量门禁 → 合并最新 main → 发布 OTA

## 执行顺序

| 步骤 | 审计项 | 变更摘要 | 验证 |
| --- | --- | --- | --- |
| 1 | F1 | `ha_types::task::normalize_goal_short_tag` 改用字符边界安全的 `get(..5)` / `get(5..)` 前缀匹配，中文/多字节 `goalId` 不再 panic；补 UTF-8 回归单测 | `cargo test -p ha-types` |
| 2 | F2 | `PATROL_TASK_OUTCOME_CLASS_TABLE` 补 `ReadyForReview` 两行；同时补全 `PATROL_TASK_STATUS_ACTIVITY_TABLE` 缺失的 `ReadyForReview` 与终态行；新增全 `TaskStatus × closed` 穷举单测 | `cargo test -p ha-operators patrol` |
| 3 | F3 | release profile 由 `panic = "abort"` 改为默认 unwind；在统一工具派发入口 `handle_kernel_tool_inner` 用 `catch_unwind` 捕获同步/异步工具 panic，转为失败 `ToolResult` 并记录 `task.runtime_fault` 归因事件 | `cargo test -p ha-runtime`；构造工具 panic 回归测试 |
| 4 | F4 | poison-pill 归因修正：daemon 级 `task.startup_self_check` 不再计任务 strike；只统计任务可归因的 `task.runtime_fault`；删除 `QuarantineRetryExhausted` 死分支；隔离时通知 creator 与当前 owner | `boot_quarantine_and_sweep` 更新+新增测试 |
| 5 | F5 | 默认 `startup_storm_threshold` 从 10 下调至 3（仍从 `BedrockTunables` 读取，clamp 下限 3），使非 planned 重启风暴在 3 次内暂停自动推理并等人工确认，早于任何任务级终态处理 | 既有 storm gate 测试 + 新阈值断言 |
| 6 | F6 | 复用 `freeze_for_graceful_restart` 已写 `planned-restart.marker` 的既有实现，补一条手动重启路径回归测试确认零 strike（不改脚本） | `boot_quarantine_and_sweep` |
| 7 | F7 | 合并 main 并 OTA 后，通过运行态 API 对 28 个误隔离任务执行 reopen/resume 恢复，并核对 5 个项目恢复 live | HTTP 查询 + 任务状态核对 |

## 质量门禁

- `cargo test -p ha-types -p ha-operators -p ha-store -p ha-runtime`（聚焦改动覆盖）
- `cargo test --workspace`（可跑则全量）
- `node scripts/quality-gates.mjs`
- 必要时 `node scripts/check-chip-docs-drift.mjs`

## 交付与 OTA

1. 提交到独占 worktree 分支并向最新 `origin/main` 合并（`wt-ship --mode pr` 或 ff，视远端 PR 门禁）。
2. 在合并后的最新 main 上运行 `scripts/stage-ota-release.sh` 暂存 OTA（不直接 `daemon restart`）。
3. 通过既有 OTA 应用入口/重启更新，等待重启完成并检查 `daemon.err.log` 无新 panic、`/api/health` 正常。
4. 执行 F7 恢复 28 个误隔离任务并输出恢复结果清单。