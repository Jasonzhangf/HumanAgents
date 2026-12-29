import Foundation

/// Wave 3 App OTA: manifest check, download + sha256 + codesign verification, staging,
/// LKG backup, swap-before-quit installation and watchdog rollback.
final class MacUpdateManager {
    struct InstalledInfo: Equatable {
        let version: String
        let build: String
    }

    struct PendingState: Equatable {
        let candidateVersion: String
        let candidateBuild: String
        let previousVersion: String
        let confirmed: Bool
    }

    private let fileManager = FileManager.default
    private let updatesDir: URL
    let installURL: URL
    private let installedVersion: String
    private let installedBuild: String
    private let endpointProvider: () -> String
    private let session: URLSession
    private let workQueue = DispatchQueue(label: "ai.humanagent.mac.update", qos: .userInitiated)

    init(
        updatesDir: URL = MacUpdateManager.defaultUpdatesDir(),
        installURL: URL = URL(fileURLWithPath: "/Applications/HumanAgent.app"),
        installedVersion: String = MacUpdateManager.bundleVersion(),
        installedBuild: String = MacUpdateManager.bundleBuild(),
        endpointProvider: @escaping () -> String,
        session: URLSession = .shared
    ) {
        self.updatesDir = updatesDir
        self.installURL = installURL
        self.installedVersion = installedVersion
        self.installedBuild = installedBuild
        self.endpointProvider = endpointProvider
        self.session = session
    }

