//! Paneport's security protocol (docs/PROTOCOL.md, "Security"): pairing with a code shown on
//! the Mac, proving the device's identity on every connection, encrypting each connection, and
//! checking the Mac's signature on downloaded updates.
//!
//! No Windows APIs, so it builds and tests anywhere. The tests reproduce
//! Tests/vectors/crypto.json, like the Mac app and the browser page do.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// Crockford base32: no I, L, O or U, so codes are easy to read and type.
pub const CODE_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Pairing codes have 16 characters (80 bits).
pub const CODE_LENGTH: usize = 16;

pub const KIND_FRAME: u8 = 0;
pub const KIND_TEXT: u8 = 1;
const MAC_TO_VIEWER: u8 = 1;
const VIEWER_TO_MAC: u8 = 2;

pub type Key = [u8; 32];

// MARK: - Pairing

/// Upper case, separators removed, and look-alike letters mapped (I, L → 1; O → 0).
pub fn normalize_code(code: &str) -> String {
    code.to_uppercase()
        .chars()
        .map(|c| match c {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        })
        .filter(|c| CODE_ALPHABET.contains(*c))
        .collect()
}

/// The key both sides derive from the pairing code.
pub fn pair_key(code: &str) -> Key {
    hkdf(normalize_code(code).as_bytes(), b"paneport pairing v1", b"pair key")
}

/// Proves knowledge of the pairing code without revealing it.
pub fn pair_proof(key: &Key, nonce: &[u8]) -> [u8; 32] {
    hmac(key, &[b"paneport pair", nonce])
}

/// The device secret the Mac sends back after pairing, encrypted with the pairing key.
/// Fails when the code was wrong or the answer was tampered with.
pub fn open_sealed_secret(key: &Key, seal_nonce: &[u8], sealed: &[u8], device_id: &str) -> Option<Vec<u8>> {
    if seal_nonce.len() != 12 {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(Nonce::from_slice(seal_nonce), Payload { msg: sealed, aad: device_id.as_bytes() }).ok()
}

// MARK: - Connections

/// The answer to a connection's challenge.
pub fn auth_proof(secret: &[u8], challenge: &[u8], nonce: &[u8]) -> [u8; 32] {
    hmac(secret, &[b"paneport auth", challenge, nonce])
}

/// One key per direction, fresh for every connection: (Mac to viewer, viewer to Mac).
pub fn session_keys(secret: &[u8], challenge: &[u8], nonce: &[u8]) -> (Key, Key) {
    let salt = [challenge, nonce].concat();
    (hkdf(secret, &salt, b"paneport mac to viewer"), hkdf(secret, &salt, b"paneport viewer to mac"))
}

/// Why a message from the Mac was rejected.
#[derive(Debug, PartialEq, Eq)]
pub enum ChannelError {
    TooShort,
    /// Out of order or replayed.
    OutOfOrder,
    /// Altered, or not encrypted with this connection's key.
    Forged,
}

/// Encrypts and decrypts one connection's messages:
///
///     message = counter (8 bytes, big-endian) + AES-256-GCM(kind byte + payload)
///
/// with nonce = direction (4 bytes) + counter. Counters start at 0 and must arrive in order
/// (WebSockets keep order), which also rejects replayed messages.
pub struct SecureChannel {
    send: Aes256Gcm,
    receive: Aes256Gcm,
    send_counter: u64,
    receive_counter: u64,
}

impl SecureChannel {
    /// The viewer's side: it sends to the Mac and receives from it.
    pub fn viewer(keys: &(Key, Key)) -> SecureChannel {
        SecureChannel {
            send: Aes256Gcm::new_from_slice(&keys.1).expect("keys are 32 bytes"),
            receive: Aes256Gcm::new_from_slice(&keys.0).expect("keys are 32 bytes"),
            send_counter: 0,
            receive_counter: 0,
        }
    }

    pub fn seal(&mut self, kind: u8, payload: &[u8]) -> Vec<u8> {
        let counter = self.send_counter.to_be_bytes();
        self.send_counter += 1;
        let mut plain = Vec::with_capacity(payload.len() + 1);
        plain.push(kind);
        plain.extend_from_slice(payload);
        let cipher = self
            .send
            .encrypt(Nonce::from_slice(&nonce(VIEWER_TO_MAC, counter)), plain.as_slice())
            .expect("AES-GCM encryption of an in-memory buffer can't fail");
        [&counter[..], &cipher].concat()
    }

    /// Returns the message's kind and payload.
    pub fn open(&mut self, message: &[u8]) -> Result<(u8, Vec<u8>), ChannelError> {
        if message.len() < 8 + 1 + 16 {
            return Err(ChannelError::TooShort);
        }
        let mut counter = [0u8; 8];
        counter.copy_from_slice(&message[..8]);
        if u64::from_be_bytes(counter) != self.receive_counter {
            return Err(ChannelError::OutOfOrder);
        }
        let mut plain = self
            .receive
            .decrypt(Nonce::from_slice(&nonce(MAC_TO_VIEWER, counter)), &message[8..])
            .map_err(|_| ChannelError::Forged)?;
        self.receive_counter += 1;
        if plain.is_empty() {
            return Err(ChannelError::TooShort);
        }
        let kind = plain.remove(0);
        Ok((kind, plain))
    }
}

fn nonce(direction: u8, counter: [u8; 8]) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[3] = direction;
    nonce[4..].copy_from_slice(&counter);
    nonce
}

