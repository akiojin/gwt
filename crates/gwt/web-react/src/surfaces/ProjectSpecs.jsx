import { useEffect, useMemo, useRef, useState } from "react";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { say, said } from "../../../web/say.js";

// Specs: the screen that reads a project's spec files (SPEC specs-screen). The
// list on the left, the open spec on the right; in a narrow pane one replaces
// the other. Read-only: changing a spec starts with this project's PM.
const selectView = state => state;

// Opened from a task, the spec is read there: no list, and the way back on top.
const inTask = view => view.fromIssue != null;

// Every string this surface shows.
const COPY = {
  title: say`Specs`,
  source: ({ branch, commit }) => `${branch ? say`${branch} as last fetched` : say`Local HEAD`} · ${commit.slice(0, 8)}`,
  refresh: say`Refresh`,
  loading: say`Loading specs…`,
  retry: say`Try again`,
  search: say`Find a spec`,
  searchPlaceholder: say`Title, ID or purpose`,
  areas: say`Filter specs by area`,
  all: say`All`,
  retired: say`Retired`,
  current: say`Current##spec`,
  counts: (requirements, acceptance) => say`FR ${requirements} · AC ${acceptance}`,
  countsTitle: (requirements, acceptance) => say`${requirements} requirements, ${acceptance} acceptance criteria`,
  emptyTitle: say`No specs yet`,
  emptyBody: say`This project has no spec files. gwt reads one spec per file from specs/<area>/<spec ID>.json. To start one, talk to this project's PM.`,
  noneTitle: say`No matching specs`,
  noneSearch: query => say`No spec contains “${query}”.`,
  noneSearchArea: (query, area) => say`No spec in ${area} contains “${query}”.`,
  clear: say`Clear the search and filter`,
  unreadable: count => (count === 1 ? say`1 file could not be read as a spec` : say`${count} files could not be read as a spec`),
  chooseTitle: say`Choose a spec`,
  chooseBody: say`Its purpose, requirements and acceptance criteria open here.`,
  back: say`Back to specs`,
  version: (version, revision) => say`Version ${version} (r${revision})`,
  issues: say`Tasks`,
  openIssue: number => say`Open task #${number}`,
  ask: say`Tell the PM what to change`,
  github: say`Open on GitHub`,
  detailLoading: say`Loading this spec…`,
  dependencies: say`Depends on`,
  dependencyMissing: say`Not among this project's specs`,
  noText: say`This section is empty.`,
  sections: {
    purpose: say`Purpose and scope`,
    requirements: say`Requirements`,
    acceptance: say`Acceptance criteria`,
    non_functional: say`Non-functional requirements`,
  },
  headings: {
    対象外: say`Out of scope`,
    用語: say`Terms##glossary`,
    振る舞い: say`Behavior`,
    設計: say`Design`,
    依存仕様: say`Related specs`,
    変更履歴: say`Change history`,
    未決事項: say`Open questions`,
  },
  notes: say`Notes`,
  rest: say`The rest of this spec`,
  progress: say`Progress of the criteria`,
  noProgress: say`No task takes on this spec's criteria yet.`,
  states: {
    met: say`Met`,
    not_met: say`Not met`,
    open: say`In progress`,
    closed_without_evidence: say`Closed, not certified`,
    unassigned: say`No task`,
    conflict: say`More than one task`,
    ambiguous: say`Number used twice`,
  },
  evidence: say`Evidence`,
  certified: when => say`Certified ${when}`,
  completed: say`The task was completed with every criterion certified.`,
};

// Best first, so the line above the sections reads as how far the spec is.
const STATE_ORDER = ["met", "open", "not_met", "closed_without_evidence", "conflict", "ambiguous", "unassigned"];

const AREA_ORDER = ["core", "gui", "pm", "monitor", "workspace", "terminal", "git", "search", "usage", "release", "ci", "skills"];
const AREA_LABELS = {
  core: say`Core`, gui: "GUI", pm: "PM", monitor: say`Monitor`, workspace: say`Workspace`, terminal: say`Terminal`,
  git: "Git", search: say`Search`, usage: say`Usage`, release: say`Release`, ci: "CI", skills: say`Skills`,
};
const areaLabel = area => AREA_LABELS[area] || area.charAt(0).toUpperCase() + area.slice(1);
const areaRank = area => (AREA_ORDER.includes(area) ? AREA_ORDER.indexOf(area) : AREA_ORDER.length);

function matches(spec, query) {
  return !query || [spec.title, spec.id, spec.purpose].some(text => text.toLowerCase().includes(query));
}

