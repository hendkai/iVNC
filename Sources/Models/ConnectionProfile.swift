import Foundation

struct ConnectionProfile: Sendable {
    var host: String
    var port: UInt16 = 5900
    var password: String
    var viewOnly = false
    var autoReconnect = true
    var rememberPassword = true
    var serviceName: String?
    var serviceType: String = "_rfb._tcp"
    var serviceDomain: String = "local."

    var credentialIdentifier: String {
        if let serviceName { return "bonjour:\(serviceName).\(serviceDomain)".lowercased() }
        return "tcp:\(host.lowercased()):\(port)"
    }
}

enum VNCConnectionState: Equatable, Sendable {
    case disconnected
    case connecting
    case authenticating
    case connected(name: String)
    case failed(String, retryable: Bool)

    var label: String {
        switch self {
        case .disconnected: "Not connected"
        case .connecting: "Connecting…"
        case .authenticating: "Authenticating…"
        case .connected(let name): "Connected to \(name)"
        case .failed(let message, _): message
        }
    }
}
