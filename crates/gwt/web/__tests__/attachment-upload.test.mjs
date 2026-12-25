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
    abort() { this.aborted = true; this.onabort?.(); }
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
  assert.deepEqual(await upload, { upload_id: "one" });
  t.mock.timers.tick(120_000);
  assert.equal(request.aborted, undefined);
});

test("a page kept open over a gwt restart asks for the new token once and still uploads", async (t) => {
  const requests = uploadFixture(t);
  let tokens = 0;
  globalThis.fetch = async () => { tokens += 1; return { ok: true, json: async () => ({ token: `new-${tokens}` }) }; };
  const upload = uploadAttachmentFile({ name: "small.txt", size: 1 });
  await settle();
  Object.assign(requests[0], { status: 401, response: "" });
  requests[0].onload();
  await settle();
  assert.equal(requests.length, 2, "the refused upload is sent again with the new token");
  Object.assign(requests[1], { status: 200, response: { upload_id: "two" } });
  requests[1].onload();
  assert.deepEqual(await upload, { upload_id: "two" });

  const refused = uploadAttachmentFile({ name: "small.txt", size: 1 });
  refused.catch(() => {});
  await settle();
  for (const request of requests.slice(2)) { Object.assign(request, { status: 401, response: "" }); request.onload(); }
  await settle();
  Object.assign(requests[3], { status: 401, response: "" });
  requests[3].onload();
  await assert.rejects(refused, /HTTP 401/);
  assert.equal(requests.length, 4, "a second refusal ends the upload");
});
