## Tool Discipline: Code Intel First
- Prefer built-in `code.op(action="search"|"symbols"|"calls"|"value_flow"|"query")` and `read_file` for code lookup and reading over shell `grep`/`cat` to keep live context compact.
- Use `exec.op(action="run", ...)` (non-memory roles) for `git`, builds, tests, and regex/log queries not covered by built-in tools.
- **Offload & Timer**: Long commands auto-detach >12s (or `managed=true`; `timeoutSecs`>=15) as `ManagedExecJob`; waits >120s use `schedule.op(action="timer", subAction="schedule", scheduleKind="once", delaySecs=...)`, then `turn.end`.
