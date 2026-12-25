import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";

// github-identity-separation FR-028 to FR-048: the one GitHub App that every
// agent, the Project Manager and gwt itself write with. The person makes and
// deletes it on GitHub; gwt prepares and clears away the rest. The React
// surface `GithubApps` draws it; this host owns the state, the rules and the
// strings.
//
// Every request is `{ kind: "github_apps", action }` and is answered to this
// page only with `{ view?, open?, error? }`. Neither a key nor a token is ever
// part of an answer.

const STATUS = {
  not_created: { icon: "decision", text: "Not created yet", detail: "", action: "Create on GitHub" },
  waiting: { icon: "activity", text: "Continue on GitHub", detail: "The registration page can be used for one hour.", action: "Open GitHub again" },
  not_returned: { icon: "warning", tone: "waiting", text: "GitHub did not come back", detail: "An hour has passed since the registration page was opened. The App may exist on GitHub: if it is in your list, delete it before you start again.", action: "Start again", link: "Check your GitHub Apps" },
  key_missing: { icon: "error", tone: "error", text: "This computer has no key", detail: "The App is on GitHub. Every computer has its own key: make one for this computer, and the others keep theirs.", action: "Add a key" },
  wrong_account: { icon: "error", tone: "error", text: "Belongs to another account", detail: "An App works only for the account it was made under. A new one takes its place, and this one moves to “Apps left on GitHub”.", action: "Make a new App" },
  not_installed: { icon: "warning", tone: "waiting", text: "Not installed on this repository", detail: "Choose the repository on GitHub and press Install.", action: "Install on GitHub" },
  permissions_missing: { icon: "warning", tone: "waiting", text: "Permissions are missing", detail: "Accept the permissions on GitHub.", action: "Review on GitHub" },
  write_stopped: { icon: "error", tone: "error", text: "Writing stopped", detail: "", action: "Try again" },
  ready: { icon: "done", tone: "done", text: "Ready", detail: "", action: "" },
};
/** The App is there, whatever else is missing. */
const MADE = ["key_missing", "not_installed", "permissions_missing", "write_stopped", "ready"];

const COPY = {
  app: "gwt's GitHub App",
  create: "Create", view: "Details", fix: "Fix",
  why: "Pull requests and issues that gwt writes carry the App's name instead of yours. GitHub does not let you approve your own pull requests, but you can approve the App's.",
  approve: "You can approve the pull requests gwt makes.",
  look: { title: "On GitHub", sample: "Add a tab for each task.", signed: "Claude Code · session 1a2b3c4d · PM of your-project" },
  stepsTitle: "What you press on GitHub",
  steps: [["Create GitHub App", "gwt has filled in the name and the permissions."], ["Install", "Check the repository first."]],
  writes: ["Can write", "Issues, pull requests and commits. Not the repository's settings."],
  where: "Can be installed",
  name: "Name",
  repository: "Repository",
  key: ["Key", "Only in this computer's credential store. Agents never get it."],
  lostKey: ["Lost a computer?", "Delete only its key on GitHub: the one whose fingerprint none of your other computers shows here.", "See the keys on GitHub"],
  missing: "Missing",
  once: "You make it once and use it for all your projects. Until then, gwt writes with your own login.",
  gist: "gwt also saves the App's name and number in a secret gist of yours, so that gwt on your other computers finds the App. No key goes there.",
  other: "Already made it on another computer?", addKey: "Add a key for this computer",
  remove: "Remove the App…",
  later: "Later",
  close: "Close",
  busy: "Asking GitHub…",
  loading: "Loading…",
  cannot: "Not possible here",
  elsewhere: "Open gwt in a browser on the computer it runs on, and start the setup there.",
  noRepository: "Open a project with a GitHub repository first. The App is made under the account that owns it.",
  blocked: "Your browser blocked the new tab.",
  openGithub: "Open GitHub", check: "Check again",
  offline: "Not connected to gwt. Try again once the connection is back.",
  lost: "The connection was lost before gwt answered. Check the state below.",
  removal: { cancel: "Keep it", confirm: "Remove the App" },
  identity: {
    title: "Name on GitHub",
    own: "Your own login", ownHelp: "What gwt writes carries your name too, so you cannot approve its pull requests.",
    app: "gwt's GitHub App", appHelp: "You can approve the pull requests gwt makes.",
    use: "Use gwt's App", back: "Use your own login",
    question: "Use your own login in this project?",
    questionHelp: "It applies from the next thing gwt writes. You can no longer approve gwt's pull requests yourself. You can go back at any time.",
    cancel: "Cancel",
    noRepository: "This project has no GitHub repository.",
  },
  leftovers: {
    title: "Apps left on GitHub",
    lead: "Apps you removed or made again. You delete the registration on GitHub yourself.",
    skipped: "not possible", yours: "your turn",
    working: "Clearing away…",
    retry: "Try again", deleted: "I deleted it", keep: "Keep the registration",
    keepHelp: "Without a key and an installation, nobody can write with it.",
  },
};

