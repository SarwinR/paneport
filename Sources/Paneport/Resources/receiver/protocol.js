// Wire-protocol helpers for the viewer page. See docs/PROTOCOL.md.
//
// Pure functions only (plus WebCrypto, available in pages, workers and Node), so the page,
// its background worker and the Node tests in Tests/receiver can all use them. The worker
// gets them via PaneportProtocolFactory.toString().

function PaneportProtocolFactory() {
  /** Must match WireProtocol.version on the Mac; raised on incompatible changes. */
  const VERSION = 2;
  const FRAME_HEADER_SIZE = 17;

  /** "h:<json>", the first message on every connection → { protocol, app, name, width, height, challenge }, or null. */
  function parseHello(text) {
    try {
      const hello = JSON.parse(text.slice(2));
      return typeof hello.protocol === 'number' ? hello : null;
    } catch (e) {
      return null;
    }
  }

  /** Splits a video frame (ArrayBuffer or Uint8Array) into its header fields and H.264 payload, or null. */
  function parseFrame(data) {
    const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
    if (bytes.byteLength <= FRAME_HEADER_SIZE) return null;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    return {
      isKeyframe: view.getUint8(0) === 1,
      capturedMicros: Number(view.getBigUint64(1)),
      sentMicros: Number(view.getBigUint64(9)),
      payload: bytes.subarray(FRAME_HEADER_SIZE),
    };
  }

  /** WebCodecs codec string (avc1.PPCCLL) from the SPS in an Annex B keyframe, or null. */
  function codecFromAnnexB(bytes) {
    for (let i = 0; i + 7 < bytes.length; i++) {
      const isStart = bytes[i] === 0 && bytes[i + 1] === 0 && bytes[i + 2] === 1;
      if (isStart && (bytes[i + 3] & 0x1f) === 7) {
        const hex = b => b.toString(16).padStart(2, '0');
        return 'avc1.' + hex(bytes[i + 4]) + hex(bytes[i + 5]) + hex(bytes[i + 6]);
      }
    }
    return null;
  }

  /** "m:x,y,visible,micros" → { x, y, visible, micros }. */
  function parsePointerMove(text) {
    const parts = text.slice(2).split(',');
    return {
      x: parseFloat(parts[0]),
      y: parseFloat(parts[1]),
      visible: parts[2] === '1',
      micros: Number(parts[3]),
    };
  }

  /**
   * One clock-sync sample from a pong "q:<local ms sent>:<Mac µs>" received at `receivedAt`.
   * offset = Mac clock (ms) - local clock (ms), assuming the reply took half the round trip.
   */
  function clockSample(text, receivedAt) {
    const parts = text.split(':');
    const sentAt = parseFloat(parts[1]);
    const macMs = parseFloat(parts[2]) / 1000;
    const rtt = receivedAt - sentAt;
    return { rtt, offset: macMs - (sentAt + rtt / 2) };
  }

  /** The offset from the sample with the shortest round trip, the least affected by queueing. */
  function bestOffset(samples) {
    if (!samples.length) return null;
    return samples.reduce((best, s) => (s.rtt < best.rtt ? s : best)).offset;
  }

  // ---------- security (docs/PROTOCOL.md, "Security") ----------

  /** Crockford base32: no I, L, O or U, so pairing codes are easy to read and type. */
  const CODE_ALPHABET = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
  const MAC_TO_VIEWER = 1;
  const VIEWER_TO_MAC = 2;
  const KIND_FRAME = 0;
  const KIND_TEXT = 1;
  const text = s => new TextEncoder().encode(s);

  function hexToBytes(hex) {
    const bytes = new Uint8Array(hex.length / 2);
    for (let i = 0; i < bytes.length; i++) bytes[i] = parseInt(hex.substr(i * 2, 2), 16);
    return bytes;
  }

  function bytesToHex(bytes) {
    return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
  }

  function concat(...parts) {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    let offset = 0;
    for (const part of parts) { out.set(part, offset); offset += part.length; }
    return out;
  }

  function randomBytes(count) {
    return crypto.getRandomValues(new Uint8Array(count));
  }

  /** Upper case, separators removed, and look-alike letters mapped (I, L → 1; O → 0). */
  function normalizeCode(code) {
    const map = { I: '1', L: '1', O: '0' };
    return Array.from(code.toUpperCase(), c => map[c] || c).filter(c => CODE_ALPHABET.includes(c)).join('');
  }

  async function hkdf(ikm, salt, info) {
    const key = await crypto.subtle.importKey('raw', ikm, 'HKDF', false, ['deriveBits']);
    return new Uint8Array(await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt, info }, key, 256));
  }

  async function hmacKey(keyBytes, usage) {
    return crypto.subtle.importKey('raw', keyBytes, { name: 'HMAC', hash: 'SHA-256' }, false, [usage]);
  }

  async function hmac(keyBytes, data) {
    return new Uint8Array(await crypto.subtle.sign('HMAC', await hmacKey(keyBytes, 'sign'), data));
  }

  async function sha256(data) {
    return new Uint8Array(await crypto.subtle.digest('SHA-256', data));
  }

  /** The key both sides derive from the pairing code. */
  function pairKey(code) {
    return hkdf(text(normalizeCode(code)), text('paneport pairing v1'), text('pair key'));
  }

  /** Proves knowledge of the pairing code without revealing it. */
  function pairProof(key, nonce) {
    return hmac(key, concat(text('paneport pair'), nonce));
  }

  /** The device secret the Mac sends back after pairing, encrypted with the pairing key. */
  async function openSealedSecret(key, sealNonce, sealed, deviceId) {
    const aes = await crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['decrypt']);
    const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: sealNonce, additionalData: text(deviceId) }, aes, sealed);
    return new Uint8Array(plain);
  }

  /** The answer to a connection's challenge. */
  function authProof(secret, challenge, nonce) {
    return hmac(secret, concat(text('paneport auth'), challenge, nonce));
  }

  /** One key per direction, fresh for every connection. */
  async function sessionKeys(secret, challenge, nonce) {
    const salt = concat(challenge, nonce);
    return {
      macToViewer: await hkdf(secret, salt, text('paneport mac to viewer')),
      viewerToMac: await hkdf(secret, salt, text('paneport viewer to mac')),
    };
  }

  /**
   * Encrypts and decrypts one connection's messages:
   *   message = counter (8 bytes, big-endian) + AES-256-GCM(kind byte + payload)
   * with nonce = direction (4 bytes) + counter. Counters start at 0 and must arrive in order,
   * which also rejects replayed messages. Call seal and open in message order.
   */
  async function createChannel(sendKey, receiveKey, sendDirection, receiveDirection) {
    const importAes = (k, use) => crypto.subtle.importKey('raw', k, 'AES-GCM', false, [use]);
    const sendAes = await importAes(sendKey, 'encrypt');
    const receiveAes = await importAes(receiveKey, 'decrypt');
    let sendCounter = 0n;
    let receiveCounter = 0n;

    const nonceFor = (direction, counterBytes) => concat(new Uint8Array([0, 0, 0, direction]), counterBytes);
    const counterBytes = counter => {
      const bytes = new Uint8Array(8);
      new DataView(bytes.buffer).setBigUint64(0, counter);
      return bytes;
    };

    return {
      async seal(kind, payload) {
        const counter = counterBytes(sendCounter++);
        const plain = concat(new Uint8Array([kind]), payload);
        const cipher = await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonceFor(sendDirection, counter) }, sendAes, plain);
        return concat(counter, new Uint8Array(cipher));
      },
      async open(message) {
        const bytes = message instanceof Uint8Array ? message : new Uint8Array(message);
        if (bytes.length < 8 + 16 + 1) throw new Error('message too short');
        const counter = new DataView(bytes.buffer, bytes.byteOffset, 8).getBigUint64(0);
        if (counter !== receiveCounter) throw new Error('message out of order or replayed');
        receiveCounter++;
        const plain = new Uint8Array(await crypto.subtle.decrypt(
          { name: 'AES-GCM', iv: nonceFor(receiveDirection, bytes.subarray(0, 8)) }, receiveAes, bytes.subarray(8)));
        return { kind: plain[0], payload: plain.subarray(1) };
      },
    };
  }

  /** The viewer's side of a connection: it sends to the Mac and receives from it. */
  function viewerChannel(keys) {
    return createChannel(keys.viewerToMac, keys.macToViewer, VIEWER_TO_MAC, MAC_TO_VIEWER);
  }

  /** Checks the Mac's signature on downloaded content ("paneport script" or "paneport update"). */
  async function verifySignature(secret, purpose, nonce, content, signature) {
    const data = concat(text(purpose), nonce, await sha256(content));
    return crypto.subtle.verify('HMAC', await hmacKey(secret, 'verify'), signature, data);
  }

  const average = values => (values.length ? values.reduce((a, b) => a + b, 0) / values.length : null);
  const maximum = values => (values.length ? Math.max.apply(null, values) : null);

  return {
    VERSION, FRAME_HEADER_SIZE, parseHello, parseFrame, codecFromAnnexB, parsePointerMove,
    clockSample, bestOffset, average, maximum,
    CODE_ALPHABET, MAC_TO_VIEWER, VIEWER_TO_MAC, KIND_FRAME, KIND_TEXT,
    hexToBytes, bytesToHex, concat, randomBytes, normalizeCode,
    pairKey, pairProof, openSealedSecret, authProof, sessionKeys, createChannel, viewerChannel, verifySignature,
  };
}

if (typeof module === 'object' && module.exports) module.exports = PaneportProtocolFactory;
