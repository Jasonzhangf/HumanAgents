---
name: provider-config-orchestrator
description: 内置 Provider 统一配置技能：配置本机与远程节点（Remote Agent）的 Provider 池、角色路由、使用策略（协议/模型/思考档位/备用切换/探针验证），并强制执行跨机 Tailscale IP 路由规则避免内网不通。
---

# Provider Config Orchestrator（本地与远程 Agent Provider 统一配置指南）

## 1. 核心目标（三件事必须同时闭环）
1. **配置用什么 Provider**：为本机及所有远程节点（Remote Agent）配置可用的 Provider 池（`codex-oauth`、`agy`、`http` / RCC 网关等）以及各角色路由（`global`、`ceo`、`explicit`、`implicit`、`planner`、`worker`、`task_review`、`memory_review`、`auditor`）。
2. **配置怎么使用 Provider**：明确每个 Provider 的协议、模型目录发现、默认与角色模型映射、思考档位（Thinking Effort）、失效备用（`fallbackProvider` + `failoverStrategy: "on_failure"`）与额度/探针校验。
3. **强制 Tailscale IP 防断链红线**：多机在同一内网或跨机互联时，**严禁在远程节点的 Provider `baseUrl` 中使用 `127.0.0.1`、`localhost` 或局域网私网 IP（`192.168.x.x` / `10.x.x.x` / `172.16-31.x.x`）指向另一台机器上的服务**；必须统一替换为宿主机或目标网关机器的 **Tailscale IPv4（`100.x.y.z`）**，确保跨子网/离开局域网/重启后始终连通！

## 2. 强制步骤一：先核查 Tailscale IP（跨机配置前置门禁）
配置任何远程节点或跨机 Provider 前，先获取目标服务宿主机的真实 Tailscale IP：
- 本机或远端执行：`tailscale ip -4`
- 或查询集群状态表：`GET http://127.0.0.1:10086/api/cluster/status`（读取 `peers.<nodeId>.endpointUrl` 中的 Tailscale IP）或 `zterm list`
- **地址替换规则**：
  - 本机访问本机 RCC：`http://127.0.0.1:4444` 仅限本机自用。
  - 远程节点访问 Mac Studio（或任意内网机器）上的 RCC / HTTP 模型网关：必须写 `http://<目标机器 Tailscale IP>:4444`（例如 `http://100.x.y.z:4444`），**禁止**写 `127.0.0.1` 或 `192.168.x.x`！
  - 若目标机器上的网关只监听了 `127.0.0.1`，先确认其监听 `0.0.0.0` 或 Tailscale 网卡地址，再以探针实测连通。

## 3. 步骤二：配置用什么 Provider（本机 & 远程节点）

### 3.1 本机配置 API
- 查询当前配置池与默认路由：`GET http://127.0.0.1:10086/api/providers`
- 新增/更新 Provider：`POST http://127.0.0.1:10086/api/providers`
  ```json
  {
    "id": "rcc-responses",
    "kind": "http",
    "label": "RCC Responses (Mac Studio)",
    "enabled": true,
    "protocol": "responses",
    "baseUrl": "http://100.x.y.z:4444",
    "apiKey": "<可选>",
    "models": ["gpt-5.4", "deepseek-v4.1-flash"]
  }
  ```
- 配置全局默认与角色路由：`POST http://127.0.0.1:10086/api/providers/defaults`
  ```json
  {
    "defaultProvider": "codex-oauth",
    "defaultModel": "gpt-5.4",
    "subagentDefaults": {
      "ceo": { "provider": "codex-oauth", "model": "gpt-5.4", "fallbackProvider": "rcc-responses" },
      "explicit": { "provider": "codex-oauth", "model": "gpt-5.4", "fallbackProvider": "rcc-responses" },
      "implicit": { "provider": "codex-oauth", "model": "gpt-5.4", "fallbackProvider": "rcc-responses" },
      "planner": { "provider": "codex-oauth", "model": "gpt-5.4", "effort": "medium" },
      "worker": { "provider": "codex-oauth", "model": "gpt-5.4", "effort": "high" },
      "task_review": { "provider": "codex-oauth", "model": "gpt-5.4", "effort": "medium" },
      "memory_review": { "provider": "codex-oauth", "model": "gpt-5.4", "effort": "medium" },
      "auditor": { "provider": "agy", "model": "claude-opus-4-6-thinking", "effort": "medium" }
    }
  }
  ```

### 3.2 远程节点（Remote Agent）配置方式
- 直接通过各远程节点的 Tailscale 端点（从 `GET /api/cluster/status` 的 `peers.<nodeId>.endpointUrl` 获取，如 `http://100.x.y.z:10086`）或经 `remote.exec` 调同构 API：
  1. 先查 `GET /api/cluster/status` 确认目标 `nodeId` 与 `endpointUrl`（Tailscale IP）；
  2. 将远程节点中所有指向其他机器的 Provider `baseUrl` 统一改写为目标宿主机的 Tailscale IP（`http://100.x.y.z:<port>`）；
  3. 同步下发 Provider 池（`POST http://<remote-ts-ip>:10086/api/providers`）与角色路由（`POST http://<remote-ts-ip>:10086/api/providers/defaults`）；
  4. **绝不泄露或明文打印 API Key / OAuth Token**，日志与汇报中只记录脱敏 ID 与探针结果。

## 4. 步骤三：配置怎么使用 Provider（策略与验证门禁）
1. **角色与思考档位建议**：
   - `planner` / `task_review` / `memory_review` / `auditor`：独立审查与规划，默认 `effort: "medium"`；`auditor` 建议与主执行模型异构（如主执行用 Codex，深度审计用 AGY/Claude）。
   - `worker`：代码实施，默认 `effort: "high"`。
   - 必须为关键角色配置 `fallbackProvider`（`failoverStrategy: "on_failure"`），避免单 Provider 限流/断链导致任务卡死。
2. **发现模型目录与按需手动探针（严禁自动探测）**：
   - 发现可用模型：`POST /api/providers/discover-models`
   - 手动探针验证：`POST /api/providers/probe` **仅限用户在界面主动点击「探针验证」或明确下达探针指令时手动触发**；严禁在保存配置后、服务启动时或后台定时任务中自动发送任何探针请求。
   - 订阅额度核查：`GET /api/providers/{id}/quota`（Codex OAuth / AGY）。
