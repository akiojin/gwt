// The phone's page (Issue #6476): pair once by the code of each computer, then
// connect to one of them whenever it is opened. A browser on another computer
// can open it too.

import { LinkFailure, connect, createDeviceKey, readPairingCode, returning } from "./link.js";
import {
  addComputer, endComputer, endedOf, forgetAsked, forgetComputer, loadAsked, loadComputers, noteComputer, placeOf, projectOf, saveAsked, spotOf, useComputer,
} from "./store.js";
import { readPicture, scan } from "./camera.js";
import { endConversion } from "./conversion.js";
import { HERE, THERE, There, atDesk, deviceName, forgetsSoon, isApple, isInstalled } from "./device.js";
import { Asks, ProjectScreen, moved, timeLabel, wordsFor } from "./project.js";
import { Pictures, forgetPictures } from "./pictures.js";
import { ScreenFrame, forgetFiles } from "./screen-frame.js";
import { Losses, Together } from "./together.js";
import { Uploads } from "./uploads.js";

const root = document.getElementById("page");
/// The pauses before the second and the third try. Then the person is asked.
const RETRY_MS = [2_000, 5_000];

/// How long the last screens of a lost connection stay while it comes back.
const HOLD_MS = 15_000;
/// Most connections are back before this, and nothing is said of them.
const GRACE_MS = 3_000;
/// An update of gwt ends the connection. This long the last screens stay and
/// the page goes on trying, before that counts as a fault.
const UPDATE_MS = 10 * 60_000;
const AGAIN_MS = 5_000;
/// A computer that did not answer is asked again by itself, this often.
const ANEW_MS = 60_000;
const ANEW_TIMES = 15;
const OLD_WORDS = "Reconnecting. This may be old.";
const UPDATE_WORDS = "gwt is updating on the computer. This page connects again by itself.";
/// How often a connection is looked after, from when on it is quiet, and how
/// long the computer may take to answer then.
const LOOK_MS = 2_000;
const QUIET_MS = 3_000;
const LATE_MS = 2_500;

