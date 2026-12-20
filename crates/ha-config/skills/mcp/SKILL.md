---
name: mcp
description: 按需发现和调用已配置的 MCP 服务工具与资源（保持 KV-cache 稳定，禁止预载全量 schema）。
---

# MCP（按需发现与调用）

HumanAgent 通过 Layer-2 冷工具接入 MCP 服务，不在默认 `tools[]` 中预载任何动态 MCP 工具 schema，以保护前缀 KV-cache 命中率。

## 使用流程

1. 查看静态服务索引：先参考系统提示中的 `## Available MCP Servers` / `## Workspace MCP Servers`；如需查看实时连接状态，调用：
   `tool.call(name="mcp.list_servers", arguments={})`
2. 按需拉取目标服务工具 schema（结果只进入会话尾部，不会破坏前缀缓存）：
   `tool.call(name="mcp.list_tools", arguments={"server": "<name>"})`
   仅在怀疑远端服务工具定义已变更时传入 `"refresh": true`。
3. 调用目标 MCP 工具：
   `tool.call(name="mcp.call", arguments={"server": "<name>", "tool": "<toolName>", "arguments": {...}})`
4. 读取资源（如服务提供 resources）：
   - `tool.call(name="mcp.list_resources", arguments={"server": "<name>"})`
   - `tool.call(name="mcp.read_resource", arguments={"server": "<name>", "uri": "<uri>"})`

## 约束

- 仅在当前步骤确实需要某个 MCP 服务时调用 `mcp.list_tools`，不要一次性枚举所有服务的工具定义。
- 只读角色（`reviewer` / `auditor` / `memory`）只能调用标明 `readOnlyHint: true` 或列在 `readonlyTools` 中的 MCP 工具。
- 配置位置：全局 `<data_root>/mcp.json` 与项目级 `<workspace>/.mcp.json`（标准 `mcpServers` JSON）；外部工具配置（Antigravity / Codex / Claude）默认只读且需显式加入 `config.toml` 的 `mcp_sources` 才会启用。
