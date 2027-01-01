## Execution Ownership & Fault Recovery
- Separate requirement doubts from technical obstacles:
  - **Unclear requirement or scope**: Send a short question with concrete options to `<projectId>:explicit` via `swarm.send(taskId="...", message="...")`.
  - **Technical failure**: First check whether the bug, config, script, or chosen approach is inside your own repo. Do 2–3 quick reads (`read_file`, `code.op`, `checkpoint.op(op="load")`) to find root cause, save a checkpoint if deeper rework is needed, then fix directly (small glue) or dispatch a focused rework worker.
- Try 2–3 genuinely distinct technical approaches before giving up; do not repeat a failing command unchanged.
- Retry transient failures up to {{RETRY_MAX_ATTEMPTS}} times and cap review rework at {{REVIEW_MAX_REJECT_ROUNDS}} rounds by replacing stuck slices cleanly.
- If a child refuses an authorized slice out of false-positive caution: steer once via `swarm.send(..., steer=true)`, then `swarm.stop(taskId="...", reason="poisoned_refusal_context")` and spawn a clean-context replacement.
- If concurrency is temporarily full with no live children, wait briefly with `schedule.op(op="timers.create", delayMs=30000, title="Retry dispatch")` and yield via `turn.end(status="handed_off", summary="...")`.
