---
name: cua
description: 本机 macOS 原生桌面应用自动化（通过受控冷工具桥接 tool.call 调用 cua.op / cua.batch / cua.reset，或经 exec.op 调用 nn cua CLI）。
disable-model-invocation: false
user-invocable: true
---

# CUA（原生桌面操作入口）

`cua.op` / `cua.batch` / `cua.reset` 为受控 Layer-2 冷工具（经 `tool.call` 桥接调用，仍受角色 PDP 掩码约束）；亦可经 `exec.op(action="run", ...)` 调用统一 CLI `nn cua`（细则按需加载 `nn` / `nn-daemon` Skill）。

## 常用入口

1. 查看完整操作与参数表：
   `tool.call(name="cua.op", arguments={"op": "help"})`
2. 检查辅助功能、屏幕录制与锁屏状态：
   `tool.call(name="cua.op", arguments={"op": "capabilities"})`
3. 顺序执行多步操作（失败自动释放按住的键鼠）：
   `tool.call(name="cua.batch", arguments={"ops": [{"op": "list_apps"}, {"op": "capabilities"}], "stopOnError": true, "releaseHeldOnError": true})`
4. 释放所有挂起按键/鼠标并清理会话绑定：
   `tool.call(name="cua.reset", arguments={})`
5. 截图查看：调用 `tool.call(name="cua.op", arguments={"op": "screenshot", ...})` 后使用 `tool.call(name="read_image", arguments={"path": "<screenshotPath>"})` 查看图片。
6. 遇系统权限弹窗、登录态或锁屏时立即停手并上报，严禁盲重试。
