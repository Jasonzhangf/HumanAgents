# Permission and project boundaries

Permission and project boundaries keep each project's runtime isolated: a project agent cannot message another project's implicit worker, cannot schedule timers into another project, and cannot create the global patrol singleton. This feature verifies both the denial and the absence of side effects through public HTTP endpoints.

## Sub-features

- `cross-project-implicit-comm-denial` rejects `comm.send` from one project's explicit agent to another project's implicit agent and leaves the target inbox empty.
- `cross-project-timer-isolation` rejects a recurring timer targeting another project while allowing a same-project recurring timer.
- `global-patrol-singleton` rejects `patrol.create` from a non-global project agent and leaves `patrol.list` unchanged.

## How to get to it (user POV)

- A user runs two workspaces/projects and asks an agent in project A to contact a worker or schedule work in project B.
- The WebUI/Task kernel tool surface returns a permission denial reason instead of silently accepting cross-project work.
- A project-scoped agent attempts to schedule a timer for another project or create a global patrol job.

## Driving it with verify-humanagent.sh

Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>` against the isolated fake-provider server. The drive step creates two temporary workspace projects (`Workspace A` and `Workspace B`) and one blocked task each, then records:

- `perm_workspace_a.json` / `perm_workspace_b.json`: workspace creation readbacks with project IDs.
- `perm_comm_deny.json`: `comm.send` to `<projectB>:implicit` is denied with `跨项目封装红线`.
- `perm_inbox_b.json`: project B's `comm.inbox` remains empty after the denied send.
- `perm_timer_deny.json`: recurring `timer.schedule` targeting project B is denied with `单项目定时任务隔离`; `perm_timer_list_b.json` confirms no persisted job.
- `perm_timer_allow.json`: same-project recurring timer is allowed.
- `perm_patrol_deny.json`: non-global `patrol.create` is denied with `全局持久化单例`; `perm_patrol_list.json` confirms no persisted job.
- `permission_boundary.json`: aggregated check flags and denial reason snippets; `manifest.json` lists `permission-and-project-boundaries` with `status: verified`.

## Gotchas

- The permission checks rely on a blocked anchor task plus a dependent queued task so the caller task remains live; using a terminal fake-provider task changes the task holder and bypasses the intended agent identity.
- Denial-only assertions are insufficient; the drive also reads back the target inbox/timer/patrol lists to prove no side effect was persisted.
- `workspace/new` creates an isolated project within the throwaway run directory; never run this drive against a live host daemon.