package ai.humanagent.remote

import android.content.Context

object EndpointStore {
    private const val PREFS_NAME = "humanagent_remote_prefs"
    private const val KEY_ACTIVE_ENDPOINT = "active_endpoint"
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

    fun saveActive(context: Context, normalizedUrl: String) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().putString(KEY_ACTIVE_ENDPOINT, normalizedUrl).apply()
    }
}
