---
name: cua
description: "Local macOS desktop UI automation via cold-bridge tool.call (cua.op, cua.batch, cua.reset) or exec.op (nn cua CLI), paired with read_image."
disable-model-invocation: false
user-invocable: true
---

# CUA (Native Desktop Automation)

`cua.op`, `cua.batch`, and `cua.reset` are Layer-2 cold tools invoked through `tool.call(name, arguments)` under role PDP masks; you can also invoke the unified `nn cua` CLI via `exec.op(action="run", ...)` (load `nn` / `nn-daemon` skill on demand).

## Core Entry Points

1. Inspect supported operations and parameters:
   `tool.call(name="cua.op", arguments={"op": "help"})`
2. Check Accessibility, Screen Recording, and screen-lock capabilities:
   `tool.call(name="cua.op", arguments={"op": "capabilities"})`
3. Execute predictable multi-step batches sequentially (auto-releasing held keys/mouse on failure):
   `tool.call(name="cua.batch", arguments={"ops": [{"op": "list_apps"}, {"op": "capabilities"}], "stopOnError": true, "releaseHeldOnError": true})`
4. Release all held keys/mouse buttons and clear session bindings:
   `tool.call(name="cua.reset", arguments={})`
5. Capture and inspect screenshots: run `tool.call(name="cua.op", arguments={"op": "screenshot", ...})`, then call `read_image(path="<screenshotPath>")` directly.
6. Stop immediately and escalate on OS TCC permission sheets, login prompts, or locked screens—never blind-retry.
