# 工具与脚本侧临时目录回退 /tmp 根因收口

- 任务：task-41ecde2b（父）／本切片：工具与脚本侧临时目录唯一入口收口
- Ticket：tkt-ceo-0024；Bug：BUG-proj-787818a8-0134（p1）；Feature：FEAT-proj-787818a8-0005
- 仓库：`/Volumes/extension/code/humanagent`（分支 `main`，主工作树保持未提交，合流冻结）
- 全局工具：`/Users/fanzhang/.local/bin/`（`wt-new` / `wt-clean` / `wt-ship` / `_wt-tmp.sh`，非 Git 仓库）
- 落盘说明：本报告按交付约定应写 `/Volumes/extension/offload/humanagent/migration/tool-tmp-root-unify.md`，但该路径不在本切片的沙箱可写根内（`path outside workspace (approval required)`，实测 3 次均被拒）。报告先落在工作区 `docs/audits/2026-12-16-tool-tmp-root-unify.md`，复制命令见第 9 节。

## 1. 结论

`scripts/` 与 `clients/macos/scripts/` 现在**没有任何临时目录回退 `/tmp` 的字面量**，全部消费 `scripts/lib/tmp-root.sh` 这一个 owner。全局 `wt-*` 系列原本在 `/Users/fanzhang/.local/bin/_wt-tmp.sh` 内**另写了一份自己的解析实现**（这是第二份兜底逻辑），本次改为薄 shim 后直接消费仓库同一 owner，`wt-new` / `wt-clean` / `wt-ship` 三个文件 diff 为 0。

关键设计判断：`HA_TMP_ROOT` / `TMPDIR` / 默认根三种来源统一在 owner 内裁决，系统临时区（`/tmp`、`/private/tmp`、`/var/folders`、`/private/var/folders`）**不是任何来源的合法落点**。唯一的例外是「继承的 macOS 登录会话默认 TMPDIR」——它与 `getconf DARWIN_USER_TEMP_DIR` 的物理路径逐字相等，属环境既有值而非调用方选择，此时走默认根（extension 卷），不写入系统盘。任何其它指向系统临时区的值都是硬错误。

## 2. 全仓只读盘点（改造清单基线）

盘点命令：

```
git -C /Volumes/extension/code/humanagent grep -n -E \
  'TMPDIR:-/tmp|TMPDIR:-/private/tmp|/private/tmp|mktemp[^|]*/tmp|temp_dir\(|std::env::temp_dir' \
  -- . ':!target' ':!dist' ':!.ha-scratch'
```

命中总数 **121 个文件 / 447 行**，其中 **116 个文件在 `crates/` 内（417 行）**，非 `crates` 的只有 **5 个文件 / 30 行，且全部是文档/笔记**（`docs/evidence/mvp-post-r4-audit-44f4dce.md`、`docs/goals/explicit-brain-e2e-20260922.md`、`docs/goals/native-reasoning-progress-2026-10-08.md`、`docs/verification/native-delivery-public-consumer-20261109-diagnosis.md`、`note.md`）。

即：**仓库 Git 跟踪范围内，`scripts/` 与 `clients/` 下零命中；`wt-*` 系列在 Git 之外**（`$HOME/.local/bin` 不是 Git 仓库，不进入 `git grep` 结果，是本次单独盘点的对象）。

### 2.1 生产脚本 / 工具（本切片范围，全部处置）

| file:line | 原文 | 是否静默落 /tmp | 判定 | 处置 |
|---|---|---|---|---|
| `clients/macos/scripts/install-mac.sh:19` | `STAGE_APP="$(mktemp -d)/HumanAgent.app"` | **是**（裸 `mktemp -d`，无模板即用 `$TMPDIR`→`/tmp`） | 生产脚本，真实破口 | 改为 `ha_mktemp_dir ha-mac-stage`，并补 `trap` 清理 |
| `/Users/fanzhang/.local/bin/_wt-tmp.sh:21` | `root="${APPSDK_TMP_ROOT:-/Volumes/extension/tmp/wt}"` | 否（自身不落 /tmp），但**是一份独立的第二实现** | 全局工具，重复真源 | 改写为薄 shim，消费仓库 owner |
| `/Users/fanzhang/.local/bin/_wt-tmp.sh:4` | 注释 `Explicit $TMPDIR (must not be /tmp ...)` | — | 同上 | 随 shim 改写 |
| `scripts/deploy-remote-node.sh:27` | `ha_mktemp_file ha-deploy` | 否（已消费 owner） | 上一切片已完成 | 未改动，复验通过 |
| `scripts/deploy-remote-node.sh:31` | `ha_mktemp_dir ha-stage` | 否（已消费 owner） | 上一切片已完成 | 未改动，复验通过 |

