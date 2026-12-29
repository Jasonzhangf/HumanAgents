import Foundation

/// Pure rules for the App-managed local daemon (unit-testable without spawning processes or network).
enum DaemonRules {
    static let defaultPort = 10086
    static let defaultLocalEndpoint = "http://127.0.0.1:10086"
    static let bundledHelperRelativePath = "Contents/Helpers/humanagent-rs"
    static let bundledUIRelativePath = "Contents/Resources/ui"

    static func isLocalLoopbackEndpoint(_ endpoint: String) -> Bool {
        guard let url = URL(string: endpoint), let host = url.host?.lowercased() else { return false }
        let loopback = host == "127.0.0.1" || host == "localhost" || host == "::1"
        return loopback && (url.port ?? 80) == defaultPort
    }

    static func serveArguments(dataRoot: String, uiRoot: String, port: Int = defaultPort) -> [String] {
        ["serve", "--port", "\(port)", "--data-root", dataRoot, "--ui-root", uiRoot]
    }

    static func bundledHelperURL(bundleURL: URL) -> URL {
        bundleURL.appendingPathComponent(bundledHelperRelativePath)
    }

    static func bundledUIResourceURL(bundleURL: URL) -> URL {
        bundleURL.appendingPathComponent(bundledUIRelativePath)
    }
}

enum DaemonEnsureResult {
    /// Another healthy daemon already serves the local port; the App reuses it without spawning.
    case reused
    /// The App spawned the bundled helper and it passed the health probe.
    case started(pid: Int32)
    /// The bundled helper is missing or never became healthy inside the launch window.
    case failed(String)
}

/// Hosts the local `humanagent-rs serve` daemon for the macOS App.
/// Probe-first: an already healthy daemon on the local port is always reused; the bundled helper
/// is only spawned when nothing answers `/api/health`. Stopping is graceful SIGTERM first and
/// SIGKILL only after the bounded drain window expires.
final class DaemonManager {
    struct LogPaths {
        let stdout: URL
        let stderr: URL
    }

    private struct SpawnError: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    var onUnexpectedExit: (() -> Void)?

    private let fileManager = FileManager.default
    private let dataRoot: URL
    private let uiRoot: URL
    private let localEndpoint: String
    private let port: Int
    private let logs: LogPaths
    private let bundledHelperURL: URL
    private let bundledUIURL: URL
    private let workQueue = DispatchQueue(label: "ai.humanagent.mac.daemon-manager")
    private let stateLock = NSLock()
    private var process: Process?
    private var intentionalStop = false
    private var logHandles: [FileHandle] = []

    init(bundleURL: URL = Bundle.main.bundleURL,
         homeURL: URL = FileManager.default.homeDirectoryForCurrentUser,
         localEndpoint: String = DaemonRules.defaultLocalEndpoint) {
        let dataRoot = homeURL.appendingPathComponent(".humanagent", isDirectory: true)
        self.dataRoot = dataRoot
        self.uiRoot = dataRoot.appendingPathComponent("ui", isDirectory: true)
        self.localEndpoint = localEndpoint
        self.port = DaemonRules.defaultPort
        self.logs = LogPaths(
            stdout: dataRoot.appendingPathComponent("humanagent-rs.log"),
            stderr: dataRoot.appendingPathComponent("daemon.err.log")
        )
        self.bundledHelperURL = DaemonRules.bundledHelperURL(bundleURL: bundleURL)
        self.bundledUIURL = DaemonRules.bundledUIResourceURL(bundleURL: bundleURL)
    }

