import XCTest
import AppKit
import Carbon.HIToolbox
@testable import HumanAgentMac

final class ShellStatusRulesTests: XCTestCase {
    func testIndicatorReflectsConnectionAndAbnormalFlag() {
        XCTAssertEqual(ShellStatusRules.indicator(for: ShellStatus(connection: .unknown)), .unknown)
        XCTAssertEqual(ShellStatusRules.indicator(for: ShellStatus(connection: .online)), .healthy)
        XCTAssertEqual(
            ShellStatusRules.indicator(for: ShellStatus(connection: .online, abnormal: true)),
            .problem
        )
        XCTAssertEqual(ShellStatusRules.indicator(for: ShellStatus(connection: .offline)), .problem)
    }

    func testMenuBarTitleAndApprovalSummary() {
        XCTAssertEqual(ShellStatusRules.menuBarTitle(pendingCount: 0), "")
        XCTAssertEqual(ShellStatusRules.menuBarTitle(pendingCount: 3), "3")
        XCTAssertEqual(ShellStatusRules.menuBarTitle(pendingCount: -2), "")
        XCTAssertEqual(ShellStatusRules.approvalSummary(pendingCount: 0), "暂无待审批")
        XCTAssertEqual(ShellStatusRules.approvalSummary(pendingCount: 4), "待审批：4 项")
    }

    func testConnectionLabels() {
        XCTAssertEqual(ShellStatusRules.connectionLabel(.unknown), "连接中…")
        XCTAssertEqual(ShellStatusRules.connectionLabel(.online), "在线")
        XCTAssertEqual(ShellStatusRules.connectionLabel(.offline), "离线")
    }
}

final class ApprovalInboxSnapshotTests: XCTestCase {
    func testParseSumsProjectsItemsAndTickets() {
        let json = Data(#"{"projects":[{"id":"p1"}],"tickets":[{"id":"t1"}],"totalItems":2,"totalTickets":3}"#.utf8)
        let snapshot = ApprovalInboxSnapshot.parse(json)
        XCTAssertEqual(snapshot, ApprovalInboxSnapshot(totalItems: 2, totalTickets: 3))
        XCTAssertEqual(snapshot?.pendingCount, 5)
    }

    func testParseEmptyInbox() {
        let snapshot = ApprovalInboxSnapshot.parse(Data(#"{"projects":[],"tickets":[],"totalItems":0,"totalTickets":0}"#.utf8))
        XCTAssertEqual(snapshot?.pendingCount, 0)
    }

    func testParseRejectsMalformedPayload() {
        XCTAssertNil(ApprovalInboxSnapshot.parse(Data("not-json".utf8)))
        XCTAssertNil(ApprovalInboxSnapshot.parse(Data("[1,2,3]".utf8)))
    }
}

final class DaemonTransitionRulesTests: XCTestCase {
    func testOnlyOnlineOfflineEdgesTriggerNotifications() {
        XCTAssertEqual(DaemonTransitionRules.transition(from: .unknown, to: .offline), .none)
        XCTAssertEqual(DaemonTransitionRules.transition(from: .unknown, to: .online), .none)
        XCTAssertEqual(DaemonTransitionRules.transition(from: .online, to: .offline), .wentOffline)
        XCTAssertEqual(DaemonTransitionRules.transition(from: .offline, to: .online), .cameOnline)
        XCTAssertEqual(DaemonTransitionRules.transition(from: .online, to: .online), .none)
        XCTAssertEqual(DaemonTransitionRules.transition(from: .offline, to: .offline), .none)
    }
}

final class HotKeyConfigTests: XCTestCase {
    func testDefaultIsOptionCommandH() {
        XCTAssertEqual(HotKeyConfig.default.keyCode, UInt32(kVK_ANSI_H))
        XCTAssertEqual(HotKeyConfig.default.carbonModifiers, UInt32(cmdKey | optionKey))
        XCTAssertTrue(HotKeyConfig.default.isEnabled)
        XCTAssertEqual(HotKeyConfig.default.displayString, "⌥⌘H")
    }

    func testRecordingRequiresCommandOptionOrControl() {
        XCTAssertNil(HotKeyConfig.from(keyCode: UInt32(kVK_ANSI_H), cocoaModifiers: []))
        XCTAssertNil(HotKeyConfig.from(keyCode: UInt32(kVK_ANSI_H), cocoaModifiers: [.shift]))
        let config = HotKeyConfig.from(keyCode: UInt32(kVK_Space), cocoaModifiers: [.control, .option, .command])
        XCTAssertEqual(config?.carbonModifiers, UInt32(controlKey | optionKey | cmdKey))
        XCTAssertEqual(config?.displayString, "⌃⌥⌘Space")
    }

    func testDisplayStringModifierOrderAndKeyLabels() {
        XCTAssertEqual(HotKeyConfig.displayString(keyCode: UInt32(kVK_ANSI_H), carbonModifiers: UInt32(cmdKey | optionKey)), "⌥⌘H")
        XCTAssertEqual(HotKeyConfig.displayString(keyCode: UInt32(kVK_ANSI_K), carbonModifiers: UInt32(controlKey | shiftKey)), "⌃⇧K")
        XCTAssertEqual(HotKeyConfig.keyLabel(forKeyCode: UInt32(kVK_ANSI_1)), "1")
        XCTAssertEqual(HotKeyConfig.keyLabel(forKeyCode: 250), "Key250")
    }

    func testLoadAndSaveRoundTripThroughUserDefaults() throws {
        let suiteName = "ai.humanagent.mac.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        XCTAssertEqual(HotKeyConfig.load(from: defaults), .default)
        let custom = HotKeyConfig(keyCode: UInt32(kVK_ANSI_K), carbonModifiers: UInt32(controlKey | cmdKey), isEnabled: false)
        custom.save(to: defaults)
        XCTAssertEqual(HotKeyConfig.load(from: defaults), custom)
    }
}

final class NotificationRouteTests: XCTestCase {
    func testApprovalNotificationClickRoutesToInbox() {
        let userInfo: [AnyHashable: Any] = [NotificationCenterBridge.routeUserInfoKey: ["panel": "inbox"]]
        XCTAssertEqual(NotificationCenterBridge.route(fromUserInfo: userInfo), ["panel": "inbox"])
    }

    func testMissingOrMalformedRouteIsNil() {
        XCTAssertNil(NotificationCenterBridge.route(fromUserInfo: [:]))
        XCTAssertNil(NotificationCenterBridge.route(fromUserInfo: [NotificationCenterBridge.routeUserInfoKey: "inbox"]))
    }
}

final class StatusDotImageTests: XCTestCase {
    func testDotImageDiffersAcrossIndicators() {
        let healthy = StatusItemController.dotImage(indicator: .healthy)
        let problem = StatusItemController.dotImage(indicator: .problem)
        let unknown = StatusItemController.dotImage(indicator: .unknown)
        XCTAssertFalse(healthy.isTemplate)
        let healthyData = healthy.tiffRepresentation ?? Data()
        let problemData = problem.tiffRepresentation ?? Data()
        let unknownData = unknown.tiffRepresentation ?? Data()
        XCTAssertFalse(healthyData.isEmpty)
        XCTAssertNotEqual(healthyData, problemData)
        XCTAssertNotEqual(healthyData, unknownData)
    }
}