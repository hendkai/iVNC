import SwiftUI

struct ContentView: View {
    @StateObject private var session = VNCSession()
    @StateObject private var discovery = VNCDiscovery()
    @State private var host = ""
    @State private var port = "5900"
    @State private var password = ""
    @State private var viewOnly = false
    @State private var autoReconnect = true
    @State private var rememberPassword = true
    @State private var selectedServer: DiscoveredVNCServer?

    var body: some View {
        NavigationSplitView {
            Form {
                Section("Nearby Macs") {
                    if discovery.servers.isEmpty {
                        HStack { ProgressView(); Text("Searching for Screen Sharing…") }
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(discovery.servers) { server in
                            Button {
                                selectedServer = server
                                host = server.name
                                password = CredentialStore.password(for: server.credentialIdentifier) ?? ""
                            } label: {
                                HStack {
                                    Label(server.name, systemImage: "desktopcomputer")
                                    Spacer()
                                    if selectedServer?.id == server.id {
                                        Image(systemName: "checkmark")
                                    }
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    if let message = discovery.errorMessage {
                        Text(message).foregroundStyle(.red)
                    }
                }
                Section("Connection") {
                    TextField("Mac hostname or IP", text: $host)
                        .textContentType(.URL)
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        #endif
                        .onChange(of: host) { _, value in
                            if value != selectedServer?.name { selectedServer = nil }
                        }
                    TextField("Port", text: $port)
                    SecureField("VNC password", text: $password)
                    Toggle("View only", isOn: $viewOnly)
                    Toggle("Reconnect automatically", isOn: $autoReconnect)
                    Toggle("Remember password in Keychain", isOn: $rememberPassword)
                }
                Section {
                    if isActive {
                        Button("Disconnect", role: .destructive) { session.disconnect() }
                    } else {
                        Button("Connect") {
                            var profile = ConnectionProfile(host: host.trimmingCharacters(in: .whitespaces),
                                port: UInt16(port) ?? 5900, password: password,
                                viewOnly: viewOnly, autoReconnect: autoReconnect,
                                rememberPassword: rememberPassword)
                            if let selectedServer {
                                profile.serviceName = selectedServer.name
                                profile.serviceType = selectedServer.type
                                profile.serviceDomain = selectedServer.domain
                            }
                            session.connect(profile)
                        }
                        .disabled(host.trimmingCharacters(in: .whitespaces).isEmpty)
                    }
                }
                if isConnected && !viewOnly {
                    Section("Clipboard") {
                        Button("Send clipboard to Mac") { session.sendLocalClipboard() }
                    }
                }
                Section("Status") {
                    Label(session.state.label, systemImage: statusIcon)
                        .foregroundStyle(statusColor)
                    if let error = session.credentialError {
                        Text("Keychain: \(error)").foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle("iVNC")
            .onAppear { discovery.start() }
            .onDisappear { discovery.stop() }
            #if os(macOS)
            .navigationSplitViewColumnWidth(min: 260, ideal: 300, max: 360)
            #endif
        } detail: {
            RemoteView(session: session)
        }
    }

    private var isActive: Bool {
        switch session.state { case .connecting, .authenticating, .connected: true; default: false }
    }
    private var isConnected: Bool {
        if case .connected = session.state { true } else { false }
    }
    private var statusIcon: String {
        switch session.state {
        case .connected: "checkmark.circle.fill"
        case .failed: "exclamationmark.triangle.fill"
        case .connecting, .authenticating: "network"
        case .disconnected: "circle"
        }
    }
    private var statusColor: Color {
        switch session.state { case .connected: .green; case .failed: .red; default: .secondary }
    }
}
