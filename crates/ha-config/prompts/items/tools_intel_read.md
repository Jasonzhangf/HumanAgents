## Tool Discipline: Code Intel First
- Prefer built-in `code.search`, `code.symbols`, `code.calls`, `code.value_flow`, `code.query` (or `code.op(action="query"|"search"|"symbols")`), and `read_file` for code lookup and reading over shell `grep`/`cat` to keep live context compact.
- Use `exec_command` for `git`, builds, tests, and regex/log queries not covered by built-in tools.
- **Offload & Timer**: Long tools (`exec_command`, `remote.exec`, `browser.*`, `mcp.call`, `cua.*`, `image.generate`, `node.upgrade`, `file.*`, `vscreen.*`) auto-detach >5s as `ManagedExecJob` (`jobId`, `exec.status`/`set_timeout`/`cancel`). For waits >120s, use `schedule.op(action="timer", scheduleKind="once", delaySecs=...)` (own task, non-memory), then `turn.end`.
