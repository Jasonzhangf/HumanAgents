# 2026-12-24 实证验证（empirical verification）与测试流程审计

审计基准：`.agents/skills/verify-humanagent/SKILL.md` 与 `features/README.md` 规定的实证准则——
`Launch -> Doctor -> Drive -> Evidence -> Cleanup`、只走公开入口（HTTP/CLI/浏览器）、
动作/状态/二次回读三联证据、`--evidence-dir` 位于 `--run-dir` 之外并在 cleanup 后存活、
不可达路径显式 `verified-unreachable`、`/Volumes/extension/tmp/humanagent` 临时根目录
（禁用 `/tmp`）、feature 文件四段式契约，以及 `AGENTS.md` 要求的「实证验收」入口。

## 一、审计对象与实测基线

| 验证/测试环节 | 审计前状态 |
| --- | --- |
| `verify-humanagent.sh self-proof` | 通过，但 `drive` 只调用 `/api/health`、`/api/workspaces`、`POST /api/chat`、`/api/tasks`、`humanagent-rs projects`，manifest 硬编码声明 4 个 feature |
| `verify-humanagent.sh drive` 覆盖 | 未调用 `/api/chat/history`、`/api/tasks/{id}`、`/api/tasks/{id}/journal`、`/api/approvals/inbox`、`/api/projects/global/swarm-board`、`/api/state/snapshot`、`/v2/` 资源、`/api/events` |
| `pnpm run e2e:mia:rust`（AGENTS 指定实证验收） | **已失效**：V1 手写 UI 已消融，`/` 现 307 跳转 `/v2/`，测试仍断言 `#chat-input`、`#agent-tab-panel`、`#ws-modal`、`#workspace-tree` 等 V1 DOM，且使用系统 `tmpdir()` |
| V2 WASM UI 实证 | 仅有 `cargo test -p ha-ui` 与 `tests/release/multi-client-wasm-sync.test.mjs` 的 WASM ABI 单测，无真实浏览器驱动 `/v2/` 的实证 |
| CI 受影响选择（`scripts/run-ci.mjs`） | `crates/ha-ui` 改动不触发 `test:ui:design` 与任何浏览器实证；`docs/ui` 改动不触发 `test:ui:design`；`.agents/skills/verify-humanagent` 改动不触发 `verify:self-proof`；`verifySelfProof` 仅存在于 full linux 计划，affected PR CI 永不执行 |
| `scripts/release-gate.sh` | 5 个步骤只有静态门禁、编译、契约测试与 `cargo test --workspace`，无任何 `Launch/Drive` 实证步骤 |
| feature 文档 | `project-center-and-projection.md` 仍描述已删除的 `docs/ui/*.js` 与 `test:ui:syntax` 语法校验；`task-and-approval-lifecycle.md` 把 `cargo test` 契约测试混入 `drive` 步骤 |

## 二、缺口清单（审计发现）

| # | 级别 | 缺口 | 证据 | 处置 |
| --- | --- | --- | --- | --- |
| G1 | P0 | `drive` 未驱动其声明的 feature 子项，manifest 的 `features` 只是硬编码列表，无逐项校验与证据映射 | 旧 manifest 只有 `healthHttp/workspacesHttp/chatHttp/tasksAfterHttp/tasksCount/cliProjectsExit` 6 个检查 | 已补齐 |
| G2 | P0 | `e2e:mia:rust` 依赖已消融的 V1 DOM 与系统 `tmpdir()`，且不写证据目录；作为 AGENTS 指定实证入口必然失败 | `docs/ui` 仅剩 `v2/`；`serve_index` 307 → `/v2/`；本机运行报 playwright 不可解析，即便解析也无法命中 V1 选择器 | 已补齐（新增 `tests/e2e/v2-ui-empirical.mjs`，`e2e:mia:rust` 改为兼容别名） |
| G3 | P0 | V2 WASM UI 无真实浏览器实证；当天刚修复的「普通进度消息误渲染结案卡」只有单测无浏览器回归 | 仅有 cargo 单测与 wasm ABI dispatch 测试 | 已补齐（浏览器内真实后端提交 + 路由注入历史回归） |
| G4 | P1 | CI 受影响规则漏掉实证链路：`ha-ui`/`docs/ui` 改动不跑 wasm 同步与浏览器实证，verify-humanagent 改动不跑 self-proof | `run-ci.mjs --files crates/ha-ui/... --dry-run` 原计划无 `test:ui:design`/`e2e:ui:v2` | 已补齐 |
| G5 | P1 | `release-gate.sh` 不含任何实证验收 | 脚本 1/5–5/5 步骤 | 已补齐（6/6） |
| G6 | P1 | feature 文档与 V2 现状及实际驱动项不一致；`task-and-approval-lifecycle` 把契约测试当成实证步骤 | 文档仍写 `docs/ui/*.js`、`test:ui:syntax` | 已补齐（含新增 `ui-v2-wasm-shell.md`） |
| G7 | P2 | HITL `ask.user -> waiting -> reply` 浏览器实证、审批/任务操作完整流程实证尚未迁移到 V2 | 旧 V1 e2e 曾覆盖 `[ask]` 流程，V2 尚未迁移 | 未补齐，列为后续 |
| G8 | P2 | 遗留 `tests/e2e/mia-mvp-5-gates.mjs`、`workspace-activity.mjs`、`workspace-runtime.mjs` 仍留在仓库但已不再被 CI 选中 | `run-ci.mjs` 已改为 `tests/e2e -> uiV2E2E` | 未删除，列为后续清理 |

