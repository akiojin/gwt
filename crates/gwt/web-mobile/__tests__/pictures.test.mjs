import { test } from "node:test";
import assert from "node:assert/strict";
import { Pictures, forgetPictures } from "../pictures.js";
import { phoneStorage } from "./phone-storage.mjs";

const ID = "0b1e2c3d-0000-4000-8000-000000000001", HEX = ID.replaceAll("-", "");
const until = async there => {
  for (let times = 0; times < 200 && !there(); times += 1) await new Promise(resolve => setTimeout(resolve, 5));
  assert.ok(there());
};
function browser(storage = phoneStorage([])) {
  globalThis.indexedDB = storage.indexedDB;
  globalThis.createImageBitmap = async file => {
    if (file.broken) throw new Error("no picture");
    return { width: file.width, height: file.height };
  };
  globalThis.document = { createElement: () => ({
    getContext: () => ({ drawImage() {} }),
    toBlob(done, type) { done({ type, width: this.width, height: this.height }); },
  }) };
  return storage;
}

// pm-conversation-home FR-063, AC-076
test("a picture that was sent is small, stays when the page is opened anew, and goes with its computer", async () => {
  const storage = browser();
  let changes = 0;
  const pictures = new Pictures("studio", () => (changes += 1));
  assert.equal(pictures.show(HEX), null);
  await pictures.take(ID, { type: "image/png", width: 4000, height: 2000 });
  const canvas = pictures.show(HEX);
  assert.deepEqual([canvas.width, canvas.height, changes], [480, 240, 1]);
  await until(() => storage.kept.get("studio")?.length === 1);

  // The page is opened anew.
  let shown = 0;
  const again = new Pictures("studio", () => (shown += 1));
  assert.equal(again.show(HEX), null, "it is read first");
  await until(() => shown === 1);
  assert.equal(again.show(HEX).width, 480);
  assert.equal(new Pictures("other").show(HEX), null);
  await forgetPictures("studio");
  assert.equal(storage.kept.has("studio"), false);
});

test("what is no picture, or cannot be read as one, keeps its name", async () => {
  const storage = browser();
  const pictures = new Pictures("studio", () => assert.fail("nothing changed"));
  await pictures.take(ID, { type: "text/plain" });
  await pictures.take(ID, { type: "image/svg+xml", width: 1, height: 1 });
  await pictures.take(ID, { type: "image/png", broken: true });
  assert.equal(pictures.show(HEX), null);
  assert.equal(storage.kept.size, 0);
});

test("only so many are kept", async () => {
  const storage = browser();
  const pictures = new Pictures("studio");
  for (let number = 0; number < 63; number += 1) await pictures.take(`p${number}`, { type: "image/png", width: 1, height: 1 });
  const kept = storage.kept.get("studio");
  assert.deepEqual([kept.length, kept[0].id, kept.at(-1).id], [60, "p3", "p62"]);
});
