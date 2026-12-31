import { useEffect, useRef } from "react";
import { focusElement } from "../hosts/focus.js";
import { scrollToNearest } from "../hosts/scroll.js";
import { IndexSettings } from "./IndexSettings.jsx";
import { withoutMarks } from "./plain-text.js";
import { say, said } from "../../../web/say.js";

// The search window of one project (specs/gui/search-window.md). The host
// project-index-search-surface.js derives `view` from what the backend sent;
// this surface only draws it and reports what the person did.

// Below this width the window is one column and a result opens on one press.
const NARROW = 720;
const isNarrow = element => {
  const width = element?.closest(".index-search-root")?.clientWidth || 0;
  return width > 0 && width < NARROW;
};

const KIND = {
  issues: say`Issue`, specs: say`SPEC`, board: say`Message`, discussions: say`Discussion`, works: say`Work`,
  reports: say`Report`, memory: say`Memory`, files: say`File`, "files-docs": say`Doc`,
};

const names = items => items.length < 2 ? items.join("")
  : say`${items.slice(0, -1).reduce((list, item) => say`${list}, ${item}`)} and ${items.at(-1)}`;

function Icon({ name }) {
  const paths = {
    search: <><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></>,
    clock: <><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></>,
    open: <path d="m9 6 6 6-6 6" />,
  };
  return <svg className="index-search-icon" viewBox="0 0 24 24" aria-hidden="true" fill="none"
    stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">{paths[name]}</svg>;
}