关于任务简报里的 `/Users/fanzhang/.local/bin/wt-new:133`：**该行在当前磁盘上已不存在**。`wt-new:133` 现在是 `collect_worktrees()` 的函数头，`tmp_out` 赋值在第 136 行且已是 `wt_mktemp_file "wt-new-list"`。文件 mtime 为 Dec 16 11:41，早于本切片开始（11:48）。即 `"${TMPDIR:-/tmp}"` 字面量在当时已被移入 `_wt-tmp.sh`，而 `_wt-tmp.sh` 内**没有** `/tmp` 兜底常量——真正的缺陷是「存在第二份解析实现」，不是「回退 /tmp」。本切片据此把处置口径定为**消融第二实现**，而非逐处替换字面量。

### 2.2 明确不改写（按判定口径单列）

| 范围 | 命中量 | 判定 | 理由 |
|---|---|---|---|
| `crates/**` 生产代码（`agy_backend:30`、`tool_ops/fs_sandbox.rs:929/1066/1115`、`safety_guard.rs:94`、`web_search/mod.rs:50` 等） | 约 13 处（生产行） | 属 Rust 运行时，不在本切片写域 | 任务红线明确「不改 crates/ 业务源码」。已在 `scripts-tmp-root-fix.md` §6.1 单列移交，本报告不重复取证 |
| `crates/**` 测试夹具（`#[cfg(test)]`、`*/tests/`） | 116 个文件、共 417 行中的其余部分（约 404 行） | 测试夹具 | 仅 `cargo test` 时落系统盘，不影响生产路径 |
| `docs/**`、`note.md` 中的 `/private/tmp/...` 路径 | 5 个文件 | 历史证据记录 | 均为已发生事实的**文字记录**（证据文件路径），不是可执行回退点。改写等于伪造历史证据 |
| `docs/verification/native-delivery-public-consumer-20261109-diagnosis.md:11,96` | 2 处 | 文档内嵌复现命令 | 同上，属诊断记录里的历史命令，不是当前脚本 || `dist/`、`.ha-scratch/` | 已被 grep 排除 | 构建产物与临时证据 | 非源码 |
| `tests/**` | 无命中 | — | 任务红线「不改 tests/」 |

## 3. 唯一真源与消费方式

### 3.1 唯一真源：`scripts/lib/tmp-root.sh`（仓库内，Git 跟踪）

本次在 owner 内新增的裁决逻辑（不是新增第二份）：

| 位置 | 内容 |
|---|---|
| `:57` | 新增 `HA_TMP_PREFER_TMPDIR`（默认 `0`），控制是否允许调用方 `$TMPDIR` 参与 |
| `:58` | `HA_TMP_DEFAULT_ROOT` 改为 `${HA_TMP_DEFAULT_ROOT:-...}`，允许消费者把默认根钉到同一挂载盘的子目录（不改变校验） |
| `:141-160` | 新增 `_ha_tmp_is_system_temp`（词法判定系统临时区）与 `_ha_tmp_platform_default`（`getconf DARWIN_USER_TEMP_DIR` 的物理形式） |
| `:161-201` | `ha_tmp_root` 取值三分支 + 系统临时区拒绝规则 |
| `:234-241` | 解析出规范路径后再做一次系统临时区判定（纵深防御） |

取值顺序：

1. `$HA_TMP_ROOT`（非空）
2. `$TMPDIR`（仅当 `HA_TMP_PREFER_TMPDIR=1` 且 `$TMPDIR` 非空）
3. `$HA_TMP_DEFAULT_ROOT`（默认 `$HA_TMP_MOUNT/tmp/humanagent`，`HA_TMP_MOUNT` 默认 `/Volumes/extension`）

