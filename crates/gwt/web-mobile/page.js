// The phone's page (Issue #6476): pair once by the code of each computer, then
// connect to one of them whenever it is opened.

import { LinkFailure, connect, createDeviceKey, readPairingCode, returning } from "./link.js";
import {
  addComputer, endComputer, endedOf, forgetAsked, forgetComputer, loadAsked, loadComputers, nameComputer, placeOf, saveAsked, useComputer,
} from "./store.js";
import { readPicture, scan } from "./camera.js";
import { Asks, ProjectScreen, timeLabel, wordsFor } from "./project.js";

const root = document.getElementById("page");
/// Tries in a row before the person is asked, and the pause before each.
const RETRY_MS = [0, 2_000, 5_000];

/// How long the last screens of a lost connection stay while it comes back.
const HOLD_MS = 8_000;

let attempt = null;
let session = null;
// The connected screens. They outlive a connection that comes back at once.
let shown = null;
// What the person typed and has not sent, for as long as the page is open.
const kept = new Map();
// Every computer this phone was allowed on, once the storage told them. Each
// has its own key: nothing of one is ever used for another.
let computers = null;
// The one of them the person chose, or `null` while they choose.
let remembered = null;
// Why one could not be reached, for as long as the page is open.
const troubles = new Map();
// Whether this is the newest page, asked each time gwt is looked at.
let newest = Promise.resolve();

function element(name, properties = {}, ...children) {
  const node = Object.assign(document.createElement(name), properties);
  node.append(...children);
  return node;
}

// Drawn, because a phone's font has no sign that looks like these.
const DRAWINGS = {
  qr: "M3 3h8v8H3zm2 2v4h4V5zm1 1h2v2H6zM13 3h8v8h-8zm2 2v4h4V5zm1 1h2v2h-2zM3 13h8v8H3zm2 2v4h4v-4zm1 1h2v2H6zM13 13h2v2h-2zM17 13h4v2h-2v2h-2zM15 15h2v2h-2zM13 17h2v4h-2zM19 17h2v2h-2zM17 19h2v2h-2z",
  paste: "M9 2h6v2h4v18H5V4h4zm2 2v2h2V4zM7 6v14h10V6h-2v2H9V6zM9 11h6v2H9zM9 15h4v2H9z",
  computer: "M4 4h16v12H4zm2 2v8h12V6zM2 18h20v2H2z",
  edit: "M4 16.5V20h3.5L18 9.5 14.5 6zM16 4.5L17.5 3 21 6.5 19.5 8z",
};

function drawing(name) {
  const [svg, path] = ["svg", "path"].map(part => document.createElementNS("http://www.w3.org/2000/svg", part));
  svg.setAttribute("viewBox", "0 0 24 24");
  path.setAttribute("fill", "currentColor");
  path.setAttribute("fill-rule", "evenodd");
  path.setAttribute("d", DRAWINGS[name]);
  svg.append(path);
  return svg;
}

/// What stands in the sign of a screen: a drawing, or three dots that move
/// while gwt works or waits.
function sign(mark) {
  if (mark === "…") return [1, 2, 3].map(() => element("i"));
  return [DRAWINGS[mark] ? drawing(mark) : mark];
}

/// One message with what to do about it. `actions` are [label, act, quiet].
function screen({ tone = "", mark, title, text = [], checks = [], tips = [], steps = [], actions = [] }) {
  const lines = [].concat(text).map(line => element("p", {}, line));
  const body = [
    element("span", { className: `mark ${tone}`, ariaHidden: "true" }, ...sign(mark)),
    element("h1", { tabIndex: -1 }, title),
    ...lines,
  ];
  if (steps.length) {
    body.push(element("ol", { className: "steps" }, ...steps.map(step => element("li", {}, step))));
  }
  // What to do comes before the details, which may need a scroll.
  if (tips.length) {
    body.push(element("h2", {}, "What to try"));
    body.push(element("ul", { className: "tips" }, ...tips.map(tip => element("li", {}, tip))));
  }
  if (checks.length) {
    const rows = checks.map(([state, name, detail]) =>
      element(
        "li",
        { className: state },
        element("i", { ariaHidden: "true" }),
        element("b", {}, name),
        element("span", {}, detail),
      ),
    );
    body.push(element("ul", { className: "checks" }, ...rows));
  }
  put(element("main", { className: "message" }, ...body), actions);
}

