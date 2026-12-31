package ai.humanagent.remote

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.net.URI

data class BootstrapEndpoint(
    val id: String,
    val label: String,
    val baseUrl: String,
    val isDefault: Boolean = false,
)

object EndpointStore {
    private const val PREFS_NAME = "humanagent_remote_prefs"
    private const val KEY_ACTIVE_ENDPOINT = "active_endpoint"
    private const val KEY_CANDIDATE_ENDPOINTS = "candidate_endpoints"
    private const val KEY_ZTERM_RELAY_CONFIG = "zterm_relay_config"
    const val DEFAULT_PORT = 10086
    const val MAX_CANDIDATES = 12
    const val LOCAL_ENDPOINT = "http://127.0.0.1:10086"
    const val LOCAL_ENDPOINT_LABEL = "This Phone (Local)"

    /**
     * Normalizes a HumanAgent daemon endpoint URL:
     * - `100.64.1.5` -> `http://100.64.1.5:10086`
     * - `192.168.1.8:10086/` -> `http://192.168.1.8:10086`
     * - `https://ha.example.com/` -> `https://ha.example.com`
     */
    fun normalize(raw: String?): String? {
        val trimmed = (raw ?: "").trim().trimEnd('/')
        if (trimmed.isEmpty()) return null
        return when {
            trimmed.contains("://") -> {
                if (trimmed.startsWith("http://") || trimmed.startsWith("https://")) trimmed else null
            }
            trimmed.contains(":") -> "http://$trimmed"
            else -> "http://$trimmed:$DEFAULT_PORT"
        }
    }

    /**
     * Always pins [LOCAL_ENDPOINT] as the built-in entry while preserving [active] (if valid)
     * and remote history order without duplicates.
     */
    fun pinLocalEndpoints(rawCandidates: List<String>, active: String? = null): List<String> {
        val out = LinkedHashSet<String>()
        val normActive = normalize(active)
        if (normActive != null) {
            out.add(normActive)
        }
        out.add(LOCAL_ENDPOINT)
        for (raw in rawCandidates) {
            normalize(raw)?.let { out.add(it) }
        }
        val list = out.toList()
        if (list.size <= MAX_CANDIDATES) return list
        val trimmed = ArrayList<String>(MAX_CANDIDATES)
        trimmed.add(list.first())
        if (LOCAL_ENDPOINT != list.first()) {
            trimmed.add(LOCAL_ENDPOINT)
        }
        for (item in list.drop(1)) {
            if (trimmed.size >= MAX_CANDIDATES) break
            if (!trimmed.contains(item)) trimmed.add(item)
        }
        return trimmed
    }

    /**
     * Builds `BootstrapEndpointEntry`-compatible objects for `window.__HA_CLIENT_BOOTSTRAP__.endpoints`.
     * `"This Phone (Local)"` is always emitted first with `isDefault = true`.
     */
    fun buildBootstrapEndpoints(
        candidates: List<String>,
        active: String? = null,
    ): List<BootstrapEndpoint> {
        val merged = pinLocalEndpoints(candidates, active)
        val out = ArrayList<BootstrapEndpoint>(merged.size)
        out.add(
            BootstrapEndpoint(
                id = "local",
                label = LOCAL_ENDPOINT_LABEL,
                baseUrl = LOCAL_ENDPOINT,
                isDefault = true,
            ),
        )
        var remoteIndex = 1
        for (url in merged) {
            if (url == LOCAL_ENDPOINT) continue
            out.add(
                BootstrapEndpoint(
                    id = "remote-$remoteIndex",
                    label = displayLabelFor(url),
                    baseUrl = url,
                    isDefault = false,
                ),
            )
            remoteIndex += 1
        }
        return out
    }

    fun displayLabelFor(url: String): String {
        val norm = normalize(url) ?: return url
        if (norm == LOCAL_ENDPOINT) return LOCAL_ENDPOINT_LABEL
        return runCatching {
            val uri = URI(norm)
            val host = uri.host ?: return norm
            val port = uri.port
            if (port > 0 && port != 80 && port != 443) "$host:$port" else host
        }.getOrDefault(norm)
    }

    fun loadActive(context: Context): String {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalize(prefs.getString(KEY_ACTIVE_ENDPOINT, null)) ?: LOCAL_ENDPOINT
    }

    fun hasExplicitSelection(context: Context): Boolean {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.contains(KEY_ACTIVE_ENDPOINT) || loadRelayConfigJson(context) != null
    }

    fun loadCandidates(context: Context): List<String> {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val rawList = ArrayList<String>()
        val raw = prefs.getString(KEY_CANDIDATE_ENDPOINTS, null)
        if (!raw.isNullOrBlank()) {
            runCatching {
                val arr = JSONArray(raw)
                for (i in 0 until arr.length()) {
                    rawList.add(arr.optString(i))
                }
            }
        }
        val active = normalize(prefs.getString(KEY_ACTIVE_ENDPOINT, null)) ?: LOCAL_ENDPOINT
        return pinLocalEndpoints(rawList, active)
    }

    fun loadBootstrapEndpoints(context: Context): List<BootstrapEndpoint> {
        val active = loadActive(context)
        return buildBootstrapEndpoints(loadCandidates(context), active)
    }

    fun saveActive(context: Context, normalizedUrl: String) {
        val norm = normalize(normalizedUrl) ?: return
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val merged = pinLocalEndpoints(loadCandidates(context), active = norm)
        val arr = JSONArray()
        merged.forEach { arr.put(it) }
        prefs.edit()
            .putString(KEY_ACTIVE_ENDPOINT, norm)
            .putString(KEY_CANDIDATE_ENDPOINTS, arr.toString())
            .apply()
    }

    fun mergeCandidates(context: Context, urls: List<String>) {
        if (urls.isEmpty()) return
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val active = loadActive(context)
        val combined = ArrayList<String>(urls.size + MAX_CANDIDATES)
        combined.addAll(urls)
        combined.addAll(loadCandidates(context))
        val merged = pinLocalEndpoints(combined, active = active)
        val arr = JSONArray()
        merged.forEach { arr.put(it) }
        prefs.edit().putString(KEY_CANDIDATE_ENDPOINTS, arr.toString()).apply()
    }

    fun loadRelayConfigJson(context: Context): JSONObject? {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val raw = prefs.getString(KEY_ZTERM_RELAY_CONFIG, null)?.trim() ?: return null
        if (raw.isEmpty()) return null
        return runCatching {
            val obj = JSONObject(raw)
            if (obj.optString("accessToken").isNotBlank()) obj else null
        }.getOrNull()
    }

    fun saveRelayConfigJson(context: Context, config: JSONObject) {
        if (config.optString("accessToken").isBlank()) return
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().putString(KEY_ZTERM_RELAY_CONFIG, config.toString()).apply()
    }

    fun clearRelayConfig(context: Context) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().remove(KEY_ZTERM_RELAY_CONFIG).apply()
    }
}
