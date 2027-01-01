import { after, test } from "node:test";
import assert from "node:assert/strict";
import { rm } from "node:fs/promises";
import { parseHTML } from "linkedom";
import { createDeviceKey, fromBase64, toBase64Url } from "../link.js";
import { placeOf } from "../store.js";
import { PROJECT, computer as aComputer } from "./a-computer.mjs";
import { builtPage } from "./built-page.mjs";
import { phoneStorage } from "./phone-storage.mjs";

const settle = (ms = 40) => new Promise(resolve => setTimeout(resolve, ms));
const LATER = Math.floor(Date.now() / 1_000) + 1_000_000;
let pages = 0;
const { built, file } = await builtPage();
after(() => rm(built, { recursive: true }));

const computer = (hostId, project = "gwt", change = {}) => ({
  hostId, project, projectName: project, hostName: hostId, deviceId: `device of ${hostId}`, expiresAt: LATER, hostFingerprint: `print of ${hostId}`,
  mailbox: { repository: "owner/gwt-mobile-link", issue: 1, comment: 2, token: `token-${hostId}` }, ...change,
});

const entry = (...of) => {
  const kept = computer(...of);
  return [`computer:${placeOf(kept)}`, kept];
};

/// The page on a phone that knows these computers. `github` answers for one of
/// them by its token; without it, it never does.
async function phone(entries, github = () => new Promise(() => {}), pc = null) {
  const { document } = parseHTML('<!doctype html><html><body><div id="page"></div></body></html>');
  const storage = phoneStorage(entries);
  const session = new Map();
  document.visibilityState = "visible";
  const calls = [];
  class PeerConnection extends EventTarget {
    iceGatheringState = "complete";
    connectionState = "new";
    localDescription = { sdp: `v=0\r\na=fingerprint:sha-256 ${Array(32).fill("AB").join(":")}\r\n` };
    createDataChannel() { return {}; }
    async createOffer() {}
    async setLocalDescription() {}
    close() {}
  }
  Object.assign(globalThis, {
    document,
    window: { top: null, self: null },
    addEventListener() {},
    removeEventListener() {},
    requestAnimationFrame: () => 0,
    cancelAnimationFrame() {},
    getComputedStyle: () => ({ getPropertyValue: () => "" }),
    location: { origin: "https://phone.example", pathname: "/" },
    visualViewport: null,
    scrollTo() {},
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    indexedDB: storage.indexedDB,
    sessionStorage: { getItem: key => session.get(key) ?? null, setItem: (key, value) => session.set(key, value), removeItem: key => session.delete(key) },
    RTCPeerConnection: pc?.PeerConnection ?? PeerConnection,
    fetch: pc?.fetch ?? (async (url, init) => {
      const token = init.headers.authorization.replace("Bearer ", "");
      calls.push({ token, body: init.body && JSON.parse(JSON.parse(init.body).body) });
      return github(token, init);
    }),
  });
  const page = document.getElementById("page");
  const open = async () => {
    await import(`${file("page.js")}?${pages++}`);
    await settle();
  };
  const press = async label => {
    const button = [...page.querySelectorAll("button")].find(button => button.textContent === label || button.getAttribute("aria-label") === label || button.ariaLabel === label || button.querySelector("b")?.textContent === label);
    assert.ok(button, `${label} in: ${page.textContent}`);
    button.onclick();
    await settle();
  };
  const comeBack = async () => {
    document.dispatchEvent(new document.defaultView.Event("visibilitychange"));
    await settle();
  };
  const rows = () => [...page.querySelectorAll(".computers li .open")].map(row => [...row.children].slice(1).map(part => part.textContent));
  await open();
  return { page, storage, calls, open, press, comeBack, rows };
}

test("one computer is connected to at once, and again when the person looks", async () => {
  const { page, press, comeBack, rows } = await phone([["current", computer("Shop")]]);
  assert.match(page.textContent, /Connecting to Shop/);
  await press("Cancel");
  assert.equal(rows().length, 1);
  await comeBack();
  assert.match(page.textContent, /Connecting to Shop/, "a page at rest connects again");
});

