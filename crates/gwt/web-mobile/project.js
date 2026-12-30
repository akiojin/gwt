// What the phone shows of its project besides the terminals (Issue #6476): the
// talk with the PM, the questions that wait for the person, and the tasks. The
// PC sends one `mobile_project` view and carries out every ask. This only draws
// it and never decides what may be asked.

import { THERE } from "./device.js";
import { PersonAnswer, hasPasskeys } from "./person.js";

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
/// How long the computer's own window waits for the person, and a little more.
const WINDOW_MS = 5.5 * 60_000;
/// The marks a PM writes for a name or a weight, as the PC's screens show them.
const MARKS = /`([^`\n]+)`|\*\*([^*\n]+)\*\*/g;
const refusal = message => Object.assign(new Error(message), { refused: true });

/// The asks on their way to the PC. Each settles once: by the PC's own word, or
/// unsure when that word never came.
export class Asks {
  constructor(send, waitMs = ANSWER_MS) {
    Object.assign(this, { send, waitMs, last: 0, waiting: new Map() });
  }

  ask(ask) {
    return this.put("project_ask", ask);
  }

  /// One step to an answer that only the person of this phone may give. It
  /// settles with the computer's next word; `asking` hears that the person is
  /// asked there first.
  step(ask, asking) {
    return this.put("person_ask", ask, asking);
  }

  put(type, ask, asking) {
    const frame = { type, id: ++this.last, ask };
    if (new TextEncoder().encode(JSON.stringify(frame)).length > MAX_FRAME_BYTES) {
      return Promise.reject(refusal("This is too long to send from here."));
    }
    return new Promise((resolve, reject) => {
      this.waiting.set(frame.id, { resolve, reject, asking, timer: this.limit(frame.id, this.waitMs) });
      this.send(frame);
    });
  }

  receive({ id, error }) {
    this.settle(id, error == null ? null : refusal(error));
  }

  limit(id, ms) {
    return setTimeout(() => this.settle(id, new Error("no answer")), ms);
  }

  hear({ id, told, ...rest }) {
    const waiting = this.waiting.get(id);
    if (!waiting) return;
    if (told === "refused") return this.settle(id, refusal(rest.reason));
    if (told !== "asking") return this.settle(id, null, rest);
    clearTimeout(waiting.timer);
    waiting.timer = this.limit(id, WINDOW_MS);
    waiting.asking?.(rest);
  }

  settle(id, error, value) {
    const waiting = this.waiting.get(id);
    if (!waiting) return;
    this.waiting.delete(id);
    clearTimeout(waiting.timer);
    if (error) waiting.reject(error);
    else waiting.resolve(value);
    if (!this.waiting.size) this.onIdle?.();
  }

  end() {
    for (const id of [...this.waiting.keys()]) this.settle(id, new Error("ended"));
  }
}

/// What is typed and not yet sent, and whether the terminal in use has this
/// screen's size, and which one. It outlives a lost connection.
export const keptWords = () => ({ tab: "pm", message: "", answers: new Map(), notes: new Map(), terminal: null, picked: null, fits: false, size: null, lines: new Map() });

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
  /// open already: then the person goes back to their list.
  constructor(element, { ask, askAsPerson, openTerminal, openTasks, openScreen, leaveTasks, leave, atDesk = false, kept = keptWords(), now = () => new Date() }) {
    Object.assign(this, { element, ask, askAsPerson, openTerminal, openTasks, openScreen, leaveTasks, leave, atDesk, kept, now });
    this.view = null;
    this.busy = new Set();
    /// By question, how far the person is with one that lets gwt act. Only a
    /// computer that says so takes such an answer from a phone.
    this.inPerson = new Map();
    this.takesPerson = false;
    this.composing = false;
    this.missed = false;
    this.seen = [];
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
    this.pm = element("p", { className: "note", role: "status", hidden: true });
    this.problem = element("p", { className: "note bad", role: "alert", hidden: true });
    this.message = element("textarea", { rows: 1, ariaLabel: "Message to the PM", placeholder: "Message the PM", value: this.kept.message });
    this.message.oninput = () => (this.kept.message = this.message.value);
    this.send = element("button", { type: "submit", className: "primary" }, "Send");
    const form = element("form", { className: "typing" }, this.message, this.send);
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
      pm: element("section", { className: "pane", ariaLabel: "PM" }, this.log, element("footer", { className: "session-foot" }, this.pm, this.problem, form)),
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
    for (const [name, pane] of Object.entries(this.panes)) pane.hidden = name !== shown;
    if (key === "pm") this.toEnd();
    if (key === "terminal") this.openTerminal?.(null);
    if (key === "tasks") this.openTasks?.(again);
    if (shown !== "tasks") this.leaveTasks?.();
  }

  /// The computer's own screen takes the place of the short list.
  showScreens() {
    this.panes.tasks.classList.add("own");
  }

  /// The computer's own screens beside Tasks, each with its id and its name.
  offer(screens) {
    this.others = new Set(screens.map(({ id }) => id));
    this.more.replaceChildren(...screens.map(({ id, name }) => {
      const row = this.element("button", { type: "button", className: "screen" }, name);
      row.onclick = () => this.openOther(id);
      return this.element("li", {}, row);
    }));
    this.tabs.at(-1).tab.hidden = !screens.length;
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

  drawTalk() {
    const { element, view } = this;
    const now = this.now();
    const messages = view.messages.map(({ pm, text, at, waits }) => {
      const time = [timeLabel(at, now), waits && "The PM reads this when it is back"].filter(Boolean).join(" · ");
      return element(
        "div",
        { className: pm ? "said" : "said mine" },
        element("p", { className: "words" }, element("span", { className: "who" }, pm ? "PM: " : "You: "), ...(pm ? this.written(text) : [text])),
        ...(time ? [element("time", { dateTime: at }, time)] : []),
      );
    });
    this.log.replaceChildren(...(messages.length ? messages : [this.empty("No messages yet", "Tell the PM what you want to get done.")]));
    const note = pmNote(view.pm, now);
    this.pm.textContent = note;
    this.pm.hidden = !note;
    this.send.disabled = this.busy.has("message") || view.pm.state === "stopped";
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
  async run(name, ask, done) {
    if (this.busy.has(name)) return;
    this.busy.add(name);
    // The person's own press shows at once.
    this.composing = false;
    this.note(name);
    this.redraw();
    try {
      await this.ask(ask);
      done?.();
    } catch (error) {
      this.note(name, error?.refused ? error.message : UNSURE);
    }
    this.busy.delete(name);
    this.redraw();
  }

  redraw() {
    this.message.readOnly = this.busy.has("message");
    this.send.textContent = this.busy.has("message") ? "Sending…" : "Send";
    if (!this.view) return;
    this.drawTalk();
    this.drawQuestions();
  }

  tell() {
    const text = this.message.value;
    if (!text.trim() || this.send.disabled) return;
    this.run("message", { ask: "tell", text }, () => {
      this.kept.message = this.message.value = "";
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
    for (const id of view.problem ? [] : this.inPerson.keys()) if (!open.has(id)) this.inPerson.delete(id);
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

  card({ id, question, why, issue, at, options, later, on_computer: onComputer, in_person: inPerson }) {
    const { element } = this;
    const busy = this.busy.has(id);
    const note = this.kept.notes.get(id);
    const about = [issue && `Task #${issue}`, timeLabel(at, this.now()), later && "Decide later"].filter(Boolean).join(" · ");
    const body = [element("h2", {}, ...this.written(question)), element("small", {}, about)];
    // Opened, it says all of this at its place.
    if (why && !(onComputer && this.inPerson.get(id)?.whole)) body.push(element("p", {}, ...this.written(why)));
    if (note) body.push(element("p", { className: "note bad", role: "alert" }, note));
    if (onComputer) body.push(...(inPerson ? this.asPerson(id) : [this.onlyThere()]));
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

  onlyThere() {
    return this.element("p", { className: "note" }, `Answer this one on ${THERE}.`);
  }

  /// Below a question that lets gwt act.
  asPerson(id) {
    if (this.brief || !this.takesPerson || !this.askAsPerson || !hasPasskeys()) {
      return [this.onlyThere()];
    }
    if (!this.inPerson.has(id)) {
      this.inPerson.set(id, new PersonAnswer(id, {
        element: this.element,
        ask: this.askAsPerson,
        draw: () => this.view && this.drawQuestions(),
        written: text => this.written(text),
        computer: () => this.title.firstChild?.textContent || "your computer",
      }));
    }
    return this.inPerson.get(id).nodes();
  }

  write(id) {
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
    const rows = view.tasks.map(({ issue, title, state, window }) => {
      const [label, shape] = TASKS[state] ?? [state, "○"];
      const row = element(
        window ? "button" : "div",
        { className: "task" },
        element("i", { className: `state ${state}`, ariaHidden: "true" }, shape),
        element("b", {}, title),
        element("small", {}, [label, issue && `#${issue}`].filter(Boolean).join(" · ")),
      );
      if (window) {
        row.type = "button";
        row.onclick = () => {
          this.show("terminal");
          this.openTerminal?.(window);
        };
      }
      return element("li", {}, row);
    });
    this.tasks.replaceChildren(...(rows.length ? rows : [element("li", {}, this.empty("No tasks yet", "Tasks appear here once the PM registers them."))]));
  }
}
