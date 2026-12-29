import Foundation

/// Periodically probes the active endpoint (`/api/health` + `/api/approvals/inbox`) and reports
/// connection state, pending approval count and edge transitions to the menu bar shell.
final class DaemonMonitor {
    private let interval: TimeInterval
    private var endpoint: String
    private var timer: Timer?
    private var isPolling = false
    private var lastConnection: DaemonConnectionState = .unknown

    /// Called on the main queue after every poll with (connection, pendingCount).
    var onStatus: ((DaemonConnectionState, Int) -> Void)?
    /// Called on the main queue only when the connection state flips online<->offline.
    var onTransition: ((DaemonTransition) -> Void)?

    init(endpoint: String = DaemonRules.defaultLocalEndpoint, interval: TimeInterval = 5) {
        self.endpoint = endpoint
        self.interval = interval
    }

    func start() {
        stop()
        let timer = Timer(timeInterval: interval, repeats: true) { [weak self] _ in
            self?.poll()
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        poll()
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }

    func setEndpoint(_ endpoint: String) {
        self.endpoint = endpoint
        isPolling = false
        lastConnection = .unknown
        poll()
    }

    func poll() {
        guard !isPolling else { return }
        isPolling = true
        let endpoint = self.endpoint
        Self.fetchHealth(endpoint: endpoint) { [weak self] healthy in
            guard let self else { return }
            guard healthy else {
                DispatchQueue.main.async {
                    self.isPolling = false
                    self.apply(online: false, pending: 0)
                }
                return
            }
            Self.fetchPendingApprovals(endpoint: endpoint) { [weak self] pending in
                guard let self else { return }
                DispatchQueue.main.async {
                    self.isPolling = false
                    self.apply(online: true, pending: pending ?? 0)
                }
            }
        }
    }

    private func apply(online: Bool, pending: Int) {
        let next: DaemonConnectionState = online ? .online : .offline
        let transition = DaemonTransitionRules.transition(from: lastConnection, to: next)
        lastConnection = next
        onStatus?(next, pending)
        if transition != .none {
            onTransition?(transition)
        }
    }

    static func fetchHealth(endpoint: String, timeout: TimeInterval = 1.2, completion: @escaping (Bool) -> Void) {
        let base = endpoint.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard let url = URL(string: base + "/api/health") else {
            completion(false)
            return
        }
        var request = URLRequest(url: url)
        request.timeoutInterval = timeout
        request.cachePolicy = .reloadIgnoringLocalAndRemoteCacheData
        URLSession.shared.dataTask(with: request) { data, response, _ in
            guard let http = response as? HTTPURLResponse, http.statusCode == 200, let data,
                  let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  (object["ok"] as? Bool) == true else {
                completion(false)
                return
            }
            completion(true)
        }.resume()
    }

    static func fetchPendingApprovals(endpoint: String, timeout: TimeInterval = 1.2, completion: @escaping (Int?) -> Void) {
        let base = endpoint.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard let url = URL(string: base + "/api/approvals/inbox") else {
            completion(nil)
            return
        }
        var request = URLRequest(url: url)
        request.timeoutInterval = timeout
        request.cachePolicy = .reloadIgnoringLocalAndRemoteCacheData
        URLSession.shared.dataTask(with: request) { data, response, _ in
            guard let http = response as? HTTPURLResponse, http.statusCode == 200, let data,
                  let snapshot = ApprovalInboxSnapshot.parse(data) else {
                completion(nil)
                return
            }
            completion(snapshot.pendingCount)
        }.resume()
    }
}