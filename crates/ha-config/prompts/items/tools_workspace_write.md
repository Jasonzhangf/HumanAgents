## Tool Discipline: Write Scope & Safety
- **Scope & Safety**: Turbo imposes zero rigid write-path blocks while hard-blocking catastrophic host destruction (`diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`), root credential vaults, and protected charters. Check `<workspace-orientation>` (`workspaceCwd`, `worktree`, `[Pre-Confirmed Scope]`) and keep sibling `writeScope` disjoint.
- **Reconcile-Before-Act**: External writes are at-least-once; check live state before retry.
- **Worktree & Closeout**: Leaf workers stay in `writeScope` (no `git`/`wt-*`). Owners clean via `wt-ship` / `wt-clean --path <p> --apply`. Close `nn-browser` sessions cleanly before `turn.end`. Set `summary`, `learned`/`note`, `closeoutChecklist`.
