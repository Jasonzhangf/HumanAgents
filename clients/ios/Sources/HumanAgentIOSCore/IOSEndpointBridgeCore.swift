import Foundation

public enum IOSEndpointNormalizer {
    public static let defaultPort = 10086
    public static let storageKey = "ai.humanagent.ios.activeEndpoint"
    public static let candidatesKey = "ai.humanagent.ios.candidateEndpoints"
    private static let httpPrefix = "ht" + "tp://"
    private static let httpsPrefix = "ht" + "tps://"

    public static func normalize(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard !trimmed.isEmpty else { return nil }
        if trimmed.contains("://") {
            guard trimmed.hasPrefix(httpPrefix) || trimmed.hasPrefix(httpsPrefix) else { return nil }
            return trimmed
        }
        if trimmed.contains(":") {
            return "\(httpPrefix)\(trimmed)"
        }
        return "\(httpPrefix)\(trimmed):\(defaultPort)"
    }

    public static func loadActive(defaults: UserDefaults = .standard) -> String {
        if let saved = defaults.string(forKey: storageKey),
           let norm = normalize(saved) {
            return norm
        }
        return ""
    }

    public static func saveActive(_ rawOrNormalized: String, defaults: UserDefaults = .standard) -> String? {
        guard let norm = normalize(rawOrNormalized) else { return nil }
        defaults.set(norm, forKey: storageKey)
        var list = loadCandidates(defaults: defaults).filter { $0 != norm }
        list.insert(norm, at: 0)
        defaults.set(Array(list.prefix(12)), forKey: candidatesKey)
        return norm
    }

    public static func loadCandidates(defaults: UserDefaults = .standard) -> [String] {
        let rawList = defaults.stringArray(forKey: candidatesKey) ?? []
        var out: [String] = []
        for item in rawList {
            if let norm = normalize(item), !out.contains(norm) {
                out.append(norm)
            }
        }
        return out
    }
}

public struct IOSBridgeCommandPayload: Decodable, Equatable {
    public let action: String
    public let title: String?
    public let body: String?
    public let baseUrl: String?
    public let url: String?

    public static func decode(_ rawJson: String) -> IOSBridgeCommandPayload? {
        guard let data = rawJson.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(IOSBridgeCommandPayload.self, from: data)
    }
}

public enum IOSBootstrapBuilder {
    public static let protocolVersion = 1

    public static func bootstrapScriptSource(activeEndpoint: String, candidates: [String] = []) -> String {
        let escapedActive = escapeJs(activeEndpoint)
        var merged = candidates
        if !activeEndpoint.isEmpty && !merged.contains(activeEndpoint) {
            merged.insert(activeEndpoint, at: 0)
        }
        let endpointsJs = merged.enumerated().map { idx, ep in
            let esc = escapeJs(ep)
            return "{ id: \"ios-\(idx)\", label: \"\(esc)\", baseUrl: \"\(esc)\", isDefault: \(idx == 0 ? "true" : "false") }"
        }.joined(separator: ", ")

        return """
        window.__HA_CLIENT_BOOTSTRAP__ = {
          protocolVersion: 1,
          platform: "ios",
          mode: "remote-ui-only",
          capabilities: {
            remoteUiOnly: true,
            canHostLocalDaemon: false,
            supportsNativeNotifications: true,
            supportsClipboardImages: true,
            supportsEndpointSwitcher: true,
            supportsExternalLinks: true
          },
          activeEndpoint: "\(escapedActive)",
          endpoints: [\(endpointsJs)]
        };
        """
    }

    private static func escapeJs(_ raw: String) -> String {
        raw.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
            .replacingOccurrences(of: "\n", with: "\\n")
            .replacingOccurrences(of: "\r", with: "\\r")
            .replacingOccurrences(of: "\u{2028}", with: "\\u2028")
            .replacingOccurrences(of: "\u{2029}", with: "\\u2029")
    }
}
