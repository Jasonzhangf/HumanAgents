package ai.humanagent.remote

import android.accessibilityservice.AccessibilityService
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo

/**
 * Display 0 fallback AccessibilityService used when neither Root (`su`) nor Shizuku/ADB
 * privilege channels are active. Clean-room MIT implementation.
 */
class HumanAgentAccessibilityService : AccessibilityService() {
    companion object {
        @Volatile
        private var instance: HumanAgentAccessibilityService? = null

        @Volatile
        private var lastPackageName: String = ""

        fun isConnected(): Boolean = instance != null

        fun currentPackageName(): String = lastPackageName

        fun dumpCurrentTreeXml(maxNodes: Int = 250): String {
            val svc = instance ?: return ""
            val root = runCatching { svc.rootInActiveWindow }.getOrNull() ?: return ""
            val sb = StringBuilder(2048)
            var count = 0
            sb.append("<hierarchy>")
            fun visit(node: AccessibilityNodeInfo?) {
                if (node == null || count >= maxNodes) return
                count += 1
                val pkg = escapeXml(node.packageName?.toString().orEmpty())
                val cls = escapeXml(node.className?.toString().orEmpty())
                val text = escapeXml(node.text?.toString().orEmpty())
                val desc = escapeXml(node.contentDescription?.toString().orEmpty())
                sb.append("<node pkg=\"").append(pkg)
                    .append("\" class=\"").append(cls)
                    .append("\" text=\"").append(text)
                    .append("\" content-desc=\"").append(desc)
                    .append("\" clickable=\"").append(node.isClickable)
                    .append("\" enabled=\"").append(node.isEnabled)
                    .append("\">")
                for (i in 0 until node.childCount) {
                    if (count >= maxNodes) break
                    visit(node.getChild(i))
                }
                sb.append("</node>")
            }
            visit(root)
            sb.append("</hierarchy>")
            return sb.toString()
        }

        private fun escapeXml(s: String): String = s
            .replace("&", "&amp;")
            .replace("<", "&lt;")
            .replace(">", "&gt;")
            .replace("\"", "&quot;")
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        val pkg = event?.packageName?.toString()?.trim().orEmpty()
        if (pkg.isNotEmpty()) {
            lastPackageName = pkg
        }
    }

    override fun onInterrupt() {
        // No-op: passive observer until explicit agent action.
    }

    override fun onDestroy() {
        if (instance === this) {
            instance = null
        }
        super.onDestroy()
    }
}
