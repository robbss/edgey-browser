// Lets two browsers find each other for a file that is shared from Edgey. Used by the page that
// people open (get.html) and by the hidden page in Edgey that sends the file.
//
// The two exchange one offer and one answer through public Nostr relays, encrypted with a key that
// is only in the link. After that the file goes straight from one computer to the other (WebRTC).
"use strict";

const RELAYS = [
  "wss://relay.primal.net", "wss://nos.lol", "wss://relay.snort.social",
  "wss://nostr.mom", "wss://offchain.pub", "wss://purplerelay.com",
];
const ICE = { iceServers: [{ urls: ["stun:stun.cloudflare.com:3478", "stun:stun.l.google.com:19302"] }] };
const EVENT_KIND = 24817; // 20000-29999: relays pass these on and don't keep them
const CHUNK = 64 * 1024;

const hex = b => Array.from(b, x => x.toString(16).padStart(2, "0")).join("");
const toB64 = b => { let s = ""; for (const x of b) s += String.fromCharCode(x); return btoa(s); };
const fromB64 = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
const fromLinkKey = s => fromB64(s.replace(/-/g, "+").replace(/_/g, "/"));
const utf8 = s => new TextEncoder().encode(s);
const join = (...parts) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const sha256 = async (...parts) => new Uint8Array(await crypto.subtle.digest("SHA-256", join(...parts)));
const sleep = ms => new Promise(done => setTimeout(done, ms));

// ---- Signatures. Relays only take signed messages (BIP-340). Every page load signs with a new,
// meaningless key; what keeps a transfer private is the encryption below.
const P = 2n ** 256n - 2n ** 32n - 977n;
const N = 0xfffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141n;
const G = [0x79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798n,
  0x483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8n];
const mod = (a, m) => ((a % m) + m) % m;
const toInt = b => BigInt("0x" + hex(b));
const toBytes = n => Uint8Array.from(n.toString(16).padStart(64, "0").match(/../g), x => parseInt(x, 16));
function inverse(a) {
  let [r, s, x, y] = [mod(a, P), P, 1n, 0n];
  while (r > 1n) { const q = s / r; [s, r] = [r, s - q * r]; [y, x] = [x, y - q * x]; }
  return mod(x, P);
}
function addPoints(a, b) {
  if (!a || !b) return a || b;
  if (a[0] === b[0] && a[1] !== b[1]) return null;
  const slope = a[0] === b[0] ? 3n * a[0] * a[0] * inverse(2n * a[1]) : (b[1] - a[1]) * inverse(b[0] - a[0]);
  const x = mod(slope * slope - a[0] - b[0], P);
  return [x, mod(slope * (a[0] - x) - a[1], P)];
}
function timesG(k) {
  let sum = null;
  for (let p = G; k; k >>= 1n, p = addPoints(p, p)) if (k & 1n) sum = addPoints(sum, p);
  return sum;
}
const evenKey = d => { const p = timesG(d); return [p[1] & 1n ? N - d : d, toBytes(p[0])]; };
const tagged = async (tag, ...parts) => { const t = await sha256(utf8(tag)); return sha256(t, t, ...parts); };
async function schnorr(message, d, pub, random) {
  const mask = await tagged("BIP0340/aux", random);
  const seed = await tagged("BIP0340/nonce", toBytes(d).map((x, i) => x ^ mask[i]), pub, message);
  const [k, r] = evenKey(mod(toInt(seed), N));
  const e = toInt(await tagged("BIP0340/challenge", r, pub, message));
  return join(r, toBytes(mod(k + e * d, N)));
}

// ---- Relays: one set of connections for all the topics this page follows.
class Relays {
  topics = new Map();
  sockets = new Map();
  seen = new Set();
  recent = [];
  signer = evenKey(mod(toInt(crypto.getRandomValues(new Uint8Array(32))), N - 1n) + 1n);

  follow(topic, onMessage) {
    this.topics.set(topic, onMessage);
    for (const url of RELAYS) this.sockets.has(url) ? this.ask(this.sockets.get(url)) : this.connect(url, 0);
  }

  leave(topic) {
    this.topics.delete(topic);
    for (const [url, ws] of this.sockets) {
      if (this.topics.size) { this.ask(ws); continue; }
      this.sockets.delete(url);
      ws.close();
    }
  }