// MARK: - Signatures

/// Checks the Mac's signature on downloaded content. `purpose` is "paneport update" for the
/// Windows app.
pub fn verify_signature(secret: &[u8], purpose: &str, nonce: &[u8], content: &[u8], signature: &[u8]) -> bool {
    let digest = Sha256::digest(content);
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret).expect("HMAC takes keys of any length");
    mac.update(purpose.as_bytes());
    mac.update(nonce);
    mac.update(&digest);
    mac.verify_slice(signature).is_ok()
}

// MARK: - Helpers

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).expect("the system's random number generator failed");
    bytes
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

fn hkdf(input: &[u8], salt: &[u8], info: &[u8]) -> Key {
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), input).expand(info, &mut key).expect("32 bytes is a valid HKDF length");
    key
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC takes keys of any length");
    for part in parts {
        mac.update(part);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../Tests/vectors/crypto.json")).unwrap()
    }

    fn hex(value: &Value) -> Vec<u8> {
        from_hex(value.as_str().unwrap()).unwrap()
    }

    fn session_channel(v: &Value) -> SecureChannel {
        let s = &v["session"];
        SecureChannel::viewer(&session_keys(&hex(&s["deviceSecret"]), &hex(&s["challenge"]), &hex(&s["nonce"])))
    }

    #[test]
    fn normalizes_codes() {
        let v = vectors();
        let p = &v["pairing"];
        assert_eq!(normalize_code(p["code"].as_str().unwrap()), p["normalizedCode"].as_str().unwrap());
        assert_eq!(normalize_code(p["typedCode"].as_str().unwrap()), p["normalizedCode"].as_str().unwrap());
        assert_eq!(normalize_code("ilo-0"), "1100");
    }

    #[test]
    fn pairing() {
        let v = vectors();
        let p = &v["pairing"];
        let key = pair_key(p["typedCode"].as_str().unwrap());
        assert_eq!(key.to_vec(), hex(&p["pairKey"]));
        assert_eq!(pair_proof(&key, &hex(&p["nonce"])).to_vec(), hex(&p["proof"]));
        let device = p["deviceId"].as_str().unwrap();
        let secret = open_sealed_secret(&key, &hex(&p["sealNonce"]), &hex(&p["sealed"]), device).unwrap();
        assert_eq!(secret, hex(&p["deviceSecret"]));
        assert!(open_sealed_secret(&pair_key("0000"), &hex(&p["sealNonce"]), &hex(&p["sealed"]), device).is_none());
        assert!(open_sealed_secret(&key, &hex(&p["sealNonce"]), &hex(&p["sealed"]), "another").is_none());
    }

    #[test]
    fn session_proof_and_keys() {
        let v = vectors();
        let s = &v["session"];
        let (secret, challenge, nonce) = (hex(&s["deviceSecret"]), hex(&s["challenge"]), hex(&s["nonce"]));
        assert_eq!(auth_proof(&secret, &challenge, &nonce).to_vec(), hex(&s["proof"]));
        let (mac_to_viewer, viewer_to_mac) = session_keys(&secret, &challenge, &nonce);
        assert_eq!(mac_to_viewer.to_vec(), hex(&s["macToViewerKey"]));
        assert_eq!(viewer_to_mac.to_vec(), hex(&s["viewerToMacKey"]));
    }

    #[test]
    fn messages() {
        let v = vectors();
        let mut channel = session_channel(&v);
        for message in v["messages"].as_array().unwrap() {
            let kind = message["kind"].as_u64().unwrap() as u8;
            if message["direction"] == "macToViewer" {
                assert_eq!(channel.open(&hex(&message["sealed"])), Ok((kind, hex(&message["payload"]))));
            } else {
                assert_eq!(channel.seal(kind, &hex(&message["payload"])), hex(&message["sealed"]));
            }
        }
    }

    #[test]
    fn rejects_tampered_and_replayed_messages() {
        let v = vectors();
        let first = hex(&v["messages"][0]["sealed"]);

        let mut tampered = first.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert_eq!(session_channel(&v).open(&tampered), Err(ChannelError::Forged));

        let mut channel = session_channel(&v);
        assert!(channel.open(&first).is_ok());
        assert_eq!(channel.open(&first), Err(ChannelError::OutOfOrder));
        assert_eq!(channel.open(&[0; 10]), Err(ChannelError::TooShort));
    }

    #[test]
    fn signatures() {
        let v = vectors();
        let s = &v["signatures"];
        let (secret, nonce, content) = (hex(&s["deviceSecret"]), hex(&s["nonce"]), hex(&s["content"]));
        assert!(verify_signature(&secret, "paneport update", &nonce, &content, &hex(&s["update"])));
        assert!(verify_signature(&secret, "paneport script", &nonce, &content, &hex(&s["script"])));
        assert!(!verify_signature(&secret, "paneport update", &nonce, &content, &hex(&s["script"])));
        assert!(!verify_signature(&secret, "paneport update", &nonce, b"other", &hex(&s["update"])));
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(to_hex(&[0, 1, 0xab, 0xff]), "0001abff");
        assert_eq!(from_hex("0001ABff"), Some(vec![0, 1, 0xab, 0xff]));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }

    #[test]
    fn random_bytes_differ() {
        assert_ne!(random_bytes::<16>(), random_bytes::<16>());
    }
}
