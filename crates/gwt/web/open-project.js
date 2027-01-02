import { AUTOMATIC_REPORTS_NOTE } from "./control-explanations.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { formatElapsed } from "./time-format.js";
import { accountChoice } from "./project-execution-environments.js";
import { say, said } from "./say.js";

// Opening a project for the first time (first-run-setup FR-024 to
// FR-031): choose it, see what gwt found without changing anything, start.
// Rendered by the React surface `OpenProject`; this host owns the state and
// every string.

const SOURCES = Object.freeze(["github", "folder", "url"]);
const REQUEST_PREFIX = "open-view-";
/** Whether an answer belongs to this view, for the rest of the page. */
export const isOpenProjectRequest = id => String(id || "").startsWith(REQUEST_PREFIX);

const COPY = {
  heading: say`Open a project`,
  pick: {
    title: say`Where is it?`,
    lead: say`Choose it, and gwt looks inside before anything starts. Nothing changes yet.`,
    sources: { github: "GitHub", folder: say`This computer`, url: "URL" },
    query: say`Search GitHub repositories`,
    queryHint: say`owner/name, or words from it`,
    search: say`Search all of GitHub`,
    searchingLabel: say`Searching…`,
    none: say`No repository matches.`,
    own: say`Yours, the last changed first`,
    ownNone: say`None of yours matches. Search all of GitHub for others.`,
    listingLabel: say`Reading your repositories…`,
    found: say`On GitHub`,
    open: say`Open##state`, here: say`On this computer`,
    url: say`Address of the GitHub repository`,
    urlPlaceholder: "https://github.com/owner/name",
    path: say`Folder`,
    pathPlaceholder: say`Part of the name, or the full path`,
    folders: say`Beside your projects, the last changed first`,
    foldersNone: say`No folder here matches. Type its full path, or choose it.`,
    choose: say`Choose a folder…`,
    choosingLabel: say`Choosing…`,
    go: say`Look inside`,
    badUrl: say`This is not the address of a GitHub repository. Use https://github.com/owner/name.`,
  },
  check: {
    title: name => say`Looking inside ${name}`, lead: say`Nothing has changed.`, cancel: say`Cancel`,
    steps: { github: say`Look at the repository on GitHub`, folder: say`Read the folder`, branches: say`Read the branches`, tasks: say`Read the checks, the tasks and the instructions for agents` },
  },
  run: {
    title: name => say`Starting ${name}`, lead: say`The conversation with the Project Manager opens when this is done.`,
    copy: say`Copy the repository to this computer`, open: say`Open the project`,
  },
  confirm: {
    ready: name => say`${name} is ready to start`,
    readOnly: name => say`${name} can be opened to talk about it`,
    lead: say`The Project Manager and the agents use the settings of this computer.`,
    checkout: say`Each agent works in a folder of its own, so gwt first changes how this folder is laid out. It asks you once more before that, makes a backup, and puts everything back if it fails.`,
    readOnlyNote: say`You cannot write to this repository, so changes cannot be merged. The Project Manager can still talk about it. Ask the owner for the Write permission to go further.`,
    noGit: name => say`${name} is not under Git yet`,
    noGitLead: say`The Project Manager and the agents divide the work with Git's records. gwt starts them now, and the files in this folder stay as they are.`,
    keep: {
      label: say`Where to keep the project`,
      ways: [
        { id: "github", title: say`Also on GitHub`, text: say`In a private repository that only you can see. Tasks and automatic work need this.` },
        { id: "local", title: say`Only on this computer`, text: say`You can talk with the Project Manager. Tasks need GitHub.` },
      ],
      name: say`Name on GitHub`,
    },
    record: {
      label: say`Goes into the first record`,
      files: n => (n === 1 ? say`1 file` : say`${n} files`),
      nothing: say`Nothing yet. The folder is empty.`,
      leftOut: n => say`Left out (${n})`,
      leftOutNote: say`gwt leaves these where they are and keeps them out of Git.`,
      more: say`and more`,
      moreFiles: n => (n === 1 ? say`1 more file` : say`${n} more files`),
      why: { secret: say`It may hold a password or a key`, made_again: say`A tool makes it again`, large: say`Too large for GitHub`, repository: say`A Git repository of its own`, unreadable: say`It could not be read` },
      github: say`Create and continue`, local: say`Continue`, working: say`Working…`,
    },
    trust: {
      label: say`Do you trust the files in this project?`,
      text: say`Its settings, hooks and scripts can run on this computer without asking you first. Choose Trust only if you know who wrote them. gwt asks this once for each new project, before it starts.`,
      ways: [
        { id: "yes", title: say`Trust`, text: say`gwt tells Claude Code, Codex and Antigravity CLI for this project only, so the Project Manager and the agents do not stop to ask.` },
        { id: "no", title: say`Not now`, text: say`A tool that asks waits in its own terminal for your answer. Codex and Antigravity CLI do not ask in the folders that gwt makes for tasks, and Grok Build does not ask at all.` },
      ],
    },
    rows: { base: say`Starts from`, auto: say`Moves on by itself`, crew: say`Project Manager and agents`, place: say`Goes into`, accounts: say`Accounts` },
    baseNote: say`New tasks start from this branch and are merged back into it.`,
    crew: say`The same as on this computer.`,
    autoChecked: say`Changes that pass the required checks are merged after the Project Manager confirms them. You can pause it from Projects at any time.`,
    autoUnchecked: say`No task starts by itself yet: GitHub requires no check before a merge into this branch. You can still start tasks yourself.`,
    autoUnknown: say`No task starts by itself yet: the checks GitHub requires before a merge could not be read. You can still start tasks yourself.`,
    autoForced: say`No task starts by itself yet: GitHub allows force pushes to this branch. Turn them off on GitHub under Settings > Branches. You can still start tasks yourself.`,
    autoForcedUnknown: say`No task starts by itself yet: gwt could not check whether GitHub blocks force pushes to this branch. A repository administrator can check. You can still start tasks yourself.`,
    autoLocal: say`Not available: tasks need GitHub, and this project is only on this computer.`,
    autoReadOnly: say`Not available: you cannot write to this repository.`,
    autoOff: say`It opens stopped. You can talk with the Project Manager, and no task starts until you press Start in Projects.`,
    autoRuns: say`It goes on as before. You can pause it from Projects at any time.`,
    autoStopped: say`It is stopped, and stays so until you press Start in Projects.`,
    facts: say`What gwt found`,
    change: say`Change`,
    close: say`Close`,
    back: say`Choose another`,
    start: say`Start`,
    starting: say`Starting…`,
    again: say`Check again`,
    noSpace: (needed, free) => say`Changing the layout needs ${needed} for the backup, and ${free} is free. Free some space, then check again.`,
    taken: path => say`${path} already exists. Choose another place, or open that folder instead.`,
    locked: list => say`Git has locked ${list}, so the layout cannot change. Unlock it with "git worktree unlock", then check again.`,
    accountsGone: say`The accounts you chose for this project are gone. Choose again under Accounts.`,
    unread: say`Could not be read`,
    checkingBase: name => say`Looking at ${name}…`,
  },
  offline: say`The connection to gwt was lost. It continues when the connection is back.`,
};

