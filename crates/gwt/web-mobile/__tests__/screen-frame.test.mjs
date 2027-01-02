import { afterEach, test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
import vm from "node:vm";
import { parseHTML } from "linkedom";
import { screenPage } from "../build.mjs";
import { phoneStorage } from "./phone-storage.mjs";
import { ScreenFrame, forgetFiles } from "../screen-frame.js";
import { Uploads } from "../uploads.js";

const settle = (ms = 30) => new Promise(resolve => setTimeout(resolve, ms));
/// A busy computer takes its time.
async function until(there) {
  for (let times = 0; times < 500 && !there(); times++) await settle(10);
  assert.ok(there(), String(there));
}
const KEY = "0123456789abcdef";
const FILES = { "/": "<html>", "/app.js": "start();" };
const pack = files => {
  const bytes = gzipSync(JSON.stringify(files));
  return { bytes, hash: createHash("sha256").update(bytes).digest("hex") };
};
const parts = (id, bytes, gzip) => {
  const count = Math.ceil(bytes.length / 12_000);
  return Array.from({ length: count }, (_, index) => ({ type: "screen_chunk", id, index, count, gzip, data_base64: Buffer.from(bytes.subarray(index * 12_000, (index + 1) * 12_000)).toString("base64") }));
};

const open = [];
afterEach(() => open.splice(0).forEach(screens => screens.dispose()));

/// The frame's side of this page, with a computer that has `files` and a page
/// in the frame that the test speaks for.
function phone({ files = FILES, storage = phoneStorage([]), place = "studio", screens: known = ["issues", "task", "specs"] } = {}) {
  const { document } = parseHTML("<!doctype html><body><div id=host></div></body>");
  Object.assign(globalThis, { document, indexedDB: storage.indexedDB });
  const sent = [], opened = [], heard = [], shown = [];
  const element = (name, properties = {}, ...children) => {
    const node = Object.assign(document.createElement(name), properties);
    node.append(...children);
    if (name === "iframe") {
      Object.defineProperty(node, "contentWindow", { value: { postMessage(message, _to, [port]) {
        Object.assign(node, { started: message, port });
        port.onmessage = ({ data }) => heard.push(data);
        port.unref?.();
      } } });
      shown.push(node);
    }
    return node;
  };
  const uploads = new Uploads();
  const screens = new ScreenFrame(element, document.getElementById("host"), {
    uploads, place, project: KEY, screens: known, shows: screen => opened.push(`shows ${screen}`), openTerminal: id => opened.push(`terminal ${id}`), openQuestions: () => opened.push("questions"),
    open: address => opened.push(address),
  });
  const connection = {
    send(frame) {
      sent.push(frame);
      if (frame.type === "screen_files") {
        const { bytes, hash } = pack(files);
        const same = frame.have === hash;
        screens.receive({ type: "screen_files", hash, same });
        if (!same) for (const part of parts("files", bytes, true)) screens.receive(part);
      }
      if (frame.type === "screen" && frame.on) screens.receive({ type: "screen_opened" });
    },
  };
  const page = message => shown.at(-1).port.postMessage(message);
  const start = async () => {
    uploads.follows(connection.send);
    screens.follows(connection);
    screens.show();
    await until(() => shown.length);
    shown.at(-1).onload();
  };
  const note = () => (screens.note.hidden ? "" : screens.note.textContent);
  open.push(screens);
  return { screens, uploads, connection, sent, opened, heard, shown, page, start, note, storage };
}

test("the computer's screens run in a frame without this page's origin", async () => {
  const { shown, page, heard, sent, screens, start } = phone();
  await start();
  const [frame] = shown;
  assert.equal(frame.getAttribute("sandbox"), "allow-scripts");
  assert.match(frame.src, /\/screen\.html$/);
  assert.deepEqual(frame.started, { files: FILES, place: `/p/${KEY}?view=issues`, dark: false, screens: ["issues", "task", "specs"] });

  page({ connect: true });
  await until(() => heard.length);
  assert.deepEqual(heard, [{ open: true }]);
  // Long words take several frames, in order, none cut inside a character.
  const words = "あ😀".repeat(6_000);
  page({ ask: words });
  await until(() => sent.at(-1).more === false);
  const asks = sent.filter(({ type }) => type === "screen_ask");
  assert.ok(asks.length > 1 && asks.every(ask => new TextEncoder().encode(JSON.stringify(ask)).length <= 16 * 1024));
  assert.equal(asks.map(({ part }) => part).join(""), words);
  assert.deepEqual(asks.map(({ more }) => more), [...asks.slice(1).map(() => true), false]);

  const long = JSON.stringify({ kind: "themes", text: "x".repeat(200_000) });
  for (const part of [...parts("event-1", gzipSync(long), true), ...parts("event-2", Buffer.from("{}"), false)]) screens.receive(part);
  await until(() => heard.length === 3);
  assert.deepEqual(heard.slice(1), [{ text: long }, { text: "{}" }]);
});

test("files that are not what the computer named are not used or kept", async () => {
  const { screens, sent, shown, note, storage } = phone();
  const wrong = { send(frame) {
    sent.push(frame);
    if (frame.type !== "screen_files") return;
    screens.receive({ type: "screen_files", hash: pack({ "/": "another" }).hash, same: false });
    for (const part of parts("files", pack(FILES).bytes, true)) screens.receive(part);
  } };
  screens.follows(wrong);
  screens.show();
  await until(note);
  assert.equal(shown.length, 0);
  assert.match(note(), /did not arrive/);
  assert.equal(storage.kept.get("studio"), undefined);
});

test("each computer's files are its own and come once", async () => {
  const storage = phoneStorage([]);
  await phone({ storage }).start();
  const second = phone({ storage });
  await second.start();
  assert.equal(second.sent[0].have, pack(FILES).hash);
  assert.equal(second.shown.length, 1);
  // One that names the files of another gets nothing of it.
  const other = phone({ storage, place: "laptop" });
  await other.start();
  assert.equal(other.sent[0].have, null);
  await forgetFiles("studio");
  const third = phone({ storage });
  await third.start();
  assert.equal(third.sent[0].have, null);
});

test("what is too long for the phone is named once, until the person goes on", async () => {
  const { screens, page, note, start, shown } = phone();
  await start();
  const refuse = kind => screens.receive({ type: "screen_refused", kind, why: "too_long" });
  refuse("knowledge_detail");
  assert.equal(note(), "This task is too long for this phone. Look at it on your computer.");
  // Another one says so too. The same again leaves the page alone.
  refuse("active_work_projection");
  assert.equal(note(), "The list of work is too long for this phone. Look at it on your computer.");
  refuse("knowledge_detail");
  assert.match(note(), /^The list of work/);
  // They open the next task, which is as long.
  page({ shows: "task" });
  await until(() => !note());
  refuse("knowledge_detail");
  assert.match(note(), /^This task is/);
  screens.choose("specs");
  assert.equal(note(), "");
  refuse("a_new_kind");
  assert.equal(note(), "Something on this screen is too long for this phone. Look at it on your computer.");
  screens.away();
  assert.equal(note(), "");
  screens.show();
  // What the person sent is told each time.
  for (let sent = 0; sent < 2; sent += 1) {
    refuse("");
    assert.equal(note(), "What you sent is too long for this phone. Make it shorter, or send it on your computer.");
    screens.note.hidden = true;
  }
  assert.equal(shown.length, 1);
});

// mobile-remote-access AC-088.
test("the pages where the makers sign a person in open, and none that looks like one", async () => {
  const { page, opened, note, start } = phone();
  await start();
  const good = ["https://claude.ai/oauth/authorize?code=true", "https://claude.com/cai/oauth/authorize", "https://platform.claude.com/oauth/code", "https://auth.openai.com/codex/device",
    "https://accounts.x.ai/oauth2/device?user_code=ABCD-1234", "https://accounts.google.com/o/oauth2/auth", "https://github.com/login"];
  for (const link of [...good, "https://claude.ai.evil.example/", "https://evil.example/claude.ai", "https://x@claude.ai/", "http://claude.ai/", "https://claude.ai:8443/", "https://openai.com/"]) page({ link });
  await until(() => /Open this link on/.test(note()));
  assert.deepEqual(opened, good);
});

test("what a page in the frame wants is looked at first", async () => {
  const { page, opened, note, start, shown } = phone();
  await start();
  for (const link of ["https://github.com/fixture/alpha/issues/2", "https://github.com.evil.example/", "http://github.com/a", "https://me@github.com/a", "javascript:alert(1)", "https://example.com/"]) page({ link });
  page({ terminal: "claude-1" });
  page({ go: "/p/fedcba9876543210?view=issues" });
  page({ go: "https://example.com/" });
  await until(() => opened.length === 2 && /not on the phone yet/.test(note()));
  assert.deepEqual(opened, ["https://github.com/fixture/alpha/issues/2", "terminal claude-1"]);
  assert.match(note(), /not on the phone yet/);
  assert.equal(shown.length, 1);

  page({ go: `/p/${KEY}?issue=2` });
  await until(() => shown.length === 2);
  shown.at(-1).onload();
  assert.equal(shown.length, 2);
  assert.equal(shown[1].started.place, `/p/${KEY}?issue=2`);
  // One that does not stay is not started without end.
  for (let times = 0; times < 6; times++) shown.at(-1).onload();
  assert.ok(shown.length < 6, String(shown.length));
});

// mobile-remote-access FR-058: a task number in the talk.
test("a task that is named elsewhere opens, before the pages are there and after", async () => {
  const { shown, screens, start } = phone();
  screens.openTask(42);
  await start();
  assert.equal(shown.at(-1).started.place, `/p/${KEY}?issue=42`);
  screens.openTask(7);
  await until(() => shown.length === 2);
  shown.at(-1).onload();
  assert.equal(shown.at(-1).started.place, `/p/${KEY}?issue=7`);
});

test("a screen that is chosen opens once the pages are there, and only one the computer shows is told of", async () => {
  const { screens, page, heard, opened, start } = phone();
  await start();
  screens.choose("specs");
  await settle();
  assert.deepEqual(heard, []);
  page({ started: true });
  await until(() => heard.length);
  screens.choose("issues");
  await until(() => heard.length === 2);
  assert.deepEqual(heard, [{ screen: "specs" }, { screen: "issues" }]);
  page({ shows: "settings" });
  page({ shows: "task" });
  await until(() => opened.length);
  assert.deepEqual(opened, ["shows task"]);
});

test("files go one after the other, in parts, and stop when they are taken back or the connection ends", async () => {
  const { screens, uploads, page, heard, sent, start } = phone();
  await start();
  page({ connect: true });
  await until(() => heard.length);
  const told = () => heard.slice(1).map(({ file }) => file);
  const parts = number => sent.filter(({ type, id }) => type === "screen_upload_part" && id === number);
  const bytes = Uint8Array.from({ length: 200_000 }, (_, at) => at % 251);
  page({ upload: new File([bytes], "a.png", { type: "image/png" }), name: "a.png", id: "a" });
  page({ upload: new File(["b"], "b.txt"), name: "b.txt", id: "b" });
  await until(() => parts(1).length === 16);
  assert.deepEqual(sent.find(({ type }) => type === "screen_upload"), { type: "screen_upload", id: 1, name: "a.png", mime_type: "image/png", size: 200_000 });
  assert.ok(sent.every(frame => JSON.stringify(frame).length <= 16 * 1024));
  uploads.receive({ type: "screen_upload", id: 1, written: 12_000 });
  await settle();
  assert.equal(parts(1).length, 16, "the computer has not written the rest");
  uploads.receive({ type: "screen_upload", id: 1, written: 192_000 });
  await until(() => parts(1).length === 17);
  assert.deepEqual(Buffer.concat(parts(1).map(({ data_base64 }) => Buffer.from(data_base64, "base64"))), Buffer.from(bytes));
  uploads.receive({ type: "screen_uploaded", id: 1, upload_id: "kept" });
  await until(() => parts(2).length === 1);
  await until(() => told().length === 3);
  assert.deepEqual(told(), [{ id: "a", written: 12_000 }, { id: "a", written: 192_000 }, { id: "a", kept: "kept" }]);

  page({ takeBack: "b" });
  await until(() => parts(2).length === 2);
  assert.equal(parts(2)[1].data_base64, "");
  // A file system counts the bytes of a name, not its letters.
  page({ upload: new File(["c"], "c.txt"), name: `${"写".repeat(150)}.txt`, id: "c" });
  await until(() => parts(3).length === 1);
  assert.equal(sent.find(({ type, id }) => type === "screen_upload" && id === 3).name, `${"写".repeat(65)}.txt`);
  // Looking at something else does not end what is on its way.
  screens.away(10);
  await settle(60);
  assert.equal(sent.at(-1).type, "screen_upload_part");
  screens.ended();
  await until(() => told().some(file => file?.id === "c"));
  assert.match(told().find(file => file?.id === "c").problem, /connection was lost/);
});

test("a phone that looks at something else for longer gets nothing more until it is back", async () => {
  const { screens, sent, page, heard, start } = phone();
  await start();
  page({ connect: true });
  await until(() => heard.length);
  screens.away(20);
  screens.show();
  await settle(60);
  assert.equal(sent.at(-1).on, true, "they came back at once");
  screens.away(20);
  await until(() => sent.at(-1).on === false);
  // The pages want their computer again, which waits for the person.
  page({ connect: true });
  await settle();
  assert.equal(sent.at(-1).on, false);
  screens.show();
  assert.equal(sent.at(-1).on, true);
});

test("nothing meant for a page that is gone reaches the next one", async () => {
  const { screens, page, heard, start } = phone();
  await start();
  page({ connect: true });
  await until(() => heard.length);
  const [first] = parts("event-3", Buffer.from("x".repeat(20_000)), false);
  screens.receive(first);
  screens.ended();
  const asked = [];
  screens.follows({ send: frame => asked.push(frame) });
  page({ connect: true });
  await until(() => asked.length);
  for (const part of parts("event-3", Buffer.from("x".repeat(20_000)), false)) screens.receive(part);
  await settle();
  assert.deepEqual(heard, [{ open: true }, { closed: true }]);
  screens.receive({ type: "screen_opened" });
  for (const part of parts("event-1", Buffer.from("new"), false)) screens.receive(part);
  await until(() => heard.length === 4);
  assert.deepEqual(heard.slice(2), [{ open: true }, { text: "new" }]);
});

/// Every file that gwt puts into the download, as `embedded_web.rs` lists them.
function gwtFiles() {
  const source = new URL("../../src/embedded_web.rs", import.meta.url);
  const rust = readFileSync(source, "utf8");
  const files = {};
  for (const [, name] of rust.matchAll(/^\s+"([\w./-]+\.js)" =>/gm)) files[`/${name}`] = readFileSync(new URL(`../web/${name}`, source), "utf8");
  for (const [, route, name] of rust.matchAll(/route: "([^"]+)"(?:(?!route:)[\s\S])*?body: AssetBody::Text\(include_str!\("([^"]+)"\)/g)) files[route] = readFileSync(new URL(name, source), "utf8");
  return files;
}

