// Draws a chosen image as the mark of a project (project-per-browser-tab
// FR-046). The page draws it, so every format the browser knows works, and an
// SVG stays an image: no script in it runs and nothing outside it is loaded.

import { say } from "./say.js";

const SIDE = 128;
const MOST_BYTES = 10 * 1024 * 1024;
const KINDS = ["png", "jpg", "jpeg", "svg", "webp", "gif", "ico"];
const UNREADABLE = say`This file could not be read as an image. Choose another one.`;

const light = value => (value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);

// A drawing that leaves most of its square clear needs a ground under it when
// the light or the dark theme would hide it. The ground a picture needs, or null.
// `pixels` is RGBA, a byte each.
export function groundFor(pixels) {
  let solid = 0, onLight = 0, onDark = 0;
  for (let at = 0; at < pixels.length; at += 4) {
    if (pixels[at + 3] < 128) continue;
    solid += 1;
    const luminance = 0.2126 * light(pixels[at] / 255) + 0.7152 * light(pixels[at + 1] / 255) + 0.0722 * light(pixels[at + 2] / 255);
    // Seen on white and on a near black, as far as a small mark needs it.
    if (1.05 / (luminance + 0.05) >= 1.8) onLight += 1;
    if ((luminance + 0.05) / 0.06 >= 1.8) onDark += 1;
  }
  if (!solid || solid >= pixels.length / 4 * 0.7) return null;
  if (onDark < solid / 2) return "light";
  return onLight < solid / 2 ? "dark" : null;
}

const readAsAddress = (window, file) => new Promise((resolve, reject) => {
  const reader = new window.FileReader();
  reader.addEventListener("load", () => resolve(reader.result));
  reader.addEventListener("error", () => reject(new Error(UNREADABLE)));
  reader.readAsDataURL(file);
});

// What gwt serves at `address`, as a `data:` address; null when it has none.
export async function readImage(window, address) {
  const answer = await window.fetch(address);
  return answer.ok ? readAsAddress(window, await answer.blob()) : null;
}

const load = (window, address) => new Promise((resolve, reject) => {
  const image = new window.Image();
  image.addEventListener("load", () => resolve(image));
  image.addEventListener("error", () => reject(new Error(UNREADABLE)));
  image.src = address;
});

// A browser refuses to give back some images it can show, so this can throw.
async function draw(window, image) {
  const { naturalWidth: width, naturalHeight: height } = image;
  if (!width || !height) throw new Error(UNREADABLE);
  const canvas = new window.OffscreenCanvas(SIDE, SIDE);
  const context = canvas.getContext("2d", { willReadFrequently: true });
  context.imageSmoothingQuality = "high";
  const place = room => {
    const scale = room / Math.max(width, height);
    context.drawImage(image, (SIDE - width * scale) / 2, (SIDE - height * scale) / 2, width * scale, height * scale);
  };
  place(SIDE);
  const ground = groundFor(context.getImageData(0, 0, SIDE, SIDE).data);
  if (ground) {
    context.fillStyle = ground === "light" ? "white" : "black";
    context.fillRect(0, 0, SIDE, SIDE);
    place(SIDE * 0.78);
  }
  return readAsAddress(window, await canvas.convertToBlob({ type: "image/png" }));
}

// The picture as a small square PNG, as a `data:` address. `source` is a file,
// or the `data:` address of one. Rejects with a sentence for the reader.
export async function drawPicture(window, source) {
  let address = source;
  if (typeof source !== "string") {
    if (!KINDS.includes(source.name.split(".").at(-1).toLowerCase())) throw new Error(say`Choose a PNG, JPEG, SVG, WebP, GIF or ICO file.`);
    if (source.size > MOST_BYTES) throw new Error(say`This file is larger than 10 MB. Choose a smaller one.`);
    address = await readAsAddress(window, source);
  }
  const image = await load(window, address);
  try { return await draw(window, image); } catch { throw new Error(UNREADABLE); }
}