function size(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  const at = bytes > 0 ? Math.min(Math.floor(Math.log10(bytes) / 3), units.length - 1) : 0;
  return `${(bytes / 1000 ** at).toFixed(at < 3 ? 0 : 1)} ${units[at]}`;
}

function repositoryOf(url) {
  const match = String(url).trim().match(/^(?:https?:\/\/|git@)?github\.com[/:]([\w.-]+)\/([\w.-]+?)(?:\.git)?\/?$/i);
  return match ? `${match[1]}/${match[2]}` : null;
}

// A folder is given by its path; anything else is part of a name.
const isPath = text => /^(?:~|\/|[A-Za-z]:|\\\\)/.test(text.trim());

// GitHub takes these letters in a name. The rest of a folder's name becomes hyphens.
const nameForGithub = name => name.normalize("NFKC").replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^[-.]+|-+$/g, "").slice(0, 100);

function factsOf(found) {
  const { unread } = COPY.confirm;
  const { issues, folder } = found;
  const facts = [
    ["GitHub", !found.repository ? say`Not on GitHub`
      : `${found.repository} · ${found.can_write === true ? say`you can write` : found.can_write === false ? say`read only` : say`your permission could not be read`}`],
    ...(!found.repository ? [] : [[say`Required checks`, found.required_checks == null ? unread : found.required_checks ? String(found.required_checks) : say`None`],
    ...(found.required_checks ? [[say`Force pushes`, found.force_push_refused == null ? unread : found.force_push_refused ? say`Refused` : say`Allowed`]] : []),
    [say`Open issues`, !issues ? unread : issues.open ? (issues.more ? say`${issues.open} or more` : String(issues.open)) : say`None`]]),
  ];
  if (issues?.outside) facts.push([say`From other people`, issues.outside === 1
    ? say`1 issue by people who cannot write to the repository` : say`${issues.outside} issues by people who cannot write to the repository`]);
  if (issues?.unconfirmed) facts.push([say`Author not confirmed`, issues.unconfirmed === 1 ? say`1 issue` : say`${issues.unconfirmed} issues`]);
  facts.push([say`Instructions for agents`, !found.instructions ? unread
    : found.instructions.length ? found.instructions.join(", ") : say`None. The Project Manager can propose one.`]);
  if (folder?.uncommitted) facts.push([say`Changes not committed`, say`${folder.uncommitted}. They stay as they are.`]);
  if (folder?.space) facts.push([say`Space for the backup`, say`${size(folder.space.needed_bytes)} needed, ${size(folder.space.free_bytes)} free`]);
  return facts.map(([label, value]) => ({ label, value }));
}

