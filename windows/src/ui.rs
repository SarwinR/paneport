//! The app's window: find the Mac, pair with it, choose which display goes on which monitor,
//! then start and stop showing them. Network requests run on background threads and report
//! back through `Event`s, so the window never freezes. Closing the window hides it in the tray.

use crate::api::{DisplayInfo, MacClient, MacError, VersionInfo};
use crate::config::{Assignment, Config, Pairing};
use crate::discovery::{self, FoundMac};
use crate::monitors::{self, Monitor};
use crate::protocol::PROTOCOL_VERSION;
use crate::screen::LEAVE_REQUESTED;
use crate::session::{self, Credentials, Session};
use crate::{crypto, tray, update};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};

/// How often the display list is fetched again while nothing is showing, so changes made on
/// the Mac (more displays, new names) appear here.
const REFRESH_EVERY: Duration = Duration::from_secs(3);
/// How long a search for Macs waits for answers, and how often it may repeat by itself.
const SEARCH_WAIT: Duration = Duration::from_millis(1200);
const SEARCH_AGAIN_AFTER: Duration = Duration::from_secs(10);
const WARNING: egui::Color32 = egui::Color32::from_rgb(255, 190, 90);
const GOOD: egui::Color32 = egui::Color32::from_rgb(120, 210, 140);

/// What the Mac said the last time it was asked.
struct MacInfo {
    address: String,
    version: VersionInfo,
    displays: Vec<DisplayInfo>,
}

enum Event {
    Probed { address: String, result: Result<(VersionInfo, Vec<DisplayInfo>), MacError> },
    Paired(Result<Pairing, String>),
    UpdateFailed(String),
    Found(Result<Vec<FoundMac>, String>),
}

pub struct ReceiverApp {
    config: Config,
    /// The address field, which only takes effect on Connect.
    address: String,
    code: String,
    device_name: String,
    mac: Option<MacInfo>,
    problem: Option<String>,
    probing: bool,
    last_probe: Option<Instant>,
    pairing: bool,
    pairing_error: Option<String>,
    updating: bool,
    update_error: Option<String>,
    monitors: Vec<Monitor>,
    sessions: Vec<Session>,
    /// A message about the last run of the displays, shown until the next Start.
    notice: Option<String>,
    /// Start showing the displays as soon as the Mac is ready (the autostart setting).
    autostart_pending: bool,
    searching: bool,
    last_search: Option<Instant>,
    /// Macs that answered the last search.
    found: Vec<FoundMac>,
    tray: Option<tray::Tray>,
    window_known: bool,
    events: Sender<Event>,
    inbox: Receiver<Event>,
    ctx: egui::Context,
}

impl ReceiverApp {
    pub fn new(ctx: egui::Context) -> ReceiverApp {
        let config = Config::load();
        let (events, inbox) = mpsc::channel();
        let mut app = ReceiverApp {
            address: config.host.clone().unwrap_or_default(),
            device_name: config.device_name(),
            autostart_pending: config.autostart,
            config,
            code: String::new(),
            mac: None,
            problem: None,
            probing: false,
            last_probe: None,
            pairing: false,
            pairing_error: None,
            updating: false,
            update_error: None,
            monitors: monitors::list(),
            sessions: Vec::new(),
            notice: None,
            searching: false,
            last_search: None,
            found: Vec::new(),
            tray: None,
            window_known: false,
            events,
            inbox,
            ctx: ctx.clone(),
        };
        app.tray = match tray::create(move || {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.request_repaint();
        }) {
            Ok(tray) => Some(tray),
            Err(e) => {
                log!("Couldn't add the tray icon: {e}");
                None
            }
        };
        if app.config.host.is_some() {
            app.probe();
        } else {
            app.search();
        }
        app
    }

    /// Looks for Macs running Paneport on the local network (in the background).
    fn search(&mut self) {
        if self.searching {
            return;
        }
        self.searching = true;
        self.last_search = Some(Instant::now());
        let (events, ctx) = (self.events.clone(), self.ctx.clone());
        thread::spawn(move || {
            let _ = events.send(Event::Found(discovery::search(SEARCH_WAIT).map_err(|e| e.to_string())));
            ctx.request_repaint();
        });
    }

    fn choose_found(&mut self, mac: &FoundMac) {
        self.address = mac.address.clone();
        self.connect();
    }

