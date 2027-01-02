import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { build } from "../build.mjs";
import {
  Connection,
  addressKinds,
  LinkFailure,
  checkCode,
  connect,
  createDeviceKey,
  readPairingCode,
  returning,
  sdpFingerprint,
  toBase64Url,
} from "../link.js";

const ORIGIN = "https://phone.example";
const HOST_ID = "0f8fad5b-d9cb-469f-a165-70867728950e";
const PROJECT = "0123456789abcdef";
const P256 = { name: "ECDSA", namedCurve: "P-256" };
const SIGN = { name: "ECDSA", hash: "SHA-256" };
const HOST_PRINT = "AB".repeat(32);
const OWN_PRINT = "CD".repeat(32);
const sdpWith = print => `v=0\r\na=fingerprint:sha-256 ${print.match(/../g).join(":")}\r\n`;
const hex = async data =>
  Buffer.from(await crypto.subtle.digest("SHA-256", typeof data === "string" ? Buffer.from(data) : data)).toString("hex");

function pairingCode(change = {}) {
  const fields = {
    repository: "owner/gwt-mobile-link",
    issue: 3,
    comment: 9,
    token: "ghu_example",
    fingerprint: toBase64Url(new Uint8Array(32).fill(7)),
    secret: toBase64Url(new Uint8Array(32).fill(8)),
    hostId: HOST_ID,
    project: PROJECT,
    expiresAt: 2_000,
    ...change,
  };
  return `gwt1:${JSON.stringify(Object.values(fields))}`;
}

const failsAs = kind => error => error instanceof LinkFailure && error.kind === kind;

test("reads a code only in its form and its time", () => {
  const read = readPairingCode(` ${pairingCode()}\n`, 1_999_000);
  assert.deepEqual(read.mailbox, { repository: "owner/gwt-mobile-link", issue: 3, comment: 9, token: "ghu_example" });
  assert.equal(read.hostFingerprint, "07".repeat(32));
  assert.throws(() => readPairingCode(pairingCode(), 2_000_000), failsAs("expired"));
  for (const text of [
    "",
    "https://example.com",
    "gwt1:{}",
    "gwt1:[1]",
    // Only the repository made for this; the address is built from it.
    pairingCode({ repository: "owner/other" }),
    pairingCode({ repository: "owner/x/../gwt-mobile-link" }),
    pairingCode({ issue: "3" }),
    pairingCode({ issue: -1 }),
    pairingCode({ token: "a\nb" }),
    pairingCode({ secret: "AAAA" }),
  ]) {
    assert.throws(() => readPairingCode(text, 0), failsAs("invalid"), text);
  }
});

test("shows the number gwt shows for the same request", async () => {
  // The same vector as `handshake.rs`.
  assert.equal(await checkCode('["gwt-mobile-pair-v1","example"]'), "033817");
});

test("takes one SHA-256 certificate from an SDP", () => {
  assert.equal(sdpFingerprint(sdpWith(HOST_PRINT)), HOST_PRINT.toLowerCase());
  for (const sdp of ["v=0\r\n", sdpWith(HOST_PRINT) + sdpWith(OWN_PRINT), "a=fingerprint:sha-1 AB:CD\r\n"]) {
    assert.throws(() => sdpFingerprint(sdp), failsAs("invalid"));
  }
});

test("tells the kinds of address a side offered, never an address", () => {
  const line = (address, kind = "udp") => `a=candidate:1 1 ${kind} 5 ${address} 9 typ host\r\n`;
  assert.equal(addressKinds(line("2001:db8::1") + line("192.0.2.1") + line("192.0.2.2")), "IPv4 and IPv6");
  assert.equal(addressKinds(line("192.0.2.1", "UDP") + line("2001:db8::1", "tcp") + line("ab-cd.local")), "IPv4");
  assert.equal(addressKinds(line("ab-cd.local")), "no address");
});

