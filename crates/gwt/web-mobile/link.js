// The phone's side of a direct connection to gwt on the person's PC
// (Issue #6476; the PC's side is `src/mobile_host/`).
//
// GitHub is only a mailbox and is not trusted: this file acts on an answer
// only when the PC whose key was in the QR code signed it, and signs the PC's
// challenges only when every field matches this phone's own connection. It
// touches no page element, so that the tests can run it without a browser.

const API = "https://api.github.com";
const STUN = ["stun:stun.cloudflare.com:3478", "stun:stun.l.google.com:19302"];
const GATHER_MS = 4_000;
/// For the other addresses once one that is seen from outside is known.
const REST_MS = 600;
// A PC that has not been used for a day looks every 15 seconds.
const ANSWER_MS = 75_000;
const DIRECT_MS = 25_000;
const REPLY_MS = 20_000;
const SILENCE_MS = 5_000;
/// How long a computer has to answer a phone that is looked at again.
const THERE_MS = 1_500;
const LEFT_MS = 100;
/// What a computer sends is marked at least this often, so what comes longer
/// after its mark stood in line on the way.
const LINE_MS = 2_000;
/// How long a slow way may take for the next packet. What takes longer cannot
/// be told from a dead one within the time the person waits.
const STALL_MS = 6_000;
/// A piece of something long. Less is the browser's own small talk, or a short
/// word that leaves the page though nobody takes it.
const PIECE_BYTES = 600;
/// How long the PC lets a phone in; it ends the access itself.
const DEVICE_MS = 90 * 24 * 60 * 60 * 1_000;
const MAX_FRAME = 16 * 1024;
const MAX_SNAPSHOT = 4 * 1024 * 1024;
const INPUT_CHARS = 2_000;
const CHANNEL_LABEL = "gwt";
/// What a computer says only because this page sent something.
const isWord = ({ type, kind }) => type === "here" || type === "screen_upload" || type === "screen_uploaded" || kind === "mobile_ask_result";
const HEX32 = /^[0-9a-f]{64}$/;

/// `kind` is what the screen explains to the person:
/// offline, github, key, ended, computer, direct, expired, declined, invalid.
/// Only the PC's own signed word makes it `ended`: every key of the person's
/// reaches every mailbox, so what GitHub says may be somebody else's doing.
/// `away` is for the page alone: the connection broke while the person was
/// deciding, and they may still allow this phone.
export class LinkFailure extends Error {
  constructor(kind, detail = kind) {
    super(detail);
    this.name = "LinkFailure";
    this.kind = kind;
  }
}

const bytesOf = text => new TextEncoder().encode(text);
const textOf = bytes => new TextDecoder("utf-8", { fatal: true }).decode(bytes);

export function toBase64Url(bytes) {
  let binary = "";
  for (const byte of new Uint8Array(bytes)) binary += String.fromCharCode(byte);
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

export function fromBase64(text) {
  const binary = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
  return Uint8Array.from(binary, character => character.charCodeAt(0));
}

const toHex = bytes =>
  Array.from(new Uint8Array(bytes), byte => byte.toString(16).padStart(2, "0")).join("");

async function sha256Hex(data) {
  return toHex(await crypto.subtle.digest("SHA-256", typeof data === "string" ? bytesOf(data) : data));
}

/// The text of a QR code or of its copied form. Throws `invalid` or `expired`.
export function readPairingCode(text, now = Date.now()) {
  const trimmed = String(text).trim();
  let fields;
  try {
    if (!trimmed.startsWith("gwt1:")) throw new Error("prefix");
    fields = JSON.parse(trimmed.slice(5));
  } catch {
    throw new LinkFailure("invalid", "This is not a gwt code.");
  }
  const [repository, issue, comment, token, fingerprint, secret, hostId, project, expiresAt] =
    Array.isArray(fields) ? fields : [];
  const words = [repository, token, fingerprint, secret, hostId, project];
  if (
    fields.length !== 9 ||
    words.some(word => typeof word !== "string" || !word) ||
    ![issue, comment, expiresAt].every(number => Number.isSafeInteger(number) && number > 0) ||
    !/^[A-Za-z0-9-]+\/gwt-mobile-link$/.test(repository) ||
    !/^[\x21-\x7e]+$/.test(token) ||
    fromBase64(fingerprint).length !== 32 ||
    fromBase64(secret).length !== 32
  ) {
    throw new LinkFailure("invalid", "This is not a gwt code.");
  }
  if (now >= expiresAt * 1000) throw new LinkFailure("expired");
  return {
    mailbox: { repository, issue, comment, token },
    hostFingerprint: toHex(fromBase64(fingerprint)),
    hostId,
    project,
    secret: fromBase64(secret),
  };
}

/// This phone's own key. The private half can never leave the browser.
export async function createDeviceKey() {
  const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, [
    "sign",
    "verify",
  ]);
  return { privateKey: pair.privateKey, publicKey: await exportKey(pair.publicKey) };
}