function SpecRow({ spec, current, onOpen }) {
  return (
    <button type="button" className="project-specs__row" data-spec-id={spec.id} aria-current={current ? "true" : undefined} onClick={() => onOpen(spec.id)}>
      <span className="project-specs__row-title" title={spec.title}>{spec.title}</span>
      <span className="project-specs__mono">{`v${spec.version}`}</span>
      <span className="project-specs__row-meta">
        <span className="project-specs__mono project-specs__row-id">{spec.id}</span>
        {spec.retired ? <span className="project-specs__pill">{COPY.retired}</span> : null}
        <span className="project-specs__row-counts" title={COPY.countsTitle(spec.requirements, spec.acceptance)}>{COPY.counts(spec.requirements, spec.acceptance)}</span>
      </span>
    </button>
  );
}

function SpecList({ view, actions }) {
  const [query, setQuery] = useState("");
  const [chosenArea, setArea] = useState("all");
  const areaRow = useSlidingMark('[aria-pressed="true"]');
  const areas = useMemo(() => {
    const counts = new Map();
    for (const spec of view.specs) counts.set(spec.area, (counts.get(spec.area) || 0) + 1);
    return [...counts].map(([area, count]) => ({ area, count }))
      .sort((a, b) => areaRank(a.area) - areaRank(b.area) || a.area.localeCompare(b.area));
  }, [view.specs]);
  // A refresh can take away the last spec of the chosen area.
  const area = areas.some(entry => entry.area === chosenArea) ? chosenArea : "all";
  const text = query.trim();
  const groups = useMemo(() => {
    const wanted = text.toLowerCase();
    return areas.filter(entry => area === "all" || entry.area === area)
      .map(entry => ({ area: entry.area, specs: view.specs.filter(spec => spec.area === entry.area && matches(spec, wanted)) }))
      .filter(group => group.specs.length);
  }, [view.specs, areas, area, text]);
  const { source } = view;

  return (
    <div className="project-specs__list" data-specs-list>
      <header className="project-specs__head">
        <h1>{COPY.title}</h1>
        <button type="button" className="wizard-button is-compact" data-specs-refresh disabled={view.loading} onClick={actions.reload}>
          {view.error ? COPY.retry : COPY.refresh}
        </button>
        {source ? (
          <p className="project-specs__source">
            {COPY.source(source)}{" · "}
            <time dateTime={source.committedAt} title={localTimeLabel(source.committedAt)}>{relativeTimeLabel(source.committedAt)}</time>
          </p>
        ) : null}
      </header>
      <p className="project-specs__status" role="status">{view.loading ? COPY.loading : view.notice || ""}</p>
      {view.error ? <p className="project-specs__error" role="alert">{view.error}</p> : null}
      {view.specs.length ? (
        <>
          <input
            type="search"
            className="project-specs__search"
            aria-label={COPY.search}
            placeholder={COPY.searchPlaceholder}
            value={query}
            onChange={event => setQuery(event.target.value)}
          />
          <div className="project-specs__areas" role="group" aria-label={COPY.areas} ref={areaRow}>
            {[{ area: "all", count: view.specs.length }, ...areas].map(entry => (
              <button type="button" key={entry.area} className="project-specs__area" data-spec-area={entry.area} aria-pressed={entry.area === area} onClick={() => setArea(entry.area)}>
                {entry.area === "all" ? COPY.all : areaLabel(entry.area)}
                <span className="project-specs__mono">{entry.count}</span>
              </button>
            ))}
          </div>
          {groups.map(group => (
            <section key={group.area} className="project-specs__group" aria-label={areaLabel(group.area)}>
              {area === "all" ? <h2>{areaLabel(group.area)}</h2> : null}
              {group.specs.map(spec => <SpecRow key={spec.id} spec={spec} current={spec.id === view.selected} onOpen={actions.openSpec} />)}
            </section>
          ))}
          {groups.length ? null : (
            <div className="project-specs__empty" data-specs-none>
              <h2>{COPY.noneTitle}</h2>
              <p>{area === "all" ? COPY.noneSearch(text) : COPY.noneSearchArea(text, areaLabel(area))}</p>
              <button type="button" className="wizard-button is-compact" onClick={() => { setQuery(""); setArea("all"); }}>{COPY.clear}</button>
            </div>
          )}
        </>
      ) : null}
      {view.loaded && !view.specs.length ? (
        <div className="project-specs__empty" data-specs-empty>
          <h2>{COPY.emptyTitle}</h2>
          <p>{COPY.emptyBody}</p>
        </div>
      ) : null}
      {view.unreadable.length ? (
        <details className="project-specs__unreadable" data-specs-unreadable>
          <summary>{COPY.unreadable(view.unreadable.length)}</summary>
          <ul>
            {view.unreadable.map(file => <li key={file.path}><span className="project-specs__mono">{file.path}</span> {said(file.reason)}</li>)}
          </ul>
        </details>
      ) : null}
    </div>
  );
}