    /// The Mac we were using answered a search from a new address (its IP address changed):
    /// move there, pairing included.
    fn follow_moved_mac(&mut self) {
        let (Some(name), Some(old)) = (self.config.mac_name.clone(), self.config.host.clone()) else { return };
        let Some(moved) = self.found.iter().find(|m| m.name == name && Config::key(&m.address) != Config::key(&old))
        else {
            return;
        };
        log!("{name} moved from {old} to {}", moved.address);
        if let Some(mut pairing) = self.config.pairing(&old).cloned() {
            self.config.forget_pairing(&old);
            pairing.host = Config::key(&moved.address);
            self.config.set_pairing(pairing);
        }
        self.address = moved.address.clone();
        self.connect();
    }

    // MARK: - Talking to the Mac

    /// Asks the Mac (in the background) for its version and display list.
    fn probe(&mut self) {
        let Some(address) = self.config.host.clone() else { return };
        if self.probing {
            return;
        }
        self.probing = true;
        self.last_probe = Some(Instant::now());
        let (events, ctx) = (self.events.clone(), self.ctx.clone());
        thread::spawn(move || {
            let mac = MacClient::new(&address);
            let result = mac.version().and_then(|version| Ok((version, mac.displays()?)));
            let _ = events.send(Event::Probed { address, result });
            ctx.request_repaint();
        });
    }

    fn connect(&mut self) {
        let address = self.address.trim().to_string();
        if address.is_empty() {
            return;
        }
        self.config.mac_name =
            self.found.iter().find(|m| Config::key(&m.address) == Config::key(&address)).map(|m| m.name.clone());
        self.config.host = Some(address);
        self.config.save();
        self.mac = None;
        self.problem = None;
        self.pairing_error = None;
        self.probe();
    }

    fn pair(&mut self) {
        let Some(address) = self.config.host.clone() else { return };
        self.pairing = true;
        self.pairing_error = None;
        self.config.device_name = Some(self.device_name.trim().to_string()).filter(|n| !n.is_empty());
        self.config.save();
        let (code, name) = (self.code.clone(), self.config.device_name());
        let (events, ctx) = (self.events.clone(), self.ctx.clone());
        thread::spawn(move || {
            let _ = events.send(Event::Paired(MacClient::new(&address).pair(&code, &name)));
            ctx.request_repaint();
        });
    }

    fn install_update(&mut self) {
        let Some(mac) = &self.mac else { return };
        let Some(download) = update::available(&mac.version).cloned() else { return };
        let Some(pairing) = self.config.pairing(&mac.address).cloned() else { return };
        self.updating = true;
        self.update_error = None;
        let address = mac.address.clone();
        let (events, ctx) = (self.events.clone(), self.ctx.clone());
        thread::spawn(move || {
            // Only returns when the update failed; otherwise the new version starts.
            if let Err(e) = update::install(&MacClient::new(&address), &download, &pairing) {
                let _ = events.send(Event::UpdateFailed(e));
                ctx.request_repaint();
            }
        });
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.inbox.try_recv() {
            match event {
                Event::Probed { address, result } => {
                    self.probing = false;
                    if Some(&address) != self.config.host.as_ref() {
                        continue; // the address changed meanwhile
                    }
                    self.monitors = monitors::list();
                    match result {
                        Ok((version, displays)) => {
                            self.problem = None;
                            self.mac = Some(MacInfo { address, version, displays });
                            if self.autostart_pending {
                                self.try_autostart();
                            }
                        }
                        Err(e) => {
                            let searched_lately = self.last_search.is_some_and(|at| at.elapsed() < SEARCH_AGAIN_AFTER);
                            if !searched_lately {
                                self.search(); // maybe the Mac's address changed
                            }
                            self.problem = Some(match e {
                                MacError::NotStreaming => {
                                    "Nothing answers at that address. Is Paneport running on the Mac?".into()
                                }
                                other => format!("Can't reach the Mac: {other}"),
                            });
                            self.mac = None;
                        }
                    }
                }
                Event::Paired(result) => {
                    self.pairing = false;
                    match result {
                        Ok(pairing) => {
                            log!("Paired with the Mac at {}", pairing.host);
                            self.config.set_pairing(pairing);
                            self.config.save();
                            self.code.clear();
                        }
                        Err(e) => self.pairing_error = Some(e),
                    }
                }
                Event::Found(result) => {
                    self.searching = false;
                    match result {
                        Ok(found) => {
                            self.found = found;
                            if self.problem.is_some() {
                                self.follow_moved_mac();
                            }
                        }
                        Err(e) => log!("Couldn't search for Macs: {e}"),
                    }
                }
                Event::UpdateFailed(e) => {
                    log!("Update failed: {e}");
                    self.updating = false;
                    self.update_error = Some(e);
                }
            }
        }
    }

