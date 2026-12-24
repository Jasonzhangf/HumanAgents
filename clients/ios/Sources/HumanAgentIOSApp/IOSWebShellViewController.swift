import Foundation
import HumanAgentIOSCore

#if canImport(UIKit) && canImport(WebKit)
import UIKit
import WebKit
import UserNotifications

/// Thin `< 130 LOC` iOS / iPadOS Monochrome WKWebView shell for HumanAgent UI V2 (`ha_ui.wasm`).
/// Zero business/task logic in Swift: injects `__HA_CLIENT_BOOTSTRAP__` (`platform: "ios"`),
/// renders pure `#000000` background, falls back to bundled `OfflineUI/index.html` + `ha_ui.wasm`
/// on cold boot before an IP/Tailscale node is paired, and bridges `PROTOCOL_V1` commands.
public final class IOSWebShellViewController: UIViewController, WKScriptMessageHandler, WKNavigationDelegate {
    private var webView: WKWebView!
    private var activeEndpoint: String = IOSEndpointNormalizer.loadActive()
    private var remoteRetryToken = 0
    private var showingOfflineFallback = false
    public override var preferredStatusBarStyle: UIStatusBarStyle { .lightContent }
    public override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        let config = WKWebViewConfiguration()
        let ucc = WKUserContentController()
        ucc.add(self, name: "humanagent")
        injectBootstrap(into: ucc)
        config.userContentController = ucc

        let wv = WKWebView(frame: .zero, configuration: config)
        wv.translatesAutoresizingMaskIntoConstraints = false
        wv.isOpaque = false
        wv.backgroundColor = .black
        wv.scrollView.backgroundColor = .black
        wv.navigationDelegate = self
        view.addSubview(wv)

        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            wv.topAnchor.constraint(equalTo: guide.topAnchor),
            wv.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            wv.leadingAnchor.constraint(equalTo: guide.leadingAnchor),
            wv.trailingAnchor.constraint(equalTo: guide.trailingAnchor)
        ])
        self.webView = wv
        loadActiveOrOfflineBundle()
    }
    private func injectBootstrap(into ucc: WKUserContentController) {
        ucc.removeAllUserScripts()
        let js = IOSBootstrapBuilder.bootstrapScriptSource(
            activeEndpoint: activeEndpoint,
            candidates: IOSEndpointNormalizer.loadCandidates()
        )
        ucc.addUserScript(WKUserScript(source: js, injectionTime: .atDocumentStart, forMainFrameOnly: false))
    }
    public func loadActiveOrOfflineBundle() {
        remoteRetryToken += 1
        showingOfflineFallback = false
        if !activeEndpoint.isEmpty, let remoteUrl = URL(string: activeEndpoint) {
            webView.load(URLRequest(url: remoteUrl, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20))
            return
        }
        if let offlineIndex = Bundle.main.url(forResource: "index", withExtension: "html", subdirectory: "OfflineUI") {
            webView.loadFileURL(offlineIndex, allowingReadAccessTo: offlineIndex.deletingLastPathComponent())
        }
    }
    public func switchEndpoint(_ raw: String) {
        guard let norm = IOSEndpointNormalizer.saveActive(raw) else { return }
        activeEndpoint = norm
        injectBootstrap(into: webView.configuration.userContentController)
        loadActiveOrOfflineBundle()
    }
    private func scheduleRemoteRetry() {
        guard !activeEndpoint.isEmpty else { return }
        remoteRetryToken += 1
        let token = remoteRetryToken
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { [weak self] in
            guard let self, token == self.remoteRetryToken, !self.activeEndpoint.isEmpty,
                  let url = URL(string: self.activeEndpoint) else { return }
            self.webView.load(URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 10))
        }
    }
    public func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "humanagent",
              let raw = message.body as? String,
              let cmd = IOSBridgeCommandPayload.decode(raw) else { return }
        switch cmd.action {
        case "switchEndpoint":
            if let base = cmd.baseUrl { switchEndpoint(base) }
        case "openEndpointPicker":
            presentEndpointAlert()
        case "openExternal":
            if let s = cmd.url, let u = URL(string: s) { UIApplication.shared.open(u) }
        case "notify":
            let content = UNMutableNotificationContent()
            content.title = cmd.title ?? "HumanAgent"
            content.body = cmd.body ?? ""
            let req = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
            UNUserNotificationCenter.current().add(req, withCompletionHandler: nil)
        default:
            break
        }
    }
    public func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        if webView.url?.isFileURL == true { return }
        remoteRetryToken += 1
        showingOfflineFallback = false
    }
    public func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if activeEndpoint.isEmpty { presentEndpointAlert(); return }
        if !showingOfflineFallback, let offlineIndex = Bundle.main.url(forResource: "index", withExtension: "html", subdirectory: "OfflineUI") {
            showingOfflineFallback = true
            webView.loadFileURL(offlineIndex, allowingReadAccessTo: offlineIndex.deletingLastPathComponent())
        }
        scheduleRemoteRetry()
    }
    private func presentEndpointAlert() {
        let alert = UIAlertController(title: "连接 HumanAgent 节点", message: "输入 Tailscale 或局域网节点地址", preferredStyle: .alert)
        alert.addTextField { tf in
            tf.placeholder = "节点地址:10086"
            tf.text = self.activeEndpoint
            tf.keyboardType = .URL
            tf.autocapitalizationType = .none
        }
        alert.addAction(UIAlertAction(title: "取消", style: .cancel))
        alert.addAction(UIAlertAction(title: "连接", style: .default) { [weak self] _ in
            if let text = alert.textFields?.first?.text { self?.switchEndpoint(text) }
        })
        present(alert, animated: true)
    }
}
#endif