const progressOf = sections => sections.flatMap(section => section.entries)
  .filter(entry => entry.progress).map(entry => entry.progress);

// How many criteria are in each state (SPEC spec-progress-view). Read-only.
function ProgressSummary({ sections }) {
  const progress = progressOf(sections);
  if (!progress.length) return null;
  const counts = STATE_ORDER.map(state => ({ state, count: progress.filter(entry => entry.state === state).length })).filter(entry => entry.count);
  const untouched = counts.length === 1 && counts[0].state === "unassigned";
  return (
    <p className="project-specs__progress" role="group" aria-label={COPY.progress} data-spec-progress>
      {untouched ? COPY.noProgress : counts.map(({ state, count }) => (
        <span key={state} className="project-specs__state" data-state={state}>{`${COPY.states[state]} ${count}`}</span>
      ))}
    </p>
  );
}

function CriterionProgress({ progress, onOpenIssue, fromIssue }) {
  const { state, issues, evidence } = progress;
  return (
    <div className="project-specs__criterion">
      <span className="project-specs__state" data-state={state}>{COPY.states[state] || state}</span>
      {issues.map(issue => issue.number === fromIssue ? <span key={issue.number} className="project-specs__own">{say`This task`}</span> : (
        <button type="button" key={issue.number} className="project-specs__link" title={issue.title} aria-label={`${COPY.openIssue(issue.number)}: ${issue.title}`} data-criterion-issue={issue.number} onClick={() => onOpenIssue(issue.number)}>{`#${issue.number}`}</button>
      ))}
      {evidence ? (
        <details>
          <summary>{COPY.evidence}</summary>
          <p>{evidence.text || COPY.completed}</p>
          <p>{COPY.certified(<time key="when" dateTime={evidence.certified_at} title={localTimeLabel(evidence.certified_at)}>{relativeTimeLabel(evidence.certified_at)}</time>)}</p>
        </details>
      ) : null}
    </div>
  );
}

function Entries({ entries, showUnassigned, onOpenIssue, fromIssue }) {
  return entries.length ? entries.map((entry, index) => (entry.id ? (
    <div key={index} className="project-specs__item" data-spec-item={entry.id} data-own={entry.progress?.issues.some(issue => issue.number === fromIssue) || undefined}>
      <span className="project-specs__mono project-specs__item-id">{entry.id}</span>
      <div>
        <MarkdownTree nodes={entry.nodes} />
        {entry.progress && (showUnassigned || entry.progress.state !== "unassigned")
          ? <CriterionProgress progress={entry.progress} onOpenIssue={onOpenIssue} fromIssue={fromIssue} /> : null}
      </div>
    </div>
  ) : <MarkdownTree key={index} nodes={entry.nodes} className="project-specs__text" />))
    : <p className="project-specs__hint">{COPY.noText}</p>;
}

function Sections({ sections, onOpenIssue, dependencies, fromIssue }) {
  // "No task" on every row says nothing until some row has one.
  const showUnassigned = progressOf(sections).some(progress => progress.issues.length);
  const main = sections.filter(section => section.kind !== "other");
  const rest = sections.filter(section => section.kind === "other");
  const heading = section => COPY.headings[section.heading] || section.heading || COPY.notes;
  return (
    <>
      {main.map((section, index) => {
        const numbered = section.entries.filter(entry => entry.id).length;
        return (
          <section key={index} className="project-specs__section" data-spec-section={section.kind}>
            <h3>
              {COPY.sections[section.kind]}
              {numbered ? <span className="project-specs__count">{` ${numbered}`}</span> : null}
            </h3>
            <Entries entries={section.entries} showUnassigned={showUnassigned} onOpenIssue={onOpenIssue} fromIssue={fromIssue} />
          </section>
        );
      })}
      {dependencies}
      {rest.length ? (
        <section className="project-specs__section" data-spec-rest>
          {main.length ? <h3>{COPY.rest}</h3> : null}
          {/* A spec with none of the main sections is read from here. */}
          {rest.map((section, index) => (
            <details key={index} className="project-specs__more" open={!main.length}>
              <summary>{heading(section)}</summary>
              <Entries entries={section.entries} onOpenIssue={onOpenIssue} />
            </details>
          ))}
        </section>
      ) : null}
    </>
  );
}

