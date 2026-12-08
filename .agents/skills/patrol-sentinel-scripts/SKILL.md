---
name: patrol-sentinel-scripts
description: 后台巡检与应急灭火 Agent（Patrol）专属技能：将用户监控与业务推进目标一键适配为低耗零 Token 的 cron/trigger 监控脚本，支持异常实时触发、去重防抖、动态自我演化、Action Item 闭环派发（如 RCC 400/502 触发 Codex 修复）与分级止血升级 CEO。
---

# Patrol Sentinel Scripts（巡检自触发脚本编写与灭火规范）

## 1. 核心设计原则
1. **零 Token 高频监测 + 异常事件 Trigger 唤醒**：
   - 日常高频监测（每 1–5 分钟）由本机轻量脚本 `~/.humanagent/patrol-scripts/<job-id>.sh` + 系统 `crontab` 完成；指标正常时直接 `exit 0`，消耗 0 Token。
   - 仅在连续越阈或发现新异常样本时，由脚本通过 `POST http://127.0.0.1:10086/api/patrol-jobs/<job-id>/trigger` 携带结构化现场 JSON 唤醒 Patrol Agent。
   - `patrol-jobs` 自身定时周期设为低频（如每 6h / 12h / 每日一次），仅作为「守护进程的守护进程」核验脚本是否存活、阈值是否漂移、是否需要演化规则。
2. **每次唤醒必须动态更新（严禁死板只做旧检查）**：
   - 每次被唤醒后，若发现新异常模式、新错误码/样本特征、误报噪音或阈值漂移，必须同步调用 `patrol.update` 更新巡检目标与 Action Items，并同步修订 `~/.humanagent/patrol-scripts/<job-id>.sh`。
3. **每个巡检任务必须绑定可执行 Action Items（不止健康检查）**：
   - 监控到系统资源异常（磁盘/CPU/内存）：分级止血 + 升级 CEO 触达人类。
   - 监控到业务/质量样本异常（如 RCC 日志出现新的 `400` / `502` 失败样本）：自动去重登记/重开 Bug（`bug.search` → `bug.create(severity="p0"|"p1")`）并经 `ticket.create(bugIds=[...])` 派发对应项目显式 Agent / Codex 参与根因修复与回归，追踪至闭环。

## 2. 标准自触发脚本模板（`~/.humanagent/patrol-scripts/<job-id>.sh`）

```bash
#!/usr/bin/env bash
set -euo pipefail

JOB_ID="${1:-<job-id>}"
DAEMON_URL="${HUMANAGENT_DAEMON_URL:-http://127.0.0.1:10086}"
STATE_DIR="$HOME/.humanagent/patrol-scripts/state"
mkdir -p "$STATE_DIR"
STREAK_FILE="$STATE_DIR/${JOB_ID}.streak"

# 1) 采集指标或增量样本（示例：磁盘 / 内存 / CPU；业务巡检可替换为 RCC 400/502 增量扫描）
DISK_PCT=$(df -P / | awk 'NR==2 {gsub(/%/,"",$5); print $5}')
MEM_PCT=$(python3 -c '
import subprocess, re
# macOS / Linux 兼容快速估算；按目标宿主机 OS 适配
try:
    with open("/proc/meminfo") as f:
        kv = dict(re.findall(r"^(\w+):\s+(\d+)", f.read(), re.M))
    print(int(100 - int(kv["MemAvailable"]) * 100 / int(kv["MemTotal"])))
except Exception:
    print(0)
')
LOAD_1M=$(uptime | awk -F'load average[s]*:' '{print $2}' | awk -F',' '{gsub(/ /,"",$1); print $1}')

# 2) 阈值判定（支持 P0 / P1 / P2 分级）
SEVERITY=""
SUMMARY=""
DEDUP_KEY=""
if [ "${DISK_PCT:-0}" -ge 95 ]; then
  SEVERITY="p0"
  SUMMARY="根分区磁盘用量达 ${DISK_PCT}%（>=95%），系统濒临崩溃，需立即止血并通知 CEO"
  DEDUP_KEY="disk-p0-root"
elif [ "${DISK_PCT:-0}" -ge 88 ]; then
  SEVERITY="p1"
  SUMMARY="根分区磁盘用量达 ${DISK_PCT}%（>=88%），需清理临时文件/日志并汇报"
  DEDUP_KEY="disk-p1-root"
fi

# 3) 正常则清零连续计数并静默退出（0 Token）
if [ -z "$SEVERITY" ]; then
  echo 0 > "$STREAK_FILE"
  exit 0
fi

# 4) 连续越阈防抖（P0 立即触发；P1/P2 连续命中 2 次触发）
PREV=$(cat "$STREAK_FILE" 2>/dev/null || echo 0)
STREAK=$((PREV + 1))
echo "$STREAK" > "$STREAK_FILE"
if [ "$SEVERITY" != "p0" ] && [ "$STREAK" -lt 2 ]; then
  exit 0
fi

# 5) 携带现场指标快照触发 Patrol Agent（服务端自带 dedupKey + cooldownSecs 防风暴）
COOLDOWN=300
[ "$SEVERITY" = "p0" ] && COOLDOWN=120

PAYLOAD=$(python3 - "$SEVERITY" "$SUMMARY" "$DEDUP_KEY" "$COOLDOWN" "$DISK_PCT" "$MEM_PCT" "$LOAD_1M" <<'PY'
import json, sys
sev, summary, dedup, cooldown, disk, mem, load1 = sys.argv[1:8]
print(json.dumps({
    "source": "cron-script",
    "severity": sev,
    "summary": summary,
    "dedupKey": dedup,
    "cooldownSecs": int(cooldown),
    "metrics": {
        "diskPct": int(disk or 0),
        "memPct": int(mem or 0),
        "load1m": load1,
    }
}, ensure_ascii=False))
PY
)

curl -fsS -X POST "${DAEMON_URL}/api/patrol-jobs/${JOB_ID}/trigger" \
  -H "Content-Type: application/json" \
  -d "$PAYLOAD" >/dev/null
```