// Said about one App or account.
const SAY = {
  account: account => `gwt's GitHub App for ${account}`,
  where: account => `Only under ${account}`,
  used: count => (count === 1 ? "used by 1 project" : `used by ${count} projects`),
  start: repository => `Once it is ready, gwt writes to ${repository} with it. You can change that for each project in its settings.`,
  stopped: reason => `gwt cannot write to GitHub now, and does not use your login instead. ${reason}`,
  steps: ["Uninstall", "Delete the key", "Delete the registration"],
  failed: "gwt tries again by itself. The key stays until the App is uninstalled.",
  remains: "gwt cannot uninstall this App any more. Deleting the registration uninstalls it too.",
  unconfirmed: "gwt does not know whether GitHub made this App. If it is not in your list on GitHub, press “I deleted it”.",
  open: "Delete on GitHub",
  list: "Check your GitHub Apps",
  removeTitle: name => `Remove the GitHub App ${name}?`,
  removeNotes: used => [
    "This cannot be undone. gwt uninstalls the App from your repositories and deletes its key.",
    used.length ? `${used.join(", ")}: gwt writes with your own login from the next thing it writes, and you can no longer approve its pull requests yourself.` : "No project on this computer uses it.",
    "Other computers that use this App can no longer write with it.",
    "You delete the registration on GitHub yourself. Until then it is listed under “Apps left on GitHub”.",
    "Once the registration is deleted, GitHub probably shows “ghost” as the author of what gwt wrote. You can keep the registration instead.",
  ],
};

const STAGES = ["uninstall", "delete_key", "delete_registration"];
const FOLLOW_MS = 3_000;
const LOOPBACK = new Set(["localhost", "127.0.0.1", "[::1]"]);
/** The key of the App for this project's repository; the others go by their record. */
const HERE = "here";

function leftoverRow(left) {
  const at = STAGES.indexOf(left.stage);
  const yours = left.stage === "delete_registration";
  const lost = left.installation_may_remain || left.unconfirmed;
  return {
    id: left.record_id, name: left.name, yours,
    steps: SAY.steps.map((text, index) => ({
      text,
      state: index < at ? (lost ? "skipped" : "done") : index > at ? "next" : left.error ? "failed" : yours ? "yours" : "running",
    })),
    error: left.error ? `${left.error} ${SAY.failed}` : "",
    note: left.unconfirmed ? SAY.unconfirmed : yours && left.installation_may_remain ? SAY.remains : "",
    // GitHub refused the key: only the person can go on.
    canDelete: yours || left.installation_may_remain,
    deleteUrl: left.delete_url, deleteLabel: left.unconfirmed ? SAY.list : SAY.open,
    canRetry: !yours && Boolean(left.error), canKeep: left.can_keep,
  };
}