/// A whole screen that is not of a computer. `actions` are [label, act, quiet].
function put(main, actions) {
  const buttons = actions.map(([label, act, quiet]) => {
    const button = element("button", { type: "button", className: quiet ? "quiet" : "primary" }, label);
    button.onclick = act;
    return button;
  });
  settle();
  clear();
  root.replaceChildren(
    element("header", { className: "brand" }, "gwt"),
    main,
    element("footer", { className: "actions" }, ...buttons),
  );
  root.querySelector("h1").focus({ preventScroll: true });
}

/// The keyboard goes away with the field it was open for. iOS otherwise leaves
/// the page moved, and a press then lands beside the button that is seen.
function settle() {
  if (document.activeElement !== document.body) document.activeElement?.blur();
  scrollTo(0, 0);
}
visualViewport?.addEventListener("resize", () => {
  const typing = document.activeElement?.matches("input, textarea");
  // The page ends where the keyboard begins, so that a phone has no reason to
  // move it. A page that is only drawn larger keeps its height.
  const keyboard = typing && visualViewport.scale < 1.05 && innerHeight - visualViewport.height > 80;
  root.classList.toggle("keyboard", Boolean(keyboard));
  root.style.height = keyboard ? `${visualViewport.height}px` : "";
  if (keyboard || !document.activeElement?.matches("input, select, textarea")) scrollTo(0, 0);
  if (!shown) return;
  shown.view.uncovered = keyboard ? uncovered : null;
  shown.view.resize();
});

/// Look at the page as it is without the keyboard, which nobody sees.
function uncovered(look) {
  const { height } = root.style;
  root.classList.remove("keyboard");
  root.style.height = "";
  try {
    return look();
  } finally {
    root.classList.add("keyboard");
    root.style.height = height;
  }
}

function stop() {
  attempt?.abort();
  attempt = null;
  if (session) {
    session.connection.onEnd = session.connection.onEvent = session.connection.onAway = () => {};
    session.connection.close();
    shown?.asks.end();
    session = null;
  }
}

/// Nothing of the computer stays once another screen is up.
function clear() {
  shown?.view.dispose();
  shown = null;
}

/// The last screens of a connection that is away: they can be read, and words
/// can be written, but nothing is sent until the computer is there again.
function away(is) {
  if (!shown || shown.away === is) return;
  shown.away = shown.view.away = is;
  shown.since = Date.now();
  shown.project.node.classList.toggle("away", is);
  shown.notice.hidden = !is;
}

/// How long the last screens may still stay, from when nothing arrived any
/// more. That is before the connection ended.
const heldFor = () => (shown ? HOLD_MS - (Date.now() - shown.since) : 0);

