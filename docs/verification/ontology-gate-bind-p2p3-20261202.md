# Ontology 记忆恢复 + GATE 绑定 · 阶段2/3 落地报告

- 日期：2026-12-02
- 实施分支：`codex/ontology-task-lifecycle-gate-bind`
- 提交：`e7765fc22 governance: bind ontology.task_lifecycle_ownership@1 to a real gate`
- worktree：`/Volumes/extension/code/humanagent/.onto-worktree-ceo`
- 基线：`origin/main` = `52f1acd18`（2026-12-02 01:44 -0800）

---

## 0. 基线确认（实测）

| 项 | 值 |
|---|---|
| 主工作树 HEAD | `4eae74e4c`（detached，重构前旧树） |
| 主工作树 vs origin/main | 落后 235 提交 |
| 主工作树脏文件 | 89 |
| origin/main | `52f1acd18` |
| 主工作树 `git ls-files memory/` | 仅 `memory/index.md`（1 个） |
| 主工作树磁盘 L2 / L3 | 52 / 68（**全部 untracked**） |

**决策**：主工作区有 89 个无关脏改动且为 detached 旧树，直接在其上操作风险高。改为新建 worktree `.onto-worktree-ceo` 基于 `origin/main` 作业，互不干扰。

---

## 1. 阶段2：记忆比对（旧树磁盘 vs origin/main）

### 1.1 方法论纠正
前序审计曾用 `diff <(...) <(...)` 进程替换，被沙箱以 `Operation not permitted` 拦截 `/dev/fd/63`，导致误判。本轮改为 **纯真实路径逐字节 `cmp`**。

### 1.2 集合差（磁盘 52 L2 / 68 L3 vs origin/main 58 / 74）

- **磁盘独有（若同步到 origin/main 会丢失）**：**0 条** —— 磁盘是 origin/main 的严格子集，无丢失风险。
- **磁盘缺失（origin/main 有、磁盘无）**：L2 6 条、L3 6 条：

```
L2: checkpoint-single-turn-summary-and-detail.md
    mvp-kernel-core-semantics-20261201.md
    project-memory-agent-approval-and-patrol-20261201.md
    task-persistent-atomic-ownership-and-wiring-20261201.md
    turn-context-checkpoint-plus-live-turn.md
    unified-agent-skeleton-and-customization-20261201.md
L3: checkpoint-single-turn-summary-and-detail.md
    mvp-ontology-code-alignment-plan-20261127.md
    project-memory-agent-approval-and-patrol-20261201.md
    task-persistent-atomic-ownership-and-wiring-20261201.md
    turn-context-checkpoint-plus-live-turn.md
    unified-agent-skeleton-and-customization-20261201.md
```

### 1.3 逐字节内容冲突（两侧都存在但内容不同）

| 文件 | 磁盘 updated_at | origin/main updated_at | 磁盘 entry_kind | origin entry_kind | 磁盘审批 | origin 审批 |
|---|---|---|---|---|---|---|
| L2/explicit-agent-context-tools-c05 | 11-24 04:33 | 11-28 06:27 | null | rule | - | approved |
| L2/mvp-v1-02-identity | 11-24 07:30 | 11-28 06:27 | null | rule | - | approved |
| L2/mvp-v1-03-member | 11-24 07:00 | 11-28 06:27 | null | rule | - | approved |
| L2/mvp-v1-04-dispatch | 11-24 07:30 | 11-28 06:27 | null | rule | - | approved |
| L2/mvp-v1-08-runtime | 11-24 04:39 | 11-28 06:27 | null | rule | - | approved |
| L2/mvp-v1-16-template | 11-24 07:00 | 11-28 06:27 | null | rule | - | approved |
| L2/mvp-v1-17-address | 11-24 04:28 | 11-28 06:28 | null | rule | - | approved |
| L2/mvp-v1-20-remote | 11-24 04:28 | 11-28 06:27 | null | rule | - | approved |
| L3/mvp-kernel-core-semantics-20261201 | 12-01 09:20 | 12-02 06:08 | null | rule | - | candidate |
| L3/mvp-v1-08-runtime | 11-28 05:48 | 11-28 06:27 | rule | rule | candidate | candidate |

**冲突裁决**：10 个冲突全部源自同一提交 —— `9a4ed02be feat(governance): approve 8 mvp ontology rules and compile guidance gate`（2026-11-27 22:28 -0800，用户逐条书面审批回执 revision 2）。该提交把 8 条 L2 的 `entry_kind` 补为 `rule`、`rule_control.approval.state` 设为 `approved`，并把 L3 长正文收口进 `clause`/`source_refs`。

结论：**origin/main 是审批后的权威收口，磁盘版本是审批前旧稿（`entry_kind:null`、`rule_control:null`）**。裁决 = 采用 origin/main，不反向覆盖。

---

## 2. 阶段2：恢复与登记结果

在 `origin/main` 基线上，阶段2 三项动作**均为既成完成态**（无需重做）：

