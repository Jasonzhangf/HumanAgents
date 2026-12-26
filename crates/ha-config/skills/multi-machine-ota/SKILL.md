---
name: multi-machine-ota
description: HumanAgent 多机操作、远端建项目与全局聚合巡检、ZTerm 远端 Shell 执行、本地密码保险箱提权及集群静默 OTA 升级的唯一标准入口。禁止先用 shell 翻文件或查 CLI 探路，直接调用内置工具一步到位。
disable-model-invocation: true
user-invocable: true
---

# Multi-Machine Operations & OTA Skill（multi-machine-ota）

本 Skill 随 `humanagent-rs` 内置分发到 `~/.humanagent/skills/multi-machine-ota/SKILL.md` 与 `~/.agents/skills/multi-machine-ota/SKILL.md`。

## 0. 零探路红线（最高优先）

收到多机器任务时，严禁先跑 `shell` 去 `cat ~/.humanagent/*.json`、`ls ~/.agents/skills/`、`which zterm`、`which humanagent-rs` 或 `zterm list` 探路。所有多机能力均已内置为内核工具，直接按表调用：

| 意图 | 直接调用的唯一内置工具 | 说明 |
| --- | --- | --- |
| 查所有机器、在线状态、IP、集群节点与密码库状态 | `remote.machines()` | 1 次返回已登录 ZTerm 账号下全部在线/离线 daemon 设备（含仅 ZTerm 可远程执行与已接入 HumanAgent 的节点）+ 集群 Peer + Vault 脱敏状态 |
| 在远端机器执行命令、建目录、查网络/日志 | `remote.exec(device, command, session?, cwd?, ttl?, useSudo?, timeoutSec?, purpose?)` | 支持持久 `session` / `cwd` / `ttl`，自动适配 POSIX 与 Windows PowerShell 以及多行/`#` 注释命令包装；合并为 1 条命令执行 |
| 在远端机器创建并注册项目工作区 | `workspace.create(cwd, name?, projectName?, machineId, machineName?)` | 自动创建项目并生成 `<projectId>:explicit` 交互 Agent |
| 配置全局双轨聚合巡检（脚本异常才唤醒 `global:patrol`） | `patrol.create(title, description, checkPrompt, scheduleKind, intervalMinutes?, timeOfDay?, targetProjectIds?, scriptCommand?, deliverToAgentKey?)` | CEO 专用；常规用 `scriptCommand` 零 Token 直跑，异常才投递；单项目普通定时任务改用 `timer.schedule` |
| 单节点或全集群静默升级 | `node.upgrade(nodeId="<peer|all>", onlySilentPlatforms=true, force=true)` | Linux/OpenWrt 自动静默升级并支持失败回滚 |
| 远端/本机浏览器自动化与人工接管 | `browser.nodes()` / `browser.op(...)` / `browser.takeover(...)` | 经 ZTerm 统一调用本机或远端浏览器 |

## 1. 标准速通流程：在远端机器建项目 + 纳入全局双轨聚合巡检

整个流程只需 3～4 次内置工具调用，严禁多余探测：
1. `remote.machines()`：确认目标机器 `deviceId`（如 `homewrt`、`coder2`、`hk-vps`）在线。
2. `remote.exec(device="<deviceId>", command="mkdir -p <cwd> && uname -a")`：1 次完成远端建目录与基础环境确认。
3. `workspace.create(cwd="<cwd>", name="<工作区名>", projectName="<项目名>", machineId="<deviceId>", machineName="<deviceId>")`：直接注册远端项目并拿到 `projectId`。
4. 由 `global:ceo` 纳入全局聚合巡检（`patrol.create` 或 `patrol.update` 合并到既有全局巡检任务，`targetProjectIds` 加入 `<projectId>`，优先配置聚合检查脚本 `scriptCommand` 实现零 Token 例行探活、失败才投递 `global:patrol` → `<projectId>:explicit`）。若仅为该项目自身的周期业务动作，则在该项目内使用 `timer.schedule(scheduleKind="interval"|"daily", ...)`。

如需远端本机脚本（如 OpenWrt `crontab`）零 token 空转、仅失败时触发，可直接在远端调用 `humanagent-rs send --project <projectId> --stdin`（见 `humanagent-cli` Skill）。

