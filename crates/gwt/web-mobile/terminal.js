// The connected screen: the project's terminals and a line to type into them.
// The terminal in use here gets this screen's columns and rows. One that is
// used on the PC, or that a PC cannot size, is drawn at its own size and scrolls.

import { Terminal } from "./vendor/xterm.mjs";
import { endConversion } from "./conversion.js";
import { THERE } from "./device.js";
import { fromBase64 } from "./link.js";
import { classifyTerminalCopyKeyEvent } from "./terminal-copy-shortcut.js";
import { createTerminalInputCommitGate } from "./terminal-input-commit.js";
import { applicationScrollInputForWheel, hasNormalScrollback, isTerminalMouseTrackingActive } from "./terminal-wheel-scroll.js";
import { touchScroll } from "./touch-scroll.js";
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
/// What an earlier gwt calls the window of a PM.
const PM_BRANCH = "pm/resident";
/// A list on a phone breaks a long name over many lines, so it is cut to one.
/// A letter of Japanese is as wide as two of these.
const NAME_WIDTH = 34;
function shortly(name) {
  let width = 0, short = "";
  for (const letter of name) {
    width += letter.codePointAt(0) > 0x2E7F ? 2 : 1;
    if (width > NAME_WIDTH) return `${short.trimEnd()}…`;
    short += letter;
  }
  return name;
}
/// Of these the program does not run.
const ENDED = ["stopped", "error", "interrupted"];
/// Of these nobody reads what is typed. An interrupted one can go on.
const GONE = ["stopped", "error"];
/// As in gwt's own screen: lines of these move, and nothing is told.
const STILL = ["stopped", "interrupted"];
/// A program with the mouse takes this many lines at a turn of the wheel.
const WHEEL_LINES = 2;
/// The finger goes this far for a page, as in gwt's own screen.
const PAGE_PX = 48;
/// Signs that a phone draws as colored pictures, though a terminal means the
/// plain ones. `\uFE0E` asks for those; the round one has none on a phone.
const SIGNS = /(?!\p{Emoji_Presentation})(?=\p{Emoji})[\u2000-\u3299]\uFE0F?/gu;
const plain = text => text.replace(/\u23FA\uFE0F?/g, "\u25CF").replace(SIGNS, sign => `${sign[0]}\uFE0E`);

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
    // Typed while it is being asked whether the computer is there.
    this.held = [];
    this.problem = element("p", { className: "note bad", role: "alert", hidden: true });
    // They are about to write to the one they see.
    this.line.onfocus = () => this.shown && !this.justCame() && this.keep();
    this.line.oninput = () => {
      this.keep();
      if (!this.shown) return;
      this.kept.lines.set(this.shown, this.line.value);
      if (this.pane()) this.kept.names.set(this.shown, this.nameOf(this.pane()));
      this.problem.hidden = true;
      // Nothing is left to say to one that ended.
      if (!this.line.value && ENDED.includes(this.pane()?.status)) this.project(this.tab);
    };
    const send = element("button", { className: "primary", type: "submit" }, say`Send`);
    const form = element("form", { className: "typing" }, this.line, send);
    form.onsubmit = event => {
      event.preventDefault();
      if (this.justCame()) return;
      endConversion(this.line);
      if (GONE.includes(this.pane()?.status)) {
        this.tellEnded();
        return;
      }
      // What did not go stays in the field.
      if (!this.type(`${this.line.value.replaceAll("\n", "\r")}\r`, this.line.value)) return;
      this.line.value = "";
      this.kept.lines.delete(this.shown);
      this.problem.hidden = true;
    };
    const keys = KEYS.map(([label, data]) => {
      const key = element("button", { type: "button" }, label);
      key.onclick = () => this.type(data);
      return key;
    });
    root.replaceChildren(
      this.view,
      ...(atDesk ? [this.problem] : []),
      element("footer", { className: "session-foot", hidden: atDesk }, element("div", { className: "keys" }, ...keys), ...(atDesk ? [] : [this.problem]), form),
    );
    this.latest = element("button", { type: "button", className: "latest", hidden: true }, "↓ Latest");
    this.latest.onclick = () => {
      this.halt();
      this.terminal?.scrollToBottom();
      this.view.scrollTop = this.view.scrollHeight;
      this.moved();
    };
    this.view.after(this.latest);
    this.halt = touchScroll(this.view, (by, at, glides) => this.scroll(by, at, glides));
    this.view.addEventListener("touchstart", () => (this.part = 0), { passive: true });
    this.fit = () => this.resize();
    globalThis.addEventListener("resize", this.fit);
  }

  /// The same terminals over a new connection, which sends their screens again.
  follows(connection) {
    this.connection = connection;
    // What was shown may be old: the first screen of a connection never waits.
    this.anew = true;
    // The computer may have taken a terminal back meanwhile. Its sizes tell.
    for (const pane of this.content.values()) pane.sized = pane.came = false;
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

  /// Whether a key reaches the terminal that the person sees. One pressed while
  /// the computer is away would arrive much later, or never. Another was meant
  /// for the screen that was here before this one came by itself.
  takesKeys() {
    return Boolean(this.shown) && !this.away && !this.isUnsure?.() && !this.justCame();
  }

  /// Answers whether it is on its way. `line` is what it was in the field.
  type(data, line = "") {
    if (this.shown && !this.away && !this.justCame() && this.isUnsure?.()) {
      this.held.push({ id: this.shown, data, line });
      return true;
    }
    if (this.isStrange && !line && this.shown && !this.away) {
      this.say(say`${this.pane() ? this.nameOf(this.pane()) : say`Another terminal`} is shown now. Press it first, then your keys go there.`);
      return false;
    }
    if (!this.takesKeys()) {
      if (!this.shown || !this.justCame()) this.refused?.();
      return false;
    }
    this.keep();
    this.use();
    this.connection.input(this.shown, data);
    return true;
  }

  say(words) {
    this.problem.textContent = words;
    this.problem.hidden = false;
  }

  tellEnded() {
    this.say(say`This program has ended, so your text stays here. You can start it in gwt on ${THERE}.`);
  }

  /// The computer is there, or it is not. Then a line that was held goes back
  /// to its field, as one for a program that ended, and single keys are gone.
  known(isThere) {
    const isGone = ({ id }) => {
      const pane = this.panes.find(pane => pane.id === id);
      return !pane || GONE.includes(pane.status);
    };
    const held = this.held.splice(0);
    const back = held.filter(one => !isThere || isGone(one));
    for (const { id, data } of held.filter(one => !back.includes(one))) this.connection.input(id, data);
    if (isThere && (this.waitsToFit || held.length > back.length)) this.use();
    // It is asked for once the computer is there again.
    if (!isThere && this.waitsToFit) this.kept.fits = true;
    this.waitsToFit = false;
    // The last one first, as each goes before what stands there.
    for (const { id, line } of back.reverse()) {
      if (!line) continue;
      const words = [line, this.kept.lines.get(id)].filter(Boolean).join("\n");
      this.kept.lines.set(id, words);
      if (id !== this.shown) continue;
      this.line.value = words;
      if (isThere) this.tellEnded();
    }
    if (!isThere && held.length) this.refused?.(true);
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
    // A size that a dead connection was asked for would not be asked for again.
    this.waitsToFit = Boolean(this.isUnsure?.());
    if (this.away || this.waitsToFit) return;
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
      pane.came = true;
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
        this.terminal?.write(this.written(bytes), () => {
          this.follow();
          this.moved();
        });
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

  /// The PM of this project is known, or it is another one now.
  rename() {
    this.project(this.tab);
  }

  /// The terminals that run now, the PM's first. One that ended is of no use to
  /// anybody, except for what the person wrote for it and did not send.
  project(tab) {
    if (!tab) return;
    this.tab = tab;
    const pm = this.pmOf?.() ?? { now: null, earlier: [] };
    const all = tab.workspace.windows.filter(({ preset }) => TERMINALS.includes(preset));
    const live = all.filter(({ status }) => !ENDED.includes(status));
    // The one before goes once the PM's new terminal is in the list.
    const isReplaced = live.some(({ id }) => id === pm.now);
    const running = live.filter(({ id }) => !(isReplaced && pm.earlier.includes(id)));
    const isRunning = id => running.some(pane => pane.id === id);
    const isFirst = pane => pane.id === pm.now;
    const left = [...new Set([...this.kept.lines.keys(), ...this.held.map(({ id }) => id)])]
      .filter(id => !isRunning(id) && this.hasWords(id))
      .map(id => all.find(pane => pane.id === id) ?? { preset: "agent", title: this.kept.names.get(id) ?? say`A terminal`, ...this.panes.find(pane => pane.id === id), id, status: "stopped" });
    const was = this.pane() && { id: this.shown, name: this.nameOf(this.pane()), wasPm: this.shown === this.wasPm };
    this.panes = [...running.filter(isFirst), ...running.filter(pane => !isFirst(pane)), ...left];
    const known = new Set(this.panes.map(pane => pane.id));
    for (const id of this.content.keys()) {
      if (known.has(id)) continue;
      this.content.delete(id);
      this.kept.lines.delete(id);
    }
    this.choose.replaceChildren(...this.panes.map(pane =>
      new Option(isRunning(pane.id) ? this.nameOf(pane) : say`${this.nameOf(pane)} (ended)`, pane.id, false, pane.id === this.shown)));
    // With nothing shown a browser would choose the first by itself.
    this.choose.value = this.shown ?? "";
    this.choose.hidden = this.panes.length < 2 && !this.waitsForPm;
    // The project may tell that the PM is gone before the list of windows does.
    this.wasPm = pm.now ?? this.wasPm;
    // Whoever did not choose one here sees the PM's, once it is known.
    if (isRunning(this.wanted)) return this.pick(this.wanted);
    if (isRunning(pm.now)) this.waitsForPm = false;
    else if (this.waitsForPm) return;
    const isTheirs = this.picked || this.shown === pm.now || !isRunning(pm.now) || this.hasWords(this.shown);
    if (known.has(this.shown) && isTheirs) return;
    // Nobody chose the one that takes the place of a closed one.
    if (this.shown || !known.has(this.kept.terminal)) this.leave();
    if (this.shown) this.cameAt = performance.now();
    // Nothing that is meant for the PM may go to an agent: until the PM is there
    // again, only the person chooses another one.
    const isLost = Boolean(was) && !known.has(was.id) && (was.wasPm || was.name === "PM") && !isRunning(pm.now);
    if (isLost) {
      this.waitsForPm = true;
      this.picked = false;
      this.show(null);
      this.choose.hidden = !this.panes.length;
      return this.note(say`The PM's terminal has ended. It is shown here again once the PM runs.`);
    }
    const latest = [...running].sort((a, b) => b.z_index - a.z_index)[0];
    const chosen = known.has(this.kept.terminal) && this.kept.picked === this.kept.terminal;
    const before = known.has(this.kept.terminal) ? this.kept.terminal : null;
    this.picked = chosen;
    this.show(chosen ? before : isRunning(pm.now) ? pm.now : before ?? latest?.id ?? null);
    // Keys that were meant for the one before do not reach this one.
    this.isStrange = Boolean(was) && !known.has(was.id);
    if (!this.shown) this.note(say`No terminal is open in this project. Open one in gwt on ${THERE}, and it appears here.`);
    if (was && !known.has(was.id) && was.name !== "PM" && !was.wasPm) this.say([say`${was.name} has ended.`, this.shown && this.shown === pm.now && say`This is the PM's terminal.`].filter(Boolean).join(" "));
  }

  /// Whether something the person wrote for it did not go.
  hasWords(id) {
    return Boolean(this.kept.lines.get(id)) || this.held.some(one => one.id === id && one.line);
  }

  /// The window that is shown, as the computer told of it last.
  pane() {
    return this.panes.find(({ id }) => id === this.shown);
  }

  /// Whether the computer still sends the screen of this one.
  isAwaited(id) {
    return this.panes.some(pane => pane.id === id && !ENDED.includes(pane.status));
  }

  nameOf(pane) {
    const title = titleOf(pane) ?? "";
    if (pane.id === this.pmOf?.().now || title === PM_BRANCH) return "PM";
    const number = pane.linked_issue_number;
    return shortly(number ? `#${number} ${title.replace(new RegExp(`^#${number}\\b[:\\s]*`), "")}` : title);
  }

  /// The person's own choice. It stays, also while it has nothing to show.
  /// Answers whether that terminal is there.
  pick(id) {
    if (this.tab && !this.panes.some(pane => pane.id === id)) {
      this.wanted = id;
      this.say(say`That terminal does not run now. It opens here if it starts again.`);
      return false;
    }
    this.waitsForPm = false;
    this.show(id);
    this.keep();
    return true;
  }

  justCame() {
    return performance.now() - this.cameAt < CAME_MS;
  }

  /// The person writes here or chose it: nothing takes its place by itself.
  keep() {
    this.picked = true;
    this.isStrange = false;
    this.wanted = null;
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
      // On a slow network its screen may still be on the way.
      if (!this.paneOf(this.shown).came && (this.waited += 1) < 10) {
        this.note(say`Loading this terminal…`);
        return this.look();
      }
      const isPm = this.shown === this.pmOf?.().now;
      const other = !this.picked && !isPm && [...this.panes].sort((a, b) => b.z_index - a.z_index).find(({ id }) => !this.isEmpty(id));
      if (other) {
        this.cameAt = performance.now();
        return this.show(other.id);
      }
      const pane = this.pane();
      this.note(pane
        ? say`${this.nameOf(pane)} has nothing to show. It may not be running. You can start it in gwt on ${THERE}.`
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
    this.waited = 0;
    this.shown = id;
    if (id) this.kept.terminal = id;
    this.choose.value = id ?? "";
    this.onShow?.();
    const words = this.kept.lines.get(id) ?? "";
    if (words !== this.line.value || !id) {
      endConversion(this.line);
      this.line.value = words;
    }
    this.line.readOnly = !id;
    this.problem.hidden = true;
    this.draw();
  }

  /// A new screen takes the place of the terminal, and with it a conversion, a
  /// selection or the place the person reads. It waits until they are done.
  drawSoon() {
    this.late = this.isInUse();
    if (!this.late) this.draw();
  }

  isInUse() {
    if (!this.terminal || this.anew) return false;
    return this.converting || this.terminal.hasSelection() || this.isAbove();
  }

  /// Whether the person reads lines before the last ones.
  isAbove() {
    const active = this.terminal?.buffer.active;
    return Boolean(active) && active.viewportY < active.baseY;
  }

  /// The last lines are in view again, or are not any more.
  moved() {
    this.latest.hidden = !this.isAbove();
    this.drawLate();
  }

  /// Move what is shown by some pixels, as `touchScroll` asks. The part of a
  /// terminal that is higher than this screen comes before the lines above it.
  scroll(by, at, glides = false) {
    const { terminal, view } = this;
    const height = view.querySelector(".xterm-screen")?.clientHeight;
    if (!terminal || !height) return false;
    const outside = () => {
      const before = view.scrollTop;
      view.scrollTop = before + by;
      by -= view.scrollTop - before;
      return view.scrollTop !== before;
    };
    const isOwn = STILL.includes(this.pane()?.status) || hasNormalScrollback(terminal);
    // Below the last lines there is only the rest of a terminal that is higher.
    if ((by < 0 || !isOwn || !this.isAbove()) && outside()) return true;
    const cell = height / terminal.rows;
    this.part = Math.sign(by) === Math.sign(this.part) ? this.part + by : by;
    if (!isOwn) return this.scrollProgram(cell, at, glides);
    const lines = Math.trunc(this.part / cell);
    this.part -= lines * cell;
    if (!lines) return true;
    const { viewportY } = terminal.buffer.active;
    terminal.scrollLines(lines);
    this.moved();
    return terminal.buffer.active.viewportY !== viewportY;
  }

  /// A program that keeps its lines to itself is told, as by the wheel at the
  /// computer: an agent that knows no mouse turns its pages, and none of them
  /// takes the arrows for its own lines or for another choice.
  scrollProgram(cell, at, glides) {
    const { terminal } = this;
    const page = applicationScrollInputForWheel({ deltaY: this.part }, { terminal, enabled: this.pane()?.preset !== "shell" });
    // A page is much, so none turns once the finger is gone.
    if (page && glides) return false;
    const step = page ? PAGE_PX : cell * (isTerminalMouseTrackingActive(terminal) ? WHEEL_LINES : 1);
    const turns = Math.trunc(this.part / step);
    this.part -= turns * step;
    if (turns && this.takesKeys()) {
      if (page) this.connection.input(this.shown, page.repeat(Math.abs(turns)));
      else this.turn(turns, at);
    }
    return true;
  }

  /// Turn the wheel of a mouse over a program that draws its own lines. The
  /// terminal knows what this program wants to hear of it.
  turn(times, { x, y }) {
    const { terminal } = this;
    const heard = [];
    const listener = this.atDesk ? null : terminal.onData(data => heard.push(data));
    if (listener) terminal.options.disableStdin = false;
    for (let left = Math.abs(times); left; left--) {
      terminal.element.dispatchEvent(new WheelEvent("wheel", {
        deltaY: Math.sign(times), deltaMode: WheelEvent.DOM_DELTA_LINE, clientX: x, clientY: y, bubbles: true, cancelable: true,
      }));
    }
    if (!listener) return;
    terminal.options.disableStdin = true;
    listener.dispose();
    if (heard.length) this.connection.input(this.shown, heard.join(""));
  }

  /// What a program wrote, as this screen shows it.
  written(bytes) {
    return this.atDesk ? bytes : plain(this.words.decode(bytes, { stream: true }));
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
    this.halt?.();
    this.view.replaceChildren();
    this.latest.hidden = true;
    this.followed = this.part = 0;
    this.words = new TextDecoder();
    if (!this.shown) return;
    const [grid, ...parts] = this.paneOf(this.shown).parts;
    const style = getComputedStyle(document.documentElement);
    this.terminal = new Terminal({
      ...grid,
      disableStdin: !this.atDesk,
      cursorBlink: this.atDesk,
      macOptionClickForcesSelection: true,
      allowProposedApi: true,
      scrollback: 5000,
      fontSize: this.fontSize(grid),
      fontFamily: style.getPropertyValue("--font-mono").trim() || "monospace",
      theme: {
        background: style.getPropertyValue("--color-canvas-dark").trim(),
        foreground: style.getPropertyValue("--color-terminal-text").trim(),
      },
    });
    this.terminal.open(this.view);
    if (this.atDesk) this.listen(this.terminal);
    this.terminal.onSelectionChange(() => setTimeout(() => this.drawLate()));
    this.terminal.onScroll(() => setTimeout(() => this.moved()));
    if (typing) this.focus();
    for (const part of parts) this.apply(part);
    if (this.isEmpty(this.shown)) this.look();
    this.fitSoon();
  }

  /// Write output, or change the size once all output before it is drawn.
  apply(part) {
    const terminal = this.terminal;
    if (!terminal) return;
    if (part instanceof Uint8Array) return terminal.write(this.written(part));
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
    this.refused = null;
    this.known(false);
    this.halt();
    clearTimeout(this.settling);
    clearTimeout(this.looking);
    this.looking = null;
    globalThis.removeEventListener("resize", this.fit);
    this.terminal?.dispose();
    this.terminal = null;
  }
}