function appRow(app, key) {
  const status = STATUS[app.status] || STATUS.not_created;
  const used = app.used_by || [];
  const made = MADE.includes(app.status);
  // Setting up belongs to this project's App: another account's is only checked.
  const here = key === HERE;
  const link = here ? status.link : COPY.openGithub;
  return {
    key, recordId: app.record_id || null, status: app.status, icon: status.icon, tone: status.tone || "", text: status.text,
    action: here || !status.action ? status.action : COPY.check, pressesHere: here && status.action !== "" && app.status !== "write_stopped",
    title: here ? COPY.app : SAY.account(app.account), account: app.account, repository: app.repository,
    detail: app.write_stop || status.detail, link: link && app.repair_url ? { text: link, url: app.repair_url } : null,
    name: app.name || "", bot: app.bot_login || "", missing: app.missing_permissions?.join(", ") || "",
    fingerprint: app.key_fingerprint || "", keysUrl: app.key_fingerprint && app.settings_url || "",
    used, usedText: used.length ? SAY.used(used.length) : "", made,
    open: app.status === "not_created" ? COPY.create : app.status === "ready" ? COPY.view : COPY.fix,
  };
}

function pageView(state, local) {
  const { view, pending, sheet, tab } = state;
  const here = view?.app ? appRow(view.app, HERE) : null;
  const others = (view?.others || []).map(app => appRow(app, app.record_id));
  const open = sheet && [here, ...others].find(row => row?.key === sheet.key);
  const cannot = !view ? "" : !local ? COPY.elsewhere : view.unavailable || (here ? "" : COPY.noRepository);
  const uses = view?.identity.kind === "app";
  return {
    copy: COPY, loaded: Boolean(view), busy: Boolean(pending), error: state.error || state.unread, tab, cannot,
    repository: view?.repository || "", uses, here, others,
    leftovers: view ? view.leftovers.map(leftoverRow) : [],
    stopped: uses && here && here.status !== "ready" ? SAY.stopped(here.detail || here.text) : "",
    sheet: sheet ? {
      row: open || null, title: open?.title || COPY.app,
      where: open ? SAY.where(open.account) : "",
      start: open?.key === HERE && !uses ? SAY.start(open.repository) : "",
      removing: Boolean(sheet.removing && open),
      removeTitle: open ? SAY.removeTitle(open.name || open.account) : "", removeNotes: open ? SAY.removeNotes(open.used) : [],
    } : null,
    asking: state.asking,
  };
}