/// A computer that answers through the mailbox and then over the channel.
async function computer(change = {}) {
  const host = await crypto.subtle.generateKey(P256, true, ["sign", "verify"]);
  const hostKey = new Uint8Array(await crypto.subtle.exportKey("raw", host.publicKey));
  const key = await createDeviceKey();
  const seen = { offers: [], calls: [], frames: [], stages: [] };
  let comment = "{}";
  let peer;
  const answerSdp = sdpWith(HOST_PRINT);
  const answer = async offer => {
    const signed = JSON.stringify([
      "gwt-mobile-answer-v1", HOST_ID, ORIGIN, 3, offer.connection_id, await hex(offer.sdp), await hex(answerSdp),
    ]);
    const sig = toBase64Url(await crypto.subtle.sign(SIGN, host.privateKey, Buffer.from(signed)));
    const body = { v: 1, type: "answer", connection_id: offer.connection_id, host_key: toBase64Url(hostKey), sdp: answerSdp, sig };
    comment = JSON.stringify({ ...body, ...change.answer });
  };
  const endedWord = async (words = ["gwt-mobile-ended-v1", HOST_ID, ORIGIN, 3], by = host) => {
    const sig = toBase64Url(await crypto.subtle.sign(SIGN, by.privateKey, Buffer.from(JSON.stringify(words))));
    return JSON.stringify({ v: 1, type: "ended", host_key: toBase64Url(hostKey), sig });
  };
  const fetch = async (url, init) => {
    seen.calls.push([init.method, url, init.headers.authorization]);
    if (change.status) return new Response("{}", { status: change.status });
    if (init.method === "PATCH") {
      const offer = JSON.parse(JSON.parse(init.body).body);
      seen.offers.push(offer);
      await answer(offer);
      if (change.word) comment = await change.word(endedWord, comment);
      return new Response("{}");
    }
    return new Response(JSON.stringify({ body: comment }), { headers: { etag: `"${seen.offers.length}"` } });
  };
  class PeerConnection extends EventTarget {
    constructor() {
      super();
      peer = this;
      this.iceGatheringState = "complete";
      this.connectionState = "new";
      this.localDescription = { sdp: sdpWith(OWN_PRINT) };
    }
    createDataChannel() {
      this.channel = {
        readyState: "connecting",
        send: text => {
          const frame = JSON.parse(text);
          seen.frames.push(frame);
          if (frame.type === "pair_request") this.askThePerson(frame);
        },
        close: () => this.close(),
      };
      return this.channel;
    }
    async createOffer() {}
    async setLocalDescription() {}
    async setRemoteDescription() {
      setTimeout(async () => {
        this.channel.readyState = "open";
        this.channel.onopen?.();
        if (change.pairing) return;
        const payload = JSON.stringify([
          "gwt-mobile-auth-v2", "pc-host", "mobile-client", { host_id: HOST_ID, coordinator_origin: ORIGIN },
          "epoch", "device-1", await hex(key.publicKey), change.project ?? PROJECT, seen.offers.at(-1).connection_id,
          (change.hostPrint ?? HOST_PRINT).toLowerCase(), OWN_PRINT.toLowerCase(), "ef".repeat(32), "challenge-1", 100, 160,
        ]);
        this.channel.onmessage({ data: JSON.stringify({ type: "auth_challenge", challenge_id: "challenge-1", signing_payload: payload }) });
        this.challenge = payload;
      });
    }
    async askThePerson({ name, project }) {
      const payload = JSON.stringify([
        "gwt-mobile-pair-v1", "pc-host", "mobile-client", { host_id: HOST_ID, coordinator_origin: ORIGIN },
        "epoch", await hex(key.publicKey), name, project, seen.offers.at(-1).connection_id,
        HOST_PRINT.toLowerCase(), OWN_PRINT.toLowerCase(), "ef".repeat(32), "request-1", 100, Math.floor(Date.now() / 1_000) + 300,
      ]);
      this.channel.onmessage({ data: JSON.stringify({ type: "pair_challenge", request_id: "request-1", signing_payload: payload }) });
    }
    becomes(state) {
      this.connectionState = state;
      this.dispatchEvent(new Event("connectionstatechange"));
    }
    close() {
      this.closed = true;
      this.connectionState = "closed";
      this.channel.onclose?.();
    }
  }
  const stored = {
    mailbox: { repository: "owner/gwt-mobile-link", issue: 3, comment: 9, token: "ghu_example" },
    hostFingerprint: change.pinned ?? (await hex(hostKey)),
    hostId: HOST_ID,
    project: PROJECT,
    key,
    ...(change.pairing ? { secret: new Uint8Array(32), name: "Phone" } : { deviceId: "device-1", expiresAt: 5_000 }),
  };
  const onStage = (stage, ...told) => {
    seen.stages.push(stage);
    if (stage === "approve") change.pairing(peer, ...told);
  };
  const start = () => connect(stored, { fetch, PeerConnection, origin: ORIGIN, stun: [], onStage });
  return { start, seen, key, stored, peer: () => peer, leave: async word => (comment = await word(endedWord, comment)) };
}

