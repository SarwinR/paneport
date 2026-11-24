//! One display's stream: the network thread, and the render thread it feeds.
//!
//! network thread ── encoded frames ──▶ decoder thread ── decoded frames ──┐
//!       └──────────── pointer position and image ─────────────────────────┴▶ render thread
//!
//! Every connection starts with the Mac's challenge, which the network thread answers with
//! proof that this PC is paired; after that, everything is encrypted (crate::crypto).

use crate::api::{DisplayInfo, Hello, PointerShapeMessage};
use crate::crypto::{self, SecureChannel, KIND_FRAME, KIND_TEXT};
use crate::decoder;
use crate::monitors::Monitor;
use crate::protocol::{
    average, best_offset, clock_sample, parse_frame, parse_pointer_position, ping, ClockSample, PointerPosition,
    StatsSummary, PROTOCOL_VERSION,
};
use crate::renderer::Renderer;
use crate::screen::{InputLink, Screen};
use base64::Engine as _;
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::Message;

/// A decoder this many frames behind skips to the next keyframe instead of building up delay.
const MAX_DECODER_BACKLOG: usize = 3;
/// How long a read waits before the loop sends pings, stats and keyframe requests.
const READ_TIMEOUT: Duration = Duration::from_millis(4);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);
/// How often the render thread handles window messages when no video arrives.
const IDLE_WAKEUP: Duration = Duration::from_millis(15);

/// Milliseconds since the app started; every local time uses this clock.
pub fn now_ms() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

#[derive(Debug, Clone, Copy)]
pub struct FrameTiming {
    /// Mac host clock, microseconds.
    pub captured_micros: u64,
    pub sent_micros: u64,
    /// Local clock, milliseconds.
    pub arrived_ms: f64,
}

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub is_keyframe: bool,
    pub timing: FrameTiming,
}

/// NV12: a luma plane of `stride` × `height` bytes, then interleaved chroma of `stride` × `height / 2`.
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub data: Vec<u8>,
    pub chroma_offset: usize,
    pub timing: Option<FrameTiming>,
    pub decoded_ms: f64,
}

/// The pointer image, RGBA, with its size and hot spot in stream pixels.
pub struct PointerImage {
    pub rgba: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub width: f32,
    pub height: f32,
    pub hot_x: f32,
    pub hot_y: f32,
}

pub enum RenderEvent {
    Video(DecodedFrame),
    Pointer(PointerPosition),
    PointerImage(PointerImage),
}

/// Measurements for the current second.
#[derive(Default)]
pub struct StatsWindow {
    pub total: Vec<f64>,
    pub encode: Vec<f64>,
    pub network: Vec<f64>,
    pub decode: Vec<f64>,
    pub present: Vec<f64>,
    pub pointer: Vec<f64>,
    pub shown: u32,
    pub bytes: u64,
    pub drops: u32,
}

/// State shared by one display's threads and the window app.
pub struct Shared {
    pub name: String,
    pub stats: Mutex<StatsWindow>,
    /// Mac clock minus local clock, in milliseconds, once known.
    pub clock_offset: Mutex<Option<f64>>,
    /// What the stream is doing, for the window app ("connecting…", "showing").
    pub status: Mutex<String>,
    /// The last second's measurements, for the window app.
    pub latest: Mutex<Option<StatsSummary>>,
    /// The Mac doesn't know this PC (any more); it needs pairing again.
    pub unpaired: AtomicBool,
    /// Set to end the stream; its threads and window close soon after.
    pub stop: AtomicBool,
    /// The Mac lets this PC's keyboard and mouse control it (its "o:" message).
    pub control: AtomicBool,
    /// The stream's size in pixels, from the hello.
    pub stream_size: Mutex<(u32, u32)>,
}

impl Shared {
    fn offset(&self) -> Option<f64> {
        *self.clock_offset.lock().unwrap()
    }

