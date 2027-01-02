// screen-languages: the phone in Japanese. The language of a page is chosen
// once, before its modules load, so this has a file of its own.
import { test } from "node:test";
import assert from "node:assert/strict";

await import("../../web/words/ja.js");
const { Asks } = await import("../project.js");
const { Outbox, isHeldBack } = await import("../../web/outbox.js");

test("what became of a message is known by the computer's own words, and told in Japanese", async () => {
  for (const [error, sure, why] of [
    ["Input delivery is uncertain. Check the pane before retrying.", false, "もう一度送る前に、PMのターミナルを確かめてください。"],
    ["PTY I/O error: The text that gwt typed is not in the agent's input line, so gwt did not press Enter. Look at its terminal.",
      true, "PMのターミナルに、まだ送っていない文が残っています。"],
  ]) {
    const asks = new Asks(({ id }) => queueMicrotask(() => asks.receive({ id, error })));
    const outbox = Object.assign(new Outbox(), { ask: ask => asks.ask(ask), changed() {} });
    outbox.follows(true);
    outbox.add("Go on", [], []);
    await new Promise(resolve => setImmediate(resolve));
    const [item] = outbox.items;
    assert.deepEqual([item.state, item.sure, item.why], ["not", sure, why]);
    assert.equal(isHeldBack(item.why), sure, "only what stands there can be cleared");
  }
});
