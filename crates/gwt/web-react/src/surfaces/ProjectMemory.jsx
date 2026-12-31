import { useId, useLayoutEffect, useRef } from "react";
import { focusElement, goToSection } from "../hosts/focus.js";
import { useDraft } from "../hosts/useDraft.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { beginning, withoutMarks } from "./plain-text.js";
import { locale, said, say } from "../../../web/say.js";

// What the agents of this project learned (lessons-semantic-search FR-036 to
// FR-041), in the settings of the project. The host is
// crates/gwt/web/project-memory.js.
const selectView = view => view;
const PARTS = { Context: say`When it came up`, Learning: say`What was learned`, "Future Action": say`Next time`, "": say`Text` };
const number = count => count.toLocaleString("en-US");

// An older entry can be a page long: its row shows the beginning.
const LONG = 480;

function dateLabel(date) {
  const day = new Date(`${date}T00:00:00Z`);
  return Number.isNaN(day.getTime()) ? date
    : day.toLocaleDateString(locale, { timeZone: "UTC", year: "numeric", month: "short", day: "numeric" });
}

function EditEntry({ edit, busy, error, actions }) {
  const first = useRef(null);
  useLayoutEffect(() => focusElement(first.current), []);
  const [title, setTitle] = useDraft(edit.title, value => actions.type({ title: value }));
  return (
    <form className="gwt-memory__edit" data-role="memory-edit" onSubmit={event => { event.preventDefault(); actions.save(); }}
      onKeyDown={event => { if (event.key === "Escape" && !event.nativeEvent.isComposing) { event.stopPropagation(); actions.cancel(); } }}>
      <label className="settings-field"><span>{say`Title`}</span>
        <input ref={first} type="text" className="settings-input" autoComplete="off" value={title} onInput={event => setTitle(event.currentTarget.value)} />
      </label>
      {edit.names.map((name, at) => <EditPart key={name} name={name} text={edit.parts[at]} onType={text => actions.typePart(at, text)} />)}
      {error ? <p className="settings-status" data-kind="error" role="alert">{said(error)}</p> : null}
      <div className="gwt-memory__buttons">
        <button type="submit" className="wizard-button primary is-compact" data-action="save-memory" disabled={busy || !title.trim()}>{busy ? say`Saving…` : say`Save`}</button>
        <button type="button" className="wizard-button is-compact" data-action="cancel-memory" disabled={busy} onClick={actions.cancel}>{say`Cancel`}</button>
      </div>
    </form>
  );
}

function EditPart({ name, text, onType }) {
  const [shown, setShown] = useDraft(text, onType);
  const id = useId();
  return <div className="settings-field"><label htmlFor={id}>{PARTS[name] || name}</label>
    <textarea id={id} className="settings-input" rows={Math.min(12, Math.max(2, shown.split("\n").length))} value={shown} onInput={event => setShown(event.currentTarget.value)} />
  </div>;
}

function Entry({ entry, busy, returned, actions }) {
  const edit = useRef(null);
  // The keyboard goes on from the entry that was corrected or put back.
  useLayoutEffect(() => { if (returned) focusElement(edit.current); }, []);
  const lead = entry.parts.find(part => part.name === "Learning") || entry.parts[0];
  const text = withoutMarks(lead?.text || ""), short = beginning(text, LONG);
  const rest = entry.parts.filter(part => part.text && (part !== lead || short !== text));
  const title = entry.title || say`Untitled`;
  return (
    <li data-role="memory" data-memory-id={entry.id}>
      <div className="gwt-memory__text">
        <b>{title}</b>
        {short ? <p>{short}</p> : null}
        {rest.length ? <details><summary>{say`More`}</summary>
          <dl>{rest.map(part => <div key={part.name}><dt>{PARTS[part.name] || part.name}</dt><dd>{withoutMarks(part.text)}</dd></div>)}</dl>
        </details> : null}
        {entry.task || entry.date ? <span className="gwt-memory__origin">
          {entry.task ? <button type="button" className="gwt-memory__task" data-action="open-memory-task" onClick={() => actions.openTask(entry.task)}>{say`Task #${entry.task}`}</button> : null}
          {entry.date ? <time dateTime={entry.date}>{dateLabel(entry.date)}</time> : null}
        </span> : null}
      </div>
      <div className="gwt-memory__buttons">
        <button ref={edit} type="button" className="wizard-button is-compact" data-action="edit-memory" disabled={busy} aria-label={say`Edit: ${title}`} onClick={() => actions.edit(entry)}>{say`Edit`}</button>
        <button type="button" className="wizard-button is-compact" data-action="forget-memory" disabled={busy} aria-label={say`Forget: ${title}`} onClick={() => actions.forget(entry)}>{say`Forget`}</button>
      </div>
    </li>
  );
}

