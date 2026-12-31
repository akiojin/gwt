import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateOf } from "../../../web/time-format.js";
import { sizeInWords } from "../../../web/size-format.js";

// What can be cleared on this computer: folders of finished tasks, build
// caches, changes set aside before a cleanup, and records of projects nobody
// uses anymore (specs/gui/repository-browser-window.md FR-100 to FR-109). The backend
// decided every state and reason shown here, and the switch that lets a person
// clear anything is off until they turn it on.
const selectView = state => state;
const FIRST_ROWS = 50;

const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;
const inWords = parts => (parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}` : parts[0]);

// Every string this surface shows.
const COPY = {
  title: "What can be cleared",
  lead: "What finished work left on this computer. gwt checks each thing first: anything with changes or commits that are nowhere else stays, and so does whatever it can't be sure about.",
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
    builds: count => plural(count, "build cache"),
    saved: count => plural(count, "saved change"),
    projects: count => `the records of ${plural(count, "project")}`,
  },
  states: { waiting: "Not checked yet", checking: "Checking…", clear: "Can be cleared" },
  unmeasured: "Size unknown",
  allow: {
    title: "Let this screen clear things",
    off: "Off: this screen only shows you, and nothing here is deleted or moved.",
    on: "On: choose what goes. gwt checks each thing once more right before it goes.",
  },
  select: name => `Select ${name}`,
  all: count => `Select all ${count}`,
  none: "Clear selection",
  acting: "Working…",
  actingOn: ({ at, of }) => (of > 1 ? `Deleting ${at} of ${of}…` : "Deleting…"),
  frees: (bytes, unknown) => `Frees about ${sizeInWords(bytes)}${unknown ? `, and ${unknown} more whose size is unknown` : ""}.`,
  cachePart: bytes => `${sizeInWords(bytes)} build cache`,
  showAll: count => `Show all ${count}`,
  folders: {
    title: "Folders of finished tasks",
    lead: base => `The folder and the local branch of a task whose work is in ${base ? `origin/${base}` : "the base branch"}.`,
    clear: count => `Clean up ${plural(count, "folder")}…`,
    empty: "No folder of a finished task is left over.",
    detached: "No branch",
    stay: count => `${plural(count, "folder")} ${count === 1 ? "stays" : "stay"}`,
    measure: "Measure them too",
  },
  builds: {
    title: "Build caches",
    lead: free => `What building with Cargo leaves in the target folder. Deleting it loses no work, even where changes are unfinished: only the next build there takes longer.${free === null ? "" : ` ${sizeInWords(free)} is free on this disk now.`}`,
    clear: count => `Delete ${plural(count, "build cache")}…`,
    empty: "No build cache can be deleted.",
    stay: count => `${plural(count, "build cache")} ${count === 1 ? "stays" : "stay"}`,
  },
  saved: {
    title: "Changes saved before a cleanup",
    lead: base => `Changes that were not committed when gwt removed their folder. A saved change can be cleared once the commit it stands on and every file in it are in ${base ? `origin/${base}` : "the base branch"}, with the same content.`,
    empty: "No saved change can be cleared.",
    clear: count => `Delete ${plural(count, "saved change")}…`,
    retention: "Delete old ones by themselves",
    retentionLead: "Only those with everything already in the base branch, in every project gwt runs tasks for on this computer. The others stay, however old they are.",
    days: { 0: "Never", 90: "After 90 days", 180: "After 180 days", 365: "After a year" },
    otherDays: days => `After ${plural(days, "day")}`,
    at: (time, files) => `Saved ${time} · ${plural(files, "file")}`,
    stay: count => `${plural(count, "saved change")} ${count === 1 ? "stays" : "stay"}`,
    older: (shown, total) => `The latest ${shown} of ${total} ${shown === 1 ? "was" : "were"} checked.`,
  },
  projects: {
    title: "Projects not used for 180 days",
    lead: "What gwt itself kept about projects whose folder it can't find anymore, on the whole computer. Your own files are not in it.",
    empty: "gwt keeps no records of unused projects.",
    clear: count => `Move the records of ${plural(count, "project")} aside…`,
    unknown: "A project whose folder is not known",
    used: time => `Last used ${time}`,
    longest: (shown, total) => `The ${shown} unused for longest are listed, of ${total}.`,
  },
};

function when(value) {
  const at = new Date(value);
  return Number.isNaN(at.getTime()) ? value : dateOf(at);
}

const Size = ({ row }) => (
  <span className="repo-screen__cell-size">
    {row.bytes !== null && row.bytes !== undefined ? sizeInWords(row.bytes) : row.unmeasured ? COPY.unmeasured : ""}
    {row.buildBytes ? <span className="repo-screen__cell-part">{COPY.cachePart(row.buildBytes)}</span> : null}
  </span>
);

// `code` marks what is a name in the repository rather than words.
function Row({ row, name, mono = true, detail, code = false, pick }) {
  return (
    <li className={`repo-screen__row repo-screen__row--clearable${pick ? " repo-screen__row--pickable" : ""}`} data-clearable={row.key} data-state={row.state}>
      {pick ? (
        <label className="repo-screen__pick">
          {row.state === "clear" ? <input type="checkbox" className="repo-screen__check" aria-label={COPY.select(name)} checked={pick.on} disabled={pick.busy} onChange={pick.toggle} /> : null}
        </label>
      ) : null}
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

// What the ticked rows of one section lead to.
function Picked({ id, view, actions, clear }) {
  const all = id === "projects" ? view.projects.total : clear;
  const count = id === "projects" && view.everyProject ? all : view.picked[id].length;
  const busy = view.acting !== null;
  // Moving records aside frees nothing, and saved changes are not measured.
  const sizes = ["folders", "builds"].includes(id) ? view[id].rows.filter(({ key }) => view.picked[id].includes(key)).map(({ bytes }) => bytes) : [];
  const unknown = sizes.filter(bytes => bytes === null || bytes === undefined).length;
  return (
    <div className="repo-screen__buttons" data-clearable-picked={id}>
      {sizes.length ? <span className="repo-screen__faint" data-clearable-frees>{COPY.frees(sizes.reduce((sum, bytes) => sum + (bytes ?? 0), 0), unknown)}</span> : null}
      <button type="button" disabled={busy} onClick={() => (count ? actions.pickNone(id) : actions.pickAll(id))}>{count ? COPY.none : COPY.all(all)}</button>
      {count ? <button type="button" className="repo-screen__primary" data-clearable-clear disabled={busy} onClick={() => actions.clear(id)}>{view.acting === id ? view.progress ? COPY.actingOn(view.progress) : COPY.acting : COPY[id].clear(count)}</button> : null}
    </div>
  );
}

// `row` draws one row. Those that stay are folded: the list answers what can go.
function Section({ id, view, actions, lead, row, note, setting, children }) {
  const { rows, error } = view[id];
  const copy = COPY[id];
  const listed = rows?.filter(({ state }) => state !== "stays") ?? [];
  const staying = rows?.filter(({ state }) => state === "stays") ?? [];
  const clear = listed.filter(({ state }) => state === "clear").length;
  const allowed = view.clearing?.allowed;
  const pickable = one => row(one, allowed ? { on: view.picked[id].includes(one.key), busy: view.acting !== null, toggle: () => actions.toggle(id, one.key) } : undefined);
  const done = view.done[id];
  return (
    <section className="repo-screen__section" aria-label={copy.title} data-clearable-section={id}>
      <h2>{copy.title}{rows ? <span className="repo-screen__count">{id === "projects" ? view[id].total : clear}</span> : null}</h2>
      <p className="repo-screen__lead">{lead}</p>
      {error ? <p className="repo-screen__error" role="alert">{error}</p> : null}
      {!rows && !error && !view.interrupted ? <p className="repo-screen__lead">{COPY.reading}</p> : null}
      {rows && !listed.length ? <p className="repo-screen__empty">{copy.empty}</p> : null}
      {listed.length ? <Rows list={id} rows={listed} view={view} actions={actions} row={pickable} /> : null}
      {allowed && clear ? <Picked id={id} view={view} actions={actions} clear={clear} /> : null}
      {done ? <p className={done.failed ? "repo-screen__error" : "repo-screen__lead"} role={done.failed ? "alert" : "status"} data-clearable-done>{done.text}</p> : null}
      {staying.length ? (
        <details className="repo-screen__staying">
          <summary>{copy.stay(staying.length)}</summary>
          {children}
          <Rows list={`${id}-staying`} rows={staying} view={view} actions={actions} row={one => row(one)} />
        </details>
      ) : null}
      {note ? <p className="repo-screen__lead">{note}</p> : null}
      {allowed ? setting : null}
    </section>
  );
}

// The switch. Until it is on, nothing on this screen can be picked.
function Allow({ view, actions }) {
  const { clearing, setting } = view;
  return (
    <div className="repo-screen__auto" data-clearable-allow={clearing?.allowed ?? "unread"}>
      <div className="repo-screen__bar">
        <div>
          <h2 id="clearable-allow">{COPY.allow.title}</h2>
          <p className="repo-screen__lead">{clearing?.allowed ? COPY.allow.on : COPY.allow.off}</p>
        </div>
        <input type="checkbox" role="switch" className="settings-checkbox settings-switch" aria-labelledby="clearable-allow"
          checked={clearing?.allowed ?? false} disabled={!clearing || setting.saving || view.acting !== null}
          onChange={event => actions.setAllowed(event.target.checked)} />
      </div>
      {setting.error ? <p className="repo-screen__error" role="alert">{setting.error}</p> : null}
    </div>
  );
}

// How long saved changes are kept once all of them are merged.
function Retention({ view, actions }) {
  const copy = COPY.saved;
  const days = view.clearing?.saved_work_days ?? 0;
  const choices = days in copy.days ? copy.days : { ...copy.days, [days]: copy.otherDays(days) };
  return (
    <div className="repo-screen__bar">
      <div>
        <h3 id="clearable-retention">{copy.retention}</h3>
        <p className="repo-screen__lead">{copy.retentionLead}</p>
      </div>
      <select aria-labelledby="clearable-retention" value={days} disabled={view.setting.saving} data-clearable-retention
        onChange={event => actions.setDays(Number(event.target.value))}>
        {Object.entries(choices).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </select>
    </div>
  );
}

// What came out, once everything was looked at; until then, how far it is.
function summaryOf(view) {
  if (view.interrupted) return view.interrupted;
  const sections = ["folders", "builds", "saved", "projects"];
  if (sections.some(id => !view[id].rows && !view[id].error)) return COPY.reading;
  const judged = [...view.folders.rows ?? [], ...view.builds.rows ?? [], ...view.saved.rows ?? []];
  const open = judged.filter(({ state }) => state === "waiting" || state === "checking").length;
  if (open) return COPY.progress(judged.length - open, judged.length);
  if (view.checking) return COPY.measuring;
  const clear = id => (view[id].rows ?? []).filter(({ state }) => state === "clear");
  const counts = { folders: clear("folders").length, builds: clear("builds").length, saved: clear("saved").length, projects: view.projects.total };
  const found = sections.filter(id => counts[id]);
  const partly = sections.some(id => view[id].error);
  if (!found.length) return partly ? COPY.partly : COPY.nothing;
  // A cache in a folder that can go as a whole is in the size of that folder.
  const whole = new Set(clear("folders").map(({ path }) => path));
  const parts = found.map(id => COPY.counted[id](counts[id]));
  const words = COPY.found(parts, found.length === 1 && counts[found[0]] === 1,
    [...clear("folders"), ...clear("builds").filter(({ path }) => !whole.has(path))].reduce((sum, { bytes }) => sum + (bytes ?? 0), view.projects.bytes));
  return `${words[0].toUpperCase()}${words.slice(1)}${partly ? ` ${COPY.partly}` : ""}`;
}

export function ClearableScreen({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const { folders, builds, saved, projects, base } = view;
  const measurable = folders.rows && !folders.measured && !view.checking;
  const measure = measurable ? <button type="button" className="repo-screen__more" data-clearable-measure onClick={actions.measureStaying}>{COPY.folders.measure}</button> : null;
  return (
    <section className="repo-screen" aria-label={COPY.title} aria-busy={view.checking}>
      <header className="repo-screen__header">
        <div>
          <button type="button" className="repo-screen__back" data-clearable-back onClick={actions.back}>{COPY.back}</button>
          <h1>{COPY.title}</h1>
          <p className="repo-screen__lead">{COPY.lead}</p>
        </div>
        <button type="button" data-clearable-refresh disabled={view.checking || view.acting !== null || view.setting.saving} onClick={actions.reload}>{COPY.refresh}</button>
      </header>
      <p className="repo-screen__summary" role="status" data-clearable-summary>{summaryOf(view)}</p>
      <Allow view={view} actions={actions} />
      <Section id="folders" view={view} actions={actions} lead={COPY.folders.lead(base)}
        row={(row, pick) => <Row key={row.key} row={row} pick={pick} name={row.place} code detail={row.branch || COPY.folders.detached} />}>
        {measure}
      </Section>
      <Section id="builds" view={view} actions={actions} lead={COPY.builds.lead(builds.freeBytes)}
        row={(row, pick) => <Row key={row.key} row={row} pick={pick} name={row.place} code detail={row.branch || COPY.folders.detached} />}>
        {measure}
      </Section>
      <Section id="saved" view={view} actions={actions} lead={COPY.saved.lead(base)}
        note={saved.rows && saved.total > saved.rows.length ? COPY.saved.older(saved.rows.length, saved.total) : null}
        setting={<Retention view={view} actions={actions} />}
        row={(row, pick) => <Row key={row.key} row={row} pick={pick} name={row.branch} detail={COPY.saved.at(when(row.savedAt), row.fileCount)} />} />
      <Section id="projects" view={view} actions={actions} lead={COPY.projects.lead}
        note={projects.rows && projects.total > projects.rows.length ? COPY.projects.longest(projects.rows.length, projects.total) : null}
        row={(row, pick) => <Row key={row.key} row={row} pick={pick} mono={Boolean(row.folder)} name={row.folder || COPY.projects.unknown} detail={COPY.projects.used(when(row.lastUsed))} />} />
    </section>
  );
}
