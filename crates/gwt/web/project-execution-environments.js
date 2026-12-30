import { accountColumn, accountPools, accountRows, connectionRows, environmentRows } from "./execution-environments.js";
import { createUiStateStore } from "./ui-state-store.js";
import { mountIsland } from "./react/islands.js";
import { say } from "./say.js";

// Which accounts a project uses (tools-and-accounts FR-031): the same as this
// computer, or only the ones chosen for it. Accounts are added in one place
// only, and their order is always this computer's.

const NOT_NOW = new Set(["not_installed", "settings", "signed_out"]);

// What the choice looks like. `chosen` is null while the project uses the same
// accounts as this computer; `before` is what it had chosen earlier. A model
// gwt uses only where a person picked it is not among the rows.
export function accountChoice(view, chosen, before = null) {
  const connections = connectionRows(view, accountPools(view, []), environmentRows(view, null, null));
  const same = chosen == null;
  const rows = accountColumn(view, connections).filter(row => !row.server || row.server.starts_with?.length).map(row => {
    const usable = row.on && !NOT_NOW.has(row.state.kind);
    return {
      id: row.id, product: [row.maker, row.product].filter(Boolean).join(" "), name: row.name, title: row.title, usable,
      reason: !row.on ? say`Turned off on this computer` : usable ? "" : row.state.label,
      on: same ? row.on : chosen.includes(row.id),
    };
  });
  const on = rows.filter(row => row.on);
  const waiting = on.filter(row => !row.usable).length;
  const earlier = rows.filter(row => before?.includes(row.id));
  return {
    same,
    rows: rows.map(row => ({
      ...row, last: !same && row.on && on.length === 1,
      // The whole choice after a press of this row.
      turned: rows.filter(item => (item === row ? !item.on : item.on)).map(item => item.id),
    })),
    // What choosing starts with: what was chosen before, or all that is used.
    start: (earlier.length ? earlier : on.length ? on : rows).map(row => row.id),
    summary: same ? on.length - waiting === 1 ? say`Same as this computer · 1 account` : say`Same as this computer · ${on.length - waiting} accounts`
      : waiting ? say`${on.length} chosen · ${waiting} cannot be used now` : say`${on.length} chosen`,
    warning: same || waiting < on.length ? ""
      : on.length ? say`None of the chosen accounts can be used now. Until one can, the Project Manager and the tasks do not run.`
        : say`The chosen accounts are gone. Until you choose again, the Project Manager and the tasks do not run.`,
  };
}

// Why nothing can start in the page's project now: every account chosen for it
// is at its limit, or none can be used (tools-and-accounts FR-033). `usage` is
// the provider usage snapshot. A project that uses the same accounts as this
// computer is told of its limits elsewhere.
export function accountsWaiting(view, usage) {
  const project = view?.project;
  if (!project || project.same) return null;
  const read = accountRows(usage);
  const connections = connectionRows(view, accountPools(view, read), environmentRows(view, usage, null));
  const usable = accountColumn(view, connections, read).filter(row => project.accounts.includes(row.id) && row.on && !NOT_NOW.has(row.state.kind));
  if (!usable.length) return { reason: "unusable" };
  if (usable.some(row => row.state.kind !== "limit")) return null;
  // The limit seen last may be over while the usage read since tells of another.
  const resets = usable.map(({ usage }) => [usage?.lastLimit?.resetsAt, usage?.resetsAt].map(at => Date.parse(at)).find(at => at > Date.now())).filter(Boolean);
  // The tool whose limit can sometimes be reset for free.
  const provider = usable.some(row => row.signInTool === "codex") ? "codex" : null;
  return { reason: "limit", until: resets.length === usable.length ? Math.min(...resets) : null, provider };
}

// The Docker values of the project's environments (runtime-environment-model
// FR-025), shown only in a project that has a Docker setup and runs in it.
function dockerOf({ entries = [], docker_services: services = [], runs_on: target }) {
  if (target === "Host") return null;
  return services.length || entries.some(entry => entry.docker_service) ? { entries, services } : null;
}

// Where the project's tasks run (runtime-environment-model FR-042). Without a
// Docker setup they run on this computer, whatever is chosen.
function placeOf({ runs_on: target, docker_services: services = [] }) {
  const docker = services.length > 0;
  return {
    value: target ?? "", docker,
    text: !docker ? say`This project has no Docker setup, so its tasks run on this computer.`
      : target === "Docker" ? say`The tasks that gwt starts here run in this project's Docker setup.`
        : target ? say`The tasks that gwt starts here run on this computer itself.`
          : say`Its accounts were set up differently before. Choose one for all of them.`,
  };
}

// Issue #7741: host of the accounts inside a project's settings. The React
// surface `ProjectExecutionEnvironments` (crates/gwt/web-react) draws it.
const mounts = new WeakMap();
// What each project had chosen before it went back to this computer's.
const chosenBefore = new Map();

export function renderProjectExecutionEnvironments(panel, { view, error = null, send }) {
  const project = view?.project;
  const chosen = !project || project.same ? null : project.accounts || [];
  const model = project ? {
    loaded: true, choice: accountChoice(view, chosen, chosenBefore.get(project.project_root)),
    place: placeOf(project), docker: dockerOf(project), later: !project.same && Boolean(project.takes_later), error,
  } : { loaded: Boolean(view), choice: null, place: null, docker: null, later: false, error };
  const mounted = mounts.get(panel);
  if (mounted) {
    Object.assign(mounted, { send, project, chosen });
    mounted.store.update(() => model);
    return;
  }
  const document = panel.ownerDocument;
  const mount = { send, project, chosen, store: createUiStateStore(model) };
  mounts.set(panel, mount);
  mountIsland("project-execution-environments", panel, {
    store: mount.store,
    onChoose: ids => {
      if (!ids && mount.chosen?.length) chosenBefore.set(mount.project.project_root, mount.chosen);
      mount.send({ kind: "set_project_accounts", account_ids: ids });
    },
    onRunOn: target => mount.send({ kind: "set_project_runs_on", target }),
    onSaveDocker: (id, docker) => mount.send({ kind: "set_project_environment_docker", environment_id: id, ...docker }),
    onManage: () => document.dispatchEvent(
      new document.defaultView.CustomEvent("environments:open", { detail: { view: "environments" } })),
  });
}
