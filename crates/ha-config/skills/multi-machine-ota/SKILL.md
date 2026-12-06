---
name: multi-machine-ota
description: HumanAgent 多机操作、远端建项目与巡检、ZTerm 远端 Shell 执行、本地密码保险箱提权及集群静默 OTA 升级的唯一标准入口。禁止先用 shell 翻文件或查 CLI 探路，直接调用内置工具一步到位。
---

# Multi-Machine Operations & OTA Skill（multi-machine-ota）

本 Skill 随 `humanagent-rs` 内置分发到 `~/.humanagent/skills/multi-machine-ota/SKILL.md` 与 `~/.agents/skills/multi-machine-ota/SKILL.md`。

## 0. 零探路红线（最高优先）

收到多机器任务时，严禁先跑 `shell` 去 `cat ~/.humanagent/*.json`、`ls ~/.agents/skills/`、`which zterm`、`which humanagent-rs` 或 `zterm list` 探路。所有多机能力均已内置为内核工具，直接按表调用：

| 意图 | 直接调用的唯一内置工具 | 说明 |
| --- | --- | --- |
| 查所有机器、在线状态、IP、集群节点与密码库状态 | `remote.machines()` | 1 次返回全量 ZTerm 设备 + 集群 Peer + Vault 脱敏状态 |
| 在远端机器执行命令、建目录、查网络/日志 | `remote.exec(device, command, useSudo?, timeoutSec?, purpose?)` | 把检查和动作合并为 1 条命令，不拆成多次小命令 |
| 在远端机器创建并注册项目工作区 | `workspace.create(cwd, name?, projectName?, machineId, machineName?)` | 自动创建项目并生成 `<projectId>:explicit` 显式 Agent |
| 给项目配置定时巡检（失败自动唤醒显式 Agent） | `patrol.create(title, description, checkPrompt, scheduleKind, intervalMinutes?, timeOfDay?, deliverToAgentKey, projectId)` | `deliverToAgentKey` 填 `<projectId>:explicit` |
| 单节点或全集群静默升级 | `node.upgrade(nodeId="<peer|all>", onlySilentPlatforms=true, force=true)` | Linux/OpenWrt 自动静默升级并支持失败回滚 |
| 远端/本机浏览器自动化与人工接管 | `browser.nodes()` / `browser.op(...)` / `browser.takeover(...)` | 经 ZTerm 统一调用本机或远端浏览器 |

## 1. 标准速通流程：在远端机器建项目 + 挂巡检 + 失败唤醒显式 Agent

整个流程只需 3～4 次内置工具调用，严禁多余探测：
1. `remote.machines()`：确认目标机器 `deviceId`（如 `homewrt`、`coder2`、`hk-vps`）在线。
2. `remote.exec(device="<deviceId>", command="mkdir -p <cwd> && uname -a")`：1 次完成远端建目录与基础环境确认。
3. `workspace.create(cwd="<cwd>", name="<工作区名>", projectName="<项目名>", machineId="<deviceId>", machineName="<deviceId>")`：直接注册远端项目并拿到 `projectId`。
4. `patrol.create(projectId="<projectId>", title="...", description="...", checkPrompt="使用 remote.exec(device='<deviceId>', ...) 检查 ...；失败时汇报根因与修复动作", scheduleKind="interval", intervalMinutes=15, deliverToAgentKey="<projectId>:explicit")`：挂上持久巡检，异常自动投递给该项目显式 Agent 处理。

如需远端本机脚本（如 OpenWrt `crontab`）零 token 空转、仅失败时触发，可直接在远端调用 `humanagent-rs send --project <projectId> --stdin`（见 `humanagent-cli` Skill）。

## 2. OpenWrt / Linux 远端执行避坑规范

- OpenWrt 单会话串行：OpenWrt 节点（如 `homewrt`、`officewrt`、`hkwrt`）只提供单个 `ash` 会话，严禁对同一台路由器并发发起多条 `remote.exec`。
- 禁止 heredoc 写文件：在 OpenWrt `ash` 中执行 `remote.exec` 时，严禁使用多行 `cat <<EOF`，改用单行 `echo '<base64>' | base64 -d > <file>` 或 `printf`。
- 提权与脱敏：需要 `sudo` 时传 `useSudo=true`，运行时从 `~/.humanagent/security/machine-vault.json` 经 `stdin` 自动注入密码并脱敏输出，严禁把密码写进命令或日志。
- 破坏性命令拦截：严禁执行 `rm -rf /`、`mkfs`、`dd of=/dev/*`、`tmux kill-server` 等高危命令。
- 节点身份防重复：修改远端 `node.json` 时必须保留完整字段（`nodeId`、`os`、`arch`、`role`、`leaseEpoch`、`port`、`installedAt`、`updatedAt`）并清理旧 `cluster-state.json`，防止退回 `local-node` 导致集群重复节点。

## 3. 平台 OTA 升级策略矩阵

| 平台 | `platformFamily` | 静默更新 | 自动权限修复 | 服务管理 | 说明 |
| --- | --- | --- | --- | --- | --- |
| OpenWrt | `openwrt` | 是 | 是 | `procd` (`/etc/init.d/humanagent-rs`) | 静态 musl 二进制，支持故障自动回滚 |
| Linux (systemd) | `linux-systemd` | 是 | 是 | `systemd-system` / `systemd-user` | 自动权限对齐与静默重启 |
| Linux (通用/容器) | `linux-generic` | 是 | 是 | `direct` | 自动目录与可执行位对齐 |
| macOS | `macos` | 否（需人工确认） | 否（TCC 强制） | `launchd` | TCC 权限与首次安装须人工确认 |
| Android | `android` | 否（需人工确认） | 否（系统安装器） | `apk-ota` | 应用安装与系统权限由系统弹窗确认 |

### 升级触发方式
- 单节点：`node.upgrade(nodeId="<peer>", force=true, restart=true)`（直连优先，不可达自动走 ZTerm 隧道）。
- 全集群静默批量升级：`node.upgrade(nodeId="all", onlySilentPlatforms=true, force=true)`（自动跳过 macOS / Android）。
- 应急回滚：`remote.exec(device, "humanagent-rs daemon rollback && humanagent-rs daemon restart")`。
