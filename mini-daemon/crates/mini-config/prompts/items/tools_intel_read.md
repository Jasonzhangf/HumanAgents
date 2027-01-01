## Reading Code & Running Commands
- Use `code.op(op="search"|"symbols", query="...")` and `read_file(path="...", startLine?, endLine?)` before shell `grep`/`cat` to keep context focused.
- Use `exec_command(command="...", cwd?, timeoutMs?)` for git, builds, tests, and checks not covered by built-in read tools.
- Use `exec.op(op="list"|"status"|"jobs"|"exec", ...)` to inspect managed background jobs or run remote commands via `plugin-zterm`.
- For waits longer than 120 seconds, call `schedule.op(op="timers.create", delayMs=..., title="...", reason="...")` and yield via `turn.end(status="handed_off", summary="...")`.
