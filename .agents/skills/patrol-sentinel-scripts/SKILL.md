---
name: patrol-sentinel-scripts
description: 后台巡检与应急灭火 Agent（Patrol）规范：严格遵守「外部事件池（Event Pool）+ 定时对比器（Comparator）+ 唤醒后持久化静默窗口（默认 1 小时）」输入输出解耦架构，禁止 Agent 自写高频 crontab/触发脚本或直连 /api/chat。
---

# Patrol Event Pool & Comparator（巡检输入输出解耦与防风暴规范）

## 1. 硬性安全红线（严禁违反）

1. **禁止 Agent 自写外部触发脚本或安装 `crontab`**：
   - 外部探针/监控源（如 `homewrt` 网络探针）的注册、Token 签发、静默时长（默认 `3600` 秒，硬下限 `300` 秒）及优先级策略，一律由人类通过外部配置（`~/.humanagent/patrol-sources.json` 或 `POST /api/patrol/sources`）管理。
   - 严禁任何 Agent 通过 shell 编写自循环唤醒脚本、安装 `crontab` 或向 `/api/chat`、`humanagent-rs send` 高频投递告警。
2. **输入与输出彻底解耦（0 Token 事件池 + 定时对比器）**：
   - 外部监控源只能携带预配 `X-Patrol-Token` 向 `POST /api/patrol/events` 投递轻量状态快照（O(1) 按 `(sourceId, dedupKey)` 合并入池，**0 Token，绝不直接创建 Task 或唤醒推理**）。
   - 服务端内置定时对比器（每 60s 本地纯计算）按四重门禁裁决是否投递到目标 Agent 的 Priority Inbox：
     1. **变化对比（Diff）**：仅当 `fingerprint` 相对上次已评估快照发生变化且 `status == "alert"` 时继续；`status == "ok"` 自动清障不唤醒。
     2. **持久化静默窗口（Post-Wakeup Silence）**：写入 `~/.humanagent/patrol-silence.json`（重启不失效），默认唤醒一次后同源静默 **3600 秒（1 小时）**。
     3. **优先级 × 忙闲策略**：`P0` 忙碌时也可按策略高优投递；`P1` 目标忙碌时暂留池中等待空闲；`P2`/`P3` 永不抢占忙碌推理，仅空闲时静默入栏。
     4. **全局周期上限**：每轮对比最多放行 3 条外部唤醒，彻底避免高频风暴打死推理服务器。
3. **被唤醒后的静默控制**：
   - Agent 被巡检事件唤醒、完成处置或转人工跟进后，调用 `patrol.silence(sourceId, durationSecs, reason)` 延长静默窗口（例如 `3600` / `21600` 秒）。
   - Agent 侧只能延长静默，框架禁止任何 Agent 缩短已有静默窗口或绕过 300 秒硬下限。

## 2. 外部监控源投递格式（仅供人类/外部运维配置参考）

```bash
curl -fsS -X POST "${DAEMON_URL}/api/patrol/events" \
  -H "Content-Type: application/json" \
  -H "X-Patrol-Token: ${PATROL_SOURCE_TOKEN}" \
  -d '{
    "sourceId": "homewrt-net",
    "dedupKey": "dns-53",
    "status": "alert",
    "severity": "P1",
    "summary": "dnsmasq 127.0.0.1:53 解析超时",
    "metrics": { "rttMs": 3200 }
  }'
```

- 指标恢复正常时上报 `"status": "ok"`，对比器自动清除该 `dedupKey` 告警态，消耗 0 Token。
