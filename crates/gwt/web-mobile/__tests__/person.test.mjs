import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { toBase64Url } from "../link.js";
import { PersonAnswer, hasPasskeys, makePasskey, unlock } from "../person.js";
import { Asks } from "../project.js";

const whole = {
  id: "q1#1", shown: "seal", question: "Publish it?",
  parts: [{ name: "Exact request", text: "`publish` the page\n<b>all</b> of it", exact: true }],
  options: [{ label: "Publish", effect: "once", recommended: false }, { label: "Keep", effect: "", recommended: true }],
};
const bytes = (...values) => Uint8Array.from(values).buffer;

/// A phone whose owner unlocks it, or not.
function phone() {
  const seen = [];
  const scope = {
    crypto: globalThis.crypto,
    location: { hostname: "phone.example" },
    PublicKeyCredential: class {},
    navigator: { credentials: {
      async create({ publicKey }) {
        seen.push(["create", publicKey]);
        return { rawId: bytes(1, 2), response: { getPublicKey: () => bytes(3) } };
      },
      async get({ publicKey }) {
        seen.push(["get", publicKey]);
        if (scope.refuses) throw Object.assign(new Error("no"), { name: "NotAllowedError" });
        return { rawId: bytes(1, 2), response: { clientDataJSON: bytes(4), authenticatorData: bytes(5), signature: bytes(6) } };
      },
    } },
  };
  return { scope, seen };
}

function open() {
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  const element = (name, properties = {}, ...children) => {
    const node = Object.assign(document.createElement(name), properties);
    node.append(...children);
    return node;
  };
  const asked = [];
  const { scope, seen } = phone();
  const answer = new PersonAnswer("q1#1", {
    element, scope,
    ask: (ask, asking) => new Promise((resolve, reject) => asked.push({ ask, asking, resolve, reject })),
    draw: () => {}, written: text => [text.replaceAll("`", "")], computer: () => "Studio",
  });
  const card = () => element("div", {}, ...answer.nodes());
  const press = label => [...card().querySelectorAll("button")].find(({ textContent }) => textContent.startsWith(label)).onclick();
  const settle = () => new Promise(resolve => setImmediate(resolve));
  const reply = async told => {
    asked.at(-1).resolve(told);
    await settle();
  };
  return { answer, asked, card, press, reply, settle, scope, seen };
}

const SAID = { id: "AQI", client_data: "BA", authenticator_data: "BQ", signature: "Bg" };

test("all of the question is read before it is answered, and each answer is unlocked for itself", async () => {
  const { answer, asked, card, press, reply, scope, seen, settle } = open();
  assert.match(card().textContent, /answer it on/);
  press("Answer here");
  assert.deepEqual(asked[0].ask, { ask: "look", question: "q1#1" });
  await reply({ whole, passkey: true });
  assert.match(card().textContent, /Exact request`publish`.*<b>all<\/b> of it/s);
  assert.equal(card().querySelector(".part b"), null, "it stays text");

  press("Publish");
  assert.deepEqual(asked[1].ask, { ask: "sign", question: "q1#1", shown: "seal", option: 0 });
  assert.deepEqual(seen, [], "the browser unlocks only after a press of its own");
  await reply({ challenge: toBase64Url(bytes(9, 9)), passkey: "AQI" });
  assert.match(card().textContent, /Your answer: Publish/);
  press("Unlock to answer");
  await settle();
  const [[kind, options]] = seen;
  assert.equal(kind, "get");
  assert.equal(options.userVerification, "required");
  assert.equal(options.rpId, "phone.example");
  assert.deepEqual([...options.challenge], [9, 9]);
  assert.deepEqual([...options.allowCredentials[0].id], [1, 2]);
  assert.deepEqual(asked[2].ask, { ask: "answer", question: "q1#1", shown: "seal", option: 0, said: SAID });
  await reply();
  assert.equal(answer.stage, "done");
  assert.equal(card().querySelector("button"), null);

  // Not unlocked: nothing is sent, and it is chosen again.
  answer.reset();
  press("Answer here");
  await reply({ whole, passkey: true });
  press("Keep");
  await reply({ challenge: "CQk", passkey: "AQI" });
  scope.refuses = true;
  const before = asked.length;
  press("Unlock to answer");
  await settle();
  assert.equal(asked.length, before);
  assert.match(card().textContent, /not unlocked, so nothing was sent/);

  // It says something else by now: it is read again from the start.
  press("Keep");
  asked.at(-1).reject(Object.assign(new Error("Read it again."), { refused: true }));
  await settle();
  assert.match(card().textContent, /Read it again/);
  assert.equal(card().querySelector(".part"), null);
});

test("a phone sets up its key once, and the computer's window decides", async () => {
  const { asked, card, press, reply, seen, settle } = open();
  press("Answer here");
  await reply({ whole, passkey: false });
  assert.equal(card().querySelector(".choices"), null);
  press("Set it up");
  await settle();
  const [, made] = seen[0];
  assert.equal(made.rp.id, "phone.example");
  assert.equal(made.user.name, "gwt on Studio");
  assert.equal(made.user.id.length, 32);
  assert.equal(made.attestation, "none");
  assert.equal(made.authenticatorSelection.userVerification, "required");
  assert.deepEqual(asked[1].ask, { ask: "passkey", id: "AQI", key: "Aw" });
  await reply({ challenge: "CQk", passkey: "AQI" });
  press("Unlock");
  await settle();
  assert.deepEqual(asked[2].ask, { ask: "offered", said: SAID });
  asked[2].asking({ code: "012345" });
  assert.match(card().textContent, /012 345/);
  await reply({});
  assert.ok(card().querySelector(".choices"));
});

test("a step hears the computer's next word, and waits longer for its window", async () => {
  const sent = [];
  const asks = new Asks(frame => sent.push(frame), 20);
  const codes = [];
  const step = asks.step({ ask: "offered" }, ({ code }) => codes.push(code));
  assert.deepEqual(sent, [{ type: "person_ask", id: 1, ask: { ask: "offered" } }]);
  asks.hear({ kind: "mobile_person", id: 1, told: "asking", code: "012345" });
  await new Promise(resolve => setTimeout(resolve, 40));
  asks.hear({ kind: "mobile_person", id: 1, told: "allowed" });
  await step;
  assert.deepEqual(codes, ["012345"]);
  const refused = asks.step({ ask: "look" });
  asks.hear({ kind: "mobile_person", id: 2, told: "refused", reason: "Not here." });
  await assert.rejects(refused, { message: "Not here.", refused: true });
  await assert.rejects(asks.step({ ask: "look" }), /no answer/);
});

test("a browser without passkeys, or one that hides the key, is told apart", async () => {
  const { scope } = phone();
  assert.equal(hasPasskeys(scope), true);
  assert.equal(hasPasskeys({ navigator: {} }), false);
  scope.navigator.credentials.create = async () => ({ rawId: bytes(1), response: {} });
  await assert.rejects(makePasskey("Studio", scope), /does not say the key/);
  assert.deepEqual(await unlock({ challenge: "CQk", passkey: "AQI" }, scope), SAID);
});
