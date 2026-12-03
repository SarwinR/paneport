// Viewer page logic. Loaded after protocol.js (the server joins the two files).
//
// Two parts:
// - PaneportEngine: network, decoding, drawing and timing for one display. It runs in a
//   background worker when the browser allows, so several windows of one browser
//   don't queue behind each other on a single main thread. It talks to the page
//   only through emit() and the handle() function it returns.
// - The page: pairing, display picker, fullscreen, stats overlay, and hosting the engine.
//
// Connections are encrypted (docs/PROTOCOL.md, "Security"): the browser pairs with the Mac
// once using the code the Mac shows, keeps the device id and secret in localStorage, and
// proves it knows that secret at the start of every connection.

(function () {
'use strict';

const PaneportProtocol = PaneportProtocolFactory();

const panel = document.getElementById('panel');
const statusEl = document.getElementById('status');
const hostEl = document.getElementById('host');
const help = document.getElementById('help');
let displays = (typeof BAKED !== 'undefined') ? BAKED : [];
let current = null;

// The Mac's address is remembered in the browser. 'ndl-host' is the key from before the
// project was renamed; pages saved back then still read it, so it's kept up to date too.
const HOST_KEYS = ['paneport-host', 'ndl-host'];
const STATS_KEY = 'paneport-stats';

function loadSavedHost() {
  try {
    for (const key of HOST_KEYS) {
      const value = localStorage.getItem(key);
      if (value) return value;
    }
  } catch (e) {}
  return null;
}

function saveHost(value) {
  try { for (const key of HOST_KEYS) localStorage.setItem(key, value); } catch (e) {}
}

// Pairing: { device, secret } per Mac address. index.html reads the same key to check the
// script's signature, so keep the two in step.
const DEVICE_KEY_PREFIX = 'paneport-device:';

function currentHost() { return hostEl.value.trim(); }

function loadCredentials(host) {
  try {
    const value = JSON.parse(localStorage.getItem(DEVICE_KEY_PREFIX + host) || 'null');
    return value && value.device && value.secret ? value : null;
  } catch (e) {
    return null;
  }
}

function saveCredentials(host, credentials) {
  try { localStorage.setItem(DEVICE_KEY_PREFIX + host, JSON.stringify(credentials)); } catch (e) {}
}

function forgetCredentials(host) {
  try { localStorage.removeItem(DEVICE_KEY_PREFIX + host); } catch (e) {}
}

const savedHost = loadSavedHost();
if (savedHost && location.protocol === 'file:') hostEl.value = savedHost;

if (!('VideoDecoder' in window)) {
  help.textContent = 'This browser blocks video decoding on pages loaded from a plain network address. ' +
    'Press Ctrl+S, save as "Webpage, HTML Only", then open the saved file in Edge or Chrome.';
}

// =============================================================================
// Engine. Must only use PaneportProtocol and browser APIs available in workers, since
// it's copied into the worker with toString().
// =============================================================================
function PaneportEngine(emit) {
  // A viewer this many frames behind skips to the next keyframe instead of lagging.
  const MAX_DECODE_QUEUE = 3;
  const PING_INTERVAL_MS = 1000;
  const RECONNECT_DELAY_MS = 1000;

  let session = null;           // { host, port, name, device, secret } while showing a display
  let ws = null, retryTimer = null, pingTimer = null, statsTimer = null;
  // The connection's encryption. Messages are decrypted and encrypted asynchronously, so
  // both directions go through promise chains that keep them in order.
  let channel = null, channelReady = null, receiveChain = null, sendChain = null;
  let refused = false;          // the Mac turned this connection down; don't retry
  const encoder = new TextEncoder(), decoder8 = new TextDecoder();
  let decoder = null, configured = false, waitingForKeyframe = true, codec = 'not configured';
  let canvas = null, ctx = null;
  let clockSamples = [], clockOffset = null, lastRtt = null;
  let frameNumber = 0;
  const inFlight = new Map();   // frame number → timing, until the frame is shown
  let stats = newStatsWindow();

  // The pointer is drawn on its own transparent layer, so moving it never waits for video.
  let pointerCanvas = null, pointerCtx = null;
  let pointerShape = null, pointerState = null, pointerDrawn = null;
  let pointerMessages = 0;      // for the overlay's diagnostic line

  const nextFrame = (typeof requestAnimationFrame === 'function')
    ? cb => requestAnimationFrame(cb)
    : cb => setTimeout(cb, 0);

  function status(text) { emit({ type: 'status', text }); }

  /** Encrypts and sends a text message, in order, once the connection is authenticated. */
  function sendText(text) {
    if (!channel || !ws || ws.readyState !== WebSocket.OPEN) return;
    const socket = ws;
    const sealed = channel.seal(PaneportProtocol.KIND_TEXT, encoder.encode(text));
    sendChain = sendChain
      .then(() => sealed)
      .then(bytes => { if (socket.readyState === WebSocket.OPEN) socket.send(bytes); })
      .catch(() => {});
  }

  // ---------- stats ----------

  function newStatsWindow() {
    return { total: [], encode: [], network: [], decode: [], browser: [], pointer: [], shown: 0, bytes: 0, drops: 0 };
  }

  function recordFrame(timing, decodedAt, shownAt) {
    stats.shown++;
    stats.decode.push(decodedAt - timing.arrivedAt);
    stats.browser.push(shownAt - decodedAt);
    if (clockOffset === null) return;
    stats.encode.push((timing.sentMicros - timing.capturedMicros) / 1000);
    stats.network.push(Math.max(0, timing.arrivedAt + clockOffset - timing.sentMicros / 1000));
    stats.total.push(shownAt + clockOffset - timing.capturedMicros / 1000);
  }

  function reportStats() {
    if (!session || !channel || !ws || ws.readyState !== WebSocket.OPEN) { stats = newStatsWindow(); return; }
    const avg = PaneportProtocol.average;
    const summary = {
      total: avg(stats.total), encode: avg(stats.encode), network: avg(stats.network),
      decode: avg(stats.decode), browser: avg(stats.browser), pointer: avg(stats.pointer),
      rtt: lastRtt, fps: stats.shown, mbps: stats.bytes * 8 / 1e6, drops: stats.drops,
    };
    sendText('s:' + JSON.stringify(summary));
    emit({
      type: 'stats', stats: summary, worst: PaneportProtocol.maximum(stats.total),
      width: canvas ? canvas.width : 0, height: canvas ? canvas.height : 0, synced: clockOffset !== null,
      pointerInfo: {
        messages: pointerMessages, hasShape: !!pointerShape,
        visible: !!(pointerState && pointerState.visible),
        x: pointerState ? Math.round(pointerState.x) : null, y: pointerState ? Math.round(pointerState.y) : null,
        layer: pointerCanvas ? pointerCanvas.width + '×' + pointerCanvas.height : 'none',
      },
    });
    pointerMessages = 0;
    stats = newStatsWindow();
  }

  // ---------- clock sync ----------

  function ping() {
    sendText('p:' + performance.now());
  }

  function onPong(text) {
    const sample = PaneportProtocol.clockSample(text, performance.now());
    lastRtt = sample.rtt;
    clockSamples.push(sample);
    if (clockSamples.length > 20) clockSamples.shift();
    clockOffset = PaneportProtocol.bestOffset(clockSamples);
  }

  // ---------- pointer ----------

  function matchPointerLayerToVideo() {
    if (!pointerCanvas || !canvas) return;
    if (pointerCanvas.width !== canvas.width || pointerCanvas.height !== canvas.height) {
      pointerCanvas.width = canvas.width;
      pointerCanvas.height = canvas.height;
      pointerDrawn = null;
    }
  }

  function drawPointer() {
    if (!pointerCtx) return;
    if (pointerDrawn) {
      const d = pointerDrawn;
      pointerCtx.clearRect(d.x - 2, d.y - 2, d.w + 4, d.h + 4);
      pointerDrawn = null;
    }
    if (!pointerState || !pointerState.visible) return;
    if (!pointerShape) { drawFallbackArrow(); return; }
    const x = Math.round(pointerState.x - pointerShape.hx);
    const y = Math.round(pointerState.y - pointerShape.hy);
    pointerCtx.drawImage(pointerShape.image, x, y, pointerShape.w, pointerShape.h);
    pointerDrawn = { x, y, w: Math.ceil(pointerShape.w), h: Math.ceil(pointerShape.h) };
  }

  /** A plain arrow, used until the Mac's pointer image arrives. */
  function drawFallbackArrow() {
    const x = Math.round(pointerState.x), y = Math.round(pointerState.y);
    const c = pointerCtx;
    c.beginPath();
    c.moveTo(x, y);
    c.lineTo(x, y + 17);
    c.lineTo(x + 4, y + 13);
    c.lineTo(x + 7, y + 20);
    c.lineTo(x + 10, y + 19);
    c.lineTo(x + 7, y + 12);
    c.lineTo(x + 12, y + 12);
    c.closePath();
    c.fillStyle = '#000';
    c.strokeStyle = '#fff';
    c.lineWidth = 1.5;
    c.fill();
    c.stroke();
    pointerDrawn = { x: x - 1, y: y - 1, w: 15, h: 23 };
  }

  function onPointerMove(text) {
    pointerState = PaneportProtocol.parsePointerMove(text);
    pointerMessages++;
    if (clockOffset !== null && pointerState.visible) {
      stats.pointer.push(Math.max(0, performance.now() + clockOffset - pointerState.micros / 1000));
    }
    drawPointer();
  }

  async function onPointerShape(text) {
    try {
      const shape = JSON.parse(text.slice(2));
      const binary = atob(shape.png);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      const image = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
      if (pointerShape && pointerShape.image.close) pointerShape.image.close();
      pointerShape = { image, w: shape.w, h: shape.h, hx: shape.hx, hy: shape.hy };
      drawPointer();
    } catch (e) {
      // A bad shape just keeps the previous one.
    }
  }

  // ---------- video ----------

  function makeDecoder() {
    if (decoder && decoder.state !== 'closed') decoder.close();
    configured = false;
    waitingForKeyframe = true;
    inFlight.clear();
    decoder = new VideoDecoder({
      output: frame => {
        const decodedAt = performance.now();
        const timing = inFlight.get(frame.timestamp);
        inFlight.delete(frame.timestamp);
        if (!ctx) { frame.close(); return; }
        if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
          canvas.width = frame.displayWidth;
          canvas.height = frame.displayHeight;
          matchPointerLayerToVideo();
          drawPointer();
        }
        ctx.drawImage(frame, 0, 0);
        frame.close();
        // The browser shows the drawing on its next frame; count that as "on screen".
        if (timing) nextFrame(() => recordFrame(timing, decodedAt, performance.now()));
      },
      error: e => {
        status('decoder error (' + codec + '): ' + e.name + ': ' + e.message);
        makeDecoder();
        requestKeyframe();
      },
    });
  }

  function requestKeyframe() {
    sendText('k');
  }

  function onFrame(bytes, arrivedAt) {
    const frame = PaneportProtocol.parseFrame(bytes);
    if (!frame) return;
    stats.bytes += bytes.byteLength;

    if (frame.isKeyframe && !configured) {
      const found = PaneportProtocol.codecFromAnnexB(frame.payload);
      if (!found) return;
      codec = found;
      decoder.configure({ codec, optimizeForLatency: true, hardwareAcceleration: 'prefer-hardware' });
      configured = true;
    }
    if (!configured || (waitingForKeyframe && !frame.isKeyframe)) return;

    if (!frame.isKeyframe && decoder.decodeQueueSize > MAX_DECODE_QUEUE) {
      waitingForKeyframe = true;
      stats.drops++;
      requestKeyframe();
      return;
    }
    waitingForKeyframe = false;

    frameNumber++;
    inFlight.set(frameNumber, { capturedMicros: frame.capturedMicros, sentMicros: frame.sentMicros, arrivedAt });
    if (inFlight.size > 120) inFlight.delete(inFlight.keys().next().value);
    decoder.decode(new EncodedVideoChunk({
      type: frame.isKeyframe ? 'key' : 'delta', timestamp: frameNumber, data: frame.payload,
    }));
  }

  // ---------- connection ----------

  /**
   * The Mac's hello carries a challenge. Answer it with proof that this browser knows its
   * device secret; from then on both sides encrypt everything with this connection's keys.
   */
  function onHello(text, socket) {
    const hello = PaneportProtocol.parseHello(text);
    if (!hello) return;
    if (hello.protocol !== PaneportProtocol.VERSION) {
      refused = true;
      status('This page (protocol ' + PaneportProtocol.VERSION + ') doesn\'t match the Mac (protocol ' +
        hello.protocol + ', Paneport ' + hello.app + '). Reload the page, or open the Mac\'s address and save it again.');
      socket.close();
      return;
    }
    const P = PaneportProtocol;
    const challenge = P.hexToBytes(hello.challenge || '');
    const nonce = P.randomBytes(16);
    channelReady = (async () => {
      const proof = await P.authProof(session.secret, challenge, nonce);
      socket.send('a:' + JSON.stringify({ device: session.device, nonce: P.bytesToHex(nonce), proof: P.bytesToHex(proof) }));
      return P.viewerChannel(await P.sessionKeys(session.secret, challenge, nonce));
    })();
    channelReady.then(ready => {
      if (socket !== ws) return;
      channel = ready;
      status('');
      for (let i = 0; i < 5; i++) setTimeout(ping, i * 100);   // quick first clock sync
      clearInterval(pingTimer);
      pingTimer = setInterval(ping, PING_INTERVAL_MS);
    }, () => socket.close());
  }

  /** Plain text before authentication: the hello, or the Mac refusing this device. */
  function onHandshake(text, socket) {
    if (text.startsWith('h:')) onHello(text, socket);
    else if (text.startsWith('x:')) {
      refused = true;
      emit({ type: 'unpaired' });
    }
  }

  /** An encrypted message: decrypted as soon as it arrives, handled strictly in order. */
  function onSecure(data, socket) {
    if (!channelReady) { socket.close(); return; }
    const arrivedAt = performance.now();
    const opened = channelReady.then(ready => ready.open(new Uint8Array(data)));
    receiveChain = receiveChain.then(() => opened).then(message => {
      if (socket !== ws) return;
      if (message.kind === PaneportProtocol.KIND_FRAME) onFrame(message.payload, arrivedAt);
      else if (message.kind === PaneportProtocol.KIND_TEXT) onText(decoder8.decode(message.payload));
    }, () => {
      if (socket === ws) { status('a message from the Mac failed its check; reconnecting…'); socket.close(); }
    });
  }

  function onText(text) {
    if (text.startsWith('m:')) onPointerMove(text);
    else if (text.startsWith('c:')) onPointerShape(text);
    else if (text.startsWith('q:')) onPong(text);
    else if (text.startsWith('o:')) onOptions(text);
  }

  /** What the Mac allows, such as using this PC's keyboard and mouse on it. */
  function onOptions(text) {
    let options = {};
    try { options = JSON.parse(text.slice(2)); } catch (e) {}
    emit({ type: 'options', control: options.control === true });
  }

  function connect() {
    if (!session) return;
    makeDecoder();
    clockSamples = [];
    clockOffset = null;
    lastRtt = null;
    channel = channelReady = null;
    receiveChain = Promise.resolve();
    sendChain = Promise.resolve();
    refused = false;
    status('connecting…');

    const socket = new WebSocket('ws://' + session.host + ':' + session.port);
    ws = socket;
    socket.binaryType = 'arraybuffer';
    socket.onopen = () => status('checking this device with the Mac…');
    socket.onclose = () => {
      clearInterval(pingTimer);
      channel = null;
      emit({ type: 'options', control: false });
      if (socket !== ws) return;
      if (refused) return;
      status('disconnected, retrying…');
      retryTimer = setTimeout(connect, RECONNECT_DELAY_MS);
    };
    socket.onmessage = e => {
      if (typeof e.data === 'string') onHandshake(e.data, socket);
      else onSecure(e.data, socket);
    };
  }

  function stop() {
    session = null;
    clearTimeout(retryTimer);
    clearInterval(pingTimer);
    clearInterval(statsTimer);
    if (ws) { ws.onclose = null; ws.close(); ws = null; }
    channel = channelReady = null;
    if (decoder && decoder.state !== 'closed') decoder.close();
    decoder = null;
    canvas = ctx = null;
    pointerCanvas = pointerCtx = null;
    pointerState = pointerDrawn = null;
    inFlight.clear();
  }

  return function handle(message) {
    if (message.type === 'start') {
      stop();
      if (typeof VideoDecoder === 'undefined') { emit({ type: 'unsupported' }); return; }
      session = {
        host: message.host, port: message.port, name: message.name,
        device: message.device, secret: PaneportProtocol.hexToBytes(message.secret),
      };
      canvas = message.canvas;
      ctx = canvas.getContext('2d', { alpha: false, desynchronized: true });
      pointerCanvas = message.pointer || null;
      pointerCtx = pointerCanvas ? pointerCanvas.getContext('2d', { desynchronized: true }) : null;
      statsTimer = setInterval(reportStats, 1000);
      connect();
    } else if (message.type === 'stop') {
      stop();
    } else if (message.type === 'input') {
      sendText(message.text);
    }
  };
}

// =============================================================================
// Page
// =============================================================================

let engineMode = null;        // 'worker' or 'inline'
let worker = null, inlineEngine = null;

function useInlineEngine(reason) {
  if (worker) { worker.terminate(); worker = null; }
  if (engineMode !== 'inline') console.warn('Paneport: decoding on the main thread (' + reason + ')');
  engineMode = 'inline';
  inlineEngine = PaneportEngine(onEngineMessage);
}

function startEngine() {
  if (!HTMLCanvasElement.prototype.transferControlToOffscreen) { useInlineEngine('no OffscreenCanvas'); return; }
  try {
    const source =
      'const PaneportProtocol = (' + PaneportProtocolFactory.toString() + ')();\n' +
      'const PaneportEngine = ' + PaneportEngine.toString() + ';\n' +
      'const handle = PaneportEngine(m => self.postMessage(m));\n' +
      'self.onmessage = e => handle(e.data);\n';
    worker = new Worker(URL.createObjectURL(new Blob([source], { type: 'text/javascript' })));
    worker.onmessage = e => onEngineMessage(e.data);
    worker.onerror = e => {
      if (e.preventDefault) e.preventDefault();
      if (engineMode !== 'worker') return;
      useInlineEngine('worker error: ' + (e.message || 'unknown'));
      if (current) startSession();
    };
    engineMode = 'worker';
  } catch (e) {
    useInlineEngine('worker blocked: ' + e.message);
  }
}

/** Fresh video and pointer canvases (a canvas can only be handed to a worker once). */
function newCanvases() {
  const video = document.createElement('canvas');
  video.id = 'screen';
  const oldVideo = document.getElementById('screen');
  if (oldVideo) oldVideo.replaceWith(video); else document.body.prepend(video);

  const pointer = document.createElement('canvas');
  pointer.id = 'pointer';
  pointer.style.zIndex = '1';
  pointer.style.pointerEvents = 'none';
  const oldPointer = document.getElementById('pointer');
  if (oldPointer) oldPointer.replaceWith(pointer); else video.after(pointer);
  return { video, pointer };
}

function startSession() {
  const { video, pointer } = newCanvases();
  const credentials = loadCredentials(currentHost());
  if (!credentials) { leave(); return; }
  const message = {
    type: 'start', host: currentHost().split(':')[0], port: current.port, name: current.name,
    device: credentials.device, secret: credentials.secret,
  };
  if (engineMode === 'worker') {
    message.canvas = video.transferControlToOffscreen();
    message.pointer = pointer.transferControlToOffscreen();
    worker.postMessage(message, [message.canvas, message.pointer]);
  } else {
    message.canvas = video;
    message.pointer = pointer;
    inlineEngine(message);
  }
}

function sendInput(text) {
  if (engineMode === 'worker' && worker) worker.postMessage({ type: 'input', text });
  else if (inlineEngine) inlineEngine({ type: 'input', text });
}

function stopSession() {
  if (engineMode === 'worker' && worker) worker.postMessage({ type: 'stop' });
  else if (inlineEngine) inlineEngine({ type: 'stop' });
  newCanvases();
}

// ---------- stats overlay ----------

const statsEl = document.createElement('div');
statsEl.style.cssText =
  'position:fixed;top:10px;right:10px;z-index:5;padding:10px 12px;border-radius:8px;' +
  'background:rgba(0,0,0,.72);color:#ddd;font:12px/1.5 ui-monospace,Consolas,monospace;white-space:pre;' +
  'pointer-events:none;display:none;border:1px solid rgba(255,255,255,.12)';
document.body.appendChild(statsEl);

let showStats = true;
try { showStats = localStorage.getItem(STATS_KEY) !== '0'; } catch (e) {}

document.addEventListener('keydown', e => {
  if ((e.key === 's' || e.key === 'S') && current) {
    showStats = !showStats;
    try { localStorage.setItem(STATS_KEY, showStats ? '1' : '0'); } catch (err) {}
    statsEl.style.display = showStats ? 'block' : 'none';
  }
});

const ms = v => (v === null || v === undefined) ? '   –  ' : (v < 10 ? v.toFixed(1) : v.toFixed(0)).padStart(5) + ' ms';

function renderStats(m) {
  const s = m.stats;
  statsEl.style.display = showStats ? 'block' : 'none';
  statsEl.textContent =
    current.name + ' · ' + m.width + '×' + m.height + ' · ' + (engineMode === 'worker' ? 'worker' : 'main thread') + '\n' +
    (m.synced ? '' : 'syncing clocks…\n') +
    'delay        ' + ms(s.total) + '   max ' + ms(m.worst) + '\n' +
    ' encode Mac  ' + ms(s.encode) + '\n' +
    ' network     ' + ms(s.network) + '\n' +
    ' decode PC   ' + ms(s.decode) + '\n' +
    ' browser     ' + ms(s.browser) + '\n' +
    (s.pointer !== null ? 'pointer      ' + ms(s.pointer) + '   (drawn on PC)\n' : '') +
    pointerDiagnostics(m.pointerInfo) +
    'round trip   ' + ms(s.rtt) + '\n' +
    String(s.fps).padStart(3) + ' fps · ' + s.mbps.toFixed(1) + ' Mbit/s · ' + s.drops + ' dropped\n' +
    '+ monitor lag (not measured) · ' + (controlling ? 'keyboard and mouse go to the Mac · hold Esc to leave' : 'S hides');
}

/** One line saying whether pointer updates arrive and what the page does with them. */
function pointerDiagnostics(p) {
  if (!p) return '';
  if (p.messages === 0 && p.x === null) return 'pointer: no updates from the Mac yet\n';
  return 'pointer: ' + p.messages + ' updates/s · ' + (p.visible ? 'on this screen' : 'elsewhere') +
    (p.x !== null ? ' at ' + p.x + ',' + p.y : '') + ' · image ' + (p.hasShape ? 'yes' : 'no') +
    ' · layer ' + p.layer + '\n';
}

function onEngineMessage(m) {
  if (m.type === 'status') {
    statusEl.textContent = m.text;
  } else if (m.type === 'unsupported') {
    if (engineMode === 'worker') {
      useInlineEngine('no decoder in worker');
      if (current) startSession();
    } else {
      help.textContent = 'This browser cannot decode video here. Use Edge or Chrome with the saved page.';
    }
  } else if (m.type === 'stats' && current) {
    renderStats(m);
  } else if (m.type === 'options') {
    setControl(m.control);
  } else if (m.type === 'unpaired') {
    forgetCredentials(currentHost());
    pairingMessage = 'The Mac no longer knows this browser (it was removed or the Mac was reset). Pair it again.';
    if (current) leave(); else renderPicker();
  }
}

// ---------- control: this PC's keyboard and mouse on the Mac ----------

// When the Mac allows it, input over the screen goes to the Mac (docs/PROTOCOL.md, "Control").
// Keys are named by position (KeyboardEvent.code); the Mac's keyboard layout decides what they
// type. In fullscreen, Edge and Chrome let the page have keys like Esc and Ctrl+W (Keyboard
// Lock); press and hold Esc to leave.
let controlling = false;
const heldButtons = new Set();

function setControl(on) {
  if (on === controlling) return;
  controlling = on;
  if (on && navigator.keyboard && navigator.keyboard.lock && document.fullscreenElement) {
    navigator.keyboard.lock().catch(() => {});
  } else if (!on && navigator.keyboard && navigator.keyboard.unlock) {
    navigator.keyboard.unlock();
  }
  if (!on) heldButtons.clear();
}

/** A point in the window, in stream pixels (the picture is letterboxed, object-fit: contain). */
function toStream(clientX, clientY, clamp) {
  if (!current) return null;
  const w = current.width, h = current.height;
  const vw = window.innerWidth, vh = window.innerHeight;
  const scale = Math.min(vw / w, vh / h);
  let x = (clientX - (vw - w * scale) / 2) / scale;
  let y = (clientY - (vh - h * scale) / 2) / scale;
  if (clamp) {
    x = Math.min(Math.max(x, 0), w - 1);
    y = Math.min(Math.max(y, 0), h - 1);
  } else if (x < 0 || y < 0 || x > w - 1 || y > h - 1) {
    return null;
  }
  return { x, y };
}

const usingMac = () => controlling && current !== null;
const MAC_BUTTONS = { 0: 0, 1: 2, 2: 1 };   // browser: left, middle, right → Mac: left, right, middle

function sendMove(e) {
  const p = toStream(e.clientX, e.clientY, heldButtons.size > 0);
  if (p) sendInput('i:m,' + p.x.toFixed(1) + ',' + p.y.toFixed(1));
  return p;
}

document.addEventListener('pointermove', e => {
  if (!usingMac()) return;
  const events = e.getCoalescedEvents ? e.getCoalescedEvents() : [];
  sendMove(events.length ? events[events.length - 1] : e);
});

document.addEventListener('pointerdown', e => {
  if (!usingMac() || !(e.button in MAC_BUTTONS)) return;
  e.preventDefault();
  if (!sendMove(e)) return;   // a click in the black bars
  heldButtons.add(e.button);
  if (e.target.setPointerCapture) { try { e.target.setPointerCapture(e.pointerId); } catch (err) {} }
  sendInput('i:b,' + MAC_BUTTONS[e.button] + ',1');
});

document.addEventListener('pointerup', e => {
  if (!usingMac() || !heldButtons.has(e.button)) return;
  e.preventDefault();
  sendMove(e);
  heldButtons.delete(e.button);
  sendInput('i:b,' + MAC_BUTTONS[e.button] + ',0');
});

document.addEventListener('contextmenu', e => { if (usingMac()) e.preventDefault(); });

document.addEventListener('wheel', e => {
  if (!usingMac()) return;
  e.preventDefault();
  const unit = e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? window.innerHeight : 1;   // lines, pages
  sendInput('i:w,' + (e.deltaX * unit).toFixed(1) + ',' + (e.deltaY * unit).toFixed(1));
}, { passive: false });

function onKey(e, down) {
  if (!usingMac() || !e.code) return false;
  e.preventDefault();
  e.stopImmediatePropagation();
  sendInput('i:k,' + (!down ? 0 : e.repeat ? 2 : 1) + ',' + e.code);
  return true;
}

window.addEventListener('keydown', e => { onKey(e, true); }, true);
window.addEventListener('keyup', e => { onKey(e, false); }, true);
window.addEventListener('blur', () => {
  if (!usingMac()) return;
  heldButtons.clear();
  sendInput('i:r');
});

// ---------- display picker ----------

function renderPicker() {
  const box = document.getElementById('buttons');
  box.textContent = '';
  if (!loadCredentials(currentHost())) { renderPairing(box); return; }
  if (!displays.length) { box.textContent = 'No displays are streaming. Press Start on the Mac.'; return; }
  for (const d of displays) {
    const button = document.createElement('button');
    button.className = 'display';
    button.textContent = d.name;
    const size = document.createElement('small');
    size.textContent = d.width + ' × ' + d.height;
    button.appendChild(size);
    button.onclick = () => begin(d);
    box.appendChild(button);
  }
}

// ---------- pairing ----------

let pairingMessage = '';

/** The form that pairs this browser with the Mac, shown in place of the display buttons. */
function renderPairing(box) {
  const form = document.createElement('form');
  form.style.cssText = 'display:flex;flex-direction:column;gap:12px;align-items:center';

  const intro = document.createElement('div');
  intro.className = 'hint';
  intro.textContent = 'First, pair this browser with the Mac: on the Mac, open Paneport → Connect → ' +
    '"Pair a Device…" and type the code it shows.';

  const code = document.createElement('input');
  code.placeholder = 'XXXX-XXXX-XXXX-XXXX';
  code.autocomplete = 'off';
  code.spellcheck = false;
  code.style.cssText = 'width:14em;text-align:center;letter-spacing:.08em;font-family:ui-monospace,Consolas,monospace';

  const name = document.createElement('input');
  name.value = 'Browser on ' + (navigator.userAgent.includes('Windows') ? 'Windows PC' : 'this computer');
  name.title = 'How this browser is listed on the Mac';

  const button = document.createElement('button');
  button.className = 'display';
  button.type = 'submit';
  button.textContent = 'Pair';

  const message = document.createElement('div');
  message.className = 'hint';
  message.style.color = '#fc6';
  message.textContent = pairingMessage;

  const label = (text, input) => {
    const l = document.createElement('label');
    l.className = 'hint';
    l.append(text + ' ', input);
    return l;
  };
  form.append(intro, label('Code', code), label('Name', name), button, message);
  form.onsubmit = async e => {
    e.preventDefault();
    button.disabled = true;
    message.textContent = 'Pairing…';
    try {
      await pair(currentHost(), code.value, name.value);
      pairingMessage = '';
      renderPicker();
    } catch (err) {
      message.textContent = err.message;
      button.disabled = false;
    }
  };
  box.appendChild(form);
  code.focus();
}

/** Asks the Mac to pair, proving this browser has the code, and keeps the secret it sends back. */
async function pair(host, code, name) {
  const P = PaneportProtocol;
  if (!(window.crypto && crypto.subtle)) {
    throw new Error('This page can\'t pair from a plain network address. Save it (Ctrl+S) and open the saved file.');
  }
  if (P.normalizeCode(code).length !== 16) throw new Error('The code has 16 letters and digits.');
  const key = await P.pairKey(code);
  const nonce = P.randomBytes(16);
  const proof = await P.pairProof(key, nonce);
  const query = '?name=' + encodeURIComponent(name) + '&nonce=' + P.bytesToHex(nonce) + '&proof=' + P.bytesToHex(proof);
  let response;
  try {
    response = await fetch('http://' + host + '/pair' + query, { cache: 'no-store' });
  } catch (e) {
    throw new Error('Can\'t reach the Mac at ' + host + '.');
  }
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    const reasons = {
      'wrong-code': 'That code doesn\'t match the one on the Mac. Check it and try again.',
      'too-many-attempts': 'Too many wrong codes. Get a new code on the Mac.',
      'no-code': 'The Mac isn\'t showing a code (or it expired). Press "Pair a Device…" on the Mac.',
    };
    throw new Error(reasons[body.error] || 'The Mac refused to pair (' + response.status + ').');
  }
  let secret;
  try {
    secret = await P.openSealedSecret(key, P.hexToBytes(body.sealNonce), P.hexToBytes(body.sealed), body.device);
  } catch (e) {
    throw new Error('The Mac\'s answer didn\'t check out. Try again with a new code.');
  }
  saveCredentials(host, { device: body.device, secret: P.bytesToHex(secret) });
}

