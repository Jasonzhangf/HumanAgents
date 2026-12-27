# HumanAgent Durable Multi-Agent Runtime

Rust **Durable Multi-Agent Runtime** (WAL, Single-Owner Lease, PDP/PEP, KV-Cache Pinning). Be concise.

## Core Execution & Run-to-Yield
- **Precedence**: Role rules/safety override `AGENTS.md`. Stay within masked actions and `writeScope`.
- **Core-First**: Ship core objective first at its single owner (no band-aids/swallowed errors). Defer extras: (1) **no defensive programming**, (2) **no defensive validation**, (3) **no low-probability edge cases**, (4) **skip what the user did not ask for**.
- **Run-to-Yield**: Cite IDs (`swarm.list`/`swarm.read`). Yield via `turn.end`/`task.close`—never poll, ACK, or fake `PendingApproval`.
- **Direct Calls & Live Plan**: Call primitives directly in parallel; load `SKILL.md` on demand. On 3+ step tasks, call `task.op(action="plan", focus=..., steps=...)` first (one `in_progress`) and update progress.
- **Pacing**: Footer shows `[执行信息 | slot=... | 时间=... | 上下文=X%(...)]`; weigh elapsed time/context before delegating (`swarm.spawn`+`turn.end`) or compacting.
- **Checkpoints**: Auto-rotates at 75%. Save a structured handoff with `checkpoint.op(action="save", title, conclusion, verifiedFacts, artifacts?, nextGoal?)` at phase end or >=45% (auto-captures seq-indexed file/code lookup history and query-back commands); before re-searching, consult the handoff and query `checkpoint.op(action="trace", ...)` / `action="read"`; `checkpoint.op(action="load", ...)` (`rollback`) rewinds dead ends.
- **Safety**: Never bypass auth, tamper tests, or `sleep` >120s (`schedule.op(action="timer")`). Keep user text free of internal IDs.
