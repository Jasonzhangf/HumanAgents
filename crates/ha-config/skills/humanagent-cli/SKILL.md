---
name: humanagent-cli
description: 全局可用的 HumanAgent CLI（humanagent）消息投递、Bug 建单派发交互 Agent 执行与反馈回收、大文档引用、项目状态查询与历史读取。外部终端、脚本、CI 或第三方 Agent 对接 HumanAgent 时使用。
disable-model-invocation: true
user-invocable: true
---

# HumanAgent 全局 CLI 使用规范（humanagent-cli）

> 适用边界：本 Skill 面向外部终端、脚本、`cron`/`launchd`、CI Webhook 与第三方 Agent。HumanAgent 内部 Agent（CEO / 交互 / 隐式）请直接调用内置内核工具（`scope.status`、`comm.send`、`ticket.create`），不要在内部再调外部 CLI。

## 唯一入口（严禁写死路径或翻找其它目录）

- 直接执行全局命令 `humanagent`（已安装到全局 `PATH`，与 `humanagent-rs` 等价）。
- 严禁硬编码 `/opt/homebrew/bin/humanagent`、`/Users/.../.humanagent/bin/...` 或去其它沙箱外目录查找二进制。
- 默认直连本机 daemon `http://127.0.0.1:10086`（自动绕过本机代理）；所有子命令支持 `--json`。

## 外部 Agent 规划 → 投递 Bug 派发交互 Agent 执行 → 回收反馈

外部 AI Agent（如 Codex、Antigravity、Claude）完成分析与规划后，推荐通过 Bug 档案 + 自动派发给目标项目的交互 Agent（`<projectId>:explicit`）执行并回收结果：

### 1. 一步建单并派发给交互 Agent（推荐）

`--dispatch`（别名 `--notify`）会在创建 Bug 档案的同时调用 `dispatch_ticket`，把接单任务投递给目标项目的交互 Agent，由交互 Agent 派给内部隐式 Agent 执行、验收并回写 `resolution`：

```bash
# 一步建单 + 附加分析文档 + 写明反馈要求 + 派发给目标项目交互 Agent
humanagent bug create \
  --project routecodex \
  --title "问题标题" \
  --description "一句话问题与目标摘要" \
  --file /abs/path/to/analysis.md \
  --feedback "请反馈根因、修复 commit、实测结果与未覆盖风险" \
  --severity p1 \
  --source external-agent \
  --dispatch \
  --json

# 别名：humanagent bug report ... --dispatch（完全等价）
# 短任务可加 --wait --timeout 300 同步轮询反馈
```

### 2. 两步式建单后再派发 / 批量派发

不传 `--dispatch` 时 `bug create` 只入档案，不会自动派发；确认后再显式派发（幂等，重复派发复用同一任务）：

```bash
humanagent bug create --project routecodex --title "问题标题" --description "复现与根因" --severity p1 --source external-agent
humanagent bug dispatch BUG-xxxx --actor external-agent --json
humanagent bug dispatch BUG-0001 BUG-0002 --actor external-agent --json
```

### 3. 追踪进度与回收反馈

```bash
# 读取 Bug 完整状态、关联任务 ID、证据、notes 与结案反馈 resolution
humanagent bug show BUG-xxxx --json

# 查看项目交互 Agent 状态与在途任务
humanagent status --project routecodex --json

# 读取交互 Agent 最近对话回复
humanagent history --project routecodex --limit 20 --json
```

## 投递规则：短消息 vs 长文档（`humanagent send`）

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
- 必须使用 `--file <绝对路径>`（可配合 `-m` 写一句话摘要），只投递文件路径引用，由目标交互 Agent 自行用 `file.read` 按需读取（`bug create --file` 同理，同时写入 `evidence`）。

```bash
humanagent send routecodex --file /abs/path/to/handoff.md -m "请按交接文档推进主线交付"
humanagent send --project routecodex --file /abs/path/to/spec.md --json
```

### 3. `--stdin` / 管道仅限极短脚本片段

仅在脚本/CI 传递几行短文本（例如几行报错摘要）时使用管道；不要把大文件重定向到 stdin。

## 常用查询与 Bug 管理

```bash
humanagent projects --json
humanagent bug list --project humanagent
humanagent bug show BUG-proj-787818a8-0001 --json
humanagent bug dispatch BUG-proj-787818a8-0001 --actor external-agent
humanagent bug close BUG-proj-787818a8-0001 --note "已修复并验证"
humanagent bug reopen BUG-proj-787818a8-0001 --reason "问题复现"
```

## 边界规则

1. 严格显式入口：外部 CLI 只能向 `ceo` 或项目交互 Agent（`<projectId>:explicit`）投递消息或派发 Bug；任何直接指向 `:implicit` 或 `:memory` 的目标都会被拒绝。
2. 职责分工：外部 Agent 负责分析/规划与验收标准，项目交互 Agent 负责接单、派发内部隐式 Agent 执行、验收并回写 `resolution` 及在交互会话汇报。
3. 无感自动唤醒：无需先查空闲状态，直接 `humanagent send` 或 `humanagent bug create --dispatch` 即可自动拉起推理、恢复等待任务或对运行中任务做 steering。
4. 本 Skill 随 `humanagent-rs` 内置分发，自动同步至 `~/.humanagent/skills/humanagent-cli/SKILL.md`；面向外部 Agent 的全局入口为 `~/.agents/skills/humanagent-cli/SKILL.md`（与 `~/.gemini/config/skills/humanagent-cli/SKILL.md` 共享）。
