//! Finding Paneport Macs on the local network without typing an address.
//!
//! The app broadcasts "paneport?" (UDP, port 47810); each Mac running Paneport answers
//! "paneport!<web port>\n<app version>\n<Mac name>". Standard library only, so it builds and
//! tests anywhere: `rustc --edition 2021 --test src/discovery.rs && ./discovery`.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub const PORT: u16 = 47810;
pub const REQUEST: &[u8] = b"paneport?";
const REPLY_PREFIX: &[u8] = b"paneport!";

/// A Mac that answered.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundMac {
    /// The Mac's name, like "Sarwin's MacBook Pro".
    pub name: String,
    /// "192.168.1.20:8080", ready for the address field.
    pub address: String,
    pub app_version: String,
}

/// Reads a reply from `from`, or None if it isn't one.
pub fn parse_reply(message: &[u8], from: SocketAddr) -> Option<FoundMac> {
    let text = std::str::from_utf8(message.strip_prefix(REPLY_PREFIX)?).ok()?;
    let mut lines = text.splitn(3, '\n');
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let app_version = lines.next().unwrap_or("").trim().to_string();
    let name = lines.next().unwrap_or("").trim();
    let name = if name.is_empty() { from.ip().to_string() } else { name.to_string() };
    Some(FoundMac { name, address: format!("{}:{port}", from.ip()), app_version })
}

/// Asks the local network and collects answers for `wait`.
pub fn search(wait: Duration) -> std::io::Result<Vec<FoundMac>> {
    search_at(SocketAddr::from((Ipv4Addr::BROADCAST, PORT)), wait)
}

pub fn search_at(target: SocketAddr, wait: Duration) -> std::io::Result<Vec<FoundMac>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    // Twice, in case the first datagram is lost.
    socket.send_to(REQUEST, target)?;
    let mut found: Vec<FoundMac> = Vec::new();
    let deadline = Instant::now() + wait;
    let mut resent = false;
    let mut buffer = [0u8; 2048];
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if !resent && deadline - now < wait / 2 {
            let _ = socket.send_to(REQUEST, target);
            resent = true;
        }
        socket.set_read_timeout(Some((deadline - now).min(wait / 4).max(Duration::from_millis(1))))?;
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                if let Some(mac) = parse_reply(&buffer[..length], from) {
                    if !found.iter().any(|m| m.address == mac.address) {
                        found.push(mac);
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            // Windows reports a "paneport?" that reached a closed port (an ICMP "port
            // unreachable") as a reset on the next read; that's just one place nobody answered.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(e) => return Err(e),
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        let from: SocketAddr = "192.168.1.20:47810".parse().unwrap();
        let mac = parse_reply(b"paneport!9000\n0.4.0\nStudio's Mac", from).unwrap();
        assert_eq!(
            mac,
            FoundMac { name: "Studio's Mac".into(), address: "192.168.1.20:9000".into(), app_version: "0.4.0".into() }
        );
        assert_eq!(parse_reply(b"paneport?", from), None);
        assert_eq!(parse_reply(b"paneport!not a port", from), None);
        let unnamed = parse_reply(b"paneport!8080", from).unwrap();
        assert_eq!((unnamed.name.as_str(), unnamed.address.as_str()), ("192.168.1.20", "192.168.1.20:8080"));
    }

    #[test]
    fn finds_a_mac_that_answers() {
        let responder = UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = responder.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 64];
            let (length, from) = responder.recv_from(&mut buffer).unwrap();
            assert_eq!(&buffer[..length], REQUEST);
            responder.send_to(b"paneport!8080\n\nMac", from).unwrap();
        });
        let found = search_at(target, Duration::from_millis(400)).unwrap();
        assert_eq!(
            found,
            vec![FoundMac { name: "Mac".into(), address: "127.0.0.1:8080".into(), app_version: String::new() }]
        );
    }
}