// Which accounts of this computer the project uses. With a single one there is
// nothing to choose, unless it was left out by a choice made here, and a
// project that was open before keeps its own choice.
function accountsToChoose({ environments, chosenBefore, accounts, accountsBefore }) {
  if (!environments || chosenBefore) return null;
  const choice = accountChoice(environments, accounts, accountsBefore);
  return choice.rows.length > 1 || !choice.same ? choice : null;
}

// The branches work could start from. With a single one there is nothing to choose.
function basesToChoose({ found, pendingBase }) {
  const names = [...new Set([found.base_branch, ...(found.branches || [])].filter(Boolean))];
  return names.length > 1 ? { busy: Boolean(pendingBase), value: pendingBase || found.base_branch || "", names: found.base_branch ? names : ["", ...names] } : null;
}

// What Start sends of the choice: nothing while the project uses the same
// accounts as this computer. A choice whose accounts are gone cannot start.
function chosenAccounts(state) {
  const choice = accountsToChoose(state);
  const ids = choice && !choice.same ? choice.rows.filter(row => row.on).map(row => row.id) : [];
  return ids.length ? { accounts: ids } : {};
}

// A folder that is not under Git: where its records are kept, and what goes
// into the first one (workspace-initialization FR-058 and FR-071 to FR-073).
function noGitView(state) {
  const { target, found, keep } = state;
  const copy = COPY.confirm;
  const words = copy.record;
  const { files = 0, left_out: leftOut = [], more_left_out: more = 0, refused = "" } = found.folder.first_record || {};
  const named = keep === "local" || Boolean(state.githubName);
  return {
    title: copy.noGit(target.name), lead: copy.noGitLead, note: "", warning: said(refused),
    keep: refused ? null : { ...copy.keep, value: keep, githubName: state.githubName },
    rows: refused ? [] : [{ id: "record", label: words.label, value: files ? words.files(files) : words.nothing }],
    factsTitle: words.leftOut(leftOut.length + more), factsNote: words.leftOutNote, factsOpen: leftOut.some(({ why }) => why === "secret"),
    facts: refused ? [] : [...leftOut.map(({ path, why }) => ({ label: path, value: words.why[why] || "" })),
      ...(more ? [{ label: words.more, value: words.moreFiles(more) }] : [])],
    back: copy.back, start: state.opening ? words.working : words[keep], again: refused ? copy.again : "",
    canStart: named && !state.opening && state.connected, showStart: !refused, opening: state.opening, choosing: state.choosing,
  };
}

// Whether tasks start by themselves here: GitHub has to require a check and to
// refuse force pushes, as the scheduler asks (first-run-setup FR-027).
function automaticStart({ required_checks: checks, force_push_refused: refused }) {
  const copy = COPY.confirm;
  if (checks == null) return copy.autoUnknown;
  if (!checks) return copy.autoUnchecked;
  if (refused == null) return copy.autoForcedUnknown;
  return refused ? copy.autoChecked : copy.autoForced;
}