const exportKey = async key => new Uint8Array(await crypto.subtle.exportKey("raw", key));

const signWith = async (privateKey, bytes) =>
  toBase64Url(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, privateKey, bytes));

/// Six digits both screens show while the person approves the phone.
export async function checkCode(signingPayload) {
  const digest = await crypto.subtle.digest(
    "SHA-256",
    bytesOf(`gwt-mobile-check-v1\0${signingPayload}`),
  );
  return String(new DataView(digest).getUint32(0) % 1_000_000).padStart(6, "0");
}

/// The one certificate fingerprint an SDP names, as lower-case hex.
export function sdpFingerprint(sdp) {
  const found = new Set(
    Array.from(sdp.matchAll(/^a=fingerprint:(\S+) (\S+)\s*$/gm), ([, kind, value]) =>
      kind.toLowerCase() === "sha-256" ? value.replaceAll(":", "").toLowerCase() : "",
    ),
  );
  const [only] = found;
  if (found.size !== 1 || !HEX32.test(only)) throw new LinkFailure("invalid", "Unusable SDP");
  return only;
}

/// The kinds of address one side offered, for the person who has to find out
/// why no direct connection came about. Never an address itself.
export function addressKinds(sdp) {
  const kinds = new Set();
  for (const [, address] of sdp.matchAll(/^a=candidate:\S+ \d+ udp \d+ (\S+) /gim)) {
    // A name the browser made up for an address it keeps to itself.
    if (!address.endsWith(".local")) kinds.add(address.includes(":") ? "IPv6" : "IPv4");
  }
  return [...kinds].sort().join(" and ") || "no address";
}

/// One phone's place in the person's repository.
class Mailbox {
  constructor({ repository, issue, comment, token }, { fetch, api }) {
    this.offerUrl = `${api}/repos/${repository}/issues/${issue}`;
    this.answerUrl = `${api}/repos/${repository}/issues/comments/${comment}`;
    this.token = token;
    this.fetch = fetch;
    this.etag = null;
  }

  async call(url, init, headers = {}) {
    let response;
    try {
      response = await this.fetch(url, {
        ...init,
        cache: "no-store",
        credentials: "omit",
        redirect: "error",
        referrerPolicy: "no-referrer",
        headers: {
          accept: "application/vnd.github+json",
          authorization: `Bearer ${this.token}`,
          "x-github-api-version": "2022-11-28",
          ...headers,
        },
      });
    } catch (error) {
      if (init.signal?.aborted) throw error;
      throw new LinkFailure(globalThis.navigator?.onLine === false ? "offline" : "github");
    }
    // GitHub does not take the key any more, or the mailbox is gone.
    if ([401, 404, 410].includes(response.status)) throw new LinkFailure("key");
    if (!response.ok && response.status !== 304) throw new LinkFailure("github");
    return response;
  }

  async writeOffer(body, signal) {
    await this.call(
      this.offerUrl,
      { method: "PATCH", body: JSON.stringify({ body: JSON.stringify(body) }), signal },
      { "content-type": "application/json" },
    );
  }

