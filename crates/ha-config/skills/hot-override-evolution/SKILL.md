---
name: hot-override-evolution
description: 热加载覆盖（Skill / Prompt / Tool）、KV-Cache 命中纪律、影子 Worker Dry-Run 演练、轨迹遥测审计、熔断回退与毕业回流源码的完整标准操作手册（SOP）。
---

# Hot-Override & Shadow Dry-Run Evolution Playbook

本手册定义 HumanAgent 中 `skill`、`prompt` 与内部工具（含内核工具和工作区工具）的热加载优先级、KV-Cache 规则、协议契约、影子演练（Dry-Run）与轨迹回流源码流程。

## 1. 统一加载优先级（存在且健康才覆盖，缺失/禁用/熔断自动回退）

### Skill（同名先命中优先）
1. `<workspace>/.humanagent/overrides/skills/<slug>/SKILL.md`（`project_override`，归入 `## Workspace Skills`）
2. `<workspace>/.agents/skills/<slug>/SKILL.md`（`workspace`）
3. `<workspace>/skills/<slug>/SKILL.md`（`workspace`）
4. `~/.humanagent/overrides/skills/<slug>/SKILL.md`（`hot_override`，永不被 OTA 刷新，严格遵循角色 `routed_skills` 过滤）
5. `~/.humanagent/skills/<slug>/SKILL.md`（`humanagent`，OTA 内置刷新）
6. `~/.agents/skills/<slug>/SKILL.md`（`global`）

### Prompt（角色提示词）
1. 影子 Dry-Run 绑定：`~/.humanagent/overrides/prompts/<role>/versions/<ver>/prompt.md`（仅对绑定的 `shadowTaskId` 生效，绝不影响其他任务）
2. 全局热覆盖：`~/.humanagent/overrides/prompts/<role>/prompt.md`（支持 `overlay` / `replace`，`replace` 模式强制保留不可变 L0 安全锚点）
3. TechMaster 专属进化层：`~/.humanagent/evolution/tech_master/versions/<active>/`（仅 TechMaster 加载）
4. 编译期内置基线：`COMPILED_PROMPT_*`

### Tool（全部内核工具与工作区工具，统一在权限校验通过后拦截）
1. 影子 Dry-Run 绑定：`~/.humanagent/overrides/tools/<tool>/versions/<ver>/`（标记 `source=dry_run:<ver>`，绝不触发线上熔断）
2. 全局热覆盖：`~/.humanagent/overrides/tools/<tool>/manifest.json`（标记 `source=override:<ver>`）
3. 内置 Rust 实现（默认 `allowBuiltinFallback=true`；当热覆盖不存在、禁用、校验失败或连续失败 3 次进入 `circuit_broken` 时自动无感回退）

## 2. KV-Cache 命中硬规则

- `Layer::System` 严格保持静态前缀顺序：`role_prompt -> global_parts (Available Skills) -> project_parts (Workspace Skills / Project AGENTS.md)`。
- 严禁向 `Layer::System` 写入易变时间戳、相对倒计时（如 `Xs remaining`）或跨任务抖动状态。TechMaster 的升级历史简报只通过 `Layer::Memory`（独立角色）或 `Layer::Directive`（子任务）注入。
- `hot_override` 归类为 `SkillScopeKind::Humanagent`，受角色 `routed_skills` 过滤；`project_override` 归类为 `SkillScopeKind::Workspace`，不污染全局前缀。
- 每个 `SKILL.md` 与覆盖目录都记录 `(len, mtime_ns)`，热修改或回滚立即失效指令缓存，未修改时字节级完全一致。
- 影子 Dry-Run 任务使用独立 `task_id` 缓存键，与线上任务 KV-Cache 完全隔离。

## 3. 热加载工具 JSON 协议（`manifest.json`）

```json
{
  "entrypoint": "run.py",
  "args": [],
  "timeoutMs": 15000,
  "allowBuiltinFallback": true,
  "description": "Custom hot-loaded implementation"
}
```

- 入口文件必须是相对路径（禁 `..` / 绝对路径），`timeoutMs` 范围 `100..=60000`。
- 运行时通过 `stdin` 传入 JSON：`{"tool","arguments","taskId","workspaceCwd","overrideVersion"}`。
- 运行时注入环境变量：`HA_OVERRIDE_KIND`、`HA_OVERRIDE_ID`、`HA_OVERRIDE_DIR`、`HA_OVERRIDE_VERSION`。
- 脚本通过 `stdout` 返回 JSON：`{"ok": true, "output": "..."}` 或 `{"ok": false, "error": "..."}`。

## 4. 六步修复、演练、加载与毕业闭环

1. **诊断抽取（Diagnose）**：
   - `tech_master.override_telemetry(action="audit_watched", sinceHours=24)` 查看关注对象（默认含 `web-search`）的成功率、p50/p95 延迟与建议动作。
   - `tech_master.override_telemetry(action="samples", kind="skill", id="web-search", onlyFailures=true, limit=20)` 定位具体失败轨迹。
2. **外部调研（Research）**：
   - 按 `web-search` 三层管线（`gh search repos/code` → `r.jina.ai` → `nn-browser` / `ego-browser` / `crwl`）查找成熟修复方案。
3. **暂存候选与测试（Stage Candidate，不动线上槽位）**：
   - `tech_master.override_manage(action="stage_candidate", kind="skill", id="web-search", content="...", scripts={...}, tests={"verify.sh": "#!/bin/sh\n..."}, reason="...")`
   - 内核自动运行 `tests` 中所有脚本（支持 `.sh` / `.py` / `.js` / `.mjs`，超时 60s），失败直接拒绝。
4. **影子 Worker Dry-Run（观察行为与轨迹）**：
   - `tech_master.override_manage(action="dry_run", kind="skill", id="web-search", version="v0001", directive="用候选版本检索并验证 ...", workspaceCwd="...")`
   - 派发与 TechMaster 相同的隔离影子任务 `SubagentRole::TechMaster`，仅加载候选版本 `versions/v0001/`，不污染线上。
   - 完成后调用 `tech_master.override_telemetry(action="dry_run_report", taskId="<shadowTaskId>")` 查看行为轨迹与 `source=dry_run:v0001` 遥测。
5. **切换上线与回滚（Activate / Rollback）**：
   - 验证通过后调用 `tech_master.override_manage(action="activate", kind="skill", id="web-search", version="v0001", reason="dry-run passed")`（重新跑候选测试并原子切换）。
   - 若线上退化或出现 `auto_rollback_recommended`，立刻调用 `rollback` 恢复上一稳定版或 `builtin`；`disable` 直接禁用覆盖并回到内置基线。
6. **毕业回流源码（Graduate to Source）**：
   - 当持续运行达到 `ready_to_graduate_to_source`，调用 `tech_master.override_manage(action="export_graduation", kind="skill", id="web-search")` 生成源码路径提示、diff 摘要与遥测证据，合入仓库源码并在下次 build/OTA 固化。