export function createGithubApps({ document, window, send }) {
  const local = LOOPBACK.has(window.location.hostname);
  const state = createUiStateStore({ view: null, pending: false, error: "", unread: "", sheet: null, asking: false, tab: "" });
  const model = createUiStateStore(pageView(state.read(), local));
  const set = patch => {
    state.update(current => ({ ...current, ...(typeof patch === "function" ? patch(current) : patch) }));
    model.update(() => pageView(state.read(), local));
  };
  // Answers carry no request id: gwt answers each request once, so what was
  // asked is settled when none is left.
  let waiting = 0;
  let looked = false;
  let shown = 0;
  let timer = null;
  let page = null;

  function request(action) {
    if (send({ kind: "github_apps", action }) === "unavailable") return false;
    waiting += 1;
    return true;
  }
  // Another computer may have made the App already: asked once, unprompted.
  function look() {
    if (!looked && shown && state.read().view?.app?.status === "not_created") looked = request({ kind: "find" });
  }
  const watched = () => shown > 0 || Boolean(state.read().sheet);
  function read() {
    if (!waiting) request({ kind: "read" });
  }
  function act(action) {
    if (state.read().pending) return false;
    const sent = request(action);
    set(sent ? { pending: true, error: "", tab: "" } : { error: COPY.offline });
    return sent;
  }
  const closePage = () => { if (page && !page.closed) page.close(); page = null; };
  const rowAt = key => { const { here, others } = model.read(); return [here, ...others].find(row => row?.key === key); };
  const check = row => ({ kind: "check", ...(row.recordId && { record_id: row.recordId }) });
  // Going on happens on GitHub, in a tab of its own.
  function goOut(key, action) {
    // Reserved while the press still counts as one: the answer comes later.
    page = window.open("about:blank", "_blank");
    if (page) page.opener = null;
    if (!act(action)) { closePage(); return; }
    set({ sheet: { key, visited: true } });
  }

  // Setting up goes on in another tab, and clearing away on its own.
  function follow() {
    window.clearTimeout(timer);
    const { view, sheet } = state.read();
    if (!view || !watched()) return;
    const moving = view.leftovers.some(left => left.stage !== "delete_registration" && !left.error);
    const away = sheet && ["waiting", "not_created", "key_missing", "not_installed"].includes(rowAt(sheet.key)?.status);
    if (moving || (away && (sheet.visited || rowAt(sheet.key).status === "waiting"))) timer = window.setTimeout(read, FOLLOW_MS);
  }
  // Back from GitHub: ask it what changed there, for the App on the screen.
  function returned() {
    if (!watched() || waiting || document.visibilityState === "hidden") return;
    const { sheet } = state.read();
    const row = sheet && rowAt(sheet.key);
    if (sheet?.visited && ["not_installed", "permissions_missing"].includes(row?.status)) act(check(row));
    else read();
  }
  window.addEventListener("focus", returned);
  document.addEventListener("visibilitychange", returned);

  const actions = Object.freeze({
    open: key => { set({ sheet: { key }, error: "", tab: "" }); read(); },
    /** The one button of a status: set up, repair, or try again. */
    go(key) {
      const row = rowAt(key);
      if (!row || state.read().pending) return;
      if (!row.pressesHere) act(check(row));
      else if (!model.read().cannot) goOut(key, { kind: "set_up" });
    },
    addKey: key => { if (!state.read().pending && !model.read().cannot) goOut(key, { kind: "add_key" }); },
    askRemoval: removing => set(({ sheet }) => ({ sheet: { key: sheet.key, removing }, error: "" })),
    removeApp(key) {
      const id = rowAt(key)?.recordId;
      if (id && act({ kind: "remove", record_id: id })) set({ sheet: null });
    },
    closeSheet: () => set({ sheet: null, error: "", tab: "" }),
    useApp: () => act({ kind: "set_identity", identity: { kind: "app" } }),
    askLogin: asking => set({ asking, error: "" }),
    useLogin: () => { if (act({ kind: "set_identity", identity: { kind: "login" } })) set({ asking: false }); },
    retry: id => act({ kind: "retry_removal", record_id: id }),
    deleted: id => act({ kind: "confirm_deleted", record_id: id }),
    keep: id => act({ kind: "keep_registration", record_id: id }),
  });

  // Placed by the page, outside the screens that open a dialog.
  const element = createDetachedIslandContainer(document);
  mountIsland("github-app-dialogs", element, { store: model, actions });

  function mount(name, container) {
    const host = createIslandContainer(container);
    const island = mountIsland(name, host, { store: model, actions });
    shown += 1;
    read();
    return Object.freeze({
      unmount() {
        shown -= 1;
        island.unmount();
        removeIslandContainer(host);
      },
    });
  }

  return Object.freeze({
    element,
    /** This computer's Apps and what is left of removed ones. */
    mountApps: container => mount("github-apps", container),
    /** Whose name this project writes with. */
    mountIdentity: container => mount("github-identity", container),
    received(event) {
      waiting = Math.max(0, waiting - 1);
      const url = event.open;
      const known = typeof url === "string" && (url.startsWith("/github-app/") || url.startsWith("https://github.com/"));
      if (known && page && !page.closed) page.location.href = new URL(url, window.location.href).href;
      else if (known) set({ tab: url });
      if (known) page = null;
      else if (!waiting) closePage();
      set(current => ({
        view: event.view || current.view,
        // What a press ran into stays until the next one; a failed read only
        // until gwt can read again.
        ...(current.pending ? { error: event.error || current.error } : { unread: event.error || "" }),
        pending: waiting ? current.pending : false,
      }));
      if (!waiting) look();
      follow();
    },
    connectionLost() {
      waiting = 0;
      closePage();
      if (state.read().pending) set({ pending: false, error: COPY.lost });
    },
    reconnected: () => { if (watched()) read(); },
  });
}
