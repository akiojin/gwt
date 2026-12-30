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
  created: { icon: "done", tone: "done", text: "Ready", detail: "", action: "" },
  not_created: { icon: "decision", text: "Not created yet", detail: "", action: "Create on GitHub" },
  waiting: { icon: "activity", text: "Continue on GitHub", detail: "The registration page can be used for one hour.", action: "Open GitHub again" },
  not_returned: { icon: "warning", tone: "waiting", text: "GitHub did not come back", detail: "An hour has passed since the registration page was opened. The App may exist on GitHub: if it is in your list, delete it before you start again.", action: "Start again", link: "Check your GitHub Apps" },
  key_missing: { icon: "error", tone: "error", text: "This computer has no key", detail: "", action: "" },
  wrong_account: { icon: "error", tone: "error", text: "Belongs to another account", detail: "An App works only for the account it was made under. A new one takes its place, and this one moves to “Apps left on GitHub”.", action: "Make a new App" },
  not_installed: { icon: "warning", tone: "waiting", text: "Not installed on this repository", detail: "Choose the repository on GitHub and press Install.", action: "Install on GitHub" },
  permissions_missing: { icon: "warning", tone: "waiting", text: "Permissions are missing", detail: "Accept the permissions on GitHub.", action: "Review on GitHub" },
  write_stopped: { icon: "error", tone: "error", text: "Writing stopped", detail: "", action: "Try again" },
  ready: { icon: "done", tone: "done", text: "Ready", detail: "", action: "" },
};
/** Where the person put the install guide of a project away. */
const GUIDE_LATER_KEY = "gwt.githubAppGuide.later:";
/** The App is there, whatever else is missing. */
const MADE = ["created", "key_missing", "not_installed", "permissions_missing", "write_stopped", "ready"];