test("what the person writes in the computer's pages is known until it went, or they are gone", async () => {
  const { screens, page, start, heard } = phone();
  await start();
  page({ connect: true });
  await until(() => heard.length);
  assert.equal(screens.writes, false);
  page({ writes: true });
  await until(() => screens.writes);
  page({ writes: false });
  await until(() => !screens.writes);
  page({ writes: true });
  await until(() => screens.writes);
  screens.drop();
  assert.equal(screens.writes, false);
});

test("gwt's own pages start in the frame", async () => {
  const files = gwtFiles();
  assert.ok(Object.keys(files).length > 100 && files["/"] && files["/app.js"]);
  const page = await screenPage();
  const [, policy] = page.match(/Content-Security-Policy" content="([^"]*)"/);
  assert.match(policy, /default-src 'none'/);
  assert.match(policy, /connect-src 'none'/);
  assert.doesNotMatch(policy, /'self'|unsafe-eval|\*|https?:|allow-same-origin/);
  const [, script] = page.match(/<script>([\s\S]*)<\/script>/);

  // Only up to the first module: its text and every name are what can break.
  const texts = new Map();
  let begin;
  const said = [];
  const { document } = parseHTML("<!doctype html><html><head></head><body></body></html>");
  const history = { pushState() {}, replaceState() {} };
  const parent = {};
  const at = new URL("https://phone.example/0123456789ab/screen.html");
  class HTMLScriptElement { get src() { return ""; } set src(_) {} }
  // The page looks at its fields for as long as it is there, which would keep the test from its end.
  const window = { document, history, parent, location: at, setInterval: (...all) => setInterval(...all).unref(), URL, Map, Object, Event, EventTarget, MessageEvent, setTimeout, clearInterval, crypto, HTMLScriptElement,
    CloseEvent: Event, Blob: class { constructor([text]) { this.text = text; } }, addEventListener: (kind, act) => kind === "message" && (begin = act),
    DOMParser: class { parseFromString(text) { return parseHTML(text).document; } } };
  // Another page can show this one in a frame of its own, where it would have
  // the origin that holds the phone's keys. Then it takes nothing.
  vm.runInNewContext(script, { ...window, self: { origin: at.origin } });
  assert.equal(begin, undefined);
  window.self = { origin: "null" };
  window.window = window;
  window.URL = Object.assign(class extends URL {}, { createObjectURL: blob => { const name = `blob:${texts.size}`; texts.set(name, blob.text); return name; } });
  document.importNode = node => node;
  vm.runInNewContext(script, window);
  const port = { postMessage: message => said.push(message) };
  begin({ source: parent, origin: "https://another.example", ports: [port], data: {} });
  assert.equal(port.onmessage, undefined, "another page's frame of it does nothing");
  begin({ source: parent, origin: at.origin, ports: [port], data: { files, place: `/p/${KEY}?view=issues`, dark: true, screens: ["issues", "task", "specs"] } });
  await until(() => said.length || document.querySelector('script[type="importmap"]'));
  const { imports } = JSON.parse(document.querySelector('script[type="importmap"]').textContent);
  for (const path of Object.keys(files).filter(name => /\.m?js$/.test(name))) {
    const text = texts.get(imports[`gwt:${path}`]);
    assert.ok(text, path);
    // A static import that still names a path would end the whole page.
    for (const [, specifier] of text.matchAll(/^\s*(?:import|export)\b[^"';]*?["']([./][^"']+\.m?js)["']/gm)) assert.fail(`${path} still asks for ${specifier}`);
    for (const [, specifier] of text.matchAll(/\b(?:from|import)\s*["']([^"']+\.m?js)["']/g)) assert.ok(specifier in imports, `${path}: ${specifier}`);
    assert.doesNotMatch(text, /\bwindow\.location\b/, path);
  }
  const root = document.documentElement;
  assert.equal(root.dataset.phone, "");
  assert.equal(root.dataset.theme, "dark");
  assert.equal(document.querySelectorAll("style").length, files["/"].match(/rel="stylesheet"/g).length);
  assert.equal(window.gwtPlace.pathname, `/p/${KEY}`);
  history.pushState({ gwtPlace: { surface: "task" } }, "", `/p/${KEY}?issue=2`);
  assert.equal(window.gwtPlace.search, "?issue=2");
  window.gwtPlace.assign("/p/fedcba9876543210");
  assert.deepEqual({ ...said.at(-1) }, { go: "/p/fedcba9876543210" });
  const progress = [];
  const file = new File(["words"], "a.txt", { type: "text/plain" });
  const kept = window.__gwtAttachmentUploader({ file, onProgress: news => progress.push({ ...news }) });
  const { id } = said.at(-1);
  port.onmessage({ data: { file: { id, written: 5 } } });
  port.onmessage({ data: { file: { id, kept: "u1" } } });
  assert.deepEqual({ ...(await kept) }, { upload_id: "u1", filename: "a.txt", mime_type: "text/plain", size: 5 });
  assert.deepEqual(progress, [{ loaded: 5, total: 5 }]);
  const refused = window.__gwtAttachmentUploader({ file });
  port.onmessage({ data: { file: { id: said.at(-1).id, problem: "No." } } });
  await assert.rejects(refused, /No\./);
  const went = [];
  // Chosen while gwt was still starting.
  port.onmessage({ data: { screen: "branches" } });
  window.gwtPhone.onOpen(screen => went.push(screen));
  assert.deepEqual(went, ["branches"]);
  port.onmessage({ data: { screen: "specs" } });
  assert.deepEqual(went, ["branches", "specs"]);
  assert.equal(window.gwtPhone.mayShow("issues"), true);
  assert.deepEqual({ ...said.at(-1) }, { shows: "issues" });
  assert.equal(window.gwtPhone.mayShow("settings"), false);
  assert.deepEqual({ ...said.at(-1) }, { later: true });
  assert.equal(window.gwtPhone.mayShow("needs"), false, "this page has a screen of its own for them");
  assert.deepEqual({ ...said.at(-1) }, { questions: true });
});
