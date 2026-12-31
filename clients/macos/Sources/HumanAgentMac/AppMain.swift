import Foundation
import AppKit
import WebKit

final class MainWindowController: NSWindowController, WKUIDelegate, WKNavigationDelegate, NSWindowDelegate {
    private let webView: WKWebView
    private let bridge: NativeBridge
    private let daemon = DaemonManager()
    private(set) var activeEndpoint: String
    private var offline = false
    private var retryTimer: Timer?
    private var restartTimestamps: [Date] = []

    var onEndpointChanged: ((String) -> Void)?
    var onCeoFloatingState: ((String?, Int) -> Void)?
    var onOnline: (() -> Void)?

    var ownsRunningLocalDaemon: Bool {
        daemon.ownsRunningDaemon
    }

    init() {
        let endpoint = EndpointNormalizer.loadActive()
        let bridge = NativeBridge()
        let config = WKWebViewConfiguration()
        let ucc = WKUserContentController()
        ucc.addUserScript(NativeBridge.bootstrapScript(activeEndpoint: endpoint))
        ucc.add(bridge, name: "humanagent")
        config.userContentController = ucc
        config.preferences.setValue(true, forKey: "developerExtrasEnabled")
        config.setURLSchemeHandler(
            OfflineUISchemeHandler(resourceRoot: OfflineUISchemeHandler.defaultResourceRoot()),
            forURLScheme: OfflineUISchemeHandler.scheme
        )
        let webView = WKWebView(frame: .zero, configuration: config)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1360, height: 860),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "HumanAgent"
        window.center()
        window.contentView = webView

        self.activeEndpoint = endpoint
        self.bridge = bridge
        self.webView = webView
        super.init(window: window)

        window.delegate = self
        bridge.controller = self
        bridge.onCeoFloatingState = { [weak self] stateId, badgeCount in
            self?.onCeoFloatingState?(stateId, badgeCount)
        }
        webView.uiDelegate = self
        webView.navigationDelegate = self
        daemon.onUnexpectedExit = { [weak self] in
            self?.handleUnexpectedDaemonExit()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    /// Closing the main window hides it; the App stays in the Dock and menu bar.
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        sender.orderOut(nil)
        return false
    }

    /// Entry point called once the window is shown: probe/reuse/start the local daemon, then
    /// load the daemon-served UI or fall back to the bundled offline first screen.
    func start() {
        routeToActiveEndpoint()
    }

    private func routeToActiveEndpoint() {
        let endpoint = activeEndpoint
        if DaemonRules.isLocalLoopbackEndpoint(endpoint) {
            daemon.ensureLocalDaemon { [weak self] result in
                guard let self else { return }
                switch result {
                case .reused, .started:
                    self.loadOnline(endpoint: endpoint)
                case .failed(let message):
                    NSLog("[HumanAgentMac] local daemon unavailable: \(message)")
                    self.showOfflineFirstScreen()
                }
            }
        } else {
            DaemonManager.probeHealthAsync(endpoint: endpoint) { [weak self] healthy in
                guard let self else { return }
                if healthy {
                    self.loadOnline(endpoint: endpoint)
                } else {
                    self.showOfflineFirstScreen()
                }
            }
        }
    }

    private func loadOnline(endpoint: String) {
        stopRetryTimer()
        offline = false
        guard let url = URL(string: endpoint) else {
            showOfflineFirstScreen()
            return
        }
        window?.title = endpoint == EndpointNormalizer.defaultLocal
            ? "HumanAgent"
            : "HumanAgent — \(endpoint)"
        webView.load(URLRequest(url: url))
        onOnline?()
    }

    private func showOfflineFirstScreen() {
        offline = true
        window?.title = "HumanAgent — 离线引导"
        webView.load(URLRequest(url: OfflineUISchemeHandler.entryURL))
        startRetryTimer()
    }

    private func startRetryTimer() {
        guard retryTimer == nil else { return }
        retryTimer = Timer.scheduledTimer(withTimeInterval: 3.0, repeats: true) { [weak self] _ in
            guard let self, self.offline else { return }
            let endpoint = self.activeEndpoint
            DaemonManager.probeHealthAsync(endpoint: endpoint) { [weak self] healthy in
                guard let self, healthy, self.offline else { return }
                self.loadOnline(endpoint: endpoint)
            }
        }
    }

