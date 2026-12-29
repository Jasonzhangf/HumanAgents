import Foundation
import UserNotifications

/// Owns `UNUserNotificationCenter` authorization, foreground presentation and click routing.
final class NotificationCenterBridge: NSObject, UNUserNotificationCenterDelegate {
    static let routeUserInfoKey = "route"

    /// Called on the main queue when the user clicks a delivered notification.
    var onRoute: (([String: String]) -> Void)?

    private var started = false

    func start() {
        guard !started else { return }
        started = true
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        center.requestAuthorization(options: [.alert, .sound, .badge]) { granted, error in
            if let error {
                NSLog("[HumanAgentMac] notification authorization failed: \(error.localizedDescription)")
            } else {
                NSLog("[HumanAgentMac] notification authorization granted=\(granted)")
            }
        }
    }

    /// Posts a local notification. Reusing `identifier` replaces a pending notification with
    /// the same id, which keeps offline/online transition alerts deduplicated.
    func post(
        title: String,
        body: String,
        route: [String: String]? = nil,
        identifier: String = UUID().uuidString
    ) {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        if let route {
            content.userInfo = [Self.routeUserInfoKey: route]
        }
        let request = UNNotificationRequest(identifier: identifier, content: content, trigger: nil)
        UNUserNotificationCenter.current().add(request, withCompletionHandler: nil)
    }

    static func route(fromUserInfo userInfo: [AnyHashable: Any]) -> [String: String]? {
        userInfo[routeUserInfoKey] as? [String: String]
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list, .sound])
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let route = Self.route(fromUserInfo: response.notification.request.content.userInfo) ?? [:]
        DispatchQueue.main.async { [weak self] in
            self?.onRoute?(route)
        }
        completionHandler()
    }
}