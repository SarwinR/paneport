import AppKit
import SwiftUI

/// How to connect a PC, paired devices, pointer behaviour, and app options.
struct ConnectTab: View {
    @EnvironmentObject private var engine: StreamEngine

    var body: some View {
        Form {
            addressSection
            devicesSection
            pointerSection
            controlSection
            optionsSection
        }
        .formStyle(.grouped)
    }

    private var addressSection: some View {
        Section("Open on your PC") {
            let urls = engine.receiverURLs
            if urls.isEmpty {
                Text("No network connection found. Connect the Mac to the same network as the PC.")
                    .foregroundStyle(.secondary)
            }
            ForEach(urls, id: \.self) { url in
                HStack {
                    Text(url).font(.body.monospaced()).textSelection(.enabled)
                    Spacer()
                    Button("Copy") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(url, forType: .string)
                    }
                }
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("1. On the PC, open the address above in Edge or Chrome, or enter it in the Paneport app.")
                Text("2. Pair it once: click Pair a Device below and type the code on the PC.")
                Text("3. In a browser, save the page (Ctrl+S, “Webpage, HTML Only”) and open the saved file from "
                     + "then on. Put a window on each PC monitor and click the display it should show.")
                Text("Use wired connections on both computers for the lowest delay.").foregroundStyle(.secondary)
            }
            .font(.callout)
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var devicesSection: some View {
        Section("Paired devices") {
            if engine.pairedDevices.isEmpty {
                caption("No devices yet. Only paired devices can connect, and everything they receive is "
                        + "encrypted. Pair each PC or browser once.")
            }
            ForEach(engine.pairedDevices) { device in
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(device.name)
                        Text(Self.describe(device)).font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button("Remove") { engine.removeDevice(device.id) }
                        .help("Unpair this device and disconnect it now")
                }
            }
            if let code = engine.pairingCode {
                PairingCodeView(code: code, onCancel: { engine.cancelPairing() }, onRenew: { engine.startPairing() })
            } else {
                Button("Pair a Device…") { engine.startPairing() }
            }
        }
    }

    private static func describe(_ device: PairedDevice) -> String {
        var text = "Paired \(device.pairedAt.formatted(date: .abbreviated, time: .omitted))"
        if let lastSeen = device.lastSeen {
            text += " · last connected \(lastSeen.formatted(.relative(presentation: .named)))"
        }
        return text
    }

    private var pointerSection: some View {
        Section("Mouse pointer") {
            Picker("Pointer", selection: $engine.settings.bakeCursor) {
                Text("Drawn on the PC (faster)").tag(false)
                Text("Inside the video").tag(true)
            }
            .pickerStyle(.radioGroup)
            caption(engine.settings.bakeCursor
                    ? "The pointer is part of the picture, so it moves with the video's delay and can briefly "
                        + "show on two screens when you cross between them."
                    : "The Mac sends the pointer's position the moment it moves and the PC draws it on top, so it "
                        + "has only a few milliseconds of delay and never shows on two screens. Windows you drag "
                        + "trail it slightly, and some apps' custom pointers show as a standard one.")
            Toggle("Hide the pointer while typing", isOn: $engine.settings.hidePointerWhileTyping)
                .disabled(engine.settings.bakeCursor)
            caption("Like macOS: the pointer disappears when you type and comes back when the mouse moves.")
            if engine.needsRestart {
                Text("Press Apply Changes for pointer changes to take effect.")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }
        }
    }

    private var controlSection: some View {
        Section("Control") {
            Toggle("Let paired PCs use their keyboard and mouse on these screens",
                   isOn: $engine.settings.allowControl)
            caption("Handy when the PC's keyboard is the closest one. Move the PC's mouse onto a Paneport "
                    + "screen and type: the Mac receives it, as from a keyboard plugged into it.")
            Toggle("The PC's Ctrl key acts as ⌘ Command", isOn: $engine.settings.ctrlActsAsCommand)
                .disabled(!engine.settings.allowControl)
            caption("So Ctrl+C copies and Ctrl+V pastes. The Windows key then acts as Control.")
            if engine.settings.allowControl && !engine.hasInputPermission {
                HStack {
                    Text("macOS needs to allow Paneport in Privacy & Security > Accessibility.")
                        .font(.caption)
                        .foregroundStyle(.orange)
                    Button("Open Settings") { InputInjector.openPermissionSettings() }
                }
            }
        }
        .task(id: engine.settings.allowControl) {
            await engine.watchInputPermission()
        }
    }

    private var optionsSection: some View {
        Section("Options") {
            TextField("Web page port", value: $engine.settings.basePort, format: .number.grouping(.never))
                .disabled(engine.isRunning)
            caption("Between \(AppSettings.portRange.lowerBound) and \(AppSettings.portRange.upperBound). "
                    + "Displays stream on the next ports up (\(engine.settings.streamPort(forIndex: 0)), "
                    + "\(engine.settings.streamPort(forIndex: 1)), …). Allow incoming connections if the Mac firewall asks.")
            Toggle("Start streaming when the app opens", isOn: $engine.settings.startOnLaunch)
        }
    }

    private func caption(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// The one-time pairing code, with the time left to enter it.
struct PairingCodeView: View {
    let code: DeviceRegistry.PairingCode
    let onCancel: () -> Void
    let onRenew: () -> Void

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let remaining = Int(code.expires.timeIntervalSince(context.date).rounded(.up))
            if remaining > 0 {
                VStack(alignment: .leading, spacing: 8) {
                    Text(code.code)
                        .font(.system(size: 26, weight: .semibold, design: .monospaced))
                        .textSelection(.enabled)
                    Text("Enter this code on the PC within \(remaining / 60):\(String(format: "%02d", remaining % 60)). "
                         + "It works once.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Button("Cancel") { onCancel() }
                }
                .padding(.vertical, 4)
            } else {
                HStack {
                    Text("The code expired.").foregroundStyle(.secondary)
                    Spacer()
                    Button("New Code") { onRenew() }
                }
            }
        }
    }
}
