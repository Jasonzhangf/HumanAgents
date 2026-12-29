import XCTest
@testable import HumanAgentMac

final class MacUpdateManifestTests: XCTestCase {
    private let validJSON = """
    {
      "version": "0.1.44",
      "build": "5531",
      "zipUrl": "/updates/HumanAgent-macOS-0.1.44.zip",
      "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "notes": "Bug fixes",
      "minSystemVersion": "13.0"
    }
    """

    func testParsesValidManifest() {
        let manifest = MacUpdateManifest.parse(Data(validJSON.utf8))
        XCTAssertEqual(manifest?.version, "0.1.44")
        XCTAssertEqual(manifest?.build, "5531")
        XCTAssertEqual(manifest?.zipUrl, "/updates/HumanAgent-macOS-0.1.44.zip")
        XCTAssertEqual(manifest?.notes, "Bug fixes")
        XCTAssertEqual(manifest?.minSystemVersion, "13.0")
    }

    func testParsesNumericBuildAndDefaultsMinSystem() {
        let json = """
        {"version":"0.2.0","build":5532,"zipUrl":"/updates/a.zip","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
        """
        let manifest = MacUpdateManifest.parse(Data(json.utf8))
        XCTAssertEqual(manifest?.build, "5532")
        XCTAssertEqual(manifest?.minSystemVersion, "13.0")
        XCTAssertEqual(manifest?.notes, "")
    }

