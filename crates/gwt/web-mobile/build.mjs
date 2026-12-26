// Gather the phone's page into one folder of plain files, ready to be served
// from an origin of its own: `node crates/gwt/web-mobile/build.mjs <folder>`.

import { realpathSync } from "node:fs";
import { cp, mkdir, readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = realpathSync(path.dirname(fileURLToPath(import.meta.url)));
const root = path.resolve(here, "../../..");
const OWN = ["index.html", "manifest.webmanifest", "page.css", "page.js", "link.js", "store.js", "camera.js", "terminal.js", "project.js", "project.css"];
const SHARED = {
  "vendor/jsQR.js": path.join(here, "vendor/jsQR.js"),
  "vendor/jsQR-LICENSE.txt": path.join(here, "vendor/jsQR-LICENSE.txt"),
  "vendor/xterm.mjs": path.join(here, "../web/vendor/xterm/xterm.mjs"),
  // xterm asks for it two folders up, which from `vendor` is still the top.
  "terminal-output-buffer.js": path.join(here, "../web/terminal-output-buffer.js"),
  "vendor/xterm.css": path.join(here, "../web/vendor/xterm/xterm.css"),
  "vendor/tokens.css": path.join(here, "../web/styles/tokens.css"),
  "icon.png": path.join(root, "assets/icons/icon.png"),
};

export async function build(target) {
  await mkdir(target, { recursive: true });
  // Never mix with files of something else, which would share the origin.
  if ((await readdir(target)).length) throw new Error(`${target} is not empty`);
  await mkdir(path.join(target, "vendor"));
  for (const name of OWN) await cp(path.join(here, name), path.join(target, name));
  for (const [name, source] of Object.entries(SHARED)) await cp(source, path.join(target, name));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (!process.argv[2]) throw new Error("usage: node build.mjs <empty folder>");
  await build(path.resolve(process.argv[2]));
}
