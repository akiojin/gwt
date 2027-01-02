// The computer's own screens on the phone (Issue #6476). They run in a frame
// that has no keys and no network, and see `screen.html` for what else it
// lacks. What a page in there asks goes to the one computer it came from, which
// decides about each kind of request. What it wants of this page is looked at
// here, and never becomes a part of this page.

import { HERE, THERE } from "./device.js";
import { Uploads } from "./uploads.js";
import { say } from "./say.js";

const NAME = "gwt-screens";
const STORE = "files";
/// A frame of the connection holds 16 KiB; a character takes up to four bytes.
const PART_CHARS = 3_500;
const MOST_PACKED = 4 * 1024 * 1024;
const MOST_TEXT = 32 * 1024 * 1024;
const FILES_MS = 60_000;
const AWAY_MS = 30_000;
/// How often the pages may start anew by themselves before they are left alone.
const AGAIN_MOST = 3;
const AGAIN_MS = 60_000;

/// What may open from the computer's screens, in a window of its own: GitHub,
/// and where the makers of the agents sign a person in and show their plan.
/// The text of a sign-in comes from a program, so its links are held to these.
const OPENS = new Set([
  "github.com",
  "claude.ai", "claude.com", "platform.claude.com", "console.anthropic.com",
  "auth.openai.com", "chatgpt.com",
  "accounts.x.ai", "x.ai",
  "accounts.google.com",
]);

const WHY = {
  computer: say`Do this on ${THERE}.`,
  later: say`This is not on the phone yet. Do it on ${THERE}.`,
  sure: say`Nothing was done. Choose it once more, and say yes when you are asked.`,
};
/// What a computer could not send, by the kind of its event.
const LONG = {
  active_work_projection: say`The list of work is too long for this ${HERE}. Look at it on ${THERE}.`,
  active_work_projection_patch: say`The list of work is too long for this ${HERE}. Look at it on ${THERE}.`,
  agent_roster: say`The agent history is too long for this ${HERE}. Look at it on ${THERE}.`,
  finished_work: say`The list of finished tasks is too long for this ${HERE}. Look at it on ${THERE}.`,
  issue_monitor_inbox: say`The list of tasks is too long for this ${HERE}. Look at it on ${THERE}.`,
  issue_monitor_status: say`The list of tasks is too long for this ${HERE}. Look at it on ${THERE}.`,
  knowledge_detail: say`This task is too long for this ${HERE}. Look at it on ${THERE}.`,
  knowledge_entries: say`The list of tasks is too long for this ${HERE}. Look at it on ${THERE}.`,
  knowledge_search_results: say`The list of tasks is too long for this ${HERE}. Look at it on ${THERE}.`,
  repository: say`What you opened is too long for this ${HERE}. Look at it on ${THERE}.`,
  session_history: say`This conversation is too long for this ${HERE}. Look at it on ${THERE}.`,
  session_work: say`This conversation is too long for this ${HERE}. Look at it on ${THERE}.`,
  spec_detail: say`This spec is too long for this ${HERE}. Look at it on ${THERE}.`,
  specs: say`The list of specs is too long for this ${HERE}. Look at it on ${THERE}.`,
  task_notes: say`The notes on this task are too long for this ${HERE}. Look at it on ${THERE}.`,
};
const tooLong = kind => kind
  ? LONG[kind] ?? say`Something on this screen is too long for this ${HERE}. Look at it on ${THERE}.`
  : say`What you sent is too long for this ${HERE}. Make it shorter, or send it on ${THERE}.`;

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

export class ScreenFrame {
  /// `place` names the computer and its project, `project` is the key of that
  /// project there, and `screens` the names of the screens that the computer
  /// shows on a phone. `openTerminal` and `openQuestions` show this page's own.
  /// `started` hears once the pages are there to be seen, and `shows` which of
  /// them is. `uploads` takes their files to the computer.
  constructor(element, host, { place, project, screens, openTerminal, openQuestions, uploads = new Uploads(), started = () => {}, shows = () => {}, dark = () => false, open = window.open.bind(window) }) {
    this.at = `/p/${project}?view=issues`;
    Object.assign(this, { element, host, place, project, screens, openTerminal, openQuestions, uploads, started, shows, dark, open });
    this.connection = null;
    this.shown = false;
    this.wanted = false;
    this.opened = false;
    this.starts = [];
    this.arriving = { files: new Parts(), events: new Parts() };
    // How to take back each file that is on its way for a page.
    this.sending = new Map();
    // What was unpacked first is told first.
    this.turn = Promise.resolve();
    // What was too long since the person came to what they look at.
    this.told = new Set();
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
    for (const id of [...this.sending.keys()]) this.takeBack(id, say`The connection was lost before the file arrived. Try again.`);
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
    this.moved();
    this.chosen = screen;
    if (this.running) this.port.postMessage({ screen });
  }

  /// One task of the project, which the pages open by their address.
  openTask(issue) {
    this.at = `/p/${this.project}?issue=${issue}`;
    this.chosen = null;
    if (!this.loaded) return;
    this.drop();
    this.draw(this.loaded);
  }

  /// They look at something else, often only for a moment.
  away(after = AWAY_MS) {
    this.moved();
    clearTimeout(this.leaving);
    // A file that is on its way arrives first.
    if (this.shown) this.leaving = setTimeout(() => this.sending.size ? this.away(after) : this.rest(), after);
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
    this.moved();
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

  /// A page sends a file to its computer.
  upload(id, file, name) {
    if (!(file instanceof Blob) || !this.opened) return this.toldOf(id, { problem: say`Not connected to the computer.` });
    let ended = false;
    const takeBack = this.uploads.add(file, String(name), news => {
      ended = news.written === undefined;
      if (ended) this.sending.delete(id);
      this.toldOf(id, news);
    });
    if (!ended) this.sending.set(id, takeBack);
  }

  /// The person no longer wants it there, or its page is gone.
  takeBack(id, problem) {
    const takeBack = this.sending.get(id);
    if (!takeBack) return;
    this.sending.delete(id);
    takeBack();
    if (problem) this.toldOf(id, { problem });
  }

  receiveFrom({ upload, name, id, takeBack, started, shows, connect, disconnect, ask, go, link, terminal, questions, later, failed }) {
    if (started) {
      this.running = true;
      if (this.chosen) this.choose(this.chosen);
      this.started();
    } else if (this.screens.includes(shows)) {
      this.moved();
      this.shows(shows);
    } else if (upload) this.upload(id, upload, name);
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

  /// Only the pages of [`OPENS`] open from here, in a window of their own.
  follow(address) {
    const url = URL.canParse(address) ? new URL(address) : null;
    if (url?.protocol === "https:" && OPENS.has(url.host) && !url.username) this.open(url.href, "_blank", "noopener");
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
      if (event.why === "too_long") this.sayTooLong(event.kind);
      else this.say(WHY[event.why] ?? WHY.later);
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

  /// The computer sends some lists again and again. A person who stays hears
  /// once that one of them does not come.
  sayTooLong(kind) {
    if (kind && this.told.has(kind)) return;
    this.told.add(kind);
    this.say(tooLong(kind));
  }

  /// They look at something else, so what was said about the last is over.
  moved() {
    clearTimeout(this.saying);
    this.note.hidden = true;
    this.told.clear();
  }

  say(words) {
    this.note.replaceChildren(words);
    this.note.hidden = false;
    clearTimeout(this.saying);
    this.saying = setTimeout(() => (this.note.hidden = true), 8_000);
  }
}
