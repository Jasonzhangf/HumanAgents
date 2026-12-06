---
name: humanagent-cli
description: 使用本地 humanagent-rs CLI 枚举已注册项目、查询显式 Agent 状态、向指定项目显式 Agent 投递消息（自动唤醒/续跑/steering）以及编写外部巡检与故障自动触发脚本。
---

# HumanAgent 外部双向通信与巡检触发（humanagent-cli）

> 适用边界：本 Skill 面向外部脚本、系统 `cron`/`launchd`、CI Webhook 与第三方宿主；HumanAgent 内部 Agent（CEO / 显式 / 隐式）请直接调用内置工具（`scope.status`、`comm.send`、`ticket.create`、`patrol.create`），严禁在内部运行 `which humanagent-rs` 或 `humanagent-rs --help` 探路。

本 Skill 随 `humanagent-rs` 内置分发，在机器初始化时自动安装到 `~/.humanagent/skills/humanagent-cli/SKILL.md` 与 `~/.agents/skills/humanagent-cli/SKILL.md`。

## 核心边界与能力

1. 严格显式入口：外部脚本、Webhook、Cron 与第三方 Agent 只能枚举已注册项目，并仅与项目的显式 Agent（`<projectId>:explicit` 或全局 `global:ceo`）双向通信；任何直接指向 `:implicit` 或 `:memory` 的调用都会被客户端与服务端双重拒绝。
2. 无感自动唤醒：外部调用方无需关心目标 Agent 当前是 `idle`、`waiting` 还是 `running`，直接 `humanagent-rs send` 投递即可——本地 daemon 会自动拉起新推理、恢复等待中的任务或对运行中的任务做 steering。
3. 双向可观测：外部既可以异步投递（立即返回），也可以 `--wait` 同步等待显式 Agent 回复，或随时用 `status` / `history` 拉取当前工作状态与历史结论。

默认连接本地 daemon `http://127.0.0.1:10086`，可通过 `--url <URL>`、`--port <N>` 或环境变量 `HUMANAGENT_URL` 覆盖；所有命令均支持 `--json` 输出。

## 命令速查

```bash
# 1. 枚举本机所有已注册项目及其显式 Agent 入口
humanagent-rs projects
humanagent-rs projects --json

# 2. 查看指定项目显式 Agent 的当前工作状态与在途任务
humanagent-rs status --project <projectId|项目名|工作区名>
humanagent-rs status --project routecodex --json

# 3. 向指定项目显式 Agent 投递消息（自动启动/唤醒/steering）
humanagent-rs send --project routecodex --message "检查当前主线构建状态并汇报"

# 同步等待显式 Agent 回复（默认超时 120s）
humanagent-rs send --project routecodex -m "汇报最近一次提交验收结论" --wait --timeout 180

# 从标准输入管道投递（适合脚本/日志/报错输出直接触发）
printf "CI 失败日志：\n%s\n" "$ERR_LOG" | humanagent-rs send --project routecodex --stdin

# 4. 读取显式 Agent 最近对话与回复历史
humanagent-rs history --project routecodex --limit 20

# 5. 外部查询、上报、更新与关闭 Bug / Feature
# 列出某项目当前未关闭 Bug（加 --include-closed 查看全部）
humanagent-rs bug list --project humanagent
humanagent-rs bug list --project humanagent --q "sandbox" --json

# 外部报 Bug（支持 --kind bug|feature, --severity p0|p1|p2|p3, --tag, --evidence）
humanagent-rs bug create --project humanagent \
  --title "简明问题标题" \
  --description "复现步骤与根因说明" \
  --severity p1 --source cli

# 更新 / 关闭 / 重开 Bug
humanagent-rs bug update BUG-proj-787818a8-0001 --status in_progress --note "已开始定位"
humanagent-rs bug close BUG-proj-787818a8-0001 --note "已修复并验证通过"
humanagent-rs bug reopen BUG-proj-787818a8-0001 --reason "线上复现"
```

## 实战案例：外部巡检脚本自动触发固定 Agent 排查

场景：通过系统 cron / launchd / CI webhook 定时执行健康检查脚本；正常时静默退出不消耗 token，一旦脚本检测失败，立即把现场摘要投递给对应项目的显式 Agent，自动拉起推理执行巡检与修复。

```bash
#!/usr/bin/env bash
set -euo pipefail

PROJECT="routecodex"
CHECK_CMD="curl -fsS --max-time 5 http://127.0.0.1:4444/health"

if ! OUT="$($CHECK_CMD 2>&1)"; then
  TS="$(date -u '+%Y-%m-%dT%H:%M:%SZ')"
  cat <<EOF | humanagent-rs send --project "$PROJECT" --stdin --json
[外部巡检触发 @ ${TS}]
检查命令失败：${CHECK_CMD}
错误输出：
${OUT}

请立即启动只读排查（taskKind=debug），定位根因并给出修复建议或按项目规则处置。
EOF
fi
```

### 结合 Agent 自巡检的常见用法

- 定时巡检：把上述脚本挂到 macOS `launchd` 或 `crontab`（例如每 10 分钟跑一次），只有异常时才投递，零空转成本。
- 任务完成后自动回流：外部构建/压测/数据脚本在退出码非 0 时调用 `humanagent-rs send --project <proj> --stdin`，将失败摘要直接投递给固定项目的显式 Agent，由显式 Agent 自动路由给内部隐式编排器进入 `Planner -> Worker -> Reviewer` 闭环。
- 避免重复轰炸：投递前可先调用 `humanagent-rs status --project "$PROJECT" --json`，若 `activeTaskCount > 0` 且已有同类巡检在途，可选择跳过或追加增量证据。