const isApple = () =>
  /iPhone|iPad|iPod/.test(navigator.userAgent) ||
  (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
const isInstalled = () =>
  navigator.standalone === true || matchMedia("(display-mode: standalone)").matches;

async function phoneName() {
  if (/iPad/.test(navigator.userAgent)) return "iPad";
  if (isApple()) return navigator.maxTouchPoints > 1 && !/iPhone/.test(navigator.userAgent) ? "iPad" : "iPhone";
  const { model } =
    (await navigator.userAgentData?.getHighEntropyValues?.(["model"]).catch(() => null)) ?? {};
  return model?.trim() || (/Android/.test(navigator.userAgent) ? "Android phone" : "Phone");
}

function askToInstall() {
  screen({
    mark: "+",
    title: "Add gwt to your Home Screen",
    text: "On iPhone and iPad, gwt connects from its Home Screen icon. In a browser tab, the pairing is erased after 7 days without use.",
    steps: ["Tap the Share button", "Choose “Add to Home Screen”", "Open gwt from your Home Screen"],
  });
}

const samePlace = (a, b) => placeOf(a) === placeOf(b);
const sameComputer = (a, b) => a.hostId === b.hostId && a.hostFingerprint === b.hostFingerprint;
const nameOf = computer => computer?.label || computer?.hostName || "Your computer";
const fullNameOf = computer => [nameOf(computer), computer.projectName && `(${computer.projectName})`].filter(Boolean).join(" ");
const isOver = ({ ended, expiresAt }) => Boolean(ended) || Date.now() >= expiresAt * 1000;

/// The computer changed or is new. The list holds each place once.
function keep(computer) {
  computers = [...(computers ?? []).filter(other => !samePlace(other, computer)), computer];
  if (remembered && samePlace(remembered, computer)) remembered = computer;
  return computer;
}

/// A reload, such as for a newer page, comes back to the computer in use. The
/// browser may refuse to keep this.
function use(computer) {
  remembered = computer;
  try {
    if (computer) sessionStorage.setItem("computer", placeOf(computer));
    else sessionStorage.removeItem("computer");
  } catch {}
}

function inUse() {
  try {
    return sessionStorage.getItem("computer");
  } catch {
    return null;
  }
}

/// Stay on this screen, whatever the person does in other apps meanwhile.
function hold() {
  stop();
  attempt = new AbortController();
}

/// Where the page opens: the one computer it knows, or the choice between them.
async function begin() {
  const control = (attempt = new AbortController());
  let asked;
  try {
    asked = await loadAsked();
    computers ??= await loadComputers();
  } catch {
    return control.signal.aborted ? undefined : explain(new LinkFailure("page"));
  }
  if (control.signal.aborted) return;
  if (asked) return comeBack(asked);
  if (!computers.length) return isApple() && !isInstalled() ? askToInstall() : askToScan();
  const place = inUse();
  const chosen = computers.length === 1 ? computers[0] : computers.find(computer => placeOf(computer) === place);
  if (!chosen) return showComputers();
  use(chosen);
  resume();
}

const PAIRED_MS = 90 * 24 * 60 * 60 * 1_000;
const TROUBLES = {
  computer: "Did not answer",
  direct: "No direct connection",
  invalid: "Could not be trusted",
};

/// When the person added it, which tells computers of one name apart.
const addedAt = ({ expiresAt }) => `Added ${timeLabel(expiresAt * 1000 - PAIRED_MS)}`;
const hasTwin = computer => computers.some(other => nameOf(other) === nameOf(computer) && !sameComputer(other, computer));

/// One line about a computer, and the mark before it.
function stateOf(computer) {
  const added = hasTwin(computer) ? ` · ${addedAt(computer)}` : "";
  if (isOver(computer)) return ["ended", `Access has ended. Scan a new code.${added}`];
  const trouble = troubles.get(placeOf(computer));
  if (trouble) return ["trouble", `${TROUBLES[trouble.kind]} · ${timeLabel(trouble.at)}${added}`];
  const { lastUsedAt } = computer;
  return ["", added || !lastUsedAt ? addedAt(computer) : `Last used ${timeLabel(lastUsedAt)}`];
}

/// Every computer of this phone. Only one is connected at a time, and none
/// while the person chooses: what is on the screen is what is connected.
function showComputers() {
  stop();
  use(null);
  drawComputers();
  const list = root.querySelector("main");
  const before = JSON.stringify(computers);
  // Another tab may have added or removed one. Without an answer of the
  // storage the list stays as it is.
  loadComputers().then(stored => {
    if (root.querySelector("main") !== list || JSON.stringify(computers) !== before) return;
    const same = JSON.stringify(sortedOf(stored)) === JSON.stringify(sortedOf(computers));
    computers = stored;
    if (!stored.length) askToScan();
    else if (!same) drawComputers();
  }, () => {});
}

const looks = computer => `${nameOf(computer)}\n${computer.projectName ?? ""}\n${placeOf(computer)}`;
const sortedOf = list => [...list].sort((a, b) => looks(a).localeCompare(looks(b), undefined, { numeric: true }));

function drawComputers() {
  const rows = sortedOf(computers).map(computer => {
    const name = nameOf(computer);
    const [state, words] = stateOf(computer);
    const open = element(
      "button",
      { type: "button", className: "open" },
      element("span", { className: "mark", ariaHidden: "true" }, drawing("computer")),
      element("b", {}, name),
      ...(computer.projectName ? [element("span", {}, computer.projectName)] : []),
      element("small", { className: state }, words),
    );
    open.onclick = () => {
      use(computer);
      resume();
    };
    const edit = element("button", { type: "button", className: "edit quiet", ariaLabel: `Edit ${fullNameOf(computer)}` }, drawing("edit"));
    edit.onclick = () => editComputer(computer);
    return element("li", {}, open, edit);
  });
  put(
    element("main", { className: "computers" }, element("h1", { tabIndex: -1 }, "Your computers"), element("ul", {}, ...rows)),
    [["Add a computer", askToScan]],
  );
}

function editComputer(computer) {
  hold();
  const name = nameOf(computer);
  const field = element("input", { type: "text", ariaLabel: "Name", value: name, maxLength: 64, autocomplete: "off", spellcheck: false });
  const save = () => {
    const written = field.value.trim();
    // The name is the computer's, whichever of its projects it was given at.
    for (const each of computers.filter(other => sameComputer(other, computer))) {
      const label = written && written !== each.hostName ? written : undefined;
      nameComputer(keep({ ...each, label }), label).catch(() => {});
    }
    showComputers();
  };
  field.onkeydown = event => event.key === "Enter" && !event.isComposing && save();
  screen({
    mark: "computer",
    title: `Name of ${name}`,
    text: "Only this phone uses this name. Nothing changes on the computer.",
    actions: [
      ["Save", save],
      ["Remove from this phone", () => askToRemove(computer), true],
      ["Back", showComputers, true],
    ],
  });
  root.querySelector("main").append(field);
}

function askToRemove(computer) {
  hold();
  const { signal } = attempt;
  screen({
    tone: "warn",
    mark: "!",
    title: `Remove ${fullNameOf(computer)} from this phone?`,
    text: [
      "To connect to it again, you scan a new code.",
      ...(isOver(computer)
        ? []
        : ["The computer still lists this phone. To end its access there too, open Settings in gwt on that computer, find Phone connection and choose End access."]),
    ],
    actions: [
      ["Remove", async () => {
        try {
          await forgetComputer(computer);
        } catch {
          return signal.aborted ? undefined : explain(new LinkFailure("page"));
        }
        computers = computers.filter(other => !samePlace(other, computer));
        kept.delete(placeOf(computer));
        troubles.delete(placeOf(computer));
        // The storage can be slow, and the person somewhere else by now.
        if (signal.aborted) return;
        if (computers.length) showComputers();
        else askToScan();
      }],
      ["Keep", showComputers, true],
    ],
  });
}

/// The way back to the list, for a screen that could be about another computer.
const toComputers = () => (computers?.length ? [["Your computers", showComputers, true]] : []);

function askToScan() {
  hold();
  use(null);
  forgetAsked().catch(() => {});
  screen({
    mark: "qr",
    title: "Scan the code on your computer",
    text: "In gwt on your computer, open Settings, find Phone connection and choose Show QR code.",
    actions: [
      ["Scan with the camera", openCamera],
      ["Paste the code instead", openPaste, true],
      ...toComputers(),
    ],
  });
}

const isCode = text => String(text).trim().startsWith("gwt1:");

async function openCamera() {
  stop();
  const control = (attempt = new AbortController());
  const video = element("video", { playsInline: true, muted: true });
  const cancel = element("button", { type: "button", className: "quiet" }, "Cancel");
  cancel.onclick = askToScan;
  root.replaceChildren(
    element("main", { className: "camera" }, video, element("p", {}, "Point the camera at the code")),
    element("footer", { className: "actions" }, cancel),
  );
  try {
    const text = await scan(video, isCode, control.signal);
    await pairWith(text);
  } catch (error) {
    if (control.signal.aborted) return;
    screen({
      tone: "warn",
      mark: "!",
      title: "The camera is not available",
      text: "gwt could not use the camera on this phone.",
      tips: ["Allow the camera for gwt in your phone’s settings", "Then come back and scan again"],
      actions: [
        ["Try again", openCamera],
        ["Paste the code instead", openPaste, true],
      ],
    });
  }
}

function openPaste() {
  // Fetching the code means leaving for another app, and coming back must not
  // start a connection over this screen.
  hold();
  const field = element("textarea", {
    rows: 5,
    ariaLabel: "Code from your computer",
    placeholder: "gwt1:…",
    autocapitalize: "off",
    autocomplete: "off",
    spellcheck: false,
  });
  screen({
    mark: "paste",
    title: "Paste the code",
    text: "On your computer, choose Copy code under the QR code and send it to this phone. It works once, for a few minutes, so do not share it with anyone.",
    actions: [
      ["Connect", () => field.value.trim() && pairWith(field.value)],
      ["Choose a picture of the code", choosePicture, true],
      ["Back", askToScan, true],
    ],
  });
  root.querySelector("main").append(field);
}

/// For a computer that is only on this phone's own screen: its code cannot be
/// photographed, but a screenshot of it can be read.
function choosePicture() {
  const picker = element("input", { type: "file", accept: "image/*" });
  picker.onchange = async () => {
    const [file] = picker.files;
    if (!file) return;
    const text = await readPicture(file, isCode).catch(() => null);
    if (text) return pairWith(text);
    screen({
      tone: "warn",
      mark: "!",
      title: "No gwt code in this picture",
      text: "Choose a sharp picture that shows the whole code.",
      actions: [
        ["Choose another picture", choosePicture],
        ["Back", openPaste, true],
      ],
    });
  };
  picker.click();
}

/// The person decides on the computer, by the number both screens show.
function showNumber(code) {
  screen({
    tone: "run",
    mark: "…",
    title: "Allow this phone on your computer",
    text: [
      "gwt on your computer now shows this phone. Allow it only if both show the same number.",
      "If you need this phone for that, leave this page and come back once you have allowed it.",
    ],
    checks: [
      ["done", "Code", "Read"],
      ["done", "Your computer", "Answered"],
      ["now", "Number on both screens", `${code.slice(0, 3)} ${code.slice(3)}`],
    ],
    actions: [["Cancel", askToScan, true]],
  });
}

/// The connection broke before the person's answer. Ask the computer again
/// until it lets this phone in, refuses it, or the code's time is over.
async function comeBack(asked) {
  stop();
  const control = (attempt = new AbortController());
  showNumber(asked.code);
  let failure;
  // At least once: the answer may have come just before the time was over.
  do {
    // A page that was stopped lost its half-made connection: start afresh.
    const turn = new AbortController();
    const again = () => document.visibilityState === "visible" && turn.abort();
    document.addEventListener("visibilitychange", again);
    control.signal.addEventListener("abort", () => turn.abort(), { once: true });
    try {
      const computer = returning(asked.computer, asked.deviceId);
      const { connection } = await connect(computer, { signal: turn.signal });
      if (control.signal.aborted) return connection.close();
      const paired = keep(await known(computer));
      await addComputer(paired);
      await forgetAsked().catch(() => {});
      return await enter(paired, connection, control);
    } catch (error) {
      if (control.signal.aborted) return;
      failure = error;
      if (["ended", "invalid"].includes(error?.kind)) break;
      if (!turn.signal.aborted) await new Promise(resolve => setTimeout(resolve, 1_000));
    } finally {
      document.removeEventListener("visibilitychange", again);
    }
    if (control.signal.aborted) return;
  } while (Date.now() < asked.until * 1000);
  // Only GitHub's or the computer's own word ends it. Otherwise the person may
  // have allowed this phone, and it tries again when they ask.
  if (!["ended", "invalid"].includes(failure?.kind)) return explain(failure);
  await forgetAsked().catch(() => {});
  explain(failure.kind === "invalid" ? failure : new LinkFailure("declined"), true);
}

/// A computer that is added again keeps the name the person gave it.
async function known(computer) {
  computers ??= await loadComputers().catch(() => null);
  const { projectName } = computers?.find(other => samePlace(other, computer)) ?? {};
  const { label } = computers?.find(other => other.label && sameComputer(other, computer)) ?? {};
  troubles.delete(placeOf(computer));
  return { ...computer, ...(label && { label }), ...(projectName && { projectName }) };
}

async function pairWith(text) {
  stop();
  use(null);
  // `pairs`: a code that works once is being used.
  const control = (attempt = Object.assign(new AbortController(), { pairs: true }));
  let computer;
  let asked = null;
  try {
    computer = { ...readPairingCode(text), key: await createDeviceKey(), name: await phoneName() };
    const progress = (step, code, back) => {
      if (control.signal.aborted) return;
      if (step === "approve") {
        const { secret: _spent, ...known } = computer;
        asked = { computer: known, code, ...back };
        // The phone may even forget this page while it is not in front.
        saveAsked(asked).catch(() => {});
        return showNumber(code);
      }
      screen({
        tone: "run",
        mark: "…",
        title: "Connecting to your computer",
        text: "Keep this page open.",
        checks: [
          ["done", "Code", "Read"],
          [step === "finding" ? "now" : "done", "Your computer", step === "finding" ? "Waiting for it to answer" : "Answered"],
        ],
        actions: [["Cancel", askToScan, true]],
      });
    };
    progress("finding");
    const { connection, deviceId, expiresAt } = await connect(computer, {
      signal: control.signal,
      onStage: progress,
    });
    const { secret: _spent, ...lasting } = computer;
    const paired = keep(await known({ ...lasting, deviceId, expiresAt }));
    await addComputer(paired);
    await forgetAsked().catch(() => {});
    await enter(paired, connection, control);
  } catch (error) {
    if (control.signal.aborted) return;
    // Everything but a refusal leaves the person's answer open.
    if (asked && !["declined", "invalid"].includes(error?.kind)) return comeBack(asked);
    if (asked) await forgetAsked().catch(() => {});
    explain(error, true);
  }
}

/// Start again on a newer page, if there is one. A phone keeps files for minutes
/// and an open page for days, so each page is published in a folder of its own
/// name and asks the one file that never moves. Nothing the phone stored
/// changes, and without an answer this page simply goes on.
async function renew() {
  const mine = /^\/([0-9a-f]{12})\/page\.js$/.exec(new URL(import.meta.url).pathname)?.[1];
  if (!mine) return;
  try {
    const response = await fetch(location.pathname, { cache: "reload", signal: AbortSignal.timeout(2_500) });
    const next = response.ok && /src="([0-9a-f]{12})\/page\.js"/.exec(await response.text())?.[1];
    // Once for each newer page, however slowly it spreads.
    if (!next || next === mine || sessionStorage.getItem("renewed") === next) return;
    if (session || attempt?.pairs) return;
    sessionStorage.setItem("renewed", next);
    location.reload();
    await new Promise(() => {});
  } catch {}
}

/// Connect to the computer the person chose. A press on "Try again" shows at
/// once that it was taken, and needs no word from the phone's storage: iOS can
/// leave a page waiting for that after it changed networks.
///
/// The screens of the connection that was lost stay for a moment, as most come
/// back at once. They go when it takes longer or cannot be.
async function resume(tries = RETRY_MS) {
  stop();
  const computer = remembered;
  if (isOver(computer)) return explain(new LinkFailure("ended"));
  const control = (attempt = new AbortController());
  let step = "finding";
  away(true);
  let held = heldFor() > 0;
  let hold;
  const wait = () => {
    // The page may have been put away meanwhile, which starts the time again.
    const left = heldFor();
    if (left > 0) return (hold = setTimeout(wait, left));
    held = false;
    if (attempt === control && !control.signal.aborted && !session) progress(step);
  };
  if (held) wait();
  control.signal.addEventListener("abort", () => clearTimeout(hold), { once: true });
  const progress = now => {
    step = now;
    if (held || control.signal.aborted) return;
    screen({
      tone: "run",
      mark: "…",
      title: `Connecting to ${computer.label || computer.hostName || "your computer"}`,
      text: "No code needed. This takes a few seconds.",
      checks: [
        [step === "finding" ? "now" : "done", "Your computer", step === "finding" ? "Waiting for it to answer" : "Answered"],
        [step === "finding" ? "next" : "now", "Direct connection", step === "finding" ? "Starts after the answer" : "Connecting"],
      ],
      actions: [["Cancel", showComputers, true]],
    });
  };
  progress("finding");
  await newest;
  if (control.signal.aborted) return;
  let failure;
  for (const wait of tries) {
    try {
      if (wait) await new Promise(resolve => setTimeout(resolve, wait));
      control.signal.throwIfAborted();
      const { connection } = await connect(computer, { signal: control.signal, onStage: progress });
      clearTimeout(hold);
      return await enter(computer, connection, control);
    } catch (error) {
      if (control.signal.aborted) return;
      failure = error;
      // Trying again cannot change these.
      if (["ended", "computer", "invalid"].includes(error.kind)) break;
    }
  }
  explain(failure);
}

/// Show the project of an open connection. What fails here is this page's own
/// fault: connecting again would not help, and nothing is wrong with the pairing.
async function enter(computer, connection, control) {
  try {
    const { TerminalScreen } = await import("./terminal.js");
    // The person may have chosen another computer meanwhile.
    if (control.signal.aborted) return connection.close();
    present(computer, connection, TerminalScreen);
  } catch {
    connection.onEnd = () => {};
    connection.close();
    if (!control.signal.aborted) explain(new LinkFailure("page"));
  }
}

function present(computer, connection, TerminalScreen) {
  use(computer);
  troubles.delete(placeOf(computer));
  const words = wordsFor(kept, placeOf(computer));
  const remember = change => {
    computer = keep({ ...computer, ...change });
    useComputer(computer, change).catch(() => {});
    shown?.project.named(nameOf(computer), [computer.projectName, hasTwin(computer) && addedAt(computer)].filter(Boolean).join(" · "));
  };
  const asks = new Asks(frame => connection.send(frame));
  if (shown) {
    shown.asks = asks;
    shown.view.follows(connection);
  } else {
    shown = build(TerminalScreen, connection, asks, words);
  }
  const { project, view } = shown;
  // What is seen is old until all of it came again.
  const came = new Set();
  let old = shown.away;
  let silent = false;
  const judge = () => {
    if (session?.connection !== connection) return;
    if (came.has("workspace") && (!view.shown || came.has(view.shown)) && (!project.view || came.has("project"))) old = false;
    away(silent || old);
  };
  const arrived = event => {
    if (event.kind === "workspace_state") came.add("workspace");
    if (event.kind === "terminal_snapshot") came.add(event.id);
    if (event.kind === "mobile_project") came.add("project");
    judge();
  };
  // A computer that is there again may have nothing to send for a part of it.
  const drop = () => {
    if (session?.connection !== connection || !old) return;
    const left = heldFor();
    if (left > 0) return setTimeout(drop, left);
    if (!came.has("project")) project.forget();
    view.forget(came);
    old = false;
    judge();
  };
  session = { connection };
  attempt = null;
  remember({ lastUsedAt: Date.now() });
  connection.onEvent = event => {
    if (event.kind === "mobile_project") {
      project.receive(event);
      return arrived(event);
    }
    if (event.kind === "mobile_ask_result") return asks.receive(event);
    if (event.kind === "computer") {
      const hostName = typeof event.name === "string" && event.name.slice(0, 64);
      if (hostName && hostName !== computer.hostName) remember({ hostName });
      return;
    }
    view.receive(event);
    arrived(event);
    const title = event.kind === "workspace_state" && event.workspace.tabs[0]?.title;
    const projectName = typeof title === "string" && title.slice(0, 128);
    if (projectName && projectName !== computer.projectName) remember({ projectName });
  };
  connection.onAway = is => {
    silent = is;
    judge();
  };
  connection.onEnd = () => {
    session = null;
    away(true);
    asks.end();
    // A phone in a pocket reconnects when it is looked at again.
    if (document.visibilityState === "visible") resume();
  };
  connection.start();
  connection.send({ type: "project_open" });
  drop();
}

function build(TerminalScreen, connection, asks, words) {
  const notice = element("p", { className: "notice", role: "status", hidden: true },
    element("i", { ariaHidden: "true" }), "Reconnecting. This may be old.");
  const project = new ProjectScreen(element, {
    ask: ask => shown.asks.ask(ask),
    openTerminal: window => {
      if (!shown) return;
      if (!window) return shown.view.resize();
      shown.view.show(window);
      shown.view.use();
    },
    leave: showComputers,
    kept: words,
  });
  // While the computer is away, only what stays on this phone can be pressed.
  for (const kind of ["click", "submit"]) {
    project.node.addEventListener(kind, event => {
      if (!shown?.away || event.target.closest(".tabs, .back") || (kind === "click" && !event.target.closest("button"))) return;
      event.preventDefault();
      event.stopPropagation();
    }, true);
  }
  project.node.append(notice);
  root.replaceChildren(project.node);
  const view = new TerminalScreen(project.terminal, connection, element, words);
  project.head.append(view.choose);
  return { project, view, asks, notice, away: false };
}

const FAILURES = {
  offline: {
    title: "This phone is offline",
    text: "Connect to Wi-Fi or mobile data, then try again.",
  },
  github: {
    title: "GitHub cannot be reached",
    text: "This phone and your computer find each other through GitHub. A connection that is already open keeps working.",
    tips: ["Check that this phone can open github.com", "Try again in a few minutes"],
  },
  computer: {
    title: name => `${name} did not answer`,
    text: "GitHub is reachable, but gwt on your computer did not reply.",
    checks: [
      ["done", "This phone", "Online"],
      ["failed", "Your computer", "No answer"],
    ],
    tips: [
      "Check that your computer is on and not asleep",
      "Check that gwt is running and Phone connection is on",
      "Check that the date and time are set automatically on both",
    ],
  },
  direct: {
    title: "These networks do not allow a direct connection",
    text: "Your computer answered, but this phone could not reach it. gwt never sends your screen through another place.",
    tips: ["Use the same Wi-Fi as your computer", "Or switch between Wi-Fi and mobile data"],
    // Each side's kinds of address, which tell why; never an address itself.
    checks: ({ phone, computer } = {}) => [
      ["done", "This phone", phone || "Online"],
      ["done", "Your computer", computer ? `Answered, ${computer}` : "Answered"],
      ["failed", "Direct connection", "Blocked"],
    ],
  },
  expired: {
    title: "This code has expired",
    text: "On your computer, choose New code, then scan it.",
    scan: true,
  },
  declined: {
    title: "Not allowed on your computer",
    text: "The phone was declined or the time ran out. To connect, show a new code on your computer and scan it.",
    scan: true,
  },
  invalid: {
    title: "gwt could not trust the answer",
    text: "What arrived did not match the computer you paired, so nothing was sent to it.",
    tips: ["Show a new code on your computer and scan it", "Update gwt on your computer"],
    scan: true,
  },
  page: {
    title: "gwt could not open on this phone",
    text: "This is a problem with this page, not with your computer.",
    tips: ["Open gwt again in a few minutes"],
  },
  ended: {
    title: name => (name === "Your computer" ? "This phone’s access has ended" : `This phone’s access to ${name} has ended`),
    text: "It was turned off on your computer, or 90 days have passed. To use it again, scan a new code.",
    scan: true,
  },
};

function explain(error, pairing = false) {
  hold();
  // Only a check that failed may say that the computer cannot be trusted.
  const known = FAILURES[error?.kind] ?? FAILURES.page;
  // GitHub refusing a code just read means that the code is no longer good.
  const failure = pairing && error?.kind === "ended" ? FAILURES.expired : known;
  const computer = remembered;
  if (computer && failure === FAILURES.ended) {
    // Only this one: the others know nothing of it.
    keep(endedOf(computer));
    endComputer(computer).catch(() => {});
  } else if (computer && TROUBLES[error?.kind]) {
    troubles.set(placeOf(computer), { kind: error.kind, at: Date.now() });
  }
  const { scan: rescan, ...shown } = failure;
  if (typeof shown.title === "function") shown.title = shown.title(nameOf(computer));
  if (typeof shown.checks === "function") shown.checks = shown.checks(error.networks);
  const again = failure !== FAILURES.page && !rescan && !pairing;
  screen({
    tone: "warn",
    mark: "!",
    ...shown,
    actions: failure === FAILURES.page
      ? [["Open again", () => location.reload()]]
      : [again ? ["Try again", () => (computer ? resume() : begin())] : ["Scan a code", askToScan], ...toComputers()],
  });
  // Looking at the phone again is a try of its own, unless a code is needed.
  if (!rescan && !pairing) attempt = null;
}

const theme = matchMedia("(prefers-color-scheme: dark)");
const applyTheme = () => {
  document.documentElement.dataset.theme = theme.matches ? "dark" : "light";
};
theme.addEventListener("change", applyTheme);
applyTheme();

// Never inside another site's page, where a tap could be steered.
if (window.top === window.self) {
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState !== "visible" || session) return;
    newest = renew();
    // Its last screens stay as long as after any other loss, from now on.
    if (shown) shown.since = Date.now();
    if (attempt) return;
    // The storage may not answer after the phone changed networks.
    if (remembered) resume();
    else if (!computers || computers.length === 1) begin();
    else if (root.querySelector(".computers")) showComputers();
  });
  newest = renew();
  begin();
} else {
  screen({ tone: "warn", mark: "!", title: "Open gwt by itself", text: "It does not work inside another page." });
}
