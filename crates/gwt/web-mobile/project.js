// What the phone shows of its project besides the terminals (Issue #6476): the
// talk with the PM, the questions that wait for the person, and the tasks. The
// PC sends one `mobile_project` view and carries out every ask. This only draws
// it and never decides what may be asked.

import { createComposerFiles, withoutFiles } from "./composer-files.js";
import { endConversion } from "./conversion.js";
import { HERE, THERE } from "./device.js";
import { TASK_NUMBER, domElementFactory, renderInlines, renderMarkdownTree } from "./markdown-tree.js";
import { Outbox, isHeldBack, reasonOf } from "./outbox.js";
import { Pictures, pictureId } from "./pictures.js";
import { treeOf, wordsOf } from "./plain-words.js";
import { BOX_IS_TAKEN, putBack, readReplies, withQuote } from "./pm-reply.js";
import { UNREAD } from "./uploads.js";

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

/// Why a file cannot go with a message, and what to do instead.
const CHOOSE_IT = `This ${HERE} could not read it. Use + to choose it instead.`;
const NEEDS_NEWER = `Photos and files for the PM need a newer gwt on ${THERE}.`;
/// Stands for a pasted file that the browser named and did not hand over.
const NOT_HANDED_OVER = { name: "Pasted file", type: "" };
const because = reason => Object.assign(new Error(reason), { reason });

/// A time as the phone writes it: the hour today, the day before that.
export function timeLabel(iso, now = new Date()) {
  const at = new Date(iso ?? NaN);
  if (Number.isNaN(at.getTime())) return "";
  return at.toDateString() === now.toDateString()
    ? at.toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" })
    : at.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

/// Why the PM cannot answer now, or nothing.
export function pmNote(pm, now) {
  const until = timeLabel(pm.until, now);
  return {
    stopped: `The PM is not running. Start it on ${THERE}.${pm.reason ? ` Last time: ${pm.reason}` : ""}`,
    limit: `The PM has reached its usage limit${until ? ` until ${until}` : ""}.`,
    starting: "The PM is starting.",
    signed_out: `The PM cannot answer before ${pm.tool} is signed in to again on ${THERE}.`,
    no_account: `The PM cannot answer. No account can go on with this conversation: ${pm.detail}`,
  }[pm.state] ?? "";
}

/// What became of a message of the person: how it is drawn and how it is read
/// out. One that the PM read says so in letters.
const SIGNS = {
  sending: ["Sending", "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12M8 5v3.2l2 1.3"],
  arrived: [`Arrived at ${THERE}`, "m3.5 8.5 3 3 6-7"],
  read: ["Read"],
};
function signOf(path) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 16 16");
  svg.setAttribute("aria-hidden", "true");
  const line = document.createElementNS(svg.namespaceURI, "path");
  line.setAttribute("d", path);
  svg.append(line);
  return svg;
}

/// What can be replied to: the PM's words, and those of the person that the PM
/// read. An earlier gwt does not say which ones the overall PM passed on, so
/// with it nobody is named for words that may be another's.
const canReplyTo = ({ item, pm, about, waits, sent, passed_on: passedOn }) =>
  Boolean(!item && (pm || (!about && !waits && sent === "read" && passedOn === false)));

/// The PM's face, drawn by the same style sheet as on the computer
/// (task-site). It repeats what the words say, so nobody hears it.
export function pmFace(element, stance = "still", told) {
  const person = element("span", { className: "site-person" });
  Object.assign(person.dataset, { trade: "foreman", does: stance === "still" ? "wait" : "work", ...(told && { told: "waves" }) });
  const window = element("span", { className: "site-window pm-face" }, person);
  window.setAttribute("aria-hidden", "true");
  return window;
}
/// How long a message is new enough to be pointed at.
const NEW_MS = 5000;

/// As a person clears an input line with it: at once, in lines too, and without
/// stopping the work or ending the tool, as Ctrl+C can do.
const BACKSPACE = "\x7f";
const CLEARS = 1_000;
const MAX_FRAME_BYTES = 16 * 1024;
const ANSWER_MS = 30_000;
/// How a file in the work folder names what was uploaded.
const uploadOf = place => place.match(/^[0-9a-f]{32}(?=-)/)?.[0];
const refusal = message => Object.assign(new Error(message), { refused: true });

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

