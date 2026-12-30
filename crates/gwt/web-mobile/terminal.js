// The connected screen: the project's terminals and a line to type into them.
// The terminal in use here gets this screen's columns and rows. One that is
// used on the PC, or that a PC cannot size, is drawn at its own size and scrolls.

import { Terminal } from "./vendor/xterm.mjs";
import { endConversion } from "./conversion.js";
import { THERE } from "./device.js";
import { fromBase64 } from "./link.js";
import { classifyTerminalCopyKeyEvent } from "./terminal-copy-shortcut.js";
import { createTerminalInputCommitGate } from "./terminal-input-commit.js";
import { say } from "./say.js";

/// The size a new terminal has until the PC's screen shows it. A smaller one
/// here would push the first lines out of view.
const DEFAULT_GRID = { cols: 120, rows: 32 };
const KEPT_BYTES = 512 * 1024;
/// The letters of a terminal that fits this screen, and the smallest one.
const FITTED_FONT = 11;
const DESK_FONT = 13;
const SMALLEST_GRID = { cols: 20, rows: 6 };
/// A turn of the phone or a keyboard on its way changes the page many times.
const SETTLE_MS = 200;
/// How long a terminal may stay without a screen before the page says so.
const EMPTY_MS = 1_500;
/// So long a terminal that came by itself takes no key meant for the last one.
const CAME_MS = 700;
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

/// A program asks its terminal about itself, and gwt on the computer answers.
/// A second answer from here would be typed into the program.
function leaveQuestions({ parser }) {
  const taken = () => true;
  const asks = [{ final: "c" }, { prefix: ">", final: "c" }, { final: "n" }, { prefix: "?", final: "n" }, { final: "t" },
    { intermediates: "$", final: "p" }, { prefix: "?", intermediates: "$", final: "p" }];
  for (const ask of asks) parser.registerCsiHandler(ask, taken);
  parser.registerDcsHandler({ intermediates: "$", final: "q" }, taken);
  for (const color of [4, 10, 11, 12]) parser.registerOscHandler(color, data => data.includes("?"));
}
/// Whether the terminal is in front is for the computer's own screen to say.
const FOCUS = ["\x1b[I", "\x1b[O"];