function confirmView(state) {
  const { target, found } = state;
  const copy = COPY.confirm;
  const shape = found.folder?.shape;
  if (shape === "no_git") return noGitView(state);
  const local = Boolean(target.path) && !found.repository;
  const readOnly = found.can_write === false;
  const { space } = found.folder || {};
  const short = shape === "checkout" && space && space.free_bytes < space.needed_bytes;
  const locked = (shape === "checkout" && found.folder.locked) || [];
  const place = target.path ? "" : `${state.parent}/${target.name}`;
  const accounts = accountsToChoose(state);
  const blocked = short ? copy.noSpace(size(space.needed_bytes), size(space.free_bytes))
    : locked.length ? copy.locked(locked.join(", ")) : state.taken && place ? copy.taken(place)
      : accounts && !accounts.same && !accounts.rows.some(row => row.on) ? copy.accountsGone : "";
  const bases = basesToChoose(state);
  const rows = [
    {
      id: "base", label: copy.rows.base,
      value: state.pendingBase ? copy.checkingBase(state.pendingBase) : bases ? copy.baseNote : found.base_branch || copy.unread,
      mono: Boolean(found.base_branch) && !bases, pick: bases,
    },
    ...(target.path ? [] : [{ id: "place", label: copy.rows.place, value: place, mono: true, action: copy.change }]),
    ...(accounts ? [{
      id: "accounts", label: copy.rows.accounts, value: accounts.summary, action: state.showAccounts ? copy.close : copy.change,
      open: state.showAccounts, choice: accounts,
    }] : []),
    {
      id: "auto", label: copy.rows.auto,
      // A project gwt has a record of keeps how it was left.
      ...(!local && !readOnly && state.runs == null && { turn: { on: !state.stopped, label: copy.rows.auto } }),
      value: local ? copy.autoLocal : readOnly ? copy.autoReadOnly
        : state.runs != null ? (state.runs ? copy.autoRuns : copy.autoStopped) : state.stopped ? copy.autoOff : automaticStart(found),
      note: local || readOnly || state.stopped || state.runs === false ? "" : AUTOMATIC_REPORTS_NOTE,
    },
    { id: "crew", label: copy.rows.crew, value: copy.crew },
  ];
  return {
    title: readOnly ? copy.readOnly(target.name) : copy.ready(target.name),
    lead: shape === "checkout" ? copy.checkout : copy.lead,
    note: readOnly ? copy.readOnlyNote : "",
    warning: blocked,
    rows,
    factsTitle: copy.facts,
    facts: factsOf(found),
    back: copy.back,
    start: state.opening ? copy.starting : copy.start,
    again: short || locked.length ? copy.again : "",
    canStart: !blocked && !state.opening && !state.pendingBase && state.connected && (!state.asksTrust || Boolean(state.trusts)) && (Boolean(target.path) || Boolean(state.parent)),
    showStart: true,
    trust: state.asksTrust ? { ...copy.trust, value: state.trusts } : null,
    opening: state.opening,
    choosing: state.choosing,
  };
}

const markOf = ({ project_key: key, open }) => key ? (open ? COPY.pick.open : COPY.pick.here) : "";
const changed = at => at && say`changed ${formatElapsed(at)} ago`;
// What GitHub says of who can see a repository.
const VISIBILITY = { private: say`private`, public: say`public`, internal: say`internal` };
const visibilityOf = ({ visibility }) => VISIBILITY[visibility?.toLowerCase()] ?? visibility?.toLowerCase();

// The folders beside the projects, until a path is being typed.
function foldersToChoose({ folders, path }) {
  if (!folders?.length || isPath(path)) return null;
  const words = path.trim().toLowerCase();
  return { title: COPY.pick.folders, none: COPY.pick.foldersNone, rows: folders.filter(({ name }) => name.toLowerCase().includes(words))
    .map(folder => ({ id: folder.path, name: folder.name, mark: markOf(folder), detail: [folder.path, changed(folder.updated_at)].filter(Boolean).join(" · ") })) };
}

// The person's own repositories until a search asked for others.
function repositoriesToChoose({ results, own, ownError, query }) {
  const row = result => ({
    id: result.full_name, name: result.full_name,
    mark: markOf(result),
    detail: [result.description, visibilityOf(result), changed(result.updated_at)].filter(Boolean).join(" · "),
  });
  if (results) return { title: COPY.pick.found, rows: results.map(row), none: COPY.pick.none };
  if (ownError) return { title: COPY.pick.own, rows: [], none: say`Your repositories could not be read: ${said(ownError)}` };
  if (!own) return null;
  const words = query.trim().toLowerCase().split(/\s+/);
  const rows = own.filter(result => words.every(word => `${result.full_name} ${result.description ?? ""}`.toLowerCase().includes(word)));
  return { title: COPY.pick.own, rows: rows.map(row), none: own.length ? COPY.pick.ownNone : COPY.pick.none };
}

