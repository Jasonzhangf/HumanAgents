import Foundation
import WebKit

/// Serves the App-bundled offline UI V2 bundle (`Contents/Resources/ui`) under the private
/// `ha-app://offline/...` scheme so the `WKWebView` can show the offline first screen /
/// connection settings whenever the daemon is unreachable. Path traversal outside the bundle
/// root is rejected and every request is answered with an explicit MIME type.
final class OfflineUISchemeHandler: NSObject, WKURLSchemeHandler {
    static let scheme = "ha-app"
    static let entryURL = URL(string: "ha-app://offline/v2/index.html")!

    static func defaultResourceRoot(bundleURL: URL = Bundle.main.bundleURL) -> URL {
        DaemonRules.bundledUIResourceURL(bundleURL: bundleURL)
    }

    static func contentType(forPathExtension ext: String) -> String {
        switch ext.lowercased() {
        case "html", "htm": return "text/html; charset=utf-8"
        case "css": return "text/css; charset=utf-8"
        case "js", "mjs": return "text/javascript; charset=utf-8"
        case "wasm": return "application/wasm"
        case "json": return "application/json; charset=utf-8"
        case "png": return "image/png"
        case "svg": return "image/svg+xml"
        default: return "application/octet-stream"
        }
    }

    static func resolvedFileURL(resourceRoot: URL, requestPath: String) -> URL? {
        let components = requestPath.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        guard !components.isEmpty else { return nil }
        for component in components where component == "." || component == ".." || component.contains("\\") {
            return nil
        }
        let root = resourceRoot.standardizedFileURL
        let candidate = root.appendingPathComponent(components.joined(separator: "/")).standardizedFileURL
        guard candidate.path.hasPrefix(root.path + "/") else { return nil }
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: candidate.path, isDirectory: &isDirectory),
              !isDirectory.boolValue else { return nil }
        return candidate
    }

    private let resourceRoot: URL

    init(resourceRoot: URL) {
        self.resourceRoot = resourceRoot
    }

    func webView(_ webView: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
        guard let url = urlSchemeTask.request.url else { return }
        guard let fileURL = Self.resolvedFileURL(resourceRoot: resourceRoot, requestPath: url.path),
              let data = try? Data(contentsOf: fileURL) else {
            let response = HTTPURLResponse(
                url: url,
                statusCode: 404,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "text/plain; charset=utf-8", "Content-Length": "9"]
            )
            if let response {
                urlSchemeTask.didReceive(response)
                urlSchemeTask.didReceive(Data("not found".utf8))
            }
            urlSchemeTask.didFinish()
            return
        }
        let mime = Self.contentType(forPathExtension: fileURL.pathExtension)
        let response = HTTPURLResponse(
            url: url,
            statusCode: 200,
            httpVersion: "HTTP/1.1",
            headerFields: [
                "Content-Type": mime,
                "Content-Length": "\(data.count)",
                "Cache-Control": "no-store",
            ]
        )
        if let response {
            urlSchemeTask.didReceive(response)
        }
        urlSchemeTask.didReceive(data)
        urlSchemeTask.didFinish()
    }

    func webView(_ webView: WKWebView, stop urlSchemeTask: WKURLSchemeTask) {}
}