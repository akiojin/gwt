// Issue #7702: xterm 6's CompositionHelper emits an IME commit twice when a
// non-229 keydown finalizes the textarea synchronously and compositionend
// schedules that text again. A stalled GUI thread flushes the pair together,
// so the PTY receives each phrase twice. The keydown commit is the one the
// user confirmed. The later timeout is an echo, except when it carries extra
// characters the keydown send did not include.
//
// The keydown commit can also be short. xterm notes the end of a conversion in
// a timer after each change, and cuts the text there: a key that comes before
// the timer sends "日本" of "日本語", or nothing. The field holds it whole.

export function createTerminalInputCommitGate({ schedule } = {}) {
  const enqueue = typeof schedule === "function"
    ? schedule
    : (fn) => {
        setTimeout(fn, 0);
      };
  // The key that is being pressed. xterm stops the event of a key it takes, so
  // no listener after its own hears of it: the event itself tells when it ends.
  let key = null;
  const inKeydown = () => Boolean(key) && key.eventPhase !== 0;
  // A Space and a capital come in the keypress, before they are in the field.
  let press = null;
  let lastDown = null;
  // A key that is held since before this field had the focus repeats in it.
  let heldFromElsewhere = false;
  let inPaste = false;
  let composing = false;
  let nextId = 1;
  /** @type {{ id: number, text: string, closed: boolean }[]} */
  let pending = [];
  // What xterm has not sent yet of its field: from where, and where the last
  // conversion of it begins. A conversion may start before the one that ended
  // is sent.
  /** @type {{ from: number, last: number } | null} */
  let unsent = null;
  let field = null;
  // How much of the field is with the PTY, while a timer of xterm from before
  // that may still run. It looks what a key before a conversion changed in the
  // field, and sends that part again, or a Backspace once Enter emptied it.
  let sentLength = 0;
  let emptied = false;
  let sends = 0;

  function retireLater(ids) {
    if (ids.length === 0) return;
    const retire = new Set(ids);
    // compositionend's capture listener queues this before xterm queues the
    // echo timeout. The inner turn therefore runs after that echo.
    enqueue(() => {
      enqueue(() => {
        pending = pending.filter((item) => !retire.has(item.id));
      });
    });
  }

  function onCompositionEnd() {
    composing = false;
    const ids = [];
    for (const item of pending) {
      if (!item.closed) {
        item.closed = true;
        ids.push(item.id);
      }
    }
    retireLater(ids);
    // The timer that xterm sets now sends what no key has sent before it.
    const ended = unsent;
    enqueue(() => enqueue(() => sentUpTo(ended)));
  }

  // The conversion that ended is with the PTY, and those before it.
  function sentUpTo(ended) {
    if (!unsent || !ended) return;
    if (unsent === ended) unsent = null;
    else unsent.from = Math.max(unsent.from, unsent.last);
  }

  // Every timer of xterm that saw less of the field is older than this one.
  function noteSent(length) {
    sentLength = length;
    const send = sends += 1;
    enqueue(() => {
      if (sends !== send) return;
      sentLength = 0;
      emptied = false;
    });
  }

  function noteEmptied() {
    emptied = true;
    noteSent(0);
  }

  function unsentPart(text) {
    if (inPaste || !text) return text;
    if (emptied && text === "\x7f" && !inKeydown()) return "";
    const written = String(field?.value ?? "");
    // The field gets this letter after it is sent. A timer must not see it as new.
    if (press?.eventPhase) {
      noteSent(written.length + text.length);
      return text;
    }
    const end = composing && unsent ? unsent.last : written.length;
    const from = end - text.length;
    // A letter that is typed may be the same as the one converted before it.
    if (from < 0 || text !== written.slice(from, end) || (inKeydown() && text === key.key)) return text;
    const part = from < sentLength ? written.slice(sentLength, end) : text;
    noteSent(end);
    return part;
  }

  function wholeCommit(text) {
    if (!unsent) return unsentPart(text);
    const written = String(field?.value ?? "");
    if (!inKeydown()) {
      // What the timer sends ends where a conversion begun since then starts.
      if (text && !composing && text === written.slice(unsent.from)) unsent = null;
      else if (text && composing && text === written.slice(unsent.from, unsent.last)) unsent.from = unsent.last;
      return unsentPart(text);
    }
    // The first data of a key is xterm's cut of the field, wherever its two
    // ends stood, and only then the key itself.
    const waits = written.slice(Math.max(unsent.from, sentLength));
    unsent = null;
    // What is not of the field, or is the key's own letter with nothing left to
    // send before it, is the key itself.
    if (!written.includes(text) || (!waits && text === key.key)) return text;
    noteSent(written.length);
    return waits;
  }

  function attach(target) {
    field = target;
    // xterm 6 registers keydown on the textarea during capture, and it does
    // that inside terminal.open(), before this gate can attach. A second
    // capture listener on the same node therefore runs after the synchronous
    // commit. Capture on the ancestor runs first and arms the commit in time.
    const keydownRoot = target.parentElement || target.parentNode || target;
    const onKeydownCapture = (event) => {
      key = event ?? {};
      heldFromElsewhere = Boolean(key.repeat) && (heldFromElsewhere || key.key !== lastDown?.key);
      lastDown = key;
    };
    const onKeydownBubble = () => {
      key = null;
    };
    const onBlur = () => {
      lastDown = null;
    };
    const onKeypressCapture = (event) => {
      press = event;
    };
    const onPasteCapture = () => {
      inPaste = true;
    };
    const onPasteBubble = () => {
      inPaste = false;
      if (target.value === "") noteEmptied();
    };
    const onCompositionStart = () => {
      composing = true;
      const last = (target.value ?? "").length;
      sentLength = Math.min(sentLength, last);
      unsent = { from: Math.min(unsent?.from ?? last, last), last };
    };
    keydownRoot.addEventListener("keydown", onKeydownCapture, true);
    target.addEventListener("keydown", onKeydownBubble, false);
    target.addEventListener("blur", onBlur);
    keydownRoot.addEventListener("keypress", onKeypressCapture, true);
    target.addEventListener("paste", onPasteCapture, true);
    target.addEventListener("paste", onPasteBubble, false);
    target.addEventListener("compositionstart", onCompositionStart, true);
    target.addEventListener("compositionend", onCompositionEnd, true);
    return () => {
      keydownRoot.removeEventListener("keydown", onKeydownCapture, true);
      target.removeEventListener("keydown", onKeydownBubble, false);
      target.removeEventListener("blur", onBlur);
      keydownRoot.removeEventListener("keypress", onKeypressCapture, true);
      target.removeEventListener("paste", onPasteCapture, true);
      target.removeEventListener("paste", onPasteBubble, false);
      target.removeEventListener("compositionstart", onCompositionStart, true);
      target.removeEventListener("compositionend", onCompositionEnd, true);
    };
  }

  function accept(data) {
    const text = wholeCommit(typeof data === "string" ? data : "");
    // Enter empties the field before it is sent itself.
    if (inKeydown() && field?.value === "") noteEmptied();
    if (inKeydown() && composing && text.length > 0) {
      pending.push({ id: nextId, text, closed: false });
      nextId += 1;
      return { forward: true, data: text };
    }
    const head = pending[0];
    if (
      !inKeydown()
      && !inPaste
      && head?.closed
      && head.text.length > 0
      && text.startsWith(head.text)
    ) {
      pending.shift();
      const suffix = text.slice(head.text.length);
      if (suffix.length === 0) return { forward: false, data: "" };
      return { forward: true, data: suffix };
    }
    return { forward: true, data: text };
  }

  // Whether a key that went down in this field, or a conversion that began in
  // it, is what sends now. xterm sends both a conversion and the letter of a
  // software keyboard (229) from a timer. A key that went down elsewhere and
  // moved the focus here is not typed into it, however long it is held.
  const typing = () => !inPaste && !heldFromElsewhere && (inKeydown() || Boolean(unsent) || lastDown?.keyCode === 229
    || Boolean(press?.eventPhase) && press.key === lastDown?.key);

  return { attach, accept, typing, pasting: () => inPaste };
}

/** What a person typed key by key, as one text. */
export const draftOfKeys = keys => keys.map(typedText).filter(text => text !== null).join("");

// What a person typed or pasted, without the keys that only a running program
// understands. Enter alone is an empty text, and null is nothing to pass on.
export function typedText(data) {
  const pasted = /^\x1b\[200~([\s\S]*)\x1b\[201~$/.exec(data)?.[1];
  if (pasted !== undefined) return pasted.replace(/\r\n?/g, "\n") || null;
  if (data === "\r") return "";
  // eslint-disable-next-line no-control-regex
  return data.startsWith("\x1b") ? null : data.replace(/\r\n?/g, "\n").replace(/[\x00-\x09\x0b-\x1f\x7f]/g, "") || null;
}
