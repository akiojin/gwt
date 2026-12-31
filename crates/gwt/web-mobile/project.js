// What the phone shows of its project besides the terminals (Issue #6476): the
// talk with the PM, the questions that wait for the person, and the tasks. The
// PC sends one `mobile_project` view and carries out every ask. This only draws
// it and never decides what may be asked.

import { createComposerFiles, withoutFiles } from "./composer-files.js";
import { endConversion } from "./conversion.js";
import { THERE } from "./device.js";
import { pmFace } from "./pm-look.js";

const TABS = [
  ["pm", "PM"],
  ["questions", "Needs you"],
  ["tasks", "Tasks"],
  ["terminal", "Terminal"],
  ["more", "More"],
];
const TASKS = {
  waiting: ["Needs you", "–"],
  error: ["Problem", "×"],
  running: ["Working", "●"],
  paused: ["Stuck", "‖"],
  stopped: ["Stopped", "‖"],
  idle: ["Ready", "○"],
};
/// What is at work, or waits for the person. The rest is folded away.
const isNow = ({ state, window }) => state === "waiting" || state === "running" || (state === "paused" && Boolean(window));
/// The branch that is the PM's alone. A window is named after its branch.
const PM_BRANCH = "pm/resident";
/// The words for a send whose answer never came. It is never sent again by itself.
const UNSURE = `The connection ended before ${THERE} confirmed this. Check before you send it again.`;

