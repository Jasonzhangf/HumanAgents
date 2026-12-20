---
name: mcp
description: 按需发现和调用已配置的 MCP 服务工具与资源（保持 KV-cache 稳定，禁止预载全量 schema）。
---

# MCP（按需发现与调用）

HumanAgent 通过 Layer-2 冷工具接入 MCP 服务，不在默认 `tools[]` 中预载任何动态 MCP 工具 schema，以保护前缀 KV-cache 命中率。

## 使用流程

1. 默认不加载 MCP：静态 `system_prompt` 不注入 MCP 目录。仅当用户在输入框下方点击「MCP」显式勾选后，本次命令输入顶部才会附加 `<enabled-mcp-servers>` 列表，且仅这些插件可被访问。
2. 查看当前命令已启用的 MCP 插件与实时连接状态：
   `tool.call(name="mcp.list_servers", arguments={})`
   若返回空列表，提示用户在输入框下方「MCP」中勾选对应插件后再重试。
3. 按需拉取目标服务工具 schema（结果只进入会话尾部，不会破坏前缀缓存）：
   `tool.call(name="mcp.list_tools", arguments={"server": "<name>"})`
   仅在怀疑远端服务工具定义已变更时传入 `"refresh": true`。
4. 调用目标 MCP 工具：
   `tool.call(name="mcp.call", arguments={"server": "<name>", "tool": "<toolName>", "arguments": {...}})`
5. 读取资源（如服务提供 resources）：
   - `tool.call(name="mcp.list_resources", arguments={"server": "<name>"})`
   - `tool.call(name="mcp.read_resource", arguments={"server": "<name>", "uri": "<uri>"})`

## 约束

- 仅在当前步骤确实需要某个已启用 MCP 服务时调用 `mcp.list_tools`，不要一次性枚举所有服务的工具定义。
- 只读角色（`reviewer` / `auditor` / `memory`）只能调用标明 `readOnlyHint: true` 或列在 `readonlyTools` 中的 MCP 工具。
- 配置与扫描目录：全局 `<data_root>/mcp.json`；只读扫描目录包括 `<data_root>/mcp.d/*.json`、`~/.agents/mcp/*.json`、`<workspace>/.mcp.json` 及本机 CLI 配置（Antigravity / Codex CLI / Claude / Cursor）。扫描到的配置不会自动加载，需在输入框「MCP → 扫描导入」一键导入并显式勾选。
