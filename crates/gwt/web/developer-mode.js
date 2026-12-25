// Settings > Measurement > Developer Mode (SPEC developer-mode): detailed
// records of gwt's own work. They change what is recorded, never what gwt does.
//
// Nothing polls. The state is read when the tab opens, after every request and
// once when a running record reaches its end.

const SCOPES = [
  ["all", "Everything"],
  ["event_loop", "Screen events"],
  ["operations", "gwtd operations"],
  ["routes", "Measured actions"],
  ["sent", "What was sent to the screen"],
];
const DURATIONS = [[60, "1 minute"], [300, "5 minutes"], [600, "10 minutes"]];
const ENDINGS = {
  time: "The time was up.",
  stopped: "You stopped it.",
  full: "It was full, so it ended early.",
};
const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";

const plural = (count, name) => `${count.toLocaleString("en-US")} ${name}${count === 1 ? "" : "s"}`;

// What is missing from the records. Missing is never shown as "none" when gwt
// cannot know it.
export function developerModeNotes(status) {
  const notes = [];
  if (status.kept_one_in > 1) {
    notes.push(`Keeping 1 of ${status.kept_one_in} records: recording passed its limit of ${status.cpu_percent_limit}% of one CPU core.`);
  }
  const { thinned, busy, log } = status.losses;
  if (thinned + busy > 0) {
    notes.push(`${plural(thinned + busy, "record")} left out since gwt started (${thinned.toLocaleString("en-US")} over the limit, ${busy.toLocaleString("en-US")} while busy).`);
  }
  if (!log) notes.push("gwt cannot tell whether its log lost records, because it has no log now.");
  else if (log.overflowed + log.write_failed > 0) {
    notes.push(`The log lost ${plural(log.overflowed + log.write_failed, "line")} since gwt started (${log.overflowed.toLocaleString("en-US")} too fast, ${log.write_failed.toLocaleString("en-US")} not written to disk).`);
  }
  return notes;
}

export function captureText(capture) {
  if (!capture) return "";
  const start = capture.trigger === "startup" ? "Recording this start" : "Recording";
  if (!capture.ended) {
    const end = new Date(Date.parse(capture.started_at) + capture.seconds * 1000);
    return `${start} until ${end.toLocaleTimeString("en-US")}. Nothing is written to a file.`;
  }
  return `${plural(capture.entries, "record")} kept in memory. ${ENDINGS[capture.ended]} Quitting gwt discards them.`;
}

