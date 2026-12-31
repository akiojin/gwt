import { createUiStateStore } from "./ui-state-store.js";
import { CONNECTION_OVERLAY_GRACE_MS, LONG_OUTAGE_MS, stillLost } from "./connection-overlay.js";
import { clockOf } from "./time-format.js";
import { say, said } from "./say.js";

// What is wrong with gwt as a whole, told where the person already reads: one
// small line in the chat, and a mark on Home everywhere else
// (pm-conversation-home FR-035). It is one line per cause that changes in
// place; when the cause is gone, a line of the past stays in the chat.

// provider-rate-limit-reset FR-011. Only a wait of a day or more is worth it,
// like in what the Project Manager reads (`provider.reset.proposals`).
const WORTH_A_RESET_MS = 24 * 60 * 60 * 1000;
export function freeResetHint({ provider, until, now = Date.now() }) {
  if (provider !== "codex") return "";
  const at = typeof until === "number" ? until : Date.parse(until);
  if (at - now < WORTH_A_RESET_MS) return "";
  return ` ${say`Codex sometimes gives a free reset. Ask the Project Manager to look for one.`}`;
}

const PAST_KEPT = 5;

const COPY = {
  lost: { title: say`Connection to gwt was lost`, text: say`Reconnecting by itself. Until it is back, what you type or press here does not reach gwt. The running tasks go on.`, steps: [] },
  back: say`Connected again. This page shows the current state.`,
  limit: until => ({ title: say`GitHub's request limit is reached. New tasks start from ${until}`, text: say`The running tasks go on.`, steps: [] }),
  signedOut: { title: say`gwt is signed out of GitHub`, steps: [],
    text: say`It cannot start new tasks or merge changes until you sign in again. The running tasks go on.`,
    action: { id: "github-sign-in", label: say`Sign in to GitHub` } },
  permission: missing => ({ title: say`GitHub needs one more permission from you`, steps: [],
    text: say`Your sign-in lacks: ${missing.join(", ")}. gwt cannot merge every change until you add it. The running tasks go on.`,
    action: { id: "github-permission", label: say`Add permission` } }),
  install: repository => ({ title: say`Install gwt's GitHub App on ${repository}`, steps: [],
    text: say`Until then, gwt's pull requests here carry your own name, and GitHub does not let you approve them.`,
    actions: [{ id: "github-app-install", label: say`Install the App` }, { id: "github-app-later", label: say`Not now` }] }),
  installed: name => say`gwt writes here as ${name} now. You can approve its pull requests.`,
  appStopped: (reason, until, check) => ({ title: say`gwt cannot write to GitHub`, steps: [],
    text: [check?.asking ? say`Asking GitHub…` : check ? say`Asked GitHub again: ${said(check.error)}` : "", said(reason),
      until ? say`gwt does not use your own login instead, so nothing is written there until the App works again. It tries again by itself after ${until}. The running tasks go on.`
        : say`gwt does not use your own login instead, so nothing is written there until the App works again. It tries again by itself with the next thing it writes. The running tasks go on.`].filter(Boolean).join(" "),
    ...(check?.asking ? {} : { action: { id: "github-app-retry", label: say`Try again now` } }) }),
  appWrites: say`gwt can write to GitHub again.`,
  signedIn: say`gwt is signed in to GitHub again.`,
  automaticOff: (names, all) => ({ steps: names.length > 2 && !all ? names : [],
    title: all ? say`Run automatically is off in every project` : names.length > 2 ? say`Run automatically is off in ${names.length} projects`
      : names.length === 2 ? say`Run automatically is off in ${names[0]} and ${names[1]}` : say`Run automatically is off in ${names[0]}`,
    text: all ? say`No task starts by itself, not even what went on before gwt was closed. To turn it on, press Start in Projects.`
      : say`No task starts there by itself, not even what went on before gwt was closed. To turn it on, press Start in Projects.`,
    action: { id: "open-projects", label: say`Open Projects` } }),
  limitOver: say`GitHub's request limit is over. New tasks can start.`,
  accountsFull: (until, hint) => ({ title: say`Every chosen account is at its limit`, steps: [],
    text: `${until ? say`gwt does not switch to another account. It goes on by itself when the first one has room again at ${until}.`
      : say`gwt does not switch to another account. It goes on by itself when one of them has room again.`}${hint}`,
    action: { id: "choose-accounts", label: say`Choose again` } }),
  accountsUnusable: { title: say`The chosen accounts cannot be used now`, steps: [],
    text: say`This project uses only the ones chosen for it. It goes on when you choose again, or when one of them can be used.`,
    action: { id: "choose-accounts", label: say`Choose again` } },
  accountsBack: say`This project has an account it can use again.`,
};