    private func stopRetryTimer() {
        retryTimer?.invalidate()
        retryTimer = nil
    }

    /// Unexpected daemon exit while we owned it: show the offline first screen and retry with a
    /// small backoff budget so a crash-looping helper cannot spin forever.
    private func handleUnexpectedDaemonExit() {
        let now = Date()
        restartTimestamps = restartTimestamps.filter { now.timeIntervalSince($0) < 120 }
        showOfflineFirstScreen()
        guard restartTimestamps.count < 3 else {
            window?.title = "HumanAgent — 守护进程重启已熔断"
            return
        }
        restartTimestamps.append(now)
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
            guard let self, self.offline else { return }
            self.routeToActiveEndpoint()
        }
    }

    // MARK: - Window presentation (menu bar / Dock / hotkey)

    @objc func showMainWindow() {
        guard let window else { return }
        if window.isMiniaturized { window.deminiaturize(nil) }
        showWindow(nil)
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func toggleMainWindow() {
        guard let window else { return }
        if window.isVisible && NSApp.isActive {
            window.orderOut(nil)
        } else {
            showMainWindow()
        }
    }

    /// Navigates the UI V2 to a deep route (`?panel=inbox`, `?agent=...&session=...`, ...) after
    /// a notification click; the UI applies the query string on load.
    func navigate(route: [String: String]) {
        showMainWindow()
        guard route.values.contains(where: { !$0.isEmpty }) else { return }
        guard !offline, var components = URLComponents(string: activeEndpoint) else { return }
        var items = components.queryItems ?? []
        for (key, value) in route.sorted(by: { $0.key < $1.key }) where !value.isEmpty {
            items.removeAll { $0.name == key }
            items.append(URLQueryItem(name: key, value: value))
        }
        components.queryItems = items
        if let url = components.url {
            webView.load(URLRequest(url: url))
        }
    }

    func switchEndpoint(_ normalizedUrl: String) {
        activeEndpoint = normalizedUrl
        EndpointNormalizer.saveActive(normalizedUrl)
        webView.configuration.userContentController.removeAllUserScripts()
        webView.configuration.userContentController.addUserScript(
            NativeBridge.bootstrapScript(activeEndpoint: normalizedUrl)
        )
        onEndpointChanged?(normalizedUrl)
        routeToActiveEndpoint()
    }

    @objc func reloadPage() {
        webView.reload()
    }

    @objc func promptEndpointSwitch() {
        showMainWindow()
        let alert = NSAlert()
        alert.messageText = "切换 HumanAgent 节点"
        alert.informativeText = "输入本机或远端节点地址（如 127.0.0.1:10086 或 Tailscale IP）："
        alert.addButton(withTitle: "连接")
        alert.addButton(withTitle: "恢复本机")
        alert.addButton(withTitle: "取消")
        let input = NSTextField(frame: NSRect(x: 0, y: 0, width: 340, height: 24))
        input.stringValue = activeEndpoint
        alert.accessoryView = input
        let resp = alert.runModal()
        if resp == .alertFirstButtonReturn, let norm = EndpointNormalizer.normalize(input.stringValue) {
            switchEndpoint(norm)
        } else if resp == .alertSecondButtonReturn {
            switchEndpoint(EndpointNormalizer.defaultLocal)
        }
    }

    @objc func restartLocalDaemon() {
        daemon.restartLocalDaemon { [weak self] in
            guard let self else { return }
            self.restartTimestamps.removeAll()
            self.routeToActiveEndpoint()
        }
    }

    func stopOwnedDaemonForQuit() {
        daemon.stopOwnedDaemonSynchronously()
    }

    func detachOwnedDaemonForQuit() {
        daemon.detachOwnedDaemonForQuit()
    }

    func webView(
        _ webView: WKWebView,
        runOpenPanelWith parameters: WKOpenPanelParameters,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping ([URL]?) -> Void
    ) {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.begin { result in
            completionHandler(result == .OK ? panel.urls : nil)
        }
    }
}