test("the code being pasted stays when the person comes back from another app", async () => {
  const { page, press, comeBack } = await phone([["current", computer("Shop")]]);
  await press("Cancel");
  await press("Add a computer");
  await comeBack();
  assert.match(page.textContent, /Scan the code/, "the person went to the other computer for its code");
  await press("Paste the code instead");
  page.querySelector("textarea").value = "gwt1:half";
  await comeBack();
  assert.equal(page.querySelector("textarea")?.value, "gwt1:half");
  await press("Back");
  assert.match(page.textContent, /Scan the code/);
  await press("Your computers");
  assert.match(page.textContent, /Shop/);
});

// mobile-remote-access FR-043, AC-043
test("each computer is asked with its own key only, and one that is gone changes no other", async () => {
  const [a, b] = [await createDeviceKey(), await createDeviceKey()];
  const host = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  const hostKey = await crypto.subtle.exportKey("raw", host.publicKey);
  const hostFingerprint = Buffer.from(await crypto.subtle.digest("SHA-256", hostKey)).toString("hex");
  const words = JSON.stringify(["gwt-mobile-ended-v1", "7th", "https://phone.example", 1]);
  const sig = toBase64Url(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, host.privateKey, Buffer.from(words)));
  const ended = JSON.stringify({ body: JSON.stringify({ v: 1, type: "ended", host_key: toBase64Url(hostKey), sig }) });
  const { page, storage, calls, press, comeBack, rows } = await phone(
    [["current", computer("6th", "gwt", { key: a })], entry("7th", "gwt", { key: b, hostFingerprint })],
    token => new Response(token === "token-7th" ? ended : '{"body":""}'),
  );
  assert.deepEqual(rows().map(([name]) => name), ["6th", "7th"], "the person chooses");
  assert.equal(calls.length, 0, "nothing is asked for the choice");
  await comeBack();
  assert.equal(rows().length, 2, "and the choice stays");

  await press("6th");
  // The keys take their time.
  for (let wait = 0; wait < 50 && !calls.some(({ body }) => body); wait++) await settle();
  const offer = calls.find(({ body }) => body)?.body;
  assert.deepEqual([...new Set(calls.map(({ token }) => token))], ["token-6th"]);
  assert.equal(offer.device_id, "device of 6th");
  const signedBy = async ({ publicKey }, hostId, { sdp, connection_id, at, sig, device_id }) => {
    const hash = Buffer.from(await crypto.subtle.digest("SHA-256", Buffer.from(sdp))).toString("hex");
    const words = JSON.stringify(["gwt-mobile-offer-v1", hostId, "https://phone.example", 1, device_id, connection_id, at, hash]);
    const key = await crypto.subtle.importKey("raw", publicKey, { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"]);
    return crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key, fromBase64(sig), Buffer.from(words));
  };
  assert.equal(await signedBy(a, "6th", offer), true);
  assert.equal(await signedBy(b, "6th", offer), false);

  await press("Cancel");
  calls.length = 0;
  await press("7th");
  assert.deepEqual([...new Set(calls.map(({ token }) => token))], ["token-7th"], "the first one is left alone");
  assert.match(page.textContent, /access to 7th has ended/);
  await press("Your computers");
  assert.match(rows()[1].join(), /Access has ended/);
  assert.doesNotMatch(rows()[0].join(), /ended/);
  const kept = [...storage.kept.values()];
  assert.equal(kept.find(({ hostId, key }) => hostId === "6th" && key)?.key, a);
  assert.ok(!kept.some(({ hostId, key }) => hostId === "7th" && key));
});

// mobile-remote-access FR-043, AC-049
test("a key GitHub no longer takes removes nothing of the computer from this phone", async () => {
  let taken = false;
  const { page, storage, calls, press, comeBack, rows } = await phone(
    await Promise.all(["6th", "7th", "8th"].map(async name => entry(name, "gwt", { quiet: true, key: await createDeviceKey() }))),
    token => (taken || token === "token-8th" ? new Promise(() => {}) : new Response("{}", { status: 401 })),
  );
  // Both are signed and refused on their own, which a busy computer takes time for.
  for (let times = 0; times < 200 && !rows().slice(0, 2).every(row => /Needs a new code/.test(row.join())); times++) await settle(10);
  assert.match(rows()[0].join(), /Needs a new code/);
  assert.match(rows()[1].join(), /Needs a new code/);
  assert.match(rows()[2].join(), /Connecting/);
  const asked = calls.length;
  await comeBack();
  assert.equal(calls.length, asked, "it does not go on asking with a key that is refused");

  await press("6th");
  assert.match(page.textContent, /no longer lets this phone reach 6th.*Nothing was removed/);
  taken = true;
  await press("Try again");
  assert.match(page.textContent, /Connecting to 6th/);
  assert.equal(calls.at(-1).token, "token-6th", "the key is still there");
  assert.ok([...storage.kept.values()].every(({ ended, mailbox }) => !ended && mailbox));
});