  /// The text the PC left, or `null` while it is unchanged.
  async readAnswer(signal) {
    const headers = this.etag ? { "if-none-match": this.etag } : {};
    const response = await this.call(this.answerUrl, { method: "GET", signal }, headers);
    if (response.status === 304) return null;
    this.etag = response.headers.get("etag");
    return String((await response.json()).body ?? "");
  }
}

function pause(ms, signal) {
  return new Promise((resolve, reject) => {
    const stop = () => {
      clearTimeout(timer);
      reject(signal.reason);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      resolve();
    }, ms);
    if (signal?.aborted) stop();
    else signal?.addEventListener("abort", stop, { once: true });
  });
}

/// The data channel's frames, read one by one until `follow` takes over.
class Frames {
  constructor(channel) {
    this.channel = channel;
    this.queue = [];
    this.waiting = null;
    this.follower = null;
    this.closed = false;
    channel.onmessage = ({ data }) => this.push(data);
    channel.onclose = () => this.end();
  }

  push(data) {
    if (typeof data !== "string" || data.length > MAX_FRAME) return this.channel.close();
    if (this.follower) return this.follower.frame(data);
    if (this.waiting) this.waiting.resolve(data);
    else this.queue.push(data);
  }

  end() {
    if (this.closed) return;
    this.closed = true;
    this.waiting?.reject(new LinkFailure("computer", "The computer closed the connection."));
    this.follower?.end();
  }

  /// The next frame of `type`. Anything else breaks the protocol.
  async next(type, ms) {
    let timer;
    const text = await new Promise((resolve, reject) => {
      if (this.queue.length) return resolve(this.queue.shift());
      if (this.closed) return reject(new LinkFailure("computer"));
      this.waiting = { resolve, reject };
      timer = setTimeout(() => reject(new LinkFailure("computer")), ms);
    }).finally(() => {
      clearTimeout(timer);
      this.waiting = null;
    });
    let frame;
    try {
      frame = JSON.parse(text);
    } catch {
      throw new LinkFailure("invalid");
    }
    if (frame?.type !== type) throw new LinkFailure("invalid", `Expected ${type}`);
    return frame;
  }

  /// Nobody waits for the next frame any more.
  forget() {
    this.waiting?.reject(new LinkFailure("away"));
  }

  follow(follower) {
    this.follower = follower;
    for (const frame of this.queue.splice(0)) follower.frame(frame);
    if (this.closed) follower.end();
  }
}

/// Every field of the PC's challenge that this phone knows itself must match
/// before the phone signs it.
function expectFields(payload, expected) {
  let fields;
  try {
    fields = JSON.parse(payload);
  } catch {
    throw new LinkFailure("invalid");
  }
  const matches =
    Array.isArray(fields) &&
    fields.length === expected.length &&
    expected.every((want, index) =>
      typeof want === "function"
        ? want(fields[index])
        : JSON.stringify(fields[index]) === JSON.stringify(want),
    );
  if (!matches) throw new LinkFailure("invalid", "The computer's challenge names something else.");
}

const isEpoch = value => typeof value === "string" && value.length > 0;
const isNonce = value => typeof value === "string" && HEX32.test(value);
const isTime = value => Number.isSafeInteger(value) && value > 0;

