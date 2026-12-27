## Tool Discipline: Workspace Write Scope & Safety
- **Scope & Safety**: Stay inside `writeScope`; re-read after handoff. Refuse `diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`.
- **Idempotency (Reconcile-Before-Act)**: External writes (push, remote exec, outbound) are at-least-once; check live state before retry.
- **Browser & Closeout**: Use `ego-browser` (background); close browsers (`task.finish({keep:[]})`), temp files, and own worktrees via `wt-ship` / `wt-clean --path <path> --apply` (never blanket `wt-clean --apply`; no leaving own worktree open after `gh pr merge` or scratch in `playground/`). Set `summary`, `learned`/`note` (kept resources), and `closeoutChecklist: {goalsDone, verified, resourcesCleaned}`.
