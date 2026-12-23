---
name: humanagent-cli
description: 全局可用的 HumanAgent CLI（humanagent）消息投递、大文档引用派发、项目状态查询、历史读取与 Bug 管理。当需要从外部终端、脚本、CI 或其他 Agent 向 HumanAgent（CEO 或指定项目交互 Agent）发短指令、派发文档或查状态时立即使用。
disable-model-invocation: true
user-invocable: true
---

# HumanAgent 全局 CLI 使用规范（humanagent-cli）

> 适用边界：本 Skill 面向外部终端、脚本、`cron`/`launchd`、CI Webhook 与第三方 Agent。HumanAgent 内部 Agent（CEO / 显式 / 隐式）请直接调用内置内核工具（`scope.status`、`comm.send`、`ticket.create`），不要在内部再调外部 CLI。

## 唯一入口（严禁写死路径或翻找其它目录）

- 直接执行全局命令 `humanagent`（已安装到全局 `PATH`，与 `humanagent-rs` 等价）。
- 严禁硬编码 `/opt/homebrew/bin/humanagent`、`/Users/.../.humanagent/bin/...` 或去其它沙箱外目录查找二进制。
- 默认直连本机 daemon `http://127.0.0.1:10086`（自动绕过本机代理）；所有子命令支持 `--json`。

## 投递规则：短消息 vs 长文档

### 1. 短消息 / 短指令（一行直发）

```bash
# 发给指定项目的交互 Agent（自动唤醒 / 续跑 / steering）
humanagent send routecodex "检查当前主线构建状态并汇报"

# 发给全局总控 CEO（省略项目名默认发给 CEO）
humanagent send "汇报所有项目当前阻塞与进度"
humanagent send ceo "帮我新建一个项目"

# 同步等待回复（默认超时 180s，可加 --timeout 300）
humanagent send routecodex "汇报最近一次提交验收结论" --wait
```

### 2. 长文档 / 交接单 / 规格书 / 报告（必须用 `--file`，严禁用 `--stdin` 灌大文档）

当内容在本地 Markdown / 文本文件中（超过几百字或几 KB）：
- 严禁使用 `humanagent send ... --stdin < big-doc.md` 把整篇大文档灌进聊天输入（既撑爆显式上下文，又容易触发同步 intake 超时）。
- 必须使用 `--file <绝对路径>`（可配合 `-m` 写一句话摘要），只投递文件路径引用，由目标交互 Agent 自行用 `file.read` 按需读取：

```bash
# 推荐：投递大文档路径 + 一句话摘要
humanagent send routecodex --file /abs/path/to/handoff.md -m "请按交接文档推进主线交付"

# 也可只传 --file（省略项目名默认发给 CEO）
humanagent send --project routecodex --file /abs/path/to/spec.md --json
```

### 3. `--stdin` / 管道仅限极短脚本片段

仅在脚本/CI 传递几行短文本（例如几行报错摘要）时使用管道；不要把大文件重定向到 stdin：

```bash
printf "CI 构建失败（前 5 行）：\n%s\n" "$SHORT_ERR" | humanagent send routecodex
```

## 常用查询与 Bug 管理

```bash
# 枚举本机所有已注册项目及其交互 Agent 入口
humanagent projects
humanagent projects --json

# 查看指定项目交互 Agent 的当前工作状态与在途任务
humanagent status --project routecodex

# 读取交互 Agent 最近对话与回复历史
humanagent history --project routecodex --limit 20

# 查询 / 创建 / 关闭 Bug
humanagent bug list --project humanagent
humanagent bug create --project humanagent --title "问题标题" --description "复现与根因" --severity p1 --source cli
humanagent bug close BUG-proj-787818a8-0001 --note "已修复并验证"
```

## 边界规则

1. 严格显式入口：外部 CLI 只能向 `ceo` 或项目交互 Agent（`<projectId>:explicit`）投递消息；任何直接指向 `:implicit` 或 `:memory` 的目标都会被拒绝。
2. 无感自动唤醒：无需先查空闲状态，直接 `humanagent send` 即可自动拉起推理、恢复等待任务或对运行中任务做 steering。
3. 本 Skill 随 `humanagent-rs` 内置分发，自动同步至全局 `~/.agents/skills/humanagent-cli/SKILL.md` 与 `~/.humanagent/skills/humanagent-cli/SKILL.md`。
