//! Talking to the Mac over HTTP, and the JSON messages it sends.

use crate::config::{Config, Pairing};
use crate::crypto;
use crate::protocol::{parse_http_response, split_host};
use serde::Deserialize;
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// An entry of /displays.json.
#[derive(Debug, Clone, Deserialize)]
pub struct DisplayInfo {
    pub name: String,
    pub port: u16,
    pub width: u32,
    pub height: u32,
}

/// /version.
#[derive(Debug, Clone, Deserialize)]
pub struct VersionInfo {
    #[serde(rename = "app")]
    pub app_version: String,
    #[serde(rename = "protocol")]
    pub protocol_version: u32,
    #[serde(rename = "windowsReceiver")]
    pub windows_receiver: Option<Download>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Download {
    pub version: String,
    pub path: String,
}

/// "h:<json>", the first message on every stream connection.
#[derive(Debug, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub app: String,
    pub width: u32,
    pub height: u32,
    /// Hex; the viewer answers it to prove it's paired. Missing from Macs before protocol 2.
    #[serde(default)]
    pub challenge: String,
}

/// The Mac's answer to a successful /pair request.
#[derive(Debug, Deserialize)]
struct PairResponse {
    device: String,
    #[serde(rename = "sealNonce")]
    seal_nonce: String,
    sealed: String,
}

#[derive(Debug, Deserialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Debug, Deserialize)]
struct SignatureResponse {
    signature: String,
}

/// "c:<json>": the pointer image (base64 PNG) and its size and hot spot in stream pixels.
#[derive(Debug, Deserialize)]
pub struct PointerShapeMessage {
    pub png: String,
    pub w: f64,
    pub h: f64,
    pub hx: f64,
    pub hy: f64,
}

/// Why a request to the Mac failed.
#[derive(Debug)]
pub enum MacError {
    /// Nothing is listening at the address: Paneport isn't streaming, or isn't running.
    NotStreaming,
    /// The Mac couldn't be reached at all.
    Unreachable(String),
    /// The Mac answered, but not as expected.
    Unexpected(String),
}

impl fmt::Display for MacError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MacError::NotStreaming => write!(f, "nothing is answering there, so Paneport isn't streaming"),
            MacError::Unreachable(reason) | MacError::Unexpected(reason) => write!(f, "{reason}"),
        }
    }
}

pub struct MacClient {
    host: String,
    port: u16,
}

impl MacClient {
    pub fn new(address: &str) -> MacClient {
        let (host, port) = split_host(address);
        MacClient { host, port }
    }

    /// The Mac's host name or IP address, without the port.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn version(&self) -> Result<VersionInfo, MacError> {
        let body = self.get("/version")?;
        serde_json::from_slice(&body).map_err(|_| {
            MacError::Unexpected("the Mac's Paneport is too old for this app; update it to the latest release".into())
        })
    }

    pub fn displays(&self) -> Result<Vec<DisplayInfo>, MacError> {
        let body = self.get("/displays.json")?;
        serde_json::from_slice(&body).map_err(|e| MacError::Unexpected(format!("unexpected display list: {e}")))
    }

    /// Pairs with the Mac, proving this PC has the code shown on it. On success the Mac sends
    /// back a device id and secret, which it will ask for on every connection from now on.
    pub fn pair(&self, code: &str, name: &str) -> Result<Pairing, String> {
        if crypto::normalize_code(code).len() != crypto::CODE_LENGTH {
            return Err("The code has 16 letters and digits, like 7K3M-9QXR-T2VW-4HZN.".into());
        }
        let key = crypto::pair_key(code);
        let nonce = crypto::random_bytes::<16>();
        let proof = crypto::pair_proof(&key, &nonce);
        let path = format!(
            "/pair?name={}&nonce={}&proof={}",
            percent_encode(name),
            crypto::to_hex(&nonce),
            crypto::to_hex(&proof)
        );
        let (status, body) = self.request(&path).map_err(|e| format!("Can't reach the Mac: {e}"))?;
        if status != 200 {
            let reason = serde_json::from_slice::<ErrorResponse>(&body).map(|e| e.error).unwrap_or_default();
            return Err(match reason.as_str() {
                "wrong-code" => "That code doesn't match the one on the Mac. Check it and try again.".into(),
                "too-many-attempts" => "Too many wrong codes. Get a new code on the Mac.".into(),
                "no-code" => {
                    "The Mac isn't showing a code (or it expired). Press \"Pair a Device…\" on the Mac.".into()
                }
                _ => format!("The Mac refused to pair (HTTP {status})."),
            });
        }
        let answer: PairResponse =
            serde_json::from_slice(&body).map_err(|_| "The Mac's answer was unreadable.".to_string())?;
        let secret = crypto::from_hex(&answer.seal_nonce)
            .zip(crypto::from_hex(&answer.sealed))
            .and_then(|(seal_nonce, sealed)| crypto::open_sealed_secret(&key, &seal_nonce, &sealed, &answer.device))
            .ok_or("The Mac's answer didn't check out. Try again with a new code.")?;
        Ok(Pairing {
            host: Config::key(&format!("{}:{}", self.host, self.port)),
            device: answer.device,
            secret: crypto::to_hex(&secret),
        })
    }

    /// The Mac's signature on what it serves at `path` (a ".sig" path), made for this PC with
    /// its secret and a fresh `nonce`.
    pub fn signature(&self, path: &str, pairing: &Pairing, nonce: &[u8]) -> Result<Vec<u8>, MacError> {
        let path = format!("{path}?device={}&nonce={}", pairing.device, crypto::to_hex(nonce));
        let body = self.get(&path)?;
        serde_json::from_slice::<SignatureResponse>(&body)
            .ok()
            .and_then(|s| crypto::from_hex(&s.signature))
            .ok_or_else(|| MacError::Unexpected("the Mac sent an unreadable signature".into()))
    }

    /// A plain HTTP GET that must succeed (status 200).
    pub fn get(&self, path: &str) -> Result<Vec<u8>, MacError> {
        match self.request(path)? {
            (200, body) => Ok(body),
            (status, _) => Err(MacError::Unexpected(format!("the Mac answered {path} with HTTP {status}"))),
        }
    }

    /// A plain HTTP GET; the Mac's server closes the connection after each response.
    pub fn request(&self, path: &str) -> Result<(u16, Vec<u8>), MacError> {
        let unreachable = |e: std::io::Error| MacError::Unreachable(e.to_string());
        let address = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| MacError::Unreachable(format!("can't find {}: {e}", self.host)))?
            .next()
            .ok_or_else(|| MacError::Unreachable(format!("can't find {}", self.host)))?;
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|e| match e.kind() {
            ErrorKind::ConnectionRefused => MacError::NotStreaming,
            _ => MacError::Unreachable(e.to_string()),
        })?;
        stream.set_read_timeout(Some(Duration::from_secs(30))).map_err(unreachable)?;
        stream.set_nodelay(true).map_err(unreachable)?;
        // One write, so the whole request arrives together.
        let request = format!("GET {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n", self.host, self.port);
        stream.write_all(request.as_bytes()).map_err(unreachable)?;
        let mut response = Vec::new();
        if let Err(e) = stream.read_to_end(&mut response) {
            // A connection closed abruptly after a complete response is still a success.
            if parse_http_response(&response).is_none() {
                return Err(unreachable(e));
            }
        }
        match parse_http_response(&response) {
            Some((status, body)) => Ok((status, body.to_vec())),
            None => Err(MacError::Unexpected(format!("the Mac sent an unreadable response for {path}"))),
        }
    }
}

/// Encodes everything but letters, digits and `-._~` for a query string.
fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