test("reconnects with its key, only to GitHub's API, and signs for this connection", async () => {
  const { start, seen, key, peer } = await computer();
  const { connection } = await start();
  assert.deepEqual(seen.stages, ["finding", "answered"]);
  for (const [, url, authorization] of seen.calls) {
    assert.ok(url.startsWith("https://api.github.com/repos/owner/gwt-mobile-link/issues/"));
    assert.equal(authorization, "Bearer ghu_example");
  }
  const [offer] = seen.offers;
  const verifyKey = await crypto.subtle.importKey("raw", key.publicKey, P256, false, ["verify"]);
  const signed = JSON.stringify([
    "gwt-mobile-offer-v1", HOST_ID, ORIGIN, 3, "device-1", offer.connection_id, offer.at, await hex(offer.sdp),
  ]);
  assert.ok(await crypto.subtle.verify(SIGN, verifyKey, Buffer.from(offer.sig, "base64url"), Buffer.from(signed)));
  const [proof] = seen.frames;
  assert.equal(proof.type, "auth_proof");
  assert.ok(await crypto.subtle.verify(SIGN, verifyKey, Buffer.from(proof.signature, "base64url"), Buffer.from(peer().challenge)));

  // Typing keeps its order in several frames and never splits a character.
  connection.start();
  connection.input("pane", "😀".repeat(2_001));
  const typed = seen.frames.slice(1);
  assert.deepEqual(typed.map(frame => frame.sequence), ["0", "1"]);
  assert.equal(typed.map(frame => frame.data).join(""), "😀".repeat(2_001));
});

test("a connection that breaks before the person's answer leaves the question open", async () => {
  let back;
  const broken = await computer({
    pairing(peer, code, told) {
      assert.match(code, /^\d{6}$/);
      back = told;
      peer.becomes("failed");
    },
  });
  await assert.rejects(broken.start(), failsAs("away"));
  // Closing would withdraw the question on the computer.
  assert.equal(broken.peer().closed, undefined);
  assert.equal(back.deviceId, "request-1");
  const known = returning(broken.stored, back.deviceId, 0);
  assert.equal(known.deviceId, "request-1");
  assert.equal(known.key, broken.stored.key);
  assert.equal("secret" in known, false, "the code's own secret opens nothing any more");

  // The computer closes only after a refusal or at the end of the time.
  const refused = await computer({ pairing: peer => peer.close() });
  await assert.rejects(refused.start(), failsAs("declined"));
});

test("trusts no answer but the paired computer's", async () => {
  for (const change of [
    { pinned: "00".repeat(32) },
    { answer: { sdp: sdpWith(OWN_PRINT) } },
    { answer: { type: "offer" } },
    { answer: { host_key: "?" } },
    { answer: { sig: undefined } },
  ]) {
    const { start, seen } = await computer(change);
    await assert.rejects(start(), failsAs("invalid"));
    assert.deepEqual(seen.frames, [], "nothing was said to it");
  }
});

test("signs no challenge that names something else", async () => {
  for (const change of [{ project: "fedcba9876543210" }, { hostPrint: OWN_PRINT }]) {
    const { start, seen } = await computer(change);
    await assert.rejects(start(), failsAs("invalid"));
    assert.deepEqual(seen.frames, []);
  }
});

// mobile-remote-access FR-043, AC-049
test("takes only the computer's own signed word that its access has ended", async () => {
  await assert.rejects((await computer({ word: ended => ended() })).start(), failsAs("ended"));
  const before = await computer();
  await before.leave(ended => ended());
  await assert.rejects(before.start(), failsAs("ended"));
  assert.deepEqual(before.seen.offers, [], "it was there already");

  // Whoever has another key of the person's can write into this mailbox, too.
  const stranger = await crypto.subtle.generateKey(P256, true, ["sign", "verify"]);
  for (const word of [
    ended => ended(["gwt-mobile-ended-v1", HOST_ID, ORIGIN, 4]),
    ended => ended(["gwt-mobile-ended-v1", "another computer", ORIGIN, 3]),
    ended => ended(undefined, stranger),
    () => '{"v":1,"type":"ended"}',
    () => '{"v":1,"type":"ended","host_key":7,"sig":"?"}',
    () => "{}",
  ]) {
    const forged = await computer();
    await forged.leave(word);
    const { connection } = await forged.start();
    assert.ok(connection, "it connects all the same");
  }
});

