# Paneport Receiver for Windows

A native alternative to the browser page: it shows the Mac's virtual displays fullscreen on
this PC's monitors with less delay, and remembers which display goes where.

- **Lower delay:** draws straight to the screen with Direct3D 11 (flip model, tearing
  allowed), instead of waiting for a browser's next frame.
- **No page saving or window dragging:** pick the monitors once; it reopens them by itself.
- **Right graphics card:** each window renders on the card its monitor is plugged into.
- **Stays in step with the Mac:** it downloads updates from the Mac it connects to.

## Getting it

- **From the Mac:** open the Mac's address in Edge or Chrome on the PC and click
  "Get the Paneport app for Windows". (Release builds of Paneport include it.)
- **From GitHub Releases:** `PaneportReceiver.exe` on the
  [Releases page](https://github.com/SarwinR/paneport/releases).
- **Build it yourself:** see below.

Windows may warn that the app is from an unknown publisher until releases are code-signed.

## Using it

1. **Find the Mac.** The app looks for Macs running Paneport on your network and lists them;
   click yours. (Or type the address shown on Paneport's **Connect** tab.)
2. **Pair.** On the Mac, open **Connect** > **Pair a Device…** and type the code it shows
   into the app. Pairing happens once; from then on only paired devices can watch, and
   everything between the Mac and the PC is encrypted.
3. **Choose monitors.** Pick a monitor for each Mac display (or "Don't show").
4. **Press Start.** Each display opens fullscreen on its monitor. Press **Esc** on one, or
   **Stop** in the window, to stop.

Choices, the pairing and settings are kept in `%APPDATA%\Paneport\receiver.json`, and a log
in `receiver.log` next to it (also under **Log** in the window).

- **Tray icon:** closing the window keeps the app running in the notification area, so the
  displays keep showing. Click the icon to open the window; right-click it to stop the
  displays or quit.
- **Start automatically:** with "Show the displays as soon as this app opens" ticked, the app
  connects and starts by itself, waiting for the Mac to start streaming if needed.
- **New address:** if the Mac's IP address changes, the app finds it again by its name.
- **Updates:** when the Mac has a newer version of the app, the window offers it. It's
  installed only if the Mac's signature on it checks out.
- **Vsync:** "Wait for each monitor's refresh" removes tearing at the cost of a little delay.
- **Keyboard and mouse:** when the Mac allows control (Connect tab), the PC's mouse and
  keyboard work on the Paneport screens: move onto one and click or type. The Windows keys go
  to the Mac too. Esc then goes to the Mac as well, so **Ctrl+Alt+Esc** leaves; Alt+Tab still
  switches to other PC windows.

While displays are showing, Windows won't turn the monitors off or go to sleep. The delay
figures appear in the window and in the Mac app.

## Building

Install Rust from <https://rustup.rs>, then in this folder:

```
cargo build --release
target\release\PaneportReceiver.exe
```

Testing, formatting and bundling a build into the Mac app are covered in
[CONTRIBUTING.md](../CONTRIBUTING.md).

## How it works

Each display gets three threads. Pointer updates skip the decoder, so the pointer never
waits for video:

```mermaid
flowchart LR
    mac((Mac)) -- "WebSocket, encrypted" --> network[Network thread]
    network -- "encoded frames" --> decoder["Decoder thread<br/>Media Foundation H.264"]
    decoder -- "decoded frames" --> renderer["Render thread<br/>Direct3D 11"]
    network -- "pointer position and image" --> renderer
    renderer --> monitor[Monitor]
```

| File | Role |
|---|---|
| `main.rs`, `ui.rs` | The window (egui): finding the Mac, pairing, monitors, start and stop. |
| `tray.rs`, `log.rs` | The tray icon, and the log. |
| `screen.rs`, `monitors.rs` | The fullscreen window on each chosen monitor (and the input it sends to the Mac), and the monitor list. |
| `input.rs` | Turning Windows keys, clicks and wheel turns into the Mac's input messages. |
| `session.rs` | Per display: WebSocket connection and handshake, clock sync, stats, and the render loop. |
| `decoder.rs` | H.264 with Windows' Media Foundation decoder in low-latency mode. |
| `renderer.rs` | Direct3D 11: NV12 → RGB in a shader, the pointer on top, flip-model presentation. |
| `protocol.rs` | The wire protocol and other pure logic; no Windows APIs, fully unit-tested. |
| `crypto.rs` | Pairing, connection proofs, encryption and signatures (docs/PROTOCOL.md, "Security"). |
| `discovery.rs` | Finding Macs on the network. |
| `api.rs`, `config.rs`, `update.rs` | HTTP to the Mac, saved settings, signed self-update. |

## Current limits

- Decoding runs on the CPU (Windows' decoder is multi-threaded and fast at 1080p). Decoding
  straight into GPU memory (DXVA) is the next step, mainly for 4K streams.