extension MainWindowController {
    static func installedVersionString() -> String {
        let v = MacUpdateManager.bundleVersion()
        let b = MacUpdateManager.bundleBuild()
        return "\(v)（build \(b)）"
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    private var mainWindow: MainWindowController?
    private let notificationBridge = NotificationCenterBridge()
    private let daemonMonitor = DaemonMonitor()
    private let hotKeyManager = GlobalHotKeyManager()
    private var statusItemController: StatusItemController?
    private var hotKeyRecorder: HotKeyRecorderWindowController?
    private var status = ShellStatus()
    private var isRelaunchingForUpdate = false
    private lazy var updateManager = MacUpdateManager(endpointProvider: { [weak self] in
        self?.mainWindow?.activeEndpoint ?? EndpointNormalizer.defaultLocal
    })

    func applicationDidFinishLaunching(_ notification: Notification) {
        let wc = MainWindowController()
        self.mainWindow = wc
        status.endpoint = wc.activeEndpoint

        wc.onEndpointChanged = { [weak self] endpoint in
            guard let self else { return }
            self.status.endpoint = endpoint
            self.status.pendingCount = 0
            self.status.abnormal = false
            self.daemonMonitor.setEndpoint(endpoint)
            self.refreshStatusItem()
        }
        wc.onCeoFloatingState = { [weak self] stateId, badgeCount in
            guard let self else { return }
            self.status.abnormal = stateId == "problem"
            if badgeCount > 0 { self.status.pendingCount = badgeCount }
            self.refreshStatusItem()
        }
        wc.onOnline = { [weak self] in
            self?.updateManager.confirmPendingUpdateIfCurrentBundle()
        }

        setupMenus(target: wc)
        wc.showWindow(nil)
        wc.start()
        NSApp.activate(ignoringOtherApps: true)

        notificationBridge.start()
        notificationBridge.onRoute = { [weak self] route in
            self?.mainWindow?.navigate(route: route)
        }

        setupStatusItem(controller: wc)
        setupDaemonMonitor(controller: wc)
        setupHotKey(controller: wc)
        daemonMonitor.start()
        refreshStatusItem()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        mainWindow?.showMainWindow()
        return true
    }

    func applicationWillTerminate(_ notification: Notification) {
        daemonMonitor.stop()
        hotKeyManager.unregister()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if isRelaunchingForUpdate {
            return .terminateNow
        }
        guard let wc = mainWindow, wc.ownsRunningLocalDaemon else {
            return .terminateNow
        }
        let alert = NSAlert()
        alert.messageText = "退出 HumanAgent"
        alert.informativeText = "本地守护进程正由本应用托管。退出时是否同时停止它？"
        alert.addButton(withTitle: "同时停止守护进程并退出")
        alert.addButton(withTitle: "仅退出应用（守护进程继续运行）")
        alert.addButton(withTitle: "取消")
        switch alert.runModal() {
        case .alertFirstButtonReturn:
            wc.stopOwnedDaemonForQuit()
            return .terminateNow
        case .alertSecondButtonReturn:
            wc.detachOwnedDaemonForQuit()
            return .terminateNow
        default:
            return .terminateCancel
        }
    }

    // MARK: - Shell wiring

    private func refreshStatusItem() {
        statusItemController?.update(status)
    }

    private func setupStatusItem(controller: MainWindowController) {
        let item = StatusItemController()
        item.currentStatus = { [weak self] in self?.status ?? ShellStatus() }
        item.hotKeyDisplay = {
            let config = HotKeyConfig.load()
            return config.isEnabled ? config.displayString : "未启用"
        }
        item.isLoginItemEnabled = { LoginItemManager.isEnabled }
        item.onOpenMain = { [weak controller] in controller?.showMainWindow() }
        item.onOpenApprovals = { [weak controller] in controller?.navigate(route: ["panel": "inbox"]) }
        item.onSwitchLocal = { [weak controller] in controller?.switchEndpoint(DaemonRules.defaultLocalEndpoint) }
        item.onPromptSwitchEndpoint = { [weak controller] in controller?.promptEndpointSwitch() }
        item.onRestartDaemon = { [weak controller] in controller?.restartLocalDaemon() }
        item.onCheckUpdate = { [weak self] in self?.checkForUpdates() }
        item.onOpenHotKeySettings = { [weak self] in self?.openHotKeyRecorder() }
        item.onSetLoginItem = { [weak self] enabled in self?.applyLoginItem(enabled: enabled) }
        statusItemController = item
        item.update(status)
    }

    private func setupDaemonMonitor(controller: MainWindowController) {
        daemonMonitor.onStatus = { [weak self] connection, pending in
            guard let self else { return }
            self.status.connection = connection
            self.status.pendingCount = pending
            if connection == .offline { self.status.abnormal = false }
            self.refreshStatusItem()
        }
        daemonMonitor.onTransition = { [weak self] transition in
            guard let self else { return }
            switch transition {
            case .wentOffline:
                let local = DaemonRules.isLocalLoopbackEndpoint(self.status.endpoint)
                self.notificationBridge.post(
                    title: local ? "HumanAgent 本机守护进程已离线" : "HumanAgent 节点连接已中断",
                    body: "菜单栏状态点已变红；可打开应用重连或重启本机守护进程。",
                    identifier: "ha.daemon.offline"
                )
            case .cameOnline:
                self.notificationBridge.post(
                    title: "HumanAgent 已恢复连接",
                    body: "当前节点：\(self.status.endpoint)",
                    identifier: "ha.daemon.online"
                )
            case .none:
                break
            }
        }
        daemonMonitor.setEndpoint(controller.activeEndpoint)
    }

    private func setupHotKey(controller: MainWindowController) {
        hotKeyManager.onPressed = { [weak controller] in
            controller?.toggleMainWindow()
        }
        applyHotKey(HotKeyConfig.load())
    }

    private func applyHotKey(_ config: HotKeyConfig) {
        if config.isEnabled {
            if !hotKeyManager.apply(config) {
                let alert = NSAlert()
                alert.messageText = "全局快捷键注册失败"
                alert.informativeText = "快捷键 \(config.displayString) 可能与其他应用冲突，请从菜单栏重新设置。"
                alert.runModal()
            }
        } else {
            hotKeyManager.unregister()
        }
        refreshStatusItem()
    }

    private func openHotKeyRecorder() {
        hotKeyRecorder?.close()
        let recorder = HotKeyRecorderWindowController(current: HotKeyConfig.load()) { [weak self] next in
            next.save()
            self?.applyHotKey(next)
        }
        recorder.onClose = { [weak self] in
            self?.hotKeyRecorder = nil
        }
        hotKeyRecorder = recorder
        recorder.showWindow(nil)
    }

    private func applyLoginItem(enabled: Bool) {
        do {
            try LoginItemManager.setEnabled(enabled)
        } catch {
            let alert = NSAlert()
            alert.messageText = enabled ? "无法开启登录时自动启动" : "无法关闭登录时自动启动"
            alert.informativeText = error.localizedDescription
            alert.runModal()
        }
        refreshStatusItem()
    }

    // MARK: - Wave 3 App OTA

    private func checkForUpdates() {
        updateManager.checkForUpdate { [weak self] result in
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .failure(let error):
                    self.showAlert(title: "检查更新失败", message: error.message)
                case .success(.none):
                    let version = MainWindowController.installedVersionString()
                    self.showAlert(title: "已是最新版本", message: "当前已安装 HumanAgent \(version)。")
                case .success(.some(let manifest)):
                    self.promptInstall(manifest)
                }
            }
        }
    }

    private func promptInstall(_ manifest: MacUpdateManifest) {
        let alert = NSAlert()
        alert.messageText = "发现新版本 HumanAgent \(manifest.version)"
        let notes = manifest.notes.trimmingCharacters(in: .whitespacesAndNewlines)
        alert.informativeText = notes.isEmpty ? "是否下载并安装？安装完成后应用会重启。" : "\(notes)\n\n是否下载并安装？安装完成后应用会重启。"
        alert.addButton(withTitle: "下载并安装")
        alert.addButton(withTitle: "稍后")
        guard alert.runModal() == .alertFirstButtonReturn else { return }

        updateManager.downloadAndStage(manifest) { [weak self] result in
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .failure(let error):
                    self.showAlert(title: "下载更新失败", message: error.message)
                case .success(let stagedApp):
                    self.confirmInstall(manifest: manifest, stagedApp: stagedApp)
                }
            }
        }
    }

    private func confirmInstall(manifest: MacUpdateManifest, stagedApp: URL) {
        let alert = NSAlert()
        alert.messageText = "新版本已下载并校验通过"
        alert.informativeText = "HumanAgent \(manifest.version) 已通过 SHA-256 与代码签名校验。立即替换当前应用并重启安装？（若新版本启动后未能确认健康，将自动回滚到上一版本。）"
        alert.addButton(withTitle: "立即重启安装")
        alert.addButton(withTitle: "稍后")
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        installUpdate(manifest: manifest, stagedApp: stagedApp)
    }

    private func installUpdate(manifest: MacUpdateManifest, stagedApp: URL) {
        guard let wc = mainWindow else { return }
        let stopsOwnedDaemon = wc.ownsRunningLocalDaemon
        if stopsOwnedDaemon {
            wc.stopOwnedDaemonForQuit()
        }
        updateManager.installStagedUpdate(stagedAppURL: stagedApp, manifest: manifest) { [weak self, weak wc] result in
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .success:
                    self.isRelaunchingForUpdate = true
                    self.relaunchAfterUpdate()
                case .failure(let error):
                    self.showAlert(title: "安装更新失败", message: error.message)
                    if stopsOwnedDaemon {
                        wc?.restartLocalDaemon()
                    }
                }
            }
        }
    }

    private func relaunchAfterUpdate() {
        let target = updateManager.installURL.path
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", "/bin/sleep 1.2; /usr/bin/open \(MacUpdateManager.shellQuote(target))"]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try? process.run()
        NSApp.terminate(nil)
    }

    private func showAlert(title: String, message: String) {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = message
        alert.addButton(withTitle: "好")
        alert.runModal()
    }

    private func setupMenus(target: MainWindowController) {
        let mainMenu = NSMenu()
        let appMenuItem = NSMenuItem()
        mainMenu.addItem(appMenuItem)
        let appMenu = NSMenu(title: "HumanAgent")

        let switchItem = appMenu.addItem(withTitle: "切换节点…", action: #selector(MainWindowController.promptEndpointSwitch), keyEquivalent: "k")
        switchItem.target = target
        let reloadItem = appMenu.addItem(withTitle: "重新加载", action: #selector(MainWindowController.reloadPage), keyEquivalent: "r")
        reloadItem.target = target
        let restartItem = appMenu.addItem(withTitle: "重启本机守护进程", action: #selector(MainWindowController.restartLocalDaemon), keyEquivalent: "")
        restartItem.target = target
        appMenu.addItem(.separator())
        let hideItem = appMenu.addItem(withTitle: "隐藏 HumanAgent", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        hideItem.target = NSApp
        let quitItem = appMenu.addItem(withTitle: "退出 HumanAgent", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        quitItem.target = NSApp
        appMenuItem.submenu = appMenu

        let editMenuItem = NSMenuItem()
        mainMenu.addItem(editMenuItem)
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editMenuItem.submenu = editMenu

        let windowMenuItem = NSMenuItem()
        mainMenu.addItem(windowMenuItem)
        let windowMenu = NSMenu(title: "Window")
        let showItem = windowMenu.addItem(withTitle: "显示 HumanAgent 主窗口", action: #selector(MainWindowController.showMainWindow), keyEquivalent: "0")
        showItem.target = target
        windowMenu.addItem(withTitle: "最小化", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        windowMenu.addItem(withTitle: "关闭窗口", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        windowMenuItem.submenu = windowMenu
        NSApp.windowsMenu = windowMenu

        NSApp.mainMenu = mainMenu
    }
}

@main
struct HumanAgentMacApp {
    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let delegate = AppDelegate()
        app.delegate = delegate
        app.run()
    }
}