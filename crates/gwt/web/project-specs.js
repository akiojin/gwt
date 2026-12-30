import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { say, said } from "./say.js";

// Specs host (SPEC specs-screen). Rendered by the React surface `ProjectSpecs`
// (crates/gwt/web-react). The backend reads the project's spec files from Git
// (`load_specs` → `specs`, or `spec_detail` for one of them); this host keeps
// which spec is open, where the reader came from, and the request each half of
// the screen is waiting on. It reads when the screen opens, on Refresh, when a
// spec is opened, once for the first Issue detail and, for the rules an Issue
// takes care of, each time one is opened; never on a timer.

const NOT_CONNECTED = say`Not connected to gwt. Try again once the connection is back.`;

function specRow(spec) {
  return {
    id: spec.id,
    title: spec.title,
    area: spec.area,
    version: spec.version,
    revision: spec.revision,
    status: spec.status || "",
    retired: spec.status === "retired",
    issues: spec.issues || [],
    dependsOn: spec.depends_on || [],
    purpose: spec.purpose || "",
    requirements: Math.max(0, Number(spec.requirements) || 0),
    acceptance: Math.max(0, Number(spec.acceptance) || 0),
  };
}

const sourceOf = view => view?.source ? {
  branch: view.source.branch || null,
  commit: view.source.commit,
  committedAt: view.source.committed_at,
} : null;

const INITIAL = Object.freeze({
  loaded: false, loading: false, error: null, source: null, specs: [], unreadable: [],
  selected: null, showing: false, detail: null, detailLoading: false, detailError: null,
  notice: null, fromIssue: null, fromTitle: "",
});

export function createProjectSpecs({
  document, send, repliesModel, onOpenIssue, onAskProjectManager, scheduleFrame,
  onSpecsChange = () => {},
}) {
  const model = createUiStateStore(INITIAL, { scheduleFrame });
  let nextRequestId = 1;
  // The list and the open spec are read separately; any other reply is stale.
  const waiting = { list: null, detail: null };
  let asked = false;
  let interrupted = false;
  let byIssue = new Map();
  // The Issue opened last and what it takes care of (`task_specs`).
  let rules = { requestId: null, number: null, specs: [] };

  function request(half, spec, change) {
    const requestId = nextRequestId++;
    const message = { kind: "load_specs", request_id: requestId, ...(spec ? { spec } : {}) };
    const sent = send(message) !== "unavailable";
    waiting[half] = sent ? requestId : null;
    const failed = half === "list" ? { loading: false, error: NOT_CONNECTED } : { detailLoading: false, detailError: NOT_CONNECTED };
    model.update(state => ({ ...state, ...change, ...(sent ? {} : failed) }));
  }
  function loadList() {
    asked = true;
    request("list", null, { loading: true, error: null, notice: null });
  }
  function loadDetail(id) {
    request("detail", id, { detailLoading: true, detailError: null });
  }
  function reload() {
    loadList();
    const { selected } = model.read();
    if (selected && waiting.detail === null) loadDetail(selected);
  }

  function applyList(view) {
    const specs = (view?.specs || []).map(specRow);
    byIssue = new Map();
    for (const spec of specs) {
      for (const number of spec.issues) byIssue.set(number, [...(byIssue.get(number) || []), spec]);
    }
    model.update(state => ({
      ...state, loaded: true, loading: false, error: null, specs,
      source: sourceOf(view), unreadable: view?.unreadable || [],
    }));
    onSpecsChange();
  }
  function loadRules(number) {
    const requestId = nextRequestId++;
    const again = rules.number === Number(number);
    const sent = send({ kind: "load_specs", request_id: requestId, issue: Number(number) }) !== "unavailable";
    // Not sent is not answered: it is asked once the connection is back.
    interrupted ||= !sent;
    rules = { requestId, number: Number(number), specs: again ? rules.specs : [] };
  }
  // The specs that name the Issue, then any other the Issue takes rules on from.
  function specsForIssue(number) {
    const named = byIssue.get(Number(number)) || [];
    const claimed = rules.number === Number(number) ? rules.specs : [];
    return [...named, ...claimed.filter(spec => !named.some(({ id }) => id === spec.id))]
      .map(({ id, title, status, retired = status === "retired" }) => ({ id, title, retired, rules: claimed.find(spec => spec.id === id)?.rules || [] }));
  }

  function applyReply(reply) {
    if (reply && reply.request_id === rules.requestId) {
      // Without an answer the names of the specs are still there.
      rules = { ...rules, requestId: null, specs: reply.kind === "task_specs" ? reply.specs || [] : rules.specs };
      if (reply.kind === "task_specs") onSpecsChange();
      return;
    }
    const half = !reply ? null
      : reply.request_id === waiting.list ? "list"
        : reply.request_id === waiting.detail ? "detail" : null;
    if (!half) return;
    waiting[half] = null;
    if (reply.kind === "specs") applyList(reply.view);
    else if (reply.kind === "spec_detail") {
      model.update(state => ({
        ...state, detailLoading: false, detailError: null,
        detail: {
          ...specRow(reply.view.spec), source: sourceOf(reply.view), url: reply.view.url || null,
          sections: reply.view.sections || [],
        },
      }));
    } else if (half === "list") {
      model.update(state => ({ ...state, loading: false, error: said(reply.message) }));
    } else if (reply.missing) {
      // The spec left the branch since the list was read.
      model.update(state => ({
        ...state, selected: null, showing: false, detail: null, detailLoading: false, notice: said(reply.message),
      }));
    } else {
      model.update(state => ({ ...state, detailLoading: false, detailError: said(reply.message) }));
    }
  }
  const release = repliesModel.subscribe(state => state.reply, applyReply);

  function select(id, change = {}) {
    model.update(state => ({
      ...state, ...change, selected: id, showing: true, notice: null, detailError: null,
      detail: state.detail?.id === id ? state.detail : null,
    }));
    loadDetail(id);
  }
  const actions = {
    reload,
    retryDetail: () => loadDetail(model.read().selected),
    openSpec: id => select(id),
    showList: () => model.update(state => ({ ...state, showing: false })),
    openIssue: number => onOpenIssue(number),
    backToIssue: () => {
      // The spec stays read in its task: the browser's Back finds it that way.
      const { fromIssue } = model.read();
      if (fromIssue != null) onOpenIssue(fromIssue);
    },
    askProjectManager: ({ id, title }) => onAskProjectManager({ id, title }),
  };
  const container = createDetachedIslandContainer(document);
  const island = mountIsland("project-specs", container, { store: model, actions });

  return {
    element: container,
    reload,
    // A spec opened from a task is read there: without the list, with the way back.
    openSpec: (id, { fromIssue = null, fromTitle = "" } = {}) => select(id, { fromIssue, fromTitle }),
    fromTask: () => model.read().fromIssue != null,
    // The rail opens the screen itself, at its list, with no Issue to go back to.
    forgetIssue: () => model.update(state => (state.fromIssue == null ? state : { ...state, fromIssue: null, showing: false })),
    loadOnce: () => { if (!asked) loadList(); },
    specsForIssue,
    loadRules,
    updateConnection(connected) {
      if (!connected) {
        interrupted ||= waiting.list !== null || waiting.detail !== null || rules.requestId !== null;
        return;
      }
      if (!interrupted) return;
      interrupted = false;
      if (waiting.list !== null) loadList();
      if (waiting.detail !== null) loadDetail(model.read().selected);
      if (rules.requestId !== null) loadRules(rules.number);
    },
    dispose() {
      release();
      island.unmount();
    },
  };
}
