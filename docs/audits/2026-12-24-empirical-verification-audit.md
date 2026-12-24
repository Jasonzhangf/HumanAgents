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
| G7 | P2 | HITL `ask.user -> waiting -> reply` 浏览器实证、审批/任务操作完整流程实证尚未迁移到 V2 | 旧 V1 e2e 曾覆盖 `[ask]` 流程，V2 尚未迁移 | 已补齐（`tests/e2e/v2-ui-empirical.mjs` 增加 HITL 等待/内联审批卡自定义回复、Workspace 新建/重命名） |
| G8 | P2 | 遗留 `tests/e2e/mia-mvp-5-gates.mjs`、`workspace-activity.mjs`、`workspace-runtime.mjs` 仍留在仓库但已不再被 CI 选中 | `run-ci.mjs` 已改为 `tests/e2e -> uiV2E2E` | 已删除（三者仅互相引用，均绑定已消融的 V1 DOM） |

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

## 四、P2 补齐记录

6. **V2 浏览器实证补齐 HITL 与 Workspace 流程**（G7）
   - `tests/e2e/v2-ui-empirical.mjs` 在原有 6 项检查后追加两段真实用户路径：
     - **HITL `[ask]`**：在 `#ha-composer-input` 提交 `[ask] 请向我确认输出格式` → 轮询 `/api/tasks` 断言同一主任务进入 `waiting`（`turnCount=2`、`waitingQuestion` 含问题文案）且 `/api/approvals/inbox` 有 1 项待裁决 → 断言 `article[data-inline-approval-task]` 显示问题与 `发送/批准放行/驳回` → 在自定义输入框填 `JSON 格式` 点发送 → 断言同一任务回到 `succeeded`、聊天流出现 `审批通过后已完成任务：JSON 格式`、审批卡消失、`/api/chat/history` 存在 `isTaskConclusion=true, taskOutcome=succeeded` 记录、收件箱清零。
     - **Workspace 新建/重命名**：点击侧栏 `+ Workspace` → 填 `#input-ws-name` 与真实存在的临时 cwd（位于 `HA_TMP_ROOT`，非 data root）→ 点 `[data-ui-act="create-workspace"]` → 轮询 `/api/workspaces` 断言新 workspace 名称与 cwd 落库 → 在 `#input-ws-update-name-<id>` 改名并点 `[data-bop-form="workspace-update:<id>"]` → 断言 `/api/workspaces` 与页面文本均更新为改名后名称。
   - 实测 8 项检查全部通过（`hitlTaskId`/`workspaceId` 写入 evidence `manifest.json`）。
7. **清理失效 V1 e2e**（G8）
   - 删除 `tests/e2e/mia-mvp-5-gates.mjs`、`tests/e2e/workspace-activity.mjs`、`tests/e2e/workspace-runtime.mjs`（仅互相引用、依赖已消融 V1 选择器，未被任何脚本/CI 选中）。
8. **`blackbox_test_command` 评估结论（未追加）**
   - 未把 `verify:self-proof` / `e2e:ui:v2` 加入 `.appsdk/project.json` 的 `blackbox_test_command`：该字段由 `appsdk verify .` 静态治理门禁执行，需要纯确定性、无外部运行时依赖；`verify:self-proof` 需构建并启动守护进程，`e2e:ui:v2` 还依赖全局 Playwright/Chromium，若执行环境缺浏览器会使治理门禁误红。实证链路已由 `verify:empirical`、CI 受影响规则（`uiV2E2E`/`verifySelfProof`）与 `scripts/release-gate.sh` 第 6 步强制覆盖。

9. **基线治理门禁回归修复（PR #149 带入）**
   - `crates/ha-types/src/task_projection_core.rs` 的 `classify_task_attention` 用前置 `if` 早退，违反 `@chip:circuit-pure` 零手写分支规则（`chip-netlist-strict` 报 `HANDWRITTEN_BRANCH_IN_CHIP`）；改为无分支布尔门 + `then_some` 收敛。
   - PR #149 重建 `docs/ui/v2/ha_ui.wasm` 与 `ui-version.json` 时未同步 iOS `OfflineUI` 副本，`multi-client-wasm-sync` 报 drifted；已按 docs/ui/v2 同步。
   - 修复后 `pnpm run test:gates` 38/38 通过、`cargo test -p ha-types --lib` 5/5、`cargo test -p ha-ui --lib` 51/51 通过。

## 五、追加实证补强（P3）

10. **V2 侧栏面板与审批收件箱抽屉实证**
    - `tests/e2e/v2-ui-empirical.mjs` 在 HITL 等待阶段点击侧栏 `[data-open-drawer="approvals"]`，断言 `#ha-active-drawer` 显示「待审批收件箱」与待裁决问题文案，再点抽屉内 `[data-ui-act="close-overlays"]` 确认关闭。
    - 在 workspace 改名后依次点击侧栏 `history` / `memory` / `overview` / `stats` / `nodes` / `workspaces`，逐项断言 `#ha-stream-scroll[data-center-stage-tab]` 已切换且面板文本命中预期标记，全程零 `pageerror`；共 10 项检查全部通过。
11. **drive manifest 精确区分实证与契约测试**
    - `verify-humanagent.sh drive` 的 `task-and-approval-lifecycle.featureChecks` 把 `hitl-interrupt-ask-user` 从 `contractTestsOnly` 移入新增的 `browserEmpiricalChecks`（已在 `e2e:ui:v2` 真实浏览器驱动），仅 `single-owner-lease` 保留在 `contractTestsOnly`；同步更新 `SKILL.md` 与 `task-and-approval-lifecycle.md`、`ui-v2-wasm-shell.md`、`project-center-and-projection.md` 三份 feature 文档。

12. **HITL 驳回（reject）浏览器实证**
    - `tests/e2e/v2-ui-empirical.mjs` 在批准流程后追加第二次 `[ask]` → 等待同一主任务进入 `waiting` → 点击内联审批卡 `[data-task-act="reject"]`（`驳回`）→ 断言任务转为 `failed`、页面渲染 `.msg-task-conclusion.is-failed` 且包含「审批被 human 明确拒绝」、审批卡消失、聊天历史存在 `isTaskConclusion=true, taskOutcome=failed` 记录、收件箱清零；共 11 项检查。

13. **CLI `status` 实证补齐**
    - `verify-humanagent.sh drive` 新增 `humanagent-rs status --project global --url <base_url> --json` 调用，落盘 `cli_status.json` / `cli_status.exit` 并在 manifest 断言 `cliStatusExit == 0`、`ok: true`、`project.projectId == "global"`；`daemon-health-and-cli` featureChecks 增加 `cliStatusExit`。