    // MARK: - Showing displays

    fn credentials(&self) -> Option<Credentials> {
        let pairing = self.config.pairing(&self.mac.as_ref()?.address)?;
        Some(Credentials { device: pairing.device.clone(), secret: crypto::from_hex(&pairing.secret)? })
    }

    /// The chosen displays whose monitors are connected.
    fn chosen(&self) -> Vec<(DisplayInfo, Monitor)> {
        let Some(mac) = &self.mac else { return Vec::new() };
        mac.displays
            .iter()
            .filter_map(|display| {
                let assignment = self.config.assignments.iter().find(|a| a.display == display.name)?;
                let monitor = self.monitors.iter().find(|m| m.device == assignment.monitor)?;
                Some((display.clone(), monitor.clone()))
            })
            .collect()
    }

    fn start(&mut self) {
        let (Some(mac), Some(credentials)) = (&self.mac, self.credentials()) else { return };
        let host = MacClient::new(&mac.address).host().to_string();
        self.notice = None;
        self.sessions = self
            .chosen()
            .into_iter()
            .map(|(display, monitor)| {
                log!("Showing \"{}\" on {}", display.name, monitor.device);
                session::start(display, host.clone(), monitor, self.config.vsync, credentials.clone())
            })
            .collect();
        if !self.sessions.is_empty() {
            keep_displays_on(true);
        }
    }

    fn stop(&mut self) {
        self.sessions.clear(); // dropping a session stops it
        keep_displays_on(false);
        self.last_probe = None; // refresh the display list right away
    }

    fn try_autostart(&mut self) {
        let ready = self.mac.as_ref().is_some_and(|m| m.version.protocol_version == PROTOCOL_VERSION);
        if !ready || self.credentials().is_none() {
            self.autostart_pending = false; // needs the user: pairing or an update
            return;
        }
        if !self.chosen().is_empty() {
            self.autostart_pending = false;
            self.start();
        }
        // Otherwise the Mac isn't streaming yet; try again after the next refresh.
    }

