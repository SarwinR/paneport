#!/usr/bin/env python3
"""Reference implementation of Paneport's security protocol (docs/PROTOCOL.md, "Security").

It generates crypto.json, the test data that the Swift, JavaScript and Rust implementations
must all reproduce, so the three can't drift apart. Inputs are fixed, so the output is stable.

    pip install cryptography
    python3 Tests/vectors/reference.py > Tests/vectors/crypto.json
"""

import hashlib
import hmac
import json
import struct
import sys

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

# Crockford base32: no I, L, O or U, so codes are easy to read and type.
CODE_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"

MAC_TO_VIEWER = bytes([0, 0, 0, 1])
VIEWER_TO_MAC = bytes([0, 0, 0, 2])

KIND_FRAME = 0
KIND_TEXT = 1


def hkdf(ikm: bytes, salt: bytes, info: bytes) -> bytes:
    return HKDF(algorithm=hashes.SHA256(), length=32, salt=salt, info=info).derive(ikm)


def hmac_sha256(key: bytes, data: bytes) -> bytes:
    return hmac.new(key, data, hashlib.sha256).digest()


def normalize_code(code: str) -> str:
    """Upper case, separators removed, and look-alike letters mapped (I, L → 1; O → 0)."""
    out = []
    for ch in code.upper():
        ch = {"I": "1", "L": "1", "O": "0"}.get(ch, ch)
        if ch in CODE_ALPHABET:
            out.append(ch)
    return "".join(out)


def pair_key(code: str) -> bytes:
    return hkdf(normalize_code(code).encode(), b"paneport pairing v1", b"pair key")


def pair_proof(key: bytes, nonce: bytes) -> bytes:
    return hmac_sha256(key, b"paneport pair" + nonce)


def seal_secret(key: bytes, seal_nonce: bytes, device_id: str, secret: bytes) -> bytes:
    return AESGCM(key).encrypt(seal_nonce, secret, device_id.encode())


def auth_proof(secret: bytes, challenge: bytes, nonce: bytes) -> bytes:
    return hmac_sha256(secret, b"paneport auth" + challenge + nonce)


def session_keys(secret: bytes, challenge: bytes, nonce: bytes) -> tuple[bytes, bytes]:
    salt = challenge + nonce
    return (hkdf(secret, salt, b"paneport mac to viewer"), hkdf(secret, salt, b"paneport viewer to mac"))


def seal_message(key: bytes, direction: bytes, counter: int, kind: int, payload: bytes) -> bytes:
    counter_bytes = struct.pack(">Q", counter)
    return counter_bytes + AESGCM(key).encrypt(direction + counter_bytes, bytes([kind]) + payload, None)


def signature(secret: bytes, purpose: bytes, nonce: bytes, content: bytes) -> bytes:
    return hmac_sha256(secret, purpose + nonce + hashlib.sha256(content).digest())


def main() -> None:
    # Fixed, obviously synthetic inputs.
    code = "7K3M-9QXR-T2VW-4HZN"
    device_id = "0f1e2d3c4b5a69788796a5b4c3d2e1f0"
    secret = bytes(range(32))
    pair_nonce = bytes(range(100, 116))
    seal_nonce = bytes(range(200, 212))
    challenge = bytes(range(16, 32))
    viewer_nonce = bytes(range(48, 64))
    content_nonce = bytes(range(64, 80))

    key = pair_key(code)
    to_viewer, to_mac = session_keys(secret, challenge, viewer_nonce)
    frame_payload = bytes([1]) + bytes(16) + bytes([0, 0, 0, 1, 0x65, 0x88])

    vectors = {
        "pairing": {
            "code": code,
            "typedCode": "7k3m 9qxr t2vw 4hzn",
            "normalizedCode": normalize_code(code),
            "pairKey": key.hex(),
            "nonce": pair_nonce.hex(),
            "proof": pair_proof(key, pair_nonce).hex(),
            "deviceId": device_id,
            "deviceSecret": secret.hex(),
            "sealNonce": seal_nonce.hex(),
            "sealed": seal_secret(key, seal_nonce, device_id, secret).hex(),
        },
        "session": {
            "deviceSecret": secret.hex(),
            "challenge": challenge.hex(),
            "nonce": viewer_nonce.hex(),
            "proof": auth_proof(secret, challenge, viewer_nonce).hex(),
            "macToViewerKey": to_viewer.hex(),
            "viewerToMacKey": to_mac.hex(),
        },
        "messages": [
            {
                "description": "text, Mac to viewer, first message",
                "direction": "macToViewer",
                "counter": 0,
                "kind": KIND_TEXT,
                "payload": "m:10.0,20.5,1,123".encode().hex(),
                "sealed": seal_message(to_viewer, MAC_TO_VIEWER, 0, KIND_TEXT, b"m:10.0,20.5,1,123").hex(),
            },
            {
                "description": "video frame, Mac to viewer, second message",
                "direction": "macToViewer",
                "counter": 1,
                "kind": KIND_FRAME,
                "payload": frame_payload.hex(),
                "sealed": seal_message(to_viewer, MAC_TO_VIEWER, 1, KIND_FRAME, frame_payload).hex(),
            },
            {
                "description": "text, viewer to Mac, first message",
                "direction": "viewerToMac",
                "counter": 0,
                "kind": KIND_TEXT,
                "payload": b"p:12.5".hex(),
                "sealed": seal_message(to_mac, VIEWER_TO_MAC, 0, KIND_TEXT, b"p:12.5").hex(),
            },
        ],
        "signatures": {
            "deviceSecret": secret.hex(),
            "nonce": content_nonce.hex(),
            "content": "run()".encode().hex(),
            "script": signature(secret, b"paneport script", content_nonce, b"run()").hex(),
            "update": signature(secret, b"paneport update", content_nonce, b"run()").hex(),
        },
    }
    json.dump(vectors, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
