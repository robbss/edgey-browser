// Runs in a hidden page while something is shared, and sends the files to those who open the links.
// Edgey hands over each file as a read-only handle; this page can't reach any other file.
"use strict";

const BLOCK = 1024 * 1024;         // read from the disk at a time
const QUEUED = 8 * 1024 * 1024;    // handed to WebRTC, but not sent yet
const WINDOW = 32 * 1024 * 1024;   // sent, but not saved on the other side yet
const MAX_PEERS = 30;

const relays = new Relays();
const shares = new Map();
const tell = message => chrome.webview.postMessage(message);

class Share {
  peers = new Map();
  sent = 0;
  done = 0;

  constructor(key, name, handle) {
    Object.assign(this, { key, name, handle });
  }

  async start() {
    if (!await this.file()) return;
    this.line = await Line.open(relays, this.key, m => m.type === "offer" && this.answer(m));
    if (shares.get(this.key) !== this) this.line.close();
  }

  /// The file, or nothing when it is no longer the one that was shared.
  async file() {
    try {
      const file = await this.handle.getFile();
      this.mark ??= [file.size, file.lastModified];
      if (file.size === this.mark[0] && file.lastModified === this.mark[1]) return file;
    } catch { /* moved or deleted */ }
    if (shares.get(this.key) === this) {
      this.stop();
      tell({ type: "changed", key: this.key });
    }
    return null;
  }

  async answer({ id, sdp }) {
    const known = this.peers.get(id);
    if (known) {
      if (known.answer) this.line.send(known.answer);
      return;
    }
    if (this.peers.size >= MAX_PEERS) return;
    const pc = new RTCPeerConnection(ICE);
    const peer = { pc, wake() {}, saved: 0, receiving: false };
    this.peers.set(id, peer);
    peer.drop = () => {
      if (!this.peers.delete(id)) return;
      pc.close();
      peer.wake();
      this.report();
    };
    lost(pc).then(peer.drop);
    pc.ondatachannel = e => this.serve(e.channel, peer);
    setTimeout(() => pc.connectionState !== "connected" && peer.drop(), 45000);
    try {
      await pc.setRemoteDescription({ type: "offer", sdp });
      await pc.setLocalDescription();
      await gathered(pc);
      peer.answer = { type: "answer", id, sdp: pc.localDescription.sdp };
      await this.line.send(peer.answer);
    } catch {
      peer.drop();
    }
  }

  async serve(channel, peer) {
    peer.channel = channel;
    channel.binaryType = "arraybuffer";
    channel.bufferedAmountLowThreshold = QUEUED / 4;
    channel.onbufferedamountlow = () => peer.wake();
    channel.onclose = peer.drop;
    channel.onmessage = e => {
      let m;
      try { m = JSON.parse(e.data); } catch { return; }
      if (m.type === "get") this.send(channel, peer, Math.max(0, Number(m.from) || 0));
      if (m.type === "saved") peer.saved = Number(m.bytes) || 0;
      if (m.type === "done" && peer.receiving) {
        peer.receiving = false;
        this.done++;
        this.report();
      }
      peer.wake();
    };
    const file = await this.file();
    if (!file) return;
    const about = JSON.stringify({ type: "file", name: this.name, size: file.size, modified: file.lastModified });
    if (channel.readyState === "open") channel.send(about);
    else channel.onopen = () => channel.send(about);
  }

  async send(channel, peer, from) {
    const file = await this.file();
    if (!file) return;
    const run = peer.run = {};
    peer.saved = from;
    peer.receiving = true;
    this.report();
    try {
      for (let at = from; at < file.size;) {
        // Fails when the file was changed after it was opened.
        const block = new Uint8Array(await file.slice(at, at + BLOCK).arrayBuffer());
        for (let i = 0; i < block.length; i += CHUNK) {
          while (channel.readyState === "open" && peer.run === run
            && (channel.bufferedAmount > QUEUED || at + i - peer.saved > WINDOW)) {
            await new Promise(done => { peer.wake = done; });
          }
          if (channel.readyState !== "open" || peer.run !== run) return;
          const part = block.subarray(i, i + CHUNK);
          channel.send(part);
          this.sent += part.length;
        }
        at += block.length;
        this.report();
      }
    } catch {
      if (await this.file()) peer.drop();
    }
  }

  /// Tells Edgey how it goes, at most once a second.
  report() {
    if (this.reporting) return;
    this.reporting = setTimeout(() => {
      this.reporting = 0;
      const peers = [...this.peers.values()].filter(p => p.receiving).length;
      if (shares.get(this.key) === this) tell({ type: "progress", key: this.key, peers, sent: this.sent, done: this.done });
    }, 1000);
  }

  stop() {
    shares.delete(this.key);
    this.line?.close();
    for (const peer of this.peers.values()) {
      peer.run = null;
      if (peer.channel?.readyState === "open") peer.channel.send(JSON.stringify({ type: "gone" }));
      setTimeout(peer.drop, 1000);
    }
  }
}

chrome.webview.addEventListener("message", e => {
  const { type, key, name } = e.data;
  if (type === "add" && !shares.has(key)) {
    const share = new Share(key, name, e.additionalObjects[0]);
    shares.set(key, share);
    share.start();
  }
  if (type === "remove") shares.get(key)?.stop();
});
// A file that was changed, moved or deleted is no longer the one that was shared.
setInterval(() => shares.forEach(s => s.file()), 10000);
// Sending something now and then shows which connections died unnoticed, so that they are renewed.
setInterval(() => relays.sockets.forEach(ws => relays.ask(ws)), 120000);
tell({ type: "ready" });