/// A time as the phone writes it: the hour today, the day before that.
export function timeLabel(iso, now = new Date()) {
  const at = new Date(iso ?? NaN);
  if (Number.isNaN(at.getTime())) return "";
  return at.toDateString() === now.toDateString()
    ? at.toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" })
    : at.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

export function pmNote(pm, now) {
  if (pm.state === "stopped") return `The PM is not running. Start it on ${THERE}.`;
  if (pm.state !== "limit") return "";
  const until = timeLabel(pm.until, now);
  return `The PM has reached its usage limit${until ? ` until ${until}` : ""}.`;
}

const MAX_FRAME_BYTES = 16 * 1024;
const ANSWER_MS = 30_000;
/// The marks a PM writes for a name or a weight, as the PC's screens show them.
const MARKS = /`([^`\n]+)`|\*\*([^*\n]+)\*\*/g;
const refusal = message => Object.assign(new Error(message), { refused: true });

/// The PM's picture, which the computer sends as a PNG in Base64. The page may
/// show no picture that is not its own, so it is drawn from its bytes. Whatever
/// cannot be drawn leaves the letter that stands there.
async function drawPicture(element, png, face) {
  try {
    const bytes = Uint8Array.from(atob(png), letter => letter.charCodeAt(0));
    const picture = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const canvas = element("canvas", { width: picture.width, height: picture.height });
    canvas.getContext("2d").drawImage(picture, 0, 0);
    face.replaceChildren(canvas);
  } catch {}
}

/// The asks on their way to the PC. Each settles once: by the PC's own word, or
/// unsure when that word never came.
export class Asks {
  constructor(send, waitMs = ANSWER_MS) {
    Object.assign(this, { send, waitMs, last: 0, waiting: new Map() });
  }

  ask(ask) {
    const frame = { type: "project_ask", id: ++this.last, ask };
    if (new TextEncoder().encode(JSON.stringify(frame)).length > MAX_FRAME_BYTES) {
      return Promise.reject(refusal("This is too long to send from here."));
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.settle(frame.id, new Error("no answer")), this.waitMs);
      this.waiting.set(frame.id, { resolve, reject, timer });
      this.send(frame);
    });
  }

  receive({ id, error }) {
    this.settle(id, error == null ? null : refusal(error));
  }

  settle(id, error) {
    const waiting = this.waiting.get(id);
    if (!waiting) return;
    this.waiting.delete(id);
    clearTimeout(waiting.timer);
    if (error) waiting.reject(error);
    else waiting.resolve();
    if (!this.waiting.size) this.onIdle?.();
  }

  end() {
    for (const id of [...this.waiting.keys()]) this.settle(id, new Error("ended"));
  }
}

/// What is typed and not yet sent, and whether the terminal in use has this
/// screen's size, and which one. It outlives a lost connection.
export const keptWords = () => ({ tab: "pm", message: "", files: [], answers: new Map(), notes: new Map(), terminal: null, picked: null, fits: false, size: null, lines: new Map() });

/// What was typed for this project of this computer, or nothing yet. Each of
/// the person's computers and projects has its own in `kept`.
export function wordsFor(kept, place) {
  if (!kept.has(place)) kept.set(place, keptWords());
  return kept.get(place);
}

/// The questions on the screen moved. A press meant for what stood there before
/// must not answer another one, which came to its place under the finger.
const MOVED_MS = 700;
let movedAt = -Infinity;
export const moved = () => (movedAt = performance.now());
export const justMoved = () => performance.now() - movedAt < MOVED_MS;

export class ProjectScreen {
  /// `ask` sends one ask and settles once the PC answered: with nothing, or
  /// with an error whose `refused` says that the PC did not do it. `leave` goes
  /// back to the person's computers. `openTasks` hears whether the Tasks were
  /// open already: then the person goes back to their list. `upload` takes a
  /// file to the computer, for a message to the PM.
  constructor(element, { ask, upload, openTerminal, openTasks, openScreen, leaveTasks, leave, atDesk = false, kept = keptWords(), now = () => new Date() }) {
    Object.assign(this, { element, ask, upload, openTerminal, openTasks, openScreen, leaveTasks, leave, atDesk, kept, now });
    this.view = null;
    this.windows = [];
    this.busy = new Set();
    this.composing = false;
    this.missed = false;
    this.seen = [];
    this.pmTakesFiles = false;
    // The page may show no picture that is not its own, so none has a preview.
    kept.composer ??= createComposerFiles({
      upload: (file, signal) => kept.upload(file, signal),
      read: () => kept.files,
      write: (_, change) => {
        kept.files = change(kept.files);
        kept.drawFiles();
      },
      urls: { createObjectURL: () => null, revokeObjectURL() {} },
    });
    kept.upload = (file, signal) => this.upload(file, signal);
    kept.drawFiles = () => this.drawFiles();
    this.build();
    // Until the PC sends the rest, and with a PC that never does.
    this.open("terminal");
  }

  /// As in gwt on the computer: with a keyboard at hand Enter sends and Shift
  /// with Enter starts a new line. On a phone Enter starts the new line. A key
  /// that belongs to a conversion, as of Japanese, is not the page's.
  sendsOnEnter(field, form) {
    field.onkeydown = event => {
      if (event.key !== "Enter" || event.shiftKey || event.isComposing || event.keyCode === 229) return;
      if (!this.atDesk && !event.metaKey && !event.ctrlKey) return;
      event.preventDefault();
      form.requestSubmit();
    };
  }

  build() {
    const { element } = this;
    this.log = element("div", { className: "talk", tabIndex: -1 });
    this.whom = element("p", { className: "pm-who", hidden: true });
    this.pm = element("p", { className: "note", role: "status", hidden: true });
    this.asks = element("section", { className: "pm-asks", ariaLabel: "The PM waits for you", hidden: true });
    this.older = element("p", { className: "note", hidden: true });
    this.problem = element("p", { className: "note bad", role: "alert", hidden: true });
    this.message = element("textarea", { rows: 1, ariaLabel: "Message to the PM", placeholder: "Message the PM", value: this.kept.message });
    this.message.oninput = () => (this.kept.message = this.message.value);
    this.send = element("button", { type: "submit", className: "primary" }, "Send");
    // It stays in the page: a phone can lose one that is nowhere.
    this.picker = element("input", { type: "file", multiple: true, hidden: true });
    this.picker.onchange = () => {
      const chosen = [...this.picker.files];
      this.picker.value = "";
      if (chosen.length) this.note("message", this.kept.composer.choose(null, chosen));
    };
    this.attach = element("button", { type: "button", className: "attach", ariaLabel: "Attach photos or files", hidden: true }, "+");
    this.attach.onclick = () => this.picker.click();
    this.files = element("ul", { className: "files", ariaLabel: "Files to send", hidden: true });
    const form = element("form", { className: "typing" }, this.attach, this.message, this.send, this.picker);
    form.onsubmit = event => {
      event.preventDefault();
      this.tell();
    };
    this.sendsOnEnter(this.message, form);
    this.questions = element("div", { className: "list" });
    this.questions.addEventListener("click", event => {
      if (!justMoved() || !event.target.closest("button")) return;
      event.preventDefault();
      event.stopPropagation();
    }, true);
    this.questions.addEventListener("compositionstart", () => (this.composing = true));
    this.questions.addEventListener("compositionend", () => {
      this.composing = false;
      // Not at once: a tap on a button can end the conversion, and that button
      // must still be there for it.
      setTimeout(() => this.missed && this.drawQuestions());
    });
    this.tasks = element("ul", { className: "tasks" });
    // The computer's own Tasks screen, once it is there.
    this.screens = element("div", { className: "screens" });
    this.others = new Set();
    this.more = element("ul", { className: "tasks" });
    // The terminals draw themselves in here.
    this.terminal = element("section", { className: "pane", ariaLabel: "Terminal" });
    this.panes = {
      pm: element("section", { className: "pane", ariaLabel: "PM" }, this.whom, this.log, element("footer", { className: "session-foot" }, this.asks, this.pm, this.older, this.problem, this.files, form)),
      questions: element("section", { className: "pane", ariaLabel: "Needs you" }, this.questions),
      tasks: element("section", { className: "pane", ariaLabel: "Tasks" }, this.tasks, this.screens),
      terminal: this.terminal,
      more: element("section", { className: "pane", ariaLabel: "More" }, this.more),
    };
    this.tabs = TABS.map(([key, label]) => {
      const count = element("span", { className: "count", hidden: true });
      const tab = element("button", { type: "button", hidden: key === "more" }, label, count);
      tab.onclick = () => this.show(key);
      return { key, tab, count };
    });
    // Whose work this is stays in sight on every screen.
    this.back = element("button", { type: "button", className: "back quiet", ariaLabel: "Your computers" }, "‹");
    this.back.onclick = () => this.leave?.();
    this.title = element("h1", { className: "session-title" }, "gwt");
    this.head = element("header", { className: "session-head" }, this.back, this.title);
    this.nav = element("nav", { className: "tabs", ariaLabel: "Screens", hidden: true }, ...this.tabs.map(({ tab }) => tab));
    this.node = element("div", { className: "project" }, this.head, ...Object.values(this.panes), this.nav);
    this.note("message", this.kept.notes.get("message"));
    this.drawFiles();
  }

  named(computer, project) {
    this.title.replaceChildren(computer, ...(project ? [this.element("small", {}, project)] : []));
  }

  /// The person's own choice, which outlives the connection.
  show(key) {
    this.kept.tab = key;
    if (key === "terminal") this.kept.fits = true;
    this.open(key);
  }

  mark(key) {
    this.node.dataset.screen = key;
    for (const { key: name, tab } of this.tabs) {
      if (name === key) tab.setAttribute("aria-current", "page");
      else tab.removeAttribute("aria-current");
    }
  }

  open(key, shown = key) {
    const again = this.node.dataset.screen === key;
    this.mark(key);
    for (const [name, pane] of Object.entries(this.panes)) {
      if (name !== shown) endConversion(pane);
      pane.hidden = name !== shown;
    }
    // Nobody writes in a question that is out of sight, so new ones wait no more.
    // Beside other computers the questions are not in here.
    if (shown !== "questions" && this.panes.questions.contains(this.questions)) this.composing = false;
    if (this.view && this.missed) this.drawQuestions();
    if (key === "pm") this.toEnd();
    if (key === "terminal") this.openTerminal?.(null);
    if (key === "tasks") this.openTasks?.(again);
    if (shown !== "tasks") this.leaveTasks?.();
  }

  /// The computer's own screen takes the place of the short list.
  showScreens() {
    this.panes.tasks.classList.add("own");
  }

  /// The computer's own screens beside Tasks, each with its id and its name, and
  /// whether its PM takes files from a phone.
  offer(screens, pmTakesFiles = false) {
    this.others = new Set(screens.map(({ id }) => id));
    this.more.replaceChildren(...screens.map(({ id, name }) => {
      const row = this.element("button", { type: "button", className: "screen" }, name);
      row.onclick = () => this.openOther(id);
      return this.element("li", {}, row);
    }));
    this.tabs.at(-1).tab.hidden = !screens.length;
    this.pmTakesFiles = pmTakesFiles;
    this.attach.hidden = !pmTakesFiles;
    // An earlier gwt has less, and what is missing is not left unsaid.
    this.older.hidden = pmTakesFiles && Boolean(screens.length);
    this.older.textContent = `${screens.length ? "Photos and files for the PM" : "Photos, files and gwt's other screens"} need a newer gwt on ${THERE}.`;
    this.drawSend();
  }

  /// The files of the message that is being written, each until it is sent.
  drawFiles() {
    const { element, kept } = this;
    const busy = this.busy.has("message");
    this.files.replaceChildren(...kept.files.map(({ id, name, state, error }) => {
      const drop = element("button", { type: "button", className: "quiet", ariaLabel: `Remove ${name}`, disabled: busy }, "×");
      drop.onclick = () => {
        kept.composer.drop(null, id);
        kept.composer.sweep(kept.files);
      };
      const again = element("button", { type: "button", className: "quiet" }, "Try again");
      again.onclick = () => kept.composer.retry(null, id);
      const now = { adding: "Adding…", failed: error }[state];
      return element("li", {}, element("span", {}, element("b", {}, name), ...(now ? [element("small", { role: "status" }, now)] : [])), ...(state === "failed" ? [again] : []), drop);
    }));
    this.files.hidden = !kept.files.length;
    this.attach.disabled = busy;
    this.drawSend();
  }

  /// What is still on its way to the computer cannot go with the message yet.
  drawSend() {
    const { files } = this.kept;
    const isMissing = files.length > 0 && !this.pmTakesFiles;
    this.send.disabled = this.busy.has("message") || this.view?.pm.state === "stopped" || isMissing || files.some(({ state }) => state !== "ready");
  }

  /// One of them, in the place where the Tasks are.
  openOther(id) {
    this.showScreens();
    this.open("more", "tasks");
    this.openScreen?.(id);
  }

  /// A page of the computer went to another of its screens by itself.
  marks(id) {
    if (!this.panes.tasks.hidden) this.mark(this.others.has(id) ? "more" : "tasks");
  }

  receive(view) {
    const last = list => list?.at(-1)?.id;
    const atEnd = this.log.scrollHeight - this.log.scrollTop - this.log.clientHeight < 80;
    const said = last(this.view?.messages) !== last(view.messages);
    const first = !this.view;
    this.view = view;
    this.drawTalk();
    if (atEnd && said) this.toEnd();
    this.drawQuestions();
    this.drawTasks();
    const { count } = this.tabs[1];
    const { waiting } = this;
    count.hidden = !waiting;
    count.textContent = waiting > 99 ? "99+" : String(waiting);
    if (!first) return;
    this.nav.hidden = false;
    this.open(this.kept.tab);
  }

  /// The windows of the project, also those that belong to no task.
  sees(windows) {
    this.windows = windows;
    if (!this.view) return;
    this.drawTalk();
    this.drawTasks();
  }

  /// The window of the PM and those of earlier ones. An earlier gwt sends the
  /// latter among the tasks, and does not say which one is the PM's.
  pmWindows() {
    const { view } = this;
    const all = this.windows.filter(({ title }) => title === PM_BRANCH).map(({ id }) => id);
    if (!view) return { now: null, earlier: [] };
    const now = view.pm_window !== undefined ? view.pm_window : all.find(id => !view.tasks.some(({ window }) => window === id)) ?? null;
    return { now, earlier: all.filter(id => id !== now) };
  }

  /// The tasks without the windows of earlier PMs.
  tasksOf({ tasks }) {
    const { earlier } = this.pmWindows();
    return tasks.filter(({ issue, title, window }) => issue || !(title === PM_BRANCH || earlier.includes(window)));
  }

  /// The terminal in which the PM waits for an answer, if it does. An earlier
  /// gwt does not say so.
  pmAsks({ pm, pm_asks: asks }) {
    if (asks !== undefined) return asks;
    const { now } = this.pmWindows();
    const waits = pm.state === "ready" && this.windows.some(({ id, status }) => id === now && status === "waiting");
    return waits ? { window: now } : null;
  }

  /// How many questions wait for the person now.
  get waiting() {
    return this.view?.questions.filter(question => !question.later).length ?? 0;
  }

  /// Beside other computers only what waits now is shown.
  briefly(is) {
    this.brief = is;
    this.unfolded = false;
    this.seen = [];
    if (this.view) this.drawQuestions();
  }

  /// What the computer said before is not true any more, and it says nothing
  /// new: as at first, until it does.
  forget() {
    this.view = null;
    this.nav.hidden = true;
    this.open("terminal");
  }

  toEnd() {
    this.log.scrollTop = this.log.scrollHeight;
  }

  /// The name and icon a person gave the PM on the computer, with its role
  /// beside it. Without them the tab says who this is.
  drawWhom(look) {
    const { element } = this;
    const key = JSON.stringify(look ?? null);
    if (this.whomShown === key) return;
    this.whomShown = key;
    const { glyph, color, imageUrl: picture } = pmFace(look);
    this.whom.hidden = !(look?.name || look?.drawing || picture || color);
    this.message.placeholder = `Message ${look?.name || "the PM"}`;
    const face = element("span", { className: "pm-face", ariaHidden: "true" }, glyph);
    if (color) face.dataset.pmColor = color;
    this.whom.replaceChildren(face, element("b", {}, look?.name || "PM"), ...(look?.name ? [element("small", {}, "PM")] : []));
    if (picture) drawPicture(element, picture, face);
  }

  drawTalk() {
    const { element, view } = this;
    const now = this.now();
    this.drawWhom(view.pm_look);
    const pmName = view.pm_look?.name ? `${view.pm_look.name}, PM` : "PM";
    const messages = view.messages.map(({ pm, text, about, at, waits }) => {
      const sent = pm ? null : withoutFiles(text);
      const words = sent ? sent.text : text;
      const time = [timeLabel(at, now), waits && "The PM reads this when it is back"].filter(Boolean).join(" · ");
      return element(
        "div",
        { className: pm ? "said" : "said mine" },
        ...(about ? [element("p", { className: "about" }, about)] : []),
        element("p", { className: "words" }, element("span", { className: "who" }, pm ? `${pmName}: ` : "You: "), ...(pm ? this.written(words) : [words]),
          ...(sent ? sent.files.map(name => element("small", { className: "file" }, name)) : [])),
        ...(time ? [element("time", { dateTime: at }, time)] : []),
      );
    });
    const asks = this.pmAsks(view);
    const none = asks ? [] : [this.empty("No messages yet", "Tell the PM what you want to get done.")];
    this.log.replaceChildren(...(messages.length ? messages : none));
    this.drawAsks(asks);
    const note = pmNote(view.pm, now);
    this.pm.textContent = note;
    this.pm.hidden = !note;
    this.drawSend();
  }

  /// The PM reads nothing that is sent here before it has this answer.
  drawAsks(asks) {
    const { element } = this;
    this.asks.hidden = !asks;
    if (!asks) return this.asks.replaceChildren();
    const open = element("button", { type: "button", className: "primary" }, "Open its terminal");
    open.onclick = () => {
      this.show("terminal");
      this.openTerminal?.(asks.window);
    };
    this.asks.replaceChildren(
      element("h2", {}, "The PM waits for your answer in its terminal"),
      element("p", {}, asks.detail ? `It says: ${asks.detail}` : "Answer it there first. Then the PM reads what you send here."),
      open,
    );
  }

  /// What the PM or an agent wrote, with its `names` and **weights** drawn. All
  /// of it stays text: nothing in it can become a part of the page.
  written(text) {
    const parts = [];
    let end = 0;
    for (const { 0: whole, 1: name, 2: weight, index } of text.matchAll(MARKS)) {
      parts.push(text.slice(end, index), name === undefined ? this.element("b", {}, weight) : this.element("code", {}, name));
      end = index + whole.length;
    }
    return [...parts, text.slice(end)].filter(part => part !== "");
  }

  empty(title, text) {
    return this.element("div", { className: "empty" }, this.element("h2", {}, title), this.element("p", {}, text));
  }

  note(name, words) {
    if (words) this.kept.notes.set(name, words);
    else this.kept.notes.delete(name);
    if (name !== "message") return;
    this.problem.textContent = words ?? "";
    this.problem.hidden = !words;
  }

  /// Send one ask for `name` and keep what went wrong beside it.
  async run(name, ask, done, failed) {
    if (this.busy.has(name)) return;
    this.busy.add(name);
    // The person's own press shows at once.
    for (const part of [this.message, this.questions]) endConversion(part);
    this.composing = false;
    this.note(name);
    this.redraw();
    try {
      await this.ask(ask);
      done?.();
    } catch (error) {
      this.note(name, error?.refused ? error.message : UNSURE);
      failed?.();
    }
    this.busy.delete(name);
    this.redraw();
  }

  redraw() {
    this.message.readOnly = this.busy.has("message");
    this.send.textContent = this.busy.has("message") ? "Sending…" : "Send";
    this.drawFiles();
    if (!this.view) return;
    this.drawTalk();
    this.drawQuestions();
  }

  tell() {
    const text = this.message.value;
    const { files, composer } = this.kept;
    if ((!text.trim() && !files.length) || this.send.disabled) return;
    const ids = files.map(({ id }) => id);
    // An earlier gwt knows no message with files.
    const ask = { ask: "tell", text, ...(files.length && { files: files.map(({ uploaded }) => uploaded) }) };
    this.run("message", ask, () => {
      this.kept.message = this.message.value = "";
      this.kept.files = this.kept.files.filter(({ id }) => !ids.includes(id));
      composer.sweep(this.kept.files);
    }, () => {
      // The computer may have used them up for the message that did not go.
      composer.again(null, ids);
    });
  }

  drawQuestions() {
    const { element, view } = this;
    // A field that is replaced loses the words being converted in it.
    this.missed = this.composing;
    if (this.missed) return;
    const open = new Set(view.questions.map(({ id }) => id));
    // A list that could not be read whole says nothing about what is missing.
    for (const words of view.problem ? [] : [this.kept.answers, this.kept.notes]) {
      for (const id of words.keys()) if (id !== "message" && !open.has(id)) words.delete(id);
    }
    const all = this.inTurn(view.questions.filter(({ later }) => !this.brief || !later));
    const shown = this.brief && !this.unfolded ? all.slice(0, 1) : all;
    const order = JSON.stringify(shown.map(({ id }) => id));
    if (this.order !== undefined && this.order !== order) moved();
    this.order = order;
    // Keep the caret where the person is writing. Another computer's questions
    // can have the same names, and stand on the same screen.
    const written = document.activeElement;
    const focus = this.questions.contains(written) && written.dataset?.question && { id: written.dataset.question, start: written.selectionStart, end: written.selectionEnd };
    // A refusal or a longer text moves what stands below it.
    const heights = () => [...this.questions.children].map(({ offsetHeight }) => offsetHeight).join();
    const before = heights();
    const cards = shown.map(question => this.card(question));
    if (view.problem) cards.unshift(element("p", { className: "note bad" }, "Some questions could not be read, so this list may be incomplete."));
    else if (!cards.length) cards.push(this.empty("Nothing needs you", "When the PM or an agent needs your decision, it appears here."));
    if (shown.length < all.length) cards.push(this.rest(all.length - shown.length));
    const first = !this.questions.childElementCount;
    this.questions.replaceChildren(...cards);
    if (!first && heights() !== before) moved();
    if (!focus) return;
    const field = [...this.questions.querySelectorAll("textarea")].find(field => field.dataset.question === focus.id);
    field?.focus({ preventScroll: true });
    field?.setSelectionRange(focus.start, focus.end);
  }

  /// Beside other computers a question keeps its place: one that comes later
  /// stands after those the person already saw, whatever the PC puts first.
  inTurn(questions) {
    if (!this.brief) return questions;
    const place = ({ id }) => (this.seen.indexOf(id) + 1) || Infinity;
    const sorted = [...questions].sort((a, b) => (place(a) === place(b) ? 0 : place(a) - place(b)));
    this.seen = sorted.map(({ id }) => id);
    return sorted;
  }

  /// The questions after the first one, until the person asks for them.
  rest(count) {
    const button = this.element("button", { type: "button", className: "rest" }, `Show ${count} more`);
    button.onclick = () => {
      this.unfolded = true;
      this.drawQuestions();
    };
    return button;
  }

  card({ id, question, why, issue, at, options, later, on_computer: onComputer }) {
    const { element } = this;
    const busy = this.busy.has(id);
    const note = this.kept.notes.get(id);
    const about = [issue && `Task #${issue}`, timeLabel(at, this.now()), later && "Decide later"].filter(Boolean).join(" · ");
    const body = [element("h2", {}, ...this.written(question)), element("small", {}, about)];
    if (why) body.push(element("p", {}, ...this.written(why)));
    if (note) body.push(element("p", { className: "note bad", role: "alert" }, note));
    if (onComputer) body.push(element("p", { className: "note" }, `Answer this one on ${THERE}.`));
    else {
      const button = (label, act, className = "") => {
        const node = element("button", { type: "button", className, disabled: busy }, ...[].concat(label));
        node.onclick = act;
        return node;
      };
      const choices = options.map(({ label, effect, recommended }, option) =>
        button(
          [
            element("b", {}, ...this.written(label)),
            ...(recommended ? [element("span", { className: "pill" }, "Recommended")] : []),
            ...(effect ? [element("small", {}, ...this.written(effect))] : []),
          ],
          () => this.run(id, { ask: "choose", question: id, option }),
          "choice",
        ),
      );
      if (choices.length) body.push(element("div", { className: "choices" }, ...choices));
      if (!options.length || this.kept.answers.has(id)) body.push(this.ownAnswer(id, busy));
      const others = [];
      if (options.length && !this.kept.answers.has(id)) {
        others.push(button("Answer in your own words", () => this.write(id), "quiet"));
      }
      if (!later) others.push(button("Decide later", () => this.run(id, { ask: "later", question: id }), "quiet"));
      if (others.length) body.push(element("div", { className: "others" }, ...others));
    }
    const card = element("article", { className: "card" }, ...body);
    card.setAttribute("aria-busy", String(busy));
    return card;
  }

  write(id) {
    endConversion(this.questions);
    this.composing = false;
    this.kept.answers.set(id, "");
    this.drawQuestions();
    [...this.questions.querySelectorAll("textarea")].find(field => field.dataset.question === id)?.focus();
  }

  ownAnswer(id, busy) {
    const { element } = this;
    const field = element("textarea", { rows: 2, ariaLabel: "Your answer", value: this.kept.answers.get(id) ?? "", readOnly: busy });
    field.dataset.question = id;
    field.oninput = () => this.kept.answers.set(id, field.value);
    const form = element("form", { className: "typing" }, field, element("button", { type: "submit", className: "primary", disabled: busy }, "Send"));
    form.onsubmit = event => {
      event.preventDefault();
      const text = field.value;
      if (text.trim()) this.run(id, { ask: "answer", question: id, text });
    };
    this.sendsOnEnter(field, form);
    return form;
  }

  drawTasks() {
    const { element, view } = this;
    const row = ({ issue, title, state, window }) => {
      const [label, shape] = TASKS[state] ?? [state, "○"];
      const node = element(
        window ? "button" : "div",
        { className: "task" },
        element("i", { className: `state ${state}`, ariaHidden: "true" }, shape),
        element("b", {}, title),
        element("small", {}, [label, issue && `#${issue}`].filter(Boolean).join(" · ")),
      );
      if (window) {
        node.type = "button";
        node.onclick = () => {
          this.show("terminal");
          this.openTerminal?.(window);
        };
      }
      return element("li", {}, node);
    };
    const all = this.tasksOf(view);
    const rows = all.filter(isNow).map(row);
    const rest = all.filter(task => !isNow(task));
    if (!rows.length) rows.push(element("li", {}, element("p", { className: "none" }, "Nothing is running now.")));
    if (rest.length) {
      const old = element("details", { open: Boolean(this.unfoldedTasks) }, element("summary", {}, `Not running: ${rest.length}`), element("ul", { className: "tasks" }, ...rest.map(row)));
      old.ontoggle = () => (this.unfoldedTasks = old.open);
      rows.push(element("li", {}, old));
    }
    this.tasks.replaceChildren(...rows);
  }
}
