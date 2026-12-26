import assert from "node:assert/strict";
import { test } from "node:test";
import { drawPicture, groundFor, readImage } from "../project-picture.js";

// `solid` of 100 pixels in one grey, the rest clear.
const drawing = (solid, grey) => Uint8ClampedArray.from({ length: 400 }, (_, at) => at >= solid * 4 ? 0 : at % 4 === 3 ? 255 : grey);

test("only a drawing that one of the themes would hide gets a ground", () => {
  assert.equal(groundFor(drawing(30, 0)), "light", "black lines");
  assert.equal(groundFor(drawing(30, 255)), "dark", "white lines");
  assert.equal(groundFor(drawing(30, 128)), null, "seen on both");
  assert.equal(groundFor(drawing(90, 0)), null, "an icon that brings its own ground");
  assert.equal(groundFor(drawing(0, 0)), null);
});

test("a file that is no image, or is too large, is refused before it is read", async () => {
  await assert.rejects(drawPicture({}, { name: "notes.txt", size: 10 }), /Choose a PNG, JPEG, SVG, WebP, GIF or ICO file/);
  await assert.rejects(drawPicture({}, { name: "photo.PNG", size: 11 * 1024 * 1024 }), /larger than 10 MB/);
});

test("a kept image is read for the browser tab, and a missing one is none", async () => {
  const window = {
    fetch: async address => ({ ok: address === "/project-pictures/1.png", blob: async () => "bytes" }),
    FileReader: class extends EventTarget {
      readAsDataURL(blob) { this.result = `data:image/png;base64,${blob}`; queueMicrotask(() => this.dispatchEvent(new Event("load"))); }
    },
  };
  assert.equal(await readImage(window, "/project-pictures/1.png"), "data:image/png;base64,bytes");
  assert.equal(await readImage(window, "/project-pictures/2.png"), null);
});
