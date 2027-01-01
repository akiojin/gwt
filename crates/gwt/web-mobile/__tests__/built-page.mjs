// The page as it is published, for the tests that need its terminals.

import { mkdtemp, readdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { build } from "../build.mjs";

/// Resolves to the folder to remove afterwards, and to the address of each of
/// its files. The terminal's own library comes with the built page; this one
/// only keeps what is written into it.
export async function builtPage() {
  const built = await mkdtemp(path.join(tmpdir(), "gwt-mobile-page-"));
  await build(built);
  // The folder is named by its content.
  const target = path.join(built, (await readdir(built)).find(name => /^[0-9a-f]{12}$/.test(name)));
  await writeFile(path.join(target, "package.json"), '{"type":"module"}');
  await writeFile(path.join(target, "vendor/xterm.mjs"), XTERM);
  return { built, file: name => pathToFileURL(path.join(target, name)).href };
}

const XTERM = `export class Terminal {
    constructor(options) { Object.assign(this, { options, cols: options.cols, rows: options.rows, text: "", sizes: [] }); }
    open() {}
    write(bytes, done) { this.text += Buffer.from(bytes).toString(); done?.(); }
    resize(cols, rows) { Object.assign(this, { cols, rows }); this.sizes.push([cols, rows, this.text]); }
    dispose() { this.disposed = true; }
    textarea = globalThis.document.createElement("textarea");
    asked = [];
    parser = {
      registerCsiHandler: ({ prefix = "", intermediates = "", final }, take) => this.asked.push([prefix + intermediates + final, take([])]),
      registerDcsHandler: ({ intermediates, final }, take) => this.asked.push(["DCS " + intermediates + final, take([])]),
      registerOscHandler: (code, take) => this.asked.push(["OSC " + code, take("?"), take("rgb:00/00/00")]),
    };
    onData(typed) { this.typed = typed; }
    attachCustomKeyEventHandler(press) { this.press = press; }
    selection = "";
    hasSelection() { return Boolean(this.selection); }
    getSelection() { return this.selection; }
    clearSelection() { this.selection = ""; }
    buffer = { active: { baseY: 0, viewportY: 0 } };
    onSelectionChange(done) { this.selected = done; }
    onScroll(done) { this.scrolled = done; }
    scrollLines(lines) { const active = this.buffer.active; active.viewportY = Math.max(0, Math.min(active.baseY, active.viewportY + lines)); }
    modes = { mouseTrackingMode: "none" };
    focus() { this.focused = true; }
  }`;
