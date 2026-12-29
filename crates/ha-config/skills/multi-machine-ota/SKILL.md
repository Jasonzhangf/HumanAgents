---
name: multi-machine-ota
description: "Multi-machine execution, remote workspace creation, ZTerm remote_run with vault sudo, OpenWrt serial rules, silent cluster OTA, and Guardian bedrock SOP."
disable-model-invocation: false
user-invocable: true
---

# Multi-Machine Operations & OTA Skill (`multi-machine-ota`)

## 0. Zero-Shell-Probing Redline

Never run shell probes (`cat ~/.humanagent/*.json`, `ls ~/.agents/skills/`, `which zterm`, `zterm list`) on multi-machine tasks. Call the built-in kernel primitives directly:

| Intent | Direct Built-In Call | Notes |
| --- | --- | --- |
| List machines, online state, IPs, cluster peers & Vault state | `exec.op(action="machines")` | Single call returns all ZTerm daemon devices, cluster peers, and redacted Vault state |
| Execute remote commands, create dirs, inspect logs/network | `exec.op(action="remote_run", device=..., command=..., session?, cwd?, ttl?, useSudo?, timeoutSecs?, purpose?)` | Persistent `session`/`cwd`/`ttl`, auto-wraps POSIX & Windows PowerShell multiline/`#` scripts |
| Create & register a remote project workspace | `tool.call(name="workspace.create", arguments={"cwd": "...", "name": "...", "projectName": "...", "machineId": "...", "machineName": "..."})` | Registers remote project and initializes `<projectId>:explicit` |
| Register global zero-token dual-track patrol | `schedule.op(action="patrol_create", ...)` | CEO-owned; runs `scriptCommand` at 0 tokens and wakes `global:patrol` only on anomalies |
| Silent single-node or cluster-wide OTA | `tool.call(name="node.upgrade", arguments={"nodeId": "<peer|all>", "onlySilentPlatforms": true, "force": true})` | Silent upgrade + auto-rollback on Linux/OpenWrt |
| Remote/local browser automation | `exec.op(action="run"|"remote_run", ...)` invoking `nn-browser` / `ego-browser` | Uses isolated profiles (`iso-search`) or `ego-browser` takeover |

## 1. Standard Fast-Path: Remote Workspace + Global Dual-Track Patrol (3–4 Calls)

1. `exec.op(action="machines")`: confirm target `deviceId` (e.g. `homewrt`, `coder2`, `hk-vps`) is online.
2. `exec.op(action="remote_run", device="<deviceId>", command="mkdir -p <cwd> && uname -a")`: prepare directory and verify OS/arch in one call.
3. `tool.call(name="workspace.create", arguments={"cwd": "<cwd>", "name": "<workspace>", "projectName": "<project>", "machineId": "<deviceId>", "machineName": "<deviceId>"})`: register workspace and obtain `projectId`.
4. `global:ceo` merges `<projectId>` into `targetProjectIds` via `schedule.op(action="patrol_create"|"patrol_update", ...)` with a zero-token `scriptCommand` (for project-local periodic tasks, use `schedule.op(action="timer", subAction="schedule", scheduleKind="interval"|"daily", ...)`).

## 2. OpenWrt & Linux Remote Execution Rules

- **OpenWrt Single-Session Serial Rule**: OpenWrt routers (`homewrt`, `officewrt`, `hkwrt`) expose a single `ash` session—never fire concurrent `remote_run` calls against the same router, and never use multiline `cat <<EOF` heredocs on `ash` (use `echo '<base64>' | base64 -d > <file>` or `printf`).
- **Vault Sudo Injection**: Pass `useSudo=true` on POSIX nodes (never embed plaintext passwords in commands/logs; runtime injects from `~/.humanagent/security/machine-vault.json` via `stdin` and redacts output; unsupported on Windows PowerShell).
- **Destructive Command Ban & Node Identity**: Never run `rm -rf /`, `mkfs`, `dd of=/dev/*`, or `tmux kill-server`. When editing remote `node.json`, preserve all fields (`nodeId`, `os`, `arch`, `role`, `leaseEpoch`, `port`, `installedAt`, `updatedAt`) and remove stale `cluster-state.json`.

## 3. Platform OTA Matrix & Triggers

| Platform | `platformFamily` | Silent OTA | Auto Permission Fix | Service Manager |
| --- | --- | --- | --- | --- |
| OpenWrt | `openwrt` | Yes | Yes | `procd` (`/etc/init.d/humanagent-rs`, static musl + rollback) |
| Linux (systemd) | `linux-systemd` | Yes | Yes | `systemd-system` / `systemd-user` |
| Linux (generic/container) | `linux-generic` | Yes | Yes | `direct` |
| macOS | `macos` | No (HITL required) | No (TCC enforced) | `launchd` (`scripts/install-macos-signed.sh`) |
| Android | `android` | No (HITL required) | No (OS installer) | `apk-ota` |

- Single peer: `tool.call(name="node.upgrade", arguments={"nodeId": "<peer>", "force": true, "restart": true})` (direct first, ZTerm tunnel fallback).
- Cluster silent batch: `tool.call(name="node.upgrade", arguments={"nodeId": "all", "onlySilentPlatforms": true, "force": true})` (skips macOS/Android).
- Emergency rollback: `exec.op(action="remote_run", device="<peer>", command="humanagent-rs daemon rollback && humanagent-rs daemon restart")`.

## 4. Dual-Runtime Immortal Bedrock (`guardian` + `--ultra-low-power`)

- Seal bedrock (`releases/bedrock/humanagent-rs`, `0555`): `humanagent-rs guardian seal-bedrock --from-current --data-root <dir> --confirm` (or `POST /api/guardian/seal-bedrock` with `confirm: true`; `scripts/stage-ota-release.sh --seal-bedrock` updates bedrock without restarting active turns; persists `[safe_backup_provider]` into `0400` `config.bedrock.toml`).
- Run guardian on `:10086` (`--active-port 10087 --canary-port 10088 --ultra-low-power --headless`); inspect via `GET /api/guardian/status` & `GET /api/guardian/events?limit=50`.
- Canary & Commit-Confirmed probation: `POST /api/guardian/canary` (`{ binaryPath, version?, promote?, probationSecs? }`) validates in `canary/<release-id>/`; pointer stays in-memory during probation (crash/reboot reverts automatically) until `POST /api/guardian/commit` (or `POST /api/guardian/rollback`). Route explicitly via `X-HA-Runtime-Target: active|candidate|bedrock|<release_id>`.