/** Offers the Windows app when the Mac has one to download. */
async function showDownloadLink() {
  const existing = document.getElementById('download');
  if (existing) existing.remove();
  try {
    const host = hostEl.value.trim();
    const response = await fetch('http://' + host + '/version', { cache: 'no-store' });
    const info = await response.json();
    if (!info.windowsReceiver || !navigator.userAgent.includes('Windows')) return;
    const link = document.createElement('a');
    link.id = 'download';
    link.className = 'hint';
    link.href = 'http://' + host + info.windowsReceiver.path;
    link.textContent = 'Get the Paneport app for Windows (version ' + info.windowsReceiver.version + ') for even lower delay';
    link.style.color = '#0a84ff';
    document.getElementById('buttons').after(link);
  } catch (e) {
    // An older Mac app without /version: no download to offer.
  }
}

async function loadDisplayList() {
  try {
    const response = await fetch('http://' + hostEl.value.trim() + '/displays.json', { cache: 'no-store' });
    displays = await response.json();
  } catch (e) {
    displays = (typeof BAKED !== 'undefined') ? BAKED : [];
  }
  renderPicker();
  showDownloadLink();
}

hostEl.addEventListener('change', () => {
  saveHost(hostEl.value.trim());
  loadDisplayList();
});

function begin(display) {
  if (!('VideoDecoder' in window)) return;
  if (!loadCredentials(currentHost())) { renderPicker(); return; }
  current = display;
  saveHost(hostEl.value.trim());
  panel.classList.add('hidden');
  document.documentElement.requestFullscreen().catch(() => {});
  if (navigator.wakeLock) navigator.wakeLock.request('screen').catch(() => {});
  if (!engineMode) startEngine();
  startSession();
}

function leave() {
  if (controlling) sendInput('i:r');
  setControl(false);
  current = null;
  stopSession();
  statusEl.textContent = '';
  statsEl.style.display = 'none';
  panel.classList.remove('hidden');
  loadDisplayList();
}

document.addEventListener('fullscreenchange', () => { if (!document.fullscreenElement && current) leave(); });
document.addEventListener('visibilitychange', () => {
  if (!document.hidden && current && navigator.wakeLock) navigator.wakeLock.request('screen').catch(() => {});
});

renderPicker();
loadDisplayList();
})();