const COPY = {
  app: "gwt's GitHub App",
  create: "Create", view: "Details", fix: "Fix", useHere: "Use it here",
  why: "Pull requests and issues that gwt writes carry the App's name instead of yours. GitHub does not let you approve your own pull requests, but you can approve the App's.",
  approve: "You can approve the pull requests gwt makes.",
  installFirst: "Ready to install. Once it is on a project's repository, you can approve the pull requests gwt makes there.",
  chooseFirst: "Installed here. gwt still writes with your own login: choose the App under “Name on GitHub” in the project's settings.",
  offer: "Once it is made and installed on a project's repository, you can approve the pull requests gwt makes there.",
  look: { title: "On GitHub", sample: "Add a tab for each task.", signed: "Claude Code · session 1a2b3c4d · PM of your-project" },
  stepsTitle: "What you press on GitHub",
  steps: [["Create GitHub App", "gwt has filled in the name and the permissions."], ["Install", "Check the repository first."]],
  writes: ["Can write", "Issues, pull requests and commits. Not the repository's settings."],
  where: "Can be installed",
  name: "Name",
  repository: "Repository",
  installed: "Installed on", nowhere: "No repository yet. A project whose repository is yours offers it in its chat and in its settings.",
  key: ["Key", "Only in this computer's credential store. Agents never get it."],
  lostKey: ["Lost a computer?", "Delete only its key on GitHub: the one whose fingerprint none of your other computers shows here.", "See the keys on GitHub"],
  missing: "Missing",
  giveKey: {
    lead: "The App you made on another computer was found, so you do not need a new one. Make a key for this computer to use it here too.",
    own: ["Key", "Each computer has its own. gwt never copies one from another computer, so if you lose a computer you delete only its key."],
    steps: [
      ["Make a key for this computer on GitHub", "The App's page opens. Press “Generate a private key” and GitHub saves a file."],
      ["Give the file to gwt", "Choose the .pem file you just downloaded."],
      ["gwt checks it with GitHub", "The key then goes into this computer's credential store."],
    ],
    open: "Open GitHub", choose: "Choose the file", again: "Open GitHub again",
    tooLarge: "This is not a private key. Choose the .pem file GitHub saved.",
    failed: "gwt could not take the file. Try again.",
    done: "You can use the App on this computer now. Delete the file you downloaded: gwt no longer needs it.",
  },
  once: "You make it once and use it for all your projects. Until then, gwt writes with your own login.",
  thenInstall: "After that, you install it on the repository of each project. The project's chat offers it.",
  gist: "gwt also saves the App's name and number in a secret gist of yours, so that gwt on your other computers finds the App. No key goes there.",
  other: "Already made it on another computer?", addKey: "Add a key for this computer",
  remove: "Remove the App…",
  later: "Later",
  close: "Close",
  busy: "Asking GitHub…",
  loading: "Loading…",
  cannot: "Not possible here",
  elsewhere: "Open gwt in a browser on the computer it runs on, and start the setup there.",
  blocked: "Your browser blocked the new tab.",
  openGithub: "Open GitHub", check: "Check again",
  offline: "Not connected to gwt. Try again once the connection is back.",
  lost: "The connection was lost before gwt answered. Check the state below.",
  removal: {
    cancel: "Keep it", confirm: "Remove the App", here: "Only this computer",
    hereHelp: "“Only this computer” deletes just the key here, and the App stays for your other computers. Delete that key on GitHub too: it is the one with this fingerprint.",
  },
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
  setup: {
    why: "Lets you approve the pull requests gwt makes, once it is installed on a project's repository.",
    signIn: "Once you sign in to GitHub, gwt looks for one you made on another computer.",
    looking: "Looking on GitHub for one you made on another computer…",
    none: "None from another computer was found.",
    known: "Did you make one on another computer?", byId: "Find it by its App ID",
    create: "Create", go: "Continue",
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
  where: account => (account ? `Only under ${account}` : "Only under your own account"),
  impossible: reason => `${reason} gwt writes with your own login.`,
  found: name => `Found ${name}, which you made on another computer.`,
  made: name => `${name} is ready. Once it is installed on a project's repository, you can approve the pull requests gwt makes there. The project's chat offers it.`,
  writes: name => `gwt writes as ${name} where it is installed and chosen. You can approve its pull requests there.`,
  otherOwner: account => `This repository belongs to ${account}. gwt's App is made under your own account, so gwt writes here with your own login.`,
  used: count => (count === 1 ? "used by 1 project" : `used by ${count} projects`),
  start: repository => `Once it is ready, gwt writes to ${repository} with it. You can change that for each project in its settings.`,
  stopped: reason => `gwt cannot write to GitHub now, and does not use your login instead. ${reason}`,
  notYet: "GitHub still does not let the App write here.",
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
/** The App of the person's own account, and the one for this project's
 * repository, which is usually the same. The others go by their record. */
const MINE = "mine";
const HERE = "here";
/** A key file is under 4 KB. */
const KEY_BYTES = 16 * 1024;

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
  const here = key === HERE || key === MINE;
  const done = app.status === "ready" || app.status === "created";
  const link = here ? status.link : COPY.openGithub;
  return {
    key, recordId: app.record_id || null, status: app.status, icon: status.icon, tone: status.tone || "", text: status.text,
    action: here || !status.action ? status.action : COPY.check, pressesHere: here && status.action !== "" && app.status !== "write_stopped",
    done, needsKey: here && app.status === "key_missing",
    installedOn: app.installed_on || [], settingsUrl: app.settings_url || "",
    title: here ? COPY.app : SAY.account(app.account), account: app.account, repository: app.repository,
    detail: app.write_stop || status.detail, link: link && app.repair_url ? { text: link, url: app.repair_url } : null,
    name: app.name || "", bot: app.bot_login || "", missing: app.missing_permissions?.join(", ") || "",
    fingerprint: app.key_fingerprint || "", keysUrl: app.key_fingerprint && app.settings_url || "",
    used, usedText: used.length ? SAY.used(used.length) : "", made,
    open: app.status === "not_created" ? COPY.create : done ? COPY.view : app.status === "key_missing" ? COPY.useHere : COPY.fix,
  };
}

function pageView(state, local) {
  const { view, pending, givingKey, tab } = state;
  const mine = view ? appRow(view.mine, MINE) : null;
  const here = view?.app ? appRow(view.app, HERE) : null;
  // An App is made only under the person's own account.
  // Whose account that is, gwt knows once it has looked for an App.
  const owned = here && (here.recordId || here.account.toLowerCase() === mine.account.toLowerCase());
  // A dialog that was open before that has nothing left to offer.
  const sheet = state.sheet?.key === HERE && here && !owned ? null : state.sheet;
  const others = (view?.others || []).map(app => appRow(app, app.record_id));
  const apart = here?.recordId && here.recordId !== mine.recordId ? [here] : [];
  const open = sheet && [mine, here, ...others].find(row => row?.key === sheet.key);
  const cannot = !view ? "" : !local ? COPY.elsewhere : view.unavailable || "";
  const uses = view?.identity.kind === "app";
  return {
    copy: COPY, loaded: Boolean(view), busy: Boolean(pending || givingKey), error: state.error || state.unread, tab, cannot,
    repository: view?.repository || "", uses, here, apps: mine ? [mine, ...apart, ...others] : [],
    owned: Boolean(owned),
    // Said in place of the way to an App here.
    otherOwner: !here || owned ? "" : mine.account ? SAY.otherOwner(here.account) : COPY.identity.ownHelp,
    setup: setupRow(state, mine, cannot),
    leftovers: view ? view.leftovers.map(leftoverRow) : [],
    // Made and usable here, but not on this project's repository: until then
    // gwt writes with the person's own login (FR-052).
    guide: owned && !uses && !cannot && here.status === "not_installed" ? { repository: here.repository }
      : uses && here?.status === "ready" ? { done: here.bot } : null,
    stopped: uses && here && here.status !== "ready" ? SAY.stopped(here.detail || here.text) : "",
    sheet: sheet ? {
      row: open || null, title: open?.title || COPY.app,
      given: Boolean(sheet.given && open?.done),
      // The step the person is at: make the key, give the file, or wait.
      step: state.givingKey ? 3 : sheet.visited ? 2 : 1,
      where: open ? SAY.where(open.account) : "",
      done: open?.key === MINE && !open.installedOn.length ? COPY.installFirst : open?.key === HERE && !uses ? COPY.chooseFirst : COPY.approve,
      start: open?.key === HERE && !uses ? SAY.start(open.repository) : "",
      removing: Boolean(sheet.removing && open),
      removeTitle: open ? SAY.removeTitle(open.name || open.account) : "", removeNotes: open ? SAY.removeNotes(open.used) : [],
    } : null,
    asking: state.asking,
  };
}

/** The one line of the first setup (FR-051). */
function setupRow(state, row, cannot) {
  const words = COPY.setup;
  const ready = Boolean(row?.done);
  const none = !row || row.status === "not_created";
  const looking = none && state.signedIn && !state.looked;
  // Without a place for the key, the setup goes on without the App.
  if (!ready && state.view?.unavailable) {
    return { ready, impossible: true, looking: false, text: SAY.impossible(state.view.unavailable), button: "", disabled: true, byId: false, error: "" };
  }
  return {
    ready, impossible: false, looking: looking && !cannot,
    text: ready ? (row.installedOn.length ? SAY.writes : SAY.made)(row.bot) : !state.signedIn ? `${words.why} ${words.signIn}` : cannot || (looking ? words.looking
      : none ? `${words.why} ${words.none}` : row.needsKey ? SAY.found(row.bot || row.name) : row.text),
    button: ready || (looking && !cannot) ? "" : none ? words.create : row.needsKey ? COPY.useHere : words.go,
    disabled: !state.signedIn || Boolean(cannot),
    byId: none && state.signedIn && !looking && !cannot,
    error: state.sheet ? "" : state.error || state.unread,
  };
}

export function createGithubApps({ document, window, send, signal, post = postForm }) {
  const local = LOOPBACK.has(window.location.hostname);
  const state = createUiStateStore({ view: null, pending: false, error: "", unread: "", sheet: null, asking: false, tab: "", signedIn: true, looked: false, givingKey: false });
  const model = createUiStateStore(pageView(state.read(), local));
  const set = patch => {
    state.update(current => ({ ...current, ...(typeof patch === "function" ? patch(current) : patch) }));
    model.update(() => pageView(state.read(), local));
  };
  // Answers carry no request id: gwt answers each request once, so what was
  // asked is settled when none is left.
  let waiting = 0;
  let asked = false;
  let askedHere = false;
  // The file on its way: gwt first answers with the address that takes it.
  let file = null;
  let shown = 0;
  let timer = null;
  let page = null;
  let guided = false;
  let rechecked = null;
  const answerCheck = error => { const tell = rechecked; rechecked = null; tell?.({ error }); };

  function request(action, person = false) {
    if (send({ kind: "github_apps", action, ...(person && { person }) }) === "unavailable") return false;
    waiting += 1;
    return true;
  }
  // Another computer may have made the App already: asked once, unprompted.
  function look() {
    const { view, signedIn, looked } = state.read();
    if (!shown || !signedIn || !view || view.unavailable) return;
    if (view.mine.status !== "not_created") return;
    if (!asked) asked = request({ kind: "find" }, true);
    // What the App wrote in this repository names it too.
    else if (!askedHere && view.app?.status === "not_created" && view.app.account === view.mine.account) askedHere = request({ kind: "find" });
    else if (!looked) set({ looked: true });
  }
  // The key goes by a request of its own, which no answer to a read settles.
  const busy = () => Boolean(state.read().pending || state.read().givingKey);
  const watched = () => shown > 0 || Boolean(state.read().sheet);
  function read() {
    if (!waiting) request({ kind: "read" });
  }
  function act(action, person = false) {
    if (busy()) return false;
    const sent = request(action, person);
    set(sent ? { pending: true, error: "", tab: "" } : { error: COPY.offline });
    return sent;
  }
  const closePage = () => { if (page && !page.closed) page.close(); page = null; };
  const rowAt = key => { const { here, apps } = model.read(); return [here, ...apps].find(row => row?.key === key); };
  const check = row => ({ kind: "check", ...(row.recordId && { record_id: row.recordId }) });
  // Going on happens on GitHub, in a tab of its own.
  function goOut(key, action) {
    // Reserved while the press still counts as one: the answer comes later.
    page = window.open("about:blank", "_blank");
    if (page) page.opener = null;
    if (!act(action, key === MINE)) { closePage(); return; }
    set({ sheet: { key, visited: true } });
  }

  // Setting up goes on in another tab, and clearing away on its own.
  function follow() {
    window.clearTimeout(timer);
    const { view, sheet } = state.read();
    if (!view || !watched()) return;
    const moving = view.leftovers.some(left => left.stage !== "delete_registration" && !left.error);
    const away = sheet && ["waiting", "not_created", "not_installed"].includes(rowAt(sheet.key)?.status);
    if (moving || (away && (sheet.visited || rowAt(sheet.key).status === "waiting"))) timer = window.setTimeout(read, FOLLOW_MS);
  }
  // Back from GitHub: ask it what changed there, for the App on the screen.
  function returned() {
    if (!watched() || waiting || document.visibilityState === "hidden") return;
    const { sheet } = state.read();
    const row = sheet && rowAt(sheet.key);
    if (sheet?.visited && ["not_installed", "permissions_missing"].includes(row?.status)) act(check(row), row.key === MINE);
    else read();
  }
  window.addEventListener("focus", returned, { signal });
  document.addEventListener("visibilitychange", returned, { signal });
  signal?.addEventListener("abort", () => window.clearTimeout(timer));

  const actions = Object.freeze({
    open: key => { set({ sheet: { key }, error: "", tab: "" }); read(); },
    /** The one button of a status: set up, repair, or try again. */
    go(key) {
      const row = rowAt(key);
      if (!row || busy()) return;
      if (!row.pressesHere) act(check(row), key === MINE);
      else if (!model.read().cannot && (key !== HERE || model.read().owned)) goOut(key, { kind: "set_up" });
    },
    addKey: key => { if (!busy() && !model.read().cannot) goOut(key, { kind: "add_key" }); },
    // GitHub opens by the link itself; this only moves on to the next step.
    openedKeys: key => set({ sheet: { key, visited: true }, error: "" }),
    giveKey(key, chosen) {
      if (!chosen || busy() || model.read().cannot) return;
      if (chosen.size > KEY_BYTES) { set({ error: COPY.giveKey.tooLarge }); return; }
      if (!act({ kind: "add_key" }, key === MINE)) return;
      file = { chosen, key };
      set({ givingKey: true, sheet: { key, visited: true } });
    },
    askRemoval: removing => set(({ sheet }) => ({ sheet: { key: sheet.key, removing }, error: "" })),
    removeApp(key) {
      const id = rowAt(key)?.recordId;
      if (id && act({ kind: "remove", record_id: id })) set({ sheet: null });
    },
    forgetKey(key) {
      const id = rowAt(key)?.recordId;
      if (id && act({ kind: "forget_key", record_id: id })) set({ sheet: null });
    },
    closeSheet: () => set({ sheet: null, error: "", tab: "" }),
    useApp: () => act({ kind: "set_identity", identity: { kind: "app" } }),
    askLogin: asking => set({ asking, error: "" }),
    useLogin: () => { if (act({ kind: "set_identity", identity: { kind: "login" } })) set({ asking: false }); },
    retry: id => act({ kind: "retry_removal", record_id: id }),
    deleted: id => act({ kind: "confirm_deleted", record_id: id }),
    keep: id => act({ kind: "keep_registration", record_id: id }),
  });

  async function giveFile(path) {
    const { chosen, key } = file;
    file = null;
    let error;
    try {
      const url = new URL(path, window.location.href);
      const answer = await post(url.pathname, { ticket: url.searchParams.get("ticket"), answer: "json", key: await chosen.text() });
      error = answer.error || "";
    } catch {
      error = COPY.giveKey.failed;
    }
    // The person may have opened the dialog of another App meanwhile.
    set(({ sheet, error: other }) => sheet && sheet.key !== key
      ? { pending: false, givingKey: false, error: other }
      : { pending: false, givingKey: false, error, sheet: sheet && { ...sheet, given: !error } });
    read();
  }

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

  const later = project => { try { return window.localStorage.getItem(GUIDE_LATER_KEY + project) !== null; } catch { return false; } };

  return Object.freeze({
    element,
    /**
     * Whether this project should offer to install the App: `onChange` gets
     * `{ repository }`, `{ done: name }` once gwt writes here as the App, or
     * null. gwt answers it from what it keeps; GitHub is not asked.
     */
    guide(project, onChange) {
      guided = true;
      let away = later(project);
      const tell = ({ guide }) => onChange(away && !guide?.done ? null : guide);
      model.subscribe(({ guide }) => JSON.stringify(guide), () => tell(model.read()));
      return Object.freeze({
        open: () => actions.open(HERE),
        // For good, in this browser. The project's settings keep the way.
        dismiss() {
          away = true;
          try { window.localStorage.setItem(GUIDE_LATER_KEY + project, "1"); } catch { /* asked again next time */ }
          tell(model.read());
        },
      });
    },
    /**
     * Ask GitHub again about this project's App. `onChange` gets
     * `{ asking: true }`, then `{ error }`, empty once gwt can write.
     */
    recheck(onChange) {
      if (rechecked || busy()) return;
      if (!request({ kind: "check" })) { onChange({ error: COPY.offline }); return; }
      rechecked = onChange;
      onChange({ asking: true });
    },
    /** This computer's Apps and what is left of removed ones. */
    mountApps: container => mount("github-apps", container),
    /** Whose name this project writes with. */
    mountIdentity: container => mount("github-identity", container),
    /**
     * The App's line of the first setup, with its dialogs. `onReady(settled,
     * possible)` says whether nothing is left to do for the App, and whether
     * this computer can use one at all, now and on every change.
     */
    mountSetup(container, { onReady = () => {} } = {}) {
      const stop = model.subscribe(
        ({ setup }) => (setup.ready ? "ready" : setup.impossible ? "impossible" : ""),
        settled => onReady(Boolean(settled), settled !== "impossible"),
      );
      const mounted = mount("github-app-setup", container);
      return Object.freeze({ unmount() { stop(); mounted.unmount(); } });
    },
    /** Whether the person is signed in to GitHub: gwt looks for the App then. */
    setSignedIn(signedIn) {
      if (state.read().signedIn === signedIn) return;
      if (signedIn) { asked = false; askedHere = false; }
      set({ signedIn, looked: false });
      if (!waiting) look();
    },
    received(event) {
      waiting = Math.max(0, waiting - 1);
      if (!waiting) answerCheck(event.error || (event.view?.app?.status === "ready" ? "" : SAY.notYet));
      const url = event.open;
      if (file) {
        const path = typeof url === "string" && url.startsWith("/github-app/key?") ? url : "";
        set(current => ({ view: event.view || current.view }));
        if (path) { giveFile(path); return; }
        if (waiting) return;
        file = null;
        set({ givingKey: false });
      }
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
      answerCheck(COPY.offline);
      closePage();
      // A key already on its way says itself what became of it.
      if (state.read().givingKey && !file) { set({ pending: false }); return; }
      file = null;
      set({ givingKey: false });
      if (state.read().pending) set({ pending: false, error: COPY.lost });
    },
    reconnected: () => { if (guided || watched()) read(); },
  });
}

async function postForm(path, fields) {
  const body = new FormData();
  for (const [name, value] of Object.entries(fields)) body.set(name, value);
  const response = await fetch(path, { method: "POST", body, credentials: "same-origin" });
  if (!response.ok) throw new Error(String(response.status));
  return response.json();
}
