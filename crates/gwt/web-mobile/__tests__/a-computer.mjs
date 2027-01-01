// A computer as the phone's page meets it: it answers through the mailbox at
// GitHub and then over the direct connection.

import { connect, createDeviceKey, toBase64Url } from "../link.js";

export const ORIGIN = "https://phone.example";
export const HOST_ID = "0f8fad5b-d9cb-469f-a165-70867728950e";
export const PROJECT = "0123456789abcdef";
export const P256 = { name: "ECDSA", namedCurve: "P-256" };
export const SIGN = { name: "ECDSA", hash: "SHA-256" };
export const HOST_PRINT = "AB".repeat(32);
export const OWN_PRINT = "CD".repeat(32);
export const sdpWith = print => `v=0\r\na=fingerprint:sha-256 ${print.match(/../g).join(":")}\r\n`;
export const hex = async data =>
  Buffer.from(await crypto.subtle.digest("SHA-256", typeof data === "string" ? Buffer.from(data) : data)).toString("hex");

/// A computer that answers through the mailbox and then over the channel.
export async function computer(change = {}) {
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
          change.hears?.(this, frame);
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
        this.challenge = await this.asksForProof(change.project ?? PROJECT);
      });
    }
    /// Ask the phone to prove its key for this project.
    async asksForProof(project, id = "challenge-1") {
      const payload = JSON.stringify([
        "gwt-mobile-auth-v2", "pc-host", "mobile-client", { host_id: HOST_ID, coordinator_origin: ORIGIN },
        "epoch", "device-1", await hex(key.publicKey), project, seen.offers.at(-1).connection_id,
        (change.hostPrint ?? HOST_PRINT).toLowerCase(), OWN_PRINT.toLowerCase(), "ef".repeat(32), id, 100, 160,
      ]);
      this.says({ type: "auth_challenge", challenge_id: id, signing_payload: payload });
      return payload;
    }
    says(frame) {
      this.channel.onmessage({ data: JSON.stringify(frame) });
    }
    /// A whole event, as the list of projects.
    tells(event) {
      this.says({ type: "snapshot_chunk", snapshot_id: `event-${(this.told = (this.told ?? 0) + 1)}`, index: 0, count: 1, data_base64: Buffer.from(JSON.stringify(event)).toString("base64") });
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
  return { start, seen, key, stored, fetch, PeerConnection, peer: () => peer, leave: async word => (comment = await word(endedWord, comment)) };
}