let attempt = null;
// The connection of the computer that is shown.
let session = null;
// The computer that is shown, with its screens: see `linkTo`. They outlive a
// connection that comes back at once.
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
const losses = new Losses();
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
function screen({ tone = "", mark, title, text = [], checks = [], tips = [], heading = "What to try", steps = [], actions = [] }) {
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
    body.push(element("h2", {}, heading));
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

/// When the person last came back to this page.
let lookedAt = 0;

/// The page was put away, and the computer may have given up on it meanwhile.
/// Then a new connection starts at once.
async function ask(link, connection) {
  const asked = lookedAt;
  // Until then a key for a terminal could be lost without a word.
  link.asked = asked;
  // One whose state the browser does not tell ends by itself.
  const isThere = await connection.isThere().catch(() => true);
  // The person put the page away again, and the next look asks anew.
  if (link.asked !== asked || link.connection !== connection) return;
  learnt(link, isThere);
  if (isThere) {
    link.tried = false;
    return link.away || tell(link, false);
  }
  if (document.visibilityState !== "visible") return;
  // One that is made anew from the list need not wait for its minute.
  if (link !== shown) link.connectedAt = 0;
  connection.close();
}

/// A connection can be dead for a long time before the browser says so, as when
/// a phone goes from Wi-Fi to mobile data. Whoever looks at the page is told
/// within seconds, and it connects anew.
async function lookAfter() {
  if (!session || session.isAsked || document.visibilityState !== "visible") return;
  const now = session;
  const { connection } = now;
  const isQuiet = () => performance.now() - connection.heardAt >= QUIET_MS;
  if (!isQuiet() || now.link.asked) return;
  now.isAsked = true;
  let isAway = false;
  try {
    if (await connection.isThere(LATE_MS)) return;
    // A slow network gets one more chance, and the person knows meanwhile.
    if (session !== now || document.visibilityState !== "visible" || !isQuiet()) return;
    isAway = true;
    connection.onAway(true);
    tell(now.link, true);
    if ((await connection.isThere(LATE_MS)) || !isQuiet()) return;
    if (session === now && document.visibilityState === "visible") connection.close();
  } catch {
    // One whose state the browser does not tell ends by itself.
  } finally {
    now.isAsked = false;
    if (isAway && !connection.ended) connection.onAway(connection.peer.connectionState === "disconnected");
  }
}
setInterval(lookAfter, LOOK_MS).unref?.();

/// Let the computer send what is in the terminal on the screen, and nothing of
/// the others: with many of them a slow network never gets through it all.
function watch(link) {
  const { connection, project, view } = link;
  // One that is only asked what waits on the person sends no terminal at all.
  if (!connection || link.isQuiet) return;
  const window = view && project.node.dataset.screen === "terminal" ? view.shown : null;
  if (link.watched === window) return;
  link.watched = window;
  connection.watch(window);
}

/// It is known now whether the computer is there, and what was typed meanwhile
/// goes to it or stays here.
function learnt(link, isThere) {
  if (!link.asked) return;
  link.asked = null;
  link.view?.known(isThere);
}

/// The keyboard goes away with the field it was open for. iOS otherwise leaves
/// the page moved, and a press then lands beside the button that is seen.
function settle() {
  endConversion(document);
  if (document.activeElement !== document.body) document.activeElement?.blur();
  scrollTo(0, 0);
}
visualViewport?.addEventListener("resize", () => {
  // What is typed in a frame shows only as the frame itself.
  const typing = document.activeElement?.matches("input, textarea, iframe");
  // The page ends where the keyboard begins, so that a phone has no reason to
  // move it. A page that is only drawn larger keeps its height.
  const keyboard = typing && visualViewport.scale < 1.05 && innerHeight - visualViewport.height > 80;
  root.classList.toggle("keyboard", Boolean(keyboard));
  root.style.height = keyboard ? `${visualViewport.height}px` : "";
  if (keyboard || !document.activeElement?.matches("input, select, textarea, iframe")) scrollTo(0, 0);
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
  together.rest();
  if (session) {
    end(session.link);
    session = null;
  }
}

/// Nothing of the computer stays once another screen is up.
function clear() {
  if (shown) leave(shown);
  shown = null;
}

/// The terminals of this computer are not on the screen any more.
function leave(link) {
  link.view?.dispose();
  link.view?.choose.remove();
  link.view = null;
}

/// This page itself ends the connection.
function end(link) {
  const { connection } = link;
  if (!connection) return;
  letGo(link, () => connection.close());
}

/// The connection is not this link's any more, and may go on with another.
function letGo(link, close = () => {}) {
  const { connection } = link;
  learnt(link, false);
  link.connection = null;
  connection.onEnd = connection.onEvent = connection.onAway = () => {};
  close();
  link.asks.end();
  link.uploads.ended(link.sends);
  link.screens?.ended();
}

/// The last screens of a connection that is away: they can be read, and words
/// can be written, but nothing is sent until the computer is there again.
function away(is, link = shown) {
  if (!link || link.away === is) return;
  link.away = is;
  if (link.view) link.view.away = is;
  since(link);
}

/// From now on nothing arrives, as far as the person can tell. They are told
/// when it lasts, or when they press what cannot be sent now.
function since(link) {
  link.since = Date.now();
  clearTimeout(link.telling);
  // Who just tried to send something knows already.
  tell(link, Boolean(link.away && link.tried));
  link.tried = false;
  if (link.away && !link.told) link.telling = setTimeout(() => tell(link, true), GRACE_MS);
}

function tell(link, isAway) {
  if (link.told === isAway) return;
  link.told = isAway;
  link.project.node.classList.toggle("away", isAway);
  showNotice(link);
}

function showNotice(link) {
  link.notice.hidden = !link.told && !isUpdating(link);
  link.notice.lastChild.textContent = isUpdating(link) ? UPDATE_WORDS : OLD_WORDS;
  showStates();
}

/// The computer said that it ends this connection for an update.
const isUpdating = link => Boolean(link?.updatingAt) && Date.now() - link.updatingAt < UPDATE_MS;

/// How long the last screens may still stay, from when nothing arrived any
/// more. That is before the connection ended.
const heldFor = (link = shown) => (link ? (isUpdating(link) ? UPDATE_MS : HOLD_MS) - (Date.now() - link.since) : 0);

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
const nameOf = computer => computer?.label || computer?.hostName || There;
const fullNameOf = computer => [nameOf(computer), computer.projectName && `(${computer.projectName})`].filter(Boolean).join(" ");
const isOver = ({ ended, expiresAt }) => Boolean(ended) || Date.now() >= expiresAt * 1000;

/// The computers as the person sees them. One that lets this phone into all its
/// projects is one line, and what it was allowed before, project by project, or
/// with an earlier code, is out of sight as long as that holds.
function listed() {
  const whole = new Map();
  for (const computer of computers ?? []) {
    if (!computer.all || isOver(computer)) continue;
    const key = spotOf(computer, "");
    if (!whole.has(key) || whole.get(key).expiresAt < computer.expiresAt) whole.set(key, computer);
  }
  return (computers ?? []).filter(computer => [undefined, computer].includes(whole.get(spotOf(computer, ""))));
}

/// What this page knows of it now.
const nowOf = computer => computers?.find(other => samePlace(other, computer)) ?? computer;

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
  const known = listed();
  const chosen = known.length === 1 ? known[0] : known.find(computer => placeOf(computer) === place);
  if (!chosen) return showComputers();
  use(chosen);
  resume();
}

const SYSTEMS = { macos: "Mac", windows: "Windows", linux: "Linux" };
const PAIRED_MS = 90 * 24 * 60 * 60 * 1_000;
const TROUBLES = {
  computer: "Did not answer",
  direct: "No direct connection",
  invalid: "Could not be trusted",
  key: "Needs a new code",
};

/// When the person added it, which tells computers of one name apart.
const addedAt = ({ expiresAt }) => `Added ${timeLabel(expiresAt * 1000 - PAIRED_MS)}`;
const hasTwin = computer => computers.some(other => nameOf(other) === nameOf(computer) && !sameComputer(other, computer));

const needYou = count => count > 0 && (count === 1 ? "1 needs you" : `${count > 99 ? "99+" : count} need you`);

/// One line about a computer, and the mark before it. It never takes a second
/// line, so that news of one computer moves none of the others.
function stateOf(computer) {
  if (isOver(computer)) return ["ended", "Access has ended. Add it again."];
  const { lastUsedAt, os } = computer;
  const link = together.get(placeOf(computer));
  if (link) {
    const state = link.connection && !link.told ? [(link.project.view && needYou(link.project.waiting + othersOf(link).reduce((sum, { waiting }) => sum + waiting, 0))) || "Connected", !link.project.view && "Checking…"] : [isUpdating(link) ? "gwt is updating…" : link.told ? "Reconnecting…" : link.away ? "Connected" : "Connecting…"];
    return ["", [SYSTEMS[os], ...state].filter(Boolean).join(" · ")];
  }
  const trouble = troubles.get(placeOf(computer));
  if (trouble) return ["trouble", `${TROUBLES[trouble.kind]} · ${timeLabel(trouble.at)}`];
  const when = lastUsedAt ? `Last used ${timeLabel(lastUsedAt)}` : !hasTwin(computer) && addedAt(computer);
  // A computer with an earlier gwt does not say what it runs on, and cannot
  // tell from here what waits. Silence must not look like nothing does.
  return ["", [SYSTEMS[os], computers.some(({ quiet }) => quiet) && "Not checked", when].filter(Boolean).join(" · ")];
}

/// The other projects of its computer in which something waits for the person.
const othersOf = ({ rows, active }) => (rows ?? []).filter(({ key, waiting }) => key !== active && waiting > 0);

/// Let a connection go on with the project that was in use here last. One that is
/// not open on the computer any more gives way to the one it is at.
async function arrive(computer, connection) {
  const wanted = projectOf(nowOf(computer));
  if (connection.project === wanted) return;
  try {
    await connection.choose(wanted);
  } catch (error) {
    if (connection.ended) throw error;
    turnTo(computer, connection.project);
  }
}

/// This project of the computer is in use from now on.
function turnTo(computer, project, projectName) {
  const now = nowOf(computer);
  const visited = [...new Set([...(now.visited ?? []), project])].filter(key => key !== now.project);
  const news = { projectNow: project === now.project ? undefined : project, projectName, visited };
  const next = keep({ ...now, ...news });
  noteComputer(next, news).catch(() => {});
  return next;
}

/// The computers behind the list, connected without their terminals.
const together = new Together({
  connect: async (computer, options) => {
    const result = await connect(computer, options);
    await arrive(computer, result.connection);
    return result;
  },
  link: linkTo,
  start: (link, connection) => {
    if (link.active === connection.project) return follow(link, connection, true);
    const next = Object.assign(linkTo(nowOf(link.computer)), { connectedAt: link.connectedAt, ready: null });
    together.links.set(link.place, next);
    follow(next, connection, true);
  },
  end,
  failed: (link, error) => takeNote(link.computer, error),
  changed: showStates,
  // GitHub shuts out who asks again and again with a key it does not take, so
  // that one waits for the person.
  computers: () => listed().filter(computer => computer.quiet && !isOver(computer) && troubles.get(placeOf(computer))?.kind !== "key"),
  // Another window in front is no reason to begin anew at a computer.
  restMs: atDesk ? 10 * 60_000 : undefined,
});

/// Every computer of this phone, and what waits for the person on any of them.
/// The one that was shown stays connected, without its terminals.
function showComputers() {
  const link = shown;
  if (session && link.computer.quiet && !link.away) {
    session = shown = null;
    leave(link);
    link.connection.send({ type: "terminals", on: false });
    link.screens?.rest();
    link.project.briefly(true);
    together.keep(link);
  }
  stop();
  use(null);
  drawComputers();
  lookAround();
}

/// The list is in front, now or again.
function lookAround() {
  const list = root.querySelector(".computers");
  // A newer page starts before anything is connected.
  newest.then(() => {
    if (root.querySelector(".computers") === list && document.visibilityState === "visible") together.look();
  });
  const before = JSON.stringify(computers);
  // Another tab may have added or removed one. Without an answer of the
  // storage the list stays as it is.
  loadComputers().then(stored => {
    if (root.querySelector(".computers") !== list || JSON.stringify(computers) !== before) return;
    const same = JSON.stringify(sortedOf(stored)) === JSON.stringify(sortedOf(computers));
    for (const computer of computers) {
      if (!stored.some(other => samePlace(other, computer) && other.deviceId === computer.deviceId)) together.drop(placeOf(computer));
    }
    computers = stored;
    if (!stored.length) askToScan();
    else if (!same) drawComputers();
  }, () => {});
}

const looks = computer => `${nameOf(computer)}\n${computer.projectName ?? ""}\n${placeOf(computer)}`;
const sortedOf = list => [...list].sort((a, b) => looks(a).localeCompare(looks(b), undefined, { numeric: true }));

/// What the list shows of each computer: its line and its questions. They stay
/// in place, so that a change at one computer moves nothing that is typed or
/// pressed at another.
let drawn = new Map();
/// One that gets higher or lower, for whatever reason, moves the ones below.
const heights = globalThis.ResizeObserver && new ResizeObserver(moved);

function choose(computer, project) {
  if (project) turnTo(computer, project.key, project.name);
  use(nowOf(computer));
  resume();
}

function drawComputers() {
  drawn = new Map();
  const boxes = [];
  const rows = sortedOf(listed()).map(computer => {
    const name = nameOf(computer);
    const state = element("small", { className: "now" });
    const open = element(
      "button",
      { type: "button", className: "open" },
      element("span", { className: "mark", ariaHidden: "true" }, drawing("computer")),
      element("b", {}, name),
      ...(computer.projectName ? [element("span", {}, computer.projectName)] : []),
      ...(hasTwin(computer) ? [element("small", {}, addedAt(computer))] : []),
      state,
    );
    open.onclick = () => choose(computer);
    const edit = element("button", { type: "button", className: "edit quiet", ariaLabel: `Edit ${fullNameOf(computer)}` }, drawing("edit"));
    edit.onclick = () => editComputer(computer);
    const box = boxOf(computer);
    boxes.push(box);
    drawn.set(placeOf(computer), { computer, state, box });
    return element("li", {}, open, edit);
  });
  const add = element("button", { type: "button", className: "add" }, "Add a computer");
  add.onclick = askToScan;
  // What is pressed to choose a computer comes first and keeps its place. The
  // questions, which come later and by themselves, only push what is below them.
  put(
    element(
      "main",
      { className: "computers" },
      element("h1", { tabIndex: -1 }, "Your computers"),
      element("ul", {}, ...rows),
      add,
      element("section", { className: "waits", hidden: true }, element("h2", {}, "Needs you"), ...boxes),
    ),
    [],
  );
  showStates();
}

/// The place for the questions of one computer, under its name.
function boxOf(computer) {
  const place = placeOf(computer);
  const about = [computer.projectName, hasTwin(computer) && addedAt(computer)].filter(Boolean).join(" · ");
  const open = element("button", { type: "button", className: "from" }, element("b", {}, nameOf(computer)), ...(about ? [element("span", {}, about)] : []));
  open.onclick = () => {
    wordsFor(kept, spotOf(nowOf(computer))).tab = "questions";
    choose(computer);
  };
  const old = element("p", { className: "note", role: "status" }, OLD_WORDS);
  const box = element("section", { hidden: true, ariaLabel: fullNameOf(computer) }, open, old);
  guard(box, () => !together.get(place) || refuses(together.get(place)), ".from");
  heights?.observe(box);
  return box;
}

/// Show in the list how each computer is now.
function showStates() {
  if (!root.querySelector(".computers")) return;
  let any = false;
  for (const [place, { computer, state, box }] of drawn) {
    const [className, words] = stateOf(nowOf(computer));
    state.classList.toggle("trouble", className === "trouble");
    state.classList.toggle("ended", className === "ended");
    if (state.textContent !== words) state.textContent = words;
    const link = together.get(place);
    const project = link?.project;
    // A field that is moved in the page loses the keyboard.
    if (project?.questions.parentNode !== box) {
      box.querySelector(".list")?.remove();
      if (project) box.append(project.questions);
    }
    const waits = Boolean(project?.waiting || project?.view?.problem || (link && othersOf(link).length));
    if (box.hidden === waits) {
      // One that begins to wait comes after those the person already reads.
      if (waits) box.parentNode.append(box);
      box.hidden = !waits;
      moved();
    }
    box.classList.toggle("away", Boolean(link?.told));
    drawOthers(computer, link, box);
    const old = box.querySelector(".note");
    if (old.hidden === Boolean(link?.told)) {
      old.hidden = !link?.told;
      moved();
    }
    any ||= waits;
  }
  root.querySelector(".waits").hidden = !any;
}

/// The questions of its other projects are one press away. They are drawn anew
/// only when they changed, as one may be under the finger.
function drawOthers(computer, link, box) {
  const others = link ? othersOf(link) : [];
  const words = JSON.stringify(others);
  if (box.dataset.others === words) return;
  box.dataset.others = words;
  for (const line of box.querySelectorAll(".other")) line.remove();
  box.append(...others.map(row => {
    const open = element("button", { type: "button", className: "from other" }, element("b", {}, row.name), element("span", {}, needYou(row.waiting)));
    open.onclick = () => {
      wordsFor(kept, spotOf(computer, row.key)).tab = "questions";
      choose(computer, row);
    };
    return open;
  }));
  moved();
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
      noteComputer(keep({ ...each, label }), { label }).catch(() => {});
    }
    showComputers();
  };
  field.onkeydown = event => event.key === "Enter" && !event.isComposing && save();
  screen({
    mark: "computer",
    title: `Name of ${name}`,
    text: `Only this ${HERE} uses this name. Nothing changes on the computer.`,
    actions: [
      ["Save", save],
      [`Remove from this ${HERE}`, () => askToRemove(computer), true],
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
    title: `Remove ${fullNameOf(computer)} from this ${HERE}?`,
    text: [
      "To connect to it again, you need a new code.",
      ...(isOver(computer)
        ? []
        : [`The computer still lists this ${HERE}. To end its access there too, open Settings in gwt on that computer, find Phone connection and choose End access.`]),
    ],
    actions: [
      ["Remove", async () => {
        // With all its projects it is one line, and nothing of it stays.
        const gone = computer.all ? computers.filter(other => sameComputer(other, computer)) : [computer];
        try {
          for (const each of gone) await forgetComputer(each);
        } catch {
          return signal.aborted ? undefined : explain(new LinkFailure("page"));
        }
        for (const each of gone) {
          together.drop(placeOf(each));
          forgetFiles(placeOf(each));
          troubles.delete(placeOf(each));
          for (const project of [each.project, ...(each.visited ?? [])]) {
            forgetPictures(spotOf(each, project));
            kept.delete(spotOf(each, project));
          }
        }
        computers = computers.filter(other => !gone.some(each => samePlace(other, each)));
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
  if (atDesk) {
    return screen({
      mark: "computer",
      title: "Connect to another computer",
      text: "In gwt on that computer, open Settings, find Phone connection, choose Show QR code and then Copy code.",
      tips: [
        "Only add it to a browser that nobody else uses. Whoever opens this page there can use gwt on that computer.",
        ...(forgetsSoon() ? ["Safari forgets the computer after 7 days without use. To keep it, first choose File, then Add to Dock, and open gwt from there."] : []),
      ],
      heading: "Before you connect",
      actions: [["Paste the code", openPaste], ["Scan with the camera", openCamera, true], ...toComputers()],
    });
  }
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
      text: atDesk ? "gwt could not use a camera in this browser. You can paste the code instead." : "gwt could not use the camera on this phone.",
      tips: atDesk ? [] : ["Allow the camera for gwt in your phone’s settings", "Then come back and scan again"],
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
    text: `On ${THERE}, choose Copy code under the QR code and send it to this ${HERE === "phone" ? "phone" : "computer"}. Share it with no one else, and delete the message once you are connected.`,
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
    title: `Allow this ${HERE} on ${THERE}`,
    text: [
      element("b", { className: "number", ariaLabel: `Number ${[...code].join(" ")}` }, `${code.slice(0, 3)} ${code.slice(3)}`),
      `Two steps are left, both on ${THERE}.`,
    ],
    steps: [
      "If gwt there shows the same number, press Allow.",
      "gwt then opens one more window. Press Allow this phone in it. If you do not see it, look on the other screens or press gwt in the taskbar.",
    ],
    heading: `If you need this ${HERE} for that`,
    tips: ["Leave this page, and come back once you have allowed it."],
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
      if (["ended", "key", "invalid"].includes(error?.kind)) break;
      if (!turn.signal.aborted) await new Promise(resolve => setTimeout(resolve, 1_000));
    } finally {
      document.removeEventListener("visibilitychange", again);
    }
    if (control.signal.aborted) return;
  } while (Date.now() < asked.until * 1000);
  // Only GitHub's or the computer's own word ends it. Otherwise the person may
  // have allowed this phone, and it tries again when they ask.
  if (!["ended", "key", "invalid"].includes(failure?.kind)) return explain(failure);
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
    computer = { ...readPairingCode(text), key: await createDeviceKey(), name: await deviceName() };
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
        title: `Connecting to ${THERE}`,
        text: "Keep this page open.",
        checks: [
          ["done", "Code", "Read"],
          [step === "finding" ? "now" : "done", There, step === "finding" ? "Waiting for it to answer" : "Answered"],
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
    if (session || attempt?.pairs || together.links.size) return;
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
/// back at once. They go when it takes longer or cannot be. `pause` is for one
/// that is lost again and again.
async function resume(pause = 0) {
  stop();
  const computer = remembered;
  if (isOver(computer)) return explain(new LinkFailure("ended"));
  // The list may have connected to it already, or be on the way.
  const early = together.take(placeOf(computer));
  // `pausing`: nothing is asked yet, so that looking again need not wait.
  const control = (attempt = Object.assign(new AbortController(), { pausing: pause > 0 }));
  if (early?.connection) return enter(computer, early.connection, control, early);
  let step = early?.ready ? early.stage : "finding";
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
    const title = `Connecting to ${computer.label || computer.hostName || THERE}`;
    if (pause) {
      return screen({
        tone: "run",
        mark: "…",
        title,
        text: "The connection keeps breaking. gwt waits a little, then tries again.",
        actions: [["Try now", () => resume()], ["Cancel", showComputers, true]],
      });
    }
    screen({
      tone: "run",
      mark: "…",
      title,
      text: "No code needed. This takes a few seconds.",
      checks: [
        [step === "finding" ? "now" : "done", There, step === "finding" ? "Waiting for it to answer" : "Answered"],
        [step === "finding" ? "next" : "now", "Direct connection", step === "finding" ? "Starts after the answer" : "Connecting"],
      ],
      actions: [["Cancel", showComputers, true]],
    });
  };
  if (early?.ready) {
    early.onStage = progress;
    control.signal.addEventListener("abort", () => early.control.abort(), { once: true });
  }
  progress(step);
  await newest;
  if (control.signal.aborted) return;
  let failure;
  let ready = early?.ready;
  const waits = [pause, ...RETRY_MS];
  while (waits.length || isUpdating(shown)) {
    const wait = waits.length ? waits.shift() : AGAIN_MS;
    try {
      if (wait) await new Promise(resolve => setTimeout(resolve, wait));
      control.signal.throwIfAborted();
      if (pause) {
        control.pausing = false;
        pause = 0;
        progress(step);
      }
      const coming = ready ?? connect(computer, { signal: control.signal, onStage: progress });
      ready = null;
      const { connection } = await coming;
      clearTimeout(hold);
      return await enter(computer, connection, control);
    } catch (error) {
      if (control.signal.aborted) return;
      failure = error;
      // Trying again cannot change these.
      if (["ended", "key", "invalid"].includes(error.kind)) break;
      if (error.kind === "computer" && !isUpdating(shown)) break;
    }
  }
  explain(failure);
}

let Terminal = null;

/// Show another project of this computer, over the same connection. The one in
/// front stays until the computer agreed.
async function goTo(link, { key, name: projectName }) {
  const { connection, project } = link;
  if (link !== shown || !connection || refuses(link)) return;
  if (key === link.active) return project.closeProjects();
  project.goingTo(key);
  try {
    await connection.choose(key);
  } catch (error) {
    // One that broke is made anew by itself, and is at the same project then.
    return project.goingTo(null, error.kind === "closed" ? `${projectName} is not open on ${THERE} now.` : "");
  }
  // Nothing may come between: what arrives next is of the other project.
  if (link !== shown || link.connection !== connection) return connection.close();
  letGo(link);
  present(linkTo(turnTo(link.computer, key, projectName)), connection, Terminal);
}

/// The projects of this computer, as far as this phone may open them.
function projects(link, { all, projects: rows }) {
  link.rows = (all === true && Array.isArray(rows) ? rows : []).filter(({ key, name }) => typeof key === "string" && typeof name === "string");
  link.project.lists(all === true, link.rows, link.active);
  if ((all === true) !== Boolean(link.computer.all)) remember(link, { all: all === true || undefined });
  showStates();
}

/// Show the project of an open connection. What fails here is this page's own
/// fault: connecting again would not help, and nothing is wrong with the pairing.
async function enter(computer, connection, control, link = shown ?? undefined) {
  const close = () => {
    if (link?.connection === connection) return end(link);
    connection.onEnd = () => {};
    connection.close();
  };
  try {
    const { TerminalScreen } = await import("./terminal.js");
    // The person may have chosen another computer meanwhile.
    if (control.signal.aborted) return close();
    if (!connection.ended && connection.project !== projectOf(nowOf(computer))) {
      if (link?.connection === connection) letGo(link);
      // One that ends meanwhile is made anew below.
      await arrive(computer, connection).catch(() => {});
      if (control.signal.aborted) return close();
    }
    if (connection.ended) return resume(losses.pauseAfter(placeOf(computer), 0));
    if (link?.place !== placeOf(computer) || link.active !== connection.project) link = linkTo(nowOf(computer));
    Terminal = TerminalScreen;
    // One computer is in front now.
    together.close();
    present(link, connection, TerminalScreen);
  } catch {
    close();
    if (!control.signal.aborted) explain(new LinkFailure("page"));
  }
}

/// Put this computer in front, with its terminals.
function present(link, connection, TerminalScreen) {
  const { project, words } = link;
  use(link.computer);
  troubles.delete(link.place);
  if (link !== shown) {
    settle();
    clear();
    project.panes.questions.append(project.questions);
    project.briefly(false);
    root.replaceChildren(project.node);
    link.view = new TerminalScreen(project.terminal, connection, element, words, atDesk);
    link.view.away = link.away;
    link.view.refused = isLost => {
      link.tried ||= Boolean(isLost);
      if (isLost || link.away || link.asked) tell(link, true);
    };
    link.view.isUnsure = () => Boolean(link.asked);
    link.view.pmOf = () => project.pmWindows();
    link.view.onShow = () => watch(link);
    project.head.append(link.view.choose);
    shown = link;
    if (project.view) project.open(words.tab);
  }
  session = { connection, link };
  attempt = null;
  remember(link, { lastUsedAt: Date.now() });
  if (link.connection === connection) {
    link.isQuiet = false;
    watch(link);
    connection.send({ type: "terminals", on: true });
  }
  else follow(link, connection);
}

/// One computer with its screens on this page, and what is on its way to it.
/// All of it stays with this computer: an answer goes where its question came
/// from, or nowhere.
function linkTo(computer) {
  const place = placeOf(computer);
  const spot = spotOf(computer);
  const words = wordsFor(kept, spot);
  const link = { computer, place, active: projectOf(computer), words, connection: null, asks: null, uploads: (words.uploads ??= new Uploads()), view: null, away: false, since: 0 };
  link.notice = element("p", { className: "notice", role: "status", hidden: true },
    element("i", { ariaHidden: "true" }), OLD_WORDS);
  link.project = new ProjectScreen(element, {
    ask: ask => link.asks.ask(ask),
    upload: (file, signal) => link.uploads.forMessage(file, signal),
    openTerminal: window => {
      if (!link.view) return;
      if (!window) {
        link.view.resize();
        return link.view.focus();
      }
      if (!link.view.pick(window)) return;
      link.view.use();
      link.view.focus();
    },
    typeInto: (window, keys) => link.connection?.input(window, keys),
    openTask: issue => {
      if (!link.pcScreens) return;
      link.project.show("tasks");
      link.screens?.openTask(issue);
    },
    screenIs: () => {
      watch(link);
    },
    openTasks: again => showScreens(link, again || link.project.others.has(link.shows) ? "issues" : null),
    openScreen: screen => showScreens(link, screen),
    leaveTasks: () => link.screens?.away(),
    leave: showComputers,
    openProject: row => goTo(link, row),
    pictures: (words.pictures ??= new Pictures(spot)),
    kept: words,
    atDesk,
  });
  guard(link.project.node, () => refuses(link), ".tabs, .back, .latest, .switch");
  link.project.node.append(link.notice);
  name(link);
  return link;
}

/// The computer's own Tasks screen. An earlier gwt has none for a phone, and
/// the short list stays until it is there.
function showScreens(link, screen) {
  if (!link.pcScreens || link !== shown) return;
  link.screens ??= new ScreenFrame(element, link.project.screens, {
    place: link.place,
    project: link.active,
    screens: link.pcScreens.map(({ id }) => id),
    uploads: link.uploads,
    openTerminal: window => {
      link.project.show("terminal");
      if (link.view?.pick(window)) link.view.use();
    },
    openQuestions: () => link.project.show("questions"),
    started: () => link.project.showScreens(),
    shows: id => {
      link.shows = id;
      link.project.marks(id);
    },
    dark: () => theme.matches,
  });
  if (link.screens.connection !== link.connection && link.connection) link.screens.follows(link.connection);
  link.screens.show();
  if (screen) link.screens.choose(screen);
}

/// Whether nothing can be sent now. Who tries is told so at once.
function refuses(link) {
  if (link.away) tell(link, true);
  return link.away;
}

/// While a computer is away, only what stays on this phone can be pressed.
function guard(node, isAway, always) {
  for (const kind of ["click", "submit"]) {
    node.addEventListener(kind, event => {
      if (!isAway() || event.target.closest(always) || (kind === "click" && !event.target.closest("button"))) return;
      event.preventDefault();
      event.stopPropagation();
    }, true);
  }
}

function name({ project, computer }) {
  project.named(nameOf(computer), [computer.projectName, hasTwin(computer) && addedAt(computer)].filter(Boolean).join(" · "));
}

/// Something changed at this computer. What the person called it meanwhile stays.
function remember(link, news) {
  link.computer = keep({ ...nowOf(link.computer), ...news });
  (link === shown ? useComputer : noteComputer)(link.computer, news).catch(() => {});
  name(link);
}

/// Let the screens of this computer work over this connection. `quiet`: its
/// terminals are not shown, so the computer sends nothing of them.
function follow(link, connection, quiet = false) {
  const { project } = link;
  link.connection = connection;
  link.connectedAt = Date.now();
  if (link.asks) project.follows(false);
  link.asks?.end();
  project.follows(true);
  link.asks = new Asks(frame => connection.send(frame));
  link.sends = frame => connection.send(frame);
  link.uploads.follows(link.sends);
  link.view?.follows(connection);
  // The update is over, and what it kept gets the time of any other loss.
  if (link.updatingAt) {
    link.updatingAt = 0;
    link.since = Date.now();
    showNotice(link);
  }
  anew = 0;
  // What is seen is old until all of it came again.
  const came = new Set();
  let old = link.away;
  let silent = false;
  const judge = () => {
    if (link.connection !== connection) return;
    const { view } = link;
    // Of a terminal that is not on the screen, or that ended, nothing comes.
    if ((!view || (came.has("workspace") && (!view.isAwaited(link.watched) || came.has(link.watched)))) && (!project.view || came.has("project"))) old = false;
    away(silent || old, link);
    showStates();
  };
  const arrived = event => {
    if (event.kind === "workspace_state") came.add("workspace");
    if (event.kind === "terminal_snapshot") came.add(event.id);
    if (event.kind === "mobile_project") came.add("project");
    judge();
  };
  // A computer that is there again may have nothing to send for a part of it.
  const drop = () => {
    if (link.connection !== connection || !old) return;
    const left = heldFor(link);
    if (left > 0) return setTimeout(drop, left);
    if (!came.has("project")) project.forget();
    link.view?.forget(came);
    old = false;
    judge();
  };
  connection.onEvent = event => {
    if (event.type === "updating") {
      link.updatingAt = event.on === true ? Date.now() : 0;
      return showNotice(link);
    }
    if (event.type === "screen_upload" || event.type === "screen_uploaded") return link.uploads.receive(event);
    if (event.type?.startsWith("screen_")) return link.screens?.receive(event);
    if (event.kind === "mobile_project") {
      project.receive(event);
      link.view?.rename();
      return arrived(event);
    }
    if (event.kind === "mobile_ask_result") return link.asks.receive(event);
    if (event.kind === "projects") return projects(link, event);
    const { computer } = link;
    if (event.kind === "computer") {
      const hostName = typeof event.name === "string" && event.name.slice(0, 64);
      const os = Object.hasOwn(SYSTEMS, event.os) ? event.os : undefined;
      // An earlier gwt, also one that was put back, cannot be asked for less.
      const quiet = event.quiet === true || undefined;
      link.pcScreens = Array.isArray(event.screens) ? event.screens.filter(({ id, name }) => typeof id === "string" && ["string", "undefined"].includes(typeof name)) : null;
      project.offer(link.pcScreens?.filter(({ name }) => name) ?? [], event.pm_files === true, event.pm_once === true);
      project.numbers(Boolean(link.pcScreens));
      link.uploads.takes(event.pm_files === true);
      if (!project.panes.tasks.hidden) showScreens(link, null);
      if (hostName && (hostName !== computer.hostName || os !== computer.os || quiet !== computer.quiet)) remember(link, { hostName, os, quiet });
      return;
    }
    if (event.kind === "workspace_state") project.sees(event.workspace.tabs[0]?.workspace.windows ?? []);
    if (!link.view) return;
    link.view.receive(event);
    arrived(event);
    const title = event.kind === "workspace_state" && event.workspace.tabs[0]?.title;
    const projectName = typeof title === "string" && title.slice(0, 128);
    if (projectName && projectName !== computer.projectName) remember(link, { projectName });
  };
  connection.onAway = is => {
    silent = is;
    judge();
  };
  connection.onEnd = () => {
    if (link.connection !== connection) return;
    link.connection = null;
    away(true, link);
    learnt(link, false);
    project.follows(false);
    link.asks.end();
    link.uploads.ended(link.sends);
    link.screens?.ended();
    if (link !== shown) return together.lost(link);
    session = null;
    // A phone in a pocket reconnects when it is looked at again. That a phone
    // was put away does not mean that the connection keeps breaking.
    if (document.visibilityState === "visible") resume(link.connectedAt < lookedAt ? 0 : losses.pauseAfter(link.place, Date.now() - link.connectedAt));
  };
  connection.start();
  // Before the project is opened, which would bring all of them.
  link.watched = undefined;
  link.isQuiet = quiet;
  watch(link);
  if (quiet) {
    project.briefly(true);
    connection.send({ type: "terminals", on: false });
  }
  connection.send({ type: "project_open" });
  connection.send({ type: "projects_open" });
  drop();
}

const FAILURES = {
  offline: {
    title: `This ${HERE} is offline`,
    text: atDesk ? "Connect this computer to a network, then try again." : "Connect to Wi-Fi or mobile data, then try again.",
  },
  github: {
    title: "GitHub cannot be reached",
    text: `This ${HERE} and ${THERE} find each other through GitHub. A connection that is already open keeps working.`,
    tips: [`Check that this ${HERE} can open github.com`, "Try again in a few minutes"],
  },
  computer: {
    title: name => `${name} did not answer`,
    text: `GitHub is reachable, but gwt on ${THERE} did not reply. This page asks again every minute.`,
    checks: [
      ["done", `This ${HERE}`, "Online"],
      ["failed", There, "No answer"],
    ],
    tips: [
      `Check that ${THERE} is on and not asleep`,
      "Check that gwt is running and Phone connection is on",
      "Check that the date and time are set automatically on both",
    ],
  },
  direct: {
    title: "These networks do not allow a direct connection",
    text: `${There} answered, but this ${HERE} could not reach it. gwt never sends your screen through another place.`,
    tips: atDesk
      ? ["Use the same network as that computer", "Or turn off a VPN, if one is on"]
      : ["Use the same Wi-Fi as your computer", "Or switch between Wi-Fi and mobile data"],
    // Each side's kinds of address, which tell why; never an address itself.
    checks: ({ phone, computer } = {}) => [
      ["done", `This ${HERE}`, phone || "Online"],
      ["done", There, computer ? `Answered, ${computer}` : "Answered"],
      ["failed", "Direct connection", "Blocked"],
    ],
  },
  expired: {
    title: "This code has expired",
    text: `On ${THERE}, choose New code, then ${atDesk ? "copy" : "scan"} it.`,
    scan: true,
  },
  declined: {
    title: `Not allowed on ${THERE}`,
    text: `The ${HERE} was declined or the time ran out. To connect, show a new code on ${THERE} and ${atDesk ? "copy" : "scan"} it.`,
    scan: true,
  },
  invalid: {
    title: "gwt could not trust the answer",
    text: "What arrived did not match the computer you paired, so nothing was sent to it.",
    tips: [`Show a new code on ${THERE} and ${atDesk ? "copy" : "scan"} it`, `Update gwt on ${THERE}`],
    scan: true,
  },
  // The record stays: only the computer's own word ends it, and GitHub's
  // answer does not say who took the key back.
  key: {
    title: name => `GitHub no longer lets this ${HERE} reach ${name}`,
    text: `${There} may have ended this ${HERE}’s access, or its key was taken back for another reason. Nothing was removed from this ${HERE}.`,
    tips: [`If it stays like this, show a new code on ${THERE} and ${atDesk ? "copy" : "scan"} it`],
  },
  page: {
    title: `gwt could not open on this ${HERE}`,
    text: `This is a problem with this page, not with ${THERE}.`,
    tips: ["Open gwt again in a few minutes"],
  },
  ended: {
    title: name => (name === There ? `This ${HERE}’s access has ended` : `This ${HERE}’s access to ${name} has ended`),
    text: `It was turned off on ${THERE}, or 90 days have passed. To use it again, ${atDesk ? "copy" : "scan"} a new code.`,
    scan: true,
  },
};

/// Keep why this computer could not be reached.
function takeNote(computer, error) {
  // It was added again meanwhile, and this is about what was there before.
  if (nowOf(computer).deviceId !== computer.deviceId) return;
  if (error?.kind === "ended") {
    // Only this one: the others know nothing of it.
    keep(endedOf(nowOf(computer)));
    endComputer(computer).catch(() => {});
  } else if (TROUBLES[error?.kind]) {
    troubles.set(placeOf(computer), { kind: error.kind, at: Date.now() });
  }
}

function explain(error, pairing = false) {
  hold();
  // Only a check that failed may say that the computer cannot be trusted.
  const known = FAILURES[error?.kind] ?? FAILURES.page;
  // GitHub refusing a code just read means that the code is no longer good.
  const failure = pairing && ["ended", "key"].includes(error?.kind) ? FAILURES.expired : known;
  const computer = remembered;
  if (computer && failure !== FAILURES.expired) {
    takeNote(computer, error);
    together.pause(placeOf(computer));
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
      : [again ? ["Try again", () => (computer ? resume() : begin())] : [atDesk ? "Use a new code" : "Scan a code", askToScan], ...toComputers()],
  });
  // Looking at the phone again is a try of its own, unless a code is needed.
  if (!rescan && !pairing) attempt = null;
  if (error?.kind === "computer" && computer && !pairing) askAnew(computer);
}

/// Nobody has to press "Try again" for a computer that sleeps, starts or
/// updates. With every try GitHub is asked, so this ends after a while.
let anew = 0;
let asksAnew;
function askAnew(computer) {
  clearTimeout(asksAnew);
  if ((anew += 1) > ANEW_TIMES) return;
  asksAnew = setTimeout(() => {
    if (attempt || session || !remembered || !samePlace(remembered, computer) || document.visibilityState !== "visible") return;
    resume();
  }, ANEW_MS);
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
    if (document.visibilityState !== "visible") {
      // What is typed now must not arrive when they look the next time.
      if (shown) learnt(shown, false);
      return together.rest();
    }
    lookedAt = Date.now();
    anew = 0;
    // Its last screens stay as long as after any other loss, from now on.
    if (shown?.away) since(shown);
    if (session) return ask(session.link, session.connection);
    for (const link of together.links.values()) if (link.connection) ask(link, link.connection);
    newest = renew();
    if (attempt?.pausing) return resume();
    if (attempt) return;
    // What the person writes in the list stays, and it goes on from there.
    if (together.links.size) return lookAround();
    // The storage may not answer after the phone changed networks.
    if (remembered) resume();
    else if (!computers || listed().length === 1) begin();
    else if (root.querySelector(".computers")) lookAround();
  });
  newest = renew();
  begin();
} else {
  screen({ tone: "warn", mark: "!", title: "Open gwt by itself", text: "It does not work inside another page." });
}