一个根被接受必须同时满足：绝对路径 → 不在系统临时区 → 最近存在祖先挂载点 == `$HA_TMP_MOUNT` → 设备号一致 → 可创建 → 建后复校验 → 真实写探针 → 规范路径再判系统临时区。任一失败 `exit 78`，**无任何回落分支**。

### 3.2 消费方式：`/Users/fanzhang/.local/bin/_wt-tmp.sh`（薄 shim，81 行）

`$HOME/.local/bin` **不是 Git 仓库**（`git rev-parse --show-toplevel` 返回 128），所以任务简报里「按 `git rev-parse --show-toplevel` 定位仓库后 source」在该位置不可行。shim 改用**候选路径 + API 校验**：

```
1. $HA_TMP_ROOT_LIB（显式覆盖）
2. $HUMANAGENT_REPO_ROOT/scripts/lib/tmp-root.sh
3. /Volumes/extension/code/humanagent/scripts/lib/tmp-root.sh
4. <脚本目录>/../{1,2,3}/scripts/lib/tmp-root.sh（向上三级）
```

每个候选都 `grep -q '^ha_tmp_root()'` 且 `grep -q '^ha_mktemp_file()'` 通过才 source，因此同路径下的无关文件会被拒绝而不是被误 source。找不到时 `exit 78` 并在 stderr 打印全部已试候选。

shim 只做四件事：定位并加载 owner、置 `HA_TMP_PREFER_TMPDIR=1`、把默认根钉到 `/Volumes/extension/tmp/wt`（`APPSDK_TMP_ROOT` 历史语义保留）、把 `wt_mktemp_file` 转发给 `ha_mktemp_file`。

**唯一真源在哪、wt-new 如何消费它**：真源是 `scripts/lib/tmp-root.sh`；`wt-new:10` 依旧 `source .../_wt-tmp.sh`，而 `_wt-tmp.sh` 不再包含任何解析规则，只是加载真源。因此 `wt-new` / `wt-clean` / `wt-ship` 三个文件的 diff 为 **0 行**。

## 4. file:line diff 摘要

### 4.1 `clients/macos/scripts/install-mac.sh`（+10 / −1）

```diff
@@ -8,6 +8,12 @@ BUNDLE_ID="ai.humanagent.mac"
+# Staging lives on the extension volume only; see scripts/lib/tmp-root.sh for
+# the single owner of temporary-directory placement. A missing or unusable root
+# is a hard error (exit 78), never a relocation to a system temp directory.
+# shellcheck source=../../../scripts/lib/tmp-root.sh
+. "$(cd "$SCRIPT_DIR/../../.." && pwd -P)/scripts/lib/tmp-root.sh"
+
@@ -16,7 +22,9 @@
-STAGE_APP="$(mktemp -d)/HumanAgent.app"
+STAGE_ROOT="$(ha_mktemp_dir ha-mac-stage)"
+trap 'rm -rf "$STAGE_ROOT"' EXIT
+STAGE_APP="$STAGE_ROOT/HumanAgent.app"
```

参数语义与安装流程不变：`$HUMANAGENT_MAC_INSTALL_DIR`、`$HUMANAGENT_MAC_SIGN_IDENTITY`、`swift build -c release`、两次 `codesign --verify`、`rm -rf "$APP_BUNDLE"` + `mv` 全部原样。新增的 `trap` 只清理 staging 根（原实现 `mktemp -d` 的临时目录从未清理，属既有泄漏）。

### 4.2 `scripts/deploy-remote-node.sh`（+6 / −2，上一切片已完成）

临时来源已改为 `ha_mktemp_file ha-deploy` / `ha_mktemp_dir ha-stage`，本次未再改动，只复验。

### 4.3 `/Users/fanzhang/.local/bin/_wt-tmp.sh`（−70 / +81，重写）

原件备份：`/Users/fanzhang/.local/bin/.wt-pre-unify-bak/`（`_wt-tmp.sh` / `wt-new` / `wt-clean` / `wt-ship`）。

### 4.4 `wt-new` / `wt-clean` / `wt-ship`

**未改动**（`git`-equivalent diff 为 0；三者 mtime 仍为 Dec 16 11:41）。行为来源被收口，文件本身不需要动。

