// Issue #7702: an IME commit that lands while the GUI thread was stalled must
// reach the PTY once. xterm 6 finalizes a composition from a non-229 keydown
// and again from compositionend's timeout. These tests drive that sequence
// against the commit gate, then pin the app.js wiring.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createTerminalInputCommitGate, draftOfKeys, typedText } from "../terminal-input-commit.js";

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");

function createTarget() {
  const listeners = [];
  return {
    addEventListener(type, handler, options) {
      const capture = options === true || options?.capture === true;
      listeners.push({ type, handler, capture });
    },
    removeEventListener(type, handler, options) {
      const capture = options === true || options?.capture === true;
      const index = listeners.findIndex(
        (entry) => entry.type === type && entry.handler === handler && entry.capture === capture,
      );
      if (index >= 0) listeners.splice(index, 1);
    },
    dispatch(type, phase, event) {
      const capture = phase === "capture";
      for (const entry of [...listeners]) {
        if (entry.type === type && entry.capture === capture) entry.handler(event);
      }
    },
  };
}

function createHarness() {
  const queue = [];
  const gate = createTerminalInputCommitGate({
    schedule(fn) {
      queue.push(fn);
    },
  });
  const target = createTarget();
  const detach = gate.attach(target);
  return {
    gate,
    target,
    detach,
    flush() {
      const fn = queue.shift();
      if (fn) fn();
    },
  };
}

function beginComposition(harness) {
  harness.target.dispatch("compositionstart", "capture");
}

function keydownCommit(harness, text) {
  harness.target.dispatch("keydown", "capture");
  const settled = harness.gate.accept(text);
  harness.target.dispatch("keydown", "bubble");
  return settled;
}

function endComposition(harness) {
  harness.target.dispatch("compositionend", "capture");
}

test("ascii keydown is forwarded on every press", () => {
  const harness = createHarness();
  harness.target.dispatch("keydown", "capture");
  const first = harness.gate.accept("a");
  const second = harness.gate.accept("a");
  harness.target.dispatch("keydown", "bubble");
  assert.deepEqual(first, { forward: true, data: "a" });
  assert.deepEqual(second, { forward: true, data: "a" });
});

test("ime sync finalize is kept and the compositionend echo is dropped", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  const committed = keydownCommit(harness, phrase);
  endComposition(harness);
  harness.flush();
  const echo = harness.gate.accept(phrase);
  harness.flush();
  assert.deepEqual(committed, { forward: true, data: phrase });
  assert.deepEqual(echo, { forward: false, data: "" });
});

test("a composition that only echoes from the timeout is forwarded once", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  endComposition(harness);
  const committed = harness.gate.accept(phrase);
  assert.deepEqual(committed, { forward: true, data: phrase });
});

test("two different phrases are each forwarded once", () => {
  const harness = createHarness();
  const firstPhrase = "症状は同じです。";
  const secondPhrase = "また、PMの再起動をしましたが、";
  beginComposition(harness);
  const first = keydownCommit(harness, firstPhrase);
  endComposition(harness);
  harness.flush();
  const firstEcho = harness.gate.accept(firstPhrase);
  harness.flush();
  beginComposition(harness);
  const second = keydownCommit(harness, secondPhrase);
  endComposition(harness);
  harness.flush();
  const secondEcho = harness.gate.accept(secondPhrase);
  harness.flush();
  assert.deepEqual(first, { forward: true, data: firstPhrase });
  assert.deepEqual(firstEcho, { forward: false, data: "" });
  assert.deepEqual(second, { forward: true, data: secondPhrase });
  assert.deepEqual(secondEcho, { forward: false, data: "" });
});

test("the same phrase typed twice is forwarded twice", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  const first = keydownCommit(harness, phrase);
  endComposition(harness);
  beginComposition(harness);
  const second = keydownCommit(harness, phrase);
  const firstEcho = harness.gate.accept(phrase);
  endComposition(harness);
  harness.flush();
  const secondEcho = harness.gate.accept(phrase);
  harness.flush();
  assert.deepEqual(first, { forward: true, data: phrase });
  assert.deepEqual(second, { forward: true, data: phrase });
  assert.deepEqual(firstEcho, { forward: false, data: "" });
  assert.deepEqual(secondEcho, { forward: false, data: "" });
});