test("says when GitHub does not take its key or is away", async () => {
  for (const status of [401, 404, 410]) {
    await assert.rejects((await computer({ status })).start(), failsAs("key"));
  }
  await assert.rejects((await computer({ status: 503 })).start(), failsAs("github"));
});

test("puts snapshots together only from their own chunks in order", () => {
  const peer = Object.assign(new EventTarget(), { close() {} });
  const events = [];
  const open = () => {
    const connection = new Connection(peer, { readyState: "open", send() {} }, { follow() {} }, async () => {});
    connection.onEvent = event => events.push(event);
    return connection;
  };
  const whole = Buffer.from(JSON.stringify({ kind: "terminal_snapshot", id: "é" }));
  const chunk = (index, id = "a") =>
    JSON.stringify({ type: "snapshot_chunk", snapshot_id: id, index, count: 2, data_base64: whole.subarray(index * 20, index ? undefined : 20).toString("base64") });
  const connection = open();
  connection.receive(chunk(0));
  connection.receive(chunk(1));
  assert.deepEqual(events, [{ kind: "terminal_snapshot", id: "é" }]);
  for (const frames of [[chunk(1)], [chunk(0), chunk(1, "b")], [chunk(0), chunk(0), chunk(0, "b"), chunk(1)]]) {
    const other = open();
    for (const frame of frames) other.receive(frame);
    assert.equal(other.ended, true);
  }
  assert.equal(events.length, 1);
});

