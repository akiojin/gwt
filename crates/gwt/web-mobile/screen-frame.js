// The computer's own screens on the phone (Issue #6476). They run in a frame
// that has no keys and no network, and see `screen.html` for what else it
// lacks. What a page in there asks goes to the one computer it came from, which
// decides about each kind of request. What it wants of this page is looked at
// here, and never becomes a part of this page.

import { THERE } from "./device.js";
import { say } from "./say.js";

const NAME = "gwt-screens";
const STORE = "files";
/// A frame of the connection holds 16 KiB; a character takes up to four bytes.
const PART_CHARS = 3_500;
const MOST_PACKED = 4 * 1024 * 1024;
const MOST_TEXT = 32 * 1024 * 1024;
const FILES_MS = 60_000;
/// A file goes in parts, and more of them once the computer has written these.
const FILE_PART = 12_000;
const FILE_PARTS = 16;
const MOST_FILE = 50 * 1024 * 1024;
const AWAY_MS = 30_000;
const FILE_NAME_BYTES = 200;
/// How often the pages may start anew by themselves before they are left alone.
const AGAIN_MOST = 3;
const AGAIN_MS = 60_000;

const WHY = {
  computer: say`Do this on ${THERE}.`,
  later: say`This is not on the phone yet. Do it on ${THERE}.`,
  too_long: say`This is too long for the phone.`,
};

const bytesFrom = text => Uint8Array.from(atob(text), character => character.charCodeAt(0));
const hexOf = async bytes => [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))].map(byte => byte.toString(16).padStart(2, "0")).join("");

async function unpacked(bytes) {
  const reader = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip")).getReader();
  const parts = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return new Blob(parts).text();
    size += value.length;
    if (size > MOST_TEXT) throw new Error("too much");
    parts.push(value);
  }
}