    /// Reacts to the streams: Esc on a screen, the Mac forgetting this PC, or every stream ending.
    fn watch_sessions(&mut self) {
        if LEAVE_REQUESTED.swap(false, Ordering::SeqCst) && !self.sessions.is_empty() {
            self.stop();
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if self.sessions.iter().any(|s| s.shared.unpaired.load(Ordering::SeqCst)) {
            if let Some(mac) = &self.mac {
                let address = mac.address.clone();
                self.config.forget_pairing(&address);
                self.config.save();
            }
            self.stop();
            self.notice = Some("The Mac no longer knows this PC (it was removed there). Pair it again.".into());
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if !self.sessions.is_empty() && self.sessions.iter().all(|s| s.shared.stop.load(Ordering::SeqCst)) {
            let reasons: Vec<String> = self
                .sessions
                .iter()
                .map(|s| format!("{}: {}", s.shared.name, s.shared.status.lock().unwrap()))
                .collect();
            self.stop();
            self.notice = Some(reasons.join("\n"));
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    // MARK: - Drawing

    fn address_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Mac address");
            let field = ui
                .add(egui::TextEdit::singleline(&mut self.address).hint_text("192.168.1.20:8080").desired_width(190.0));
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.add_enabled(self.sessions.is_empty(), egui::Button::new("Connect")).clicked() || entered {
                self.connect();
            }
            if self.probing && self.mac.is_none() {
                ui.spinner();
            }
        });
        ui.small("Shown on the Mac in Paneport → Connect.");
        if let Some(problem) = &self.problem {
            ui.colored_label(WARNING, problem);
        }

        // Macs found on the network; one click connects.
        let current = self.config.host.as_deref().map(Config::key);
        let others: Vec<FoundMac> =
            self.found.iter().filter(|m| Some(Config::key(&m.address)) != current).cloned().collect();
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            if self.searching {
                ui.spinner();
                ui.small("Looking for Macs running Paneport…");
            } else {
                if !others.is_empty() {
                    ui.small("Found on this network:");
                }
                for mac in &others {
                    let enabled = self.sessions.is_empty();
                    if ui.add_enabled(enabled, egui::Button::new(format!("{} · {}", mac.name, mac.address))).clicked()
                    {
                        chosen = Some(mac.clone());
                    }
                }
                if ui.small_button("Search the network").clicked() {
                    self.search();
                }
            }
        });
        if !self.searching && self.found.is_empty() && self.last_search.is_some() && self.mac.is_none() {
            ui.small(
                "No Mac answered. Check that Paneport is running and both are on the same network, \
                 or type the address.",
            );
        }
        if let Some(mac) = chosen {
            self.choose_found(&mac);
        }
    }

    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let Some(mac) = &self.mac else { return };
        let incompatible = mac.version.protocol_version != PROTOCOL_VERSION;
        let Some(download) = update::available(&mac.version) else {
            if incompatible {
                ui.colored_label(
                    WARNING,
                    format!(
                        "The Mac's Paneport {} doesn't match this app (version {}). Update Paneport on the Mac.",
                        mac.version.app_version,
                        update::OUR_VERSION
                    ),
                );
            }
            return;
        };
        let paired = self.config.pairing(&mac.address).is_some();
        let text = if incompatible {
            format!("This app must be updated to work with the Mac: version {} is ready on the Mac.", download.version)
        } else {
            format!("Version {} is available from the Mac (you have {}).", download.version, update::OUR_VERSION)
        };
        let mut clicked = false;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(text);
            ui.horizontal(|ui| {
                let enabled = paired && !self.updating && self.sessions.is_empty();
                clicked = ui.add_enabled(enabled, egui::Button::new("Update and restart")).clicked();
                if self.updating {
                    ui.spinner();
                }
                if !paired {
                    ui.small("Pair first, so the update can be checked.");
                }
            });
            if let Some(error) = &self.update_error {
                ui.colored_label(WARNING, error);
            }
        });
        if clicked {
            self.install_update();
        }
    }

    fn pairing_form(&mut self, ui: &mut egui::Ui) {
        ui.heading("Pair with the Mac");
        ui.label(
            "On the Mac, open Paneport → Connect → \"Pair a Device…\" and type the code it shows. \
             Pairing lets only this PC see your screens, and encrypts everything between them.",
        );
        ui.add_space(6.0);
        let mut submit = false;
        egui::Grid::new("pairing").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label("Code");
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.code)
                    .hint_text("XXXX-XXXX-XXXX-XXXX")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(200.0),
            );
            submit |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.end_row();
            ui.label("This PC's name");
            ui.add(egui::TextEdit::singleline(&mut self.device_name).desired_width(200.0));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            submit |= ui.add_enabled(!self.pairing, egui::Button::new("Pair")).clicked();
            if self.pairing {
                ui.spinner();
            }
        });
        if let Some(error) = &self.pairing_error {
            ui.colored_label(WARNING, error);
        }
        if submit && !self.pairing {
            self.pair();
        }
    }

    fn displays_section(&mut self, ui: &mut egui::Ui) {
        let Some(mac) = &self.mac else { return };
        if mac.displays.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Waiting for the Mac to start streaming. Press Start on the Mac.");
            });
            return;
        }
        let displays = mac.displays.clone();
        let monitors = self.monitors.clone();
        let running = !self.sessions.is_empty();

        ui.heading("Displays");
        egui::Grid::new("displays").num_columns(3).spacing([14.0, 8.0]).striped(true).show(ui, |ui| {
            for (index, display) in displays.iter().enumerate() {
                ui.label(egui::RichText::new(&display.name).strong());
                ui.label(format!("{} × {}", display.width, display.height));
                let current =
                    self.config.assignments.iter().find(|a| a.display == display.name).map(|a| a.monitor.clone());
                let mut choice = current.clone();
                let selected = match &choice {
                    None => "Don't show".to_string(),
                    Some(device) => monitors
                        .iter()
                        .find(|m| &m.device == device)
                        .map(Monitor::label)
                        .unwrap_or_else(|| format!("{device} (not connected)")),
                };
                ui.add_enabled_ui(!running, |ui| {
                    egui::ComboBox::new(("monitor", index), "").selected_text(selected).width(230.0).show_ui(
                        ui,
                        |ui| {
                            ui.selectable_value(&mut choice, None, "Don't show");
                            for monitor in &monitors {
                                ui.selectable_value(&mut choice, Some(monitor.device.clone()), monitor.label());
                            }
                        },
                    );
                });
                if choice != current {
                    self.config.assignments.retain(|a| a.display != display.name);
                    if let Some(monitor) = choice {
                        self.config.assignments.push(Assignment { display: display.name.clone(), monitor });
                    }
                    self.config.save();
                }
                ui.end_row();
            }
        });

        ui.add_space(6.0);
        if ui
            .checkbox(&mut self.config.vsync, "Wait for each monitor's refresh (no tearing, a little more delay)")
            .changed()
            || ui.checkbox(&mut self.config.autostart, "Show the displays as soon as this app opens").changed()
        {
            self.config.save();
        }
        ui.add_space(6.0);

        if running {
            ui.horizontal(|ui| {
                if ui.button("Stop").clicked() {
                    self.stop();
                }
                ui.small("or press Esc on a Paneport screen (Ctrl+Alt+Esc while using the Mac)");
            });
        } else {
            let can_start = !self.chosen().is_empty();
            ui.horizontal(|ui| {
                if ui.add_enabled(can_start, egui::Button::new("Start")).clicked() {
                    self.start();
                }
                if !can_start {
                    ui.small("Choose a monitor for at least one display.");
                }
            });
        }
    }

    fn running_section(&self, ui: &mut egui::Ui) {
        if self.sessions.is_empty() {
            return;
        }
        ui.add_space(4.0);
        for session in &self.sessions {
            let shared = &session.shared;
            let status = shared.status.lock().unwrap().clone();
            let latest = shared.latest.lock().unwrap().clone();
            let color = if status == "showing" { GOOD } else { WARNING };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&shared.name).strong());
                ui.colored_label(color, status);
                if shared.control.load(Ordering::SeqCst) {
                    ui.small("· your keyboard and mouse work here · Ctrl+Alt+Esc leaves");
                }
            });
            if let Some(s) = latest {
                let ms = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.1}"));
                ui.monospace(format!(
                    "delay {} ms (encode {}, network {}, decode {}, present {}) · pointer {} ms · {} fps · {:.1} Mbit/s",
                    ms(s.total),
                    ms(s.encode),
                    ms(s.network),
                    ms(s.decode),
                    ms(s.present),
                    ms(s.pointer),
                    s.fps,
                    s.mbps
                ));
            }
        }
    }

    fn paired_row(&mut self, ui: &mut egui::Ui) {
        let Some(mac) = &self.mac else { return };
        if self.config.pairing(&mac.address).is_none() {
            return;
        }
        let address = mac.address.clone();
        ui.horizontal(|ui| {
            ui.colored_label(GOOD, "🔒 Paired; the connection is encrypted.");
            if ui.add_enabled(self.sessions.is_empty(), egui::Button::new("Forget this Mac")).clicked() {
                self.config.forget_pairing(&address);
                self.config.save();
            }
        });
    }
}

