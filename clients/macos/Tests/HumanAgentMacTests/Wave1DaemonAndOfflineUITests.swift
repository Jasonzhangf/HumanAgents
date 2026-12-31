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
        let home = URL(fileURLWithPath: "/Users/a")
        XCTAssertEqual(
            DaemonRules.launchAgentPlistURL(homeURL: home).path,
            "/Users/a/Library/LaunchAgents/ai.humanagent.daemon.plist"
        )
    }

    func testPreferredDaemonBinaryPrefersExecutableCurrentReleaseSymlink() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("ha-daemon-bin-test-\(UUID().uuidString)")
        defer { try? fm.removeItem(at: root) }

        let dataRoot = root.appendingPathComponent(".humanagent")
        let bundleURL = root.appendingPathComponent("HumanAgent.app")
        let releaseDir = dataRoot.appendingPathComponent("releases/rel-v2")
        let currentDir = dataRoot.appendingPathComponent("releases/current")
        let helperURL = DaemonRules.bundledHelperURL(bundleURL: bundleURL)

        try fm.createDirectory(at: releaseDir, withIntermediateDirectories: true)
        try fm.createDirectory(at: helperURL.deletingLastPathComponent(), withIntermediateDirectories: true)

        let releaseBin = releaseDir.appendingPathComponent("humanagent-rs")
        try Data("#!/bin/sh\n".utf8).write(to: releaseBin)
        try fm.setAttributes([.posixPermissions: 0o644], ofItemAtPath: releaseBin.path)
        // Production layout: releases/current symlinks directly to the humanagent-rs binary file.
        try fm.createSymbolicLink(at: currentDir, withDestinationURL: releaseBin)

        // Non-executable current release falls back to bundled helper.
        XCTAssertEqual(
            DaemonRules.preferredDaemonBinaryURL(dataRoot: dataRoot, bundleURL: bundleURL, fileManager: fm).path,
            helperURL.path
        )

        // Executable current release symlink target is preferred over bundled helper.
        try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: releaseBin.path)
        XCTAssertEqual(
            DaemonRules.preferredDaemonBinaryURL(dataRoot: dataRoot, bundleURL: bundleURL, fileManager: fm).path,
            releaseBin.resolvingSymlinksInPath().path
        )

        // Missing current release falls back to bundled helper.
        try fm.removeItem(at: currentDir)
        XCTAssertEqual(
            DaemonRules.preferredDaemonBinaryURL(dataRoot: dataRoot, bundleURL: bundleURL, fileManager: fm).path,
            helperURL.path
        )

        // Directory symlink fallback (releases/current -> rel-v2/) also resolves nested binary.
        try fm.createSymbolicLink(at: currentDir, withDestinationURL: releaseDir)
        XCTAssertEqual(
            DaemonRules.preferredDaemonBinaryURL(dataRoot: dataRoot, bundleURL: bundleURL, fileManager: fm).path,
            releaseBin.resolvingSymlinksInPath().path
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