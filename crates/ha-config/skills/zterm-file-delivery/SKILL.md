---
name: zterm-file-delivery
description: "Deliver files to mobile/desktop devices, manage shared File Hub (T2S NAS), and run incremental directory sync via cold-bridge tool.call(name=\"file.*\")."
disable-model-invocation: false
user-invocable: true
---

# ZTerm File Delivery & Sync Skill

Covers device file delivery, delivery receipts, shared File Hub, and incremental directory sync via Layer-2 cold-bridge `tool.call(name, arguments)` (keeping `file.*` schemas out of hot L1 tools). For image creation or editing, load `image-generation`.

## 1. Device File Delivery (`tool.call(name="file.deliver", ...)`)

Backed by local ZTerm Daemon `/api/v1/deliveries` (64 MiB per-file ceiling):

- Send file: `tool.call(name="file.deliver", arguments={"action":"send","path":"<localPath>","target":"mobile","message":"Optional note"})`
  - `target`: defaults to `"mobile"` (delivers to online phones immediately, or queues 48h for the most recently active phone to resume into `Download/zterm` with a system notification); also accepts `"all"` or a specific `deviceId`/name.
- List deliveries: `tool.call(name="file.deliver", arguments={"action":"list"})`
- Check single receipt: `tool.call(name="file.deliver", arguments={"action":"status","attachmentId":"<id>"})`

## 2. Shared File Hub (`tool.call(name="file.hub", ...)`)

Backed by local ZTerm Daemon `/v1/file-hub/*` (for `> 64 MiB` artifacts or persistent cross-machine sharing on T2S NAS):

- `tool.call(name="file.hub", arguments={"action":"config"})`: inspect File Hub config and storage node.
- `tool.call(name="file.hub", arguments={"action":"list"})`: list shared files.
- `tool.call(name="file.hub", arguments={"action":"put","path":"<localPath>","fileName":"...","note":"..."})`: stream-upload local file.
- `tool.call(name="file.hub", arguments={"action":"pull","itemId":"<id>","destDir":"..."})`: download with SHA-256 verification.
- `tool.call(name="file.hub", arguments={"action":"delete","itemId":"<id>"})`: delete shared item.

## 3. Incremental Directory Sync (`tool.call(name="file.sync", ...)`)

Wraps `zterm sync ... --json` (uncompressed, per-file SHA-256 delta diffing with HTTP Range resume):

- `tool.call(name="file.sync", arguments={"action":"publish","source":"...","target":"...","channel":"...","exclude":[...]})`
- `tool.call(name="file.sync", arguments={"action":"pull","source":"...","target":"...","channel":"...","preserve":[...]})`
- `tool.call(name="file.sync", arguments={"action":"status","target":"..."})`

## 4. Authorization Scope

- Authorized across `CEO`, `Explicit`, `Implicit`, `Worker`, `Patrol`, and `TechMaster` via `tool.call(name="file.deliver"|"file.hub"|"file.sync", arguments={...})`.
