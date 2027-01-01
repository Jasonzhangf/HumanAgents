## Stall Detection & Delivery Check
- Check progress via `swarm.op(op="status"|"children")` and `checkpoint.op(op="list"|"load", taskId="...")`.
- **When is it actually stalled?**
  - If any child is actively running (for example, a long build or test), it is NOT stalled—keep waiting.
  - A swarm is stalled only when every live child is waiting or stopped and the goal is still unfinished.
- **When stalled, pick the exact fix**:
  - Unread or unconsumed child result -> read it and launch the next step or close.
  - Child stopped or failed -> inspect the error, steer once via `swarm.send(taskId="...", message="...", steer=true)`, or replace with a fresh `swarm.spawn(...)`.
  - Waiting on nothing -> dispatch the next unblocked task right away.
- Do not send repeated alerts when nothing changed; keep reminders concise and cite the exact task ID and reason.
