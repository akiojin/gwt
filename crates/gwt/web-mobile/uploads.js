// The files that this phone sends to one of the person's computers: for a page
// of that computer (`screen-frame.js`) and for a message to the PM
// (`project.js`). They go one after the other over the one connection, and the
// terminals go first.

import { say } from "./say.js";

/// Parts of a file, and more of them once the computer has written these.
const FILE_PART = 12_000;
const FILE_PARTS = 16;
const MOST_FILE = 50 * 1024 * 1024;
const FILE_NAME_BYTES = 200;
const LOST = say`The connection was lost before the file arrived. Try again.`;
export const UNREAD = say`This phone could not read the file.`;

/// The end of a long name, with what kind of file it is. A computer counts the
/// bytes of a name, and some letters have four.
function fileName(name) {
  const letters = [...name.slice(-FILE_NAME_BYTES)];
  while (new TextEncoder().encode(letters.join("")).length > FILE_NAME_BYTES) letters.shift();
  return letters.join("");
}

export class Uploads {
  constructor() {
    this.send = null;
    this.sending = [];
    this.last = 0;
    // Whether the computer takes files for its PM. It says so once it is there.
    this.forPm = false;
  }

  /// The computer is there, over a new connection.
  follows(send) {
    if (this.send) this.ended(this.send);
    this.send = send;
    this.forPm = false;
    this.next();
  }

  takes(forPm) {
    this.forPm = forPm;
    // One that was put back to an earlier gwt takes none any more.
    if (!forPm) for (const file of this.sending.filter(({ stays }) => stays)) this.leave(file, { problem: LOST });
    this.next();
  }

  /// The connection behind `send` ended. What is for the PM starts anew over
  /// the next one.
  ended(send) {
    if (this.send !== send) return;
    this.send = null;
    for (const file of [...this.sending]) {
      if (file.stays) Object.assign(file, { number: null, sent: 0 });
      else this.leave(file, { problem: LOST });
    }
  }

  /// `told` hears how much is `written`, then what the computer calls the file
  /// that it has `kept`, or the `problem`. Answers how to take the file back.
  add(file, name, told, { stays = false } = {}) {
    if (file.size > MOST_FILE) {
      told({ problem: say`A phone can send files of up to 50 MB.`, status: 413 });
      return () => {};
    }
    const one = { file, name: fileName(name), told, stays, number: null, sent: 0 };
    this.sending.push(one);
    this.next();
    return () => this.leave(one);
  }

  /// A file for the PM, as a message names it. It waits for a computer that is
  /// away, until `signal` says that nobody wants it any more.
  forMessage(file, signal) {
    return new Promise((resolve, reject) => {
      const takeBack = this.add(file, file.name || "file", ({ kept, problem, status }) => {
        if (kept) resolve({ upload_id: kept, filename: fileName(file.name || "file"), size: file.size });
        else if (problem) reject(Object.assign(new Error(problem), { status }));
      }, { stays: true });
      signal.addEventListener("abort", takeBack, { once: true });
    });
  }

  next() {
    const [now] = this.sending;
    if (!now || now.number || !this.send || (now.stays && !this.forPm)) return;
    now.number = ++this.last;
    const { type, size } = now.file;
    this.send({ type: "screen_upload", id: now.number, name: now.name, mime_type: type.slice(0, 200) || null, size });
    this.parts(now);
  }

  async parts(now) {
    const { number } = now;
    const end = now.sent + FILE_PART * FILE_PARTS;
    const bytes = await now.file.slice(now.sent, end).arrayBuffer().then(all => new Uint8Array(all), () => null);
    // Taken back meanwhile, or it goes over another connection.
    if (this.sending[0] !== now || now.number !== number) return;
    if (!bytes) return this.leave(now, { problem: UNREAD });
    for (let at = 0; at < bytes.length; at += FILE_PART) {
      this.send({ type: "screen_upload_part", id: number, data_base64: btoa(String.fromCharCode(...bytes.subarray(at, at + FILE_PART))) });
    }
    now.sent += bytes.length;
  }

  /// The person no longer wants it there, or it cannot come.
  leave(one, news) {
    const at = this.sending.indexOf(one);
    if (at < 0) return;
    this.sending.splice(at, 1);
    if (one.number) this.send?.({ type: "screen_upload_part", id: one.number, data_base64: "" });
    if (news) one.told(news);
    this.next();
  }

  /// The computer wrote a part, has the whole, or did not take it.
  receive({ id, written, upload_id: kept }) {
    const [now] = this.sending;
    if (!now || now.number !== id) return;
    if (written !== undefined) {
      now.told({ written });
      if (written === now.sent && written < now.file.size) this.parts(now);
      return;
    }
    this.sending.shift();
    now.told(kept ? { kept } : { problem: say`The computer did not take the file.` });
    this.next();
  }
}
