import XCTest
@testable import HumanAgentMac

final class DaemonRulesTests: XCTestCase {
    func testLocalLoopbackEndpointDetection() {
        XCTAssertTrue(DaemonRules.isLocalLoopbackEndpoint("http://127.0.0.1:10086"))
        XCTAssertTrue(DaemonRules.isLocalLoopbackEndpoint("http://localhost:10086"))
        XCTAssertTrue(DaemonRules.isLocalLoopbackEndpoint("http://127.0.0.1:10086/"))
        XCTAssertFalse(DaemonRules.isLocalLoopbackEndpoint("http://127.0.0.1:10087"))
        XCTAssertFalse(DaemonRules.isLocalLoopbackEndpoint("http://100.64.1.5:10086"))
        XCTAssertFalse(DaemonRules.isLocalLoopbackEndpoint("https://agent.example.com"))
        XCTAssertFalse(DaemonRules.isLocalLoopbackEndpoint(""))
    }

    func testServeArgumentsMatchDaemonCli() {
        XCTAssertEqual(
            DaemonRules.serveArguments(dataRoot: "/Users/a/.humanagent", uiRoot: "/Users/a/.humanagent/ui"),
            ["serve", "--port", "10086", "--data-root", "/Users/a/.humanagent", "--ui-root", "/Users/a/.humanagent/ui"]
        )
    }

    func testBundledPathsAreRelativeToAppBundle() {
        let bundle = URL(fileURLWithPath: "/Applications/HumanAgent.app")
        XCTAssertEqual(
            DaemonRules.bundledHelperURL(bundleURL: bundle).path,
            "/Applications/HumanAgent.app/Contents/Helpers/humanagent-rs"
        )
        XCTAssertEqual(
            DaemonRules.bundledUIResourceURL(bundleURL: bundle).path,
            "/Applications/HumanAgent.app/Contents/Resources/ui"
        )
    }
}

final class OfflineUISchemeHandlerTests: XCTestCase {
    func testContentTypes() {
        XCTAssertEqual(OfflineUISchemeHandler.contentType(forPathExtension: "wasm"), "application/wasm")
        XCTAssertEqual(OfflineUISchemeHandler.contentType(forPathExtension: "HTML"), "text/html; charset=utf-8")
        XCTAssertEqual(OfflineUISchemeHandler.contentType(forPathExtension: "css"), "text/css; charset=utf-8")
        XCTAssertEqual(OfflineUISchemeHandler.contentType(forPathExtension: "json"), "application/json; charset=utf-8")
        XCTAssertEqual(OfflineUISchemeHandler.contentType(forPathExtension: "bin"), "application/octet-stream")
    }

    func testEntryURLUsesPrivateSchemeAndBundlePath() {
        XCTAssertEqual(OfflineUISchemeHandler.entryURL.absoluteString, "ha-app://offline/v2/index.html")
    }

    func testResolvedFileURLRejectsTraversalAndMissingFiles() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("ha-offline-ui-test-\(UUID().uuidString)")
        let v2 = root.appendingPathComponent("v2")
        try FileManager.default.createDirectory(at: v2, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let index = v2.appendingPathComponent("index.html")
        try Data("<html></html>".utf8).write(to: index)

        XCTAssertEqual(
            OfflineUISchemeHandler.resolvedFileURL(resourceRoot: root, requestPath: "/v2/index.html")?.path,
            index.standardizedFileURL.path
        )
        XCTAssertNil(OfflineUISchemeHandler.resolvedFileURL(resourceRoot: root, requestPath: "/v2/../etc/passwd"))
        XCTAssertNil(OfflineUISchemeHandler.resolvedFileURL(resourceRoot: root, requestPath: "/../../etc/passwd"))
        XCTAssertNil(OfflineUISchemeHandler.resolvedFileURL(resourceRoot: root, requestPath: "/v2"))
        XCTAssertNil(OfflineUISchemeHandler.resolvedFileURL(resourceRoot: root, requestPath: "/v2/missing.js"))
        XCTAssertNil(OfflineUISchemeHandler.resolvedFileURL(resourceRoot: root, requestPath: "/"))
    }

    func testBootstrapScriptSerializesProtocolV1Keys() throws {
        let script = NativeBridge.bootstrapScript(activeEndpoint: "http://127.0.0.1:10086")
        let json = script.source
            .replacingOccurrences(of: "window.__HA_CLIENT_BOOTSTRAP__ = ", with: "")
            .trimmingCharacters(in: CharacterSet(charactersIn: ";"))
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        XCTAssertEqual(object["protocolVersion"] as? Int, 1)
        XCTAssertEqual(object["platform"] as? String, "macos")
        XCTAssertEqual(object["activeEndpoint"] as? String, "http://127.0.0.1:10086")
        let caps = try XCTUnwrap(object["capabilities"] as? [String: Any])
        XCTAssertEqual(caps["canHostLocalDaemon"] as? Bool, true)
    }
}