import assert from "node:assert/strict";
import { test } from "node:test";

import { uploadAttachmentFile } from "../attachment-upload.js";

function uploadFixture(t) {
  const requests = [];
  class FakeRequest {
    upload = {};
    open() {}
    setRequestHeader() {}
    send() { requests.push(this); }
    abort() { this.aborted = true; this.onabort?.(); this.onloadend?.(); }
  }
  const saved = [globalThis.window, globalThis.fetch, globalThis.XMLHttpRequest];
  globalThis.window = {};
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ token: "test" }) });
  globalThis.XMLHttpRequest = FakeRequest;
  t.after(() => { [globalThis.window, globalThis.fetch, globalThis.XMLHttpRequest] = saved; });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  return requests;
}
const settle = () => new Promise(resolve => setImmediate(resolve));

test("an upload that stops moving ends, and one that keeps moving does not", async (t) => {
  const requests = uploadFixture(t);
  let outcome = null;
  uploadAttachmentFile({ name: "large.bin", size: 100 }).then(() => { outcome = "sent"; }, error => { outcome = error.message; });
  await settle();
  const [request] = requests;
  for (const loaded of [10, 20, 30]) {
    t.mock.timers.tick(50_000);
    request.upload.onprogress({ loaded });
  }
  await settle();
  assert.equal(outcome, null);

  t.mock.timers.tick(60_000);
  await settle();
  assert.equal(request.aborted, true);
  assert.match(outcome, /stopped making progress/);
});

test("a finished upload is left alone", async (t) => {
  const requests = uploadFixture(t);
  const upload = uploadAttachmentFile({ name: "small.txt", size: 1 });
  await settle();
  const [request] = requests;
  Object.assign(request, { status: 200, response: { upload_id: "one" } });
  request.onload();
  request.onloadend();
  assert.deepEqual(await upload, { upload_id: "one" });
  t.mock.timers.tick(120_000);
  assert.equal(request.aborted, undefined);
});