test("a phone whose answer is still open asks again when the person says so", async () => {
  const { page, press } = await phone(
    [entry("6th"), entry("7th"), ["asked", { computer: computer("new", "gwt", { key: await createDeviceKey() }), deviceId: "asked", code: "123456", until: 1 }]],
    () => new Response("{}", { status: 503 }),
  );
  assert.match(page.textContent, /123 456/);
  await settle(1_200);
  assert.match(page.textContent, /GitHub cannot be reached/);
  await press("Try again");
  assert.match(page.textContent, /123 456/);
  await press("Cancel");
  await press("Your computers");
  assert.match(page.textContent, /6th.*7th/);
});

test("an answer that is still being checked says nothing over another computer", async t => {
  const P256 = { name: "ECDSA", namedCurve: "P-256" };
  const host = await crypto.subtle.generateKey(P256, true, ["sign", "verify"]);
  const hostKey = await crypto.subtle.exportKey("raw", host.publicKey);
  const hex = async data => Buffer.from(await crypto.subtle.digest("SHA-256", typeof data === "string" ? Buffer.from(data) : data)).toString("hex");
  const { verify } = crypto.subtle;
  t.after(() => delete crypto.subtle.verify);
  let checked;
  const checking = new Promise(resolve => {
    crypto.subtle.verify = async (...of) => {
      await new Promise(go => resolve((checked = go)));
      return verify.apply(crypto.subtle, of);
    };
  });
  let offer;
  const { page, press } = await phone(
    [entry("6th", "gwt", { key: await createDeviceKey(), hostFingerprint: await hex(hostKey) }), entry("7th", "gwt", { key: await createDeviceKey() })],
    async (token, { body }) => {
      if (token === "token-7th") return new Promise(() => {});
      if (body) offer = JSON.parse(JSON.parse(body).body);
      if (!offer) return new Response('{"body":""}');
      const sdp = `v=0\r\na=fingerprint:sha-256 ${Array(32).fill("CD").join(":")}\r\n`;
      const signed = JSON.stringify(["gwt-mobile-answer-v1", "6th", "https://phone.example", 1, offer.connection_id, await hex(offer.sdp), await hex(sdp)]);
      const sig = toBase64Url(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, host.privateKey, Buffer.from(signed)));
      return new Response(JSON.stringify({ body: JSON.stringify({ v: 1, type: "answer", connection_id: offer.connection_id, host_key: toBase64Url(hostKey), sdp, sig }) }));
    },
  );
  await press("6th");
  await checking;
  await press("Cancel");
  await press("7th");
  checked();
  await settle(100);
  assert.match(page.textContent, /Connecting to 7th/);
});

test("a removal that takes long does not take the person away from where they went", async () => {
  const { page, press, rows } = await phone([entry("6th"), entry("7th")]);
  await press("Edit 6th (gwt)");
  await press("Remove from this phone");
  const { open } = indexedDB;
  let answer;
  indexedDB.open = (...of) => {
    const request = {};
    answer = () => Object.assign(open(...of), { onsuccess() { request.result = this.result; request.onsuccess(); } });
    return request;
  };
  await press("Remove");
  indexedDB.open = open;
  await press("Keep");
  await press("7th");
  answer();
  await settle();
  assert.match(page.textContent, /Connecting to 7th/);
  await press("Cancel");
  assert.deepEqual(rows().map(([name]) => name), ["7th"]);
});

test("the list shows what another tab did", async () => {
  const { storage, rows, comeBack } = await phone([entry("6th"), entry("7th")]);
  storage.kept.set(...entry("8th"));
  storage.kept.delete(entry("6th")[0]);
  await comeBack();
  assert.deepEqual(rows().map(([name]) => name), ["7th", "8th"]);
});

