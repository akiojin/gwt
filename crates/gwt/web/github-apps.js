import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { say, said } from "./say.js";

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
  created: { icon: "done", tone: "done", text: say`Ready`, detail: "", action: "" },
  not_created: { icon: "decision", text: say`Not created yet`, detail: "", action: say`Create on GitHub` },
  waiting: { icon: "activity", text: say`Continue on GitHub`, detail: say`The registration page can be used for one hour.`, action: say`Open GitHub again` },
  not_returned: { icon: "warning", tone: "waiting", text: say`GitHub did not come back`, detail: say`An hour has passed since the registration page was opened. The App may exist on GitHub: if it is in your list, delete it before you start again.`, action: say`Start again`, link: say`Check your GitHub Apps` },
  key_missing: { icon: "error", tone: "error", text: say`This computer has no key`, detail: "", action: "" },
  wrong_account: { icon: "error", tone: "error", text: say`Belongs to another account`, detail: say`An App works only for the account it was made under. A new one takes its place, and this one moves to “Apps left on GitHub”.`, action: say`Make a new App` },
  not_installed: { icon: "warning", tone: "waiting", text: say`Not installed on this repository`, detail: say`Choose the repository on GitHub and press Install.`, action: say`Install on GitHub` },
  permissions_missing: { icon: "warning", tone: "waiting", text: say`Permissions are missing`, detail: say`Accept the permissions on GitHub.`, action: say`Review on GitHub` },
  write_stopped: { icon: "error", tone: "error", text: say`Writing stopped`, detail: "", action: say`Try again` },
  ready: { icon: "done", tone: "done", text: say`Ready`, detail: "", action: "" },
};
/** Where the person put the install guide of a project away. */
const GUIDE_LATER_KEY = "gwt.githubAppGuide.later:";
/** The App is there, whatever else is missing. */
const MADE = ["created", "key_missing", "not_installed", "permissions_missing", "write_stopped", "ready"];

const COPY = {
  app: say`gwt's GitHub App`,
  create: say`Create`, view: say`Details`, fix: say`Fix`, useHere: say`Use it here`,
  why: say`Pull requests and issues that gwt writes carry the App's name instead of yours. GitHub does not let you approve your own pull requests, but you can approve the App's.`,
  approve: say`You can approve the pull requests gwt makes.`,
  installFirst: say`Ready to install. Once it is on a project's repository, you can approve the pull requests gwt makes there.`,
  chooseFirst: say`Installed here. gwt still writes with your own login: choose the App under “Name on GitHub” in the project's settings.`,
  offer: say`Once it is made and installed on a project's repository, you can approve the pull requests gwt makes there.`,
  look: { title: say`On GitHub`, sample: say`Add a tab for each task.`, signed: "Claude Code · session 1a2b3c4d · PM of your-project" },
  stepsTitle: say`What you press on GitHub`,
  // GitHub's own buttons, which are English in every language.
  steps: [["Create GitHub App", say`gwt has filled in the name and the permissions.`], ["Install", say`Check the repository first.`]],
  writes: [say`Can write`, say`Issues, pull requests and commits. Not the repository's settings.`],
  where: say`Can be installed`,
  name: say`Name`,
  repository: say`Repository`,
  installed: say`Installed on`, nowhere: say`No repository yet. A project whose repository is yours offers it in its chat and in its settings.`,
  key: [say`Key`, say`Only in this computer's credential store. Agents never get it.`],
  lostKey: [say`Lost a computer?`, say`Delete only its key on GitHub: the one whose fingerprint none of your other computers shows here.`, say`See the keys on GitHub`],
  missing: say`Missing`,
  giveKey: {
    lead: say`The App you made on another computer was found, so you do not need a new one. Make a key for this computer to use it here too.`,
    own: [say`Key`, say`Each computer has its own. gwt never copies one from another computer, so if you lose a computer you delete only its key.`],
    steps: [
      [say`Make a key for this computer on GitHub`, say`The App's page opens. Press “Generate a private key” and GitHub saves a file.`],
      [say`Give the file to gwt`, say`Choose the .pem file you just downloaded.`],
      [say`gwt checks it with GitHub`, say`The key then goes into this computer's credential store.`],
    ],
    open: say`Open GitHub`, choose: say`Choose the file`, again: say`Open GitHub again`,
    tooLarge: say`This is not a private key. Choose the .pem file GitHub saved.`,
    failed: say`gwt could not take the file. Try again.`,
    done: say`You can use the App on this computer now. Delete the file you downloaded: gwt no longer needs it.`,
  },
  once: say`You make it once and use it for all your projects. Until then, gwt writes with your own login.`,
  thenInstall: say`After that, you install it on the repository of each project. The project's chat offers it.`,
  gist: say`gwt also saves the App's name and number in a secret gist of yours, so that gwt on your other computers finds the App. No key goes there.`,
  other: say`Already made it on another computer?`, addKey: say`Add a key for this computer`,
  remove: say`Remove the App…`,
  later: say`Later`,
  close: say`Close`,
  busy: say`Asking GitHub…`,
  loading: say`Loading…`,
  cannot: say`Not possible here`,
  elsewhere: say`Open gwt in a browser on the computer it runs on, and start the setup there.`,
  blocked: say`Your browser blocked the new tab.`,
  openGithub: say`Open GitHub`, check: say`Check again`,
  offline: say`Not connected to gwt. Try again once the connection is back.`,
  lost: say`The connection was lost before gwt answered. Check the state below.`,
  removal: {
    cancel: say`Keep it`, confirm: say`Remove the App`, here: say`Only this computer`,
    hereHelp: say`“Only this computer” deletes just the key here, and the App stays for your other computers. Delete that key on GitHub too: it is the one with this fingerprint.`,
  },
  identity: {
    title: say`Name on GitHub`,
    own: say`Your own login`, ownHelp: say`What gwt writes carries your name too, so you cannot approve its pull requests.`,
    app: say`gwt's GitHub App`, appHelp: say`You can approve the pull requests gwt makes.`,
    use: say`Use gwt's App`, back: say`Use your own login`,
    question: say`Use your own login in this project?`,
    questionHelp: say`It applies from the next thing gwt writes. You can no longer approve gwt's pull requests yourself. You can go back at any time.`,
    cancel: say`Cancel`,
    noRepository: say`This project has no GitHub repository.`,
  },
  setup: {
    why: say`Lets you approve the pull requests gwt makes, once it is installed on a project's repository.`,
    signIn: say`Once you sign in to GitHub, gwt looks for one you made on another computer.`,
    looking: say`Looking on GitHub for one you made on another computer…`,
    none: say`None from another computer was found.`,
    known: say`Did you make one on another computer?`, byId: say`Find it by its App ID`,
    create: say`Create`, go: say`Continue`,
  },
  leftovers: {
    title: say`Apps left on GitHub`,
    lead: say`Apps you removed or made again. You delete the registration on GitHub yourself.`,
    skipped: say`not possible`, yours: say`your turn`,
    working: say`Clearing away…`,
    retry: say`Try again`, deleted: say`I deleted it`, keep: say`Keep the registration`,
    keepHelp: say`Without a key and an installation, nobody can write with it.`,
  },
};