test("the page is plain files of one folder that may only talk to GitHub", async () => {
  const target = await mkdtemp(path.join(tmpdir(), "gwt-mobile-page-"));
  try {
    await build(target);
    const html = await readFile(path.join(target, "index.html"), "utf8");
    const policy = /Content-Security-Policy" content="([^"]+)"/.exec(html)[1];
    assert.match(policy, /default-src 'none'/);
    assert.match(policy, /connect-src 'self' https:\/\/api\.github\.com;/);
    assert.match(policy, /script-src 'self';/);
    const files = await readdir(target, { recursive: true });
    const references = [...html.matchAll(/(?:src|href)="([^"]+)"/g)].map(found => found[1]);
    for (const name of files.filter(name => /\.m?js$/.test(name))) {
      const source = await readFile(path.join(target, name), "utf8");
      for (const [, reference] of source.matchAll(/(?:from |import\(|import )"(\.[^"]+)"/g)) {
        // As a browser does it: nothing lies above the top folder.
        references.push(new URL(reference, `https://page.test/${name}`).pathname.slice(1));
      }
    }
    for (const reference of references) assert.ok(files.includes(path.normalize(reference)), reference);
    // A phone that kept the old files must meet a new name for each new page.
    const [, folder] = /src="([0-9a-f]{12})\/page\.js"/.exec(html);
    assert.deepEqual((await readdir(target)).sort(), [folder, "apple-touch-icon.png", "icon-maskable.png", "icon.png", "index.html", "manifest.webmanifest"].sort());
    await writeFile(path.join(target, "other.html"), "");
    await assert.rejects(build(target), /not empty/);
  } finally {
    await rm(target, { recursive: true });
  }
});

test("a page that is looked at again asks whether its computer still answers", async () => {
  const pairs = new Map([["old", 5_000], ["now", 100]]);
  const peer = { getStats: async () => new Map([...pairs].map(([id, bytesReceived]) => [id, { id, type: "candidate-pair", bytesReceived }])), addEventListener() {}, close() {} };
  let answer = () => {};
  const sent = [];
  const channel = { readyState: "open", send: text => { sent.push(JSON.parse(text).type); answer(); }, addEventListener() {}, close() {} };
  const connection = new Connection(peer, channel, { follow() {} }, async () => {});
  assert.equal(await connection.isThere(300), false, "nothing came");
  // The browser forgets the addresses it gave up, with all that came over them.
  answer = () => pairs.delete("old") && pairs.set("now", 140);
  assert.equal(await connection.isThere(300), true);
  assert.deepEqual(sent, ["project_open", "project_open"]);

  // A browser that needs long to say what came: that is no answer yet.
  const { getStats } = peer;
  answer = () => {};
  for (const late of [1, 2]) {
    let asked = 0;
    peer.getStats = async () => (await new Promise(resolve => setTimeout(resolve, ++asked === late ? 400 : 0)), getStats());
    assert.equal(await connection.isThere(600), false);
  }
  peer.getStats = () => new Promise(() => {});
  assert.equal(await connection.isThere(300), true, "it says nothing at all");
});

// mobile-remote-access FR-062, AC-091
test("a computer that can answer is judged by its answer, whatever the browser counts", async () => {
  let bytes = 0;
  const counted = async () => new Map([["now", { id: "now", type: "candidate-pair", bytesReceived: (bytes += 40) }]]);
  const sent = [];
  const open = getStats => {
    const channel = { readyState: "open", send: text => { sent.push(JSON.parse(text)); channel.sends?.(); } };
    const connection = new Connection({ getStats, addEventListener() {}, close() {} }, channel, { follow() {} }, async () => {});
    const heard = [];
    connection.onEvent = event => heard.push(event);
    const hear = frame => connection.receive(JSON.stringify(frame));
    hear({ kind: "computer", answers: true });
    return { connection, channel, hear, heard };
  };
  for (const [what, getStats] of [["none", undefined], ["never settles", () => new Promise(() => {})], ["fails", async () => { throw new Error("no"); }], ["counts what nobody asked for", counted]]) {
    const { connection, channel, hear, heard } = open(getStats);
    sent.length = 0;
    hear({ kind: "terminal_output", id: "w1", data_base64: "" });
    assert.equal(await connection.isThere(300, true), false, `${what}: no answer came`);
    assert.deepEqual(sent.map(({ type }) => type), ["are_you_there"]);
    channel.sends = () => setTimeout(hear, 150, { type: "here" });
    assert.equal(await connection.isThere(3_000, true), true, `${what}: it answered`);
    assert.ok(!heard.some(({ type }) => type === "here"), "the page has no use for it");
    // A full buffer is no answer either, and no reason to stop looking.
    channel.sends = () => { throw new Error("full"); };
    assert.equal(await connection.isThere(300, true), false, `${what}: nothing leaves`);
  }

  // Who looks again is not held up by an answer behind a long screen.
  const back = open(counted).connection;
  assert.equal(await back.isThere(300), true);
  assert.equal(await open(undefined).connection.isThere(300), true, "a browser that counts nothing says nothing, and who looks on finds out");

  const behind = open(undefined);
  behind.channel.sends = () => setTimeout(behind.hear, 150, { kind: "terminal_output", id: "w1", data_base64: "" });
  assert.equal(await behind.connection.isThere(3_000), true, "the rest of a long screen comes first");

  const counting = open(counted).connection;
  counting.input("w1", "ls");
  await new Promise(resolve => setTimeout(resolve, 250));
  assert.equal(await counting.isThere(300), true);
  assert.equal(counting.isInDoubt(200), true, "a count is no word about what was sent");

  // What was sent waits for a word, also while other things come.
  const { connection, channel, hear } = open(undefined);
  assert.equal(connection.isInDoubt(200), false);
  connection.input("w1", "ls");
  await new Promise(resolve => setTimeout(resolve, 250));
  hear({ kind: "terminal_output", id: "w2", data_base64: "" });
  assert.equal(connection.isInDoubt(200), true);
  assert.equal(await connection.isThere(200, true), false);
  hear({ kind: "terminal_output", id: "w2", data_base64: "" });
  assert.equal(connection.isInDoubt(200), true, "it still waits");
  channel.sends = () => hear({ type: "here" });
  assert.equal(await connection.isThere(200, true), true);
  assert.equal(connection.isInDoubt(200), false);

});

// mobile-remote-access FR-062, AC-091
test("a slow way is told from a dead one by what still gets through", async context => {
  const timers = [];
  context.after(() => timers.forEach(clearInterval));
  const every = (ms, act) => timers.push(setInterval(act, ms));
  const open = (getStats, stood = 0, isAnswered = true) => {
    const channel = { readyState: "open", bufferedAmount: 0, send() {} };
    const connection = new Connection({ getStats, addEventListener() {}, close() {} }, channel, { follow() {} }, async () => {});
    const events = [];
    connection.onEvent = event => events.push(event);
    const hear = frame => connection.receive(JSON.stringify(frame));
    hear({ kind: "computer", answers: true });
    // The first word of the computer may have stood in line itself.
    const began = performance.now() - stood;
    if (isAnswered) hear({ type: "here", at: 0, asked: Math.floor(began) });
    /// What the computer sent `late` ms ago, with all it had got until then.
    const sent = (late, got = 0) => hear({ type: "sent", at: Math.round(performance.now() - began - late), got });
    const write = () => hear({ kind: "terminal_output", id: "w2", data_base64: "" });
    return { connection, channel, hear, sent, write, events, began };
  };
  const moves = async ({ connection }, ms = 500) => {
    assert.equal(await connection.isThere(ms, true), false, "no answer came");
    return connection.isMoving(300);
  };

  // From the phone: what stands here leaves, and then the computer gets it.
  const up = open();
  up.channel.bufferedAmount = 25;
  timers.push(setTimeout(() => (up.channel.bufferedAmount = 0), 250));
  assert.equal(await moves(up), false, "one short question that left is no sign");
  up.channel.bufferedAmount = 90_000;
  every(100, () => { if (!up.stuck) up.channel.bufferedAmount -= 1_200; });
  assert.equal(await moves(up), true, "the other side takes it");
  up.stuck = true;
  assert.equal(await moves(up), false, "it stands still");
  let got = 0;
  every(100, () => up.sent(0, up.isLost ? got : (got += 1_200)));
  assert.equal(await moves(up), true, "the computer gets what left");
  up.isLost = true;
  assert.equal(await moves(up), false, "it gets nothing any more");
  assert.ok(!up.events.some(({ type }) => type === "sent"), "the page has no use for it");

  // To the phone: what was sent long ago comes, so the answer is behind it.
  const down = open();
  every(100, () => (down.sent(down.isFresh ? 0 : 20_000), down.write()));
  assert.equal(await moves(down), true, "a long screen is on its way");
  down.isFresh = true;
  assert.equal(await moves(down), false, "it is through, and no answer was behind it");

  // The line was as long when the connection began.
  const full = open(undefined, 20_000);
  every(100, () => (full.sent(20_000), full.write()));
  assert.equal(await moves(full), true, "it was never short");

  // An answer that stood in line tells nothing of a question after it.
  const late = open();
  assert.equal(await late.connection.isThere(300, true), false);
  const ago = performance.now() - 20_000;
  late.hear({ type: "here", at: Math.round(ago - late.began), asked: Math.floor(ago) });
  every(100, () => (late.sent(20_000), late.write()));
  assert.equal(await moves(late), true, "the line is as long as before");

  // The clock of a page stood still while nobody looked at it.
  const woken = open();
  assert.equal(await woken.connection.isThere(), true);
  woken.hear({ type: "here", at: 20_000, asked: Math.floor(woken.began) });
  every(100, () => (woken.sent(0), woken.write()));
  assert.equal(await moves(woken), true, "its line is long, and its clock is behind");

  // Nobody knows yet how long the line is before the first answer.
  const first = open(undefined, 0, false);
  every(100, () => (first.sent(0), first.write()));
  assert.equal(await moves(first), true, "it may be behind all that");

  // What was sent just now came past every answer: there is none.
  const dead = open();
  every(100, () => (dead.sent(0), dead.write()));
  assert.equal(await moves(dead), false, "others go on writing");

  // One long frame that comes in small parts shows only in the browser's count.
  let bytes = 0;
  const pairs = async () => new Map([["now", { id: "now", type: "candidate-pair", bytesReceived: bytes }]]);
  const part = open(pairs);
  every(200, () => (bytes += part.isDone ? 40 : 1_200));
  assert.equal(await moves(part, 900), true, "it is on its way");
  part.isDone = true;
  assert.equal(await moves(part, 900), false, "the browser's own small talk is none");
});
