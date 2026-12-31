import { createDetachedIslandContainer, mountIsland, placeIslandContainer } from "./react/islands.js";
import { formatClockTime } from "./time-format.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

// "Start by hand" (launch-wizard FR-192): one sheet for every start a person
// makes. What it can offer comes from gwt once it opens; the start itself is
// the same launch as every other, whose state gwt sends back here.
const EMPTY_FORM = Object.freeze({ target: "task", issue: null, request: "", tool: "", branch: "", docker: false });
const NO_CHOICES = Object.freeze({ loading: true, error: "", tools: [], local: [], remote: [], docker: false, dockerFirst: false });
const NO_ADVISORY = Object.freeze({ loading: false, searched: false, results: [] });
const CLOSED = Object.freeze({ open: false,
  // The queued task the sheet was opened for: its own work starts.
  queued: null,
  // The person chose the place; until then the queue's own stands.
  placed: false, form: EMPTY_FORM, tasks: [], room: null, choices: NO_CHOICES, advisory: NO_ADVISORY,
  // "" while the person writes; "sent" once Start was pressed; "seen" after gwt began it;
  // "lost" when the connection broke before gwt answered.
  // "waits": Start was pressed before gwt said where the queue's work runs.
  start: "", cancellable: false, message: "", error: "",
  // gwt keeps the start open until it runs or is called off.
  session: false, holder: null, asked: "" });
const ONCE_HERE = say`Only this start runs on this computer. The project's setting stays as it is.`;
const START_BY_HAND_ID = "start-by-hand";
const ADVISORY_DELAY_MS = 280;
const SIMILAR_KINDS = { works: say`Earlier work`, issues: say`Task`, specs: say`Specification`, board: say`Message` };

// A start that gwt is carrying out cannot be called off from here.
const isLocked = state => Boolean(state.asked || state.start && !state.cancellable);

// The queue's own work, as "Launch now" starts it. Choosing another task or
// another kind of start on the sheet leaves the queue out of it.
const fromQueue = ({ form, queued }) => (queued !== null && form.target === "task" && form.issue === queued);

// The queue's work runs where gwt would run it, unless the person chose the
// place. Until gwt has said where, it must not start on this computer.
const placeUnknown = state => fromQueue(state) && !state.placed
  && (state.choices.loading || Boolean(state.choices.error) && !state.choices.tools.length);

// gwt keeps a time as a machine writes it. The year 9999 is one it does not know.
// The rest is still the sentence that gwt sent.
const inWords = reason => reason.replace(/ until (\d{4})-\d\d-\d\dT\S*?(?:Z|[+-]\d\d:\d\d)/g,
  (until, year) => (year === "9999" ? "" : ` until ${formatClockTime(until.slice(7)).text}`));

// Why each tool cannot start it, while gwt finds none that can.
function reasonsWhyNone({ form, choices }) {
  const none = form.target !== "terminal" && !form.tool && choices.tools.find(item => !item.tool)?.unavailable;
  return none ? choices.tools.filter(item => item.tool && item.unavailable && item.unavailable !== none).map(item => item.unavailable) : [];
}

// What holds the chosen tool. Its reasons stand under Tool when no tool can.
function toolHold(state) {
  const { unavailable } = state.choices.tools.find(item => (item.tool ?? "") === state.form.tool) ?? {};
  if (!unavailable) return "";
  return reasonsWhyNone(state).length ? `${said(unavailable)} ${say`The reasons are under Tool.`}` : said(unavailable);
}

// What the sheet says it cannot start yet, or "" when it can.
function startByHandHold(state) {
  const { form, tasks, room, choices } = state;
  if (form.target === "terminal") return "";
  // "Launch now" does not wait for a free place; that is what it is for.
  if (room && !fromQueue(state) && room.active >= room.max) return room.max === 1 ? say`One task already runs, and only one runs at once. Start it when one finishes, or change Tasks at once in Settings.`
    : say`${room.max} tasks already run, and no more than ${room.max} run at once. Start it when one finishes, or change Tasks at once in Settings.`;
  if (form.target === "task" && !form.issue) return tasks.length ? say`Choose a task.` : say`No task is waiting to start.`;
  if (form.target === "one_off" && !form.request.trim()) return say`Write what the agent should do.`;
  if (placeUnknown(state) && !choices.loading) return say`gwt does not know yet where this task runs. Try again.`;
  return toolHold(state);
}

function startByHandView(state) {
  if (!state.open) return null;
  const { form, choices, holder } = state, hold = startByHandHold(state);
  const tool = choices.tools.find(item => (item.tool ?? "") === form.tool);
  const known = !form.branch || [...choices.local, ...choices.remote].includes(form.branch);
  return {
    form, tasks: state.tasks, advisory: state.advisory, error: state.error, holder, asked: state.asked,
    choices: known ? choices : { ...choices, local: [form.branch, ...choices.local] },
    toolNote: said(tool?.note) || "", placeNote: fromQueue(state) && !form.docker && choices.dockerFirst ? ONCE_HERE : "",
    hold, reasons: hold && hold === toolHold(state) ? reasonsWhyNone(state).map(said) : [],
    starting: Boolean(state.start), locked: isLocked(state), message: state.start ? state.message || say`Preparing the work…` : "",
  };
}

