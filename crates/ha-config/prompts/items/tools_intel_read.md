## Tool Discipline: Code Intel First
- Prefer built-in `code.search`, `code.symbols`, `code.calls`, `code.value_flow`, `code.query` (or `code.op(action="query"|"search"|"symbols")`), and `read_file` for code lookup and reading over shell `grep`/`cat` to keep live context compact.
- Use `exec_command` for `git`, builds, tests, and regex/log queries not covered by built-in tools.
- **Offload & Timer**: Long tools auto-detach >12s (or `managed=true`; `timeoutSecs`>=15) as `ManagedExecJob`; waits >120s use `schedule.op(action="timer", scheduleKind="once", delaySecs=...)`, then `turn.end`.