test("an empty keydown finalize does not drop the later composition text", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  const empty = keydownCommit(harness, "");
  endComposition(harness);
  const committed = harness.gate.accept(phrase);
  assert.deepEqual(empty, { forward: true, data: "" });
  assert.deepEqual(committed, { forward: true, data: phrase });
});

test("a longer echo forwards only the suffix that was not already sent", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  const committed = keydownCommit(harness, phrase);
  endComposition(harness);
  const echo = harness.gate.accept(`${phrase}、`);
  assert.deepEqual(committed, { forward: true, data: phrase });
  assert.deepEqual(echo, { forward: true, data: "、" });
});

test("a paste of the pending echo is forwarded whole", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  keydownCommit(harness, phrase);
  endComposition(harness);
  harness.target.dispatch("paste", "capture");
  const pasted = harness.gate.accept(phrase);
  harness.target.dispatch("paste", "bubble");
  assert.deepEqual(pasted, { forward: true, data: phrase });
});

test("after the echo retires, the same phrase is forwarded again", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  keydownCommit(harness, phrase);
  endComposition(harness);
  harness.flush();
  harness.gate.accept(phrase);
  harness.flush();
  beginComposition(harness);
  endComposition(harness);
  const again = harness.gate.accept(phrase);
  assert.deepEqual(again, { forward: true, data: phrase });
});

test("a new composition's keydown is kept when the previous echo is still queued", () => {
  const harness = createHarness();
  const firstPhrase = "症状は同じです。";
  const secondPhrase = "また、PMの再起動をしましたが、";
  beginComposition(harness);
  keydownCommit(harness, firstPhrase);
  endComposition(harness);
  beginComposition(harness);
  const second = keydownCommit(harness, secondPhrase);
  const firstEcho = harness.gate.accept(firstPhrase);
  assert.deepEqual(second, { forward: true, data: secondPhrase });
  assert.deepEqual(firstEcho, { forward: false, data: "" });
});

test("an echo that does not match the pending head is forwarded and the head stays", () => {
  const harness = createHarness();
  const phrase = "症状は同じです。";
  beginComposition(harness);
  keydownCommit(harness, phrase);
  endComposition(harness);
  const other = harness.gate.accept("別の入力");
  const echo = harness.gate.accept(phrase);
  assert.deepEqual(other, { forward: true, data: "別の入力" });
  assert.deepEqual(echo, { forward: false, data: "" });
});

test("an earlier textarea capture keydown still arms the commit through the parent", () => {
  const parent = createTarget();
  const textarea = createTarget();
  textarea.parentElement = parent;
  const queue = [];
  const gate = createTerminalInputCommitGate({
    schedule(fn) {
      queue.push(fn);
    },
  });
  const phrase = "症状は同じです。";
  let committed = null;
  textarea.addEventListener("keydown", () => {
    committed = gate.accept(phrase);
  }, true);
  gate.attach(textarea);

  textarea.dispatch("compositionstart", "capture");
  parent.dispatch("keydown", "capture");
  textarea.dispatch("keydown", "capture");
  textarea.dispatch("keydown", "bubble");
  textarea.dispatch("compositionend", "capture");
  const scheduleOuter = queue.shift();
  assert.equal(typeof scheduleOuter, "function");
  scheduleOuter();
  const echo = gate.accept(phrase);
  assert.deepEqual(committed, { forward: true, data: phrase });
  assert.deepEqual(echo, { forward: false, data: "" });
});

test("app.js filters terminal input through the commit gate after the readiness gate", () => {
  assert.match(
    appSource,
    /import \{ createTerminalInputCommitGate, draftOfKeys, typedText \} from "\/terminal-input-commit\.js";/,
  );
  const opened = appSource.indexOf("terminal.open(terminalContainer);");
  const attached = appSource.indexOf("commitGate.attach(");
  const onData = appSource.indexOf("terminal.onData((data) =>");
  const readiness = appSource.indexOf("gateTerminalInputForReadiness", onData);
  const accepted = appSource.indexOf("commitGate.accept(", onData);
  const sent = appSource.indexOf('kind: "terminal_input"', onData);
  assert.ok(opened > 0 && attached > opened, "attach the gate after terminal.open()");
  assert.ok(readiness > onData && accepted > readiness && sent > accepted);
});

