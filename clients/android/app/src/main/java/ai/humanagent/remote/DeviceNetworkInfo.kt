package ai.humanagent.remote

import android.os.Build
import java.net.Inet4Address
import java.net.NetworkInterface

object DeviceNetworkInfo {
    fun sanitizeNodeId(rawModel: String?): String {
        val cleaned = (rawModel ?: "")
            .trim()
            .map { ch ->
                if (ch.isLetterOrDigit() || ch == '-' || ch == '_') ch else '-'
            }
            .joinToString("")
            .replace(Regex("-+"), "-")
            .trim('-')
        return if (cleaned.isEmpty() || cleaned.equals("localhost", ignoreCase = true)) {
            "android-phone"
        } else {
            cleaned
        }
    }

    fun deviceModel(): String {
        val model = runCatching { Build.MODEL }.getOrNull()?.trim().orEmpty()
        return if (model.isEmpty() || model.equals("unknown", ignoreCase = true)) {
            "Android Phone"
        } else {
            model
        }
    }

    fun deviceNodeId(): String = sanitizeNodeId(runCatching { Build.MODEL }.getOrNull())

    fun isTailscaleIpv4(ip: String): Boolean {
        val parts = ip.split('.')
        if (parts.size != 4) return false
        val first = parts[0].toIntOrNull() ?: return false
        val second = parts[1].toIntOrNull() ?: return false
        return first == 100 && second in 64..127
    }

    data class LocalIps(val lanIp: String?, val tailscaleIp: String?)

    fun detectLocalIps(): LocalIps {
        var bestLan: String? = null
        var fallbackLan: String? = null
        var tailscale: String? = null
        runCatching {
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching
            while (ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement()
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.orEmpty().lowercase()
                val addrs = iface.inetAddresses
                while (addrs.hasMoreElements()) {
                    val addr = addrs.nextElement()
                    if (addr !is Inet4Address || addr.isLoopbackAddress) continue
                    val ip = addr.hostAddress ?: continue
                    if (ip.startsWith("169.254.") || ip == "0.0.0.0") continue
                    if (isTailscaleIpv4(ip)) {
                        if (tailscale == null) tailscale = ip
                        continue
                    }
                    if (name.startsWith("wlan") || name.startsWith("eth") || name.startsWith("en")) {
                        bestLan = ip
                    } else if (fallbackLan == null) {
                        fallbackLan = ip
                    }
                }
            }
        }
        return LocalIps(lanIp = bestLan ?: fallbackLan, tailscaleIp = tailscale)
    }
}
