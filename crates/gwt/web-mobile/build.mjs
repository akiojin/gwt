// Gather the phone's page into one folder of plain files, ready to be served
// from an origin of its own: `node crates/gwt/web-mobile/build.mjs <folder>`.

import { realpathSync } from "node:fs";
import { createHash } from "node:crypto";
import { cp, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = realpathSync(path.dirname(fileURLToPath(import.meta.url)));
const root = path.resolve(here, "../../..");
// At the address that never changes; `index.html` names the folder of the rest.
const FIXED = { "manifest.webmanifest": path.join(here, "manifest.webmanifest") };
for (const name of ["icon.png", "icon-maskable.png", "apple-touch-icon.png"]) FIXED[name] = path.join(root, "assets/icons", name);
const OWN = ["page.css", "words.js", "page.js", "link.js", "store.js", "together.js", "camera.js", "device.js", "conversion.js", "terminal.js", "touch-scroll.js", "project.js", "plain-words.js", "pictures.js", "project.css", "screen-frame.js", "uploads.js"];
const SHARED = {
  "say.js": path.join(here, "../web/say.js"),
  "words-ja.js": path.join(here, "../web/words/ja.js"),
  "vendor/jsQR.js": path.join(here, "vendor/jsQR.js"),
  "vendor/jsQR-LICENSE.txt": path.join(here, "vendor/jsQR-LICENSE.txt"),
  "vendor/xterm.mjs": path.join(here, "../web/vendor/xterm/xterm.mjs"),
  "outbox.js": path.join(here, "../web/outbox.js"),
  "composer-files.js": path.join(here, "../web/composer-files.js"),
  "markdown-tree.js": path.join(here, "../web-react/src/hosts/markdown-tree.js"),
  "terminal-output-buffer.js": path.join(here, "../web/terminal-output-buffer.js"),
  "terminal-copy-shortcut.js": path.join(here, "../web/terminal-copy-shortcut.js"),
  "terminal-input-commit.js": path.join(here, "../web/terminal-input-commit.js"),
  "terminal-wheel-scroll.js": path.join(here, "../web/terminal-wheel-scroll.js"),
  "vendor/xterm.css": path.join(here, "../web/vendor/xterm/xterm.css"),
  "vendor/tokens.css": path.join(here, "../web/styles/tokens.css"),
  "vendor/site-motions.css": path.join(here, "../web/styles/site-motions.css"),
  "vendor/site.css": path.join(here, "../web/styles/site.css"),
  "vendor/people.png": path.join(here, "../web/site/people.png"),
};

/// The frame has no origin, so no file is its `'self'`: its one script stands in
/// the page, which allows that very text.
export async function screenPage() {
  const page = await readFile(path.join(here, "screen.html"), "utf8");
  const script = await readFile(path.join(here, "screen.js"), "utf8");
  const digest = createHash("sha256").update(script).digest("base64");
  const whole = page.replace("script-src 'self'", `script-src 'sha256-${digest}'`).replace('<script src="screen.js"></script>', () => `<script>${script}</script>`);
  if (!whole.includes(digest) || !whole.includes(script) || script.includes("</script")) throw new Error("screen.html no longer takes its script");
  return whole;
}

/// A folder named by its content, so that a phone never mixes two pages nor
/// keeps an old one: see `renew` in `page.js`.
export async function build(target) {
  await mkdir(target, { recursive: true });
  // Never mix with files of something else, which would share the origin.
  if ((await readdir(target)).length) throw new Error(`${target} is not empty`);
  const files = new Map();
  for (const name of OWN) files.set(name, await readFile(path.join(here, name)));
  for (const [name, source] of Object.entries(SHARED)) files.set(name, await readFile(source));
  // In gwt's own screen this file lies two folders above xterm.
  const xterm = files.get("vendor/xterm.mjs").toString("utf8");
  const moved = xterm.replace('"../../terminal-output-buffer.js"', '"../terminal-output-buffer.js"');
  if (moved === xterm) throw new Error("xterm.mjs no longer asks for terminal-output-buffer.js");
  files.set("vendor/xterm.mjs", moved);
  // The PM's face: its picture lies beside the style sheet that shows it.
  const site = files.get("vendor/site.css").toString("utf8"), beside = site.replaceAll('"/site/people.png"', '"people.png"');
  if (beside === site) throw new Error("site.css no longer asks for people.png");
  files.set("vendor/site.css", beside);
  files.set("screen.html", await screenPage());
  const html = await readFile(path.join(here, "index.html"), "utf8");
  const hash = createHash("sha256").update(html);
  for (const [name, content] of files) hash.update(`\0${name}\0`).update(content);
  const folder = hash.digest("hex").slice(0, 12);
  await mkdir(path.join(target, folder, "vendor"), { recursive: true });
  for (const [name, content] of files) await writeFile(path.join(target, folder, name), content);
  for (const [name, source] of Object.entries(FIXED)) await cp(source, path.join(target, name));
  const named = html.replace(/(src|href)="([^"]+\.(?:css|js))"/g, (_, kind, name) => `${kind}="${folder}/${name}"`);
  await writeFile(path.join(target, "index.html"), named);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (!process.argv[2]) throw new Error("usage: node build.mjs <empty folder>");
  await build(path.resolve(process.argv[2]));
}
