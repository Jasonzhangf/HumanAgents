import Foundation
import AppKit
import WebKit

final class MainWindowController: NSWindowController, WKUIDelegate, WKNavigationDelegate {
    private let webView: WKWebView
    private let bridge: NativeBridge
    private let daemon = DaemonManager()
    private var activeEndpoint: String
    private var offline = false
    private var retryTimer: Timer?
    private var restartTimestamps: [Date] = []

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

        bridge.controller = self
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
                    self.restartTimestamps.removeAll()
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
        guard restartTimestamps.count < 3 else { return }
        restartTimestamps.append(now)
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
            guard let self, self.offline else { return }
            self.routeToActiveEndpoint()
        }
    }

    func switchEndpoint(_ normalizedUrl: String) {
        activeEndpoint = normalizedUrl
        EndpointNormalizer.saveActive(normalizedUrl)
        webView.configuration.userContentController.removeAllUserScripts()
        webView.configuration.userContentController.addUserScript(
            NativeBridge.bootstrapScript(activeEndpoint: normalizedUrl)
        )
        routeToActiveEndpoint()
    }

    @objc func reloadPage() {
        webView.reload()
    }

    @objc func promptEndpointSwitch() {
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

final class AppDelegate: NSObject, NSApplicationDelegate {
    private var mainWindow: MainWindowController?

    func applicationDidFinishLaunching(_ notification: Notification) {
        setupMenus()
        let wc = MainWindowController()
        wc.showWindow(nil)
        wc.start()
        self.mainWindow = wc
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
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

    private func setupMenus() {
        let mainMenu = NSMenu()
        let appMenuItem = NSMenuItem()
        mainMenu.addItem(appMenuItem)
        let appMenu = NSMenu(title: "HumanAgent")
        appMenu.addItem(withTitle: "切换节点…", action: #selector(MainWindowController.promptEndpointSwitch), keyEquivalent: "k")
        appMenu.addItem(withTitle: "重新加载", action: #selector(MainWindowController.reloadPage), keyEquivalent: "r")
        appMenu.addItem(withTitle: "重启本机守护进程", action: #selector(MainWindowController.restartLocalDaemon), keyEquivalent: "")
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "退出 HumanAgent", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appMenuItem.submenu = appMenu

        let editMenuItem = NSMenuItem()
        mainMenu.addItem(editMenuItem)
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editMenuItem.submenu = editMenu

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