test("only what a person wrote is taken along from a terminal nobody reads", () => {
  assert.equal(typedText("a"), "a");
  assert.equal(typedText("修正して"), "修正して");
  assert.equal(typedText("\r"), "");
  // Each call of the conversation begins a text of its own, so many keys are one.
  assert.equal(draftOfKeys(["a", "\x1b[D", "\x7f", "b", "修正", "\r"]), "ab修正");
  assert.equal(typedText("\x1b[200~first\r\nsecond\x1b[201~"), "first\nsecond");
  for (const key of ["\x1b[A", "\x1b", "\x03", "\x7f", "\x1b[<0;1;1M"]) assert.equal(typedText(key), null, JSON.stringify(key));
});

test("app.js takes text typed into an ended agent to its conversation before it is sent", () => {
  const onData = appSource.indexOf("terminal.onData((data) =>");
  assert.match(appSource.slice(onData), /if \(!writeInConversation\(windowId, settled\.data\)\) send\(\{ kind: "terminal_input"/);
  assert.match(appSource, /function writeInConversation\(windowId, data\) \{[\s\S]*?HALTED_RUNTIME_STATES\.has\([\s\S]*?openTask\(\{ issue, windowId, draft \}\)/);
  assert.match(appSource, /STOPPED_RUNTIME_STATES = new Set\(\["stopped", "exited", "error", "interrupted"\]\)/);
});

// The part of the shipped xterm that turns conversions into data, in a field
// with the listeners in the order the page has them.
function createField() {
  const source = readFileSync(resolve(here, "../vendor/xterm/xterm.mjs"), "utf8");
  const start = source.lastIndexOf("class{", source.indexOf("compositionstart(){"));
  let end = start;
  for (let depth = 0; ; end += 1) {
    if (source[end] === "{") depth += 1;
    else if (source[end] === "}" && (depth -= 1) === 0) break;
  }
  const Helper = new Function("Yi", `return ${source.slice(start, end + 1)}`)({ DEL: "\x7f" });
  const sent = [], parent = createTarget(), field = Object.assign(createTarget(), { value: "", parentElement: parent });
  const gate = createTerminalInputCommitGate();
  const emit = data => {
    api.typed?.();
    const settled = gate.accept(data);
    if (settled.forward && settled.data) sent.push(settled.data);
  };
  const helper = new Helper(field, { classList: { add() {}, remove() {} } }, null, null, { triggerDataEvent: emit }, null);
  helper.updateCompositionElements = () => {};
  gate.attach(field);
  const api = {
    sent, gate, parent, field,
    idle: () => new Promise(done => setTimeout(done, 5)),
    start() { field.dispatch("compositionstart", "capture"); helper.compositionstart(); this.from = field.value.length; },
    write(text) { field.value = field.value.slice(0, this.from) + text; helper.compositionupdate({ data: text }); },
    end() { field.dispatch("compositionend", "capture"); helper.compositionend(); },
    // A Space and a capital: xterm sends them in the keypress, and then the field has them.
    press(letter) {
      const down = { eventPhase: 1, key: letter }, press = { eventPhase: 1, key: letter };
      parent.dispatch("keydown", "capture", down);
      helper.keydown({ keyCode: 32 });
      field.dispatch("keydown", "bubble", down);
      down.eventPhase = 0;
      parent.dispatch("keypress", "capture", press);
      emit(letter);
      press.eventPhase = 0;
      field.value += letter;
    },
    key(data, keyCode = 13) {
      const event = { eventPhase: 1, key: data, keyCode };
      parent.dispatch("keydown", "capture", event);
      // xterm stops the event of a key it takes: nobody hears of it after that.
      if (helper.keydown({ keyCode }) !== false) { if (keyCode === 13) field.value = ""; emit(data); }
      else field.dispatch("keydown", "bubble", event);
      event.eventPhase = 0;
    },
  };
  return api;
}

// `busy` runs a whole step with no turn for a timer in it, as a page does that
// was too busy to take its events one by one.
const PACES = [["idle", field => field.idle()], ["busy", () => {}]];

for (const [name, turn] of PACES) {
  const convert = async (field, ...steps) => {
    field.start();
    for (const text of steps) { field.write(text); await turn(field); }
    field.end(); await turn(field);
  };

  test(`${name}: a conversion and Enter send the whole line once`, async () => {
    const field = createField();
    await convert(field, "に", "にほ", "日本語");
    field.key("\r"); await field.idle();
    assert.equal(field.sent.join(""), "日本語\r");
  });

  test(`${name}: the same line again, and a letter that repeats, are sent as often as written`, async () => {
    const field = createField();
    for (let line = 0; line < 3; line += 1) { await convert(field, "は", "はは", "ははは"); field.key("\r"); await turn(field); }
    await field.idle();
    assert.equal(field.sent.join(""), "ははは\r".repeat(3));
  });

  test(`${name}: a conversion taken back sends nothing, and a shortened one no more than is left`, async () => {
    const field = createField();
    await convert(field, "に", "日本", "");
    field.key("\r"); await turn(field);
    await convert(field, "日本語", "日本");
    field.key("\r"); await field.idle();
    assert.equal(field.sent.join(""), "\r日本\r");
  });

  test(`${name}: a conversion begun right after another keeps both, in order`, async () => {
    const field = createField();
    await convert(field, "今日は", "今日は");
    await convert(field, "は", "晴れ");
    field.key("\r"); await turn(field);
    await convert(field, "晴れ");
    field.key("\r"); await field.idle();
    assert.equal(field.sent.join(""), "今日は晴れ\r晴れ\r");
  });

  test(`${name}: Enter in the middle of the next conversion sends each text once`, async () => {
    const field = createField();
    await convert(field, "今日は");
    field.start(); field.write("は"); await turn(field); field.write("晴れ"); await turn(field);
    field.key("\r"); field.end(); await field.idle();
    assert.equal(field.sent.join(""), "今日は晴れ\r");
  });

  test(`${name}: a letter typed after a conversion follows it`, async () => {
    const field = createField();
    await convert(field, "に", "日本");
    field.key("a", 65); await field.idle();
    assert.equal(field.sent.join(""), "日本a");
  });
}

// A browser tells of the key that begins a conversion before the conversion.
// xterm then looks in a timer what that key changed in the field.
test("a key right after a conversion on a busy page does not send the conversion again", async () => {
  for (const [data, keyCode] of [["\x7f", 8], ["a", 65], ["\t", 9], ["\x1b[D", 37]]) {
    const field = createField();
    field.key("", 229);
    field.start(); field.write("日"); field.write("日本語"); field.end();
    field.key(data, keyCode); await field.idle();
    assert.equal(field.sent.join(""), `日本語${data}`);
  }
});

// Between the timer of xterm and that of the gate behind it.
test("a letter like the last one converted is not taken for it, whichever timers ran between", () => {
  const { setTimeout: later } = globalThis;
  const timers = [];
  globalThis.setTimeout = run => timers.push(run);
  const run = count => { while (count-- && timers.length) timers.shift()(); };
  try {
    for (let ran = 0; ran < 9; ran += 1) for (const [line, letter] of [["OK", "K"], ["a ", " "]]) {
      timers.length = 0;
      const field = createField();
      field.start(); field.write(line); field.end(); run(ran);
      field.press(letter); field.press(letter); run(99);
      assert.equal(field.sent.join(""), line + letter + letter, `${line} ${ran}`);
      // And one after a conversion that was taken back.
      field.start(); field.write("に"); field.write(""); field.end(); run(ran);
      field.key("a", 65); run(99);
      assert.equal(field.sent.join(""), `${line}${letter}${letter}a`, `${line} back ${ran}`);
    }
  } finally { globalThis.setTimeout = later; }
});

test("a conversion begun again after one taken back is whole, whichever timers ran between", () => {
  const { setTimeout: later } = globalThis;
  const timers = [];
  globalThis.setTimeout = run => timers.push(run);
  const run = count => { while (count-- && timers.length) timers.shift()(); };
  try {
    for (let before = 0; before < 5; before += 1) for (let after = 0; after < 5; after += 1) {
      timers.length = 0;
      const field = createField();
      field.start(); field.write("に"); field.write(""); field.end(); run(before);
      field.start(); field.write("日本語"); field.end(); run(after);
      field.key("\r"); run(99);
      assert.equal(field.sent.join(""), "日本語\r", `${before} ${after}`);
    }
  } finally { globalThis.setTimeout = later; }
});

test("the next line is whole after a key that xterm took, whatever the timers do", async () => {
  const field = createField();
  for (const line of ["日本語", "日本語", "はは"]) {
    field.key("", 229);
    field.start(); field.write(line); field.end();
    field.key("\r");
  }
  field.key("", 229);
  field.start(); field.write("はは"); field.end();
  await field.idle();
  assert.equal(field.sent.join(""), "日本語\r日本語\rはは\rはは");
});

test("only a key that went down in the terminal is typed into it", () => {
  const field = createField(), typed = [];
  field.typed = () => typed.push(field.gate.typing());
  field.typed();
  field.key("a", 65);
  field.press("K");
  // A key that went down elsewhere moved the focus here: only its keypress comes.
  const press = { eventPhase: 1, key: "c" };
  field.parent.dispatch("keypress", "capture", press);
  field.typed();
  press.eventPhase = 0;
  field.typed();
  assert.deepEqual(typed, [false, true, true, false, false]);
});

test("what a conversion or a software keyboard sends from a timer is typed too", async () => {
  const field = createField(), typed = [];
  field.typed = () => typed.push(field.gate.typing());
  field.start();
  field.write("いいえ");
  field.end();
  await field.idle();
  field.key("\r");
  assert.deepEqual([field.sent, typed], [["いいえ", "\r"], [true, true]]);
  await field.idle();
  field.typed();
  field.parent.dispatch("keydown", "capture", { eventPhase: 0, key: "Unidentified", keyCode: 229 });
  field.typed();
  field.field.dispatch("paste", "capture");
  field.typed();
  field.field.dispatch("paste", "bubble");
  assert.deepEqual(typed.slice(2), [false, true, false]);
});

test("a key of before the focus went elsewhere is no key of this terminal", () => {
  const { gate, parent, field } = createField();
  const down = (key, repeat) => parent.dispatch("keydown", "capture", { eventPhase: 1, key, repeat });
  down("Enter", false);
  field.dispatch("blur", "bubble");
  down("Enter", true);
  assert.equal(gate.typing(), false);
});

test("a key that is held while the terminal opens is not typed into it", () => {
  const { gate, parent } = createField();
  const down = (key, repeat) => {
    const event = { eventPhase: 1, key, repeat };
    parent.dispatch("keydown", "capture", event);
    const typing = gate.typing();
    event.eventPhase = 0;
    return typing;
  };
  // Enter started the agent, and repeats in its terminal: it answers nothing there.
  assert.deepEqual([down("Enter", true), down("Enter", true)], [false, false]);
  assert.deepEqual([down("a", false), down("a", true), down("Enter", false)], [true, true, true]);
});

// The field gets such a letter after it is sent, and the timer of the key that
// began the conversion then finds it there.
test("a Space or a capital right after a conversion on a busy page is sent once", async () => {
  for (const [line, letter] of [["日本語", " "], ["OK", "K"], ["OK", "A"]]) {
    const field = createField();
    field.key("", 229);
    field.start(); field.write(line); field.end();
    field.press(letter); field.press(letter); await field.idle();
    assert.equal(field.sent.join(""), line + letter + letter);
  }
});

test("a conversion taken back after a letter sends that letter no second time", async () => {
  const field = createField();
  field.press("K");
  field.start(); field.write(""); field.end();
  field.key("b", 66); await field.idle();
  assert.equal(field.sent.join(""), "Kb");
});
