// The phone's page (Issue #6476): pair once by the computer's code, then
// connect by itself whenever it is opened.

import { LinkFailure, connect, createDeviceKey, readPairingCode, returning } from "./link.js";
import { forgetAsked, forgetComputer, loadAsked, loadComputer, saveAsked, saveComputer } from "./store.js";
import { readPicture, scan } from "./camera.js";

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
let kept = null;
// The computer this page connected to, once it is known.
let remembered = null;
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
  phone: "M6 2h12v20H6zm2 2v14h8V4zM11 19h2v2h-2z",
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
  const buttons = actions.map(([label, act, quiet]) => {
    const button = element("button", { type: "button", className: quiet ? "quiet" : "primary" }, label);
    button.onclick = act;
    return button;
  });
  settle();
  clear();
  root.replaceChildren(
    element("header", { className: "brand" }, "gwt"),
    element("main", { className: "message" }, ...body),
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
    session.connection.onEnd = () => {};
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

function askToScan() {
  stop();
  forgetAsked().catch(() => {});
  screen({
    mark: "qr",
    title: "Scan the code on your computer",
    text: "In gwt on your computer, open Settings, find Phone connection and choose Show QR code.",
    actions: [
      ["Scan with the camera", openCamera],
      ["Paste the code instead", openPaste, true],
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
  stop();
  // Fetching the code means leaving for another app, and coming back must not
  // start a connection over this screen.
  attempt = new AbortController();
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
      await saveComputer(computer);
      await forgetAsked().catch(() => {});
      return await enter(computer, connection);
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

async function pairWith(text) {
  stop();
  remembered = null;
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
    const paired = { ...computer, deviceId, expiresAt };
    await saveComputer(paired);
    await forgetAsked().catch(() => {});
    await enter(paired, connection);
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

/// Connect to the remembered computer. A press on "Try again" shows at once
/// that it was taken, and needs no word from the phone's storage: iOS can leave
/// a page waiting for that after it changed networks.
///
/// The screens of the connection that was lost stay for a moment, as most come
/// back at once. They go when it takes longer or cannot be.
async function resume(tries = RETRY_MS) {
  stop();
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
    if (held) return;
    screen({
      tone: "run",
      mark: "…",
      title: `Connecting to ${remembered?.hostName ?? "your computer"}`,
      text: "No code needed. This takes a few seconds.",
      checks: [
        [step === "finding" ? "now" : "done", "Your computer", step === "finding" ? "Waiting for it to answer" : "Answered"],
        [step === "finding" ? "next" : "now", "Direct connection", step === "finding" ? "Starts after the answer" : "Connecting"],
      ],
      actions: [["Cancel", rest, true]],
    });
  };
  if (remembered) progress("finding");
  else {
    let asked;
    try {
      asked = await loadAsked();
      remembered = asked ? null : await loadComputer();
    } catch {
      return control.signal.aborted ? undefined : explain(new LinkFailure("page"));
    }
    if (control.signal.aborted) return;
    if (asked) return comeBack(asked);
    if (!remembered) return isApple() && !isInstalled() ? askToInstall() : askToScan();
    progress("finding");
  }
  const computer = remembered;
  if (Date.now() >= computer.expiresAt * 1000) return explain(new LinkFailure("ended"));
  await newest;
  if (control.signal.aborted) return;
  let failure;
  for (const wait of tries) {
    try {
      if (wait) await new Promise(resolve => setTimeout(resolve, wait));
      control.signal.throwIfAborted();
      const { connection } = await connect(computer, { signal: control.signal, onStage: progress });
      clearTimeout(hold);
      return await enter(computer, connection);
    } catch (error) {
      if (control.signal.aborted) return;
      failure = error;
      // Trying again cannot change these.
      if (["ended", "computer", "invalid"].includes(error.kind)) break;
    }
  }
  explain(failure);
}

function rest() {
  stop();
  screen({
    mark: "phone",
    title: "Not connected",
    text: "Connect again whenever you like. No code is needed.",
    actions: [
      ["Connect", () => resume()],
      ["Pair with another computer", askToScan, true],
    ],
  });
}

/// Show the project of an open connection. What fails here is this page's own
/// fault: connecting again would not help, and nothing is wrong with the pairing.
async function enter(computer, connection) {
  try {
    await present(computer, connection);
  } catch {
    connection.onEnd = () => {};
    connection.close();
    explain(new LinkFailure("page"));
  }
}

async function present(computer, connection) {
  remembered = computer;
  const [{ TerminalScreen }, { Asks, ProjectScreen, wordsFor }] = await Promise.all([
    import("./terminal.js"),
    import("./project.js"),
  ]);
  kept = wordsFor(kept, computer);
  const asks = new Asks(frame => connection.send(frame));
  if (shown) {
    shown.asks = asks;
    shown.view.follows(connection);
  } else {
    shown = build(ProjectScreen, TerminalScreen, connection, asks);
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
  connection.onEvent = event => {
    if (event.kind === "mobile_project") {
      project.receive(event);
      return arrived(event);
    }
    if (event.kind === "mobile_ask_result") return asks.receive(event);
    if (event.kind === "computer") {
      if (typeof event.name !== "string" || !event.name || event.name === computer.hostName) return;
      computer.hostName = event.name.slice(0, 64);
      return saveComputer(computer).catch(() => {});
    }
    view.receive(event);
    arrived(event);
    const title = event.kind === "workspace_state" && event.workspace.tabs[0]?.title;
    if (title) project.title.textContent = title;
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

function build(ProjectScreen, TerminalScreen, connection, asks) {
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
    kept: kept.words,
  });
  // While the computer is away, only what stays on this phone can be pressed.
  for (const kind of ["click", "submit"]) {
    project.node.addEventListener(kind, event => {
      if (!shown?.away || event.target.closest(".tabs") || (kind === "click" && !event.target.closest("button"))) return;
      event.preventDefault();
      event.stopPropagation();
    }, true);
  }
  project.node.append(notice);
  root.replaceChildren(project.node);
  const view = new TerminalScreen(project.terminal, connection, element, kept.words);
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
    title: "Your computer did not answer",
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
    title: "This phone’s access has ended",
    text: "It was turned off on your computer, or 90 days have passed. To use it again, scan a new code.",
    scan: true,
  },
};

function explain(error, pairing = false) {
  stop();
  // Only a check that failed may say that the computer cannot be trusted.
  const known = FAILURES[error?.kind] ?? FAILURES.page;
  // GitHub refusing a code just read means that the code is no longer good.
  const failure = pairing && error?.kind === "ended" ? FAILURES.expired : known;
  if (failure === FAILURES.ended) {
    remembered = null;
    forgetComputer().catch(() => {});
  }
  const { scan: rescan, ...shown } = failure;
  if (typeof shown.checks === "function") shown.checks = shown.checks(error.networks);
  screen({
    tone: "warn",
    mark: "!",
    ...shown,
    actions: failure === FAILURES.page
      ? [["Open again", () => location.reload()]]
      : rescan || pairing
        ? [["Scan a code", askToScan]]
        : [
            ["Try again", () => resume()],
            ["Pair with another computer", askToScan, true],
          ],
  });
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
    // The storage may not answer after the phone changed networks.
    if (!attempt && remembered) resume();
    else if (!attempt) {
      loadComputer().then(computer => computer && resume(), () => {});
    }
  });
  newest = renew();
  resume();
} else {
  screen({ tone: "warn", mark: "!", title: "Open gwt by itself", text: "It does not work inside another page." });
}