impl eframe::App for ReceiverApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.window_known {
            if let Ok(handle) = frame.window_handle() {
                if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                    tray::remember_window(handle.hwnd.get());
                    self.window_known = true;
                }
            }
        }
        // With a tray icon, closing the window only hides it; the displays keep showing.
        if self.tray.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            log!("Still running in the tray; right-click its icon to quit.");
        }
        self.handle_events();
        self.watch_sessions();
        let due = self.last_probe.map_or(true, |at| at.elapsed() >= REFRESH_EVERY);
        if self.sessions.is_empty() && due {
            self.probe();
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Paneport Receiver");
                    ui.small(format!("version {}", update::OUR_VERSION));
                });
                ui.add_space(8.0);
                self.address_row(ui);
                ui.add_space(8.0);
                self.update_banner(ui);

                let compatible = self.mac.as_ref().is_some_and(|m| m.version.protocol_version == PROTOCOL_VERSION);
                let paired = self.mac.as_ref().is_some_and(|m| self.config.pairing(&m.address).is_some());
                if let Some(notice) = &self.notice {
                    ui.colored_label(WARNING, notice);
                }
                if compatible {
                    ui.separator();
                    if paired {
                        self.paired_row(ui);
                        ui.add_space(4.0);
                        self.displays_section(ui);
                        self.running_section(ui);
                    } else {
                        self.pairing_form(ui);
                    }
                }

                ui.add_space(12.0);
                egui::CollapsingHeader::new("Log").show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(160.0).stick_to_bottom(true).show(ui, |ui| {
                        for line in crate::log::recent() {
                            ui.monospace(line);
                        }
                    });
                });
            });
        });

        // Keep stats and statuses fresh, and notice Esc on the screens quickly.
        ctx.request_repaint_after(Duration::from_millis(if self.sessions.is_empty() { 500 } else { 250 }));
    }
}

/// While displays are showing, stops Windows from turning the monitors off or sleeping, as
/// video players do. Applies to the window's thread, which lives as long as the app.
fn keep_displays_on(on: bool) {
    let flags = if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    if unsafe { SetThreadExecutionState(flags) }.0 == 0 {
        log!("Couldn't tell Windows to keep the screens on; check the power settings.");
    }
}