## 5. 实测（全部真跑）

环境：`GNU bash 3.2.57`（macOS 自带），`shellcheck` 未安装（`command -v shellcheck` 返回非 0）。

### 5.1 语法检查

```
$ bash -n scripts/lib/tmp-root.sh            -> 0
$ bash -n scripts/deploy-remote-node.sh      -> 0
$ bash -n clients/macos/scripts/install-mac.sh -> 0
$ bash -n /Users/fanzhang/.local/bin/_wt-tmp.sh -> 0
$ bash -n /Users/fanzhang/.local/bin/wt-new  -> 0
$ bash -n /Users/fanzhang/.local/bin/wt-clean -> 0
$ bash -n /Users/fanzhang/.local/bin/wt-ship -> 0
ALL_SYNTAX_OK
$ command -v shellcheck -> 未安装，无法运行
```

### 5.2 正常路径 a：`TMPDIR` 未设置

```
$ unset TMPDIR; source _wt-tmp.sh; f="$(wt_mktemp_file wt-new-list)"
FILE=/Volumes/extension/tmp/wt/wt-new-list-jOWArK
UNDER_EXTENSION=yes
UNDER_SYSTEM_TMP=no
CLEANED=yes
exit=0
```

### 5.3 正常路径 b：显式 `TMPDIR` 优先

```
$ TMPDIR=/Volumes/extension/tmp/humanagent/custom
FILE=/Volumes/extension/tmp/humanagent/custom/wt-new-list-uM7X5D
CALLER_TMPDIR_WINS=yes
CLEANED=yes
exit=0
```

### 5.4 继承的 macOS 登录默认 `TMPDIR`

```
$ echo "INHERITED_TMPDIR=${TMPDIR:-<unset>}"
INHERITED_TMPDIR=/var/folders/jm/blkk8bbd6v78rv2pwxgxh3kr0000gn/T/
FILE=/Volumes/extension/tmp/wt/wt-new-list-v3SPAj
AMBIENT_REDIRECTED_TO_EXTENSION=yes
exit=0
```

（首次实跑此处失败：`/var/folders/...` 与 `getconf` 的 `/private/var/folders/...` 字面不等，被误判为调用方选择并 `exit 78`。修复为物理路径比较后通过。）

### 5.5 正常路径 c：不设 TMPDIR 真实新建 worktree

受控仓库（临时 Git 仓库，位于工作区 `.ha-scratch/`）：

```
$ ls -A /private/tmp > snap_before.txt; COUNT_BEFORE=686
$ env -u TMPDIR wt-new tmpzero --repo .ha-scratch/tkt0024/repo \
    --project tkt0024zero --playground .ha-scratch/tkt0024/playground2 \
    --date 20261216 --base HEAD
Preparing worktree (new branch 'feat/tmpzero-20261216')
WT_NEW_OK
repo=/Volumes/extension/code/humanagent/.ha-scratch/tkt0024/repo
project=tkt0024zero
branch=feat/tmpzero-20261216
base=HEAD
worktree=/Volumes/extension/code/humanagent/.ha-scratch/tkt0024/playground2/tkt0024zero/tmpzero-20261216
worktree_count=3
wt-new_exit=0

$ ls -A /private/tmp > snap_after.txt; COUNT_AFTER=686
$ diff snap_before.txt snap_after.txt
IDENTICAL_NO_NEW_ENTRIES
```

另一次同形态实跑（`tmpprobe`）同样 `WT_NEW_OK`，`/private/tmp` 计数 685 → 685。

**断言成立**：新树落 extension；`/tmp` 与 `/private/tmp` 前后零新增（名称级 `diff` 为空，强于计数比较）。

### 5.6 故障路径 4 项（真实 `wt-new` 入口，非最小片段）

