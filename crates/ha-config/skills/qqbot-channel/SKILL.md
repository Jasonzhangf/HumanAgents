---
name: qqbot-channel
description: "HumanAgent 原生 QQ Bot 双向通信通道（零 Collab）：作为等价用户输入通道，支持哪里入哪里出、[machine.project] 寻址、/list 斜杠命令、引用回复路由、30 秒合并收发，以及所有交互 Agent 与 CEO 反向投递文本、图片和附件。"
disable-model-invocation: false
user-invocable: false
---

# QQ Bot 双向通信通道（HumanAgent 原生集成）

## 1. 核心定位与「哪里入哪里出」硬规则

- **等价用户输入通道**：通过 QQ Bot 发来的消息等同于人类用户在控制台直接下达的指令，CEO 与所有交互 Agent（`<projectId>:explicit`）按同等权限与流程受理执行。
- **哪里入哪里出（严格遵守）**：
  - **QQ Bot 来源**（消息带 `[QQBot 用户来信 ...]` 标识）：所有阶段汇报、追问确认与最终结论**必须通过 `qqbot.send` 原路回复到 QQ Bot**，不得只在 Web UI 对话框输出。
  - **Web UI / 手机 App 对话框来源**：直接从当前对话框输出，**不要**发到 QQ Bot（除非用户明确要求推送到 QQ 或属于配置的 QQ 巡检告警）。

## 2. 用户寻址与交互规范

- **默认路由**：不带方括号前缀的普通消息一律投递给全局 CEO（`global:ceo`）。
- **项目与跨机寻址**：
  - `[ceo]`：发送给全局 CEO。
  - `[<project>]`：发送给本机对应工作区/项目的交互 Agent（`<projectId>:explicit`）。
  - `[<machine>.<project>]`：跨机寻址到指定机器上的项目交互 Agent（例如 `[homewrt.net-patrol]`、`[mac-studio.humanagent]`）。
  - 显式地址不存在时，网关立即原路提示并引导发送 `/list`，绝不静默误投。
- **Slash Commands（立即响应，不等待 30 秒合并）**：
  - `/list`（别名 `/ls`、`/targets`）：列出所有可用目标（`[ceo]`、本机 `[<project>]` 与远端 `[<machine>.<project>]` 及忙闲状态）。
  - `/status`：查看当前网关、CEO 与绑定机器人状态。
  - `/help`：查看寻址、引用回复与合并规则速查。
- **引用回复（Quote-Reply）与直达审批**：
  - 用户在 QQ 中引用某条机器人消息进行回复时，网关优先依据出站结构化元数据（`address`、`agentKey`、`projectId`、`taskId`），次选首行 `[...]` 发件头（如 `[CEO]`、`[FIClash]`、`[homewrt.net-patrol]`），直接路由给原发件对象，**绝不通过 CEO 传话或静默回落 CEO**。
  - 若无法解析被引用消息的原发件对象，网关直接 Fail-Closed 拒绝并原路提示使用 `[project]` 前缀或发送 `/list`。
  - 引用待人工审批卡片回复时，网关直接消解对应 `pending_approval` 并清空审批箱（普通反馈/追问支持自然语言直接回复并唤醒原项目 Agent；权限授权审批须包含显式 `批准`/`拒绝` 动词，可省略重复输入 `task-id`）。
- **30 秒目标锁定合并窗口规则**：
  - 无论第 1 条消息是通过**引用回复**解析、显式 `[project]` / `[machine.project]` / `[CEO]` 寻址，还是不写前缀走默认 `[CEO]`，都开启 30 秒静默合并窗口（连续输入上限 60 秒）并锁定本批目标。
  - 30 秒内后续发来且**未指明地址**的文字、图片或文件，自动沿用第 1 条锁定的目标合并投递并刷新 30 秒静默计时；若指明相同目标则去重前缀继续合并。
  - 若 30 秒内后续消息**引用或显式指明了不同目标**，先立即刷出上一批给原目标，再以该消息开启新的 30 秒批次发往新目标（防串台）；若引用无法解析，立即原路 Fail-Closed 提示。
  - **例外**：**Slash Command（`/list`、`/status`、`/help` 等）** 不参与 30 秒合并，独立立即响应。

## 3. 所有交互 Agent 与 CEO 反向投递规范（文本 / 图片 / 附件）

所有交互 Agent（含远端节点上的 `<projectId>:explicit`，框架自动中继到 Active CEO 发送）与全局 CEO 均内置 `qqbot.send` 工具：

- **发送文本**：
  `qqbot.send({ text: "[<发件头>]\n正文内容" })`
- **发送图片**（必须传本地绝对路径，禁止把 base64 塞进正文）：
  `qqbot.send({ imagePath: "/abs/path/to/image.png", text: "[<发件头>] 可选说明" })`
- **发送文件附件**：
  `qqbot.send({ filePath: "/abs/path/to/report.pdf", fileName: "report.pdf", text: "[<发件头>] 可选说明" })`

## 4. 发件人消息头硬要求（保证引用回复可反查）

每一条通过 `qqbot.send` 发出的文本或媒体说明，**第一行必须带有标准发件人前缀**：
- 全局 CEO：`[CEO]`
- 本机项目交互 Agent：`[<工作区名>]`（或 `[<本机名>.<工作区名>]`）
- 远端机器项目交互 Agent：`[<machineId>.<工作区名>]`（例如 `[homewrt.net-patrol]`）

不得在消息中泄露凭据、AppSecret 或无关内部诊断日志。
