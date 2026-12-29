## Tool Discipline: Write Scope & Safety
- **Scope & Safety**: Turbo skips write-permission approval; `writeScope` avoids sibling collisions. Refuse `diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`.
- **Reconcile-Before-Act**: External writes are at-least-once; check live state before retry.
- **Worktree & Closeout**: Leaf workers stay in `writeScope` (no `git`/`wt-*`). Owners clean via `wt-ship` / `wt-clean --path <p> --apply`. Close `ego-browser` via `task.finish({keep:[]})`. Set `summary`, `learned`/`note`, `closeoutChecklist`.