// Splits text at the searched words, so the words can be marked. Words are
// data, not a pattern.
function Marked({ text, words }) {
  const escaped = words.filter(Boolean).map(word => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  if (!escaped.length) return text;
  return text.split(new RegExp(`(${escaped.join("|")})`, "giu"))
    .map((part, index) => index % 2 ? <mark key={index}>{part}</mark> : part);
}

// Source code stays as is.
const plainText = result => ["files", "files-docs"].includes(result.scope) ? result.text : withoutMarks(result.text);

// One line around the first searched word.
function excerptLine(text, words) {
  const line = text.replace(/\s+/g, " ").trim();
  const lower = line.toLowerCase();
  const found = words.map(word => lower.indexOf(word.toLowerCase())).filter(at => at >= 0);
  let start = found.length ? Math.max(0, Math.min(...found) - 50) : 0;
  // Begin at a word where the text has spaces.
  const space = start ? line.slice(start, start + 20).indexOf(" ") : -1;
  if (space >= 0) start += space + 1;
  const end = Math.min(line.length, start + 180);
  return `${start ? "…" : ""}${line.slice(start, end)}${end < line.length ? "…" : ""}`;
}

function Evidence({ result }) {
  if (!result.missing.length) return null;
  return (
    <span className="index-result-evidence">
      {result.matched.length ? say`Has: ${result.matched.join(", ")} · Without: ${result.missing.join(", ")}`
        : say`Without: ${result.missing.join(", ")}`}
    </span>
  );
}

function ResultText({ result }) {
  return result.text
    ? <Marked text={plainText(result)} words={result.words} />
    : <span className="index-detail-empty">{say`No text to show.`}</span>;
}

function Result({ result, index, selected, expanded, actions, rowRef }) {
  return (
    <>
      <button type="button" role="option" className="index-result-row" ref={rowRef}
        data-result-index={index} aria-selected={selected} aria-expanded={expanded || undefined}
        onClick={event => actions.pick(index, isNarrow(event.currentTarget))}>
        <span className="index-result-kind"><span className="index-result-scope">{KIND[result.scope] || result.scope}</span></span>
        <span className="index-result-main">
          <span className="index-result-heading">
            <b>{result.title}</b>
            <span className="index-result-subtitle">{result.subtitle}</span>
          </span>
          {result.text ? <span className="index-result-excerpt">
            <Marked text={excerptLine(plainText(result), result.words)} words={result.words} />
          </span> : null}
          <Evidence result={result} />
        </span>
        {result.openable ? <Icon name="open" /> : <span />}
      </button>
      {expanded ? <div className="index-result-inline"><ResultText result={result} /></div> : null}
    </>
  );
}

function Results({ view, actions }) {
  const rows = useRef([]);
  const move = view.move;
  useEffect(() => {
    if (!move) return;
    const row = rows.current[view.selected];
    if (move.focus) focusElement(row);
    scrollToNearest(row);
  }, [move]);
  const group = (label, items, offset) => items.length ? (
    <div className="index-result-group" role="group" aria-label={label}>
      {items.map((result, at) => {
        const index = offset + at;
        return <Result key={index} result={result} index={index} selected={index === view.selected}
          expanded={index === view.expanded} actions={actions} rowRef={node => { rows.current[index] = node; }} />;
      })}
    </div>
  ) : null;
  const exact = view.matchMode === "all_terms";
  return (
    <div role="listbox" aria-label={say`Search results`} className="index-results">
      {group(exact ? say`Every word` : say`Closest in meaning`, view.results, 0)}
      {exact && !view.results.length
        ? <p className="index-result-none">{say`Nothing has every word of "${view.answered}".`}</p> : null}
      {view.suggestions.length ? <div className="index-result-group-label">{say`Similar`}</div> : null}
      {group(say`Similar`, view.suggestions, view.results.length)}
    </div>
  );
}

function Preview({ view, actions }) {
  const result = [...view.results, ...view.suggestions][view.selected];
  if (!result) return null;
  return (
    <aside className="index-panel index-result-detail" aria-label={say`Selected result`}>
      <div className="index-panel-head">{KIND[result.scope] || result.scope}<span>{result.match}</span></div>
      <div className="index-panel-body">
        <h3 className="index-detail-title">{result.title}</h3>
        <div className="index-detail-subtitle">{result.subtitle}</div>
        <Evidence result={result} />
        <div className="index-detail-preview" tabIndex={0} role="region" aria-label={say`Text of the selected result`}><ResultText result={result} /></div>
        <div className="index-detail-actions">
          {result.openable ? <button type="button" className="wizard-button primary is-compact"
            data-action="open-index-result" onClick={() => actions.open(view.selected)}>{say`Open`}</button> : null}
          <span className="index-key-hint">
            {result.openable ? say`${<kbd key="up">↑</kbd>}${<kbd key="down">↓</kbd>} to choose ${<kbd key="enter">Enter</kbd>} to open`
              : say`${<kbd key="up">↑</kbd>}${<kbd key="down">↓</kbd>} to choose`}
          </span>
        </div>
      </div>
    </aside>
  );
}

function BuildButton({ scope, actions, children = say`Build`, name = say`Build the ${scope.label} index` }) {
  return <button type="button" className="wizard-button is-compact" data-action="build-index" data-scope={scope.id}
    aria-label={name} onClick={() => actions.build(scope.id)}>{children}</button>;
}

// What one scope's index can do now, and the one thing to do about it.
function IndexState({ scope, actions }) {
  const count = <span className="index-panel-count">{scope.count.toLocaleString("en-US")}</span>;
  if (scope.state === "building") return <span className="index-panel-state"><span className="index-spinner" aria-hidden="true" />{say`Building`}</span>;
  if (scope.state === "ready") return count;
  if (scope.state === "stale") return <>{count}<BuildButton scope={scope} actions={actions} name={say`Update the ${scope.label} index`}>{say`Update`}</BuildButton></>;
  if (scope.state === "failed") return <><span className="index-panel-state is-failed">{say`Failed`}</span><BuildButton scope={scope} actions={actions}>{say`Try again`}</BuildButton></>;
  if (!scope.buildable) return <span className="index-panel-state">—</span>;
  return <BuildButton scope={scope} actions={actions} />;
}

function IndexPanel({ view, actions }) {
  const { index } = view;
  const summary = view.missingTools ? view.missingTools.failure ? say`Not installed` : say`Installing` : !index.known ? index.checking ? say`Checking…` : say`Status unavailable`
    : index.progress ? say`Rebuilding ${index.progress.done}/${index.progress.total}`
      : index.ready === index.total ? say`All ready` : say`${index.ready}/${index.total} ready`;
  return (
    <aside className="index-panel index-search-health-summary" data-role="index-search-health-summary" aria-label={say`Index status`}>
      <div className="index-panel-head">{say`Index`}<span>{summary}</span></div>
      {index.known ? view.scopes.map(scope => (
        <div key={scope.id} className="index-panel-row" data-scope={scope.id} data-state={scope.state}>
          <span className="index-panel-name">{scope.label}</span>
          <span className="index-panel-value"><IndexState scope={scope} actions={actions} /></span>
          {scope.failure ? <span className="index-panel-failure">{scope.failure}</span> : null}
        </div>
      )) : null}
      <div className="index-panel-row">
        <button type="button" className="index-link" data-action="open-index-health" onClick={actions.openHealth}>{say`View by worktree`}</button>
      </div>
    </aside>
  );
}

function NotReady({ view, actions }) {
  if (view.missingTools) return (
    <div className="index-search-note" data-role="search-tools-missing">
      <Icon name="clock" />
      <span>{view.missingTools.failure
        ? say`The search tools could not be installed on this computer. gwt tries again by itself. ${said(view.missingTools.failure)}`
        : say`gwt is installing its search tools on this computer. This happens once, in the background, and can take several GB of disk space. You can search here when it is done.`}</span>
    </div>
  );
  if (!view.unavailable.length) return null;
  const buildable = view.unavailable.filter(scope => scope.state !== "building" && scope.buildable);
  return (
    <div className="index-search-note" data-role="index-not-ready">
      <Icon name="clock" />
      <span>{view.unavailable.length === 1 ? say`${view.unavailable[0].label} can't be searched until its index is built.`
        : say`${names(view.unavailable.map(scope => scope.label))} can't be searched until their indexes are built.`}</span>
      {buildable.map(scope => <BuildButton key={scope.id} scope={scope} actions={actions}
        name={say`Build the ${scope.label} index`}>{say`Build ${scope.label}`}</BuildButton>)}
    </div>
  );
}

function Loading({ label }) {
  return (
    <div className="index-search-loading">
      <span className="index-search-loading-dots" aria-hidden="true">
        <span className="index-search-loading-dot" /><span className="index-search-loading-dot" /><span className="index-search-loading-dot" />
      </span>
      <span>{label}</span>
    </div>
  );
}

function statusText(view, count) {
  if (!view.query.trim() || !view.selectedCount) return "";
  if (view.searching) return count ? say`Updating results…` : say`Searching…`;
  if (view.error) return view.error;
  if (!view.answered) return "";
  if (view.matchMode !== "all_terms") return !count ? "" : count === 1 ? say`1 result, closest first` : say`${count} results, closest first`;
  return !view.results.length ? "" : view.results.length === 1 ? say`1 result` : say`${view.results.length} results`;
}

// Words that say something in any project, for a person who has not searched yet.
const EXAMPLES = [say`settings file`, say`does not start`, say`timeout`, "UTF-16"];

function Body({ view, actions, count }) {
  if (!view.selectedCount) return (
    <div className="index-search-empty"><h3>{say`No scope is selected`}</h3><p>{say`Select at least one scope above.`}</p></div>
  );
  if (!view.query.trim()) return <>
    <div className="index-search-recent">
      {view.recent.length ? <>
        <h3>{say`Recent searches`}</h3>
        <div>{view.recent.map(words => (
          <button type="button" key={words} className="index-search-chip" data-action="search-again"
            onClick={() => actions.searchAgain(words)}><Icon name="clock" />{words}</button>
        ))}</div>
      </> : <>
        <p>{say`Type a word, or what you want to know. Results that have every word come first, then ones close in meaning.`}</p>
        <h3>{say`Examples`}</h3>
        <div>{EXAMPLES.map(words => (
          <button type="button" key={words} className="index-search-chip" data-action="search-example"
            onClick={() => actions.searchAgain(words)}><Icon name="search" />{words}</button>
        ))}</div>
      </>}
    </div>
    <NotReady view={view} actions={actions} />
  </>;
  if (view.searching && !count) return <Loading label={say`Searching…`} />;
  return <>
    <NotReady view={view} actions={actions} />
    {count ? <Results view={view} actions={actions} />
      : view.error ? <div className="index-search-empty">
        <button type="button" className="wizard-button is-compact" data-action="retry-search" onClick={actions.retry}>{say`Try again`}</button>
      </div>
        : view.answered && view.unavailable.length < view.selectedCount ? <div className="index-search-empty" data-role="index-no-results">
          <h3>{say`Nothing matches "${view.answered}"`}</h3>
          <p>{view.unavailable.length ? say`Try other words, or build the indexes that are not ready.` : say`Try other words, or select more scopes.`}</p>
        </div> : null}
  </>;
}

function SearchPanel({ view, actions }) {
  const input = useRef(null);
  const count = view.results.length + view.suggestions.length;
  const text = statusText(view, count);
  const searched = Boolean(view.query.trim());
  // Up and Down choose a result from the search field too; Enter in the field
  // searches first and opens once the results are for these words.
  function onKeyDown(event) {
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    const inField = event.target === input.current;
    const row = event.target.closest?.(".index-result-row");
    if (!inField && !row) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (!count) return;
      event.preventDefault();
      actions.move(event.key === "ArrowDown" ? 1 : -1, Boolean(row));
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (inField) actions.submit(isNarrow(event.target));
      else actions.pick(Number(row.dataset.resultIndex), isNarrow(row), true);
    }
  }
  return (
    <section className="index-search-panel" data-index-panel="search" onKeyDown={onKeyDown}>
      <div className="index-search-main">
        <div className="index-search-toolbar">
          <label className="index-search-box">
            <Icon name="search" />
            <input ref={input} className="index-search-input" type="text" inputMode="search" enterKeyHint="search"
              autoComplete="off" spellCheck={false} aria-label={say`Search this project`}
              placeholder={say`Words, or what you want to know`} value={view.query}
              onInput={event => actions.type(event.target.value, Boolean(event.nativeEvent.isComposing))}
              onCompositionEnd={event => actions.type(event.target.value, false)} />
          </label>
          {view.query ? <button type="button" className="text-button" data-action="clear-search"
            onClick={() => { actions.type("", false); focusElement(input.current); }}>{say`Clear`}</button> : null}
          <select className="index-select" aria-label={say`Order of results`} data-role="index-match-mode" value={view.matchMode}
            onChange={event => actions.matchMode(event.target.value)}>
            <option value="all_terms">{say`Exact words first`}</option>
            <option value="semantic">{say`Meaning only`}</option>
          </select>
          {view.worktrees ? <select className="index-select index-worktree-select" aria-label={say`Worktree to search files in`}
            value={view.worktrees.selected} onChange={event => actions.worktree(event.target.value)}>
            {view.worktrees.options.map(option => <option key={option.hash} value={option.hash}>{option.label}</option>)}
          </select> : null}
        </div>
        <div className="index-scope-list" role="group" aria-label={say`Where to search`}>
          {view.scopes.map(scope => (
            <label key={scope.id} className="index-scope-button" data-scope={scope.id}>
              <input type="checkbox" checked={scope.selected} onChange={() => actions.scope(scope.id)} />
              {scope.label}
              {scope.hits != null ? <span className="index-scope-count">{scope.hits}</span> : null}
              {!scope.searchable ? <span className="index-scope-count" title={say`This index is not built yet`}>{say`not ready`}</span> : null}
            </label>
          ))}
          <span className="index-scope-all">
            <button type="button" className="text-button" data-action="select-all-scopes"
              disabled={view.selectedCount === view.scopes.length} onClick={() => actions.allScopes(true)}>{say`Select all`}</button>
            <button type="button" className="text-button" data-action="clear-scopes"
              disabled={!view.selectedCount} onClick={() => actions.allScopes(false)}>{say`Clear all`}</button>
            <button type="button" className="text-button" data-action="first-scopes" title={say`Back to the scopes that are selected at first`}
              disabled={view.firstScopes} onClick={actions.firstScopes}>{say`Reset`}</button>
          </span>
        </div>
        <p className="index-search-status" role="status" data-kind={view.error && !view.searching ? "error" : ""}>{text}</p>
        <div className="index-result-list" aria-busy={view.searching}><Body view={view} actions={actions} count={count} /></div>
      </div>
      {searched && count && view.selectedCount ? <Preview view={view} actions={actions} />
        : <IndexPanel view={view} actions={actions} />}
    </section>
  );
}

export function SearchWindow({ view, actions, health }) {
  return (
    <div className="index-search-root" data-searched={Boolean(view.query.trim())} onMouseDown={actions.focusWindow}>
      {view.tab === "health" ? (
        <section className="index-health-panel" data-index-panel="health">
          <div className="index-health-toolbar">
            <button type="button" className="text-button" data-action="close-index-health" onClick={actions.closeHealth}>{say`← Back to search`}</button>
            <span>
              <button type="button" className="text-button" data-action="refresh-index-status" onClick={actions.refresh}>{say`Refresh`}</button>
              <button type="button" className="text-button" data-action="rebuild-every-index" onClick={actions.rebuildAll}>{say`Rebuild every index`}</button>
            </span>
          </div>
          <div className="index-health-table"><IndexSettings key={health.projectRoot} {...health} /></div>
          <p className="index-detail-note">{say`gwt keeps the indexes up to date on its own. Rebuild one only when results look out of date.`}</p>
        </section>
      ) : <SearchPanel view={view} actions={actions} />}
    </div>
  );
}