## 3. 幂等安装 / 更新 / 卸载 Crontab（严禁重复叠加条目）

```bash
JOB_ID="<job-id>"
SCRIPT="$HOME/.humanagent/patrol-scripts/${JOB_ID}.sh"
chmod +x "$SCRIPT"
TAG="# humanagent-patrol:${JOB_ID}"
CRON_LINE="*/2 * * * * ${SCRIPT} ${JOB_ID} >/dev/null 2>&1 ${TAG}"
(crontab -l 2>/dev/null | grep -vF "$TAG"; echo "$CRON_LINE") | crontab -
```

- 卸载/停用该巡检脚本时，仅移除对应 `$TAG` 行：
  `(crontab -l 2>/dev/null | grep -vF "$TAG") | crontab -`

## 4. 业务样本巡检模板要点（如 RCC 400 / 502 自动触发 Codex 修复）
- 在 `~/.humanagent/patrol-scripts/state/<job-id>.cursor` 持久化上次已扫描的日志偏移/最新时间戳，避免重复上报历史样本。
- 脚本仅扫描新增的 `status=400` / `status=502` 样本并按 `(provider, model, errorCode)` 聚合；无新样本直接 `exit 0`。
- 发现新样本即带着聚合样本路径、错误码与数量 POST `/api/patrol-jobs/<job-id>/trigger`；Patrol 唤醒后：
  1. `bug.search(includeClosed=true)` 查重；
  2. 新问题调用 `bug.create(severity="p0"|"p1", source="patrol")`，复发问题调用 `bug.reopen`；
  3. 立即通过 `ticket.create(bugIds=[...])` 派发目标项目显式 Agent 组织 Codex 根因修复与回归测试；
  4. 若发现新型错误特征，同步更新脚本过滤规则与 `patrol.update`。

## 5. 分级止血与 CEO 多渠道升级红线
- **安全红线**：应急止血只允许清理明确可再生的临时目录、旧日志、构建缓存或开启低功耗限流；严禁执行 `rm -rf /`、`rm -rf ~`、`diskutil erase*`、`tmux kill-server` 等破坏性命令。
- **P0 升级**：止血同时必须调用 `ask.agent(targetAgentKey="gp-mvp:ceo", ...)` 与 `comm.send(to="gp-mvp:ceo", subject="[P0 紧急告警] ...")`，要求 CEO 立即通过 QQ Bot / 审批收件箱 / 前端通知触达人类。