test("computers that look the same can be told apart", async () => {
  const day = 24 * 60 * 60;
  const { rows, press, page } = await phone([
    entry("1", "gwt", { hostName: "MacBook-Pro", os: "macos", expiresAt: LATER, lastUsedAt: Date.now() }),
    entry("2", "gwt", { hostName: "MacBook-Pro", expiresAt: LATER - 3 * day, ended: true }),
    entry("3", "shop", { hostName: "開発用のとても長い名前のコンピューター", lastUsedAt: Date.now() }),
    entry("3", "gwt", { hostName: "開発用のとても長い名前のコンピューター", lastUsedAt: Date.now() }),
  ]);
  const shown = rows().map(row => row.join("|"));
  assert.equal(new Set(shown).size, 4, shown.join("\n"));
  assert.match(shown.find(row => row.includes("ended")), /Added/);
  assert.deepEqual(shown.filter(row => row.includes("Mac ·")).length, 1, "a computer with an earlier gwt says nothing of its system");
  await press("Edit MacBook-Pro (gwt)");
  page.querySelector("input").value = "Office";
  await press("Save");
  assert.deepEqual(rows().map(([name]) => name).filter(name => !name.startsWith("開")), ["MacBook-Pro", "Office"]);
  await press("Edit 開発用のとても長い名前のコンピューター (shop)");
  page.querySelector("input").value = "Lab";
  await press("Save");
  assert.equal(rows().filter(([name]) => name === "Lab").length, 2, "both projects are on that computer");
});

test("removing one takes only it off this phone, and says what stays on the computer", async () => {
  const { page, rows, press, open } = await phone([entry("6th"), entry("7th")]);
  await press("Edit 6th (gwt)");
  await press("Remove from this phone");
  assert.match(page.textContent, /still lists this phone.*Phone connection.*End access/);
  await press("Keep");
  assert.equal(rows().length, 2);
  await press("Edit 6th (gwt)");
  await press("Remove from this phone");
  await press("Remove");
  assert.deepEqual(rows().map(([name]) => name), ["7th"]);
  await open();
  assert.match(page.textContent, /Connecting to 7th/);
});

// mobile-remote-access FR-044: what the page runs on decides its words.
test("the computer lists a browser by its name and system", async () => {
  await phone([]);
  const { browserName } = await import("../device.js");
  const chrome = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
  assert.equal(browserName(chrome), "Chrome");
  assert.equal(browserName(`${chrome} Edg/143.0.0.0`), "Edge");
  assert.equal(browserName("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Safari/605.1.15"), "Safari");
});

/// A computer with a gwt that lets this phone into all its projects, or only
/// into the one of its code.
async function open(projects, { all = true, closed = [] } = {}) {
  const at = { project: PROJECT };
  const list = pc => pc.tells({ kind: "projects", all, projects: all ? projects : [] });
  const pc = await aComputer({
    hears(peer, frame) {
      if (frame.type === "project_open") {
        peer.says({ kind: "computer", name: "Studio", os: "macos", quiet: true, screens: [], pm_files: true, pm_once: true });
        peer.tells({ kind: "mobile_project", pm: { state: "ready" }, messages: [{ id: "1", pm: true, text: `Talk of ${at.project}`, tree: [], at: null, waits: false }], questions: [], problem: null, tasks: [], pm_window: null, pm_asks: null, working: false, run: "run" });
      }
      if (frame.type === "projects_open") list(peer);
      if (frame.type === "project_choose") {
        at.chosen = frame.project;
        if (closed.includes(frame.project)) peer.says({ kind: "project_choice", project: frame.project, refused: "closed" });
        else peer.asksForProof(frame.project, `for ${frame.project}`);
      }
      if (frame.type === "auth_proof" && frame.challenge_id === `for ${at.chosen}`) {
        at.project = at.chosen;
        peer.says({ kind: "project_choice", project: at.project, refused: null });
      }
    },
  });
  return { pc, at };
}
const SECOND = "fedcba9876543210";
const PROJECTS = [
  { key: PROJECT, name: "Kitchen garden", waiting: 0 },
  { key: SECOND, name: "Greenhouse", waiting: 2 },
];
const until = async (what, met) => {
  for (let wait = 0; wait < 100 && !met(); wait++) await settle();
  assert.ok(met(), `${what}: ${document.getElementById("page").textContent}`);
};