const same = (a, b) => Boolean(a && b) && a.cols === b.cols && a.rows === b.rows;
/// Whether these bytes of a terminal show nothing: gwt also sends the screen of
/// a program that never wrote anything.
const isBlank = bytes =>
  bytes.length < 256 && !new TextDecoder().decode(bytes).replace(/\x1b(?:\[[0-?]*[ -/]*[@-~]|[ -/]*[0-~])/g, "").trim();
const titleOf = pane => pane.purpose_title || pane.dynamic_title || pane.agent_name || pane.title;

export class TerminalScreen {
  /// `kept` holds what is typed and not yet sent, see `keptWords`. With a
  /// keyboard at hand (`atDesk`) the person types into the terminal itself.
  constructor(root, connection, element, kept, atDesk = false) {
    this.connection = connection;
    this.atDesk = atDesk;
    this.font = atDesk ? DESK_FONT : FITTED_FONT;
    this.element = element;
    this.kept = kept;
    this.panes = [];
    this.shown = null;
    // What each pane shows: its last snapshot, and the output and the sizes
    // after it. `size` counts that output alone, as a new snapshot can be as
    // long as the last.
    this.content = new Map();
    // `kept.size` is the size this phone asked for and the terminal it was
    // for. Whether the PC gave it:
    this.fitted = Boolean(kept.size);
    // The keyboard takes lines away while it is open. The terminal keeps the
    // size it has without, by the width of the screen, so that a program is
    // not drawn anew each time. `uncovered` looks at the screen without it.
    this.uncovered = null;
    this.sizes = new Map();
    // The computer is away: what is pressed waits for it.
    this.away = false;
    /// For the head of the page, which names the computer and the project.
    this.choose = element("select", { ariaLabel: say`Terminal` });
    this.choose.onchange = () => {
      this.pick(this.choose.value);
      this.use();
    };
    this.view = element("div", { className: "terminal-view" });
    this.view.onclick = () => {
      if (this.justCame()) return;
      this.keep();
      this.use();
    };
    this.line = element("textarea", {
      rows: 1,
      placeholder: say`Type here`,
      ariaLabel: say`Text to send`,
      autocapitalize: "off",
      autocomplete: "off",
      spellcheck: false,
      // Words belong to one terminal, so there are none before it is there.
      readOnly: true,
    });
    this.cameAt = -Infinity;
    // They are about to write to the one they see.
    this.line.onfocus = () => this.shown && !this.justCame() && this.keep();
    this.line.oninput = () => {
      this.keep();
      this.kept.lines.set(this.shown, this.line.value);
    };
    const send = element("button", { className: "primary", type: "submit" }, say`Send`);
    const form = element("form", { className: "typing" }, this.line, send);
    form.onsubmit = event => {
      event.preventDefault();
      if (this.justCame()) return;
      endConversion(this.line);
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
      this.view,
      element("footer", { className: "session-foot", hidden: atDesk }, element("div", { className: "keys" }, ...keys), form),
    );
    this.fit = () => this.resize();
    globalThis.addEventListener("resize", this.fit);
  }

  /// The same terminals over a new connection, which sends their screens again.
  follows(connection) {
    this.connection = connection;
    // What was shown may be old: the first screen of a connection never waits.
    this.anew = true;
    // The computer may have taken a terminal back meanwhile. Its sizes tell.
    for (const pane of this.content.values()) pane.sized = false;
  }

  /// Drop the output of every terminal that the computer did not send again.
  forget(came) {
    for (const [id, pane] of this.content) {
      if (came.has(id)) continue;
      pane.parts = [pane.grid];
      pane.size = 0;
      pane.seen = false;
      if (id === this.shown) this.draw();
    }
  }

  focus() {
    if (this.atDesk) this.terminal?.focus();
  }

  type(data) {
    // A key pressed while the computer is away would arrive much later.
    if (!this.shown || this.away) return;
    // Meant for the screen that was here before this one came by itself.
    if (this.justCame()) return;
    this.keep();
    this.use();
    this.connection.input(this.shown, data);
  }

  /// Take what the person types into the terminal, with the copy keys of the
  /// computer they sit at.
  listen(terminal) {
    leaveQuestions(terminal);
    const gate = createTerminalInputCommitGate();
    gate.attach(terminal.textarea);
    terminal.textarea.addEventListener("compositionstart", () => (this.converting = true));
    terminal.textarea.addEventListener("compositionend", () => {
      this.converting = false;
      // After the terminal passed on what was converted.
      setTimeout(() => this.drawLate());
    });
    terminal.onSelectionChange(() => setTimeout(() => this.drawLate()));
    terminal.onScroll(() => setTimeout(() => this.drawLate()));
    terminal.onData(data => {
      const { forward, data: typed } = gate.accept(data);
      if (forward && !FOCUS.includes(typed)) this.type(typed);
    });
    terminal.attachCustomKeyEventHandler(event => {
      const { copy, clearSelectionAfterCopy } = classifyTerminalCopyKeyEvent(event, { hasSelection: terminal.hasSelection() });
      if (copy) {
        event.preventDefault();
        if (terminal.hasSelection()) {
          // What was not copied stays selected: the same keys then try again
          // and do not stop the program.
          navigator.clipboard?.writeText(terminal.getSelection()).then(() => {
            if (clearSelectionAfterCopy) terminal.clearSelection();
          }, () => {});
        }
        return false;
      }
      // The browser pastes what this computer copied. The key alone would make
      // the program look at the clipboard of the other one.
      const mac = /mac/i.test(navigator.userAgentData?.platform || navigator.platform);
      return mac || !event.ctrlKey || event.altKey || event.metaKey || event.key.toLowerCase() !== "v";
    });
  }

  /// A person uses the shown terminal on this phone: from now on it has this
  /// screen's size, until it is used on the computer.
  use() {
    if (this.away) return;
    this.kept.fits = true;
    clearTimeout(this.settling);
    this.askToFit();
  }

  fitSoon() {
    clearTimeout(this.settling);
    this.settling = setTimeout(() => {
      // Not before this connection told the size the terminal has now.
      if (this.shown && this.paneOf(this.shown).sized) this.askToFit();
    }, SETTLE_MS);
  }

  askToFit() {
    const width = this.view.offsetWidth;
    // The keyboard only covers the screen: the size is the one without it.
    const wanted = this.uncovered ? this.sizes.get(width) ?? this.uncovered(() => this.measure()) : this.measure();
    if (!wanted) return;
    this.sizes.set(width, wanted);
    if (!this.kept.fits || !this.shown || this.away) return;
    const id = this.shown;
    if (this.isOurs(id, wanted)) return;
    this.kept.size = { id, ...wanted };
    this.fitted = same(this.paneOf(id).grid, wanted);
    this.connection.size(id, wanted);
    if (this.fitted) this.letters(wanted);
  }

  /// Whether this is the size this phone asked for that terminal.
  isOurs(id, grid) {
    return this.kept.size?.id === id && same(this.kept.size, grid);
  }

  /// The columns and rows this screen has room for, or nothing while it is
  /// not shown.
  measure() {
    // With the room of scroll bars, which a terminal that fits does not have.
    const { offsetWidth, offsetHeight } = this.view;
    if (!offsetWidth || !offsetHeight) return null;
    const probe = this.element("span", { className: "terminal-probe", ariaHidden: "true" }, "W".repeat(50));
    probe.style.fontSize = `${this.font}px`;
    this.view.append(probe);
    const { width, height } = probe.getBoundingClientRect();
    probe.remove();
    const { paddingLeft, paddingRight, paddingTop, paddingBottom } = getComputedStyle(this.view);
    const cols = Math.floor((offsetWidth - parseFloat(paddingLeft) - parseFloat(paddingRight)) / (width / 50));
    const rows = Math.floor((offsetHeight - parseFloat(paddingTop) - parseFloat(paddingBottom)) / Math.ceil(height));
    if (!Number.isFinite(cols) || !Number.isFinite(rows)) return null;
    return { cols: Math.max(cols, SMALLEST_GRID.cols), rows: Math.max(rows, SMALLEST_GRID.rows) };
  }

  receive(event) {
    if (event.kind === "workspace_state") return this.project(event.workspace.tabs[0]);
    const pane = this.paneOf(event.id);
    if (event.type === "pane_grid") {
      this.sized(event.id, pane, { cols: event.cols, rows: event.rows });
    } else if (event.kind === "terminal_snapshot") {
      pane.parts = [pane.grid, fromBase64(event.data_base64)];
      pane.seen = !isBlank(pane.parts[1]);
      pane.size = 0;
      if (event.id === this.shown) this.drawSoon();
      else if (this.shown && !this.picked && this.isEmpty(this.shown)) this.look();
    } else if (event.kind === "terminal_output") {
      const bytes = fromBase64(event.data_base64);
      pane.parts.push(bytes);
      pane.size += bytes.length;
      pane.seen ||= !isBlank(bytes);
      if (event.id === this.shown) {
        if (pane.seen) this.note();
        this.terminal?.write(bytes, () => this.follow());
      } else if (this.shown && !this.picked && this.isEmpty(this.shown)) this.look();
      // Rather ask for a new snapshot than keep output without end.
      if (pane.size > KEPT_BYTES) {
        pane.parts = [pane.grid];
        pane.size = 0;
        // The screen that waited is gone too, and the next one comes.
        if (event.id === this.shown) this.late = false;
        this.connection.resync();
      }
    }
  }

  /// A pane has a new size. The output so far was made for the one before.
  sized(id, pane, grid) {
    const first = !pane.sized;
    pane.sized = true;
    if (same(pane.grid, grid) && !first) return;
    pane.grid = grid;
    if (pane.parts.length === 1) pane.parts = [grid];
    else pane.parts.push(grid);
    if (id !== this.shown) return;
    const ours = this.isOurs(id, grid);
    // The size was this phone's until the computer took the terminal back.
    if (!ours && this.fitted) this.leave();
    this.fitted = ours;
    this.apply(grid);
    if (first) this.fitSoon();
  }

  /// The terminal has another size than this phone's, until it is used here.
  leave() {
    this.kept.size = null;
    this.kept.fits = false;
    this.fitted = false;
  }

  paneOf(id) {
    let pane = this.content.get(id);
    if (!pane) this.content.set(id, (pane = { grid: DEFAULT_GRID, sized: false, parts: [DEFAULT_GRID], size: 0, seen: false }));
    return pane;
  }

  project(tab) {
    if (!tab) return;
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
    // Nobody chose the one that takes the place of a closed one.
    if (this.shown || !known.has(this.kept.terminal)) this.leave();
    if (this.shown) this.cameAt = performance.now();
    const latest = [...this.panes].sort((a, b) => b.z_index - a.z_index)[0];
    this.picked = known.has(this.kept.terminal) && this.kept.picked === this.kept.terminal;
    this.show(known.has(this.kept.terminal) ? this.kept.terminal : (latest?.id ?? null));
    if (!latest) this.note(say`No terminal is open in this project. Open one in gwt on ${THERE}, and it appears here.`);
  }

  /// The person's own choice. It stays, also while it has nothing to show.
  pick(id) {
    this.show(id);
    this.keep();
  }

  justCame() {
    return performance.now() - this.cameAt < CAME_MS;
  }

  /// The person writes here or chose it: nothing takes its place by itself.
  keep() {
    this.picked = true;
    this.kept.picked = this.shown;
  }

  isEmpty(id) {
    return !this.paneOf(id).seen;
  }

  /// A window of a program that does not run has a name and no screen, and
  /// looks like a terminal that is broken. Unless the person chose it, one that
  /// has something to show takes its place, also one that is opened later.
  look() {
    // Another terminal that goes on writing must not put this off for good.
    if (this.looking) return;
    this.looking = setTimeout(() => {
      this.looking = null;
      if (!this.shown || !this.isEmpty(this.shown)) return;
      const other = !this.picked && [...this.panes].sort((a, b) => b.z_index - a.z_index).find(({ id }) => !this.isEmpty(id));
      if (other) {
        this.cameAt = performance.now();
        return this.show(other.id);
      }
      const pane = this.panes.find(({ id }) => id === this.shown);
      this.note(pane
        ? say`${titleOf(pane)} has nothing to show. It may not be running. You can start it in gwt on ${THERE}.`
        : say`This terminal has nothing to show. It may not be running. You can start it in gwt on ${THERE}.`);
    }, EMPTY_MS);
  }

  /// Words in the place of a screen, or none.
  note(words) {
    this.view.querySelector(".blank")?.remove();
    if (words) this.view.append(this.element("p", { className: "blank", role: "status" }, words));
  }

  show(id) {
    if (id !== this.kept.size?.id) {
      this.kept.size = null;
      this.fitted = false;
    }
    clearTimeout(this.looking);
    this.looking = null;
    this.shown = id;
    if (id) this.kept.terminal = id;
    this.choose.value = id ?? "";
    const words = this.kept.lines.get(id) ?? "";
    if (words !== this.line.value || !id) {
      endConversion(this.line);
      this.line.value = words;
    }
    this.line.readOnly = !id;
    this.draw();
  }

  /// A new screen takes the place of the terminal, and with it a conversion, a
  /// selection or the place the person reads. It waits until they are done.
  drawSoon() {
    this.late = this.isInUse();
    if (!this.late) this.draw();
  }

  isInUse() {
    if (!this.atDesk || !this.terminal || this.anew) return false;
    const { viewportY, baseY } = this.terminal.buffer.active;
    return this.converting || this.terminal.hasSelection() || viewportY < baseY;
  }

  drawLate() {
    if (this.late) this.drawSoon();
  }

  draw() {
    // In the terminal itself, not in the line below it.
    endConversion(this.view);
    this.late = this.converting = this.anew = false;
    // A terminal that is drawn anew keeps the keyboard.
    const typing = Boolean(this.terminal?.textarea) && this.terminal.textarea === document.activeElement;
    this.terminal?.dispose();
    this.terminal = null;
    this.view.replaceChildren();
    this.followed = 0;
    if (!this.shown) return;
    const [grid, ...parts] = this.paneOf(this.shown).parts;
    const style = getComputedStyle(document.documentElement);
    this.terminal = new Terminal({
      ...grid,
      disableStdin: !this.atDesk,
      cursorBlink: this.atDesk,
      macOptionClickForcesSelection: true,
      allowProposedApi: true,
      scrollback: this.atDesk ? 5000 : 1000,
      fontSize: this.fontSize(grid),
      fontFamily: style.getPropertyValue("--font-mono").trim() || "monospace",
      theme: {
        background: style.getPropertyValue("--color-canvas-dark").trim(),
        foreground: style.getPropertyValue("--color-terminal-text").trim(),
      },
    });
    this.terminal.open(this.view);
    if (this.atDesk) this.listen(this.terminal);
    if (typing) this.focus();
    for (const part of parts) this.apply(part);
    if (this.isEmpty(this.shown)) this.look();
    this.fitSoon();
  }

  /// Write output, or change the size once all output before it is drawn.
  apply(part) {
    const terminal = this.terminal;
    if (!terminal) return;
    if (part instanceof Uint8Array) return terminal.write(part);
    terminal.write("", () => {
      if (terminal !== this.terminal) return;
      terminal.resize(part.cols, part.rows);
      this.letters(part);
    });
  }

  letters(grid) {
    if (!this.terminal) return;
    this.terminal.options.fontSize = this.fontSize(grid);
    this.follow();
  }

  /// Keep the line with the cursor in view where the screen is lower than the
  /// terminal, as it is above a keyboard, unless the person reads elsewhere.
  follow() {
    const { scrollTop, scrollHeight, clientHeight } = this.view;
    if (!this.terminal || (Math.abs(scrollTop - this.followed) > 24 && scrollTop + clientHeight < scrollHeight - 24)) return;
    const { rows, buffer } = this.terminal;
    const height = this.view.querySelector(".xterm-screen")?.clientHeight;
    if (!height) return;
    const line = ((buffer.active.cursorY + 1) * height) / rows;
    this.view.scrollTop = Math.max(0, line + 16 - this.view.clientHeight);
    this.followed = this.view.scrollTop;
  }

  /// The whole width, where letters stay readable that way. A wider terminal
  /// has to scroll in any case, so its letters keep a comfortable size.
  fontSize({ cols, rows }) {
    if (this.fitted && same(this.kept.size, { cols, rows })) return this.font;
    const { paddingLeft, paddingRight } = getComputedStyle(this.view);
    const width = this.view.clientWidth - parseFloat(paddingLeft) - parseFloat(paddingRight);
    const whole = Math.floor((width / cols / 0.61) * 2) / 2;
    return whole < 7 ? 11 : Math.min(14, whole);
  }

  resize() {
    if (!this.terminal) return;
    this.letters(this.terminal);
    this.fitSoon();
  }

  dispose() {
    clearTimeout(this.settling);
    clearTimeout(this.looking);
    this.looking = null;
    globalThis.removeEventListener("resize", this.fit);
    this.terminal?.dispose();
    this.terminal = null;
  }
}
