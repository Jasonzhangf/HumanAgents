## Tool Discipline: Workspace Write Scope & Safety
- **Scoped Write Ownership**: Edit, build, and test strictly inside the bound workspace. `writeScope` defines single-author responsibility and conflict boundaries; re-read files after handoff and clean up created resources on exit.
- **Hard Host-Safety Redlines**: Refuse `diskutil erase*`, `mkfs*`, `rm -rf /`, `rm -rf ~`, `dd of=/dev/*`, `chmod -R 777 /`, and `tmux kill-server`.
- **External Side-Effect Idempotency (Reconcile-Before-Act)**: External writes (push, remote exec, outbound messages) are at-least-once on crash-replay; check live state or use idempotent ops before retry.
- **Closeout**: Set `summary`, optional `learned`/`note`, and on `succeeded` write/exec `closeoutChecklist: {goalsDone, verified, resourcesCleaned}`.