## 2. OpenWrt / Linux 远端执行避坑规范

- OpenWrt 单会话串行：OpenWrt 节点（如 `homewrt`、`officewrt`、`hkwrt`）只提供单个 `ash` 会话，严禁对同一台路由器并发发起多条 `remote.exec`。
- 禁止 heredoc 写文件：在 OpenWrt `ash` 中执行 `remote.exec` 时，严禁使用多行 `cat <<EOF`，改用单行 `echo '<base64>' | base64 -d > <file>` 或 `printf`。
- 提权与脱敏：需要 `sudo` 时传 `useSudo=true`（仅 POSIX 节点；Windows PowerShell 节点不支持 Unix `sudo`），运行时从 `~/.humanagent/security/machine-vault.json` 经 `stdin` 自动注入密码并脱敏输出，严禁把密码写进命令或日志。
- 自动命令安全包装：通过 `zterm exec --json -- <cmd>` 单参数直传（不再拼接 `sh -lc`），多行脚本、`<<` 或带未引号 `#` 注释的命令自动按平台做 base64 包装，避免 `zterm-cli` 行尾标记被注释吞掉或跨参数丢引号。
- UI / HTTP 一键远端执行：设置页「账号」Tab 与 `POST /api/op/zterm/global`（`op="zterm.exec"`）、`GET /api/query/zterm/sessions?device=<id>` 支持对同账号下所有在线 ZTerm 机器一键执行命令与查询会话。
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

## 4. 双运行时不死底座（Guardian + Ultra-Low-Power）

VPS 与 OpenWrt 边缘节点可启用三级功耗档位的极限档 `--ultra-low-power`（并发 1..=2、60s CEO 心跳、64 槽 SSE 重放环、禁每日全量备份与外围插件 `qqbot`/`agy`/`pi`/`browser_bridge`/`image_gen`/`mcp`/`hot_override`/`patrol_jobs` Fail-Closed 拒载、默认 `max_sessions_mb=128`），并由冻结在 `releases/bedrock/humanagent-rs`（`0555`）的 `guardian` 子命令常驻守护公网 `:10086`：

- 封存底座：`humanagent-rs guardian seal-bedrock --from-current --data-root <dir> --confirm`（也支持 `--binary <path>`、`--safe-backup-provider <id>`、`--safe-backup-url <url>`、`--safe-backup-model <model>`、`--normal-power`；HTTP 接口为 `POST /api/guardian/seal-bedrock` 且必须带 `confirm: true`）。`scripts/stage-ota-release.sh --seal-bedrock` 可在发布时同步更新安全底座且不重启在途进程。
- 启动与安装：`humanagent-rs guardian run --host 0.0.0.0 --port 10086 --active-port 10087 --canary-port 10088 --data-root <dir> --ultra-low-power --headless`；跨平台服务模板支持 `render-systemd`、`render-openwrt`、`render-launchd` 与 `install`（macOS 仅输出 plist，仍须走 `scripts/install-macos-signed.sh` 固定签名）。
- 安全保底模型（`[safe_backup_provider]`）：在 `config.toml` 配置 `providerId` / `baseUrl` / `protocol` / `model`（例如本机 `rcc-10000` + `omlx/Qwen4-35B-A3B-oQ8e-mtp`），运行时自动追加为 `global_fallback_providers` 最终保底，且 `seal-bedrock` 会将其完整写入只读 `config.bedrock.toml`（含 `apiKey` 时自动锁定 `0400`）。
- 状态与审计：`GET /api/guardian/status`、`GET /api/guardian/events?limit=50`（落盘 `releases/guardian-events.jsonl`，4 MiB 轮转）。
- 沙箱金丝雀与 Commit-Confirmed 观察期：`POST /api/guardian/canary`（`{ binaryPath, version?, promote?, probationSecs? }`）先在独立沙箱 `canary/<release-id>/` 验证，转正后观察期内指针仅驻留内存（重启即自动回到标准版），通过或显式 `POST /api/guardian/commit` 才持久化并清理旧 `rel-*`。可用内存 `<512 MB` 时自动切串行模式防 OOM。
- 按请求指定版本派发：请求头 `X-HA-Runtime-Target: active|candidate|bedrock|<release_id>` 或 `POST /api/guardian/dispatch`；紧急回退 `POST /api/guardian/rollback`。
