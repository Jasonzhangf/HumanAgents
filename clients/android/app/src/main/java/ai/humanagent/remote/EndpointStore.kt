package ai.humanagent.remote

import android.content.Context
import org.json.JSONArray

object EndpointStore {
    private const val PREFS_NAME = "humanagent_remote_prefs"
    private const val KEY_ACTIVE_ENDPOINT = "active_endpoint"
    private const val KEY_CANDIDATE_ENDPOINTS = "candidate_endpoints"
    const val DEFAULT_PORT = 10086

    /**
     * Mirrors `ha_client_core::normalize_daemon_url`:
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

    fun loadActive(context: Context): String? {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalize(prefs.getString(KEY_ACTIVE_ENDPOINT, null))
    }

    fun loadCandidates(context: Context): List<String> {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val out = LinkedHashSet<String>()
        loadActive(context)?.let { out.add(it) }
        val raw = prefs.getString(KEY_CANDIDATE_ENDPOINTS, null)
        if (!raw.isNullOrBlank()) {
            runCatching {
                val arr = JSONArray(raw)
                for (i in 0 until arr.length()) {
                    normalize(arr.optString(i))?.let { out.add(it) }
                }
            }
        }
        return out.toList()
    }

    fun saveActive(context: Context, normalizedUrl: String) {
        val norm = normalize(normalizedUrl) ?: return
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val merged = LinkedHashSet<String>()
        merged.add(norm)
        merged.addAll(loadCandidates(context))
        val arr = JSONArray()
        merged.take(12).forEach { arr.put(it) }
        prefs.edit()
            .putString(KEY_ACTIVE_ENDPOINT, norm)
            .putString(KEY_CANDIDATE_ENDPOINTS, arr.toString())
            .apply()
    }

    fun mergeCandidates(context: Context, urls: List<String>) {
        if (urls.isEmpty()) return
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val merged = LinkedHashSet<String>()
        loadActive(context)?.let { merged.add(it) }
        for (u in urls) {
            normalize(u)?.let { merged.add(it) }
        }
        merged.addAll(loadCandidates(context))
        val arr = JSONArray()
        merged.take(12).forEach { arr.put(it) }
        prefs.edit().putString(KEY_CANDIDATE_ENDPOINTS, arr.toString()).apply()
    }
}
