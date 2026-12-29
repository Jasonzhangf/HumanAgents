import Foundation

/// Connection state of the daemon endpoint the macOS shell is currently watching.
enum DaemonConnectionState: String {
    case unknown
    case online
    case offline
}

/// Semantic state of the menu bar status dot.
enum StatusIndicator: Equatable {
    case unknown
    case healthy
    case problem
}

/// Pending approval counts returned by the daemon `/api/approvals/inbox` endpoint.
struct ApprovalInboxSnapshot: Equatable {
    let totalItems: Int
    let totalTickets: Int

    static let empty = ApprovalInboxSnapshot(totalItems: 0, totalTickets: 0)

    var pendingCount: Int { max(0, totalItems) + max(0, totalTickets) }

    static func parse(_ data: Data) -> ApprovalInboxSnapshot? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return nil
        }
        let items = (object["totalItems"] as? NSNumber)?.intValue ?? 0
        let tickets = (object["totalTickets"] as? NSNumber)?.intValue ?? 0
        return ApprovalInboxSnapshot(totalItems: items, totalTickets: tickets)
    }
}

/// Snapshot rendered by the menu bar item (`StatusItemController`).
struct ShellStatus: Equatable {
    var connection: DaemonConnectionState = .unknown
    var pendingCount: Int = 0
    var abnormal: Bool = false
    var endpoint: String = DaemonRules.defaultLocalEndpoint
}

/// Pure presentation rules for the menu bar item.
enum ShellStatusRules {
    static func indicator(for status: ShellStatus) -> StatusIndicator {
        switch status.connection {
        case .unknown:
            return .unknown
        case .offline:
            return .problem
        case .online:
            return status.abnormal ? .problem : .healthy
        }
    }

    static func menuBarTitle(pendingCount: Int) -> String {
        let count = max(0, pendingCount)
        return count > 0 ? "\(count)" : ""
    }

    static func approvalSummary(pendingCount: Int) -> String {
        let count = max(0, pendingCount)
        return count > 0 ? "待审批：\(count) 项" : "暂无待审批"
    }

    static func connectionLabel(_ connection: DaemonConnectionState) -> String {
        switch connection {
        case .unknown:
            return "连接中…"
        case .online:
            return "在线"
        case .offline:
            return "离线"
        }
    }
}

/// Edge-triggered daemon transitions that warrant a local notification.
enum DaemonTransition: Equatable {
    case none
    case cameOnline
    case wentOffline
}

enum DaemonTransitionRules {
    static func transition(from old: DaemonConnectionState, to new: DaemonConnectionState) -> DaemonTransition {
        guard old != new else { return .none }
        if old == .online && new == .offline { return .wentOffline }
        if old == .offline && new == .online { return .cameOnline }
        return .none
    }
}