// What gwt does now, one after another.
function stepsOf({ step, target, at, copied }) {
  const { check, run } = COPY;
  const [labels, now] = step === "check"
    ? [[target.path ? check.steps.folder : check.steps.github, check.steps.branches, check.steps.tasks], Math.max(0, ["source", "branches", "tasks"].indexOf(at))]
    : target.path ? [[run.open], 0] : [[run.copy, run.open], copied ? 1 : 0];
  return labels.map((label, index) => ({ label, state: index < now ? "done" : index === now ? "running" : "next" }));
}

function openProjectView(state) {
  // Putting a folder under Git stays on the screen that asks for it.
  const running = state.step === "confirm" && state.opening && state.found.folder?.shape !== "no_git";
  const work = running ? "run" : state.step === "check" && "check";
  return {
    heading: COPY.heading,
    step: work || state.step,
    status: state.connected ? "" : COPY.offline,
    error: said(state.error),
    existingUrl: state.existingUrl,
    pick: {
      ...COPY.pick, source: state.source,
      tabs: SOURCES.map(id => ({ id, label: COPY.pick.sources[id] })),
      value: { github: state.query, folder: state.path, url: state.url }[state.source],
      busy: state.searching, choosing: state.choosing,
      listing: state.source === "github" && state.ownAsked && !state.own && !state.ownError && !state.results,
      results: state.source === "github" ? repositoriesToChoose(state) : state.source === "folder" ? foldersToChoose(state) : null,
      canGo: state.source === "folder" ? isPath(state.path) : Boolean((state.source === "url" ? state.url : state.query).trim()),
    },
    work: work ? { title: COPY[work].title(state.target.name), lead: COPY[work].lead, cancel: COPY[work].cancel, steps: stepsOf(state) } : null,
    confirm: state.step === "confirm" && !running ? confirmView(state) : null,
  };
}

const EMPTY = Object.freeze({
  connected: false, step: "pick", source: "github", query: "", url: "", path: "", searching: false, searched: "", results: null,
  // The person's own repositories, read once each time the screen opens.
  own: null, ownAsked: false, ownError: "",
  // And the folders beside their projects.
  folders: null, foldersAsked: false,
  // Whether the project's tasks went on before (null: gwt has no record of
  // it), and whether the person leaves a new one stopped.
  runs: null, stopped: false,
  choosing: false, target: null, requestId: null, found: null, parent: "", taken: false, opening: false, copied: false, at: "", error: "", existingUrl: "",
  // Whether gwt asks if the person trusts the files here, and the answer: "yes",
  // "no", or nothing yet. Nothing starts before there is one.
  asksTrust: false, trusts: "",
  // This computer's accounts, the ones chosen for the project (null: the same
  // as this computer), and what was chosen before that.
  // `base` is the branch the person chose, once gwt has looked at it.
  base: null, pendingBase: "",
  // Where a folder that is not under Git yet is kept.
  keep: "github", githubName: "",
  environments: null, chosenBefore: false, accounts: null, accountsBefore: null, showAccounts: false,
});