| 动作 | 验证结果 |
|---|---|
| 唯一真丢文件 `checkpoint-single-turn-summary-and-detail`（L2+L3） | ✅ 已在 origin/main 跟踪，worktree 内实体存在 |
| 4 条孤岛补登 index | ✅ `c05`=2、`mvp-v1-02`=1、`mvp-v1-03`=1、`mvp-v1-04`=1（`details:` + `- L2:` 双处登记） |
| `memory/L2+L3` 纳入 git 跟踪 | ✅ L2 58/58、L3 74/74 全部 tracked |

---

## 3. 阶段3：GATE 真正绑定

### 3.1 阻断点探明（关键约束）
- `.appsdk/contracts/maps/*` 受 `sdk.lock` 的 `bundle_digest` 摘要保护（`sdk_lock_integrity` gate），且权威源在沙箱外的 appsdk 仓 → **不可直接改**。
- `.appsdk/maps/*` **不在** `sdk-resources.json` 资源清单内 → 项目本地、可自由改动 → **合法绑定落点**。

### 3.2 改动（2 文件，各 +1 行，0 删除）

**`.appsdk/maps/verification-map.json`** — gate 注册（保持原紧凑单行格式，`gates` 从 74 → 75）：

```json
,{"gate_id":"ontology_task_lifecycle_ownership","producer":"packages/kernel::operators/task-ops","command":"pnpm test:kernel","human_contract":"Task owns only created/active/waiting/closed plus its closed outcome. Cycle, Operation and Checkpoint record their own results and recovery facts; the Task owner decides whole-task state from the confirmed Goal and available results and commits that decision to the Organ Journal; public Task status follows the committed decision, so no terminal result of a Cycle, Operation, or Checkpoint may be copied into Task state.","required_for":["task_lifecycle","release"]}
```

**`.appsdk/maps/function-map.json`** — 承接为 `required_gates`（`functions` 从 33 → 34）：

```json
,{"function_id":"task_lifecycle_ownership","owner":"packages/kernel::operators/task-ops","entry_symbols":["taskCreateOp","taskUpdateOp","taskHandoffOp","taskCloseOp","canActorCloseTask"],"required_gates":["ontology_task_lifecycle_ownership"]}
```

**`memory/L3/ontology-task-lifecycle-ownership.md`** — 移除过期的 "gate remains unbound" 声明，改为指向已注册 gate（2 行改）。

### 3.3 双向闭环验证

| 检查 | 结果 |
|---|---|
| gate 注册于 verification-map | ✅ |
| gate 在 function `required_gates` 中被引用（非孤立文本） | ✅ |
| 5 个 `entry_symbols` 在 `packages/kernel/src/operators/task-ops.ts` 真实存在 | ✅ 5/5 |
| 两份 JSON 合法 | ✅ |
| 仅 +2 行、0 删除、原格式零重排 | ✅ |
| 未触碰受 digest 保护的 `.appsdk/contracts/` | ✅ 0 文件 |
| L3 规则仍为 candidate（绑定不等于审批） | ✅ approval.state=candidate |

### 3.4 命令可执行性说明（未验证项，如实标注）
`command: pnpm test:kernel` 指向真实存在的 `tests/kernel/kernel.test.ts`，其中已覆盖 `task.created`/`taskCloseOp`/`task.closed`/`casTaskTransition` 断言（如 "Kernel HTTP router creates, lists, and stops tasks"、"Three-tier task.close authority rejects executor self-close"、"Persistent CAS ownerEpoch lock ..."）。但本环境 **node_modules 缺失 + 网络被沙箱禁用（无法 `pnpm install`）**，故 gate 命令**未在本环境实际跑通**，需在可联网 CI 上执行确认。

---

## 4. 验证命令（可直接复制）

```bash
cd /Volumes/extension/code/humanagent/.onto-worktree-ceo

# 1) 基线
git log -1 --oneline                       # e7765fc22
git diff --numstat origin/main..HEAD       # 3 files

# 2) 记忆完整性
git ls-files memory/L2 | wc -l             # 58
git ls-files memory/L3 | wc -l             # 74
ls memory/L2/checkpoint-single-turn-summary-and-detail.md

# 3) gate 绑定（双向）
python3 -c "import json;print([g['gate_id'] for g in json.load(open('.appsdk/maps/verification-map.json'))['gates']].count('ontology_task_lifecycle_ownership'))"   # 1
python3 -c "import json;print([f for f in json.load(open('.appsdk/maps/function-map.json'))['functions'] if f['function_id']=='task_lifecycle_ownership'])"         # 1 entry

# 4) gate 命令（需可联网环境 install 后）
pnpm install --frozen-lockfile && pnpm test:kernel
```

---

## 5. 遗留事项

1. **推送**：本环境无网络（`github.com` 不可解析），提交仅在本地分支 `codex/ontology-task-lifecycle-gate-bind`，未 push。
2. **gate 实跑**：`pnpm test:kernel` 需在可联网 CI 验证。
3. **L3 审批**：`ontology-task-lifecycle-ownership` 仍为 candidate，绑定 gate 不构成审批，需用户单独批准升 L2。
4. **主工作树未同步**：`/Volumes/extension/code/humanagent` 仍是 detached `4eae74e4c` + 89 脏文件，本次未触碰。
