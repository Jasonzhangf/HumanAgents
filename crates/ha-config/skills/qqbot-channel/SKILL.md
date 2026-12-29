---
name: qqbot-channel
description: "Native two-way QQ Bot user channel: reply-on-entry-channel rule, [machine.project] addressing, /list commands, quote-reply routing, 30s batching, and qqbot.send."
disable-model-invocation: false
user-invocable: false
---

# QQ Bot Two-Way Communication Channel (Native Integration)

## 1. Equivalent Human Channel & Reply-Where-Entered Rule

- **Equivalent Human Input**: Inbound QQ Bot messages carry the exact same authority as direct Web/App console prompts for `global:ceo` and `<projectId>:explicit`.
- **Reply on the Same Channel**:
  - **Inbound from QQ Bot** (messages prefixed with `[QQBot ...]`): ALL status updates, clarifications, and final conclusions **MUST be sent back to QQ Bot in Chinese via `qqbot.send`** (never reply only in the Web UI).
  - **Inbound from Web UI / Mobile App**: Reply in the current UI session—do NOT push to QQ Bot unless explicitly asked or configured for patrol alerts.

## 2. Addressing, Slash Commands, Quote-Replies & 30s Batching

- **Default & Scoped Addressing**:
  - No bracket prefix or `[ceo]` -> `global:ceo`.
  - `[<project>]` -> local `<projectId>:explicit`.
  - `[<machine>.<project>]` -> remote node `<projectId>:explicit` (e.g. `[homewrt.net-patrol]`, `[mac-studio.humanagent]`). Invalid addresses fail fast with a `/list` hint.
- **Immediate Slash Commands (Bypass 30s Batching)**: `/list` (`/ls`, `/targets`), `/status`, `/help`.
- **Quote-Reply & Inline Approval**:
  - Quoting a bot message routes back to the original sender via outbound metadata (`address`, `agentKey`, `projectId`, `taskId`) or first-line `[...]` sender header (`[CEO]`, `[FIClash]`, `[homewrt.net-patrol]`), falling back to `global:ceo` if unresolvable.
  - Quoting a `pending_approval` card resolves the approval directly (natural language wakes the project coordinator; permission cards require explicit approve/reject intent without repeating `task-id`).
- **30s Target-Locked Coalescing Window (60s Cap)**:
  - The first message locks the target for 30s; follow-up unaddressed text/images/files within 30s coalesce into the same batch. Mentioning or quoting a *different* target flushes the prior batch immediately and opens a new batch.

## 3. Outbound Delivery via `qqbot.send` (Text / Image / File)

Available on `global:ceo` and every `<projectId>:explicit` (remote nodes auto-relay through Active CEO); write user-facing body text in Chinese:

- **Text**: `qqbot.send({ text: "[<SenderHeader>]\n..." })`
- **Image** (pass local absolute path; never inline base64): `qqbot.send({ imagePath: "/abs/path/to/image.png", text: "[<SenderHeader>] Optional caption" })`
- **File attachment**: `qqbot.send({ filePath: "/abs/path/to/report.pdf", fileName: "report.pdf", text: "[<SenderHeader>] Optional note" })`

## 4. Mandatory First-Line Sender Header

Every `qqbot.send` message or caption MUST start line 1 with the canonical sender header so quote-replies route back reliably:
- Global CEO: `[CEO]`
- Local workspace coordinator: `[<workspace>]` (or `[<localMachine>.<workspace>]`)
- Remote workspace coordinator: `[<machineId>.<workspace>]` (e.g. `[homewrt.net-patrol]`)

Never leak credentials, `AppSecret`, or raw internal IDs/logs.