## 三、已补齐内容

1. **`verify-humanagent.sh drive` 真覆盖 + 可核对 manifest**（G1）
   - 新增读取并断言：`/api/tasks/{id}` 终态、`/api/tasks/{id}/journal` 至少 1 条、`/api/chat/history?agentKey=global%3Aceo` 含用户消息与 `isTaskConclusion=true` 结案记录、`/api/approvals/inbox`、`/api/projects/global/swarm-board`、`/api/state/snapshot`、`/` 3xx → `/v2/`、`/v2/`、`/v2/ha_ui.wasm`（`\0asm` 魔数与体积）、`/v2/ui-version.json`（`uiVersion`/`compatibleApiRange`）、`/api/events` SSE 首帧。
   - manifest 增加 `taskId/taskStatus`、`featureChecks`（逐 feature 的已实证检查，及 `contractTestsOnly` 显式标注未实证的契约测试项）与 19 个证据文件。
   - 实测 `self-proof`：`taskStatus=succeeded`、`taskJournalEntries=6`、`rootRedirectHttp=307 → /v2/`、`uiWasmBytes=1546314`、`sseProbeBytes=51`、`proofSurvived=true`。
2. **V2 浏览器实证**（G2/G3）
   - 新增 `tests/e2e/v2-ui-empirical.mjs` + `package.json` 脚本 `e2e:ui:v2`（`e2e:mia:rust` 改为别名，新增 `verify:empirical = self-proof + e2e:ui:v2`）。
   - 复用 `verify-humanagent.sh launch/cleanup` 做隔离，不落 `/tmp`；缺 playwright 时显式 `VERIFY_UNREACHABLE`。
   - 实测通过：`/` 307 → `/v2/`、wasm 200 且魔数正确、`#ha-composer-input` 提交创建任务并成功、真实 `succeeded` 结案卡与页脚正确、路由注入的普通进度消息渲染为 `article.is-plain-assistant` 且无 banner/footer/「正式结案」、`stopped` 结案记录映射为 `is-stopped` 与「■ 任务已停止 · 已结束」；证据目录产出 `manifest.json` 与 `v2_ui_screenshot.png`。
3. **CI 选择表与测试**（G4）
   - `crates/ha-ui` → 追加 `test:ui:design` 与 `e2e:ui:v2`；`docs/ui` → 追加 `test:ui:design` 与 `e2e:ui:v2`；`.agents/skills/verify-humanagent` → 追加 `verify:self-proof`；`tests/e2e/**` 与 `package.json` → `e2e:ui:v2`；affected STEPS 与 full LINUX 均纳入 `verifySelfProof` 与 `uiV2E2E`。
   - 更新并跑通 `tests/release/ci-selection-table.test.mjs`（7/7 通过）。
4. **Release Gate 实证步骤**（G5）
   - `scripts/release-gate.sh` 新增 `6/6`：构建 `humanagent-rs`，运行 `verify-humanagent.sh self-proof`，再运行 `tests/e2e/v2-ui-empirical.mjs`。
5. **文档对齐**（G6）
   - 更新 `SKILL.md`（Drive/Evidence/Helpers）、`README.md`（验证章节）、`AGENTS.md`（实证验收命令）、四份 feature 文档，并新增 `.agents/skills/verify-humanagent/features/ui-v2-wasm-shell.md` 与 `features/README.md` 索引项。

## 四、后续待补（P2）

- 将 V1 时代 `[ask]` HITL 等待/回复、审批收件箱、Workspace 新增/重命名等用户在浏览器里的完整流程迁移为 V2 `/v2/` 的 Playwright 实证。
- 清理或归档已不再被引用的 `tests/e2e/mia-mvp-5-gates.mjs`、`workspace-activity.mjs`、`workspace-runtime.mjs`。
- 视需要把 `verify:self-proof` 与 `e2e:ui:v2` 纳入 `appsdk/project.json` 的 `blackbox_test_command`。