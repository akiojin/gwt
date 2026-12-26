import { test } from "node:test";
import assert from "node:assert/strict";
import { createComposerFiles, withoutFiles } from "../composer-files.js";

const settle = () => new Promise(resolve => setTimeout(resolve));

test("a sent message shows its words and the names of its files", () => {
  const id = "0123456789abcdef0123456789abcdef";
  assert.deepEqual(withoutFiles(`Look at this.\n\nFile: ".gwt/drop-files/${id}-build.log"`), { text: "Look at this.", files: ["build.log"] });
  assert.deepEqual(withoutFiles(`Files: [".gwt/drop-files/${id}-a, b.png", "C:\\\\work\\\\.gwt\\\\drop-files\\\\${id}-画面.png"]\n`),
    { text: "", files: ["a, b.png", "画面.png"] });
  for (const words of ["Plain words.", 'File: "src/main.rs"', "Look\n\nFiles: [1]", 'Look\nFile: ".gwt/drop-files/x"', "Files: [broken]", undefined]) {
    assert.equal(withoutFiles(words), null, words);
  }
});

test("files are added as they are chosen, and one that failed says why and can be tried again", async () => {
  let files = [], error = Object.assign(new Error("HTTP 413"), { status: 413 });
  const urls = { made: 0, createObjectURL() { return `blob:${++this.made}`; }, revoked: [], revokeObjectURL(url) { this.revoked.push(url); } };
  const composer = createComposerFiles({ urls, read: () => files, write: (_id, update) => { files = update(files); },
    upload: async file => { if (file.name === "big.zip" && error) throw error; return { upload_id: file.name }; } });
  const shown = () => files.map(({ name, state, error: reason }) => [name, state, reason]);
  assert.equal(composer.choose("s", [{ name: "a.png", type: "image/png" }, { name: "big.zip", type: "" }]), "");
  assert.deepEqual(files.map(({ state, preview }) => [state, preview]), [["adding", "blob:1"], ["adding", null]]);
  await settle();
  assert.deepEqual(shown(), [["a.png", "ready", ""], ["big.zip", "failed", "This file is too large."]]);
  error = null;
  composer.retry("s", files[0].id);
  composer.retry("s", files[1].id);
  await settle();
  assert.deepEqual(shown(), [["a.png", "ready", ""], ["big.zip", "ready", ""]]);
  assert.match(composer.choose("s", Array.from({ length: 15 }, () => ({ name: "x" }))), /up to 16/);
  assert.equal(files.length, 2);
  composer.remove("s", files[0].id);
  assert.deepEqual([files.length, urls.revoked], [1, ["blob:1"]]);
});
