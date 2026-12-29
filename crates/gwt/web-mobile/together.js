// The computers of the list that are connected while the person looks at it
// (Issue #6476), so that what waits for them on any computer is seen on one
// screen. No terminal is sent over these connections. What a connection carries
// is the page's matter; this decides which ones there are, and for how long.

import { placeOf } from "./store.js";

/// The ones used last. Each connects through GitHub, which counts its requests.
const MOST = 4;
/// How long they stay when the person looks at something else.
const REST_MS = 30_000;
/// A computer that did not answer, or that is lost again and again, is left
/// alone for this long. While the person goes on looking, it is tried again at
/// twice the distance each time.
const PAUSE_MS = 60_000;
const LONGEST = 16;

/// The computer in front is connected to again by itself, mostly at once. One
/// that is lost again and again, each time before it stayed for a minute, waits
/// longer each time: every try asks GitHub, which counts it.
const AGAIN_MS = [0, 0, 2_000, 5_000, 15_000, 30_000, 60_000];
const STEADY_MS = 60_000;

/// How often each computer was lost in a row.
export class Losses {
  times = new Map();

  /// The pause before the next try, for a connection that `lasted` this long.
  pauseAfter(place, lasted) {
    const before = lasted < STEADY_MS ? (this.times.get(place) ?? 0) : 0;
    this.times.set(place, before + 1);
    return AGAIN_MS[Math.min(before, AGAIN_MS.length - 1)];
  }
}

/// One project of one computer that this page shows or is about to. The page
/// adds the screens. A connection stays with the link it was made for, and so
/// does all that is typed and pressed on its screens.
///
/// `ready` is the connection on its way, `connection` the one that is there.
export class Together {
  /// `connect` makes a connection, `link` what goes with it, and `start` lets
  /// the two work until `end`. `failed` hears why one could not be made. `changed` hears
  /// that something is different now. `computers` are those of this device.
  constructor({ connect, link, start, end, failed, changed, computers, restMs = REST_MS, pauseMs = PAUSE_MS }) {
    Object.assign(this, { connect, link, start, end, failed, changed, computers, restMs, pauseMs });
    this.links = new Map();
    this.pauses = new Map();
    this.failures = new Map();
    this.later = new Map();
    this.looked = false;
  }

  get(place) {
    return this.links.get(place);
  }

  /// The person looks at the list.
  look() {
    clearTimeout(this.resting);
    // The person may have woken a computer up before they looked again.
    if (!this.looked) for (const waits of [this.failures, this.later]) waits.clear();
    this.looked = true;
    this.fill();
  }

  /// The person looks at something else, perhaps only for a moment.
  rest() {
    if (!this.looked) return;
    this.looked = false;
    clearTimeout(this.resting);
    this.resting = setTimeout(() => this.close(), this.restMs);
    // Only so that a test need not wait for it.
    this.resting.unref?.();
  }

  fill() {
    if (!this.looked) return;
    const free = this.computers()
      .filter(computer => !this.links.has(placeOf(computer)) && !this.isPaused(placeOf(computer)))
      .sort((a, b) => (b.lastUsedAt ?? 0) - (a.lastUsedAt ?? 0));
    for (const computer of free.slice(0, Math.max(0, MOST - this.links.size))) this.open(this.link(computer));
  }

  pause(place) {
    this.pauses.set(place, Date.now() + this.pauseMs);
  }

  isPaused(place) {
    return Math.max(this.pauses.get(place) ?? 0, this.later.get(place) ?? 0) > Date.now();
  }

  async open(link) {
    const { place } = link;
    const control = new AbortController();
    this.links.set(place, link);
    Object.assign(link, { control, stage: "finding", onStage: null });
    link.ready = this.connect(link.computer, {
      signal: control.signal,
      onStage: stage => {
        link.stage = stage;
        link.onStage?.(stage);
      },
    });
    // Whoever takes the link meanwhile also takes what comes of this.
    const isOurs = () => this.links.get(place) === link && link.control === control;
    this.changed();
    try {
      const { connection } = await link.ready;
      if (!isOurs()) return control.signal.aborted ? connection.close() : undefined;
      link.ready = null;
      link.connectedAt = Date.now();
      this.failures.delete(place);
      this.start(link, connection);
    } catch (error) {
      if (!isOurs()) return;
      this.links.delete(place);
      this.pause(place);
      const times = Math.min(2 ** (this.failures.get(place) ?? 0), LONGEST);
      this.failures.set(place, (this.failures.get(place) ?? 0) + 1);
      this.later.set(place, Date.now() + this.pauseMs * times);
      setTimeout(() => this.fill(), this.pauseMs * times).unref?.();
      this.failed(link, error);
      this.fill();
    }
    this.changed();
  }

  /// The connection of this link ended by itself. Its last questions stay,
  /// and cannot be answered, until it is there again. One that breaks at once
  /// is not made anew at once.
  lost(link) {
    if (this.links.get(link.place) !== link) return;
    const left = link.connectedAt + this.pauseMs - Date.now();
    if (!this.looked) this.drop(link.place);
    else if (left > 0) link.again = setTimeout(() => this.lost(link), left);
    else this.open(link);
    this.changed();
  }

  /// One that the page showed goes on here.
  keep(link) {
    this.drop(link.place);
    this.pauses.delete(link.place);
    link.connectedAt ??= Date.now();
    this.links.set(link.place, link);
  }

  /// One that the page shows from now on, or `undefined`.
  take(place) {
    const link = this.links.get(place);
    clearTimeout(link?.again);
    this.links.delete(place);
    return link;
  }

  drop(place) {
    const link = this.take(place);
    if (!link) return;
    link.control?.abort();
    this.end(link);
  }

  close() {
    clearTimeout(this.resting);
    this.looked = false;
    for (const [place, link] of [...this.links]) {
      // An answer the person just gave still gets through.
      if (link.asks?.waiting.size) link.asks.onIdle = () => !this.looked && this.links.get(place) === link && this.drop(place);
      else this.drop(place);
    }
    this.changed();
  }
}