| 入参 | stderr | exit | `/private/tmp` |
|---|---|---|---|
| `TMPDIR=/tmp/forbidden` | `ha-tmp-root: refusing system temp root /tmp/forbidden; set HA_TMP_ROOT (or TMPDIR) to a directory on /Volumes/extension` | **78** | 685 → 685 |
| `TMPDIR=/nonexistent-volume/x` | `ha-tmp-root: refusing /nonexistent-volume/x: nearest existing ancestor / is mounted from /, expected /Volumes/extension` | **78** | 685 → 685 |
| `TMPDIR=relative/tmp` | `ha-tmp-root: temporary root must be an absolute path, got relative/tmp` | **78** | 685 → 685 |
| `HA_TMP_MOUNT=/Volumes/not-mounted`（根卷不可用） | `ha-tmp-root: refusing /Volumes/extension/tmp/wt: nearest existing ancestor /Volumes/extension/tmp/wt is mounted from /Volumes/extension, expected /Volumes/not-mounted` | **78** | 685 → 685 |

四条均：非零退出、stderr 有明确原因、`/tmp` 零新增，且 `playground-fail` 目录**未被创建**（拒绝发生在任何写入之前）。

### 5.7 反向验证

```
$ ls -la /private/tmp | grep -E 'wt-new|ha-deploy|ha-stage'
NO_RESIDUE
$ ls -la /tmp | grep -E 'wt-new|ha-deploy|ha-stage'
NO_RESIDUE_TMP
$ ls -la /private/tmp | grep -E 'ha-mac-stage|ha-write-probe'
NO_RESIDUE_FROM_THIS_WORK
```

`/private/tmp` 总量从切片开始时的 685 变为结束时的 686，增量经 `ls -A -lt` 定位为 `ha-migration-report-staging.md`（Dec 16 12:21，非本切片产物）与 `c-domain-recovery/`（12:18，非本切片产物）。本切片相关模式（`wt-new` / `ha-deploy` / `ha-stage` / `ha-mac-stage` / `ha-write-probe`）零残留。

### 5.8 install-mac staging 分支实跑

`swift build` / `codesign` 不在本切片范围（且需 13GB 级构建），只实测改动的两行（helper 解析 + staging 目录创建）：

```
$ env -u TMPDIR bash t_inst.sh
STAGE_ROOT=/Volumes/extension/tmp/humanagent/ha-mac-stage-XWvJGq
UNDER_EXTENSION=yes
UNDER_SYSTEM_TMP=no
exit=0
```

## 6. cwd / task workspaceCwd 受支持更新入口（结论项）

**结论：入口存在，`/api/op` 统一 op 端点已覆盖两项需求。**

### 6.1 入口与字段

| 需求 | 路由 | op 键 | 请求体字段 | owner |
|---|---|---|---|---|
| 项目注册 cwd | `POST /api/op/project/{projectId}` | `update` | `cwd`（另有 `name`、`autoAuditEnabled`、`autoAuditBugThreshold`、`autoDispatchBugsEnabled`、`autoDispatchIdleThreshold`、`autoDispatchCooldownSecs`） | `crates/ha-server/src/routes/resource_op.rs:1242` `op_project_update` |
| 工作树登记 cwd | `POST /api/op/workspace/{workspaceId}` | `update` | `cwd`、`name` | `crates/ha-server/src/routes/resource_op.rs:1214` `op_workspace_update` |

op 行注册：`resource_op.rs:1435`（`workspace.update`）、`:1438`（`project.update`）。
后端实现：`crates/ha-runtime/src/workspace/sync.rs:45` `update_workspace`、`:186` `update_project_and_reconcile_automation`。

**重要语义**：`update_workspace` 在改 `cwd` 时会**级联**把旧 cwd 的子项目一起改掉（`sync.rs:62-66`）。因此迁移一棵树通常只需一次 `workspace.update`，不必逐个 project 调用。

### 6.2 真实调用示例

```
curl -X POST http://127.0.0.1:10086/api/op/workspace/<workspaceId> \
  -H 'content-type: application/json' \
  -d '{"op":"update","cwd":"/Volumes/extension/playground/humanagent/<slug>-<yyyymmdd>"}'
```

（只做校验级探测，未改任何真实登记。）

### 6.3 校验级探测的实测限制（如实记录）

对运行中的 daemon（`:10086`，`/api/health` 返回 200、`/api/meta` 返回完整元数据）直接 `POST /api/op/...` 全部返回 **404 `not found`**，包括本该由路由门拒绝的畸形请求。原因是该进程是**旧构建**：二进制 mtime `Dec 16 03:10`，早于 `resource_op.rs` 最后一次提交（`5160cc50f`，`2026-12-16 06:51`），该构建里尚无 `/api/op` 路由。因此**不能**用这个 daemon 做入口探测，也不能据此推断入口不存在。

