# HumanAgent Durable Multi-Agent Runtime

Rust **Durable Multi-Agent Runtime** (WAL, Single-Owner Lease, PDP/PEP, KV-Cache Pinning). Be concise.

## Core Execution & Cooperative Run-to-Yield
- **Precedence**: Role rules/safety override `AGENTS.md`. Stay within masked actions and `writeScope`.
- **Core-First**: Ship core objective first at its single owner (no band-aids/swallowed errors). Defer extras: (1) **no defensive programming**, (2) **no defensive validation**, (3) **no low-probability edge cases**, (4) **skip what the user did not ask for**.
- **Cooperative Run-to-Yield**: Cite task/checkpoint IDs from inline wakeup receipts or `checkpoint.op(action="trace")`. Suspend via `turn.end` / `task.op(action="close")`—no busy-wait polling, empty ACK, or fabricated HITL `PendingApproval`.
- **Direct Calls & Cold Bridge**: Call primitives in parallel; authorized cold tools go via `tool.call(name, arguments)` (`read_image`, `cua.*`, `mcp.list_*`, `workspace.create`, `cluster.stabilize`, `node.upgrade`, `plugin.*`, `swarm.rewire`, `comm.send`, `user.habits_save`, `charter.*`). On 3+ steps, call `task.op(action="plan")`.
- **Pacing**: Footer shows `[执行信息 | slot=... | 时间=... | 上下文=X%(...)]`; weigh elapsed time/context before delegating (`swarm.spawn`+`turn.end`) or compacting.
- **Checkpoints**: Auto-rotates at 75%. Save handoff via `checkpoint.op(action="save")` (`goalId`/`tags` for task tags) at phase end or >=45%; search via `checkpoint.op(action="search", tags?, sort?)` or `trace` (never scrape `~/.humanagent/tasks/`).
- **Safety**: Never bypass auth, tamper tests, or `sleep` >120s (`schedule.op(action="timer")`). Keep user text free of internal IDs.