/// The files of each computer's screens, kept apart from every other
/// computer's: none can put its own in another's place.
async function run(mode, act) {
  const database = await new Promise((resolve, reject) => {
    const request = indexedDB.open(NAME, 1);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  try {
    return await new Promise((resolve, reject) => {
      const transaction = database.transaction(STORE, mode);
      const request = act(transaction.objectStore(STORE));
      transaction.oncomplete = () => resolve(request.result);
      transaction.onabort = transaction.onerror = () => reject(transaction.error);
    });
  } finally {
    database.close();
  }
}
export const forgetFiles = place => run("readwrite", store => store.delete(place)).catch(() => {});

/// Parts that arrive in order, one whole thing after the other.
class Parts {
  add({ id, index, count, gzip, data_base64: data }) {
    if (index === 0) this.now = { id, count, gzip, parts: [], size: 0 };
    const { now } = this;
    if (now?.id !== id || now.count !== count || now.parts.length !== index) throw new Error("order");
    now.parts.push(bytesFrom(data));
    now.size += now.parts.at(-1).length;
    if (now.size > MOST_PACKED) throw new Error("size");
    if (now.parts.length < count) return null;
    this.now = null;
    const bytes = new Uint8Array(now.size);
    let at = 0;
    for (const part of now.parts) {
      bytes.set(part, at);
      at += part.length;
    }
    return { gzip: now.gzip, bytes };
  }
}

/// The end of a long name, with what kind of file it is. A computer counts the
/// bytes of a name, and some letters have four.
function fileName(name) {
  const letters = [...name.slice(-FILE_NAME_BYTES)];
  while (new TextEncoder().encode(letters.join("")).length > FILE_NAME_BYTES) letters.shift();
  return letters.join("");
}

export class ScreenFrame {
  /// `place` names the computer and its project, `project` is the key of that
  /// project there, and `screens` the names of the screens that the computer
  /// shows on a phone. `openTerminal` and `openQuestions` show this page's own.
  /// `started` hears once the pages are there to be seen, and `shows` which of
  /// them is.
  constructor(element, host, { place, project, screens, openTerminal, openQuestions, started = () => {}, shows = () => {}, dark = () => false, open = window.open.bind(window) }) {
    this.at = `/p/${project}?view=issues`;
    Object.assign(this, { element, host, place, project, screens, openTerminal, openQuestions, started, shows, dark, open });
    this.connection = null;
    this.shown = false;
    this.wanted = false;
    this.opened = false;
    this.starts = [];
    this.arriving = { files: new Parts(), events: new Parts() };
    this.sending = [];
    this.uploads = 0;
    // What was unpacked first is told first.
    this.turn = Promise.resolve();
    this.note = element("p", { className: "note screen-note", role: "status", hidden: true });
    host.append(this.note);
  }

  /// The computer is there, over a new connection.
  follows(connection) {
    // A page that already waits for this one is not told a second time.
    if (this.connection) this.ended();
    this.connection = connection;
    if (this.shown) this.show();
  }

  /// The connection ended. The pages show that themselves and ask again.
  ended() {
    this.connection = null;
    this.files?.reject(new Error("ended"));
    this.close();
  }

  close() {
    this.opened = false;
    for (const { id } of this.sending.splice(0)) this.toldOf(id, { problem: say`The connection was lost before the file arrived. Try again.` });
    this.arriving.events = new Parts();
    this.port?.postMessage({ closed: true });
  }

  /// The person looks at the computer's screens.
  show() {
    clearTimeout(this.leaving);
    this.shown = true;
    if (!this.connection) return;
    if (this.port) this.connect();
    else this.load().catch(() => this.connection && this.say(say`The screens of ${THERE} did not arrive. Choose Tasks again.`));
  }

  /// One of the screens, at once or when the pages are there.
  choose(screen) {
    this.chosen = screen;
    if (this.running) this.port.postMessage({ screen });
  }

  /// They look at something else, often only for a moment.
  away(after = AWAY_MS) {
    clearTimeout(this.leaving);
    // A file that is on its way arrives first.
    if (this.shown) this.leaving = setTimeout(() => this.sending.length ? this.away(after) : this.rest(), after);
  }

  /// They look at something else for longer, so the computer sends nothing.
  rest() {
    clearTimeout(this.leaving);
    this.shown = false;
    this.connection?.send({ type: "screen", on: false });
    this.close();
  }

  async load() {
    if (this.loading) return this.loading;
    this.host.setAttribute("aria-busy", "true");
    this.loading = this.fetchFiles().then(files => this.draw(files)).finally(() => {
      this.loading = null;
      this.host.removeAttribute("aria-busy");
    });
    return this.loading;
  }

  async fetchFiles() {
    const kept = await run("readonly", store => store.get(this.place)).catch(() => null);
    const arrived = new Promise((resolve, reject) => {
      this.files = { resolve, reject };
      this.silence = setTimeout(() => reject(new Error("silence")), FILES_MS);
    }).finally(() => clearTimeout(this.silence));
    this.connection?.send({ type: "screen_files", have: kept?.hash ?? null });
    let { hash, bytes } = await arrived;
    if (bytes) {
      // The computer's word for what it sent, checked against what arrived.
      if ((await hexOf(bytes)) !== hash) throw new Error("hash");
      run("readwrite", store => store.put({ hash, bytes }, this.place)).catch(() => {});
    } else if (kept?.hash === hash) ({ bytes } = kept);
    else throw new Error("files");
    return JSON.parse(await unpacked(bytes));
  }

  draw(files) {
    this.loaded = files;
    const frame = this.element("iframe", { title: say`Tasks on ${THERE}` });
    // No `allow-same-origin`: then it could read this phone's keys.
    frame.setAttribute("sandbox", "allow-scripts");
    frame.setAttribute("allow", "clipboard-write");
    const { port1, port2 } = new MessageChannel();
    let loaded = false;
    frame.onload = () => {
      // It went somewhere else by itself, where nothing listens to it.
      if (loaded) return this.again();
      loaded = true;
      frame.contentWindow.postMessage({ files, place: this.at, dark: this.dark(), screens: this.screens }, "*", [port2]);
    };
    port1.onmessage = ({ data }) => this.port === port1 && this.receiveFrom(data);
    this.port = port1;
    this.frame = frame;
    frame.src = new URL("screen.html", import.meta.url).href;
    this.host.append(frame);
  }

  again() {
    this.drop();
    this.starts = [...this.starts.filter(at => Date.now() - at < AGAIN_MS), Date.now()];
    if (this.starts.length > AGAIN_MOST) return this.say(say`The screens of ${THERE} do not stay open on this phone.`);
    this.draw(this.loaded);
  }

  /// To another page of the project, which starts anew there.
  go(address) {
    const url = URL.canParse(address, "https://gwt") ? new URL(address, "https://gwt") : null;
    if (url?.pathname !== `/p/${this.project}`) return this.say(WHY.later);
    this.at = url.pathname + url.search;
    this.chosen = null;
    this.again();
  }

  drop() {
    this.port?.close();
    this.frame?.remove();
    this.port = this.frame = null;
    this.wanted = this.running = false;
  }

  dispose() {
    if (this.shown) this.rest();
    this.drop();
    this.host.replaceChildren();
  }

  /// A page in the frame waits for its computer.
  connect() {
    if (!this.wanted || !this.shown || !this.connection) return;
    this.wanted = false;
    this.opened = false;
    this.connection.send({ type: "screen", on: true });
  }

  toldOf(id, news) {
    this.port?.postMessage({ file: { id, ...news } });
  }

  /// A page sends a file to its computer, one after the other.
  upload(id, file, name) {
    if (!(file instanceof Blob) || !this.opened) return this.toldOf(id, { problem: say`Not connected to the computer.` });
    if (file.size > MOST_FILE) return this.toldOf(id, { problem: say`A phone can send files of up to 50 MB.` });
    this.sending.push({ id, file, name: fileName(String(name)), sent: 0 });
    if (this.sending.length === 1) this.sendNext();
  }

  sendNext() {
    const [next] = this.sending;
    if (!next) return;
    next.number = ++this.uploads;
    const { type, size } = next.file;
    this.connection?.send({ type: "screen_upload", id: next.number, name: next.name, mime_type: type.slice(0, 200) || null, size });
    this.sendParts(next).catch(() => this.takeBack(next.id, say`This phone could not read the file.`));
  }

  async sendParts(next) {
    const end = next.sent + FILE_PART * FILE_PARTS;
    const bytes = new Uint8Array(await next.file.slice(next.sent, end).arrayBuffer());
    if (this.sending[0] !== next) return;
    for (let at = 0; at < bytes.length; at += FILE_PART) {
      this.connection?.send({ type: "screen_upload_part", id: next.number, data_base64: btoa(String.fromCharCode(...bytes.subarray(at, at + FILE_PART))) });
    }
    next.sent += bytes.length;
  }

  /// The person no longer wants it there, or it cannot come.
  takeBack(id, problem) {
    const at = this.sending.findIndex(file => file.id === id);
    if (at < 0) return;
    const [{ number }] = this.sending.splice(at, 1);
    if (problem) this.toldOf(id, { problem });
    if (at) return;
    this.connection?.send({ type: "screen_upload_part", id: number, data_base64: "" });
    this.sendNext();
  }

  /// The computer wrote a part, has the whole, or did not take it.
  uploaded({ id: number, written, upload_id: kept }) {
    const [now] = this.sending;
    if (now?.number !== number) return;
    if (written !== undefined) {
      this.toldOf(now.id, { written });
      if (written === now.sent && written < now.file.size) this.sendParts(now).catch(() => this.takeBack(now.id, say`This phone could not read the file.`));
      return;
    }
    this.sending.shift();
    this.toldOf(now.id, kept ? { kept } : { problem: say`The computer did not take the file.` });
    this.sendNext();
  }

  receiveFrom({ upload, name, id, takeBack, started, shows, connect, disconnect, ask, go, link, terminal, questions, later, failed }) {
    if (started) {
      this.running = true;
      if (this.chosen) this.choose(this.chosen);
      this.started();
    } else if (this.screens.includes(shows)) this.shows(shows);
    else if (upload) this.upload(id, upload, name);
    else if (takeBack) this.takeBack(takeBack);
    else if (connect) {
      this.wanted = true;
      this.connect();
    } else if (disconnect) this.wanted = false;
    else if (typeof ask === "string") this.ask(ask);
    else if (typeof go === "string") this.go(go);
    else if (typeof terminal === "string") this.openTerminal(terminal);
    else if (later) this.say(WHY.later);
    else if (questions) this.openQuestions();
    else if (typeof link === "string") this.follow(link);
    else if (failed) this.say(say`The screens of ${THERE} could not start on this phone.`);
  }

  ask(text) {
    const characters = Array.from(text);
    for (let start = 0; start < characters.length; start += PART_CHARS) {
      const end = start + PART_CHARS;
      this.connection?.send({ type: "screen_ask", part: characters.slice(start, end).join(""), more: end < characters.length });
    }
  }

  /// Only GitHub's own pages open from here, in a window of their own.
  follow(address) {
    const url = URL.canParse(address) ? new URL(address) : null;
    if (url?.protocol === "https:" && url.host === "github.com" && !url.username) this.open(url.href, "_blank", "noopener");
    else this.say(say`Open this link on ${THERE}.`);
  }

  /// One frame of the connection that is about the screens.
  receive(event) {
    if (event.type === "screen_opened") {
      this.opened = true;
      this.arriving.events = new Parts();
      this.port?.postMessage({ open: true });
    } else if (event.type === "screen_closed") {
      this.close();
    } else if (event.type === "screen_refused") {
      this.say(WHY[event.why] ?? WHY.later);
    } else if (event.type === "screen_upload" || event.type === "screen_uploaded") {
      this.uploaded(event);
    } else if (event.type === "screen_files") {
      this.hash = event.hash;
      if (event.same) this.files?.resolve({ hash: event.hash });
    } else if (event.type === "screen_chunk") this.collect(event);
  }

  collect(event) {
    const isFile = event.id === "files";
    // It was for a page that is gone.
    if (!isFile && !this.opened) return;
    let whole;
    try {
      whole = this.arriving[isFile ? "files" : "events"].add(event);
    } catch {
      return isFile ? this.files?.reject(new Error("files")) : this.close();
    }
    if (!whole) return;
    if (isFile) return this.files?.resolve({ hash: this.hash, bytes: whole.bytes });
    const { port } = this;
    const text = whole.gzip ? unpacked(whole.bytes) : new TextDecoder().decode(whole.bytes);
    this.turn = this.turn.then(async () => port?.postMessage({ text: await text })).catch(() => port?.postMessage({ closed: true }));
  }

  say(words) {
    this.note.replaceChildren(words);
    this.note.hidden = false;
    clearTimeout(this.saying);
    this.saying = setTimeout(() => (this.note.hidden = true), 8_000);
  }
}
