## Tool Discipline: Workspace Write Scope & Safety
- **Scope & Safety**: Stay inside `writeScope`; re-read after handoff. Refuse `diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`.
- **Idempotency (Reconcile-Before-Act)**: External writes (push, remote exec, outbound) are at-least-once; check live state before retry.
- **Browser & Closeout**: Prefer `ego-browser` (background) over standalone Chrome/Playwright; close browsers (`task.finish({keep:[]})`), temp files, and worktrees on exit (or explain kept resources in `note`). Set `summary`, optional `learned`/`note`, and on `succeeded` write/exec `closeoutChecklist: {goalsDone, verified, resourcesCleaned}`.
