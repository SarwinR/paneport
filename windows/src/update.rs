//! Keeping this app in step with the Mac: newer versions are downloaded from the Mac itself,
//! and installed only if the Mac's signature on them checks out with this PC's secret.

use crate::api::{Download, MacClient, VersionInfo};
use crate::config::Pairing;
use crate::crypto;
use crate::protocol::is_newer;
use std::path::PathBuf;
use std::process::Command;

pub const OUR_VERSION: &str = env!("CARGO_PKG_VERSION");
const SIGNATURE_PATH: &str = "/download/windows.sig";

/// The Mac's copy of this app, if it's newer than this one.
pub fn available(info: &VersionInfo) -> Option<&Download> {
    info.windows_receiver.as_ref().filter(|download| is_newer(&download.version, OUR_VERSION))
}

/// Downloads the update, checks the Mac's signature on it, installs it and restarts.
/// Only returns if something went wrong.
pub fn install(mac: &MacClient, download: &Download, pairing: &Pairing) -> Result<(), String> {
    let secret = crypto::from_hex(&pairing.secret).ok_or("The saved pairing is damaged; pair again.")?;
    let bytes = mac.get(&download.path).map_err(|e| format!("Download failed: {e}"))?;
    let nonce = crypto::random_bytes::<16>();
    let signature = mac
        .signature(SIGNATURE_PATH, pairing, &nonce)
        .map_err(|e| format!("Couldn't get the update's signature: {e}"))?;
    if !crypto::verify_signature(&secret, "paneport update", &nonce, &bytes, &signature) {
        return Err("The update's signature didn't check out, so it wasn't installed.".into());
    }
    if !bytes.starts_with(b"MZ") {
        return Err("The download isn't a Windows program; not installing it.".into());
    }
    log!("Installing version {} from the Mac", download.version);
    install_and_restart(&bytes)
}

/// Replaces the running executable with `bytes` and starts the new one.
/// Windows lets a running .exe be renamed, but not overwritten.
fn install_and_restart(bytes: &[u8]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (new, old) = sibling_paths(&exe);
    std::fs::write(&new, bytes).map_err(|e| format!("Couldn't save the update: {e}"))?;
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| format!("Couldn't replace the app: {e}"))?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // put the original back
        return Err(format!("Couldn't install the update: {e}"));
    }
    Command::new(&exe).spawn().map_err(|e| format!("Updated, but couldn't restart: {e}. Start it again."))?;
    std::process::exit(0);
}

/// Deletes what an update left behind (the previous version can't delete itself while running).
pub fn remove_leftovers() {
    if let Ok(exe) = std::env::current_exe() {
        let (new, old) = sibling_paths(&exe);
        let _ = std::fs::remove_file(new);
        let _ = std::fs::remove_file(old);
    }
}

fn sibling_paths(exe: &std::path::Path) -> (PathBuf, PathBuf) {
    (exe.with_extension("new.exe"), exe.with_extension("old.exe"))
}
