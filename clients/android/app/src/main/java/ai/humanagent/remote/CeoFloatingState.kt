package ai.humanagent.remote

import android.graphics.Color
import org.json.JSONObject
import java.time.Instant

data class CeoFloatingVisualSpec(
    val id: String,
    val accentColor: Int,
    val haloColor: Int,
    val bgColor: Int,
    val pulseDurationMs: Long,
    val defaultTitle: String,
)

data class CeoFloatingSnapshot(
    val stateId: String = "idle",
    val badgeCount: Int = 0,
    val statusText: String = "CEO 就绪",
    val headline: String = "",
    val endpoint: String = "",
    val authToken: String = "",
)

data class CeoFloatingChatMessage(
    val role: String,
    val content: String,
)

object CeoFloatingState {
    private val VISUAL_TABLE = listOf(
        CeoFloatingVisualSpec(
            id = "problem",
            accentColor = Color.parseColor("#EF4444"),
            haloColor = Color.parseColor("#FF6B6B"),
            bgColor = Color.parseColor("#1F1012"),
            pulseDurationMs = 480L,
            defaultTitle = "CEO 有问题",
        ),
        CeoFloatingVisualSpec(
            id = "running",
            accentColor = Color.parseColor("#3B82F6"),
            haloColor = Color.parseColor("#60A5FA"),
            bgColor = Color.parseColor("#0F172A"),
            pulseDurationMs = 1600L,
            defaultTitle = "CEO 执行中",
        ),
        CeoFloatingVisualSpec(
            id = "result",
            accentColor = Color.parseColor("#22C55E"),
            haloColor = Color.parseColor("#4ADE80"),
            bgColor = Color.parseColor("#0D1F16"),
            pulseDurationMs = 2200L,
            defaultTitle = "CEO 有结果",
        ),
        CeoFloatingVisualSpec(
            id = "idle",
            accentColor = Color.parseColor("#6B7280"),
            haloColor = Color.parseColor("#9CA3AF"),
            bgColor = Color.parseColor("#141418"),
            pulseDurationMs = 0L,
            defaultTitle = "CEO 就绪",
        ),
    )

    fun resolveVisual(stateId: String): CeoFloatingVisualSpec {
        return VISUAL_TABLE.firstOrNull { it.id == stateId } ?: VISUAL_TABLE.last()
    }

    fun fromBridgeJson(obj: JSONObject, prev: CeoFloatingSnapshot): CeoFloatingSnapshot {
        val rawState = obj.optString("stateId", prev.stateId).trim().lowercase()
        val spec = resolveVisual(rawState)
        val badge = if (obj.has("badgeCount")) obj.optInt("badgeCount", 0).coerceAtLeast(0) else prev.badgeCount
        val status = obj.optString("statusText", "").trim().ifEmpty { spec.defaultTitle }.take(48)
        val headline = if (obj.has("headline")) {
            obj.optString("headline", "").replace(Regex("\\s+"), " ").trim().take(80)
        } else {
            prev.headline
        }
        val endpoint = obj.optString("endpoint", "").trim().ifEmpty { prev.endpoint }
        val authToken = if (obj.has("authToken")) obj.optString("authToken", "") else prev.authToken
        return CeoFloatingSnapshot(
            stateId = spec.id,
            badgeCount = badge,
            statusText = status,
            headline = headline,
            endpoint = endpoint,
            authToken = authToken,
        )
    }

    private fun parseIsoMs(raw: String): Long {
        if (raw.isBlank()) return 0L
        return runCatching { Instant.parse(raw).toEpochMilli() }.getOrDefault(0L)
    }

    fun parseDaemonSnapshot(
        rawJson: String,
        endpoint: String,
        seenResultMs: Long,
        authToken: String,
    ): CeoFloatingSnapshot {
        val root = JSONObject(rawJson)
        val tasks = root.optJSONArray("tasks") ?: return CeoFloatingSnapshot(endpoint = endpoint, authToken = authToken)

        var waitingCount = 0
        var waitingHead = ""
        var waitingTs = 0L
        var failedCount = 0
        var failedHead = ""
        var failedTs = 0L
        var runningCount = 0
        var runningHead = ""
        var runningTs = 0L
        var latestOkHead = ""
        var latestOkTs = 0L

        for (i in 0 until tasks.length()) {
            val t = tasks.optJSONObject(i) ?: continue
            val taskId = t.optString("taskId", "")
            if (taskId.isEmpty() || t.optBoolean("archived", false)) continue
            val projectId = t.optString("projectId", "")
            val agentKey = t.optString("agentKey", "")
            if (projectId != "global" && agentKey != "global:ceo" && agentKey != "global:implicit") continue

            val status = t.optString("status", "").lowercase()
            val stage = t.optString("stage", "").lowercase()
            val rt = t.optString("runtimeStatus", "").lowercase()
            val ts = parseIsoMs(t.optString("updatedAt", t.optString("createdAt", "")))
            val head = t.optString("title", t.optString("waitingQuestion", taskId))
                .replace(Regex("\\s+"), " ")
                .trim()
                .take(80)
            val approval = t.optJSONObject("pendingApproval")
            val needsHuman = approval != null && (
                approval.optBoolean("requiresHuman", false) ||
                    approval.optString("currentApprover", "") == "human"
                )

            when {
                needsHuman -> {
                    waitingCount += 1
                    if (ts >= waitingTs) {
                        waitingTs = ts
                        waitingHead = head
                    }
                }
                (status == "failed" || status == "blocked") && (stage != "closed" || ts > seenResultMs) -> {
                    failedCount += 1
                    if (ts >= failedTs) {
                        failedTs = ts
                        failedHead = head
                    }
                }
                status == "running" || status == "queued" || rt == "running" || rt == "streaming" -> {
                    runningCount += 1
                    if (ts >= runningTs) {
                        runningTs = ts
                        runningHead = head
                    }
                }
                status == "succeeded" && ts >= latestOkTs -> {
                    latestOkTs = ts
                    latestOkHead = head
                }
            }
        }

        return when {
            waitingCount > 0 -> CeoFloatingSnapshot("problem", waitingCount, "CEO 待你确认 $waitingCount", waitingHead, endpoint, authToken)
            failedCount > 0 -> CeoFloatingSnapshot("problem", failedCount, "CEO 有问题 $failedCount", failedHead, endpoint, authToken)
            runningCount > 0 -> CeoFloatingSnapshot("running", runningCount, "CEO 执行中 $runningCount", runningHead, endpoint, authToken)
            latestOkTs > seenResultMs && latestOkHead.isNotEmpty() -> CeoFloatingSnapshot("result", 1, "CEO 有结果", latestOkHead, endpoint, authToken)
            else -> CeoFloatingSnapshot("idle", 0, "CEO 就绪", latestOkHead, endpoint, authToken)
        }
    }

    fun parseChatHistory(rawJson: String): List<CeoFloatingChatMessage> {
        val root = JSONObject(rawJson)
        val arr = root.optJSONArray("messages") ?: return emptyList()
        val out = ArrayList<CeoFloatingChatMessage>()
        for (i in 0 until arr.length()) {
            val m = arr.optJSONObject(i) ?: continue
            val data = m.optJSONObject("data") ?: continue
            val role = data.optString("role", "").trim()
            if (role != "user" && role != "assistant") continue
            val content = data.optString("content", data.optString("conclusionSummary", "")).trim()
            if (content.isNotEmpty()) {
                out.add(CeoFloatingChatMessage(role = role, content = content))
            }
        }
        return out.takeLast(12)
    }
}