// Said about one App or account.
const SAY = {
  account: account => say`gwt's GitHub App for ${account}`,
  where: account => (account ? say`Only under ${account}` : say`Only under your own account`),
  impossible: reason => `${reason} ${say`gwt writes with your own login.`}`,
  found: name => say`Found ${name}, which you made on another computer.`,
  made: name => say`${name} is ready. Once it is installed on a project's repository, you can approve the pull requests gwt makes there. The project's chat offers it.`,
  writes: name => say`gwt writes as ${name} where it is installed and chosen. You can approve its pull requests there.`,
  otherOwner: account => say`This repository belongs to ${account}. gwt's App is made under your own account, so gwt writes here with your own login.`,
  used: count => (count === 1 ? say`used by 1 project` : say`used by ${count} projects`),
  start: repository => say`Once it is ready, gwt writes to ${repository} with it. You can change that for each project in its settings.`,
  stopped: reason => `${say`gwt cannot write to GitHub now, and does not use your login instead.`} ${reason}`,
  notYet: say`GitHub still does not let the App write here.`,
  steps: [say`Uninstall`, say`Delete the key`, say`Delete the registration`],
  failed: say`gwt tries again by itself. The key stays until the App is uninstalled.`,
  remains: say`gwt cannot uninstall this App any more. Deleting the registration uninstalls it too.`,
  unconfirmed: say`gwt does not know whether GitHub made this App. If it is not in your list on GitHub, press “I deleted it”.`,
  open: say`Delete on GitHub`,
  list: say`Check your GitHub Apps`,
  removeTitle: name => say`Remove the GitHub App ${name}?`,
  removeNotes: used => [
    say`This cannot be undone. gwt uninstalls the App from your repositories and deletes its key.`,
    used.length ? say`${used.join(", ")}: gwt writes with your own login from the next thing it writes, and you can no longer approve its pull requests yourself.` : say`No project on this computer uses it.`,
    say`Other computers that use this App can no longer write with it.`,
    say`You delete the registration on GitHub yourself. Until then it is listed under “Apps left on GitHub”.`,
    say`Once the registration is deleted, GitHub probably shows “ghost” as the author of what gwt wrote. You can keep the registration instead.`,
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
    error: left.error ? `${said(left.error)} ${SAY.failed}` : "",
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
    detail: said(app.write_stop) || status.detail, link: link && app.repair_url ? { text: link, url: app.repair_url } : null,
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
  const cannot = !view ? "" : !local ? COPY.elsewhere : said(view.unavailable) || "";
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
    return { ready, impossible: true, looking: false, text: SAY.impossible(said(state.view.unavailable)), button: "", disabled: true, byId: false, error: "" };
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
      error = said(answer.error) || "";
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
      if (!waiting) answerCheck(said(event.error) || (event.view?.app?.status === "ready" ? "" : SAY.notYet));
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
        ...(current.pending ? { error: said(event.error) || current.error } : { unread: said(event.error) || "" }),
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
