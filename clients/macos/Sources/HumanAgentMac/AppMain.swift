import Foundation
import AppKit
import WebKit

final class MainWindowController: NSWindowController, WKUIDelegate, WKNavigationDelegate {
    private let webView: WKWebView
    private let bridge = NativeBridge()
    private var activeEndpoint: String

    init() {
        self.activeEndpoint = EndpointNormalizer.loadActive()
        let config = WKWebViewConfiguration()
        let ucc = WKUserContentController()
        ucc.addUserScript(NativeBridge.bootstrapScript(activeEndpoint: self.activeEndpoint))
        ucc.add(bridge, name: "humanagent")
        config.userContentController = ucc
        config.preferences.setValue(true, forKey: "developerExtrasEnabled")

        self.webView = WKWebView(frame: .zero, configuration: config)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1360, height: 860),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "HumanAgent"
        window.center()
        window.contentView = webView
        super.init(window: window)

        bridge.controller = self
        webView.uiDelegate = self
        webView.navigationDelegate = self
        loadCurrentEndpoint()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func loadCurrentEndpoint() {
        guard let url = URL(string: activeEndpoint) else { return }
        window?.title = activeEndpoint == EndpointNormalizer.defaultLocal
            ? "HumanAgent"
            : "HumanAgent — \(activeEndpoint)"
        webView.load(URLRequest(url: url))
    }

    func switchEndpoint(_ normalizedUrl: String) {
        activeEndpoint = normalizedUrl
        EndpointNormalizer.saveActive(normalizedUrl)
        webView.configuration.userContentController.removeAllUserScripts()
        webView.configuration.userContentController.addUserScript(
            NativeBridge.bootstrapScript(activeEndpoint: normalizedUrl)
        )
        loadCurrentEndpoint()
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
        let homeBin = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".local/bin/humanagent-rs").path
        let candidates = ["/opt/homebrew/bin/humanagent-rs", homeBin, "/usr/local/bin/humanagent-rs"]
        let resolvedPath = candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
            ?? "/opt/homebrew/bin/humanagent-rs"
        let task = Process()
        task.executableURL = URL(fileURLWithPath: resolvedPath)
        task.arguments = ["daemon", "restart"]
        try? task.run()
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.0) { [weak self] in
            self?.loadCurrentEndpoint()
        }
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
        self.mainWindow = wc
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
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