export function createOpenProject({ document, send, events, definitions, chooseFolder, onOpened, onKnown, projectUrl }) {
  const state = createUiStateStore(EMPTY);
  const model = createUiStateStore(openProjectView(EMPTY));
  state.subscribe(current => current, current => model.update(() => openProjectView(current)));
  const set = patch => state.update(current => ({ ...current, ...patch }));
  let sequence = 0;
  const nextRequest = () => `${REQUEST_PREFIX}${Date.now().toString(36)}-${sequence += 1}`;

  function inspect(target) {
    const requestId = nextRequest();
    const same = state.read().target?.name === target.name;
    set({ step: "check", target, requestId, found: null, error: "", existingUrl: "", opening: false, at: "", pendingBase: "", ...(!same && { accounts: null, accountsBefore: null, showAccounts: false, base: null, stopped: false, trusts: "" }) });
    look(target, requestId, same ? state.read().base : null);
  }
  function look(target, requestId, base) {
    send({
      kind: "inspect_project", request_id: requestId, ...(base && { base_branch: base }),
      ...(target.path ? { path: target.path } : { repository: target.repository }),
    });
  }
  const inspectRepository = repository => inspect({ name: repository.split("/")[1], repository });
  const inspectFolder = path => {
    const clean = path.replace(/[/\\]+$/, "");
    inspect({ name: clean.split(/[/\\]/).at(-1) || clean, path: clean || path });
  };

  const choose = () => { if (chooseFolder()) set({ choosing: true, error: "" }); };

  const actions = {
    source: source => set({ source, error: "" }),
    // With the person's own at hand, typing goes back to those.
    type: text => {
      const { source, own } = state.read();
      set({ [{ github: "query", folder: "path", url: "url" }[source]]: text, error: "", ...(source === "github" && own && { results: null }) });
    },
    submit: () => {
      const { source, query, url, path } = state.read();
      if (source === "github" && query.trim()) {
        set({ searching: true, searched: query.trim(), error: "", query: query.trim() });
        send({ kind: "github_repository_search", query: query.trim() });
      } else if (source === "url" && url.trim()) {
        const repository = repositoryOf(url);
        if (repository) inspectRepository(repository);
        else set({ error: COPY.pick.badUrl });
      } else if (source === "folder" && isPath(path)) {
        inspectFolder(path.trim());
      }
    },
    choose,
    // One that is here already opens as it is.
    select: id => {
      const { source, results, own, folders } = state.read();
      const local = source === "folder";
      const key = (local ? folders : [...(results || []), ...(own || [])]).find(row => (local ? row.path : row.full_name) === id)?.project_key;
      if (key) onKnown(key);
      else if (local) inspectFolder(id);
      else inspectRepository(id);
    },
    turnAuto: on => set({ stopped: !on }),
    back: () => set({ step: "pick", target: null, requestId: null, found: null, error: "", existingUrl: "", opening: false, pendingBase: "", base: null }),
    again: () => inspect(state.read().target),
    // Its checks and instructions can differ, so gwt looks again before Start.
    useBase: base => {
      const { found, target } = state.read();
      if (!base || base === found.base_branch) return;
      const requestId = nextRequest();
      set({ pendingBase: base, requestId, error: "" });
      look(target, requestId, base);
    },
    keep: keep => set({ keep, error: "" }),
    trust: trusts => set({ trusts, error: "" }),
    nameOnGithub: name => set({ githubName: name.trim(), error: "" }),
    showAccounts: () => set({ showAccounts: !state.read().showAccounts }),
    useAccounts: accounts => state.update(current => ({ ...current, accounts, accountsBefore: current.accounts || current.accountsBefore })),
    start: () => {
      const { target, parent, found, base, keep, githubName, stopped, asksTrust, trusts } = state.read();
      const chosen = { ...chosenAccounts(state.read()), ...(base && { base_branch: base }), ...(stopped && { stopped: true }),
        ...(asksTrust && { trusts_files: trusts === "yes" }) };
      if (!model.read().confirm?.canStart) return;
      const requestId = nextRequest();
      set({ opening: true, copied: false, error: "", existingUrl: "", requestId });
      if (found.folder?.shape === "no_git") {
        send({ kind: "put_under_git", request_id: requestId, path: target.path, ...(keep === "github" && { github_name: githubName }) });
        return;
      }
      if (target.path) send({ kind: "reopen_recent_project", path: target.path, request_id: requestId, ...chosen });
      else send({ kind: "clone_project_start", url: `https://github.com/${target.repository}`, parent_path: parent, ...chosen });
    },
  };

  const element = createDetachedIslandContainer(document);
  mountIsland("open-project", element, { store: model, actions });

  events.subscribe(event => event, event => { if (event) apply(event, state.read()); });
  // This computer's execution environments, as every screen gets them.
  definitions.subscribe(current => current.view, environments => set({ environments }));
  function apply(event, current) {
    const mine = event.request_id && event.request_id === current.requestId;
    const cloning = current.opening && !current.target.path;
    switch (event.kind) {
      // The person may have typed on since, so an answer goes by what was sent.
      case "github_repository_search_results":
        if (!event.query) set({ own: event.repositories || [], ownError: "" });
        else if (current.searching && event.query === current.searched) set({ searching: false, results: event.repositories || [] });
        break;
      case "github_repository_search_error":
        if (!event.query) set({ ownError: event.message || say`GitHub gave no answer.` });
        else if (current.searching && event.query === current.searched) set({ searching: false, error: event.message || say`The search failed.` });
        break;
      case "project_folders":
        set({ folders: event.folders || [] });
        break;
      case "project_inspection_step":
        if (mine && current.step === "check") set({ at: event.step });
        break;
      case "project_inspected":
        if (mine && current.pendingBase) {
          set({ pendingBase: "", ...(event.inspection ? { found: event.inspection, base: current.pendingBase }
            : { error: event.error || say`gwt could not look inside.` }) });
          break;
        }
        // The folder is under Git now, or stays on the screen that asked.
        if (mine && current.step === "confirm") {
          set({ opening: false, ...(event.inspection ? { found: event.inspection, asksTrust: Boolean(event.asks_trust) } : { error: event.error || say`The folder could not be put under Git.` }) });
          break;
        }
        if (!mine || current.step !== "check") break;
        if (event.inspection) set({ step: "confirm", keep: "github", githubName: nameForGithub(current.target.name), found: event.inspection, chosenBefore: Boolean(event.environments_chosen), runs: event.runs ?? null, asksTrust: Boolean(event.asks_trust),
          parent: current.parent || event.clone_parent || "",
          // Known only for the place gwt proposed.
          taken: Boolean(event.clone_exists) && (!current.parent || current.parent === event.clone_parent),
        });
        else set({ step: "pick", target: null, error: event.error || say`gwt could not look inside.` });
        break;
      case "clone_project_progress":
        // It says once more when the copy is there and the project opens.
        if (cloning) set({ copied: /^Opening/.test(event.message || "") });
        break;
      case "clone_project_error":
        if (cloning) set({
          opening: false, error: event.message || say`The repository could not be copied.`,
          existingUrl: event.existing_project_key ? projectUrl(event.existing_project_key) : "",
        });
        break;
      case "clone_project_done":
        if (cloning) finish({ ...event, title: current.target.name });
        break;
      case "project_opened":
        if (mine) finish(event);
        break;
      case "project_open_error":
        if (mine) set({ opening: false, error: event.message || say`The project could not be opened.` });
        break;
      default:
    }
  }
  function finish(event) {
    const { found } = state.read();
    state.update(current => ({ ...EMPTY, connected: current.connected, parent: current.parent, environments: current.environments }));
    onOpened(event, { changesLayout: found?.folder?.shape === "checkout" });
  }

  // A list is read when it is about to be looked at, never before.
  let shown = false;
  function listOwn() {
    const { connected, source, step, ownAsked, foldersAsked } = state.read();
    if (!shown || !connected || step !== "pick") return;
    if (source === "github" && !ownAsked && send({ kind: "github_repository_search", query: "" }) !== "unavailable") set({ ownAsked: true, ownError: "" });
    if (source === "folder" && !foldersAsked && send({ kind: "find_project_folders" }) !== "unavailable") set({ foldersAsked: true });
  }
  state.subscribe(({ connected, source, step }) => `${connected} ${source} ${step}`, listOwn);

  return {
    element,
    setShown(next) {
      if (next === shown) return;
      shown = next;
      // What changed on GitHub meanwhile shows on the next visit.
      if (shown) set({ ownAsked: false, foldersAsked: false });
      listOwn();
    },
    // The system's own dialog is closed; `path` is what was chosen, if any.
    folderChosen(path) {
      const { step } = state.read();
      set({ choosing: false });
      if (path && step === "confirm") set({ parent: path.replace(/[/\\]+$/, "") || path, taken: false });
      else if (path && step === "pick") {
        set({ path });
        inspectFolder(path);
      }
    },
    show(source) { if (SOURCES.includes(source)) set({ source }); },
    chooseFolder: choose,
    connected: () => set({ connected: true }),
    // A reply to a request in flight does not come after a lost connection.
    connectionLost() {
      const { step } = state.read();
      set({ connected: false, searching: false, ownAsked: Boolean(state.read().own), foldersAsked: Boolean(state.read().folders), choosing: false, opening: false, pendingBase: "", ...(step === "check" && { step: "pick", target: null }) });
    },
  };
}
