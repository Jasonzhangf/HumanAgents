---
name: hot-override-evolution
description: 热加载覆盖（Skill / Prompt / Tool）、KV-Cache 命中纪律、影子 Worker Dry-Run 演练、轨迹遥测审计、熔断回退与毕业回流源码的完整标准操作手册（SOP）。
disable-model-invocation: false
user-invocable: true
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

- `Layer::System` 严格保持静态前缀顺序：`role_prompt -> global_parts (Global AGENTS.md / Available Skills) -> project_parts (Workspace Skills / Project AGENTS.md)`。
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

## 4. 六步有界里程碑迭代、演练、加载与毕业闭环

一旦提及、要求或由退化遥测触发任何 Skill / Tool / Prompt 改进，潜意识默认进入以下闭环迭代，而不是只跑一轮或发现 `dry_run` 失败就停下汇报：

- **审慎升级准入与优先级**：严格遵循 `工具脚本 > Skill > 系统提示词`（系统提示词为最后手段，严禁将局部脚本/按需 Skill 可解决的问题写入系统提示词）。每次升级必须绑定轨迹中真实复现的具体失败模式，有清晰针对性与预期净收益；`kind="prompt"` 覆盖作用域 **仅限 `tech_master`**，严禁修改其他角色的系统提示词。
- **内建工具源码升级协同**：当根因在某项目或内核内建工具源码（无法仅靠 Skill 根治）时，先用可回退的热工具覆盖止血，再经 `escalate.op(action="ask_agent", ...)` 向对应 workspace 的 `<projectId>:explicit` 负责人发送复现步骤、实测对比数据与 `export_graduation` diff 请求正式升级。

1. **诊断抽取与里程碑定义（Diagnose & Define Milestone）**：
   - `tech_master.override_telemetry(action="audit_watched", sinceHours=24)` 查看关注对象（默认含 `web-search`）的成功率、p50/p95 延迟与建议动作。
   - `tech_master.override_telemetry(action="samples", kind="skill", id="web-search", onlyFailures=true, limit=20)` 定位具体失败轨迹。
   - 在暂存 `v0001` 前明确一个可评估的 Milestone（目标成功率、延迟、行为一致性或可执行测试断言），确保每一轮都能定量判定达标与否。
2. **外部调研（Research）**：
   - 按 `web-search` 三层管线（`gh search repos/code` → `r.jina.ai` → `nn-browser` / `ego-browser` / `crwl`）查找成熟修复方案。
3. **暂存候选与测试（Stage Candidate，不动线上槽位）**：
   - `tech_master.override_manage(action="stage_candidate", kind="skill", id="web-search", content="...", scripts={...}, tests={"verify.sh": "#!/bin/sh\n..."}, reason="...")`
   - 内核自动运行 `tests` 中所有脚本（支持 `.sh` / `.py` / `.js` / `.mjs`，超时 60s），失败直接拒绝。
4. **影子 Worker Dry-Run 与每轮定量对比（观察行为与轨迹，禁递归）**：
   - `tech_master.override_manage(action="dry_run", kind="skill", id="web-search", version="v0001", directive="用候选版本检索并验证 ...", workspaceCwd="...")`
   - 派发与 TechMaster 相同的隔离影子任务 `SubagentRole::TechMaster`，仅加载候选版本 `versions/v0001/`，不污染线上。
   - 影子防递归红线：`[Dry-Run]` 影子 Worker 只执行被分配的评估并经 `turn.end` 返回观测证据，严禁再递归调用 `dry_run` 或修改线上热覆盖/进化状态。
   - 完成后调用 `tech_master.override_telemetry(action="dry_run_report", taskId="<shadowTaskId>")` 查看行为轨迹与 `source=dry_run:v0001` 遥测，并按同口径记录对比表（`基线 vs 上一轮 vs 本轮`：成功率、p50/p95 延迟、目标错误是否消除、有无新增副作用）；无净收益不得激活。
   - **迭代循环与有界里程碑门禁（Iteration Loop & Evaluable Milestone Gate）**：
     - `dry_run` 失败、退化或未达到 Milestone **不是终点，而是下一轮迭代的诊断输入**。严禁在第一轮 `dry_run` 失败后直接停下汇报。
     - 回到第 1 步提取本次 `dry_run` 失败样本 → 定位根因 → 调整假设与实现 → 暂存新候选版本（`v0002`、`v0003` ...）并重跑 `dry_run`。
     - 严防无止境空转：默认每轮改进周期最多尝试 **2–3 个不同技术假设/轮次**；若连续无可见指标改善，或已确认撞上外部/架构硬瓶颈，立即停止空转。
     - 若达到有界上限仍未达成 Milestone：保持线上槽位不变或健康回退，整理每轮实测对比数据与确认的根因瓶颈，向用户主动提出 **2–3 个具体技术方向与权衡** 展开讨论（如需用户拍板继续方向则走 `ask.user` 给出明确选项）。
5. **切换上线与回滚（Activate / Rollback）**：
   - 候选达到可评估 Milestone 后调用 `tech_master.override_manage(action="activate", kind="skill", id="web-search", version="v0001", reason="dry-run passed")`（重新跑候选测试并原子切换），并在后续轮次继续与基线对比。
   - 若线上退化或出现 `auto_rollback_recommended`，立刻调用 `rollback` 恢复上一稳定版或 `builtin`；`disable` 直接禁用覆盖并回到内置基线。
6. **毕业回流源码（Graduate to Source）**：
   - 当持续运行达到 `ready_to_graduate_to_source`，调用 `tech_master.override_manage(action="export_graduation", kind="skill", id="web-search")` 生成源码路径提示、diff 摘要与遥测证据，合入仓库源码并在下次 build/OTA 固化。