export function createDeveloperMode({ window, send, scheduleTimeout = window.setTimeout.bind(window), cancelTimeout = window.clearTimeout.bind(window) }) {
  const views = new Set();
  let status = null;
  let text = null;
  let error = "";
  let request = 0;
  let pending = false;
  let timer = null;

  function render() {
    for (const view of views) view.render();
  }

  function ask(action) {
    cancelTimeout(timer);
    request += 1;
    pending = send({ kind: "developer_mode", request_id: request, ...action }) !== "unavailable";
    error = pending ? "" : NOT_CONNECTED;
    render();
  }

  function apply(event) {
    // A later press already asked for something newer.
    if (event.request_id !== request) return;
    pending = false;
    status = event.status;
    error = event.error || "";
    if (event.document) text = event.document;
    if (!status.capture?.ended) text = null;
    if (views.size && status.capture && !status.capture.ended) {
      const left = Date.parse(status.capture.started_at) + status.capture.seconds * 1000 - Date.now();
      timer = scheduleTimeout(() => ask({ action: "status" }), Math.max(left, 0) + 500);
    }
    render();
  }

  function save() {
    const url = window.URL.createObjectURL(new window.Blob([text], { type: "application/x-ndjson" }));
    const link = window.document.createElement("a");
    link.href = url;
    link.download = `gwt-developer-mode-${status.capture.started_at.slice(0, 19).replaceAll(":", "-")}.jsonl`;
    link.click();
    scheduleTimeout(() => window.URL.revokeObjectURL(url), 60_000);
  }

  // `row`, `toggle` and `button` are the building blocks of the settings.
  function mount(host, { row, toggle, button }) {
    const { document } = window;
    const element = (tag, className, content = "") => {
      const node = document.createElement(tag);
      node.className = className;
      node.textContent = content;
      return node;
    };
    const select = (label, choices) => {
      const node = element("select", "settings-select");
      node.setAttribute("aria-label", label);
      node.append(...choices.map(([value, name]) => {
        const option = element("option", "", name);
        option.value = String(value);
        return option;
      }));
      return node;
    };

    const enabled = toggle(document, { label: "Developer Mode" });
    enabled.addEventListener("change", () => ask({ action: "set_enabled", enabled: enabled.checked }));
    const notes = element("p", "settings-help");
    notes.dataset.developerMode = "notes";

    const scope = select("What to record", SCOPES);
    const seconds = select("How long to record", DURATIONS);
    const start = button("Record", () => ask({ action: "start_capture", scope: scope.value, seconds: Number(seconds.value) }), { action: "developer-capture-start" });
    const stop = button("Stop", () => ask({ action: "stop_capture" }), { action: "developer-capture-stop" });
    const review = button("Review", () => ask({ action: "document" }), { action: "developer-capture-review" });
    const discard = button("Discard", () => ask({ action: "discard_capture" }), { action: "developer-capture-discard" });
    const captured = element("p", "settings-help");
    captured.dataset.developerMode = "capture";
    captured.setAttribute("role", "status");

    const next = toggle(document, { label: "Record the next start" });
    next.addEventListener("change", () => ask({ action: "reserve_next_start", scope: next.checked ? "all" : null }));

    const failure = element("p", "settings-help settings-row-attention");
    failure.dataset.developerMode = "error";
    failure.setAttribute("role", "alert");

    const contents = element("pre", "developer-mode-contents");
    contents.tabIndex = 0;
    contents.setAttribute("aria-label", "Recorded data");
    const saveFile = button("Save file", save, { action: "developer-capture-save" });
    const contentsRow = row({
      title: "Recorded data",
      help: "This is all that the file will hold. gwt sends it nowhere.",
      controls: [saveFile],
      details: [contents],
    });
    contentsRow.classList.add("settings-row-stacked");

    host.replaceChildren(
      row({
        title: "Developer Mode",
        help: "Adds detailed records to gwt's log: what ran, how long it took and how much was sent to the screen. It changes only what is recorded, not how gwt works. Prompts, terminal text, Issue text, paths and keys are never recorded. It stays on until you turn it off.",
        controls: [enabled],
        details: [notes, failure],
      }),
      row({
        title: "Record for a while",
        help: "Keeps the same records in memory, also while Developer Mode is off. You can read them before you save a file.",
        controls: [scope, seconds, start, stop, review, discard],
        details: [captured],
      }),
      contentsRow,
      row({
        title: "Record the next start",
        help: "Records the first 2 minutes of the next start, once.",
        controls: [next],
      }),
    );

    const view = {
      render() {
        const locked = pending || !status;
        for (const control of [enabled, next, scope, seconds, start, stop, review, discard]) control.disabled = locked;
        const capture = status?.capture;
        enabled.checked = Boolean(status?.enabled);
        next.checked = Boolean(status?.capture_next_start);
        notes.textContent = status ? developerModeNotes(status).join(" ") : "Loading…";
        notes.hidden = !notes.textContent;
        for (const control of [scope, seconds, start]) control.hidden = Boolean(capture);
        stop.hidden = !capture || Boolean(capture.ended);
        for (const control of [review, discard]) control.hidden = !capture?.ended;
        captured.textContent = captureText(capture);
        captured.hidden = !capture;
        contentsRow.hidden = !text;
        if (contents.textContent !== (text ?? "")) contents.textContent = text ?? "";
        failure.textContent = error;
        failure.hidden = !error;
      },
    };
    views.add(view);
    ask({ action: "status" });
    return () => {
      views.delete(view);
      if (!views.size) cancelTimeout(timer);
      host.replaceChildren();
    };
  }

  return Object.freeze({ mount, apply });
}
