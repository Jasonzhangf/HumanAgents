---
name: zterm-file-delivery
description: 通过 ZTerm 内置工具向手机/桌面终端投递文件、管理共享 File Hub（T2S）与执行目录增量同步；生图创作见 image-generation。
disable-model-invocation: false
user-invocable: true
---

# ZTerm File Delivery & Sync Skill

本技能仅负责文件投递、回执查询、共享中转站（File Hub）与目录增量同步。需要生成或编辑图片时，请使用独立的 `image-generation` Skill。

## 1. 终端文件投递 `file.deliver`

对接本机 ZTerm Daemon `/api/v1/deliveries`（单文件上限 64 MiB）：

- 发送文件：`file.deliver({ action: "send", path, target?, message? })`
  - `target`：默认 `"mobile"`（优先投递在线手机；均离线时仅投递最近活跃的一台真实手机并进入 48h 离线队列，上线后自动断点拉取至手机 `Download/zterm` 并弹出系统通知）；也可传 `"all"` 或具体 `deviceId` / 设备名。
  - `message`：可选附带说明文字。
- 查询投递列表：`file.deliver({ action: "list" })`
- 查询单笔回执：`file.deliver({ action: "status", attachmentId })`

## 2. 共享文件中转站 `file.hub`

对接本机 ZTerm Daemon `/v1/file-hub/*`（适合超过 64 MiB 或跨机器持久共享，当前对接 T2S NAS）：

- `file.hub({ action: "config" })`：查看当前 File Hub 配置与存储节点。
- `file.hub({ action: "list" })`：列出共享站文件。
- `file.hub({ action: "put", path, fileName?, note? })`：上传本地文件（大文件自动流式上传）。
- `file.hub({ action: "pull", itemId, destDir? })`：按 SHA-256 校验拉取到本地。
- `file.hub({ action: "delete", itemId })`：删除共享文件。

## 3. 目录增量同步 `file.sync`

封装 `zterm sync ... --json`（免压缩、逐文件 SHA-256 增量比对、Range 断点续传）：

- `file.sync({ action: "publish", source, target, channel?, exclude? })`
- `file.sync({ action: "pull", source, target, channel?, preserve? })`
- `file.sync({ action: "status", target? })`

## 4. 边界说明

- `file.deliver` 仅推送本地已有文件，不会创建或修改图片内容。
- `file.deliver` / `file.hub` / `file.sync` 为按需直调接口，无需经 `tool_help` 展开；未直接挂载时可通过 `exec.op` 调用对应 `zterm` 子命令或交由具备权限的执行角色处理。
