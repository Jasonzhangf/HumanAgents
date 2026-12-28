---
name: cua
description: 本机 macOS 原生桌面应用自动化（仅在任务明确需要操作桌面 App、窗口、键鼠或截图时通过 exec.op 调用 nn cua CLI 按需使用）。
disable-model-invocation: false
user-invocable: true
---

# CUA（原生桌面操作入口）

`cua.op` / `cua.batch` / `cua.reset` 已从 `tool-schema-v2` 模型直调工具面收敛退役。需要控制本机 macOS 桌面应用、读取 AX 树、模拟键鼠或窗口截图时，请通过 `exec.op(action="run", ...)` 调用统一 CLI `nn cua`（细则按需加载 `nn` / `nn-daemon` Skill）。

## 常用入口

1. 查看本机守护进程与桌面能力状态：
   `exec.op(action="run", command="nn status")`
2. 桌面窗口截图/操作：按 `nn` Skill 的 `references/cua-ai.md` 文档传入 JSON 参数执行 `nn cua <op> '<json>'`，并用 `read_file` 或多模态入口查看产出图片。
3. 遇系统权限弹窗、登录态或锁屏时立即停手并上报，严禁盲重试。