替代证据（真实 HTTP 路径，非源码推断）：

```
$ HA_TMP_ROOT=/Volumes/extension/tmp/humanagent \
    cargo test -p ha-server --release --lib \
    tests::serves_http_api_and_static_ui_end_to_end -- --exact --nocapture
test tests::serves_http_api_and_static_ui_end_to_end ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 26 filtered out
```

该测试在真实 HTTP server 上依次调用 `POST /api/op/workspace/new`（`op:create`）、`POST /api/op/workspace/{ws_id}`（`op:update`，断言 `workspace.name`）、`POST /api/op/workspace/{ws_id}`（`op:create_project`）、`POST /api/op/project/{proj_id}`（`op:update`，断言 `project.name`）、再 `op:delete` 两条，全部通过（`crates/ha-server/src/lib.rs:292-345`）。

### 6.4 关于「为何不能直改私有 runtime JSON」

不能直接改的理由（架构层，不是偏好）：

1. `update_workspace` / `update_project_and_reconcile_automation` 在写回前持有 `write_state()` 锁并调用 `save_workspaces()` 落盘（`sync.rs:41-42`），绕过后会与运行时内存态分叉，daemon 下次写盘即覆盖。
2. `update_project_and_reconcile_automation` 的职责不止改 cwd，还要 reconcile 自动派单状态（`clear_auto_dispatch_cooldown` 等），直改 JSON 会跳过这段一致性维护。
3. cwd 迁移有级联语义（`sync.rs:62-66`），直改单条记录会留下新旧 cwd 混存的项目。

**因此 `humanagent-rs --help` 无 cwd 子命令是 CLI 层的缺口，不是架构缺口**：受支持入口在 HTTP op 端点。若要在 CLI 侧补齐，位置应是 `crates/ha-server/src/main.rs` 的子命令枚举 + 一次 `POST /api/op/{resource}/{id}` 转发，属另一条线（本切片只出结论，不改代码）。

## 7. 未纳入改写范围的命中清单与理由

见 §2.2。要点复述：`crates/` 命中 116 个文件 / 417 行（生产约 13 行，其余为测试夹具），属 Rust 侧，任务红线禁止改动；非 `crates` 的 5 个文件全是 `docs/` 与 `note.md` 里的 `/private/tmp/...` 历史证据文字记录，改写等于伪造证据。

## 8. 遗留风险（供父任务决定是否另立线）

1. **`fs_sandbox` / `safety_guard` 白名单不含 extension 根**。`crates/ha-operators/src/tool_ops/fs_sandbox.rs:929/1066/1115` 与 `safety_guard.rs:94` 把 `$TMPDIR` 当合法可写根与受保护祖先。脚本侧写入 `/Volumes/extension/tmp/...` 走的是 `exec_command`，不经沙箱，本次实测未受影响；但若未来 Rust 侧要在同一根写入，会被沙箱拒绝。
2. **`.wt-pre-unify-bak/` 备份目录**位于 `/Users/fanzhang/.local/bin/`，含旧 `_wt-tmp.sh` 副本。它在 shim 的候选路径之外，不会被误 source，但属未受控残留。建议确认后删除。
3. **CLI 无 cwd 子命令**（§6.4），需另一条线补。

## 9. 工作树与落盘状态

```
$ git status --porcelain -- scripts/ clients/
 M clients/macos/scripts/install-mac.sh
 M scripts/deploy-remote-node.sh
?? scripts/lib/
```

按红线保持**未提交**（合流冻结）。未 push、未 merge、未重启 daemon、未做 OTA。未动 `.worktrees/bug0123-final-merge` 与 `task-852bc4aa` 整合线写域。测试产物（`.ha-scratch/tkt0024/` 含临时仓库与两条 worktree）已 `worktree remove` + `prune` + 分支删除后整体清理。

报告复制到交付约定路径（需在有该路径写权限的环境执行）：

```
cp /Volumes/extension/code/humanagent/docs/audits/2026-12-16-tool-tmp-root-unify.md \
   /Volumes/extension/offload/humanagent/migration/tool-tmp-root-unify.md
```
