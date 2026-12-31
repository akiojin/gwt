import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateOf } from "../../../web/time-format.js";
import { sizeInWords } from "../../../web/size-format.js";

// What can be cleared on this computer: folders of finished tasks, changes set
// aside before a cleanup, and records of projects nobody uses anymore
// (specs/gui/repository-browser-window.md FR-100 to FR-103). The backend
// decided every state and reason shown here. This screen only shows them.
const selectView = state => state;
const FIRST_ROWS = 50;

const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;
const inWords = parts => (parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}` : parts[0]);

// Every string this surface shows.
const COPY = {
  title: "What can be cleared",
  lead: "What finished work left on this computer. gwt checks each thing first: anything with changes or commits that are nowhere else stays, and so does whatever it can't be sure about. This screen only shows you. It deletes nothing.",
  back: "← Branches",
  refresh: "Check again",
  reading: "Reading…",
  progress: (done, total) => `Checking ${Math.min(done + 1, total)} of ${total}…`,
  measuring: "Measuring…",
  nothing: "Nothing can be cleared right now.",
  partly: "Not everything could be read. Choose Check again to try once more.",
  found: (parts, one, bytes) => `${inWords(parts)} can be cleared.${bytes ? ` ${one ? "It takes" : "They take"} ${sizeInWords(bytes)}.` : ""}`,
  counted: {
    folders: count => plural(count, "folder"),
    saved: count => plural(count, "saved change"),
    projects: count => `the records of ${plural(count, "project")}`,
  },
  states: { waiting: "Not checked yet", checking: "Checking…", clear: "Can be cleared" },
  unmeasured: "Size unknown",
  showAll: count => `Show all ${count}`,
  folders: {
    title: "Folders of finished tasks",
    lead: base => `The folder and the local branch of a task whose work is in ${base ? `origin/${base}` : "the base branch"}. To clean them up, go back to Branches and select them there.`,
    empty: "No folder of a finished task is left over.",
    detached: "No branch",
    stay: count => `${plural(count, "folder")} ${count === 1 ? "stays" : "stay"}`,
    measure: "Measure them too",
  },
  saved: {
    title: "Changes saved before a cleanup",
    lead: base => `Changes that were not committed when gwt removed their folder. A saved change can be cleared once the commit it stands on and every file in it are in ${base ? `origin/${base}` : "the base branch"}, with the same content.`,
    empty: "No saved change can be cleared.",
    at: (time, files) => `Saved ${time} · ${plural(files, "file")}`,
    stay: count => `${plural(count, "saved change")} ${count === 1 ? "stays" : "stay"}`,
    older: (shown, total) => `The latest ${shown} of ${total} were checked.`,
  },
  projects: {
    title: "Projects not used for 180 days",
    lead: "What gwt itself kept about projects whose folder it can't find anymore, on the whole computer. Your own files are not in it.",
    empty: "gwt keeps no records of unused projects.",
    unknown: "A project whose folder is not known",
    used: time => `Last used ${time}`,
    longest: (shown, total) => `The ${shown} unused for longest are listed, of ${total}.`,
  },
};

function when(value) {
  const at = new Date(value);
  return Number.isNaN(at.getTime()) ? value : dateOf(at);
}

const Size = ({ row }) => <span className="repo-screen__cell-size">{row.bytes !== null && row.bytes !== undefined ? sizeInWords(row.bytes) : row.unmeasured ? COPY.unmeasured : ""}</span>;

// `code` marks what is a name in the repository rather than words.
function Row({ row, name, mono = true, detail, code = false }) {
  return (
    <li className="repo-screen__row repo-screen__row--clearable" data-clearable={row.key} data-state={row.state}>
      <span className="repo-screen__cell-name">
        <span className={`repo-screen__name${mono ? " repo-screen__mono" : ""}`}>{name}</span>
        {detail ? <span className={`repo-screen__faint${code ? " repo-screen__mono" : ""}`}>{detail}</span> : null}
      </span>
      <Size row={row} />
      <span className="repo-screen__cell-state" data-kept={row.state === "clear" ? undefined : true}>{COPY.states[row.state] ?? row.reason}</span>
    </li>
  );
}

function Rows({ list, rows, view, actions, row }) {
  const open = view.showAll[list] || rows.length <= FIRST_ROWS;
  return (
    <>
      <ul className="repo-screen__table">{(open ? rows : rows.slice(0, FIRST_ROWS)).map(row)}</ul>
      {open ? null : <button type="button" className="repo-screen__more" onClick={() => actions.showAll(list)}>{COPY.showAll(rows.length)}</button>}
    </>
  );
}

// `row` draws one row. Those that stay are folded: the list answers what can go.
function Section({ id, view, actions, lead, row, note, children }) {
  const { rows, error } = view[id];
  const copy = COPY[id];
  const listed = rows?.filter(({ state }) => state !== "stays") ?? [];
  const staying = rows?.filter(({ state }) => state === "stays") ?? [];
  const clear = listed.filter(({ state }) => state === "clear").length;
  return (
    <section className="repo-screen__section" aria-label={copy.title} data-clearable-section={id}>
      <h2>{copy.title}{rows ? <span className="repo-screen__count">{id === "projects" ? view[id].total : clear}</span> : null}</h2>
      <p className="repo-screen__lead">{lead}</p>
      {error ? <p className="repo-screen__error" role="alert">{error}</p> : null}
      {!rows && !error && !view.interrupted ? <p className="repo-screen__lead">{COPY.reading}</p> : null}
      {rows && !listed.length ? <p className="repo-screen__empty">{copy.empty}</p> : null}
      {listed.length ? <Rows list={id} rows={listed} view={view} actions={actions} row={row} /> : null}
      {staying.length ? (
        <details className="repo-screen__staying">
          <summary>{copy.stay(staying.length)}</summary>
          {children}
          <Rows list={`${id}-staying`} rows={staying} view={view} actions={actions} row={row} />
        </details>
      ) : null}
      {note ? <p className="repo-screen__lead">{note}</p> : null}
    </section>
  );
}

// What came out, once everything was looked at; until then, how far it is.
function summaryOf(view) {
  if (view.interrupted) return view.interrupted;
  const sections = ["folders", "saved", "projects"];
  if (sections.some(id => !view[id].rows && !view[id].error)) return COPY.reading;
  const judged = [...view.folders.rows ?? [], ...view.saved.rows ?? []];
  const open = judged.filter(({ state }) => state === "waiting" || state === "checking").length;
  if (open) return COPY.progress(judged.length - open, judged.length);
  if (view.checking) return COPY.measuring;
  const clear = id => (view[id].rows ?? []).filter(({ state }) => state === "clear");
  const counts = { folders: clear("folders").length, saved: clear("saved").length, projects: view.projects.total };
  const found = sections.filter(id => counts[id]);
  const partly = sections.some(id => view[id].error);
  if (!found.length) return partly ? COPY.partly : COPY.nothing;
  const parts = found.map(id => COPY.counted[id](counts[id]));
  const words = COPY.found(parts, found.length === 1 && counts[found[0]] === 1,
    clear("folders").reduce((sum, { bytes }) => sum + (bytes ?? 0), view.projects.bytes));
  return `${words[0].toUpperCase()}${words.slice(1)}${partly ? ` ${COPY.partly}` : ""}`;
}

export function ClearableScreen({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const { folders, saved, projects, base } = view;
  const measurable = !folders.measured && !view.checking;
  return (
    <section className="repo-screen" aria-label={COPY.title} aria-busy={view.checking}>
      <header className="repo-screen__header">
        <div>
          <button type="button" className="repo-screen__back" data-clearable-back onClick={actions.back}>{COPY.back}</button>
          <h1>{COPY.title}</h1>
          <p className="repo-screen__lead">{COPY.lead}</p>
        </div>
        <button type="button" data-clearable-refresh disabled={view.checking} onClick={actions.reload}>{COPY.refresh}</button>
      </header>
      <p className="repo-screen__summary" role="status" data-clearable-summary>{summaryOf(view)}</p>
      <Section id="folders" view={view} actions={actions} lead={COPY.folders.lead(base)}
        row={row => <Row key={row.key} row={row} name={row.place} code detail={row.branch || COPY.folders.detached} />}>
        {measurable ? <button type="button" className="repo-screen__more" data-clearable-measure onClick={actions.measureStaying}>{COPY.folders.measure}</button> : null}
      </Section>
      <Section id="saved" view={view} actions={actions} lead={COPY.saved.lead(base)}
        note={saved.rows && saved.total > saved.rows.length ? COPY.saved.older(saved.rows.length, saved.total) : null}
        row={row => <Row key={row.key} row={row} name={row.branch} detail={COPY.saved.at(when(row.savedAt), row.fileCount)} />} />
      <Section id="projects" view={view} actions={actions} lead={COPY.projects.lead}
        note={projects.rows && projects.total > projects.rows.length ? COPY.projects.longest(projects.rows.length, projects.total) : null}
        row={row => <Row key={row.key} row={row} mono={Boolean(row.folder)} name={row.folder || COPY.projects.unknown} detail={COPY.projects.used(when(row.lastUsed))} />} />
    </section>
  );
}