    var ownsRunningDaemon: Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return process?.isRunning == true
    }

    // MARK: - Health probe

    static func probeHealth(endpoint: String, timeout: TimeInterval = 0.8) -> Bool {
        let base = endpoint.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard let url = URL(string: base + "/api/health") else { return false }
        var request = URLRequest(url: url)
        request.timeoutInterval = timeout
        request.cachePolicy = .reloadIgnoringLocalAndRemoteCacheData
        let semaphore = DispatchSemaphore(value: 0)
        var healthy = false
        let task = URLSession.shared.dataTask(with: request) { data, response, _ in
            defer { semaphore.signal() }
            guard let http = response as? HTTPURLResponse, http.statusCode == 200, let data else { return }
            guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
            healthy = (object["ok"] as? Bool) == true
        }
        task.resume()
        if semaphore.wait(timeout: .now() + timeout + 0.6) == .timedOut {
            task.cancel()
            return false
        }
        return healthy
    }

    static func probeHealthAsync(endpoint: String, timeout: TimeInterval = 0.8, completion: @escaping (Bool) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            let ok = probeHealth(endpoint: endpoint, timeout: timeout)
            DispatchQueue.main.async { completion(ok) }
        }
    }

    // MARK: - Launch

    /// Probe first, then spawn the bundled helper only when the local port has no healthy daemon.
    func ensureLocalDaemon(completion: @escaping (DaemonEnsureResult) -> Void) {
        workQueue.async { [weak self] in
            guard let self else { return }
            if Self.probeHealth(endpoint: self.localEndpoint) {
                DispatchQueue.main.async { completion(.reused) }
                return
            }
            do {
                let pid = try self.spawnDaemon()
                let deadline = Date().addingTimeInterval(15)
                var healthy = false
                while Date() < deadline {
                    if Self.probeHealth(endpoint: self.localEndpoint, timeout: 0.5) {
                        healthy = true
                        break
                    }
                    if !Self.isProcessAlive(pid: pid) { break }
                    usleep(250_000)
                }
                let result: DaemonEnsureResult = healthy
                    ? .started(pid: pid)
                    : .failed("本地守护进程未在 15 秒内通过健康检查")
                DispatchQueue.main.async { completion(result) }
            } catch {
                DispatchQueue.main.async { completion(.failed(error.localizedDescription)) }
            }
        }
    }

    private func spawnDaemon() throws -> Int32 {
        stateLock.lock()
        if let existing = process, existing.isRunning {
            let pid = existing.processIdentifier
            stateLock.unlock()
            return pid
        }
        stateLock.unlock()

        guard fileManager.isExecutableFile(atPath: bundledHelperURL.path) else {
            throw SpawnError(message: "应用内置的 humanagent-rs 不可执行：\(bundledHelperURL.path)")
        }
        try prepareDirectoriesAndSeedUI()

        let outHandle = try openLogHandle(at: logs.stdout)
        let errHandle: FileHandle
        do {
            errHandle = try openLogHandle(at: logs.stderr)
        } catch {
            try? outHandle.close()
            throw error
        }

        let proc = Process()
        proc.executableURL = bundledHelperURL
        proc.arguments = DaemonRules.serveArguments(dataRoot: dataRoot.path, uiRoot: uiRoot.path, port: port)
        proc.currentDirectoryURL = dataRoot
        var env: [String: String] = [
            "HOME": fileManager.homeDirectoryForCurrentUser.path,
            "PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            "LANG": "en_US.UTF-8",
        ]
        if let tmp = ProcessInfo.processInfo.environment["TMPDIR"] {
            env["TMPDIR"] = tmp
        }
        proc.environment = env
        proc.standardInput = FileHandle.nullDevice
        proc.standardOutput = outHandle
        proc.standardError = errHandle
        proc.terminationHandler = { [weak self] finished in
            self?.handleTermination(finished)
        }
        do {
            try proc.run()
        } catch {
            try? outHandle.close()
            try? errHandle.close()
            throw SpawnError(message: "无法启动本地守护进程：\(error.localizedDescription)")
        }

        stateLock.lock()
        self.process = proc
        self.intentionalStop = false
        self.logHandles = [outHandle, errHandle]
        stateLock.unlock()
        return proc.processIdentifier
    }

    private func prepareDirectoriesAndSeedUI() throws {
        try fileManager.createDirectory(at: dataRoot, withIntermediateDirectories: true)
        let versionFile = uiRoot.appendingPathComponent("v2/ui-version.json")
        guard !fileManager.fileExists(atPath: versionFile.path),
              fileManager.fileExists(atPath: bundledUIURL.path) else { return }
        try fileManager.createDirectory(at: uiRoot, withIntermediateDirectories: true)
        let children = try fileManager.contentsOfDirectory(at: bundledUIURL, includingPropertiesForKeys: nil)
        for item in children {
            let dest = uiRoot.appendingPathComponent(item.lastPathComponent)
            if fileManager.fileExists(atPath: dest.path) { continue }
            try fileManager.copyItem(at: item, to: dest)
        }
    }

    private func openLogHandle(at url: URL) throws -> FileHandle {
        if !fileManager.fileExists(atPath: url.path) {
            fileManager.createFile(atPath: url.path, contents: nil)
        }
        let handle = try FileHandle(forWritingTo: url)
        handle.seekToEndOfFile()
        return handle
    }

    private func handleTermination(_ finished: Process) {
        var unexpected = false
        stateLock.lock()
        if process === finished {
            process = nil
            unexpected = !intentionalStop
            closeLogHandlesLocked()
        }
        stateLock.unlock()
        if unexpected {
            DispatchQueue.main.async { [weak self] in
                self?.onUnexpectedExit?()
            }
        }
    }

    // MARK: - Stop / restart

    func stopGracefully(timeout: TimeInterval = 9, completion: @escaping () -> Void) {
        workQueue.async { [weak self] in
            self?.stopOwnedDaemonBlocking(timeout: timeout)
            DispatchQueue.main.async { completion() }
        }
    }

    /// Synchronous stop used from `applicationShouldTerminate` (menu "退出").
    func stopOwnedDaemonSynchronously(timeout: TimeInterval = 9) {
        stopOwnedDaemonBlocking(timeout: timeout)
    }

    private func stopOwnedDaemonBlocking(timeout: TimeInterval) {
        stateLock.lock()
        let proc = process
        intentionalStop = true
        stateLock.unlock()

        guard let proc, proc.isRunning else {
            stateLock.lock()
            intentionalStop = false
            stateLock.unlock()
            return
        }
        proc.terminate()
        let deadline = Date().addingTimeInterval(timeout)
        while proc.isRunning && Date() < deadline {
            usleep(100_000)
        }
        if proc.isRunning {
            kill(proc.processIdentifier, SIGKILL)
            usleep(200_000)
        }
        stateLock.lock()
        if process === proc {
            process = nil
            closeLogHandlesLocked()
        }
        intentionalStop = false
        stateLock.unlock()
    }

    /// Leave the owned daemon running after the App exits (it keeps serving the local port).
    func detachOwnedDaemonForQuit() {
        stateLock.lock()
        intentionalStop = true
        process = nil
        closeLogHandlesLocked()
        stateLock.unlock()
    }

    /// Restart: stop the owned helper (the caller re-routes and spawns a fresh one), or send a
    /// graceful SIGTERM to an external daemon identified by `runtime.lock` before re-routing.
    func restartLocalDaemon(completion: @escaping () -> Void) {
        workQueue.async { [weak self] in
            guard let self else { return }
            if self.ownsRunningDaemon {
                self.stopOwnedDaemonBlocking(timeout: 9)
                DispatchQueue.main.async { completion() }
                return
            }
            if let pid = self.readRuntimeLockPid(), Self.isProcessAlive(pid: pid) {
                kill(pid, SIGTERM)
                let deadline = Date().addingTimeInterval(9)
                while Date() < deadline && Self.isProcessAlive(pid: pid) {
                    usleep(150_000)
                }
                if Self.isProcessAlive(pid: pid) {
                    kill(pid, SIGKILL)
                    usleep(200_000)
                }
            }
            DispatchQueue.main.async { completion() }
        }
    }

    private func closeLogHandlesLocked() {
        for handle in logHandles {
            try? handle.close()
        }
        logHandles.removeAll()
    }

    private func readRuntimeLockPid() -> Int32? {
        guard let raw = try? String(contentsOf: dataRoot.appendingPathComponent("runtime.lock"), encoding: .utf8) else {
            return nil
        }
        return Int32(raw.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    static func isProcessAlive(pid: Int32) -> Bool {
        pid > 0 && kill(pid, 0) == 0
    }
}