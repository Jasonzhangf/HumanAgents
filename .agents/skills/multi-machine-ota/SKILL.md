---
name: multi-machine-ota
description: HumanAgent 多机自动升级（客户端拉取 + 远端强制推送、Linux/OpenWrt 静默更新与权限自动修复）及基于 ZTerm Daemon 的远端机器枚举、Shell 执行与本地密码保险箱调用指南。
---

# Multi-Machine OTA & Remote Shell Skill

本 Skill 供 CEO、项目显式 Agent 与隐式编排 Agent 执行多机运维、远端升级和跨机 Shell 命令时遵循。

## 1. 平台更新与权限策略矩阵

| 平台 | `platformFamily` | 静默更新 | 自动权限修复 | 服务管理 | 说明 |
| --- | --- | --- | --- | --- | --- |
| OpenWrt | `openwrt` | 是 | 是 | `procd` (`/etc/init.d/humanagent`) | 自动放行目录/二进制权限与重启，支持故障自动回滚 |
| Linux (systemd) | `linux-systemd` | 是 | 是 | `systemd-user` / `systemd-system` | 自动完成权限对齐与静默重启 |
| Linux (通用/容器) | `linux-generic` | 是 | 是 | `direct` | 自动完成目录与可执行位权限对齐 |
| macOS | `macos` | 否（需人工确认） | 否（TCC 强制） | `launchd` | TCC 权限与首次安装必须由用户手动确认 |
| Android | `android` | 否（需人工确认） | 否（系统安装器） | `apk-ota` | 应用安装与系统权限由系统弹窗人工确认 |

## 2. 枚举远端机器与查看保险箱状态

优先调用内置工具 `remote.machines`（底层继承已打通的 ZTerm Daemon 与集群节点目录）：
- 返回所有 ZTerm 在线/离线设备（`deviceId`、名称、OS、Arch、Tailscale/LAN IP）、集群 Peer 状态，以及本地安全保险箱（`~/.humanagent/security/machine-vault.json`，0600 权限）中各机器是否已保存 `sudoPassword`（绝不返回明文密码）。
- HTTP 只读接口：`GET /api/nodes`、`GET /api/security/vault`。

## 3. 远端更新的两种触发方式

### 方式 A：WiFi 自动暂存与用户自主重启（默认推荐，不打断推理）
- 暂存最新构建（不重启运行中的 Daemon）：运行 `scripts/stage-ota-release.sh` 或 `humanagent-rs daemon stage --binary <PATH> --ui-dir docs/ui --version <VER>`，或调用 `POST /api/daemon/update/stage`。连续发布多版本时自动覆盖并清理旧暂存包，只保留最新版本。
- WiFi 后台自动下载：Daemon 后台轮询与 Android 客户端在 WiFi/有线网络下自动拉取最新版本到暂存区（移动网络不自动下载），完成后通过 SSE（`daemon.update_ready`）或原生桥接点亮顶部蓝色按钮「重启更新 →」。
- 用户按需重启：用户确认合适时机后点击「重启更新 →」触发 `POST /api/daemon/update/apply-restart`（激活新二进制、macOS 自动按 `ai.humanagent.daemon` 重签、同步 UI 并优雅重启）。
- 仅查询状态：`GET /api/daemon/update/status`、`GET /api/daemon/update/check`；非重启拉取：`POST /api/daemon/update/pull`（传 `restart: false`）。
- Linux / OpenWrt 节点如需立即静默升级可传 `restart: true`；macOS / Android 节点默认仅暂存，等待用户点击确认。

### 方式 B：远端强制推送（Remote Force Upgrade）
1. 先将目标架构二进制上传到主节点制品库：`PUT /api/daemon/releases/artifacts/{os}/{arch}`（如 `linux/x86_64`、`linux/aarch64`）。
2. 单节点强制更新：调用 `node.upgrade(nodeId="<peer>", force=true, restart=true)`（或 `POST /api/nodes/{nodeId}/upgrade`）。优先直连 HTTP，不可达时自动经 ZTerm HTTP Tunnel 投递；远端自动暂存 `releases/current`（保留 `previous`）、执行 Linux/OpenWrt 自动权限修复并健康检查重启，失败自动回滚。
3. 全集群静默批量更新：调用 `node.upgrade(nodeId="all", onlySilentPlatforms=true, force=true)`（或 `POST /api/nodes/upgrade-all`），自动静默升级所有 Linux 与 OpenWrt 节点，并跳过需人工确认的 macOS / Android 节点。

## 4. 通过 ZTerm 直接执行远端 Shell（支持本地保险箱提权）

- 内置工具：`remote.exec(device, command, useSudo?, timeoutSec?, purpose?)`
- HTTP 接口：`POST /api/nodes/{nodeId}/exec`
- 提权规范：需要 root/sudo 时传 `useSudo=true`，运行时从 `~/.humanagent/security/machine-vault.json` 读取对应机器的 `sudoPassword` 通过 `stdin` 注入 `sudo -S -p ''`，并在返回前自动脱敏 `stdout`/`stderr`，严禁将任何密码写入日志、聊天记录或命令参数。
- 安全底线：复用 Turbo 破坏性命令拦截器，禁止在远端执行 `rm -rf /`、`mkfs`、`dd of=/dev/*`、`tmux kill-server` 等高危系统破坏命令。
- 应急救援：当目标节点 Daemon HTTP 与隧道均不可达时，使用 `remote.exec(device, "humanagent-rs daemon rollback && humanagent-rs daemon restart")` 或 `POST /api/nodes/{nodeId}/rescue` 执行带外恢复。