/// The files of what the person pasted, also those that could not be read.
/// mobile-remote-access FR-054: one browser lists them in `files`, another in
/// `items`, and Safari the same ones in both, so only one of the lists counts.
function pastedFiles({ files, items, types }) {
  const listed = [...(files ?? [])];
  const parts = [...(items ?? [])].filter(({ kind }) => kind === "file");
  const read = parts.map(part => part.getAsFile()).filter(Boolean);
  const pasted = read.length > listed.length ? read : listed;
  const count = Math.max(parts.length, pasted.length, types?.includes("Files") ? 1 : 0);
  return [...pasted, ...Array(count - pasted.length).fill(NOT_HANDED_OVER)];
}

/// What is typed and not yet sent, with what it answers, and whether the terminal in use has this
/// screen's size, and which one. It outlives a lost connection.
export const keptWords = () => ({ tab: "pm", message: "", files: [], replyTo: null, outbox: new Outbox(), answers: new Map(), notes: new Map(), terminal: null, picked: null, fits: false, size: null, lines: new Map(), names: new Map() });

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
  /// file to the computer, for a message to the PM. `typeInto` presses keys in one
  /// of the computer's terminals.
  constructor(element, { ask, upload, screenIs, openTerminal, openTasks, openTask, openScreen, typeInto, leaveTasks, leave, pictures = new Pictures(""), atDesk = false, kept = keptWords(), now = () => new Date(), soon = act => setTimeout(act, 500) }) {
    Object.assign(this, { element, ask, upload, screenIs, openTerminal, openTasks, openTask, openScreen, typeInto, leaveTasks, leave, pictures, atDesk, kept, now, soon });
    pictures.changed = () => this.view && this.drawTalk();
    this.view = null;
    this.windows = [];
    // The messages with what they quote, and the one a quote led to.
    this.talk = [];
    this.meant = null;
    // The messages as they were drawn last, by their ids.
    this.once = new Map();
    // The messages at which the PM has waved.
    this.pointed = new Set();
    this.busy = new Set();
    // The messages for which the PM's input line is being cleared.
    this.clears = new Set();
    this.composing = false;
    this.missed = false;
    this.seen = [];
    // The question that is asked once more, and those whose details are open.
    this.twice = null;
    this.unfoldedMore = new Set();
    // The files whose reason was shown.
    this.failed = new Set();
    // Not known before the computer says it.
    this.pmTakesFiles = null;
    // The page may show no picture that is not its own, so none has a preview
    // here: see `pictures.js`.
    kept.composer ??= createComposerFiles({
      upload: (file, signal) => kept.upload(file, signal),
      // Of the message that is being written, or of one in the outbox.
      read: name => (name ? kept.outbox.find(name)?.files ?? [] : kept.files.filter(({ held }) => !held)),
      write: (name, change) => {
        const item = name && kept.outbox.find(name);
        if (item) {
          item.files = change(item.files);
          kept.outbox.sees(item);
        } else if (!name) kept.files = change(kept.files);
        kept.drawFiles();
      },
      urls: { createObjectURL: () => null, revokeObjectURL() {} },
    });
    kept.upload = async (file, signal) => {
      if (this.pmTakesFiles === false) throw because(NEEDS_NEWER);
      const uploaded = await this.upload(file, signal).catch(error => {
        if (error?.message === UNREAD) throw because(CHOOSE_IT);
        // The computer came back with an earlier gwt meanwhile.
        throw this.pmTakesFiles === false ? because(NEEDS_NEWER) : error;
      });
      this.pictures.take(uploaded.upload_id, file);
      return uploaded;
    };
    kept.drawFiles = () => this.redraw();
    kept.outbox.serves({
      ask: ask => this.ask(ask),
      again: (name, ids) => kept.composer.again(name, ids),
      changed: () => this.redraw(),
    });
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
    // Apart from the messages, which are drawn anew: it goes on moving.
    this.thinks = element("p", { className: "thinks", role: "status" });
    this.thinking = element("div", { className: "said by-pm", hidden: true }, pmFace(element, "watch"), this.thinks);
    this.said = element("div", { className: "lines" });
    this.log = element("div", { className: "talk", tabIndex: -1 }, this.said, this.thinking);
    this.pm = element("p", { className: "note", role: "status", hidden: true });
    this.asks = element("section", { className: "pm-asks", ariaLabel: "The PM waits for you", hidden: true });
    this.older = element("p", { className: "note", hidden: true });
    this.problem = element("p", { className: "note bad", role: "alert", hidden: true });
    this.message = element("textarea", { rows: 1, ariaLabel: "Message to the PM", placeholder: "Message the PM", value: this.kept.message });
    this.message.oninput = () => {
      this.kept.message = this.message.value;
      this.boxChanged();
    };
    this.message.onpaste = event => this.paste(event);
    this.send = element("button", { type: "submit", className: "primary" }, "Send");
    // It stays in the page: a phone can lose one that is nowhere.
    this.picker = element("input", { type: "file", multiple: true, hidden: true });
    this.picker.onchange = () => {
      const chosen = [...this.picker.files];
      this.picker.value = "";
      if (chosen.length) this.take(chosen);
    };
    this.attach = element("button", { type: "button", className: "attach", ariaLabel: "Attach photos or files", hidden: true }, "+");
    this.attach.onclick = () => this.picker.click();
    this.files = element("ul", { className: "files", ariaLabel: "Files to send", hidden: true });
    this.replying = element("div", { className: "replying", hidden: true });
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
      pm: element("section", { className: "pane", ariaLabel: "PM" }, this.log, element("footer", { className: "session-foot" }, this.asks, this.pm, this.older, this.problem, this.replying, this.files, form)),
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
    this.back = element("button", { type: "button", className: "back quiet", ariaLabel: "Your computers" }, element("i", { ariaHidden: "true" }, "‹"), "Computers");
    this.back.onclick = () => this.leave?.();
    this.title = element("h1", { className: "session-title" }, "gwt");
    this.head = element("header", { className: "session-head" }, this.back, this.title);
    this.nav = element("nav", { className: "tabs", ariaLabel: "Screens", hidden: true }, ...this.tabs.map(({ tab }) => tab));
    this.node = element("div", { className: "project" }, this.head, ...Object.values(this.panes), this.nav);
    this.note("message", this.kept.notes.get("message"));
    this.drawReplying();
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
    this.screenIs?.();
    if (key === "terminal") this.openTerminal?.(null);
    if (key === "tasks") this.openTasks?.(again);
    if (shown !== "tasks") this.leaveTasks?.();
  }

  /// The computer's own screen takes the place of the short list.
  showScreens() {
    this.panes.tasks.classList.add("own");
  }

  /// The computer's own screens beside Tasks, each with its id and its name, and
  /// whether its PM takes files from a phone, and a message sent twice once.
  offer(screens, pmTakesFiles = false, pmOnce = false) {
    this.kept.outbox.once = pmOnce;
    this.others = new Set(screens.map(({ id }) => id));
    this.more.replaceChildren(...screens.map(({ id, name }) => {
      const row = this.element("button", { type: "button", className: "screen" }, name);
      row.onclick = () => this.openOther(id);
      return this.element("li", {}, row);
    }));
    this.tabs.at(-1).tab.hidden = !screens.length;
    this.pmTakesFiles = pmTakesFiles;
    this.attach.hidden = !pmTakesFiles;
    // The computer was updated meanwhile.
    if (pmTakesFiles) for (const { id, error } of this.kept.files) if (error === NEEDS_NEWER) this.kept.composer.retry(null, id);
    // An earlier gwt has less, and what is missing is not left unsaid.
    this.older.hidden = pmTakesFiles && Boolean(screens.length);
    this.older.textContent = `${screens.length ? "Photos and files for the PM" : "Photos, files and gwt's other screens"} need a newer gwt on ${THERE}.`;
    this.drawSend();
  }

  /// Whether a task can be opened by its number.
  numbers(areTasks) {
    this.canOpenTasks = areTasks;
    if (this.view) this.redraw();
  }

  /// What the message that is being written answers, until it is sent.
  drawReplying() {
    const { element, kept } = this, { replyTo } = kept;
    // What stands there already is not touched: a button in it can have the focus.
    if (this.drawnReply === replyTo) return;
    this.drawnReply = replyTo;
    this.replying.hidden = !replyTo;
    if (!replyTo) return this.replying.replaceChildren();
    const target = element("button", { type: "button", className: "quiet target" }, element("span", {}, `Replying to ${replyTo.mine ? "you" : "the PM"}`), element("b", {}, replyTo.words));
    target.onclick = () => this.leadTo(replyTo.id);
    const stop = element("button", { type: "button", className: "quiet stop", ariaLabel: "Stop replying" }, "×");
    stop.onclick = () => this.replyTo(null);
    this.replying.replaceChildren(target, stop);
  }

  /// The words and the files that are there already stay.
  replyTo(message) {
    this.kept.replyTo = message && { id: message.id, ...message.cite };
    this.boxChanged();
    this.drawReplying();
    this.message.focus();
  }

  /// Why a message did not fit into the field is said until this changes.
  boxChanged() {
    if (this.kept.notes.get("message") === BOX_IS_TAKEN) this.note("message");
  }

  /// The files of the message that is being written, each until it is sent. What
  /// holds the message back comes first, as a long list shows only its start.
  drawFiles() {
    const { element, kept } = this;
    const failed = kept.files.filter(({ state }) => state === "failed");
    const isNew = failed.some(({ id }) => !this.failed.has(id));
    this.failed = new Set(failed.map(({ id }) => id));
    this.files.replaceChildren(...[...failed, ...kept.files.filter(file => !failed.includes(file))].map(({ id, name, state, error, held }) => {
      const drop = element("button", { type: "button", className: "quiet", ariaLabel: `Remove ${name}` }, "×");
      drop.onclick = () => {
        kept.composer.drop(null, id);
        this.sweep();
      };
      const again = element("button", { type: "button", className: "quiet" }, "Try again");
      again.onclick = () => kept.composer.retry(null, id);
      const now = { adding: "Adding…", failed: error }[state];
      return element("li", {}, element("span", {}, element("b", {}, name), ...(now ? [element("small", { role: "status" }, now)] : [])), ...(state === "failed" && !held ? [again] : []), drop);
    }));
    this.files.hidden = !kept.files.length;
    if (isNew) this.files.scrollTop = 0;
    this.drawSend();
  }

  /// Let go of the files that neither the field nor a message on its way has.
  sweep() {
    const { composer, files, outbox } = this.kept;
    composer.sweep([...files, ...outbox.items.flatMap(({ files }) => files)]);
  }

  /// What is still on its way to the computer cannot go with the message yet.
  drawSend() {
    const { files } = this.kept;
    const isMissing = files.length > 0 && !this.pmTakesFiles;
    this.send.disabled = this.view?.pm.state === "stopped" || isMissing || files.some(({ state }) => state !== "ready");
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

  /// Its connection is there, or ended.
  follows(linked) {
    this.kept.outbox.follows(linked);
  }

  receive(view) {
    const first = !this.view;
    this.view = view;
    this.kept.outbox.receive(view.messages, view.run);
    this.sweep();
    this.drawTalk();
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

  /// The messages, then those that are still on their way from this phone.
  drawTalk() {
    const { element, view, log } = this;
    const { items } = this.kept.outbox;
    const atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
    // One that both have is drawn once. What this phone knows of it is newer.
    const messages = view.messages.map((message, index) => {
      const item = items.find(({ seen }) => seen === message.id);
      // The PM shows its face where it begins to speak.
      return item ? { item } : { ...message, begins: message.pm && !view.messages[index - 1]?.pm };
    });
    messages.push(...items.filter(item => !messages.some(message => message.item === item)).map(item => ({ item })));
    this.talk = this.withReplies(messages);
    const asks = this.pmAsks(view);
    const none = asks ? [] : [this.empty("No messages yet", "Tell the PM what you want to get done.")];
    this.lay(messages.length ? this.talk.map(message => this.drawnOnce(message)) : none);
    this.drawAsks(asks);
    const { talk_problem: problem } = view;
    const note = pmNote(view.pm, this.now()) || (problem === undefined ? "" : `What the PM says cannot be shown here. ${problem}`.trim());
    this.pm.textContent = note;
    this.pm.hidden = !note;
    this.drawThinking(!asks && !note, messages);
    this.drawSend();
    if (atEnd) this.toEnd();
  }

  /// Each message apart from what it quotes, and how it is quoted itself. What
  /// the overall PM passed on belongs to another chat, and an answer to a
  /// question to none.
  withReplies(messages) {
    const parts = messages.map(({ item, pm, text }) => (item ? { text: item.text, files: item.files.map(({ name }) => name), places: [] }
      : (!pm && withoutFiles(text)) || { text, files: [], places: [] }));
    const read = new Map();
    for (const isPassedOn of [false, true]) {
      const chat = messages.flatMap((message, index) => (message.item || message.pm || !message.about) && Boolean(message.passed_on) === isPassedOn ? [index] : []);
      const replies = readReplies(chat.map(index => {
        const { item, id, pm, at } = messages[index], { text, files } = parts[index];
        return { id: item?.name ?? id, mine: !pm, text, files, at: item?.at ?? at };
      }));
      replies.forEach((reply, place) => read.set(chat[place], reply));
    }
    return messages.map((message, index) => {
      const { text = parts[index].text, quote = null, cite = null } = read.get(index) ?? {};
      return { ...message, said: { ...parts[index], text }, quote, cite: canReplyTo(message) ? cite : null, ...(message.id && message.id === this.meant && { isMeant: true }) };
    });
  }

  /// To the message a quote means, which then stands out.
  leadTo(id) {
    if (!this.talk.some(message => message.id === id)) return;
    this.meant = id;
    this.drawTalk();
    const { log } = this, node = this.once.get(id)?.node;
    if (!node) return;
    log.scrollTop = node.offsetTop - (log.clientHeight - node.offsetHeight) / 2;
    node.focus({ preventScroll: true });
  }

  /// Put these under each other. What stands there already is not touched: a long
  /// talk costs a phone much to draw, and a selection in it would go.
  lay(nodes) {
    const { said } = this;
    const there = [...said.childNodes];
    let same = 0;
    while (same < nodes.length && nodes[same] === there[same]) same += 1;
    for (const node of there.slice(same)) if (!nodes.includes(node)) node.remove();
    said.append(...nodes.slice(same));
    for (const id of this.once.keys()) if (!nodes.includes(this.once.get(id).node)) this.once.delete(id);
  }

  /// A message that is as before keeps what was drawn of it.
  drawnOnce(message) {
    if (message.item) return this.drawMessage(message);
    const { id, at, said: { places: uploads } } = message;
    const looks = JSON.stringify([message, timeLabel(at, this.now()), this.canOpenTasks, uploads.map(place => Boolean(this.pictures.show(uploadOf(place))))]);
    const before = this.once.get(id);
    if (before?.looks === looks) return before.node;
    const node = this.drawMessage(message);
    this.once.set(id, { looks, node });
    return node;
  }

  /// One message with its time, and beside it what became of it.
  drawMessage(message) {
    if (message.item) return this.drawOwn(message);
    const { id, pm, begins, text, tree, about, at, waits, sent, isMeant } = message;
    const { element } = this;
    const time = [timeLabel(at, this.now()), waits && "The PM reads this when it is back"].filter(Boolean).join(" · ");
    const head = about ? [element("p", { className: "about" }, about)] : [];
    if (pm) {
      // Plain words come without a tree, and an earlier gwt sends none at all.
      const said = this.block(...renderMarkdownTree(tree?.length ? tree : treeOf(text), this.maker()));
      // Told once: a message is drawn anew when its time reads otherwise.
      const isNew = this.now() - new Date(at) < NEW_MS && !this.pointed.has(id);
      if (isNew) this.pointed.add(id);
      const face = begins ? [pmFace(element, "still", isNew), element("p", { className: "about pm-name" }, this.view.pm.name ?? "PM")] : [];
      return element("div", { className: `said by-pm${isMeant ? " is-meant" : ""}`, tabIndex: -1 }, ...face, ...head, said, ...this.when(at, time, null, message));
    }
    const { text: words, files, places } = message.said;
    // An earlier gwt only sends what the PM read, or what waits for it.
    const state = about ? null : sent ?? (waits ? "arrived" : "read");
    return element("div", { className: `said mine${isMeant ? " is-meant" : ""}`, tabIndex: -1 }, ...head, ...this.quoted(message),
      this.ownWords(words, files.map((name, index) => ({ name, id: uploadOf(places[index]) }))), ...this.when(at, time, state, message), ...this.notRead(message));
  }

  /// One that the computer's list does not hold yet.
  drawOwn(message) {
    const { element } = this, { item, said: { text } } = message;
    const { name, files, at, state, why, sure } = item;
    const isOut = state === "not";
    const node = element("div", { className: "said mine" }, ...this.quoted(message), this.ownWords(text, files.map(({ name, uploaded }) => ({ name, id: uploaded && pictureId(uploaded.upload_id) }))),
      ...this.when(at, timeLabel(at, this.now()), isOut ? null : state === "given" ? "arrived" : "sending"));
    if (!isOut) return node;
    const { outbox } = this.kept;
    const words = [sure ? "Not sent." : outbox.once || why ? "Not confirmed." : UNSURE, why].filter(Boolean).join(" ");
    // Only a computer that knows its name gives one to the PM once.
    const again = sure || outbox.once ? [this.sendAgain(name, why, () => outbox.resend(name))] : [];
    const edit = sure || !outbox.once ? [["Edit", () => this.edit(item)]] : [];
    node.append(this.trouble(words, [...again, ...edit, ["Dismiss", () => this.dismiss(name)]]));
    return node;
  }

  /// One that the PM's terminal lost, or that nobody knows to be there.
  notRead({ text, sent, name, why }) {
    const words = { lost: "The PM ended before it read this.", unsure: "Not confirmed. If the PM does not answer, send it again.", refused: `Not sent. ${reasonOf(why)}`.trim() }[sent];
    if (!words) return [];
    const { outbox } = this.kept;
    const again = () => {
      // The person can have done something else with it in the meantime.
      if (!this.view?.messages.some(message => message.name === name && message.sent === sent)) return;
      this.forgetMessage(name);
      outbox.add(text, [], this.view.messages);
      this.redraw();
      this.toEnd();
    };
    // What was cut for this phone is not all of it.
    return [this.trouble(words, [...(text.endsWith("…") ? [] : [this.sendAgain(name, why, again)]), ["Dismiss", () => this.dismiss(name)]])];
  }

  /// Words that wait in the PM's terminal go away first, as the person says so
  /// here. Where nothing waits any more, the keys do nothing.
  sendAgain(name, why, send) {
    if (!isHeldBack(why) || !this.typeInto) return ["Send again", send];
    return ["Clear them and send", () => {
      if (this.clears.has(name)) return;
      this.clears.add(name);
      // The PM can run in another terminal by now.
      const { now } = this.pmWindows();
      if (now) this.typeInto(now, BACKSPACE.repeat(CLEARS));
      // The keys take a way of their own, and have to be there first.
      this.soon(() => {
        this.clears.delete(name);
        send();
      });
    }];
  }

  /// The person is done with one that did not get there.
  dismiss(name) {
    this.kept.outbox.drop(name);
    this.forgetMessage(name);
    this.redraw();
  }

  /// The computer shows it no more either. If it does not hear of this, it says
  /// so again and the person can say it again.
  forgetMessage(name) {
    if (this.kept.outbox.once) this.ask({ ask: "forget", name }).catch(() => {});
    this.view = { ...this.view, messages: this.view.messages.filter(message => message.name !== name || message.sent === "read") };
  }

  trouble(words, ways) {
    const { element } = this;
    return element("div", { className: "trouble" }, element("p", { className: "note bad", role: "alert" }, words), ...ways.map(([label, act]) => {
      const button = element("button", { type: "button", className: "quiet" }, label);
      button.onclick = act;
      return button;
    }));
  }

  /// What a message answers, above its words. It leads there while that message
  /// is in the talk.
  quoted({ quote, passed_on: passedOn }) {
    if (!quote) return [];
    const { element } = this;
    const name = quote.mine ? "You" : passedOn ? "Overall PM" : "PM";
    const parts = [element("span", { ariaHidden: "true" }, "↩"), element("span", {}, ...(quote.isNamed ? [element("b", {}, name), " "] : []), quote.text)];
    const node = quote.id ? element("button", { type: "button", className: "quiet quote", title: "Show the message this answers" }, ...parts) : element("p", { className: "quote" }, ...parts);
    node.dataset.quote = quote.id ?? "";
    if (quote.id) node.onclick = () => this.leadTo(quote.id);
    return [node];
  }

  who(words) {
    return this.element("span", { className: "who" }, words);
  }

  ownWords(words, files) {
    const { element } = this;
    const drawn = files.map(({ name, id }) => {
      const picture = this.pictures.show(id);
      if (!picture) return element("small", { className: "file" }, name);
      picture.setAttribute("role", "img");
      picture.setAttribute("aria-label", name);
      return picture;
    });
    return element("div", { className: "words" }, this.who("You: "), ...renderInlines([{ type: "text", text: words }], this.maker()), ...drawn);
  }

  /// The time of a message, and in the same line what became of it and the way
  /// to reply to it.
  when(at, time, state, message) {
    const { element } = this;
    const [label, path] = SIGNS[state] ?? [];
    if (!time && !label && !message?.cite) return [];
    const line = element("p", { className: "when" }, ...(time ? [element("time", { dateTime: at }, time)] : []));
    if (label && !path) line.append(element("span", { className: "sign" }, label));
    else if (label) line.append(element("span", { className: "sign" }, signOf(path), this.who(label)));
    if (message?.cite) {
      const reply = element("button", { type: "button", className: "quiet reply", ariaLabel: "Reply to this message" }, "↩");
      reply.dataset.reply = message.id;
      reply.onclick = () => this.replyTo(message);
      line.append(reply);
    }
    return [line];
  }

  /// One sign at the end, however many messages wait, for as long as the PM is
  /// in the middle of a turn. A message that was read and has no answer yet
  /// looks forgotten, so the words beside the sign say where it is.
  drawThinking(canAnswer, messages) {
    const { view } = this;
    const { now } = this.pmWindows();
    const works = view.working ?? this.windows.some(({ id, status }) => id === now && status === "running");
    const isOn = canAnswer && works;
    this.thinking.hidden = !isOn;
    const waits = messages.some(({ item, sent }) => (item ? item.state === "given" : sent === "arrived"));
    const last = messages.at(-1);
    const isRead = Boolean(last) && !last.item && !last.pm && !last.about && !last.waits && (last.sent ?? "read") === "read";
    const words = !isOn ? "" : waits ? "Still at work. It reads your message next." : isRead ? "It read your message and is at work. The answer comes next." : "The PM is thinking";
    if (this.thinks.dataset.words === words) return;
    this.thinks.dataset.words = words;
    const { element } = this;
    this.thinks.replaceChildren(...(isOn ? [element("span", { className: "dots", ariaHidden: "true" }, element("i"), element("i"), element("i")), waits || isRead ? element("small", {}, words) : this.who(words)] : []));
  }

  /// Makes the parts of what the PM wrote. All words stay text: nothing in them
  /// can become a part of the page.
  maker() {
    const make = domElementFactory(document);
    return Object.assign((...parts) => make(...parts), { text: words => this.element("span", {}, ...this.numbered(words)) });
  }

  block(...parts) {
    return this.element("div", { className: "words drawn" }, this.who("PM: "), ...parts);
  }

  /// Words with each "#42" as a button to that task, where the computer has a
  /// screen for it.
  numbered(words) {
    if (!this.canOpenTasks) return [words];
    return words.split(TASK_NUMBER).map((part, index) => {
      if (index % 2 === 0) return part;
      const button = this.element("button", { type: "button", className: "number-link", ariaLabel: `Open task #${part}` }, `#${part}`);
      button.onclick = () => this.openTask(Number(part));
      return button;
    }).filter(part => part !== "");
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

  /// One line that the PM or an agent wrote, with its marks drawn.
  written(text) {
    return renderInlines(wordsOf(text), this.maker());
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
    endConversion(this.questions);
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
    this.drawReplying();
    this.drawFiles();
    if (!this.view) return;
    this.drawTalk();
    this.drawQuestions();
  }

  /// A picture or a file that is pasted joins those chosen with "+". Words, also
  /// those beside it, stay the browser's to put in. One that cannot go holds the
  /// message back until the person takes it out, so the words never go alone.
  paste(event) {
    const { clipboardData: data } = event;
    if (!data) return;
    const pasted = pastedFiles(data);
    if (!pasted.length) return;
    if (!data.getData("text/plain")) event.preventDefault();
    this.take(pasted);
  }

  /// Files for the message that is being written. Those that cannot join it
  /// stand there too, with the reason.
  take(files) {
    const read = files.filter(file => file !== NOT_HANDED_OVER);
    this.note("message");
    for (let left = files.length - read.length; left; left--) this.hold(NOT_HANDED_OVER.name, CHOOSE_IT);
    const refused = read.length && this.kept.composer.choose(null, read);
    if (refused) this.hold(read.length > 1 ? `${read.length} files` : read[0].name || "file", `${refused} Remove this, then use + to choose fewer.`);
  }

  /// It counts as no file of the message, and there is nothing to try again.
  hold(name, error) {
    this.kept.files = [...this.kept.files, { id: Symbol(name), name, state: "failed", error, held: true }];
    this.kept.drawFiles();
  }

  /// It stands in the talk at once, and the field is free for the next one.
  tell() {
    const text = this.message.value;
    const { kept } = this;
    if ((!text.trim() && !kept.files.length) || this.send.disabled) return;
    const { files, replyTo } = kept;
    // The same words can have been said again since they were chosen, and then
    // the quote has to say which.
    const line = replyTo && (this.talk.find(({ id }) => id === replyTo.id)?.cite?.line ?? replyTo.line);
    this.note("message");
    this.fill("", []);
    this.meant = null;
    kept.outbox.add(withQuote(line, text), files, this.view?.messages);
    this.redraw();
    this.toEnd();
  }

  /// What did not go, back in the field to be changed.
  edit({ name }) {
    const { kept } = this;
    const { quote, said } = this.talk.find(({ item }) => item?.name === name) ?? {};
    const reply = quote?.isNamed ? { text: said.text, replyTo: { id: quote.id, mine: quote.mine, words: quote.text, line: quote.line } } : null;
    const back = putBack({ text: kept.outbox.find(name).text, reply, draft: kept.message, replyTo: kept.replyTo });
    this.note("message", back ? undefined : BOX_IS_TAKEN);
    if (!back) return;
    const { files } = kept.outbox.take(name);
    if (kept.outbox.once) this.forgetMessage(name);
    this.fill([kept.message, back.text].filter(Boolean).join("\n"), [...kept.files, ...files], back.replyTo);
    // The computer may have used them up for the message that did not go.
    kept.composer.again(null, files.map(({ id }) => id));
    this.redraw();
    this.message.focus();
  }

  fill(text, files, replyTo = null) {
    // A field that is emptied in the middle of a conversion takes no more words.
    endConversion(this.message);
    this.kept.message = this.message.value = text;
    this.kept.files = files;
    this.kept.replyTo = replyTo;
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
    if (!view.problem && !open.has(this.twice)) this.twice = null;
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

  /// `sure` is what to ask once more before the first option goes, as nobody can
  /// take that one back. `more` stands behind Details. What is `exact` says what
  /// a yes allows, so it is shown to the letter. An earlier gwt has none of
  /// these, and takes some answers only on the computer.
  card({ id, question, why, issue, at, options, later, sure, more = [], exact, on_computer: onComputer }) {
    const { element } = this;
    const busy = this.busy.has(id);
    const note = this.kept.notes.get(id);
    const about = [issue && `Task #${issue}`, timeLabel(at, this.now()), later && "Decide later"].filter(Boolean).join(" · ");
    const body = [element("div", { className: "asked" }, pmFace(element, "question"), element("div", {}, element("h2", {}, ...(exact ? [question] : this.written(question))), element("small", {}, about)))];
    if (why) body.push(exact ? element("p", {}, why) : element("p", {}, ...this.written(why)));
    if (more.length) body.push(this.details(id, more));
    if (note) body.push(element("p", { className: "note bad", role: "alert" }, note));
    if (onComputer && exact === undefined) body.push(element("p", { className: "note" }, `Answer this one on ${THERE}.`));
    else {
      const button = (label, act, className = "") => {
        const node = element("button", { type: "button", className, disabled: busy }, ...[].concat(label));
        node.onclick = act;
        return node;
      };
      const choose = option => this.run(id, { ask: "choose", question: id, option, ...(sure && option === 0 && { sure: true }) });
      if (this.twice === id && sure) {
        const answer = act => () => {
          this.twice = null;
          act();
        };
        const ask = element("div", { className: "twice", role: "group", ariaLabel: "Are you sure?" },
          element("h3", {}, "Are you sure?"), element("p", {}, sure),
          button(options[0].label, answer(() => choose(0)), "danger"), button("Cancel", answer(() => this.drawQuestions())));
        return this.framed([...body, ask], busy);
      }
      const choices = options.map(({ label, effect, recommended }, option) =>
        button(
          [
            element("b", {}, ...this.written(label)),
            ...(recommended ? [element("span", { className: "pill" }, "Recommended")] : []),
            ...(effect ? [element("small", {}, ...this.written(effect))] : []),
          ],
          () => (sure && option === 0 ? this.askTwice(id) : choose(option)),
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
    return this.framed(body, busy);
  }

  framed(body, busy) {
    const card = this.element("article", { className: "card" }, ...body);
    card.setAttribute("aria-busy", String(busy));
    return card;
  }

  /// The second press of a double tap does not answer what comes up here.
  askTwice(id) {
    endConversion(this.questions);
    this.composing = false;
    this.twice = id;
    this.drawQuestions();
    moved();
    this.questions.querySelector(".twice")?.scrollIntoView?.({ block: "nearest" });
  }

  details(id, more) {
    const { element } = this;
    const facts = more.flatMap(({ label, text }) => [element("dt", {}, label), element("dd", {}, text)]);
    const node = element("details", { className: "more", open: this.unfoldedMore.has(id) }, element("summary", {}, "Details"), element("dl", {}, ...facts));
    node.ontoggle = () => this.unfoldedMore[node.open ? "add" : "delete"](id);
    return node;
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
