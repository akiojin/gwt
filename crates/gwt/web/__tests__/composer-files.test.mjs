import { test } from "node:test";
import assert from "node:assert/strict";
import { createComposerFiles, withoutFiles } from "../composer-files.js";
import { createUiStateStore } from "../ui-state-store.js";

const settle = () => new Promise(resolve => setTimeout(resolve));

test("a sent message shows its words and the names of its files", () => {
  const id = "0123456789abcdef0123456789abcdef";
  assert.deepEqual(withoutFiles(`Look at this.\n\nFile: ".gwt/drop-files/${id}-build.log"`), { text: "Look at this.", files: ["build.log"], places: [`${id}-build.log`] });
  assert.deepEqual(withoutFiles(`Files: [".gwt/drop-files/${id}-a, b.png", "C:\\\\work\\\\.gwt\\\\drop-files\\\\${id}-画面.png"]\n`),
    { text: "", files: ["a, b.png", "画面.png"], places: [`${id}-a, b.png`, `${id}-画面.png`] });
  for (const words of ["Plain words.", 'File: "src/main.rs"', "Look\n\nFiles: [1]", 'Look\nFile: ".gwt/drop-files/x"', "Files: [broken]", undefined]) {
    assert.equal(withoutFiles(words), null, words);
  }
});

test("files are added as they are chosen, and one that failed says why and can be tried again", async () => {
  // The page keeps them in a state store, which takes plain data only.
  const store = createUiStateStore({ files: [] });
  let error = Object.assign(new Error("HTTP 413"), { status: 413 });
  const urls = { made: 0, createObjectURL() { return `blob:${++this.made}`; }, revoked: [], revokeObjectURL(url) { this.revoked.push(url); } };
  const composer = createComposerFiles({ urls, read: () => store.read().files, write: (_id, update) => store.update(({ files }) => ({ files: update(files) })),
    upload: async file => { if (file.name === "big.zip" && error) throw error; return { upload_id: file.name }; } });
  const shown = () => store.read().files.map(({ name, state, error: reason }) => [name, state, reason]);
  assert.equal(composer.choose("s", [new File(["a"], "a.png", { type: "image/png" }), new File(["b"], "big.zip")]), "");
  assert.deepEqual(store.read().files.map(({ state, preview }) => [state, preview]), [["adding", "blob:1"], ["adding", null]]);
  await settle();
  assert.deepEqual(shown(), [["a.png", "ready", ""], ["big.zip", "failed", "This file is too large."]]);
  error = null;
  composer.retry("s", store.read().files[0].id);
  composer.retry("s", store.read().files[1].id);
  await settle();
  assert.deepEqual(shown(), [["a.png", "ready", ""], ["big.zip", "ready", ""]]);
  assert.match(composer.choose("s", Array.from({ length: 15 }, () => ({ name: "x" }))), /up to 16/);
  assert.equal(store.read().files.length, 2);
  composer.drop("s", store.read().files[0].id);
  composer.sweep(store.read().files);
  assert.deepEqual([store.read().files.length, urls.revoked], [1, ["blob:1"]]);
});
