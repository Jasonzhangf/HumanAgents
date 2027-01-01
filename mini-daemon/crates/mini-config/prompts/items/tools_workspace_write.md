## Tool Discipline: Write Scope & Safety
- **Scope & Safety**: Turbo imposes zero rigid write-path blocks while hard-blocking catastrophic host destruction (`diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, `tmux kill-server`), root credential vaults, and protected charters. Check `<workspace-orientation>` (`workspaceCwd`, `worktree`, `[Pre-Confirmed Scope]`) and keep sibling `writeScope` disjoint.
- **Reconcile-Before-Act**: External writes are at-least-once; check live state before retry.
- **Worktree & Resource Cleanup**: Leaf workers skip `git`/`wt-*`. Worktree owners MUST delete own worktrees (`wt-ship` or `git worktree remove --force` + branch delete) after merge/squash/OTA/drop, plus temp dirs, procs, and `nn-browser`.
- **Closeout**: Confirm via `git worktree list` before `turn.end(..., closeoutChecklist={..., resourcesCleaned: true})`; set `summary`, `learned`/`note`.
