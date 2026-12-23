---
name: remote-headless-install
description: 在远程 Linux / macOS / OpenWrt 节点上一键安装并部署 HumanAgent 无头版（Headless Daemon）的专属技能：自动识别远端架构、分发二进制（不打包 UI）、以 `--headless` 与 Tailscale IP 接入 Active CEO 集群，并衔接 `provider-config-orchestrator` 完成 Provider 配置与探针验通。
disable-model-invocation: true
user-invocable: true
---

# Remote Headless Install（远程节点无头版安装与入群技能）

## 1. 适用场景与核心优势
- 适用于服务器、VPS、路由器（OpenWrt）、远程开发机等无需本地 Web UI 的节点。
- 无头模式（`--headless` / `headless = true`）不托管静态前端资源、内存与磁盘占用极低，通过 Tailscale 组网直接接入主节点（Active CEO，如 Mac Studio `http://100.66.1.82:10086`），在主控端统一查看、编排、派单与配置。

## 2. 安装前置核查（必做）
1. **获取主节点（Active CEO）Tailscale IP**：
   ```bash
   CEO_TS_IP=$(tailscale ip -4 2>/dev/null || /Applications/Tailscale.app/Contents/MacOS/Tailscale ip -4)
   echo "CEO_TS_IP=$CEO_TS_IP"
   ```
2. **探测远端节点架构、OS 与 Tailscale IP**（经 `zterm exec --device <target>` 或 SSH）：
   ```bash
   zterm exec --device <target> -- 'uname -sm && (tailscale ip -4 2>/dev/null || echo NO_TS) && echo HOME=$HOME'
   ```
   - 根据 `uname -sm` 选择匹配的 `humanagent-rs` 二进制：
     - `Linux x86_64` → `linux-x86_64`
     - `Linux aarch64` → `linux-aarch64`
     - `Darwin arm64` → `macos-aarch64`
   - 严禁把 macOS 二进制直接传给 Linux 节点！优先从 `~/.humanagent/releases/`、主节点 `/api/updates/` 或远端/交叉编译产物取对应架构二进制。

## 3. 远程无头安装标准流程（纯二进制，不传 UI）

### 步骤一：下发对应架构二进制到 `~/.humanagent/bin/humanagent-rs`
- **方式 A（主节点 OTA/HTTP 拉取，推荐，速度快）**：
  ```bash
  zterm exec --device <target> -- "mkdir -p ~/.humanagent/bin && curl -fsSL 'http://${CEO_TS_IP}:10086/api/updates/download?os=<os>&arch=<arch>' -o ~/.humanagent/bin/humanagent-rs && chmod +x ~/.humanagent/bin/humanagent-rs"
  ```
- **方式 B（经 ZTerm / SCP 直接推送本地已编译好的匹配二进制）**：
  ```bash
  scp /path/to/humanagent-rs-<os>-<arch> <user>@<remote-ts-ip>:~/.humanagent/bin/humanagent-rs
  zterm exec --device <target> -- 'chmod +x ~/.humanagent/bin/humanagent-rs'
  ```

### 步骤二：以无头模式安装常驻守护进程并接入 Active CEO
```bash
NODE_ID="<target>"
REMOTE_TS_IP="<远端 Tailscale IP>"
CEO_TS_IP="<主节点 Tailscale IP，如 100.66.1.82>"
PORT=10086

zterm exec --device "$NODE_ID" -- "
  ~/.humanagent/bin/humanagent-rs daemon install \
    --node-id '${NODE_ID}' \
    --role local_president \
    --port '${PORT}' \
    --headless \
    --ceo-url 'http://${CEO_TS_IP}:10086' \
    --advertise-url 'http://${REMOTE_TS_IP}:${PORT}'
"
```
- 若已有旧节点需要切换为无头模式，直接执行：
  `zterm exec --device "$NODE_ID" -- '~/.humanagent/bin/humanagent-rs disable-ui'`（自动写入 `headless = true` 并关闭 UI 托管）。
- OpenWrt / 无 systemd 环境下若需手动保活，可配合 `/etc/init.d/humanagent`（`procd`）或 `nohup ~/.humanagent/bin/humanagent-rs --headless --port 10086 ...` 启动。

### 步骤三：配置远端 Provider（强制使用 Tailscale IP）
安装启动完成后，立即按 `provider-config-orchestrator` 技能为该无头节点配置 Provider 池与角色路由：
- `POST http://${REMOTE_TS_IP}:10086/api/providers`（跨机访问 RCC/模型网关时，`baseUrl` 必须填写宿主机 Tailscale IP，如 `http://${CEO_TS_IP}:4444`，**严禁**填 `127.0.0.1` 或 `192.168.x.x`）。
- `POST http://${REMOTE_TS_IP}:10086/api/providers/defaults`（配置默认模型与 `planner`/`worker`/`task_review`/`auditor` 角色路由及 `fallbackProvider`）。

## 4. 验收门禁（3 项全绿才算完成）
1. **无头健康与模式核验**：
   ```bash
   curl -fsS "http://${REMOTE_TS_IP}:10086/api/health"
   curl -fsS "http://${REMOTE_TS_IP}:10086/api/meta"   # 确认 mode == "headless"
   ```
2. **主节点集群入群核验**：
   ```bash
   curl -fsS "http://${CEO_TS_IP}:10086/api/cluster/status"  # 确认 peers 中出现该 nodeId 且 online == true
   ```
3. **远端 Provider 探针实测**：
   ```bash
   curl -fsS -X POST "http://${REMOTE_TS_IP}:10086/api/providers/probe" \
     -H "Content-Type: application/json" \
     -d '{"id":"rcc-responses","kind":"http","protocol":"responses","baseUrl":"http://'"${CEO_TS_IP}"':4444","model":"deepseek-v4.1-flash"}'
   # 确认返回 ok: true
   ```
