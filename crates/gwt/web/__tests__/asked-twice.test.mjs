// mobile-remote-access FR-065: an answer that nobody can take back, on one of
// the computer's own screens on a phone.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createAskedTwice } from "../asked-twice.js";
import { createUiStateStore } from "../ui-state-store.js";

const ANSWER = { kind: "answer_decision", id: "p", request_id: 7, decision_id: "d", answer: "1. Approve — run it once" };
const ASKS = { kind: "decision_result", id: "p", request_id: 7, decision_id: "d", action: "answer", ok: false, error: "Nothing was sent yet.", sure: "gwt cannot bring that back." };

function page(reach = "sent") {
  const sent = [], told = [], asked = [];
  const asks = createUiStateStore(null);
  const twice = createAskedTwice({
    asks,
    send: message => { sent.push(message); return reach; },
    sheet: {
      ask: (text, how) => new Promise(answer => asked.push({ text, how, answer })),
      dismiss: () => asked.at(-1).answer(false),
    },
    tell: event => told.push(event),
  });
  twice.sends(ANSWER);
  return { twice, hears: result => asks.update(() => result), sent, told, asked, settle: () => new Promise(setImmediate) };
}

test("the same answer goes again only after the second yes", async () => {
  const { hears, sent, told, asked, settle } = page();
  hears(ASKS);
  assert.deepEqual([asked[0].text, asked[0].how.action], [ASKS.sure, "Approve"]);
  assert.deepEqual([sent, told], [[], []], "the screen does not hear of it yet");
  asked[0].answer(true);
  await settle();
  assert.deepEqual(sent, [{ ...ANSWER, sure: true }]);
  assert.deepEqual(told, []);
});

test("a no, and a connection that is gone, are told to the screen", async () => {
  for (const [yes, reach, words] of [[false, "sent", /Nothing was sent/], [true, "unavailable", /Not connected/]]) {
    const { hears, told, asked, settle } = page(reach);
    hears(ASKS);
    asked[0].answer(yes);
    await settle();
    assert.match(told[0].error, words);
    assert.deepEqual([told.length, told[0].ok, "sure" in told[0]], [1, false, false]);
  }
});

test("an answer from before the connection was lost is not sent again", async () => {
  const { twice, hears, sent, told, asked, settle } = page();
  twice.lost();
  hears(ASKS);
  await settle();
  assert.deepEqual([asked, sent, told.length], [[], [], 1]);
});

test("the question closes with the connection, and nothing is sent", async () => {
  const { twice, hears, sent, told, settle } = page();
  hears(ASKS);
  twice.lost();
  await settle();
  assert.deepEqual([sent, told.length], [[], 1]);
  twice.lost();
});
