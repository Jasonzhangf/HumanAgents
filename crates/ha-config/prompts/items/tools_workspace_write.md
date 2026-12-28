## Tool Discipline: Workspace Write Scope & Safety
- **Scope & Safety**: Stay inside `writeScope`; re-read after handoff. Refuse `diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`.
- **Idempotency (Reconcile-Before-Act)**: External writes (push, remote exec, outbound) are at-least-once; check live state before retry.
- **Shared Worktree & Closeout**: Leaf workers edit only `writeScope` (no `git` mutators/`wt-*` in shared trees). Dedicated worktree owners clean via `wt-ship` / `wt-clean --path <path> --apply` (never blanket). Close `ego-browser` via script API `task.finish({keep:[]})` (not a kernel tool). Set `summary`, `learned`/`note`, `closeoutChecklist: {goalsDone, verified, resourcesCleaned}`.
