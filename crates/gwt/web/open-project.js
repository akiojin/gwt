import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { accountPools, connectionRows, environmentRows } from "./execution-environments.js";

// Opening a project for the first time (first-run-setup FR-024 to
// FR-031): choose it, see what gwt found without changing anything, start.
// Rendered by the React surface `OpenProject`; this host owns the state and
// every string.

const SOURCES = Object.freeze(["github", "folder", "url"]);
const REQUEST_PREFIX = "open-view-";
/** Whether an answer belongs to this view, for the rest of the page. */
export const isOpenProjectRequest = id => String(id || "").startsWith(REQUEST_PREFIX);

const COPY = {
  heading: "Open a project",
  pick: {
    title: "Where is it?",
    lead: "Choose it, and gwt looks inside before anything starts. Nothing changes yet.",
    sources: { github: "GitHub", folder: "This computer", url: "URL" },
    query: "Search GitHub repositories",
    queryHint: "owner/name, or words from it",
    search: "Search",
    searchingLabel: "Searching…",
    none: "No repository matches.",
    url: "Address of the GitHub repository",
    urlPlaceholder: "https://github.com/owner/name",
    path: "Folder",
    pathPlaceholder: "Full path of the folder",
    choose: "Choose a folder…",
    choosingLabel: "Choosing…",
    go: "Look inside",
    badUrl: "This is not the address of a GitHub repository. Use https://github.com/owner/name.",
  },
  check: { title: name => `Looking inside ${name}`, lead: "Nothing has changed.", cancel: "Cancel" },
  confirm: {
    ready: name => `${name} is ready to start`,
    readOnly: name => `${name} can be opened to talk about it`,
    lead: "The Project Manager and the agents use the settings of this computer.",
    checkout: "Each agent works in a folder of its own, so gwt first changes how this folder is laid out. It asks you once more before that, makes a backup, and puts everything back if it fails.",
    readOnlyNote: "You cannot write to this repository, so changes cannot be merged. The Project Manager can still talk about it. Ask the owner for the Write permission to go further.",
    noGit: "This folder is not under Git yet. The Project Manager and the agents divide the work with Git's records.",
    noGitNext: "Put it under Git first, then choose it again.",
    rows: { base: "Starts from", auto: "Moves on by itself", crew: "Project Manager and agents", place: "Goes into" },
    crew: "The same as on this computer.",
    autoChecked: "Changes that pass the required checks are merged after the Project Manager confirms them.",
    autoUnchecked: "No check is required before a merge, so you are asked each time.",
    autoUnknown: "The required checks could not be read. Until they are, you are asked before each merge.",
    autoReadOnly: "Not available: you cannot write to this repository.",
    pause: " You can pause it from Projects at any time.",
    facts: "What gwt found",
    change: "Change",
    back: "Choose another",
    start: "Start",
    starting: "Starting…",
    again: "Check again",
    noSpace: (needed, free) => `Changing the layout needs ${needed} for the backup, and ${free} is free. Free some space, then check again.`,
    taken: path => `${path} already exists. Choose another place, or open that folder instead.`,
    locked: list => `Git has locked ${list}, so the layout cannot change. Unlock it with "git worktree unlock", then check again.`,
    unread: "Could not be read",
    environments: {
      title: "Execution environments",
      lead: "Choose the ones this project may use. You can change this later in the project's settings.",
      later: "Also use the ones added to this computer later",
      laterOn: "What you add or sign in to later is used here too.",
      laterOff: "What you add or sign in to later stays off here until you turn it on.",
      none: "Keep at least one. A project with none cannot start.",
    },
  },
  offline: "The connection to gwt was lost. It continues when the connection is back.",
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

function factsOf(found) {
  const { unread } = COPY.confirm;
  const { issues, folder } = found;
  const count = (n, one, many) => `${n} ${n === 1 ? one : many}`;
  const facts = [
    ["GitHub", !found.repository ? "Not on GitHub"
      : `${found.repository} · ${found.can_write === true ? "you can write" : found.can_write === false ? "read only" : "your permission could not be read"}`],
    ["Required checks", found.required_checks == null ? unread : found.required_checks ? String(found.required_checks) : "None"],
    ["Open issues", !issues ? unread : issues.open ? `${issues.open}${issues.more ? " or more" : ""}` : "None"],
  ];
  if (issues?.outside) facts.push(["From other people", `${count(issues.outside, "issue", "issues")} by people who cannot write to the repository`]);
  if (issues?.unconfirmed) facts.push(["Author not confirmed", count(issues.unconfirmed, "issue", "issues")]);
  facts.push(["Instructions for agents", !found.instructions ? unread
    : found.instructions.length ? found.instructions.join(", ") : "None. The Project Manager can propose one."]);
  if (folder?.uncommitted) facts.push(["Changes not committed", `${folder.uncommitted}. They stay as they are.`]);
  if (folder?.space) facts.push(["Space for the backup", `${size(folder.space.needed_bytes)} needed, ${size(folder.space.free_bytes)} free`]);
  return facts.map(([label, value]) => ({ label, value }));
}

// What the project may use of this computer: one row per tool and sign-in, in
// the order they are tried. With a single one there is nothing to choose, and
// a project that was open before keeps its own choice.
function environmentChoices(state) {
  if (!state.environments || state.chosenBefore) return [];
  const rows = connectionRows(state.environments, accountPools(state.environments, []), environmentRows(state.environments, null, null));
  return rows.length < 2 ? [] : rows.map(row => ({
    id: row.id, environment: row.environment.id, signIn: row.account?.id || null, name: row.name,
    detail: [row.connection, ["not_installed", "settings", "signed_out"].includes(row.state.kind) && row.state.label].filter(Boolean).join(" · "), on: !state.left.includes(row.id),
  }));
}

// What Start sends of the choice, or nothing while it is what every project
// starts with.
function chosenEnvironments(state) {
  const rows = environmentChoices(state);
  if (!rows.length || (state.later && rows.every(row => row.on))) return {};
  const off = rows.filter(row => !row.on);
  const used = new Set(rows.filter(row => row.on).map(row => row.environment));
  return {
    environments: {
      environments_off: [...new Set(off.map(row => row.environment))].filter(id => !used.has(id)),
      sign_ins_off: off.filter(row => row.signIn && used.has(row.environment)).map(row => row.signIn),
      later: state.later,
    },
  };
}

function confirmView(state) {
  const { target, found } = state;
  const copy = COPY.confirm;
  const shape = found.folder?.shape;
  const noGit = shape === "no_git";
  const readOnly = found.can_write === false;
  const { space } = found.folder || {};
  const short = shape === "checkout" && space && space.free_bytes < space.needed_bytes;
  const locked = (shape === "checkout" && found.folder.locked) || [];
  const place = target.path ? "" : `${state.parent}/${target.name}`;
  const blocked = short ? copy.noSpace(size(space.needed_bytes), size(space.free_bytes))
    : locked.length ? copy.locked(locked.join(", ")) : state.taken && place ? copy.taken(place) : "";
  const rows = noGit ? [] : [
    { id: "base", label: copy.rows.base, value: found.base_branch || copy.unread, mono: Boolean(found.base_branch) },
    ...(target.path ? [] : [{ id: "place", label: copy.rows.place, value: place, mono: true, action: copy.change }]),
    {
      id: "auto", label: copy.rows.auto,
      value: readOnly ? copy.autoReadOnly
        : (found.required_checks == null ? copy.autoUnknown : found.required_checks ? copy.autoChecked : copy.autoUnchecked) + copy.pause,
    },
    { id: "crew", label: copy.rows.crew, value: copy.crew },
  ];
  const choices = noGit ? [] : environmentChoices(state);
  const noneUsed = choices.length > 0 && choices.every(row => !row.on);
  return {
    environments: choices.length ? {
      ...copy.environments, rows: choices, laterOn: state.later,
      laterHint: state.later ? copy.environments.laterOn : copy.environments.laterOff,
      warning: noneUsed ? copy.environments.none : "",
    } : null,
    title: noGit ? target.name : readOnly ? copy.readOnly(target.name) : copy.ready(target.name),
    lead: noGit ? copy.noGit : shape === "checkout" ? copy.checkout : copy.lead,
    note: noGit ? copy.noGitNext : readOnly ? copy.readOnlyNote : "",
    warning: blocked,
    rows,
    factsTitle: copy.facts,
    facts: noGit ? [] : factsOf(found),
    back: copy.back,
    start: state.opening ? state.progress || copy.starting : copy.start,
    again: short || locked.length || noGit ? copy.again : "",
    canStart: !noGit && !blocked && !noneUsed && !state.opening && state.connected && (Boolean(target.path) || Boolean(state.parent)),
    showStart: !noGit,
    opening: state.opening,
    choosing: state.choosing,
  };
}

function openProjectView(state) {
  return {
    heading: COPY.heading,
    step: state.step,
    status: state.connected ? "" : COPY.offline,
    error: state.error,
    existingUrl: state.existingUrl,
    pick: {
      ...COPY.pick, source: state.source,
      tabs: SOURCES.map(id => ({ id, label: COPY.pick.sources[id] })),
      value: { github: state.query, folder: state.path, url: state.url }[state.source],
      busy: state.searching, choosing: state.choosing,
      results: state.results && state.results.map(result => ({
        id: result.full_name, name: result.full_name,
        detail: [result.description, result.visibility?.toLowerCase()].filter(Boolean).join(" · "),
      })),
    },
    check: state.target ? { title: COPY.check.title(state.target.name), lead: COPY.check.lead, cancel: COPY.check.cancel } : null,
    confirm: state.step === "confirm" ? confirmView(state) : null,
  };
}

const EMPTY = Object.freeze({
  connected: false, step: "pick", source: "github", query: "", url: "", path: "", searching: false, results: null,
  choosing: false, target: null, requestId: null, found: null, parent: "", taken: false, opening: false, progress: "", error: "", existingUrl: "",
  // This computer's execution environments, the rows turned off, and whether
  // later ones are used too.
  environments: null, chosenBefore: false, left: [], later: true,
});

export function createOpenProject({ document, send, events, definitions, chooseFolder, onOpened, projectUrl }) {
  const state = createUiStateStore(EMPTY);
  const model = createUiStateStore(openProjectView(EMPTY));
  state.subscribe(current => current, current => model.update(() => openProjectView(current)));
  const set = patch => state.update(current => ({ ...current, ...patch }));
  let sequence = 0;
  const nextRequest = () => `${REQUEST_PREFIX}${Date.now().toString(36)}-${sequence += 1}`;

  function inspect(target) {
    const requestId = nextRequest();
    const same = state.read().target?.name === target.name;
    set({ step: "check", target, requestId, found: null, error: "", existingUrl: "", opening: false, ...(!same && { left: [], later: true }) });
    send({
      kind: "inspect_project", request_id: requestId,
      ...(target.path ? { path: target.path } : { repository: target.repository }),
    });
  }
  const inspectRepository = repository => inspect({ name: repository.split("/")[1], repository });
  const inspectFolder = path => {
    const clean = path.replace(/[/\\]+$/, "");
    inspect({ name: clean.split(/[/\\]/).at(-1) || clean, path: clean || path });
  };

  const actions = {
    source: source => set({ source, error: "" }),
    // Typing keeps the results of the last search until the next one.
    type: text => set({ [{ github: "query", folder: "path", url: "url" }[state.read().source]]: text, error: "" }),
    submit: () => {
      const { source, query, url, path } = state.read();
      if (source === "github" && query.trim()) {
        set({ searching: true, error: "", query: query.trim() });
        send({ kind: "github_repository_search", query: query.trim() });
      } else if (source === "url" && url.trim()) {
        const repository = repositoryOf(url);
        if (repository) inspectRepository(repository);
        else set({ error: COPY.pick.badUrl });
      } else if (source === "folder" && path.trim()) {
        inspectFolder(path.trim());
      }
    },
    choose: () => { if (chooseFolder()) set({ choosing: true, error: "" }); },
    select: inspectRepository,
    back: () => set({ step: "pick", target: null, requestId: null, found: null, error: "", existingUrl: "", opening: false }),
    again: () => inspect(state.read().target),
    useEnvironment: (id, on) => state.update(current => ({ ...current, left: on ? current.left.filter(item => item !== id) : [...current.left, id] })),
    useLater: later => set({ later }),
    start: () => {
      const { target, parent } = state.read();
      const chosen = chosenEnvironments(state.read());
      if (!model.read().confirm?.canStart) return;
      const requestId = nextRequest();
      set({ opening: true, progress: "", error: "", existingUrl: "", requestId });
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
      case "github_repository_search_results":
        if (current.searching && event.query === current.query) set({ searching: false, results: event.repositories || [] });
        break;
      case "github_repository_search_error":
        if (current.searching && event.query === current.query) set({ searching: false, error: event.message || "The search failed." });
        break;
      case "project_inspected":
        if (!mine || current.step !== "check") break;
        if (event.inspection) set({ step: "confirm", found: event.inspection, chosenBefore: Boolean(event.environments_chosen),
          parent: current.parent || event.clone_parent || "",
          // Known only for the place gwt proposed.
          taken: Boolean(event.clone_exists) && (!current.parent || current.parent === event.clone_parent),
        });
        else set({ step: "pick", target: null, error: event.error || "gwt could not look inside." });
        break;
      case "clone_project_progress":
        if (cloning) set({ progress: event.message || "" });
        break;
      case "clone_project_error":
        if (cloning) set({
          opening: false, error: event.message || "The repository could not be copied.",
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
        if (mine) set({ opening: false, error: event.message || "The project could not be opened." });
        break;
      default:
    }
  }
  function finish(event) {
    const { found } = state.read();
    state.update(current => ({ ...EMPTY, connected: current.connected, parent: current.parent, environments: current.environments }));
    onOpened(event, { changesLayout: found?.folder?.shape === "checkout" });
  }

  return {
    element,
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
    connected: () => set({ connected: true }),
    // A reply to a request in flight does not come after a lost connection.
    connectionLost() {
      const { step } = state.read();
      set({ connected: false, searching: false, choosing: false, opening: false, ...(step === "check" && { step: "pick", target: null }) });
    },
  };
}