// mobile-remote-access AC-082
test("one computer shows all its projects, and the page goes from one to the other", async t => {
  const { pc, at } = await open(PROJECTS);
  const stored = { ...pc.stored, hostName: "Studio", expiresAt: LATER, quiet: true };
  const { page, storage, press } = await phone([[`computer:${placeOf(stored)}`, stored]], undefined, pc);
  const talk = () => page.querySelector(".talk")?.textContent ?? "";
  const toggle = () => page.querySelector(".switch");
  await until("the page shows the project", () => talk().includes(PROJECT) && toggle());
  t.after(() => pc.peer().close());
  assert.equal(toggle().querySelector(".count").textContent, "2", "something waits in another project");

  toggle().onclick();
  const rows = () => [...page.querySelectorAll(".projects li button")];
  assert.deepEqual(rows().map(row => [...row.children].map(part => part.textContent)), [["Kitchen garden", "Open here now"], ["Greenhouse", "2 need you"]]);
  page.querySelector(".typing textarea").value = "for the garden";
  page.querySelector(".typing textarea").oninput();
  rows()[1].onclick();
  assert.match(rows()[1].textContent, /Opening/);
  await until("the other project came", () => talk().includes(SECOND));
  assert.equal(at.project, SECOND);
  assert.equal(pc.seen.offers.length, 1, "over the same connection");
  assert.equal(page.querySelector(".typing textarea").value, "", "what was typed stays with its project");
  assert.equal(page.querySelector(".projects").hidden, true);

  // The list of computers has one line for it, and the project in use.
  await press("Your computers");
  await settle();
  assert.equal(page.querySelectorAll(".computers li").length, 1);
  const kept = () => storage.kept.get(`computer:${placeOf(stored)}`);
  await until("the phone keeps it", () => kept().projectNow === SECOND && kept().all === true);
  assert.deepEqual(kept().visited, [SECOND]);
  assert.equal(kept().project, PROJECT, "its key is for the code's own project");
});

test("a project that is not open on the computer changes nothing here", async t => {
  const { pc, at } = await open(PROJECTS, { closed: [SECOND] });
  const stored = { ...pc.stored, hostName: "Studio", expiresAt: LATER, projectNow: SECOND };
  const { page } = await phone([[`computer:${placeOf(stored)}`, stored]], undefined, pc);
  t.after(() => pc.peer().close());
  // It was in use last, and the page goes to the one that is there.
  await until("the page shows a project", () => page.querySelector(".switch") && page.querySelector(".talk").textContent.includes(PROJECT));
  page.querySelector(".switch").onclick();
  const row = () => [...page.querySelectorAll(".projects li button")][1];
  row().onclick();
  await until("it says why", () => /Greenhouse is not open on/.test(page.querySelector(".projects").textContent));
  assert.equal(row().disabled, false);
  assert.equal(at.project, PROJECT);
});

// mobile-remote-access AC-083
test("a phone that was allowed one project says how to get the others", async t => {
  const { pc } = await open(PROJECTS, { all: false });
  const stored = { ...pc.stored, hostName: "Studio", expiresAt: LATER };
  const { page } = await phone([[`computer:${placeOf(stored)}`, stored]], undefined, pc);
  t.after(() => pc.peer().close());
  await until("the page shows the project", () => page.querySelector(".switch"));
  page.querySelector(".switch").onclick();
  const words = page.querySelector(".projects").textContent;
  assert.match(words, /choose Allow all projects/);
  assert.doesNotMatch(words, /Greenhouse|Kitchen/);
});

test("a computer with all its projects is one line, whatever was allowed there before", async () => {
  const whole = { all: true, hostName: "Studio" };
  const { page, press, rows, storage } = await phone([
    entry("Studio", "garden", { hostName: "Studio" }),
    entry("Studio", "greenhouse", { ...whole, expiresAt: LATER + 1 }),
    entry("Studio", "shed", whole),
    entry("Attic", "garden"),
    entry("Attic", "shed"),
  ]);
  assert.deepEqual(rows().map(([name, project]) => [name, project]), [["Attic", "garden"], ["Attic", "shed"], ["Studio", "greenhouse"]]);
  await press("Edit Studio (greenhouse)");
  await press("Remove from this phone");
  await press("Remove");
  assert.equal(rows().length, 2, page.textContent);
  assert.ok(![...storage.kept.keys()].some(key => key.includes("Studio")), "nothing of it stays");
});
