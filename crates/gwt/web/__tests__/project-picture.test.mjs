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

test("an image is drawn whole into a small square, on a ground when it needs one", async () => {
  const drawn = [];
  const fake = ({ pixels, width = 200, height = 100, broken = false }) => ({
    Image: class extends EventTarget {
      naturalWidth = width; naturalHeight = height;
      set src(address) { queueMicrotask(() => this.dispatchEvent(new Event(broken ? "error" : "load"))); }
    },
    OffscreenCanvas: class {
      constructor(width, height) { drawn.length = 0; drawn.push([width, height]); }
      getContext() {
        return { drawImage: (image, ...place) => drawn.push(place), getImageData: () => ({ data: pixels }),
          set fillStyle(colour) { drawn.push(colour); }, fillRect() {} };
      }
      async convertToBlob({ type }) { return type; }
    },
    FileReader: class extends EventTarget {
      readAsDataURL(blob) { this.result = `data:${blob}`; queueMicrotask(() => this.dispatchEvent(new Event("load"))); }
    },
  });
  assert.equal(await drawPicture(fake({ pixels: drawing(90, 0) }), "data:image/png;base64,one"), "data:image/png");
  assert.deepEqual(drawn, [[128, 128], [0, 32, 128, 64]]);
  await drawPicture(fake({ pixels: drawing(30, 0), height: 200 }), "data:image/png;base64,lines");
  assert.deepEqual(drawn.map(String), ["128,128", "0,0,128,128", "white", "14.079999999999998,14.079999999999998,99.84,99.84"]);
  for (const unreadable of [{ broken: true }, { width: 0 }, { pixels: null }]) {
    await assert.rejects(drawPicture(fake(unreadable), "data:image/png;base64,no"), /could not be read as an image/);
  }
});
