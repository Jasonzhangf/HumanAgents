---
name: humanagent-cli
description: 全局可用的 HumanAgent CLI（humanagent / humanagent-rs）一行命令消息投递、项目状态查询、历史读取与 Bug 管理。当需要从外部终端、脚本、CI 或其他 Agent 向 HumanAgent（CEO 或指定项目显式 Agent）发消息、唤醒任务或查状态时立即使用。
---

# HumanAgent 全局 CLI 一行命令投递（humanagent-cli）

> 适用边界：本 Skill 面向外部终端、脚本、`cron`/`launchd`、CI Webhook 与第三方 Agent。HumanAgent 内部 Agent（CEO / 显式 / 隐式）请直接调用内置内核工具（`scope.status`、`comm.send`、`ticket.create`），不要在内部再调外部 CLI。

全局可执行命令：`humanagent`（与 `humanagent-rs` 等价，已安装到全局 `PATH`）。默认连接本地 daemon `http://127.0.0.1:10086`，可用 `--url <URL>`、`--port <N>` 或 `HUMANAGENT_URL` 覆盖；所有命令均支持 `--json`。

## 最简一行投递消息

```bash
# 1. 向指定项目的显式 Agent 投递消息（自动唤醒/续跑/steering）
humanagent send <项目名> "你的消息"
humanagent send routecodex "检查当前主线构建状态并汇报"

# 2. 向全局总控 CEO 投递消息（省略项目名默认发给 CEO）
humanagent send "汇报所有项目当前阻塞与进度"
humanagent send ceo "帮我新建一个项目"

# 3. 同步等待回复（默认超时 120s，可加 --timeout 180）
humanagent send routecodex "汇报最近一次提交验收结论" --wait

# 4. 管道投递（适合脚本/日志/报错输出直接触发）
printf "CI 失败日志：\n%s\n" "$ERR_LOG" | humanagent send routecodex
```

兼容参数写法同样可用：`humanagent send -p <项目名> -m "你的消息"` 或 `--project <projectId|项目名> --message "..." --stdin`。

## 常用查询与 Bug 管理

```bash
# 枚举本机所有已注册项目及其显式 Agent 入口
humanagent projects
humanagent projects --json

# 查看指定项目显式 Agent 的当前工作状态与在途任务
humanagent status --project routecodex

# 读取显式 Agent 最近对话与回复历史
humanagent history --project routecodex --limit 20

# 查询 / 创建 / 更新 / 关闭 Bug
humanagent bug list --project humanagent
humanagent bug create --project humanagent --title "问题标题" --description "复现与根因" --severity p1 --source cli
humanagent bug close BUG-proj-787818a8-0001 --note "已修复并验证"
```

## 边界规则

1. 严格显式入口：外部 CLI 只能向 `ceo` 或项目显式 Agent（`<projectId>:explicit`）投递消息；任何直接指向 `:implicit` 或 `:memory` 的目标都会被客户端与服务端双重拒绝。
2. 无感自动唤醒：无需判断目标 Agent 当前是否空闲，直接 `humanagent send` 即可自动拉起推理、恢复等待中的任务或对运行中的任务做 steering。
3. 本 Skill 随 `humanagent-rs` 内置分发，自动同步至全局 `~/.agents/skills/humanagent-cli/SKILL.md` 与 `~/.humanagent/skills/humanagent-cli/SKILL.md`。