export function createChatNotices({ setTimeoutFn, clearTimeoutFn, now = () => Date.now() }) {
  const store = createUiStateStore({ live: [], past: [] });
  let lostAt = null;
  let lostTimer = null;
  let limitUntil = null;
  let limitTimer = null;
  let accounts = null;
  let automaticOff = "[[],false]";
  let signIn = null;
  let appStop = null;
  let stopped = null;

  const show = (id, tone, copy) => store.update(state => ({
    ...state, live: [...state.live.filter(notice => notice.id !== id), { id, tone, ...copy }],
  }));
  const settle = (id, text) => store.update(state => {
    if (!state.live.some(notice => notice.id === id)) return state;
    return { live: state.live.filter(notice => notice.id !== id),
      past: [...state.past, { id: `${id}-${now()}`, at: now(), text }].slice(-PAST_KEPT) };
  });
  const drop = id => store.update(state => (state.live.some(notice => notice.id === id)
    ? { ...state, live: state.live.filter(notice => notice.id !== id) } : state));
  const endLimit = () => {
    if (limitTimer !== null) clearTimeoutFn(limitTimer);
    limitTimer = null;
    limitUntil = null;
    settle("github-limit", COPY.limitOver);
  };

  return {
    store,
    // A quick reconnect shows nothing.
    setConnected(connected) {
      if (connected) {
        if (lostTimer !== null) clearTimeoutFn(lostTimer);
        lostTimer = null;
        lostAt = null;
        settle("connection", COPY.back);
      } else if (lostAt === null) {
        lostAt = now();
        lostTimer = setTimeoutFn(() => {
          show("connection", "wait", COPY.lost);
          lostTimer = setTimeoutFn(() => {
            lostTimer = null;
            show("connection", "error", stillLost(lostAt));
          }, LONG_OUTAGE_MS);
        }, CONNECTION_OVERLAY_GRACE_MS);
      }
    },
    // `accountsWaiting` of the project on this page (tools-and-accounts FR-033).
    setAccounts(waiting) {
      const next = waiting ? `${waiting.reason}:${waiting.until || ""}:${waiting.provider || ""}` : null;
      if (next === accounts) return;
      accounts = next;
      if (!waiting) settle("accounts", COPY.accountsBack);
      else if (waiting.reason === "limit") show("accounts", "wait", COPY.accountsFull(waiting.until && clockOf(waiting.until), freeResetHint({ ...waiting, now: now() })));
      else show("accounts", "error", COPY.accountsUnusable);
    },
    // The open projects whose "Run automatically" is off, by name, out of how
    // many (FR-066). On again needs no word: what goes on says it itself.
    setAutomaticOff(names, total) {
      const all = total > 1 && names.length === total, next = JSON.stringify([names, all]);
      if (next === automaticOff) return;
      automaticOff = next;
      if (names.length) show("automatic-off", "wait", COPY.automaticOff(names, all));
      else drop("automatic-off");
    },
    // What github-apps.js says of this project's repository
    // (github-identity-separation FR-052).
    setAppGuide(guide) {
      if (guide?.repository) show("github-app-install", "wait", COPY.install(guide.repository));
      else if (guide?.done) settle("github-app-install", COPY.installed(guide.done));
      else drop("github-app-install");
    },
    // `github_sign_in` of every catalog, or what a check just found
    // (github-api-budget FR-012); the same problem adds nothing.
    setGithubSignIn(problem) {
      const next = problem ? [problem.problem, ...(problem.missing ?? [])].join() : null;
      if (next === signIn) return;
      signIn = next;
      if (!problem) settle("github-sign-in", COPY.signedIn);
      else show("github-sign-in", "error", problem.problem === "signed_out" ? COPY.signedOut : COPY.permission(problem.missing));
    },
    // `github_app_stop` of every catalog, when this project writes with that App
    // (github-identity-separation FR-053). A new time changes the same line.
    setAppStop(stop) {
      const next = stop ? `${stop.reason}:${stop.retry_at}` : null;
      if (next === appStop) return;
      appStop = next;
      stopped = stop;
      if (!stop) settle("github-app-stop", COPY.appWrites);
      else show("github-app-stop", "error", COPY.appStopped(stop.reason, stop.retry_at * 1000 > now() ? clockOf(stop.retry_at * 1000) : ""));
    },
    // What became of a check the person asked for: `{ asking }` or `{ error }`.
    setAppCheck(check) {
      if (!stopped) return;
      if (!check.asking && !check.error) settle("github-app-stop", COPY.appWrites);
      else show("github-app-stop", "error", COPY.appStopped(stopped.reason, "", check));
    },
    // `github_limit` of every catalog; the same limit adds nothing.
    setGithubLimit(limit) {
      const until = Date.parse(limit?.until);
      if (!(until > now())) {
        if (limitUntil !== null) endLimit();
        return;
      }
      if (until === limitUntil) return;
      limitUntil = until;
      if (limitTimer !== null) clearTimeoutFn(limitTimer);
      limitTimer = setTimeoutFn(endLimit, until - now());
      show("github-limit", "wait", COPY.limit(clockOf(until)));
    },
  };
}

// gwt cannot write to GitHub for this project, for the screens that show its
// tasks (github-identity-separation FR-053).
export const githubStopOf = ({ live }) => live.find(({ id }) => id === "github-app-stop") ?? null;

// The mark on Home: the most pressing notice in a few words. What concerns one
// project is told in its own chat, and what the person chose is no trouble.
const UNMARKED = ["accounts", "github-app-install", "github-app-stop", "automatic-off"];
export function noticeMark(all) {
  const live = all.filter(({ id }) => !UNMARKED.includes(id));
  const notice = live.find(({ tone }) => tone === "error") ?? live[0];
  return notice ? { tone: notice.tone, label: notice.title } : null;
}
