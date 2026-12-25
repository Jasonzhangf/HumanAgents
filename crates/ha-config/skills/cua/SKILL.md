---
name: cua
description: 本机 macOS 原生桌面应用自动化（仅在任务明确需要操作桌面 App、窗口、键鼠或截图时按需使用 cua.op / cua.batch / cua.reset）。
disable-model-invocation: false
user-invocable: true
---

# CUA（内置原生桌面操作工具）

HumanAgent 内置 `cua.op`、`cua.batch`、`cua.reset` 三个 Layer-2 冷工具（无需配置 MCP，也不在普通任务指令中预注入目录）。仅当当前任务明确需要控制本机 macOS 桌面应用、读取 AX 树、模拟键鼠或窗口截图时按需调用。

## 调用入口

1. 查看完整操作与参数表：
   `tool.call(name="cua.op", arguments={"op": "help"})`
2. 检查辅助功能、屏幕录制与锁屏状态：
   `tool.call(name="cua.op", arguments={"op": "capabilities"})`
3. 顺序执行多步操作（失败自动释放按住的键鼠）：
   `tool.call(name="cua.batch", arguments={"ops": [{"op": "list_apps"}, {"op": "capabilities"}], "stopOnError": true, "releaseHeldOnError": true})`
4. 释放所有挂起按键/鼠标并清理会话绑定（保留持久授权）：
   `tool.call(name="cua.reset", arguments={})`

## 截图查看

调用 `cua.op(op="screenshot", params={"windowId": <id>})` 会将 PNG 保存到本地并返回 `screenshotPath` 字段（可选传入 `outputPath` 指定保存路径）。请使用 `read_image(path=<screenshotPath>)` 按需查看截图，不在历史消息中直接塞入 base64。
