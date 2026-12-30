// An answer that only the person of this phone may give (Issue #6476, FR-056):
// to a question that lets gwt act or publish. The computer shows here all that
// the question says, makes up what the phone's passkey signs, and checks it.
// This file draws the steps and asks the phone to unlock; it decides nothing.

import { THERE } from "./device.js";
import { fromBase64, toBase64Url } from "./link.js";

const RANDOM = 32;
/// ECDSA with P-256 and SHA-256, which every phone's own passkeys can do.
const ES256 = -7;

/// Whether this browser has passkeys at all.
export const hasPasskeys = (scope = globalThis) => typeof scope.PublicKeyCredential === "function" && Boolean(scope.navigator?.credentials);

const cancelled = error => ["NotAllowedError", "AbortError"].includes(error?.name);

/// Make a passkey that the phone unlocks each time. Its key never leaves the
/// phone's own keeper; the computer gets the public half.
export async function makePasskey(computer, { navigator, crypto, location } = globalThis) {
  const { rawId, response } = await navigator.credentials.create({
    publicKey: {
      rp: { id: location.hostname, name: "gwt" },
      // Another name for each, so that none takes the place of another computer's.
      user: { id: crypto.getRandomValues(new Uint8Array(RANDOM)), name: `gwt on ${computer}`, displayName: `gwt on ${computer}` },
      challenge: crypto.getRandomValues(new Uint8Array(RANDOM)),
      pubKeyCredParams: [{ type: "public-key", alg: ES256 }],
      authenticatorSelection: { authenticatorAttachment: "platform", residentKey: "preferred", userVerification: "required" },
      attestation: "none",
    },
  });
  const key = response.getPublicKey?.();
  if (!key) throw new Error("this browser does not say the key");
  return { id: toBase64Url(rawId), key: toBase64Url(key) };
}

/// Ask the person to unlock the phone for exactly this.
export async function unlock({ challenge, passkey }, { navigator, location } = globalThis) {
  const { rawId, response } = await navigator.credentials.get({
    publicKey: {
      rpId: location.hostname,
      challenge: fromBase64(challenge),
      allowCredentials: [{ type: "public-key", id: fromBase64(passkey) }],
      userVerification: "required",
    },
  });
  return {
    id: toBase64Url(rawId),
    client_data: toBase64Url(response.clientDataJSON),
    authenticator_data: toBase64Url(response.authenticatorData),
    signature: toBase64Url(response.signature),
  };
}

/// The steps of one question on this screen. `ask` sends one step and settles
/// with the computer's next word; `draw` draws the questions again.
export class PersonAnswer {
  constructor(question, { ask, draw, written, element, computer, scope = globalThis }) {
    Object.assign(this, { question, ask, draw, written, element, computer, scope });
    this.reset();
  }

  reset(note = "") {
    Object.assign(this, { stage: "closed", busy: false, whole: null, passkey: false, option: null, sign: null, code: "", note });
  }

  /// One step after a press. What goes wrong is said, and nothing is tried again
  /// by itself.
  async step(work, failed) {
    if (this.busy) return;
    Object.assign(this, { busy: true, note: "" });
    this.draw();
    try {
      await work();
    } catch (error) {
      const words = cancelled(error) ? "It was not unlocked, so nothing was sent."
        : error?.refused ? error.message
          : `This did not reach ${THERE} for certain. Look there before you try again.`;
      Object.assign(this, { sign: null, code: "", ...failed });
      this.note = words;
    }
    this.busy = false;
    this.draw();
  }

  look = () => this.step(async () => {
    const { whole, passkey } = await this.ask({ ask: "look", question: this.question });
    Object.assign(this, { stage: "open", whole, passkey });
  }, { stage: "closed", whole: null });

  choose(option) {
    const { id: question, shown } = this.whole;
    return this.step(async () => {
      const { challenge, passkey } = await this.ask({ ask: "sign", question, shown, option });
      Object.assign(this, { stage: "chosen", option, sign: { challenge, passkey } });
      // It holds for one try: what was read may have changed.
    }, { stage: "closed", whole: null });
  }

  /// The browser unlocks only right after a press, so this has one of its own.
  answer = () => {
    const { option, sign, whole: { id: question, shown } } = this;
    return this.step(async () => {
      const said = await unlock(sign, this.scope);
      await this.ask({ ask: "answer", question, shown, option, said });
      this.stage = "done";
    }, { stage: "open", option: null });
  };

  setUp = () => this.step(async () => {
    const made = await makePasskey(this.computer(), this.scope);
    const { challenge, passkey } = await this.ask({ ask: "passkey", ...made });
    Object.assign(this, { stage: "made", sign: { challenge, passkey } });
  }, { stage: "open" });

  prove = () => this.step(async () => {
    const said = await unlock(this.sign, this.scope);
    await this.ask({ ask: "offered", said }, ({ code }) => {
      Object.assign(this, { stage: "asking", code });
      this.draw();
    });
    Object.assign(this, { stage: "open", passkey: true, sign: null, code: "" });
  }, { stage: "open" });

  again = () => {
    Object.assign(this, { stage: "open", option: null, sign: null, note: "" });
    this.draw();
  };

  button(label, act, className = "") {
    const node = this.element("button", { type: "button", className, disabled: this.busy }, ...[].concat(label));
    node.onclick = act;
    return node;
  }

  /// What the card of the question shows below its words.
  nodes() {
    const { element, whole, stage } = this;
    const said = text => element("p", { className: "note" }, text);
    const nodes = [];
    if (this.note) nodes.push(element("p", { className: "note bad", role: "alert" }, this.note));
    if (stage === "done") return [said("Your answer is on its way.")];
    if (stage === "closed") {
      nodes.push(said(`This lets the PM act, so answer it on ${THERE}, or here after your phone checks that it is you.`));
      nodes.push(this.button("Answer here", this.look));
      return nodes;
    }
    for (const { name, text, exact } of whole.parts) {
      nodes.push(element("section", { className: "part" }, element("h3", {}, name), element("p", {}, ...(exact ? [text] : this.written(text)))));
    }
    const picked = whole.options[this.option];
    if (stage === "chosen") {
      nodes.push(element("p", { className: "picked" }, "Your answer: ", element("b", {}, ...this.written(picked.label))));
      nodes.push(this.button("Unlock to answer", this.answer, "primary"), this.button("Choose again", this.again, "quiet"));
    } else if (stage === "made") {
      nodes.push(said("This phone has a key for it now. Unlock once to show that it works."));
      nodes.push(this.button("Unlock", this.prove, "primary"));
    } else if (stage === "asking") {
      nodes.push(element("p", { className: "note", role: "status" }, `Allow it on ${THERE}, if this number is shown there:`));
      nodes.push(element("p", { className: "check-code" }, `${this.code.slice(0, 3)} ${this.code.slice(3)}`));
    } else if (!this.passkey) {
      nodes.push(said(`To answer here, this phone needs a key that only you unlock, each time. You allow it once on ${THERE}.`));
      nodes.push(this.button("Set it up", this.setUp, "primary"));
    } else {
      nodes.push(element("div", { className: "choices" }, ...whole.options.map(({ label, effect, recommended }, option) => this.button([
        element("b", {}, ...this.written(label)),
        ...(recommended ? [element("span", { className: "pill" }, "Recommended")] : []),
        ...(effect ? [element("small", {}, ...this.written(effect))] : []),
      ], () => this.choose(option), "choice"))));
    }
    return nodes;
  }
}