export function createStartByHand({ document, send, sendAction, waitingTasks, room, requestWorkAdvisory,
  similarWork = { opens: () => false, open: () => false }, currentProject = () => "" }) {
  const state = createUiStateStore(CLOSED), store = createUiStateStore(null), visibilityModel = createUiStateStore({ open: false });
  let request = 0, advisory = 0, timer = 0;
  // The words of a sheet that was left to look at similar work.
  let kept = null;
  // A start was called off, and gwt did not say yet that it is over.
  let ending = false;
  const patch = change => state.update(current => ({ ...current, ...change }));
  const setForm = change => patch({ form: { ...state.read().form, ...change }, error: "" });

  function load() {
    patch({ choices: { ...state.read().choices, loading: true, error: "" } });
    send({ kind: "load_start_by_hand", request_id: ++request, issue_number: state.read().form.issue, ...(fromQueue(state.read()) ? { from_queue: true } : {}) });
  }

  function forgetAdvisory() {
    clearTimeout(timer);
    timer = 0;
    advisory += 1;
    patch({ advisory: NO_ADVISORY });
  }

  // Similar work is looked for while the request is written. The first search
  // takes seconds, so it says at once that it runs.
  function searchAdvisory() {
    clearTimeout(timer);
    timer = 0;
    const query = state.read().form.request.trim();
    if (!query) return forgetAdvisory();
    patch({ advisory: { ...state.read().advisory, loading: true } });
    timer = setTimeout(() => {
      timer = 0;
      requestWorkAdvisory({ id: START_BY_HAND_ID, query, request_id: ++advisory });
    }, ADVISORY_DELAY_MS);
  }

  function close() {
    clearTimeout(timer);
    timer = 0;
    advisory += 1;
    request += 1;
    state.update(() => CLOSED);
  }

  const actions = {
    choose(target) {
      const tasks = target === "task" ? waitingTasks() : state.read().tasks;
      patch({ tasks });
      setForm({ target, ...(target === "task" && !state.read().form.issue ? { issue: tasks[0]?.number ?? null } : {}) });
      // Whether a tool waits for a free place depends on what is started.
      if (state.read().queued !== null) load();
    },
    setIssue(issue) { setForm({ issue }); load(); },
    setRequest(text) { setForm({ request: text }); searchAdvisory(); },
    setTool: tool => setForm({ tool }),
    setBranch: branch => setForm({ branch }),
    setDocker: docker => { patch({ placed: true }); setForm({ docker }); },
    reload: load,
    openSimilar(index) {
      const current = state.read(), result = current.advisory.results[index];
      if (current.start || !result?.opens) return;
      kept = { project: currentProject(), request: current.form.request };
      close();
      similarWork.open(result.found);
    },
    start() {
      const current = state.read(), { form } = current;
      if (current.start || current.holder || startByHandHold(current)) return;
      if (placeUnknown(current)) return patch({ start: "waits", cancellable: true, message: say`Looking up where this task runs…`, error: "" });
      // Its end would read as the end of this one.
      if (ending) return patch({ start: "waits", cancellable: true, message: say`Calling off the start before this one…`, error: "" });
      patch({ start: "sent", cancellable: false, message: "", error: "" });
      const sent = send({ kind: "start_by_hand", target: form.target, issue_number: form.target === "task" ? form.issue : null,
        request: form.target === "one_off" ? form.request.trim() : "", tool: form.target === "terminal" ? null : form.tool || null,
        branch: form.branch || null, docker: form.target !== "terminal" && form.docker && current.choices.docker,
        ...(fromQueue(current) ? { from_queue: true } : {}) });
      if (sent === "unavailable") patch({ start: "", error: say`gwt is not connected, so nothing was started. Try again once it is connected.` });
    },
    // The session that holds the work is stopped or shown once.
    answerHolder(kind) {
      const { holder, asked } = state.read();
      if (asked || !holder?.fingerprint || !holder.holder_window_id || holder[kind === "move_existing_pane" ? "move_available" : "stop_available"] !== true) return;
      const sent = sendAction({ kind, fingerprint: holder.fingerprint, window_id: holder.holder_window_id }, { queueIfDisconnected: false });
      if (sent === "sent") patch({ asked: kind, error: "" });
      else patch({ error: say`gwt is not connected. Try again in a moment.` });
    },
    cancel() {
      const current = state.read();
      if (!current.open || isLocked(current)) return;
      if (current.session) ending = sendAction({ kind: "cancel" }) === "sent";
      close();
    },
  };

  state.subscribe(startByHandView, view => store.update(() => view));
  state.subscribe(current => current.open, open => visibilityModel.update(current => current.open === open ? current : { open }));
  const element = createDetachedIslandContainer(document);
  placeIslandContainer(element, document.body);
  mountIsland("start-by-hand", element, { store, actions });

  return {
    visibilityModel,
    // `issue` or `branch` is what the button stood beside. `now` presses Start
    // on what the sheet opens with: gwt's own choices, on this computer.
    // `fromQueue`: the queue's own work on it starts, without waiting for its turn.
    open({ issue = null, branch = "", now = false, fromQueue: queued = false } = {}) {
      const tasks = waitingTasks(), target = issue || !branch ? "task" : "one_off";
      const back = kept?.project === currentProject() && !issue ? kept.request : "";
      kept = null;
      if (issue && !tasks.some(task => task.number === issue)) tasks.unshift({ number: issue, title: "" });
      state.update(() => ({ ...CLOSED, open: true, tasks, room: room(), queued: queued ? issue : null,
        form: { ...EMPTY_FORM, target: back ? "one_off" : target, issue: issue ?? (target === "task" ? tasks[0]?.number ?? null : null), branch, request: back } }));
      load();
      if (back) searchAdvisory();
      if (now) actions.start();
    },
    applyChoices(event) {
      const current = state.read();
      if (!current.open || event.request_id !== request) return;
      const choices = { loading: false, error: said(event.error) || "", tools: (event.tools || []).map(tool => (tool.unavailable ? { ...tool, unavailable: inWords(tool.unavailable) } : tool)), local: event.local_branches || [], remote: event.remote_branches || [], docker: event.docker === true, dockerFirst: event.docker_first === true };
      const place = !current.placed && fromQueue(current) ? event.docker_first === true : current.form.docker;
      const form = { ...current.form, docker: place && choices.docker, tool: choices.tools.some(tool => (tool.tool ?? "") === current.form.tool) ? current.form.tool : "" };
      const waited = current.start === "waits";
      patch({ choices, form, ...(waited ? { start: "", cancellable: false, message: "" } : {}) });
      if (waited) actions.start();
    },
    // True when the state belongs to a start of this sheet.
    applyWizard(wizard) {
      const current = state.read();
      if (!wizard) {
        if (ending) {
          ending = false;
          if (current.start === "waits") {
            patch({ start: "", cancellable: false, message: "" });
            actions.start();
          }
          return false;
        }
        // Nothing of gwt's is open any more: the work began, or was called off.
        // A quick start is over before its own state gets here: the page takes
        // only the newest one.
        if (current.start === "sent" || current.start === "seen" || current.session) close();
        return false;
      }
      if (!wizard.one_go) return false;
      const holder = wizard.holder_decision || null, error = said(wizard.error || wizard.hydration_error) || "";
      const moving = Boolean(wizard.runtime_resolution_pending || wizard.launch_materialization_pending || wizard.is_hydrating);
      // A page that opened later still gets the question and the reason.
      if (!current.open && (holder || error)) this.open({ issue: wizard.linked_issue_number || null, fromQueue: wizard.from_queue === true });
      if (!state.read().open) return true;
      const answered = !holder || holder.fingerprint !== current.holder?.fingerprint || error;
      patch({ session: true, holder, error, start: error || holder ? "" : "seen", asked: answered ? "" : current.asked,
        cancellable: moving && !wizard.launch_materialization_pending,
        message: said(wizard.launch_materialization_pending ? wizard.launch_materialization_message : wizard.runtime_resolution_message) });
      return true;
    },
    applyOpenError({ title, message }) {
      if (title !== "Start by hand") return false;
      // A sheet that closed already leaves the reason to the general one.
      if (!state.read().open) return false;
      patch({ start: "", session: false, holder: null, error: message ? said(inWords(message)) : say`It could not be started.` });
      return true;
    },
    applyAdvisory(event) {
      if (event.id !== START_BY_HAND_ID) return false;
      if (event.request_id !== advisory || !state.read().open) return true;
      patch({ advisory: { loading: false, searched: true, results: (event.results || []).slice(0, 5).map(found => ({ kind: SIMILAR_KINDS[found.scope] || say`Earlier work`,
        title: found.title || "", subtitle: found.subtitle || "", opens: similarWork.opens(found), found })) } });
      return true;
    },
    // Answers on their way are lost with the connection.
    connected() {
      const current = state.read();
      ending = false;
      if (!current.open) return;
      // Whether a start that was on its way arrived is not known, so it can be left.
      patch({ room: room(), asked: "", cancellable: Boolean(current.start), start: current.start === "sent" ? "lost" : current.start });
      if (current.choices.loading) load();
      if (current.advisory.loading && !timer) searchAdvisory();
    },
    // Escape is Cancel. An open sheet takes the key even when it cannot close.
    escape(event) {
      if (!state.read().open) return false;
      event.preventDefault();
      actions.cancel();
      return true;
    },
  };
}
