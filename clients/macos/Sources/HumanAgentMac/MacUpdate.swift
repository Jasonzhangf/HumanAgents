import Foundation
import CryptoKit

/// macOS App OTA manifest (`latest-macos.json` published next to the OTA zip).
struct MacUpdateManifest: Equatable {
    let version: String
    let build: String
    let zipUrl: String
    let sha256: String
    let notes: String
    let minSystemVersion: String

    static func parse(_ data: Data) -> MacUpdateManifest? {
        guard let raw = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        guard let version = (raw["version"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines), !version.isEmpty,
              let zipUrl = (raw["zipUrl"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines), !zipUrl.isEmpty,
              let sha256 = (raw["sha256"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
              isHexSHA256(sha256) else {
            return nil
        }
        let build: String
        if let b = raw["build"] as? String {
            build = b
        } else if let n = raw["build"] as? NSNumber {
            build = n.stringValue
        } else {
            build = ""
        }
        let notes = raw["notes"] as? String ?? ""
        let minSystem = raw["minSystemVersion"] as? String ?? "13.0"
        return MacUpdateManifest(
            version: version,
            build: build,
            zipUrl: zipUrl,
            sha256: sha256,
            notes: notes,
            minSystemVersion: minSystem
        )
    }

    static func isHexSHA256(_ value: String) -> Bool {
        value.count == 64 && value.allSatisfy { $0.isNumber || ("a"..."f").contains($0) }
    }

    /// Resolves a manifest `zipUrl` (`/updates/...`, absolute URL, or bare filename) against the endpoint.
    static func resolveZipURL(_ zipUrl: String, endpoint: String) -> URL? {
        if zipUrl.hasPrefix("http://") || zipUrl.hasPrefix("https://") {
            return URL(string: zipUrl)
        }
        let base = endpoint.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        if zipUrl.hasPrefix("/") {
            return URL(string: base + zipUrl)
        }
        return URL(string: base + "/" + zipUrl)
    }
}

enum SemanticVersionRules {
    /// Numeric component-wise comparison: returns -1, 0 or 1.
    static func compare(_ lhs: String, _ rhs: String) -> Int {
        let l = lhs.split(separator: ".").map { Int($0) }
        let r = rhs.split(separator: ".").map { Int($0) }
        let count = max(l.count, r.count)
        for i in 0..<count {
            let lv = i < l.count ? (l[i] ?? 0) : 0
            let rv = i < r.count ? (r[i] ?? 0) : 0
            if lv != rv { return lv < rv ? -1 : 1 }
        }
        return 0
    }

    static func isUpdateAvailable(currentVersion: String, currentBuild: String, candidate: MacUpdateManifest) -> Bool {
        let cmp = compare(candidate.version, currentVersion)
        if cmp != 0 { return cmp > 0 }
        let current = Int(currentBuild) ?? 0
        let next = Int(candidate.build) ?? 0
        return next > current
    }

    /// Parses `13.0` / `13.0.1` into a comparable tuple.
    static func versionTuple(_ raw: String) -> (Int, Int, Int)? {
        let parts = raw.split(separator: ".").map { Int($0) }
        guard !parts.isEmpty, parts.allSatisfy({ $0 != nil }) else { return nil }
        let major = parts[0] ?? 0
        let minor = parts.count > 1 ? (parts[1] ?? 0) : 0
        let patch = parts.count > 2 ? (parts[2] ?? 0) : 0
        return (major, minor, patch)
    }

    static func isSystemCompatible(current: (Int, Int, Int), minimum: String) -> Bool {
        guard let min = versionTuple(minimum) else { return true }
        if current.0 != min.0 { return current.0 > min.0 }
        if current.1 != min.1 { return current.1 > min.1 }
        return current.2 >= min.2
    }
}

enum UpdateError: Error, Equatable {
    case manifestUnavailable
    case invalidManifest
    case unsupportedSystem(String)
    case downloadFailed(String)
    case checksumMismatch(expected: String, actual: String)
    case unzipFailed(String)
    case appBundleMissing
    case signatureInvalid(String)
    case identifierMismatch(expected: String, actual: String)
    case teamMismatch(expected: String, actual: String)
    case versionMismatch(expected: String, actual: String)
    case backupFailed(String)
    case replaceFailed(String)
    case ioFailed(String)

    var message: String {
        switch self {
        case .manifestUnavailable: return "无法获取更新清单（节点与本机更新目录都不可用）"
        case .invalidManifest: return "更新清单格式无效"
        case .unsupportedSystem(let min): return "当前系统版本低于新版本要求的最低系统版本 \(min)"
        case .downloadFailed(let reason): return "下载更新包失败：\(reason)"
        case .checksumMismatch(let e, let a): return "更新包 SHA-256 校验失败（期望 \(e)，实际 \(a)）"
        case .unzipFailed(let reason): return "解压更新包失败：\(reason)"
        case .appBundleMissing: return "更新包中没有 HumanAgent.app"
        case .signatureInvalid(let reason): return "更新包签名校验失败：\(reason)"
        case .identifierMismatch(let e, let a): return "更新包 Bundle ID 不匹配（期望 \(e)，实际 \(a)）"
        case .teamMismatch(let e, let a): return "更新包签名 Team 不匹配（期望 \(e)，实际 \(a)）"
        case .versionMismatch(let e, let a): return "更新包版本不匹配（期望 \(e)，实际 \(a)）"
        case .backupFailed(let reason): return "备份当前版本（LKG）失败：\(reason)"
        case .replaceFailed(let reason): return "替换应用失败：\(reason)"
        case .ioFailed(let reason): return "文件操作失败：\(reason)"
        }
    }
}

enum SHA256Verifier {
    static func sha256Hex(ofFileAt url: URL) throws -> String {
        var hasher = SHA256()
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        while true {
            let chunk = try handle.read(upToCount: 1 << 20) ?? Data()
            if chunk.isEmpty { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }
}

/// Parsed `codesign -dv --verbose=4` metadata.
struct CodeSignInfo: Equatable {
    let identifier: String?
    let teamId: String?
    let authorities: [String]
    let isAdHoc: Bool
}

enum CodeSignatureRules {
    static func parse(_ output: String) -> CodeSignInfo {
        var identifier: String?
        var teamId: String?
        var authorities: [String] = []
        var isAdHoc = false
        for line in output.split(separator: "\n") {
            let text = line.trimmingCharacters(in: .whitespaces)
            if text.hasPrefix("Identifier=") {
                identifier = String(text.dropFirst("Identifier=".count))
            } else if text.hasPrefix("TeamIdentifier=") {
                teamId = String(text.dropFirst("TeamIdentifier=".count))
            } else if text.hasPrefix("Authority=") {
                authorities.append(String(text.dropFirst("Authority=".count)))
            } else if text.lowercased().contains("signature=adhoc") {
                isAdHoc = true
            }
        }
        return CodeSignInfo(identifier: identifier, teamId: teamId, authorities: authorities, isAdHoc: isAdHoc)
    }

    static func validate(info: CodeSignInfo, expectedIdentifier: String, expectedTeamId: String) -> UpdateError? {
        if info.isAdHoc { return .signatureInvalid("ad-hoc signature is forbidden") }
        guard let id = info.identifier, !id.isEmpty else { return .identifierMismatch(expected: expectedIdentifier, actual: "<missing>") }
        guard id == expectedIdentifier else { return .identifierMismatch(expected: expectedIdentifier, actual: id) }
        guard let team = info.teamId, !team.isEmpty, team != "not set" else { return .teamMismatch(expected: expectedTeamId, actual: "<missing>") }
        guard team == expectedTeamId else { return .teamMismatch(expected: expectedTeamId, actual: team) }
        guard info.authorities.contains(where: { $0.contains("Apple Development") || $0.contains("Developer ID Application") || $0.contains("Apple Distribution") }) else {
            return .signatureInvalid("missing Apple signing authority chain")
        }
        return nil
    }
}

/// Pure planning helpers for staging/installing a downloaded update.
enum MacUpdatePlanner {
    static let bundleIdentifier = "ai.humanagent.mac"
    static let minSystemVersionDefault = "13.0"

    static func shouldOfferUpdate(
        manifest: MacUpdateManifest,
        currentVersion: String,
        currentBuild: String,
        currentSystemVersion: (Int, Int, Int)
    ) -> UpdateError? {
        guard SemanticVersionRules.isSystemCompatible(current: currentSystemVersion, minimum: manifest.minSystemVersion) else {
            return .unsupportedSystem(manifest.minSystemVersion)
        }
        return nil
    }

    static func updateAvailable(manifest: MacUpdateManifest, currentVersion: String, currentBuild: String) -> Bool {
        SemanticVersionRules.isUpdateAvailable(currentVersion: currentVersion, currentBuild: currentBuild, candidate: manifest)
    }
}