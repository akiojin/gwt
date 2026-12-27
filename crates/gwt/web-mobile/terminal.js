// The connected screen: the project's terminals and a line to type into them.
// The PC decides each terminal's size, so this draws at that size and scrolls.

import { Terminal } from "./vendor/xterm.mjs";
import { fromBase64 } from "./link.js";

/// The size a new terminal has until the PC's screen shows it. A smaller one
/// here would push the first lines out of view.
const DEFAULT_GRID = { cols: 120, rows: 32 };
const KEPT_BYTES = 512 * 1024;
/// The windows of a project that are terminals. The others hold gwt's own
/// screens, of which a phone gets nothing but the name.
const TERMINALS = ["shell", "claude", "codex", "agent"];
const KEYS = [
  ["Esc", "\x1b"],
  ["Tab", "\t"],
  ["↑", "\x1b[A"],
  ["↓", "\x1b[B"],
  ["Enter", "\r"],
  ["Ctrl C", "\x03"],
];

const titleOf = pane => pane.purpose_title || pane.dynamic_title || pane.agent_name || pane.title;

export class TerminalScreen {
  /// `kept` holds what is typed and not yet sent, see `keptWords`.
  constructor(root, connection, element, kept) {
    this.connection = connection;
    this.kept = kept;
    this.panes = [];
    this.shown = null;
    // What each pane shows: its last snapshot and the output after it. `size`
    // counts that output alone, as a new snapshot can be as long as the last.
    this.content = new Map();
    this.title = element("h1", { className: "session-title" }, "gwt");
    this.choose = element("select", { ariaLabel: "Terminal" });
    this.choose.onchange = () => this.show(this.choose.value);
    this.view = element("div", { className: "terminal-view" });
    this.line = element("textarea", {
      rows: 1,
      placeholder: "Type here",
      ariaLabel: "Text to send",
      autocapitalize: "off",
      autocomplete: "off",
      spellcheck: false,
      // Words belong to one terminal, so there are none before it is there.
      readOnly: true,
    });
    this.line.oninput = () => this.kept.lines.set(this.shown, this.line.value);
    const send = element("button", { className: "primary", type: "submit" }, "Send");
    const form = element("form", { className: "typing" }, this.line, send);
    form.onsubmit = event => {
      event.preventDefault();
      this.type(`${this.line.value.replaceAll("\n", "\r")}\r`);
      this.line.value = "";
      this.kept.lines.delete(this.shown);
    };
    const keys = KEYS.map(([label, data]) => {
      const key = element("button", { type: "button" }, label);
      key.onclick = () => this.type(data);
      return key;
    });
    root.replaceChildren(
      element("header", { className: "session-head" }, this.title, this.choose),
      this.view,
      element("footer", { className: "session-foot" }, element("div", { className: "keys" }, ...keys), form),
    );
    this.fit = () => this.resize();
    globalThis.addEventListener("resize", this.fit);
  }

  type(data) {
    if (this.shown) this.connection.input(this.shown, data);
  }

  receive(event) {
    if (event.kind === "workspace_state") return this.project(event.workspace.tabs[0]);
    const pane = this.paneOf(event.id);
    if (event.type === "pane_grid") {
      pane.grid = { cols: event.cols, rows: event.rows };
      if (event.id === this.shown) this.draw();
    } else if (event.kind === "terminal_snapshot") {
      pane.chunks = [fromBase64(event.data_base64)];
      pane.size = 0;
      if (event.id === this.shown) this.draw();
    } else if (event.kind === "terminal_output") {
      const bytes = fromBase64(event.data_base64);
      pane.chunks.push(bytes);
      pane.size += bytes.length;
      if (event.id === this.shown) this.terminal?.write(bytes);
      // Rather ask for a new snapshot than keep output without end.
      if (pane.size > KEPT_BYTES) {
        pane.chunks = [];
        pane.size = 0;
        this.connection.resync();
      }
    }
  }

  paneOf(id) {
    let pane = this.content.get(id);
    if (!pane) this.content.set(id, (pane = { grid: DEFAULT_GRID, chunks: [], size: 0 }));
    return pane;
  }

  project(tab) {
    if (!tab) return;
    this.title.textContent = tab.title;
    this.panes = tab.workspace.windows.filter(pane => TERMINALS.includes(pane.preset));
    const known = new Set(this.panes.map(pane => pane.id));
    for (const id of this.content.keys()) {
      if (known.has(id)) continue;
      this.content.delete(id);
      this.kept.lines.delete(id);
    }
    this.choose.replaceChildren(
      ...this.panes.map(pane => new Option(titleOf(pane), pane.id, false, pane.id === this.shown)),
    );
    this.choose.hidden = this.panes.length < 2;
    if (known.has(this.shown)) return;
    const latest = [...this.panes].sort((a, b) => b.z_index - a.z_index)[0];
    this.show(known.has(this.kept.terminal) ? this.kept.terminal : (latest?.id ?? null));
    if (!latest) this.view.textContent = "No terminal is open in this project.";
  }

  show(id) {
    this.shown = id;
    if (id) this.kept.terminal = id;
    this.choose.value = id ?? "";
    this.line.value = this.kept.lines.get(id) ?? "";
    this.line.readOnly = !id;
    this.draw();
  }

  draw() {
    this.terminal?.dispose();
    this.terminal = null;
    this.view.replaceChildren();
    if (!this.shown) return;
    const { grid, chunks } = this.paneOf(this.shown);
    const style = getComputedStyle(document.documentElement);
    this.terminal = new Terminal({
      ...grid,
      disableStdin: true,
      scrollback: 1000,
      fontSize: this.fontSize(grid.cols),
      fontFamily: style.getPropertyValue("--font-mono").trim() || "monospace",
      theme: {
        background: style.getPropertyValue("--color-canvas-dark").trim(),
        foreground: style.getPropertyValue("--color-terminal-text").trim(),
      },
    });
    this.terminal.open(this.view);
    for (const bytes of chunks) this.terminal.write(bytes);
  }

  /// The whole width, where letters stay readable that way. A wider terminal
  /// has to scroll in any case, so its letters keep a comfortable size.
  fontSize(cols) {
    const { paddingLeft, paddingRight } = getComputedStyle(this.view);
    const width = this.view.clientWidth - parseFloat(paddingLeft) - parseFloat(paddingRight);
    const whole = Math.floor((width / cols / 0.61) * 2) / 2;
    return whole < 7 ? 11 : Math.min(14, whole);
  }

  resize() {
    if (this.terminal) this.terminal.options.fontSize = this.fontSize(this.terminal.cols);
  }

  dispose() {
    globalThis.removeEventListener("resize", this.fit);
    this.terminal?.dispose();
    this.terminal = null;
  }
}