  ask(ws) {
    if (ws.readyState === 1) ws.send(JSON.stringify(["REQ", "edgey", { kinds: [EVENT_KIND], "#x": [...this.topics.keys()] }]));
  }

  connect(url, failures) {
    if (!this.topics.size) return;
    const ws = new WebSocket(url);
    let opened = 0;
    this.sockets.set(url, ws);
    ws.onopen = () => {
      opened = Date.now();
      this.ask(ws);
      for (const e of this.recent) if (Date.now() - e.at < 15000) ws.send(e.text);
    };
    ws.onmessage = e => {
      let m;
      try { m = JSON.parse(e.data); } catch { return; }
      const event = m[0] === "EVENT" && m[2];
      if (!event || !Array.isArray(event.tags) || this.seen.has(event.id)) return;
      if (this.seen.size > 2000) this.seen.clear();
      this.seen.add(event.id);
      for (const t of event.tags) this.topics.get(t[0] === "x" && t[1])?.(String(event.content));
    };
    ws.onclose = async () => {
      if (this.sockets.get(url) !== ws) return;
      const failed = opened && Date.now() - opened > 60000 ? 0 : failures + 1;
      await sleep(Math.min(2000 * 2 ** failed, 300000));
      if (this.sockets.get(url) !== ws) return;
      this.sockets.delete(url);
      this.connect(url, failed);
    };
  }

  async publish(topic, content) {
    const [d, pub] = this.signer;
    const event = { pubkey: hex(pub), created_at: Math.floor(Date.now() / 1000), kind: EVENT_KIND, tags: [["x", topic]], content };
    const id = await sha256(utf8(JSON.stringify([0, event.pubkey, event.created_at, event.kind, event.tags, content])));
    event.id = hex(id);
    event.sig = hex(await schnorr(id, d, pub, crypto.getRandomValues(new Uint8Array(32))));
    const text = JSON.stringify(["EVENT", event]);
    this.recent = [...this.recent.filter(e => Date.now() - e.at < 15000), { at: Date.now(), text }];
    for (const ws of this.sockets.values()) if (ws.readyState === 1) ws.send(text);
  }
}

/// Encrypted messages between the two who have the key of a link.
class Line {
  static async open(relays, linkKey, onMessage) {
    const line = new Line();
    const secret = await crypto.subtle.importKey("raw", fromLinkKey(linkKey), "HKDF", false, ["deriveBits"]);
    const derive = async info => new Uint8Array(await crypto.subtle.deriveBits(
      { name: "HKDF", hash: "SHA-256", salt: new Uint8Array(), info: utf8("edgey share 1 " + info) }, secret, 256));
    line.key = await crypto.subtle.importKey("raw", await derive("messages"), "AES-GCM", false, ["encrypt", "decrypt"]);
    line.topic = hex(await derive("topic"));
    line.relays = relays;
    relays.follow(line.topic, async text => {
      try {
        const data = fromB64(text);
        const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv: data.subarray(0, 12) }, line.key, data.subarray(12));
        onMessage(JSON.parse(new TextDecoder().decode(plain)));
      } catch { /* not from someone with the link */ }
    });
    return line;
  }

  async send(message) {
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const data = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, this.key, utf8(JSON.stringify(message)));
    await this.relays.publish(this.topic, toB64(join(iv, new Uint8Array(data))));
  }

  close() { this.relays.leave(this.topic); }
}

/// Resolves when the other side is gone. One that vanishes, without saying so, only ever counts as
/// "disconnected"; that also happens for a moment on a bad network.
const lost = pc => new Promise(done => {
  let timer;
  pc.addEventListener("connectionstatechange", () => {
    clearTimeout(timer);
    if (["failed", "closed"].includes(pc.connectionState)) done();
    if (pc.connectionState === "disconnected") timer = setTimeout(done, 5000);
  });
});

/// Resolves once the connection knows its own addresses, so that one message can carry them all.
const gathered = pc => Promise.race([sleep(4000), new Promise(done => {
  const check = () => pc.iceGatheringState === "complete" && done();
  pc.addEventListener("icegatheringstatechange", check);
  check();
})]);
