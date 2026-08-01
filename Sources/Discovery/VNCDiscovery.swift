import Foundation
@preconcurrency import Network

struct DiscoveredVNCServer: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let type: String
    let domain: String

    var credentialIdentifier: String { "bonjour:\(name).\(domain)".lowercased() }
}

@MainActor
final class VNCDiscovery: ObservableObject {
    @Published private(set) var servers: [DiscoveredVNCServer] = []
    @Published private(set) var errorMessage: String?
    private var browser: NWBrowser?

    func start() {
        guard browser == nil else { return }
        let parameters = NWParameters.tcp
        parameters.includePeerToPeer = true
        let browser = NWBrowser(for: .bonjour(type: "_rfb._tcp", domain: nil), using: parameters)
        self.browser = browser
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let discovered = results.compactMap { result -> DiscoveredVNCServer? in
                guard case let .service(name, type, domain, _) = result.endpoint else { return nil }
                return DiscoveredVNCServer(id: "\(name)|\(type)|\(domain)",
                                           name: name, type: type, domain: domain)
            }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
            Task { @MainActor in self?.servers = discovered }
        }
        browser.stateUpdateHandler = { [weak self] state in
            if case .failed(let error) = state {
                Task { @MainActor in self?.errorMessage = error.localizedDescription }
            }
        }
        browser.start(queue: DispatchQueue(label: "de.ivnc.discovery", qos: .userInitiated))
    }

    func stop() {
        browser?.cancel(); browser = nil
        servers = []; errorMessage = nil
    }
}