    func testRejectsInvalidManifest() {
        XCTAssertNil(MacUpdateManifest.parse(Data("not json".utf8)))
        XCTAssertNil(MacUpdateManifest.parse(Data(#"{"version":"0.1.44","zipUrl":"/updates/a.zip","sha256":"short"}"#.utf8)))
        XCTAssertNil(MacUpdateManifest.parse(Data(#"{"version":"","zipUrl":"/updates/a.zip","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#.utf8)))
        XCTAssertNil(MacUpdateManifest.parse(Data(#"{"version":"0.1.44","zipUrl":"","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#.utf8)))
    }

    func testResolvesZipURLFromEndpointOrAbsolute() {
        XCTAssertEqual(
            MacUpdateManifest.resolveZipURL("/updates/HumanAgent-macOS-0.1.44.zip", endpoint: "http://127.0.0.1:10086")?.absoluteString,
            "http://127.0.0.1:10086/updates/HumanAgent-macOS-0.1.44.zip"
        )
        XCTAssertEqual(
            MacUpdateManifest.resolveZipURL("https://example.com/a.zip", endpoint: "http://127.0.0.1:10086")?.absoluteString,
            "https://example.com/a.zip"
        )
        XCTAssertEqual(
            MacUpdateManifest.resolveZipURL("a.zip", endpoint: "http://127.0.0.1:10086/")?.absoluteString,
            "http://127.0.0.1:10086/a.zip"
        )
    }
}

final class SemanticVersionRulesTests: XCTestCase {
    func testCompareVersions() {
        XCTAssertEqual(SemanticVersionRules.compare("0.1.44", "0.1.43"), 1)
        XCTAssertEqual(SemanticVersionRules.compare("0.1.43", "0.1.44"), -1)
        XCTAssertEqual(SemanticVersionRules.compare("0.1.44", "0.1.44"), 0)
        XCTAssertEqual(SemanticVersionRules.compare("0.2", "0.1.99"), 1)
        XCTAssertEqual(SemanticVersionRules.compare("1", "1.0.0"), 0)
    }

    func testUpdateAvailableUsesVersionThenBuild() {
        let same = MacUpdateManifest(version: "0.1.43", build: "5530", zipUrl: "/updates/a.zip", sha256: String(repeating: "a", count: 64), notes: "", minSystemVersion: "13.0")
        XCTAssertFalse(SemanticVersionRules.isUpdateAvailable(currentVersion: "0.1.43", currentBuild: "5530", candidate: same))
        let newerBuild = MacUpdateManifest(version: "0.1.43", build: "5531", zipUrl: "/updates/a.zip", sha256: String(repeating: "a", count: 64), notes: "", minSystemVersion: "13.0")
        XCTAssertTrue(SemanticVersionRules.isUpdateAvailable(currentVersion: "0.1.43", currentBuild: "5530", candidate: newerBuild))
        let older = MacUpdateManifest(version: "0.1.42", build: "9999", zipUrl: "/updates/a.zip", sha256: String(repeating: "a", count: 64), notes: "", minSystemVersion: "13.0")
        XCTAssertFalse(SemanticVersionRules.isUpdateAvailable(currentVersion: "0.1.43", currentBuild: "5530", candidate: older))
    }

    func testSystemCompatibility() {
        XCTAssertTrue(SemanticVersionRules.isSystemCompatible(current: (14, 0, 0), minimum: "13.0"))
        XCTAssertTrue(SemanticVersionRules.isSystemCompatible(current: (13, 0, 0), minimum: "13.0"))
        XCTAssertFalse(SemanticVersionRules.isSystemCompatible(current: (12, 7, 0), minimum: "13.0"))
        XCTAssertTrue(SemanticVersionRules.isSystemCompatible(current: (13, 1, 0), minimum: "not-a-version"))
    }
}

final class SHA256AndCodeSignRulesTests: XCTestCase {
    func testSHA256KnownVector() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("ha-sha-\(UUID().uuidString).txt")
        try Data("abc".utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        XCTAssertEqual(
            try SHA256Verifier.sha256Hex(ofFileAt: url),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
    }

    func testParsesCodesignOutput() {
        let output = """
        Executable=/Applications/HumanAgent.app/Contents/MacOS/HumanAgentMac
        Identifier=ai.humanagent.mac
        Format=app bundle with Mach-O thin (arm64)
        Signature size=4821
        Authority=Apple Development: 2094423@qq.com (KP5U6FRSFY)
        Authority=Apple Worldwide Developer Relations Certification Authority
        TeamIdentifier=7UH9F8D28A
        """
        let info = CodeSignatureRules.parse(output)
        XCTAssertEqual(info.identifier, "ai.humanagent.mac")
        XCTAssertEqual(info.teamId, "7UH9F8D28A")
        XCTAssertEqual(info.authorities.count, 2)
        XCTAssertFalse(info.isAdHoc)
        XCTAssertNil(CodeSignatureRules.validate(info: info, expectedIdentifier: "ai.humanagent.mac", expectedTeamId: "7UH9F8D28A"))
    }

    func testRejectsAdHocWrongIdentifierAndWrongTeam() {
        let adHoc = CodeSignInfo(identifier: "ai.humanagent.mac", teamId: nil, authorities: [], isAdHoc: true)
        XCTAssertEqual(
            CodeSignatureRules.validate(info: adHoc, expectedIdentifier: "ai.humanagent.mac", expectedTeamId: "7UH9F8D28A"),
            .signatureInvalid("ad-hoc signature is forbidden")
        )
        let wrongId = CodeSignInfo(identifier: "com.evil.app", teamId: "7UH9F8D28A", authorities: ["Apple Development: x"], isAdHoc: false)
        XCTAssertEqual(
            CodeSignatureRules.validate(info: wrongId, expectedIdentifier: "ai.humanagent.mac", expectedTeamId: "7UH9F8D28A"),
            .identifierMismatch(expected: "ai.humanagent.mac", actual: "com.evil.app")
        )
        let wrongTeam = CodeSignInfo(identifier: "ai.humanagent.mac", teamId: "OTHER", authorities: ["Apple Development: x"], isAdHoc: false)
        XCTAssertEqual(
            CodeSignatureRules.validate(info: wrongTeam, expectedIdentifier: "ai.humanagent.mac", expectedTeamId: "7UH9F8D28A"),
            .teamMismatch(expected: "7UH9F8D28A", actual: "OTHER")
        )
        let unsigned = CodeSignInfo(identifier: "ai.humanagent.mac", teamId: nil, authorities: [], isAdHoc: false)
        XCTAssertNotNil(CodeSignatureRules.validate(info: unsigned, expectedIdentifier: "ai.humanagent.mac", expectedTeamId: "7UH9F8D28A"))
    }
}

final class MacUpdatePlannerAndWatchdogTests: XCTestCase {
    func testShouldOfferUpdateRejectsOldSystem() {
        let manifest = MacUpdateManifest(version: "0.1.44", build: "5531", zipUrl: "/updates/a.zip", sha256: String(repeating: "a", count: 64), notes: "", minSystemVersion: "14.0")
        XCTAssertEqual(
            MacUpdatePlanner.shouldOfferUpdate(manifest: manifest, currentVersion: "0.1.43", currentBuild: "5530", currentSystemVersion: (13, 0, 0)),
            .unsupportedSystem("14.0")
        )
        XCTAssertNil(MacUpdatePlanner.shouldOfferUpdate(manifest: manifest, currentVersion: "0.1.43", currentBuild: "5530", currentSystemVersion: (14, 1, 0)))
        XCTAssertTrue(MacUpdatePlanner.updateAvailable(manifest: manifest, currentVersion: "0.1.43", currentBuild: "5530"))
    }

    func testWatchdogScriptRollsBackUnlessConfirmed() {
        let script = MacUpdateManager.watchdogScript(
            stateFile: "/tmp/ha'state/update-state.json",
            lkgPath: "/tmp/lkg/HumanAgent.app",
            targetPath: "/tmp/target/HumanAgent.app",
            timeoutSeconds: 20
        )
        XCTAssertTrue(script.contains("sleep 20"))
        XCTAssertTrue(script.contains("'\"'\"'"), "paths with single quotes must be shell escaped")
        XCTAssertTrue(script.contains("grep -Eq"))
        XCTAssertTrue(script.contains("ditto"))
        XCTAssertTrue(script.contains("/usr/bin/open"))
        XCTAssertTrue(script.contains("exit 0"))
    }

    func testInstallSwapsBundleAndConfirmPreventsRollback() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("ha-ota-install-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let updatesDir = root.appendingPathComponent("updates")
        let target = root.appendingPathComponent("Applications/HumanAgent.app")
        let staged = root.appendingPathComponent("staged/HumanAgent.app")
        try makeFakeApp(at: target, marker: "old")
        try makeFakeApp(at: staged, marker: "new")
        try FileManager.default.createDirectory(at: updatesDir, withIntermediateDirectories: true)

        let manager = MacUpdateManager(
            updatesDir: updatesDir,
            installURL: target,
            installedVersion: "0.1.43",
            installedBuild: "5530",
            endpointProvider: { "http://127.0.0.1:1" }
        )
        let manifest = MacUpdateManifest(version: "0.1.44", build: "5531", zipUrl: "/updates/a.zip", sha256: String(repeating: "a", count: 64), notes: "", minSystemVersion: "13.0")

        let done = expectation(description: "install complete")
        manager.installStagedUpdate(stagedAppURL: staged, manifest: manifest, confirmationTimeoutSeconds: 5) { result in
            if case .failure(let error) = result { XCTFail("install failed: \(error)") }
            done.fulfill()
        }
        wait(for: [done], timeout: 10)

        XCTAssertEqual(try marker(of: target), "new")
        XCTAssertEqual(try marker(of: manager.lkgAppURL), "old")
        XCTAssertTrue(try String(contentsOf: manager.stateFileURL, encoding: .utf8).contains("\"confirmed\" : false"))

        let confirmedManager = MacUpdateManager(
            updatesDir: updatesDir,
            installURL: target,
            installedVersion: "0.1.44",
            installedBuild: "5531",
            endpointProvider: { "http://127.0.0.1:1" }
        )
        XCTAssertTrue(confirmedManager.confirmPendingUpdateIfCurrentBundle())
        XCTAssertTrue(try String(contentsOf: manager.stateFileURL, encoding: .utf8).contains("\"confirmed\" : true"))
        XCTAssertFalse(confirmedManager.confirmPendingUpdateIfCurrentBundle(), "confirm must be idempotent")

        // Keep the background watchdog from touching anything outside the sandbox root:
        // by the time it wakes up the state is confirmed, so it exits quietly.
    }

    private func makeFakeApp(at url: URL, marker: String) throws {
        let contents = url.appendingPathComponent("Contents")
        let macos = contents.appendingPathComponent("MacOS")
        try FileManager.default.createDirectory(at: macos, withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: macos.appendingPathComponent("HumanAgentMac"))
        let plist = """
        <?xml version="1.0" encoding="UTF-8"?>
        <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
        <plist version="1.0"><dict>
        <key>CFBundleExecutable</key><string>HumanAgentMac</string>
        <key>CFBundleIdentifier</key><string>ai.humanagent.test</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>LSUIElement</key><true/>
        </dict></plist>
        """
        try Data(plist.utf8).write(to: contents.appendingPathComponent("Info.plist"))
        try Data(marker.utf8).write(to: contents.appendingPathComponent("marker.txt"))
    }

    private func marker(of app: URL) throws -> String {
        try String(contentsOf: app.appendingPathComponent("Contents/marker.txt"), encoding: .utf8)
    }
}