    fn set_status(&self, status: impl Into<String>) {
        *self.status.lock().unwrap() = status.into();
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// What the network thread needs to prove this PC is paired.
#[derive(Clone)]
pub struct Credentials {
    pub device: String,
    pub secret: Vec<u8>,
}

/// A running stream. Dropping it stops the stream.
pub struct Session {
    pub shared: Arc<Shared>,
}

impl Session {
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts showing `display` fullscreen on `monitor`.
pub fn start(
    display: DisplayInfo,
    mac_host: String,
    monitor: Monitor,
    vsync: bool,
    credentials: Credentials,
) -> Session {
    let shared = Arc::new(Shared {
        name: display.name.clone(),
        stats: Mutex::new(StatsWindow::default()),
        clock_offset: Mutex::new(None),
        status: Mutex::new("connecting…".into()),
        latest: Mutex::new(None),
        unpaired: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        control: AtomicBool::new(false),
        stream_size: Mutex::new((display.width, display.height)),
    });
    let (render_tx, render_rx) = mpsc::channel();
    // Keyboard and mouse input, from the screen's window to the network thread.
    let (input_tx, input_rx) = mpsc::channel();

    let link = InputLink { outbox: input_tx, shared: shared.clone() };
    let render_shared = shared.clone();
    let title = format!("Paneport – {}", display.name);
    let _ = thread::Builder::new()
        .name(format!("render: {}", display.name))
        .spawn(move || render_loop(&monitor, &title, link, vsync, render_rx, render_shared));

    let network_shared = shared.clone();
    let _ = thread::Builder::new()
        .name(format!("network: {}", display.name))
        .spawn(move || network_loop(display, mac_host, credentials, network_shared, render_tx, input_rx));
    Session { shared }
}

// MARK: - Rendering

fn render_loop(
    monitor: &Monitor,
    title: &str,
    link: InputLink,
    vsync: bool,
    events: Receiver<RenderEvent>,
    shared: Arc<Shared>,
) {
    let screen = match Screen::open(monitor, title, link) {
        Ok(screen) => screen,
        Err(e) => {
            log!("{}: couldn't open a window on {}: {e}", shared.name, monitor.device);
            shared.set_status(format!("couldn't open a window: {e}"));
            shared.stop.store(true, Ordering::SeqCst);
            return;
        }
    };
    // Declared after `screen`, so it's dropped first: graphics go before their window.
    let mut renderer = match Renderer::new(screen.handle(), vsync) {
        Ok(renderer) => renderer,
        Err(e) => {
            log!("{}: couldn't set up graphics: {e}", shared.name);
            shared.set_status(format!("couldn't set up graphics: {e}"));
            shared.stop.store(true, Ordering::SeqCst);
            return;
        }
    };
    let _ = renderer.present();

    loop {
        screen.pump();
        if shared.stopping() {
            return;
        }
        let first = match events.recv_timeout(IDLE_WAKEUP) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Handle everything that's waiting, then draw once.
        let mut frame_timing = None;
        let mut pointer_micros = None;
        for event in std::iter::once(first).chain(events.try_iter()) {
            match event {
                RenderEvent::Video(frame) => {
                    if let Err(e) = renderer.upload_video(&frame) {
                        log!("{}: couldn't upload a frame: {e}", shared.name);
                        continue;
                    }
                    frame_timing = frame.timing.map(|t| (t, frame.decoded_ms));
                }
                RenderEvent::Pointer(position) => {
                    if position.visible {
                        pointer_micros = Some(position.micros);
                    }
                    renderer.set_pointer(position);
                }
                RenderEvent::PointerImage(image) => {
                    if let Err(e) = renderer.set_pointer_image(&image) {
                        log!("{}: couldn't load the pointer image: {e}", shared.name);
                    }
                }
            }
        }
        if let Err(e) = renderer.present() {
            log!("{}: drawing failed: {e}", shared.name);
            shared.set_status(format!("drawing failed: {e}"));
            shared.stop.store(true, Ordering::SeqCst);
            return;
        }
        record_presentation(&shared, frame_timing, pointer_micros, now_ms());
    }
}

fn record_presentation(
    shared: &Shared,
    frame: Option<(FrameTiming, f64)>,
    pointer_micros: Option<u64>,
    presented_ms: f64,
) {
    let offset = shared.offset();
    let mut stats = shared.stats.lock().unwrap();
    if let Some((timing, decoded_ms)) = frame {
        stats.shown += 1;
        stats.decode.push(decoded_ms - timing.arrived_ms);
        stats.present.push(presented_ms - decoded_ms);
        if let Some(offset) = offset {
            stats.encode.push((timing.sent_micros as f64 - timing.captured_micros as f64) / 1000.0);
            stats.network.push((timing.arrived_ms + offset - timing.sent_micros as f64 / 1000.0).max(0.0));
            stats.total.push(presented_ms + offset - timing.captured_micros as f64 / 1000.0);
        }
    }
    if let (Some(micros), Some(offset)) = (pointer_micros, offset) {
        stats.pointer.push((presented_ms + offset - micros as f64 / 1000.0).max(0.0));
    }
}

// MARK: - Network

enum StreamEnd {
    /// Try again shortly (the Mac restarted, the network dropped).
    Retry(String),
    /// Retrying won't help.
    Stop(String),
    /// The Mac doesn't know this PC.
    Unpaired,
    /// The window app stopped the stream.
    Stopped,
}

fn network_loop(
    display: DisplayInfo,
    mac_host: String,
    credentials: Credentials,
    shared: Arc<Shared>,
    render: Sender<RenderEvent>,
    input: Receiver<String>,
) {
    loop {
        match stream_display(&display, &mac_host, &credentials, &shared, &render, &input) {
            StreamEnd::Retry(reason) => {
                log!("{}: {reason}; reconnecting…", display.name);
                shared.set_status(format!("{reason}; reconnecting…"));
                let until = Instant::now() + RECONNECT_DELAY;
                while Instant::now() < until {
                    if shared.stopping() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            StreamEnd::Stop(reason) => {
                log!("{}: {reason}", display.name);
                shared.set_status(reason);
                shared.stop.store(true, Ordering::SeqCst);
                crate::tray::show_window();
                return;
            }
            StreamEnd::Unpaired => {
                log!("{}: the Mac doesn't know this PC any more", display.name);
                shared.set_status("not paired with the Mac");
                shared.unpaired.store(true, Ordering::SeqCst);
                shared.stop.store(true, Ordering::SeqCst);
                crate::tray::show_window();
                return;
            }
            StreamEnd::Stopped => return,
        }
    }
}

/// Connection-level state for one WebSocket session.
struct Connection {
    /// Set once the Mac accepted this PC's proof; everything after that is encrypted.
    channel: Option<SecureChannel>,
    decoder: Option<Sender<EncodedFrame>>,
    /// Frames sent to the decoder but not yet decoded. Per connection, so a decoder left
    /// over from a dropped connection can't throw the count off.
    decoder_backlog: Arc<AtomicUsize>,
    waiting_for_keyframe: bool,
    clock_samples: Vec<ClockSample>,
    last_rtt: Option<f64>,
}

fn stream_display(
    display: &DisplayInfo,
    host: &str,
    credentials: &Credentials,
    shared: &Arc<Shared>,
    render: &Sender<RenderEvent>,
    input: &Receiver<String>,
) -> StreamEnd {
    shared.set_status("connecting…");
    shared.control.store(false, Ordering::SeqCst); // until the Mac says otherwise
    let mut socket = match connect(host, display.port) {
        Ok(socket) => socket,
        Err(e) => return StreamEnd::Retry(e),
    };
    let (outbox, outgoing) = mpsc::channel::<String>();
    let mut connection = Connection {
        channel: None,
        decoder: None,
        decoder_backlog: Arc::new(AtomicUsize::new(0)),
        waiting_for_keyframe: true,
        clock_samples: Vec::new(),
        last_rtt: None,
    };
    *shared.clock_offset.lock().unwrap() = None;

    let mut pings_sent = 0u32;
    let mut next_ping = 0.0;
    let mut next_stats = f64::MAX;

    loop {
        if shared.stopping() {
            let _ = socket.close(None);
            return StreamEnd::Stopped;
        }
        let result = match socket.read() {
            Ok(Message::Binary(data)) => on_secure_message(&data, shared, &mut connection, render, &outbox),
            Ok(Message::Text(text)) => {
                on_handshake(&text, credentials, shared, &mut connection, render, &outbox, &mut socket)
            }
            Ok(Message::Close(_)) => Err(StreamEnd::Retry("the Mac closed the stream".into())),
            Ok(_) => Ok(()),
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(()),
            Err(e) => Err(StreamEnd::Retry(format!("connection lost ({e})"))),
        };
        if let Err(end) = result {
            return end;
        }
        let Some(channel) = connection.channel.as_mut() else {
            input.try_iter().for_each(drop); // nowhere to send it yet
            continue;
        };

        let now = now_ms();
        if next_stats == f64::MAX {
            // Just authenticated: start clock sync and stats.
            next_ping = now;
            next_stats = now + 1000.0;
        }
        // Clock sync: five quick pings, then one a second.
        if now >= next_ping {
            let _ = outbox.send(ping(now));
            pings_sent += 1;
            next_ping = now + if pings_sent < 5 { 100.0 } else { 1000.0 };
        }
        if now >= next_stats {
            next_stats += 1000.0;
            let summary = take_summary(shared, connection.last_rtt);
            let _ = outbox.send(summary.message());
            *shared.latest.lock().unwrap() = Some(summary);
        }
        for message in outgoing.try_iter().chain(input.try_iter()) {
            let sealed = channel.seal(KIND_TEXT, message.as_bytes());
            if let Err(e) = socket.send(Message::Binary(sealed)) {
                return StreamEnd::Retry(format!("connection lost ({e})"));
            }
        }
    }
}

type Socket = tungstenite::WebSocket<TcpStream>;

fn connect(host: &str, port: u16) -> Result<Socket, String> {
    let address = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("can't resolve {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("can't resolve {host}"))?;
    let stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))
        .map_err(|e| format!("can't connect to {host}:{port} ({e})"))?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?; // send small messages immediately
    let (socket, _) = tungstenite::client(format!("ws://{host}:{port}/"), stream)
        .map_err(|e| format!("WebSocket handshake failed ({e})"))?;
    socket.get_ref().set_read_timeout(Some(READ_TIMEOUT)).map_err(|e| e.to_string())?;
    Ok(socket)
}

/// An encrypted message from the Mac: a video frame or a text message.
fn on_secure_message(
    data: &[u8],
    shared: &Arc<Shared>,
    connection: &mut Connection,
    render: &Sender<RenderEvent>,
    outbox: &Sender<String>,
) -> Result<(), StreamEnd> {
    let Some(channel) = connection.channel.as_mut() else {
        return Err(StreamEnd::Retry("the Mac sent video before the handshake".into()));
    };
    match channel.open(data) {
        Ok((KIND_FRAME, payload)) => on_frame(&payload, shared, connection, outbox),
        Ok((KIND_TEXT, payload)) => on_text(&String::from_utf8_lossy(&payload), shared, connection, render),
        Ok(_) => Ok(()), // a kind added by a later version
        Err(e) => Err(StreamEnd::Retry(format!("a message from the Mac failed its check ({e:?})"))),
    }
}

/// Plain text before encryption starts: the Mac's hello with its challenge, or its refusal.
fn on_handshake(
    text: &str,
    credentials: &Credentials,
    shared: &Arc<Shared>,
    connection: &mut Connection,
    render: &Sender<RenderEvent>,
    outbox: &Sender<String>,
    socket: &mut Socket,
) -> Result<(), StreamEnd> {
    if text.starts_with("x:") {
        return Err(StreamEnd::Unpaired);
    }
    let Some(json) = text.strip_prefix("h:") else { return Ok(()) };
    if connection.channel.is_some() {
        return Err(StreamEnd::Retry("the Mac sent a second hello".into()));
    }
    let hello: Hello =
        serde_json::from_str(json).map_err(|e| StreamEnd::Retry(format!("unreadable hello from the Mac ({e})")))?;
    if hello.protocol != PROTOCOL_VERSION {
        return Err(StreamEnd::Stop(format!(
            "the Mac's Paneport {} uses protocol {}, but this app uses {}. Update this app or the Mac's.",
            hello.app, hello.protocol, PROTOCOL_VERSION
        )));
    }
    let challenge = crypto::from_hex(&hello.challenge)
        .filter(|c| c.len() == 16)
        .ok_or_else(|| StreamEnd::Retry("the Mac's hello had no valid challenge".into()))?;
    let nonce = crypto::random_bytes::<16>();
    let proof = crypto::auth_proof(&credentials.secret, &challenge, &nonce);
    let answer = format!(
        "a:{{\"device\":\"{}\",\"nonce\":\"{}\",\"proof\":\"{}\"}}",
        credentials.device,
        crypto::to_hex(&nonce),
        crypto::to_hex(&proof)
    );
    socket.send(Message::Text(answer)).map_err(|e| StreamEnd::Retry(format!("connection lost ({e})")))?;
    connection.channel = Some(SecureChannel::viewer(&crypto::session_keys(&credentials.secret, &challenge, &nonce)));

    connection.decoder = Some(decoder::spawn(
        hello.width,
        hello.height,
        shared.clone(),
        render.clone(),
        outbox.clone(),
        connection.decoder_backlog.clone(),
    ));
    connection.waiting_for_keyframe = true;
    *shared.stream_size.lock().unwrap() = (hello.width, hello.height);
    shared.set_status("showing");
    Ok(())
}

fn on_frame(
    data: &[u8],
    shared: &Shared,
    connection: &mut Connection,
    outbox: &Sender<String>,
) -> Result<(), StreamEnd> {
    let arrived_ms = now_ms();
    let Some(frame) = parse_frame(data) else { return Ok(()) };
    shared.stats.lock().unwrap().bytes += data.len() as u64;
    let Some(decoder) = &connection.decoder else { return Ok(()) };

    if connection.waiting_for_keyframe && !frame.is_keyframe {
        return Ok(());
    }
    if !frame.is_keyframe && connection.decoder_backlog.load(Ordering::SeqCst) > MAX_DECODER_BACKLOG {
        connection.waiting_for_keyframe = true;
        shared.stats.lock().unwrap().drops += 1;
        let _ = outbox.send("k".to_string());
        return Ok(());
    }
    connection.waiting_for_keyframe = false;

    connection.decoder_backlog.fetch_add(1, Ordering::SeqCst);
    let encoded = EncodedFrame {
        data: frame.payload.to_vec(),
        is_keyframe: frame.is_keyframe,
        timing: FrameTiming { captured_micros: frame.captured_micros, sent_micros: frame.sent_micros, arrived_ms },
    };
    decoder.send(encoded).map_err(|_| StreamEnd::Retry("the decoder stopped".into()))
}

fn on_text(
    text: &str,
    shared: &Arc<Shared>,
    connection: &mut Connection,
    render: &Sender<RenderEvent>,
) -> Result<(), StreamEnd> {
    if text.starts_with("m:") {
        if let Some(position) = parse_pointer_position(text) {
            let _ = render.send(RenderEvent::Pointer(position));
        }
    } else if text.starts_with("q:") {
        if let Some(sample) = clock_sample(text, now_ms()) {
            connection.last_rtt = Some(sample.rtt_ms);
            connection.clock_samples.push(sample);
            if connection.clock_samples.len() > 20 {
                connection.clock_samples.remove(0);
            }
            *shared.clock_offset.lock().unwrap() = best_offset(&connection.clock_samples);
        }
    } else if let Some(json) = text.strip_prefix("o:") {
        let control = serde_json::from_str::<serde_json::Value>(json)
            .ok()
            .and_then(|options| options["control"].as_bool())
            .unwrap_or(false);
        if shared.control.swap(control, Ordering::SeqCst) != control {
            log!(
                "{}: the Mac {} this PC's keyboard and mouse",
                shared.name,
                if control { "accepts" } else { "no longer accepts" }
            );
        }
    } else if text.starts_with("c:") {
        match decode_pointer_image(text) {
            Some(image) => {
                let _ = render.send(RenderEvent::PointerImage(image));
            }
            None => log!("{}: couldn't read the pointer image", shared.name),
        }
    }
    Ok(())
}

fn decode_pointer_image(text: &str) -> Option<PointerImage> {
    let message: PointerShapeMessage = serde_json::from_str(text.strip_prefix("c:")?).ok()?;
    let png_bytes = base64::engine::general_purpose::STANDARD.decode(message.png).ok()?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).ok()?;
    let pixels = &buffer[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::Rgb => pixels.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None, // EXPAND turns palettes into RGB(A)
    };
    Some(PointerImage {
        rgba,
        pixel_width: info.width,
        pixel_height: info.height,
        width: message.w as f32,
        height: message.h as f32,
        hot_x: message.hx as f32,
        hot_y: message.hy as f32,
    })
}

fn take_summary(shared: &Shared, rtt: Option<f64>) -> StatsSummary {
    let window = std::mem::take(&mut *shared.stats.lock().unwrap());
    StatsSummary {
        total: average(&window.total),
        encode: average(&window.encode),
        network: average(&window.network),
        decode: average(&window.decode),
        present: average(&window.present),
        pointer: average(&window.pointer),
        rtt,
        fps: window.shown,
        mbps: window.bytes as f64 * 8.0 / 1_000_000.0,
        drops: window.drops,
    }
}
