//! Settings remembered between runs, in %APPDATA%\Paneport\receiver.json.

use crate::protocol::split_host;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// The Mac's address, "host:port".
    pub host: Option<String>,
    /// Which Mac display goes on which monitor.
    #[serde(default)]
    pub assignments: Vec<Assignment>,
    /// The name of the Mac at `host`, when it was found by searching; used to find it again
    /// if its address changes.
    #[serde(default)]
    pub mac_name: Option<String>,
    /// The Macs this PC is paired with.
    #[serde(default)]
    pub pairings: Vec<Pairing>,
    /// How this PC is listed on the Mac when pairing.
    #[serde(default)]
    pub device_name: Option<String>,
    /// Wait for each monitor's refresh: no tearing, slightly more delay.
    #[serde(default)]
    pub vsync: bool,
    /// Connect and show the displays as soon as the app opens.
    #[serde(default)]
    pub autostart: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    /// The display's name in Paneport on the Mac.
    pub display: String,
    /// The monitor's Windows device name, like \\.\DISPLAY2.
    pub monitor: String,
}

/// What pairing with a Mac gave this PC: its id there, and the secret that proves it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pairing {
    /// The Mac's address, "host:port", as `Config::key` writes it.
    pub host: String,
    pub device: String,
    /// Hex. The settings file is in this Windows user's own profile folder.
    pub secret: String,
}

impl Config {
    /// %APPDATA%\Paneport, created if needed.
    pub fn folder() -> Option<PathBuf> {
        let folder = PathBuf::from(std::env::var_os("APPDATA")?).join("Paneport");
        std::fs::create_dir_all(&folder).ok()?;
        Some(folder)
    }

    fn path() -> Option<PathBuf> {
        Some(Self::folder()?.join("receiver.json"))
    }

    pub fn load() -> Config {
        Self::path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        match serde_json::to_vec_pretty(self) {
            Ok(bytes) => {
                if let Err(e) = std::fs::write(&path, bytes) {
                    log!("Couldn't save settings to {}: {e}", path.display());
                }
            }
            Err(e) => log!("Couldn't save settings: {e}"),
        }
    }

    /// One spelling per Mac address, so "mac.local" and "mac.local:8080" match.
    pub fn key(address: &str) -> String {
        let (host, port) = split_host(address);
        format!("{host}:{port}")
    }

    pub fn pairing(&self, address: &str) -> Option<&Pairing> {
        let key = Self::key(address);
        self.pairings.iter().find(|p| p.host == key)
    }

    pub fn set_pairing(&mut self, pairing: Pairing) {
        self.pairings.retain(|p| p.host != pairing.host);
        self.pairings.push(pairing);
    }

    pub fn forget_pairing(&mut self, address: &str) {
        let key = Self::key(address);
        self.pairings.retain(|p| p.host != key);
    }

    pub fn device_name(&self) -> String {
        self.device_name
            .clone()
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .unwrap_or_else(|| "Windows PC".to_string())
    }
}
