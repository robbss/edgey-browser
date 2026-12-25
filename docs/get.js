// The page that opens when someone follows a link to a file that is shared from Edgey.
"use strict";

const $ = id => document.getElementById(id);
const linkKey = location.hash.slice(1);
const WRITE = 1024 * 1024;

let line;
let attempt = null;   // the connection being made or used
let channel = null;   // open connection to the sender
let about = null;     // { name, size, modified } of the shared file
let saving = null;    // { about, out, got, parts, held, queue } once the user clicked Download
let finished = false;

function show(status, help = "") {
  $("status").textContent = status;
  $("help").textContent = help;
  $("help").hidden = !help;
}

function sizeText(n) {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let u = 0;
  while (n >= 1000 && u < 4) { n /= 1024; u++; }
  return `${u && n < 100 ? n.toFixed(1) : Math.round(n)} ${units[u]}`;
}

/// Keeps trying until the sender is found, and again when the connection is lost.
async function connect() {
  let blocked = 0;
  while (!finished) {
    const pc = new RTCPeerConnection(ICE);
    const ch = pc.createDataChannel("file");
    ch.binaryType = "arraybuffer";
    ch.onmessage = onMessage;
    const id = hex(crypto.getRandomValues(new Uint8Array(8)));
    const opened = new Promise(done => { ch.onopen = () => done(true); });
    const ended = Promise.race([lost(pc), new Promise(done => { ch.onclose = done; })]);
    await pc.setLocalDescription();
    await gathered(pc);
    const answered = new Promise(done => { attempt = { id, answer: sdp => pc.setRemoteDescription({ type: "answer", sdp }).then(() => done(true), () => {}) }; });
    const offer = { type: "offer", id, sdp: pc.localDescription.sdp };
    let found = false;
    // Someone who is offline now may come back, so go on asking. A fresh offer now and then keeps
    // its addresses valid.
    for (const wait of [3, 4, 6, 10, 15, 15, 15]) {
      await line.send(offer);
      found = await Promise.race([answered, sleep(wait * 1000)]);
      if (found) break;
      if (!blocked) show(saving ? "Lost the connection. Trying again…" : "Waiting for the sender's computer…", "It has to be on, with Edgey open. The download can start as soon as it is.");
    }
    if (found && await Promise.race([opened, ended, sleep(30000)]) === true) {
      blocked = 0;
      channel = ch;
      await ended;
      channel = null;
      if (finished) return;
      show("Lost the connection. Trying again…");
    } else if (found) {
      blocked++;
      show("Found the sender, but can't connect. Trying again…", "One of the two networks doesn't allow direct connections. Another network, such as a phone's hotspot, often helps.");
      await sleep(3000);
    }
    pc.close();
  }
}

function onMessage(e) {
  if (typeof e.data !== "string") return onData(e.data);
  const m = JSON.parse(e.data);
  if (m.type === "gone") {
    if (finished) return;
    finished = true;
    end("The sender stopped sharing this file");
  }
  if (m.type === "file") {
    about = { name: String(m.name), size: Number(m.size), modified: Number(m.modified) };
    $("name").textContent = about.name;
    $("size").textContent = sizeText(about.size);
    $("size").hidden = false;
    document.title = about.name;
    if (!saving) {
      $("go").hidden = false;
      show("");
    } else if (saving.about.size === about.size && saving.about.modified === about.modified) {
      ask();
    } else {
      finished = true;
      end("The file was changed during the download. Open the link again to get the new one.");
    }
  }
}

function end(text) {
  show(text);
  $("go").hidden = $("bar").hidden = true;
  if (saving) saving.out.abort?.().catch(() => {});
  line.close();
}

/// Asks for the rest of the file, once everything that came in before is saved.
function ask() {
  const s = saving;
  s.held = [];
  s.heldBytes = 0;
  s.queue = s.queue.then(() => {
    if (finished || channel?.readyState !== "open") return;
    s.at = s.got;
    channel.send(JSON.stringify({ type: "get", from: s.got }));
    progress();
  });
}

function progress() {
  const { got, about: { size } } = saving;
  $("bar").value = size ? got / size : 1;
  show(`${sizeText(got)} of ${sizeText(size)}`, "");
}

function onData(data) {
  if (!saving || finished) return;
  const s = saving;
  s.held.push(data);
  s.heldBytes += data.byteLength;
  s.at += data.byteLength;
  if (s.heldBytes < WRITE && s.at < s.about.size) return;
  const block = new Blob(s.held);
  s.held = [];
  s.heldBytes = 0;
  s.queue = s.queue.then(async () => {
    if (finished) return;
    await s.out.write(block);
    s.got += block.size;
    progress();
    if (channel?.readyState === "open") channel.send(JSON.stringify({ type: "saved", bytes: s.got }));
    if (s.got >= s.about.size) await finish();
  }).catch(saveFailed);
}

function saveFailed(e) {
  if (finished) return;
  finished = true;
  end(e?.name === "QuotaExceededError" ? "There isn't enough space for this file." : `The file couldn't be saved. ${e?.message ?? ""}`);
}

async function finish() {
  await saving.out.close();
  finished = true;
  if (channel?.readyState === "open") channel.send(JSON.stringify({ type: "done" }));
  $("bar").hidden = true;
  show("Done. The file is saved on your computer.");
  setTimeout(() => { line.close(); channel?.close(); }, 1500);
}

function offerDownload(blob, name) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
}

/// Where the file goes while it comes in: straight into a file that the user picks, where the
/// browser can do that. Otherwise the browser keeps it, and downloads it when it is complete.
async function openOutput({ name }) {
  if (window.showSaveFilePicker) {
    try {
      return await (await showSaveFilePicker({ suggestedName: name })).createWritable();
    } catch (e) {
      if (e.name === "AbortError") return null;
    }
  }
  try {
    const dir = await navigator.storage.getDirectory();
    for await (const old of dir.keys()) await dir.removeEntry(old).catch(() => {});
    const handle = await dir.getFileHandle(hex(crypto.getRandomValues(new Uint8Array(8))), { create: true });
    const out = await handle.createWritable();
    return {
      write: b => out.write(b),
      abort: () => out.abort(),
      close: async () => { await out.close(); offerDownload(await handle.getFile(), name); },
    };
  } catch { /* not in this browser, or not in its private windows */ }
  const parts = [];
  return { write: async b => { parts.push(b); }, close: async () => offerDownload(new Blob(parts), name) };
}

$("go").onclick = async () => {
  const file = about;
  const out = await openOutput(file);
  if (!out || saving) return;
  saving = { about: file, out, got: 0, at: 0, held: [], heldBytes: 0, queue: Promise.resolve() };
  $("go").hidden = true;
  $("bar").hidden = false;
  navigator.wakeLock?.request("screen").catch(() => {});
  if (channel?.readyState === "open") ask();
  if (!file.size) finish().catch(saveFailed);
};

addEventListener("beforeunload", e => { if (saving && !finished) e.preventDefault(); });
addEventListener("hashchange", () => location.reload());

(async () => {
  if (!/^[\w-]{22}$/.test(linkKey)) {
    $("name").textContent = "This link isn't complete";
    show("Ask the sender to send it again, and copy all of it.");
    return;
  }
  if (!window.RTCPeerConnection || !crypto.subtle) {
    $("name").textContent = "This browser can't fetch the file";
    show("Open the link in a newer browser.");
    return;
  }
  line = await Line.open(new Relays(), linkKey, m => {
    if (m.type === "answer" && m.id === attempt?.id) attempt.answer(m.sdp);
  });
  connect();
})();