/// Whether the PC whose key was in the QR code signed `words`.
async function isFromHost({ host_key: hostKey, sig }, words, hostFingerprint) {
  const bytes = fromBase64(hostKey);
  if ((await sha256Hex(bytes)) !== hostFingerprint) return false;
  const key = await crypto.subtle.importKey("raw", bytes, { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"]);
  return crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key, fromBase64(sig), bytesOf(JSON.stringify(words)));
}

/// The PC leaves this in the mailbox when it ends the phone's access, or when
/// a QR code is over. Anybody else's word of it counts for nothing.
async function throwIfEnded(text, { hostFingerprint, hostId, origin, issue }) {
  let word;
  try {
    word = JSON.parse(text);
  } catch {
    return;
  }
  if (word?.type !== "ended" || word.v !== 1) return;
  const words = ["gwt-mobile-ended-v1", hostId, origin, issue];
  if (await isFromHost(word, words, hostFingerprint).catch(() => false)) throw new LinkFailure("ended");
}

async function verifyAnswer(text, { hostFingerprint, hostId, origin, issue, connectionId, offer }) {
  let answer;
  try {
    answer = JSON.parse(text);
  } catch {
    return null;
  }
  // Somebody else's or an earlier exchange: keep waiting for ours.
  if (answer?.connection_id !== connectionId) return null;
  if (answer.v !== 1 || answer.type !== "answer" || typeof answer.sdp !== "string") {
    throw new LinkFailure("invalid");
  }
  const words = [
    "gwt-mobile-answer-v1",
    hostId,
    origin,
    issue,
    connectionId,
    await sha256Hex(offer),
    await sha256Hex(answer.sdp),
  ];
  if (!(await isFromHost(answer, words, hostFingerprint))) {
    throw new LinkFailure("invalid", "The answer is not from the computer you paired.");
  }
  return answer.sdp;
}

function gathered(peer, signal) {
  if (peer.iceGatheringState === "complete") return Promise.resolve();
  const done = new Promise(resolve => {
    peer.addEventListener("icegatheringstatechange", () => {
      if (peer.iceGatheringState === "complete") resolve();
    });
  });
  // One silent STUN server must not hold up the addresses already found, least
  // of all once another one said how this phone is seen from outside.
  const seen = new Promise(resolve => {
    peer.addEventListener("icecandidate", ({ candidate }) => {
      if (candidate?.type === "srflx") resolve();
    });
  });
  return Promise.race([done, seen.then(() => pause(REST_MS, signal)), pause(GATHER_MS, signal)]);
}

function opened(peer, channel, signal) {
  const open = new Promise((resolve, reject) => {
    if (channel.readyState === "open") return resolve();
    channel.onopen = resolve;
    peer.addEventListener("connectionstatechange", () => {
      if (["failed", "closed"].includes(peer.connectionState)) reject(new LinkFailure("direct"));
    });
  });
  return Promise.race([
    open,
    pause(DIRECT_MS, signal).then(() => {
      throw new LinkFailure("direct");
    }),
  ]);
}

/// Connect to the PC. `computer` is a stored one (`deviceId` and `key` set) or
/// what `readPairingCode` returned with a new `key` and this phone's `name`.
/// `onStage` is told `finding`, `answered`, `approve` (with the check code and
/// what to come back with, see `returning`) and `approved`. Resolves to the connection and the device's identity.
export async function connect(computer, options = {}) {
  const {
    onStage = () => {},
    signal,
    origin = globalThis.location?.origin,
    api = API,
    stun = STUN,
    fetch = globalThis.fetch.bind(globalThis),
    PeerConnection = globalThis.RTCPeerConnection,
  } = options;
  const { mailbox, hostId, hostFingerprint, project, key } = computer;
  const box = new Mailbox(mailbox, { fetch, api });
  const peer = new PeerConnection({ iceServers: stun.length ? [{ urls: stun }] : [] });
  try {
    signal?.throwIfAborted();
    // Learn the current answer first: GitHub then sends only a new one. It
    // comes while this phone finds its own addresses.
    const before = box.readAnswer(signal);
    before.catch(() => {});
    const channel = peer.createDataChannel(CHANNEL_LABEL);
    const frames = new Frames(channel);
    await peer.setLocalDescription(await peer.createOffer());
    await gathered(peer, signal);
    const offer = peer.localDescription.sdp;
    const connectionId = crypto.randomUUID();
    const at = Math.floor(Date.now() / 1000);
    const deviceId = computer.deviceId ?? null;
    const message = bytesOf(
      JSON.stringify([
        "gwt-mobile-offer-v1",
        hostId,
        origin,
        mailbox.issue,
        deviceId ?? "pair",
        connectionId,
        at,
        await sha256Hex(offer),
      ]),
    );
    const sig = deviceId
      ? await signWith(key.privateKey, message)
      : await sealWith(computer.secret, message);
    const mine = { hostFingerprint, hostId, origin, issue: mailbox.issue };
    await throwIfEnded(await before, mine);
    await box.writeOffer(
      { v: 1, type: "offer", connection_id: connectionId, at, device_id: deviceId, sdp: offer, sig },
      signal,
    );
    onStage("finding");
    const answer = await waitForAnswer(box, signal, async text => {
      await throwIfEnded(text, mine);
      return verifyAnswer(text, { ...mine, connectionId, offer }).catch(error => {
        // A key or a signature that cannot even be read is no better than a wrong one.
        throw error instanceof LinkFailure ? error : new LinkFailure("invalid");
      });
    });
    onStage("answered");
    await peer.setRemoteDescription({ type: "answer", sdp: answer });
    await opened(peer, channel, signal).catch(error => {
      if (error?.kind === "direct") error.networks = { phone: addressKinds(offer), computer: addressKinds(answer) };
      throw error;
    });
    const abort = () => peer.close();
    signal?.addEventListener("abort", abort, { once: true });

    const send = frame => channel.send(JSON.stringify(frame));
    const known = {
      host: { host_id: hostId, coordinator_origin: origin },
      key: await sha256Hex(key.publicKey),
      connectionId,
      hostPeer: sdpFingerprint(answer),
      ownPeer: sdpFingerprint(offer),
    };
    const device = deviceId
      ? { deviceId, expiresAt: computer.expiresAt }
      : await pair({ peer, frames, send, computer, known, onStage });
    // Once now, and again every few minutes for as long as the PC asks.
    const prove = async challenge => {
      expectFields(challenge.signing_payload, [
        "gwt-mobile-auth-v2",
        "pc-host",
        "mobile-client",
        known.host,
        isEpoch,
        device.deviceId,
        known.key,
        project,
        connectionId,
        known.hostPeer,
        known.ownPeer,
        isNonce,
        challenge.challenge_id,
        isTime,
        isTime,
      ]);
      send({
        type: "auth_proof",
        challenge_id: challenge.challenge_id,
        signature: await signWith(key.privateKey, bytesOf(challenge.signing_payload)),
      });
    };
    await prove(await frames.next("auth_challenge", REPLY_MS));
    signal?.removeEventListener("abort", abort);
    return { ...device, connection: new Connection(peer, channel, frames, prove) };
  } catch (error) {
    // Closing says that the person gave up, which withdraws their question on
    // the PC. A connection that broke has nothing left to close.
    if (error?.kind !== "away") peer.close();
    throw error;
  }
}

async function sealWith(secret, bytes) {
  const key = await crypto.subtle.importKey(
    "raw",
    secret,
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  return toBase64Url(await crypto.subtle.sign("HMAC", key, bytes));
}

async function waitForAnswer(box, signal, verify) {
  const deadline = Date.now() + ANSWER_MS;
  let failures = 0;
  while (Date.now() < deadline) {
    await pause(1_000 * 2 ** Math.min(failures, 4), signal);
    try {
      const text = await box.readAnswer(signal);
      failures = 0;
      const answer = text === null ? null : await verify(text);
      if (answer !== null) return answer;
    } catch (error) {
      // A moment without GitHub is not the end of the attempt.
      if (!["offline", "github"].includes(error?.kind) || ++failures > 3) throw error;
    }
  }
  throw new LinkFailure("computer");
}

/// Ends when the connection has been broken for a while, as after the phone
/// stopped this page. The PC keeps the person's question open meanwhile.
function broken(peer, signal) {
  return new Promise((_, reject) => {
    let silence;
    const lost = () => reject(new LinkFailure("away"));
    const look = () => {
      clearTimeout(silence);
      if (peer.connectionState === "failed") lost();
      if (peer.connectionState === "disconnected") silence = setTimeout(lost, SILENCE_MS);
    };
    peer.addEventListener("connectionstatechange", look, { signal });
    signal.addEventListener("abort", () => clearTimeout(silence), { once: true });
    look();
  });
}

/// The computer as this phone knows it once the person allows it: the PC names
/// the device by the request this phone signed. Only this phone's own key opens
/// that door, and only after the person's answer.
export function returning({ secret: _spent, ...computer }, deviceId, now = Date.now()) {
  return { ...computer, deviceId, expiresAt: Math.floor((now + DEVICE_MS) / 1_000) };
}

async function pair({ peer, frames, send, computer, known, onStage }) {
  const { key, name, project } = computer;
  send({ type: "pair_request", name, public_key: toBase64Url(key.publicKey), project });
  const challenge = await frames.next("pair_challenge", REPLY_MS);
  const payload = challenge.signing_payload;
  let expiresAt = 0;
  expectFields(payload, [
    "gwt-mobile-pair-v1",
    "pc-host",
    "mobile-client",
    known.host,
    isEpoch,
    known.key,
    name,
    project,
    known.connectionId,
    known.hostPeer,
    known.ownPeer,
    isNonce,
    challenge.request_id,
    isTime,
    value => isTime(value) && (expiresAt = value) > 0,
  ]);
  send({
    type: "pair_proof",
    request_id: challenge.request_id,
    signature: await signWith(key.privateKey, bytesOf(payload)),
  });
  onStage("approve", await checkCode(payload), { deviceId: challenge.request_id, until: expiresAt });
  let paired;
  const watch = new AbortController();
  try {
    paired = await Promise.race([
      frames.next("paired", Math.max(0, expiresAt * 1000 - Date.now()) + REPLY_MS),
      broken(peer, watch.signal),
    ]);
  } catch (error) {
    // The PC only closes here when the person declined or the time ran out.
    throw error.kind === "computer" ? new LinkFailure("declined") : error;
  } finally {
    watch.abort();
    frames.forget();
  }
  if (typeof paired.device_id !== "string" || !isTime(paired.expires_at)) {
    throw new LinkFailure("invalid");
  }
  onStage("approved");
  return { deviceId: paired.device_id, expiresAt: paired.expires_at };
}

/// An authenticated connection. Set `onEvent` and `onEnd`, then call `start`.
export class Connection {
  constructor(peer, channel, frames, prove) {
    this.peer = peer;
    this.channel = channel;
    this.frames = frames;
    this.prove = prove;
    this.sequence = 0n;
    this.partial = null;
    /// When anything came last.
    this.heardAt = performance.now();
    /// When something that holds up an answer had last moved on, either way.
    this.movedAt = -Infinity;
    /// What stood here to be sent, and what the browser had received, when last
    /// looked at; and when a piece of something that is not whole yet came.
    this.waiting = 0;
    this.received = null;
    this.pieceAt = -Infinity;
    /// How much the computer got from this page.
    this.got = 0;
    /// Until when, in this page's time, all that the computer sent is here, and
    /// what its time is less than this page's.
    this.sentTo = -Infinity;
    this.behind = -Infinity;
    /// Whether this computer answers `are_you_there`. An earlier gwt does not.
    this.answers = false;
    /// How often it answered this page.
    this.words = 0;
    /// Since when something that was sent waits for a word, if anything does.
    this.sentAt = null;
    this.onEvent = () => {};
    this.onEnd = () => {};
    /// Whether nothing arrives for now, though the connection may come back.
    this.onAway = () => {};
    let silence;
    peer.addEventListener("connectionstatechange", () => {
      clearTimeout(silence);
      if (["failed", "closed"].includes(peer.connectionState)) return this.close();
      this.onAway(peer.connectionState === "disconnected");
      // A PC says when it ends the connection. One that lost its power or its
      // network, or whose word got lost, only goes silent.
      if (peer.connectionState === "disconnected") {
        silence = setTimeout(() => this.close(), SILENCE_MS);
      }
    });
  }

  /// Whether it is time to ask the computer: nothing came for so long, or what
  /// this page sent has waited as long for a word. Other things may come
  /// meanwhile and say nothing of what was sent (mobile-remote-access FR-062).
  isInDoubt(ms) {
    const now = performance.now();
    return now - this.heardAt >= ms || (this.answers && this.sentAt !== null && now - this.sentAt >= ms);
  }

  /// Whether something that a question or its answer may stand behind moved on
  /// within this time. Both ways keep their order, so a slow one is no dead one
  /// however long it takes. What others write just now is no such thing: it came
  /// past any answer.
  isMoving(ms = STALL_MS) {
    return performance.now() - Math.max(this.movedAt, this.pieceAt) < ms;
  }

  /// See whether more of what stands here left, or came of what is not whole.
  look(received) {
    const now = performance.now();
    const { bufferedAmount = 0 } = this.channel;
    if (this.waiting - bufferedAmount >= PIECE_BYTES) this.movedAt = now;
    this.waiting = bufferedAmount;
    if (received === null) return;
    if (this.received !== null && received - this.received >= PIECE_BYTES) this.pieceAt = now;
    this.received = received;
  }

  /// The computer said when it sent this, in its own time. That was before it
  /// came here, and an answer was sent after the question that it names. What
  /// lies between tells how far the clocks are apart, which changes, as they do
  /// not go alike. Until the first answer anything may have stood in line.
  sentAtTheirs(at, asked) {
    if (!Number.isFinite(at)) return;
    if (Number.isFinite(asked)) this.behind = Math.max(this.behind, asked - at);
    this.behind = Math.min(this.behind, performance.now() - at);
    this.sentTo = at + this.behind;
  }

  ask(type) {
    // The answer brings this page's time back: older ones may still be on their way.
    this.pass(type === "are_you_there" ? { type, at: Math.floor(performance.now()) } : { type });
  }

  /// Whether the computer still answers. A phone stops a page that nobody looks
  /// at, and afterwards the browser needs many seconds to see that the other
  /// side has given up. Any word is acknowledged at once, below what this page
  /// sees of it; an open project is not opened twice. With `onlyByWord`, a computer
  /// that has an answer of its own is there only by that.
  async isThere(ms = THERE_MS, onlyByWord = false) {
    const { answers } = this;
    let counts = Boolean(this.peer.getStats);
    const byCount = !(answers && onlyByWord);
    // The clock of a page may have stood still while nobody looked at it.
    if (byCount) this.behind = -Infinity;
    // Who came back is not cut off for what this browser cannot tell.
    if (byCount && !counts) return true;
    // Of each pair of addresses, as the browser forgets those it gave up.
    const received = async longest => {
      if (!counts) return null;
      const stats = await Promise.race([this.peer.getStats(), pause(longest)]);
      if (!stats) return null;
      const pairs = [...stats.values()].filter(({ type, bytesReceived }) => type === "candidate-pair" && Number.isFinite(bytesReceived));
      return new Map(pairs.map(({ id, bytesReceived }) => [id, bytesReceived]));
    };
    // What had arrived before the page was stopped is no answer.
    await pause(LEFT_MS);
    const before = await received(answers ? 3 * LEFT_MS : ms).catch(error => {
      if (!answers) throw error;
    });
    // A browser that does not even tell this says nothing about the computer.
    if (byCount && !before?.size) return true;
    // Nor does it get better at it, and each time takes a while.
    if (!before?.size) counts = false;
    const { words, sentAt } = this;
    try {
      this.ask(answers ? "are_you_there" : "project_open");
    } catch {
      // What cannot leave gets no answer, and that is seen below.
    }
    // What is sent from now on waits for a word of its own.
    this.sentAt = null;
    const wordless = isThere => {
      this.sentAt = sentAt ?? this.sentAt;
      return isThere;
    };
    const asked = performance.now();
    let last = asked;
    for (let waited = 0; waited < ms && !this.ended; ) {
      await pause(LEFT_MS);
      if (this.words > words) return true;
      if (!onlyByWord && this.heardAt > asked) return wordless(true);
      const pairs = (await received(3 * LEFT_MS).catch(error => {
        if (!answers) throw error;
      })) ?? new Map();
      this.look(pairs.size ? [...pairs.values()].reduce((sum, bytes) => sum + bytes) : null);
      if (byCount) for (const [id, bytes] of pairs) if (bytes > (before.get(id) ?? 0)) return wordless(true);
      // A page that is stopped once more has not waited all that time.
      const now = performance.now();
      waited += Math.min(now - last, 4 * LEFT_MS);
      last = now;
    }
    return wordless(false);
  }

  start() {
    this.frames.follow({ frame: text => this.receive(text), end: () => this.close() });
  }

  receive(text) {
    this.heardAt = performance.now();
    let event;
    try {
      const frame = JSON.parse(text);
      event = frame.type === "snapshot_chunk" ? this.collect(frame) : frame;
    } catch {
      return this.close();
    }
    if (this.answers) this.place(event);
    if (!event) return;
    if (isWord(event)) this.words += 1;
    if (event.kind === "computer" && event.answers === true) {
      this.answers = true;
      // It marks what it sends once it was asked.
      this.ask("are_you_there");
    }
    if (event.type === "auth_challenge") this.prove(event).catch(() => this.close());
    else if (event.type !== "here" && event.type !== "sent") this.onEvent(event);
  }

  /// See what this tells of both ways. `event` is null for a part of one.
  place(event) {
    const isAnswer = event?.type === "here";
    if (isAnswer || event?.type === "sent") this.sentAtTheirs(event.at, event.asked);
    const now = performance.now();
    // What came is whole now, and its own time says more than its pieces did.
    this.pieceAt = -Infinity;
    this.received = null;
    if (now - this.sentTo >= LINE_MS) this.movedAt = now;
    if (event?.type === "sent" && event.got > this.got) {
      this.got = event.got;
      this.movedAt = now;
    }
  }

  /// Chunks of one snapshot arrive in order and are never mixed.
  collect({ snapshot_id: id, index, count, data_base64: data }) {
    if (index === 0) this.partial = { id, count, parts: [], size: 0 };
    const partial = this.partial;
    if (!partial || partial.id !== id || partial.count !== count || partial.parts.length !== index) {
      throw new Error("snapshot order");
    }
    const bytes = fromBase64(data);
    partial.size += bytes.length;
    if (partial.size > MAX_SNAPSHOT) throw new Error("snapshot size");
    partial.parts.push(bytes);
    if (partial.parts.length < count) return null;
    this.partial = null;
    const whole = new Uint8Array(partial.size);
    let offset = 0;
    for (const part of partial.parts) {
      whole.set(part, offset);
      offset += part.length;
    }
    return JSON.parse(textOf(whole));
  }

  /// Type into one pane. Long text goes in order in several frames.
  input(window, data) {
    const characters = Array.from(data);
    for (let start = 0; start < characters.length; start += INPUT_CHARS) {
      this.send({
        type: "terminal_input",
        window,
        data: characters.slice(start, start + INPUT_CHARS).join(""),
        sequence: String(this.sequence++),
      });
    }
  }

  /// Give one pane this phone's size. A PC that cannot do it does nothing.
  size(window, { cols, rows }) {
    this.send({ type: "terminal_size", window, cols, rows });
  }

  /// Of the terminals only this one is on the screen, or none is. An earlier
  /// gwt does not know this, and sends what is in all of them.
  watch(window) {
    this.send({ type: "terminal_watch", window });
  }

  resync() {
    this.send({ type: "snapshot_resync" });
  }

  send(frame) {
    this.sentAt ??= performance.now();
    this.pass(frame);
  }

  pass(frame) {
    if (this.channel.readyState === "open") this.channel.send(JSON.stringify(frame));
  }

  close() {
    if (this.ended) return;
    this.ended = true;
    this.peer.close();
    this.onEnd();
  }
}
