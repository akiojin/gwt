// The messages to a PM that the person sent from this page, on a phone or on
// the computer, until gwt's own list of them holds them. Each has a name of its
// own, so the PM gets it once however often it is sent (pm-conversation-home
// FR-072). `gwt` is the one this page is connected to.

import { withoutFiles } from "./composer-files.js";

/// How long one may be without any word of gwt before the person is
/// told and decides.
const PATIENCE_MS = 30_000;
/// Words the terminal broke or joined, and long ones that were cut, are the same.
const plain = text => (text ?? "").split(/\s+/).join(" ").trim();
function isText(text, sent) {
  const said = withoutFiles(text) ?? { text, files: [] };
  const [one, other] = [plain(said.text), plain(sent.text)];
  const same = one === other || (one.endsWith("…") && one.length > 1000 && other.startsWith(one.slice(0, -1)));
  return same && said.files.length === sent.files.length;
}

/// One of them: `state` is `files` while its files go to gwt once
/// more, `waiting` for its turn, `asked`, `given` once gwt took it,
/// `lost` with the connection until gwt's list came again, and `not`
/// when it did not go: then `why` says so and `sure` whether that is certain.
export class Outbox {
  constructor() {
    this.items = [];
    this.linked = false;
    // An earlier gwt does not know the names.
    this.once = false;
    this.connection = 0;
    // The messages of such a gwt that were found to be one of these.
    this.found = new Set();
  }

  /// `ask` sends one to gwt, `again` its files, and `changed` draws.
  serves({ ask, again, changed }) {
    Object.assign(this, { ask, again, changed });
  }

  /// `more` is what else the page has to know of it.
  add(text, files, messages = [], name = crypto.randomUUID(), more = {}) {
    this.items.push({
      ...more,
      name,
      text,
      files,
      at: new Date().toISOString(),
      state: "waiting",
      known: new Set(messages.map(({ id }) => id)),
    });
    this.next();
  }

  find(name) {
    return this.items.find(item => item.name === name);
  }

  take(name) {
    const item = this.find(name);
    if (item) this.items.splice(this.items.indexOf(item), 1);
    return item;
  }

  /// gwt is there, over a new connection, or it is gone.
  follows(linked) {
    this.linked = linked;
    this.connection += 1;
    if (linked) return;
    for (const item of this.items) {
      if (item.state === "given" && this.once) item.state = "lost";
      if (item.state === "waiting" || item.state === "files" || item.state === "lost") this.watch(item);
    }
    this.changed();
  }

  /// The person has waited long enough for this one.
  watch(item) {
    clearTimeout(item.timer);
    item.timer = setTimeout(() => {
      if (!this.items.includes(item) || !["waiting", "files", "lost", "given"].includes(item.state)) return;
      this.fail(item, item.asked ? "" : "The connection was lost.", !item.asked);
      this.changed();
    }, PATIENCE_MS);
    // Only a test outside of a browser would wait for it.
    item.timer.unref?.();
  }

  fail(item, why, sure) {
    clearTimeout(item.timer);
    Object.assign(item, { state: "not", why, sure });
  }

  /// gwt's list came. What stands in it is drawn from there.
  receive(messages) {
    for (const item of [...this.items]) {
      const there = messages.find(({ id, pm, name, text }) =>
        name ? name === item.name : !pm && item.asked && !item.known.has(id) && !this.found.has(id) && isText(text, item));
      // The PM's terminal ended with it: then it is not there any more.
      if (there) Object.assign(item, { seen: there.id, there });
      if (there && there.sent !== "lost") this.settle(item);
      else if (item.state === "lost") {
        if (this.once) this.start(item, true);
        else this.fail(item, "", false);
      }
    }
    this.next();
  }

  /// The list has this one. Until gwt's own answer it can still turn
  /// out not to go, and until the list says so too it is not known to be there.
  settle(item) {
    const { name, sent } = item.there;
    const isOpen = item.state === "not" ? item.sure && sent !== "unsure" : item.state === "given" && sent === "sending";
    if (item.state === "asked" || isOpen) return;
    if (!name) this.found.add(item.seen);
    this.done(item);
  }

  done(item) {
    clearTimeout(item.timer);
    this.take(item.name);
  }

  /// Send it, after its files where gwt may have used them up.
  start(item, isAgain) {
    clearTimeout(item.timer);
    const files = isAgain && item.files.length > 0;
    Object.assign(item, { state: files ? "files" : "waiting", why: "" });
    if (files) this.again(item.name, item.files.map(({ id }) => id));
  }

  /// The person wants it sent once more. It keeps its name.
  resend(name) {
    const item = this.find(name);
    if (item?.state !== "not") return;
    this.start(item, true);
    if (!this.linked) this.watch(item);
    this.next();
    this.changed();
  }

  /// The files of one that is sent again changed.
  sees(item) {
    if (item.state !== "files") return;
    if (item.files.some(({ state }) => state === "failed")) this.fail(item, item.files.find(({ error }) => error)?.error ?? "", true);
    else if (item.files.every(({ state }) => state === "ready")) item.state = "waiting";
    this.next();
  }

  /// One after the other, so that the PM gets them in this order.
  next() {
    if (!this.linked || this.items.some(({ state }) => state === "asked" || state === "files" || state === "lost")) return;
    const item = this.items.find(({ state }) => state === "waiting");
    if (item) this.send(item);
  }

  async send(item) {
    const { text, files, name } = item, { connection } = this;
    clearTimeout(item.timer);
    Object.assign(item, { state: "asked", asked: true, seen: null, there: null });
    try {
      // An earlier gwt knows no message with files, or with a name.
      await this.ask({ ask: "tell", text, ...(files.length && { files: files.map(({ uploaded }) => uploaded) }), ...(this.once && { name }) }, item);
      item.state = "given";
      // Its list names it soon. Without names it stands there once it is read.
      if (this.once) this.watch(item);
      if (item.there && item.there.sent !== "lost") this.settle(item);
    } catch (error) {
      if (error?.refused) this.fail(item, error.message, true);
      else if (this.connection === connection) this.fail(item, "", false);
      else {
        item.state = "lost";
        this.watch(item);
      }
    }
    this.next();
    this.changed();
  }
}