function SpecDetail({ view, spec, actions, headingRef }) {
  const detail = view.detail?.id === spec.id ? view.detail : null;
  const shown = detail || spec;
  const dependencies = detail?.dependsOn.length ? (
    <section className="project-specs__section" data-spec-dependencies>
      <h3>{COPY.dependencies}</h3>
      <div className="project-specs__dependencies">
        {detail.dependsOn.map(id => {
          const target = view.specs.find(candidate => candidate.id === id);
          return target ? (
            <button type="button" key={id} className="project-specs__dependency" data-spec-dependency={id} onClick={() => actions.openSpec(id)}>
              <span>{target.title}</span><span className="project-specs__mono">{`v${target.version}`}</span>
            </button>
          ) : <span key={id} className="project-specs__dependency" title={COPY.dependencyMissing}><span className="project-specs__mono">{id}</span></span>;
        })}
      </div>
    </section>
  ) : null;
  return (
    <>
      {inTask(view) ? <span className="theme-kind">{say`Spec`}</span>
        : <button type="button" className="project-specs__back" data-specs-back onClick={actions.showList}>{`← ${COPY.back}`}</button>}
      <h2 tabIndex={-1} ref={headingRef}>{shown.title}</h2>
      <div className="project-specs__meta">
        <span className="project-specs__mono">{shown.id}</span>
        <span>{COPY.version(shown.version, shown.revision)}</span>
        <span>{areaLabel(shown.area)}</span>
        {shown.retired ? <span className="project-specs__pill">{COPY.retired}</span> : <span>{shown.status === "current" ? COPY.current : shown.status}</span>}
        {shown.issues.length ? (
          <span className="project-specs__issues">
            {COPY.issues}
            {shown.issues.map(number => (
              <button type="button" key={number} className="project-specs__link" data-spec-issue={number} aria-label={COPY.openIssue(number)} onClick={() => actions.openIssue(number)}>{`#${number}`}</button>
            ))}
          </span>
        ) : null}
      </div>
      <div className="project-specs__actions">
        <button type="button" className="wizard-button is-compact" data-spec-ask onClick={() => actions.askProjectManager(shown)}>{COPY.ask}</button>
        {detail?.url ? <a href={detail.url} target="_blank" rel="noopener noreferrer">{COPY.github}</a> : null}
      </div>
      <p className="project-specs__status" role="status">{view.detailLoading && !detail ? COPY.detailLoading : ""}</p>
      {view.detailError ? (
        <div className="project-specs__error" role="alert">
          <p>{view.detailError}</p>
          <button type="button" className="wizard-button is-compact" data-spec-retry onClick={actions.retryDetail}>{COPY.retry}</button>
        </div>
      ) : null}
      {detail ? <ProgressSummary sections={detail.sections} /> : null}
      {detail ? <Sections sections={detail.sections} onOpenIssue={actions.openIssue} dependencies={dependencies} fromIssue={view.fromIssue} /> : null}
    </>
  );
}

const isShown = element => Boolean(element?.getClientRects?.().length);

export function ProjectSpecs({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const rootRef = useRef(null);
  const headingRef = useRef(null);
  // A spec opened from an Issue can arrive before the list does.
  const spec = view.specs.find(candidate => candidate.id === view.selected)
    ?? (view.detail?.id === view.selected ? view.detail : null);
  const showing = Boolean(view.showing && view.selected);

  // In a narrow pane the list and the spec replace each other, so the focus
  // follows. Side by side, the reader stays in the list.
  const moved = useRef(false);
  useEffect(() => {
    if (moved.current) {
      const list = rootRef.current.querySelector("[data-specs-list]");
      if (showing && !isShown(list)) focusElement(headingRef.current);
      else if (!showing && view.selected) focusElement(list.querySelector('[data-spec-id][aria-current="true"]'));
    }
    moved.current = true;
  }, [showing, view.selected, Boolean(spec)]);

  return (
    <section className="project-specs" aria-label={COPY.title} ref={rootRef} data-specs-view={inTask(view) ? "task" : showing ? "detail" : "list"}>
      <div className="project-specs__layout">
        <SpecList view={view} actions={actions} />
        {inTask(view) ? <button type="button" className="project-specs__task text-button" data-spec-back-issue onClick={actions.backToIssue}>{`‹ ${view.fromTitle || say`Task #${view.fromIssue}`}`}</button> : null}
        {/* A new key puts each spec at its top. */}
        <div className="project-specs__detail" key={view.selected ?? ""} data-specs-detail>
          {spec ? <SpecDetail view={view} spec={spec} actions={actions} headingRef={headingRef} /> : view.selected ? (
            <>
              {inTask(view) ? null : <button type="button" className="project-specs__back" data-specs-back onClick={actions.showList}>{`← ${COPY.back}`}</button>}
              <p className={view.detailError ? "project-specs__error" : "project-specs__status"} role={view.detailError ? "alert" : "status"}>{view.detailError || COPY.detailLoading}</p>
            </>
          ) : inTask(view) ? <p className="project-specs__status" role="status">{view.notice}</p> : (
            <div className="project-specs__empty" data-specs-choose>
              <h2>{COPY.chooseTitle}</h2>
              <p>{COPY.chooseBody}</p>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
