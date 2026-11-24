// The viewer page's security helpers must match the shared test data in Tests/vectors,
// which the Mac (Swift) and the Windows app (Rust) are tested against too.
// Run: node --test Tests/receiver/*.test.js
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');

const P = require(path.join(__dirname, '../../Sources/Paneport/Resources/receiver/protocol.js'))();
const vectors = JSON.parse(fs.readFileSync(path.join(__dirname, '../vectors/crypto.json'), 'utf8'));
const hex = P.hexToBytes;

test('normalizes pairing codes as typed', () => {
  assert.equal(P.normalizeCode(vectors.pairing.code), vectors.pairing.normalizedCode);
  assert.equal(P.normalizeCode(vectors.pairing.typedCode), vectors.pairing.normalizedCode);
  assert.equal(P.normalizeCode('ilo-0'), '1100');
});

test('pairing: key, proof and the sealed device secret', async () => {
  const v = vectors.pairing;
  const key = await P.pairKey(v.typedCode);
  assert.equal(P.bytesToHex(key), v.pairKey);
  assert.equal(P.bytesToHex(await P.pairProof(key, hex(v.nonce))), v.proof);
  const secret = await P.openSealedSecret(key, hex(v.sealNonce), hex(v.sealed), v.deviceId);
  assert.equal(P.bytesToHex(secret), v.deviceSecret);
});

test('pairing: a wrong code cannot open the secret', async () => {
  const v = vectors.pairing;
  const wrong = await P.pairKey('0000-0000-0000-0000');
  await assert.rejects(P.openSealedSecret(wrong, hex(v.sealNonce), hex(v.sealed), v.deviceId));
});

test('session: proof and keys', async () => {
  const v = vectors.session;
  const secret = hex(v.deviceSecret);
  assert.equal(P.bytesToHex(await P.authProof(secret, hex(v.challenge), hex(v.nonce))), v.proof);
  const keys = await P.sessionKeys(secret, hex(v.challenge), hex(v.nonce));
  assert.equal(P.bytesToHex(keys.macToViewer), v.macToViewerKey);
  assert.equal(P.bytesToHex(keys.viewerToMac), v.viewerToMacKey);
});

async function channels() {
  const v = vectors.session;
  const keys = await P.sessionKeys(hex(v.deviceSecret), hex(v.challenge), hex(v.nonce));
  return {
    mac: await P.createChannel(keys.macToViewer, keys.viewerToMac, P.MAC_TO_VIEWER, P.VIEWER_TO_MAC),
    viewer: await P.viewerChannel(keys),
  };
}

test('messages: sealing matches the shared test data exactly', async () => {
  const { mac, viewer } = await channels();
  for (const m of vectors.messages) {
    const sender = m.direction === 'macToViewer' ? mac : viewer;
    assert.equal(P.bytesToHex(await sender.seal(m.kind, hex(m.payload))), m.sealed, m.description);
  }
});

test('messages: the viewer opens what the Mac sealed', async () => {
  const { viewer } = await channels();
  for (const m of vectors.messages.filter(m => m.direction === 'macToViewer')) {
    const opened = await viewer.open(hex(m.sealed));
    assert.equal(opened.kind, m.kind);
    assert.equal(P.bytesToHex(opened.payload), m.payload);
  }
});

test('messages: tampered, replayed and out-of-order messages are rejected', async () => {
  const [first, second] = vectors.messages.filter(m => m.direction === 'macToViewer');

  const tampered = hex(first.sealed);
  tampered[tampered.length - 1] ^= 1;
  await assert.rejects((await channels()).viewer.open(tampered));

  const replay = (await channels()).viewer;
  await replay.open(hex(first.sealed));
  await assert.rejects(replay.open(hex(first.sealed)), /order|replayed/);

  await assert.rejects((await channels()).viewer.open(hex(second.sealed)), /order|replayed/);
});

test('signatures on the script and on updates', async () => {
  const v = vectors.signatures;
  const args = [hex(v.deviceSecret), 'paneport script', hex(v.nonce), hex(v.content)];
  assert.equal(await P.verifySignature(...args, hex(v.script)), true);
  assert.equal(await P.verifySignature(hex(v.deviceSecret), 'paneport update', hex(v.nonce), hex(v.content), hex(v.update)), true);
  assert.equal(await P.verifySignature(...args, hex(v.update)), false, 'an update signature must not pass as a script one');
  const changed = hex(v.content);
  changed[0] ^= 1;
  assert.equal(await P.verifySignature(hex(v.deviceSecret), 'paneport script', hex(v.nonce), changed, hex(v.script)), false);
});