    static func defaultUpdatesDir() -> URL {
        if let override = ProcessInfo.processInfo.environment["HA_UPDATES_DIR"], !override.isEmpty {
            return URL(fileURLWithPath: override)
        }
        return FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".humanagent/updates")
    }

    static func bundleVersion() -> String {
        (Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String) ?? "0.0.0"
    }

    static func bundleBuild() -> String {
        if let s = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String { return s }
        if let n = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? NSNumber { return n.stringValue }
        return "0"
    }

    var stagingDir: URL { updatesDir.appendingPathComponent("staging", isDirectory: true) }
    var lkgAppURL: URL { updatesDir.appendingPathComponent("lkg/HumanAgent.app", isDirectory: true) }
    var stateFileURL: URL { updatesDir.appendingPathComponent("update-state.json") }
    var localManifestURL: URL { updatesDir.appendingPathComponent("latest-macos.json") }

    // MARK: - Check

    /// Fetches the manifest (node `/updates/latest-macos.json` first, then the local
    /// `~/.humanagent/updates/latest-macos.json` fallback) and decides whether an update applies.
    /// `nil` manifest result means already up to date.
    func checkForUpdate(completion: @escaping (Result<MacUpdateManifest?, UpdateError>) -> Void) {
        fetchManifest { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error):
                completion(.failure(error))
            case .success(let manifest):
                let system = ProcessInfo.processInfo.operatingSystemVersion
                if let reason = MacUpdatePlanner.shouldOfferUpdate(
                    manifest: manifest,
                    currentVersion: self.installedVersion,
                    currentBuild: self.installedBuild,
                    currentSystemVersion: (system.majorVersion, system.minorVersion, system.patchVersion)
                ) {
                    completion(.failure(reason))
                    return
                }
                let available = MacUpdatePlanner.updateAvailable(
                    manifest: manifest,
                    currentVersion: self.installedVersion,
                    currentBuild: self.installedBuild
                )
                completion(.success(available ? manifest : nil))
            }
        }
    }

    func fetchManifest(completion: @escaping (Result<MacUpdateManifest, UpdateError>) -> Void) {
        let endpoint = endpointProvider().trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard let url = URL(string: endpoint + "/updates/latest-macos.json"),
              let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" else {
            loadLocalManifest(completion: completion)
            return
        }
        var request = URLRequest(url: url)
        request.timeoutInterval = 8
        request.cachePolicy = .reloadIgnoringLocalCacheData
        session.dataTask(with: request) { [weak self] data, response, _ in
            guard let self else { return }
            if let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
               let data, let manifest = MacUpdateManifest.parse(data) {
                completion(.success(manifest))
                return
            }
            self.loadLocalManifest(completion: completion)
        }.resume()
    }

    private func loadLocalManifest(completion: @escaping (Result<MacUpdateManifest, UpdateError>) -> Void) {
        guard let data = try? Data(contentsOf: localManifestURL) else {
            completion(.failure(.manifestUnavailable))
            return
        }
        guard let manifest = MacUpdateManifest.parse(data) else {
            completion(.failure(.invalidManifest))
            return
        }
        completion(.success(manifest))
    }

    // MARK: - Download + verify + unzip

    func downloadAndStage(_ manifest: MacUpdateManifest, completion: @escaping (Result<URL, UpdateError>) -> Void) {
        workQueue.async { [weak self] in
            guard let self else { return }
            let result = self.stageOnDisk(manifest)
            DispatchQueue.main.async { completion(result) }
        }
    }

    private func stageOnDisk(_ manifest: MacUpdateManifest) -> Result<URL, UpdateError> {
        do {
            try fileManager.createDirectory(at: stagingDir, withIntermediateDirectories: true)
            let downloadDir = stagingDir.appendingPathComponent("download-\(UUID().uuidString)", isDirectory: true)
            try fileManager.createDirectory(at: downloadDir, withIntermediateDirectories: true)

            let zipName = URL(string: manifest.zipUrl)?.lastPathComponent ?? "HumanAgent-\(manifest.version).zip"
            let targetZip = downloadDir.appendingPathComponent(zipName.isEmpty ? "HumanAgent.zip" : zipName)

            var downloadError: UpdateError?
            if let remote = MacUpdateManifest.resolveZipURL(manifest.zipUrl, endpoint: endpointProvider()),
               let scheme = remote.scheme?.lowercased(), scheme == "http" || scheme == "https" {
                let sem = DispatchSemaphore(value: 0)
                var failure: UpdateError?
                var request = URLRequest(url: remote)
                request.timeoutInterval = 180
                request.cachePolicy = .reloadIgnoringLocalCacheData
                session.downloadTask(with: request) { tempURL, response, error in
                    defer { sem.signal() }
                    guard let tempURL else {
                        failure = .downloadFailed(error?.localizedDescription ?? "unknown error")
                        return
                    }
                    if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                        try? FileManager.default.removeItem(at: tempURL)
                        failure = .downloadFailed("HTTP \(http.statusCode)")
                        return
                    }
                    do {
                        try FileManager.default.moveItem(at: tempURL, to: targetZip)
                    } catch {
                        failure = .downloadFailed(error.localizedDescription)
                    }
                }.resume()
                sem.wait()
                downloadError = failure
            } else {
                downloadError = .downloadFailed("unsupported zip url")
            }

            if downloadError != nil || !fileManager.fileExists(atPath: targetZip.path) {
                // Fallback: local update directory produced by `install-mac.sh`.
                let localZip = updatesDir.appendingPathComponent(zipName)
                if fileManager.fileExists(atPath: localZip.path) {
                    try? fileManager.removeItem(at: targetZip)
                    try fileManager.copyItem(at: localZip, to: targetZip)
                } else {
                    return .failure(downloadError ?? .downloadFailed("update zip unavailable"))
                }
            }

            let actual: String
            do {
                actual = try SHA256Verifier.sha256Hex(ofFileAt: targetZip)
            } catch {
                return .failure(.ioFailed(error.localizedDescription))
            }
            guard actual.lowercased() == manifest.sha256.lowercased() else {
                return .failure(.checksumMismatch(expected: manifest.sha256, actual: actual))
            }

            let unpackDir = stagingDir.appendingPathComponent("unpacked-\(UUID().uuidString)", isDirectory: true)
            do {
                try fileManager.createDirectory(at: unpackDir, withIntermediateDirectories: true)
                try runProcess("/usr/bin/ditto", ["-x", "-k", targetZip.path, unpackDir.path])
            } catch {
                return .failure(.unzipFailed(error.localizedDescription))
            }

            let stagedApp = unpackDir.appendingPathComponent("HumanAgent.app", isDirectory: true)
            guard fileManager.fileExists(atPath: stagedApp.path) else {
                return .failure(.appBundleMissing)
            }

            if let verifyError = verifyStagedApp(stagedApp, expectedVersion: manifest.version) {
                return .failure(verifyError)
            }
            return .success(stagedApp)
        } catch {
            return .failure(.ioFailed(error.localizedDescription))
        }
    }

    /// Verifies the staged bundle: strict codesign validity, non-adhoc Apple authority,
    /// bundle identifier + Team identifier match, version matches manifest.
    func verifyStagedApp(_ appURL: URL, expectedVersion: String) -> UpdateError? {
        let verify = ProcessResult.run("/usr/bin/codesign", ["--verify", "--deep", "--strict", appURL.path])
        guard verify.exitCode == 0 else {
            return .signatureInvalid(String(data: verify.stderr, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "codesign --verify failed")
        }
        guard let ownTeam = Self.teamIdentifier(ofBundleAt: appURL) ?? Self.teamIdentifier(ofBundleAt: Bundle.main.bundleURL) else {
            return .signatureInvalid("unable to determine signing team")
        }
        let info = Self.signatureInfo(ofBundleAt: appURL)
        if let err = CodeSignatureRules.validate(info: info, expectedIdentifier: MacUpdatePlanner.bundleIdentifier, expectedTeamId: ownTeam) {
            return err
        }
        let stagedVersion = Self.plistString(appURL.appendingPathComponent("Contents/Info.plist"), key: "CFBundleShortVersionString") ?? ""
        guard stagedVersion == expectedVersion else {
            return .versionMismatch(expected: expectedVersion, actual: stagedVersion.isEmpty ? "<missing>" : stagedVersion)
        }
        return nil
    }

    static func signatureInfo(ofBundleAt appURL: URL) -> CodeSignInfo {
        let result = ProcessResult.run("/usr/bin/codesign", ["-dv", "--verbose=4", appURL.path])
        let text = String(data: result.stderr, encoding: .utf8) ?? ""
        return CodeSignatureRules.parse(text)
    }

    static func teamIdentifier(ofBundleAt appURL: URL) -> String? {
        let info = signatureInfo(ofBundleAt: appURL)
        guard let team = info.teamId, !team.isEmpty, team != "not set" else { return nil }
        return team
    }

    static func plistString(_ url: URL, key: String) -> String? {
        guard let data = try? Data(contentsOf: url),
              let plist = try? PropertyListSerialization.propertyList(from: data, options: [], format: nil) as? [String: Any] else {
            return nil
        }
        if let s = plist[key] as? String { return s }
        if let n = plist[key] as? NSNumber { return n.stringValue }
        return nil
    }

    // MARK: - Install (LKG backup + swap + watchdog)

    /// Installs the staged bundle: LKG backup, same-volume rename swap, state file written
    /// with `confirmed=false`, detached watchdog armed to roll back unless the relaunched app
    /// confirms health. Caller stops any owned daemon first and relaunches afterwards.
    func installStagedUpdate(
        stagedAppURL: URL,
        manifest: MacUpdateManifest,
        confirmationTimeoutSeconds: Int = 20,
        completion: @escaping (Result<Void, UpdateError>) -> Void
    ) {
        workQueue.async { [weak self] in
            guard let self else { return }
            let result = self.installOnDisk(stagedAppURL: stagedAppURL, manifest: manifest, timeout: confirmationTimeoutSeconds)
            DispatchQueue.main.async { completion(result) }
        }
    }

    private func installOnDisk(stagedAppURL: URL, manifest: MacUpdateManifest, timeout: Int) -> Result<Void, UpdateError> {
        do {
            try fileManager.createDirectory(at: stagingDir, withIntermediateDirectories: true)
            let lkgDir = lkgAppURL.deletingLastPathComponent()
            try fileManager.createDirectory(at: lkgDir, withIntermediateDirectories: true)

            // 1. Backup current app as LKG (ditto preserves signature, symlinks, xattrs).
            if fileManager.fileExists(atPath: installURL.path) {
                try? fileManager.removeItem(at: lkgAppURL)
                do {
                    try runProcess("/usr/bin/ditto", [installURL.path, lkgAppURL.path])
                } catch {
                    return .failure(.backupFailed(error.localizedDescription))
                }
            } else {
                return .failure(.replaceFailed("installed app not found at \(installURL.path)"))
            }

            // 2. Copy staged app onto the destination volume, then rename-swap.
            let parent = installURL.deletingLastPathComponent()
            let newApp = parent.appendingPathComponent(".HumanAgent-new-\(UUID().uuidString).app", isDirectory: true)
            let oldApp = parent.appendingPathComponent(".HumanAgent-old-\(UUID().uuidString).app", isDirectory: true)
            do {
                try runProcess("/usr/bin/ditto", [stagedAppURL.path, newApp.path])
            } catch {
                return .failure(.replaceFailed(error.localizedDescription))
            }
            do {
                try fileManager.moveItem(at: installURL, to: oldApp)
                do {
                    try fileManager.moveItem(at: newApp, to: installURL)
                } catch {
                    try? fileManager.moveItem(at: oldApp, to: installURL)
                    try? fileManager.removeItem(at: newApp)
                    throw error
                }
                try? fileManager.removeItem(at: oldApp)
            } catch {
                try? fileManager.removeItem(at: newApp)
                return .failure(.replaceFailed(error.localizedDescription))
            }

            // 3. Record pending confirmation state (new app flips confirmed=true once healthy).
            let state: [String: Any] = [
                "candidateVersion": manifest.version,
                "candidateBuild": manifest.build,
                "previousVersion": installedVersion,
                "confirmed": false,
                "stagedAt": ISO8601DateFormatter().string(from: Date())
            ]
            do {
                let data = try JSONSerialization.data(withJSONObject: state, options: [.prettyPrinted, .sortedKeys])
                try data.write(to: stateFileURL, options: .atomic)
            } catch {
                restoreLKG()
                return .failure(.ioFailed("write update state: \(error.localizedDescription)"))
            }

            // 4. Arm detached watchdog.
            do {
                try armWatchdog(timeoutSeconds: timeout)
            } catch {
                restoreLKG()
                return .failure(.ioFailed("arm watchdog: \(error.localizedDescription)"))
            }
            return .success(())
        } catch {
            return .failure(.ioFailed(error.localizedDescription))
        }
    }

    private func restoreLKG() {
        guard fileManager.fileExists(atPath: lkgAppURL.path) else { return }
        try? fileManager.removeItem(at: installURL)
        try? runProcess("/usr/bin/ditto", [lkgAppURL.path, installURL.path])
    }

    static func shellQuote(_ value: String) -> String {
        "'" + value.replacingOccurrences(of: "'", with: "'\"'\"'") + "'"
    }

    /// Generates the watchdog shell script: waits `timeoutSeconds`, then rolls back to LKG and
    /// relaunches unless the state file reports `"confirmed" : true`.
    static func watchdogScript(
        stateFile: String,
        lkgPath: String,
        targetPath: String,
        timeoutSeconds: Int
    ) -> String {
        let qState = shellQuote(stateFile)
        let qLkg = shellQuote(lkgPath)
        let qTarget = shellQuote(targetPath)
        let qAppBinary = shellQuote(targetPath + "/Contents/MacOS/HumanAgentMac")
        return """
        #!/bin/sh
        sleep \(max(1, timeoutSeconds))
        if /usr/bin/grep -Eq '"confirmed"[[:space:]]*:[[:space:]]*true' \(qState) 2>/dev/null; then
          exit 0
        fi
        /usr/bin/pkill -f \(qAppBinary) 2>/dev/null
        /bin/sleep 1
        if [ -d \(qLkg) ]; then
          /usr/bin/ditto \(qLkg) \(qTarget)
          /usr/bin/open \(qTarget)
        fi
        exit 0
        """
    }

    private func armWatchdog(timeoutSeconds: Int) throws {
        let scriptURL = stagingDir.appendingPathComponent("watchdog.sh")
        let script = Self.watchdogScript(
            stateFile: stateFileURL.path,
            lkgPath: lkgAppURL.path,
            targetPath: installURL.path,
            timeoutSeconds: timeoutSeconds
        )
        try script.write(to: scriptURL, atomically: true, encoding: .utf8)
        try fileManager.setAttributes([.posixPermissions: 0o755], ofItemAtPath: scriptURL.path)

        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = [scriptURL.path]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
    }

    // MARK: - Confirmation

    /// Called by the relaunched app once the main UI loaded online successfully; flips
    /// `confirmed=true` when the pending state matches the running bundle.
    @discardableResult
    func confirmPendingUpdateIfCurrentBundle() -> Bool {
        guard let data = try? Data(contentsOf: stateFileURL),
              var state = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              state["confirmed"] as? Bool != true,
              (state["candidateVersion"] as? String) == installedVersion,
              (state["candidateBuild"] as? String) == installedBuild else {
            return false
        }
        state["confirmed"] = true
        guard let out = try? JSONSerialization.data(withJSONObject: state, options: [.prettyPrinted, .sortedKeys]) else {
            return false
        }
        do {
            try out.write(to: stateFileURL, options: .atomic)
            return true
        } catch {
            return false
        }
    }
}

struct ProcessResult {
    let exitCode: Int32
    let stdout: Data
    let stderr: Data

    @discardableResult
    static func run(_ executable: String, _ arguments: [String]) -> ProcessResult {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: executable)
        process.arguments = arguments
        let outPipe = Pipe()
        let errPipe = Pipe()
        process.standardOutput = outPipe
        process.standardError = errPipe
        do {
            try process.run()
        } catch {
            return ProcessResult(exitCode: -1, stdout: Data(), stderr: Data(error.localizedDescription.utf8))
        }
        let out = outPipe.fileHandleForReading.readDataToEndOfFile()
        let err = errPipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return ProcessResult(exitCode: process.terminationStatus, stdout: out, stderr: err)
    }
}

private func runProcess(_ executable: String, _ arguments: [String]) throws {
    let result = ProcessResult.run(executable, arguments)
    guard result.exitCode == 0 else {
        let message = String(data: result.stderr, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        throw NSError(domain: "MacUpdateManager", code: Int(result.exitCode), userInfo: [NSLocalizedDescriptionKey: message.isEmpty ? "\(executable) exited \(result.exitCode)" : message])
    }
}