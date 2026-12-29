import Foundation
import AppKit
import WebKit
import UserNotifications

enum EndpointNormalizer {
    static let defaultLocal = DaemonRules.defaultLocalEndpoint
    static let defaultPort = DaemonRules.defaultPort
    static let storageKey = "ai.humanagent.mac.activeEndpoint"

    static func normalize(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard !trimmed.isEmpty else { return nil }
        if trimmed.contains("://") {
            guard trimmed.hasPrefix("http://") || trimmed.hasPrefix("https://") else { return nil }
            return trimmed
        }
        if trimmed.contains(":") {
            return "http://\(trimmed)"
        }
        return "http://\(trimmed):\(defaultPort)"
    }

    static func loadActive() -> String {
        if let saved = UserDefaults.standard.string(forKey: storageKey),
           let norm = normalize(saved) {
            return norm
        }
        return defaultLocal
    }

    static func saveActive(_ url: String) {
        UserDefaults.standard.set(url, forKey: storageKey)
    }
}

struct BridgeCommandPayload: Decodable {
    let action: String
    let title: String?
    let body: String?
    let baseUrl: String?
    let url: String?
    let stateId: String?
    let badgeCount: Int?
}

final class NativeBridge: NSObject, WKScriptMessageHandler {
    weak var controller: MainWindowController?
    /// UI V2 channel state (`syncCeoFloatingState`: stateId `running`/`problem`, badgeCount = pending approvals).
    var onCeoFloatingState: ((String?, Int) -> Void)?

    /// Single source of truth for the `window.__HA_CLIENT_BOOTSTRAP__` protocol v1 payload.
    static func bootstrapConfig(activeEndpoint: String) -> [String: Any] {
        [
            "protocolVersion": 1,
            "platform": "macos",
            "mode": "local-host-and-ui",
            "capabilities": [
                "remoteUiOnly": false,
                "canHostLocalDaemon": true,
                "supportsNativeNotifications": true,
                "supportsClipboardImages": true,
                "supportsEndpointSwitcher": true,
                "supportsExternalLinks": true,
            ],
            "activeEndpoint": activeEndpoint,
            "endpoints": [
                [
                    "id": "local",
                    "label": "Local Daemon",
                    "baseUrl": EndpointNormalizer.defaultLocal,
                    "isDefault": true,
                ],
            ],
        ]
    }

    static func bootstrapScript(activeEndpoint: String) -> WKUserScript {
        let config = bootstrapConfig(activeEndpoint: activeEndpoint)
        let data: Data
        do {
            data = try JSONSerialization.data(withJSONObject: config, options: [.sortedKeys])
        } catch {
            fatalError("bootstrap config must stay JSON-serializable: \(error)")
        }
        let json = String(data: data, encoding: .utf8) ?? "{}"
        let js = "window.__HA_CLIENT_BOOTSTRAP__ = \(json);"
        return WKUserScript(source: js, injectionTime: .atDocumentStart, forMainFrameOnly: false)
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "humanagent",
              let raw = message.body as? String,
              let data = raw.data(using: .utf8),
              let cmd = try? JSONDecoder().decode(BridgeCommandPayload.self, from: data) else {
            return
        }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            switch cmd.action {
            case "notify":
                self.postNotification(title: cmd.title ?? "HumanAgent", body: cmd.body ?? "")
            case "switchEndpoint":
                if let next = cmd.baseUrl, let norm = EndpointNormalizer.normalize(next) {
                    self.controller?.switchEndpoint(norm)
                }
            case "openEndpointPicker":
                self.controller?.promptEndpointSwitch()
            case "openExternal":
                if let urlStr = cmd.url, let u = URL(string: urlStr) {
                    NSWorkspace.shared.open(u)
                }
            case "restartLocalDaemon":
                self.controller?.restartLocalDaemon()
            case "syncCeoFloatingState":
                self.onCeoFloatingState?(cmd.stateId, cmd.badgeCount ?? 0)
            default:
                break
            }
        }
    }

    private func postNotification(title: String, body: String) {
        let center = UNUserNotificationCenter.current()
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        // UI V2 only posts approval alerts through `notify`; clicking jumps to the approvals inbox.
        content.userInfo = [NotificationCenterBridge.routeUserInfoKey: ["panel": "inbox"]]
        let req = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
        center.add(req, withCompletionHandler: nil)
    }
}