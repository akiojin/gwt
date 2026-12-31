import { test } from "node:test";
import assert from "node:assert/strict";
import { Uploads } from "../uploads.js";

const settle = () => new Promise(resolve => setTimeout(resolve, 20));
/// One connection to a computer, which keeps what it is sent.
const computer = () => {
  const sent = [];
  return { sent, send: frame => sent.push(frame), kinds: () => sent.map(({ type, id, data_base64: data }) => [type === "screen_upload" ? "begin" : data ? "part" : "end", id]) };
};

test("a file for the PM waits for a computer that takes it, and starts anew over the next connection", async () => {
  const uploads = new Uploads();
  const arrived = uploads.forMessage(new File(["hello"], "a.txt", { type: "text/plain" }), new AbortController().signal);
  const first = computer();
  uploads.follows(first.send);
  assert.deepEqual(first.sent, [], "it is not known yet whether its PM takes files");
  uploads.takes(true);
  await settle();
  assert.deepEqual(first.kinds(), [["begin", 1], ["part", 1]]);
  uploads.ended(first.send);

  const second = computer();
  uploads.follows(second.send);
  uploads.ended(first.send);
  uploads.takes(true);
  await settle();
  assert.deepEqual(second.kinds(), [["begin", 2], ["part", 2]], "the end of the earlier one changes nothing");
  uploads.receive({ type: "screen_uploaded", id: 1, upload_id: "old" });
  uploads.receive({ type: "screen_upload", id: 2, written: 5 });
  uploads.receive({ type: "screen_uploaded", id: 2, upload_id: "u2" });
  assert.deepEqual(await arrived, { upload_id: "u2", filename: "a.txt", size: 5 });
});

test("a file that is taken back, too large or not wanted there holds up no other", async () => {
  const uploads = new Uploads();
  const { sent, send, kinds } = computer();
  uploads.follows(send);
  uploads.takes(true);
  const stop = new AbortController();
  void uploads.forMessage(new File(["a"], "a"), stop.signal);
  const signal = new AbortController().signal;
  const next = uploads.forMessage(new File(["b"], "b"), signal);
  await settle();
  stop.abort();
  await settle();
  assert.deepEqual(kinds(), [["begin", 1], ["part", 1], ["end", 1], ["begin", 2], ["part", 2]]);
  uploads.receive({ type: "screen_uploaded", id: 2 });
  await assert.rejects(next, /did not take/);
  await assert.rejects(uploads.forMessage({ name: "big", size: 51 * 1024 * 1024 }, signal), { status: 413 });
  const waits = uploads.forMessage(new File(["c"], "c"), signal);
  uploads.takes(false);
  await assert.rejects(waits, "an earlier gwt was put back");
  assert.equal(sent.at(-1).data_base64, "");
});