function Forgotten({ item, busy, actions }) {
  const undo = useRef(null);
  useLayoutEffect(() => focusElement(undo.current), []);
  const title = item.title || say`Untitled`;
  return (
    <li className="gwt-memory__gone" data-role="forgotten-memory">
      <p role="status">{say`Forgotten: ${<b key="title">{title}</b>}. Tasks no longer read it.`}</p>
      <button ref={undo} type="button" className="wizard-button is-compact" data-action="restore-memory" aria-disabled={busy || undefined} aria-label={say`Undo: ${title}`} onClick={() => { if (!busy) actions.restore(item); }}>{say`Undo`}</button>
    </li>
  );
}

function List({ view, actions }) {
  const { view: { entries, matched, total }, forgotten, edit, returned, changing: busy, changeError } = view;
  const known = new Set(entries.map(entry => entry.id));
  const gone = after => forgotten.filter(item => (known.has(item.after) ? item.after : null) === after)
    .map(item => <Forgotten key={item.key} item={item} busy={busy} actions={actions} />);
  const editor = edit ? <EditEntry key={edit.id} edit={edit} busy={busy} error={changeError} actions={actions} /> : null;
  return <>
    {/* An entry that changed meanwhile leaves the words typed for it here. */}
    {edit && !known.has(edit.id) ? editor : null}
    {changeError && !edit ? <p className="settings-status" data-kind="error" role="alert">{said(changeError)}</p> : null}
    {total || forgotten.length ? <ul aria-label={say`Project memory`}>
      {gone(null)}
      {entries.flatMap(entry => [
        edit?.id === entry.id ? <li key={entry.id} className="gwt-memory__editing">{editor}</li>
          : <Entry key={entry.id} entry={entry} busy={busy} returned={returned === entry.id} actions={actions} />,
        ...gone(entry.id),
      ])}
    </ul> : <p className="settings-help">{say`Nothing yet. Tasks add to it as they learn something.`}</p>}
    {total && !matched ? <p className="settings-help" role="status">{say`Nothing has every word of "${view.query.trim()}".`}</p> : null}
    {matched > entries.length ? <div className="gwt-memory__more">
      <span>{say`${entries.length} of ${number(matched)} entries`}</span>
      <button type="button" className="wizard-button is-compact" data-action="more-memory" disabled={view.loading || busy} onClick={actions.more}>{say`Show more`}</button>
    </div> : null}
  </>;
}

export function ProjectMemory({ store, actions, first }) {
  const view = useStoreSelector(store, selectView);
  const section = useRef(null), shown = useRef(0);
  const [query, setQuery] = useDraft(view.query, actions.find);
  const loaded = Boolean(view.view);
  useLayoutEffect(() => {
    if (!loaded || view.reveal === shown.current) return;
    shown.current = view.reveal;
    goToSection(section.current);
  }, [loaded, view.reveal]);
  const total = view.view?.total || 0;
  return (
    <section ref={section} className="gwt-memory" aria-labelledby="project-memory-title">
      <h3 className="settings-card-title" id="project-memory-title">{say`Project memory`}{total ? <span>{total === 1 ? say`1 entry` : say`${number(total)} entries`}</span> : null}</h3>
      <div className="settings-card">
        <p className="settings-help">{say`What tasks learned in this project. Agents search it before similar work and add to it. It is saved on this computer.`}</p>
        {total > first || view.query ? <input type="search" className="settings-input gwt-memory__find" data-role="find-memory" aria-label={say`Find in project memory`} placeholder={say`Find in memory`}
          autoComplete="off" value={query} onInput={event => setQuery(event.currentTarget.value)} /> : null}
        {view.error ? <div className="gwt-memory__failed"><p className="settings-status" data-kind="error" role="alert">{said(view.error)}</p>
          <button type="button" className="wizard-button is-compact" data-action="retry-memory" onClick={actions.retry}>{say`Try again`}</button></div>
          : loaded ? <List view={view} actions={actions} />
            : <p className="settings-help" role="status">{say`Loading…`}</p>}
      </div>
    </section>
  );
}
