import { memo, useEffect, useRef, useState } from "react";
import { QueueAnyway, withTaskLinks } from "../components/IssueActions.jsx";
import { MovingRows } from "../components/MovingRows.jsx";
import { Cells, PixelIcon, PixelText } from "../components/Pixel.jsx";
import { RollingNumber } from "../components/RollingNumber.jsx";
import { ThemeKind } from "../components/ThemeKind.jsx";
import { Town, Worker } from "../components/Site.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { focusElement } from "../hosts/focus.js";
import { usePressHold } from "../hosts/usePressHold.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useMenu } from "../hosts/useMenu.js";
import { FinishedTasks, WorkResults } from "./FinishedWork.jsx";
import { KeepRunning, ProjectAutonomy, useProjectRun } from "./ProjectAutonomy.jsx";
import { say, said } from "../../../web/say.js";

// The Tasks tab of a project (issue-window-sole-work-surface FR-059 to FR-064):
// the switch that runs the project, the search, and every open task under its
// theme. What to show is decided by `tasks-view.js`; one press on a row opens
// that task.
const COPY = {
  title: say`Tasks`,
  run: say`Run automatically`,
  search: say`Find by title or number`,
  searchLabel: say`Find a task`,
  filters: say`Filter tasks by state`,
  add: say`Task`,
  start: say`Start by hand`,
  views: say`Other views`,
  split: say`Terminals side by side`,
  results: say`Results`,
  terminal: say`Open a terminal`,
  oneOff: say`One-off tasks`,
  terminals: say`Open terminals`,
  open: say`Open`,
  close: say`Close`,
  resume: say`Resume`,
  resuming: say`Resuming…`,
  putBack: say`Put it back in the queue`,
  reload: say`Read from GitHub again`,
  again: say`Try again`,
  back: say`Tasks`,
  theme: say`Open theme`,
  clear: say`Clear`,
  selected: count => say`${count} selected`,
  waiting: rest => say`${rest} more waiting`,
  fewer: say`Show fewer`,
  notSorted: count => count === 1 ? say`1 message is not sorted into requests yet.` : say`${count} messages are not sorted into requests yet.`,
  someThemes: say`This repository has more open issues than one read covers, so some themes may be missing.`,
  readRest: say`Read the rest`,
  readingRest: say`Reading the rest…`,
  adopt: say`Move them to this computer`,
  adoptHelp: say`Do this when it is this computer's earlier name, or that computer is gone.`,
  more: rest => say`Show more (${rest} left)`,
  past: count => say`Show ${count} from more than 3 days ago`,
  hidePast: say`Hide the older ones`,
};

const Chevron = ({ open }) => <PixelIcon name={open ? "down" : "right"} className="task-chevron" />;

function RunBar({ run, autonomy, actions }) {
  const project = useProjectRun(autonomy);
  return (
    <section className="task-run" data-tasks-run>
      <ProjectAutonomy {...autonomy} run={project} switchLabel={COPY.run} />
      <div className="task-run__text">
        <b>{COPY.run}</b>
        <div className="task-run__note">
          <span role="status" data-role="run-note" data-held={run.held || undefined}>{run.note}</span>
          <KeepRunning run={project} />
        </div>
        {run.githubStop ? <div className="task-run__note"><span className="task-run__waits" role="status" data-role="github-stop" data-stopped="">{say`${run.githubStop}.`}</span>
          <button type="button" className="task-link" data-action="github-stop" onClick={actions.openChat}>{say`See why in the PM's chat`}</button></div> : null}
        {run.waits ? <span className="task-run__waits" role="status" data-role="decision-waits" data-stopped={run.waits.stopped || undefined}>{run.waits.text}</span> : null}
      </div>
      <div className="task-run__counts">
        <span>{say`Running ${<b key="count" data-count="running"><PixelText>{run.running}</PixelText></b>}`}</span>
        <span>{say`Queued ${<b key="count" data-count="queued"><PixelText>{run.queued}</PixelText></b>}`}</span>
        {run.doneToday == null ? null : <span>{say`Finished today ${<b key="count" data-count="done-today"><PixelText>{run.doneToday}</PixelText></b>}`}</span>}
        <button type="button" className="task-link" data-action="monitor-settings" title={run.limitTitle} onClick={actions.openSettings}><span>{run.limit}</span>{run.places ? <Cells full={run.places.used} of={run.places.all} /> : null}</button>
        {run.capacity?.attention ? <CapacityButton capacity={run.capacity} onOpen={actions.openCapacity} /> : null}
        {run.failure ? <button type="button" className="task-link" data-action="monitor-diagnostics" data-tone="blocked" aria-haspopup="dialog"
          onClick={actions.openDiagnostics}>{run.failure}</button> : null}
      </div>
    </section>
  );
}

const CapacityButton = ({ capacity, onOpen, ...rest }) => (
  <button type="button" className="task-link knowledge-monitor-capacity-badge" data-tone={capacity.attention ? "warning" : "info"}
    aria-haspopup="dialog" onClick={onOpen} {...rest}>{capacity.label}</button>
);

// The text is this box's own while the person types, so a redraw never moves
// the caret or cuts a composition.
function SearchBox({ query, onQuery, inputRef }) {
  const [text, setText] = useState(query);
  const sent = useRef(query);
  useEffect(() => {
    if (query === sent.current) return;
    sent.current = query;
    setText(query);
  }, [query]);
  return (
    <input ref={inputRef} type="search" className="knowledge-search" value={text} placeholder={COPY.search} aria-label={COPY.searchLabel}
      onInput={event => { const { value } = event.currentTarget; sent.current = value; setText(value); onQuery(value); }} />
  );
}

function ViewsMenu({ capacity, reloaded, reloading, actions }) {
  const [open, setOpen] = useState(false);
  const buttonRef = useRef(null);
  const menuRef = useRef(null);
  useMenu({ open, close: () => setOpen(false), button: buttonRef, menu: menuRef });
  // The menu closes over its focused item: the button it came from takes the focus.
  const choose = run => () => { focusElement(buttonRef.current); setOpen(false); run(); };
  return (
    <span className="task-views">
      <button type="button" className="wizard-button is-compact" ref={buttonRef} data-action="task-views" aria-haspopup="menu" aria-expanded={open}
        onClick={() => setOpen(!open)}>{COPY.views}<Chevron open /></button>
      {open ? (
        <div className="task-menu" role="menu" aria-label={COPY.views} ref={menuRef}>
          <button type="button" role="menuitem" data-issue-view="split" onClick={choose(() => actions.setView("split"))}>{COPY.split}</button>
          <button type="button" role="menuitem" data-issue-view="results" onClick={choose(() => actions.setView("results"))}>{COPY.results}</button>
          {actions.openShell ? <button type="button" role="menuitem" data-action="open-shell" onClick={choose(actions.openShell)}>{COPY.terminal}</button> : null}
          {capacity && !capacity.attention ? <CapacityButton role="menuitem" capacity={capacity} onOpen={choose(actions.openCapacity)} /> : null}
          <button type="button" role="menuitem" data-action="refresh-knowledge" disabled={reloading} onClick={choose(actions.reload)}>
            {COPY.reload}{reloaded ? <small>{reloaded}</small> : null}
          </button>
        </div>
      ) : null}
    </span>
  );
}

// Opening a task redraws only the rows whose mark changes.
const Row = memo(function Row({ row, current, actions }) {
  return (
    <div className="knowledge-row" role="listitem" data-issue-number={row.number} data-group={row.group} data-selected={current || undefined}>
      {row.selectable ? (
        <label className="task-pick"><input type="checkbox" data-action="queue-select" checked={row.checked} onChange={() => actions.pick(row.number)}
          aria-label={say`Select task #${row.number}`} /></label>
      ) : null}
      <button type="button" className="knowledge-row-select" data-worker={row.worker ? "" : undefined} title={row.help} aria-current={current ? "true" : undefined} onClick={() => actions.open(row.number)}>
        {row.worker ? <Worker {...row.worker} /> : <TaskMark state={row.mark} />}
        <span className="task-row__text">
          <span className="task-row__title">
            <span className="knowledge-row-number">{`#${row.number}`}</span>
            <span className="knowledge-row-title">{row.title}</span>
            {row.pills.map(pill => <span key={pill} className="task-pill">{pill}</span>)}
          </span>
          {row.who.length || row.notes.length || row.reason ? (
            <small>
              {row.who.map(who => <span key={who} data-key="who">{who}</span>)}
              {row.notes.map(note => <span key={note.key} data-key={note.key}>{note.text}</span>)}
              {row.reason ? <span data-key="reason" data-failed={row.failed || undefined}>{row.reason}</span> : null}
            </small>
          ) : null}
        </span>
        <span className="task-row__state" data-mark={row.mark}>{row.worker ? <TaskMark state={row.mark} still /> : null}{row.state}</span>
      </button>
    </div>
  );
});

const orderOf = rows => rows.map(row => row.number).join();

// What ended days ago is behind this (project-per-browser-tab FR-052).
const PastButton = ({ of: { past, pastShown }, action, onShow }) => past ? (
  <button type="button" className="task-more" data-action={action} aria-expanded={pastShown} onClick={() => onShow(pastShown ? 0 : 1)}>
    <Chevron open={!pastShown} />{pastShown ? COPY.hidePast : COPY.past(past)}</button>
) : null;

function Section({ section, selected, scene, onPress, actions }) {
  return (
    <section className="task-section" data-task-section={section.id} data-theme-section={section.number ?? undefined} aria-label={section.title} onPointerDownCapture={onPress}>
      <div className="task-section__head">
        <button type="button" className="task-section__fold" aria-expanded={!section.folded} onClick={() => actions.fold(section.id, !section.folded)}>
          <Chevron open={!section.folded} />
          <span className="task-section__name">
            <span>{section.number === null ? null : <ThemeKind />}<h2>{section.title}</h2></span>
            {section.purpose ? <small>{section.purpose}</small> : null}
          </span>
          {section.pill ? <span className="task-pill">{section.pill}</span> : null}
        </button>
        {section.progress ? (
          <>
            <span className="task-tally">{section.progress.total ? <><Cells full={section.progress.done} of={section.progress.total} />
              <span>{say`${<RollingNumber key="done" value={section.progress.done} />} of ${section.progress.total} tasks finished`}</span></> : say`No tasks yet`}</span>
            <button type="button" className="text-button" data-open-theme={section.number} onClick={() => actions.openTheme(section.number)}>{COPY.theme}</button>
          </>
        ) : <span className="task-tally">{section.count === 1 ? say`1 task` : say`${section.count} tasks`}</span>}
      </div>
      {section.folded ? null : (
        <MovingRows order={orderOf(section.rows)} scene={scene} className="task-rows" role="list" aria-label={section.title}>
          {section.rows.map(row => <Row key={row.number} row={row} current={row.number === selected} actions={actions} />)}
          {section.empty ? <p className="task-note">{section.empty}</p> : null}
          {section.more ? <button type="button" className="task-more" data-action="show-waiting" onClick={() => actions.show(section.id, section.more.next)}>
            <Chevron open />{COPY.waiting(section.more.rest)}</button> : null}
          {section.less ? <button type="button" className="task-more" data-action="show-fewer" onClick={() => actions.show(section.id)}>{COPY.fewer}</button> : null}
          <PastButton of={section} action="show-past-tasks" onShow={shown => actions.show(`past:${section.id}`, shown)} />
        </MovingRows>
      )}
    </section>
  );
}

// What did not go on by itself stands first, each with its reason and the ways on.
function NotResumed({ view, actions }) {
  return (
    <section className="task-section task-left" data-task-section="not-resumed" aria-label={view.title}>
      <div className="task-section__head"><h2>{view.title}</h2></div>
      <div className="task-rows" role="list" aria-label={view.title}>
        {view.rows.map(row => {
          const name = row.number ? `#${row.number}` : row.title;
          return (
            <div key={row.key} className="knowledge-row task-terminal" role="listitem" data-not-resumed={row.key}>
              <span className="task-row__text">
                <span className="task-row__title">{row.number ? <span className="knowledge-row-number">{name}</span> : null}{row.title}</span>
                <small><span data-key="reason">{said(row.reason)}</span></small>
              </span>
              <span className="task-left__ways">
                {row.resume ? <button type="button" className="wizard-button is-compact" data-action="resume-left" aria-label={say`Resume ${name}`} disabled={row.resume.busy}
                  onClick={() => actions.resume(row.resume.session)}>{row.resume.busy ? COPY.resuming : COPY.resume}</button> : null}
                {row.putBack ? <button type="button" className="wizard-button is-compact" data-action="put-back-left" aria-label={say`Put it back in the queue: ${name}`}
                  onClick={() => actions.putBack(row)}>{COPY.putBack}</button> : null}
                <button type="button" className="wizard-button is-compact" data-action="open-left" aria-label={say`Open ${name}`}
                  onClick={() => row.number ? actions.open(row.number) : actions.openLoneAgent(row.windowId)}>{COPY.open}</button>
              </span>
            </div>
          );
        })}
        {view.more ? <button type="button" className="task-more" data-action="show-left" onClick={() => actions.show("left", view.more.next)}>
          <Chevron open />{COPY.more(view.more.rest)}</button> : null}
      </div>
    </section>
  );
}

const LoneAgents = ({ agents, actions }) => agents.map(agent => (
  <div key={agent.id} className="knowledge-row" role="listitem" data-window-id={agent.id}>
    <button type="button" className="knowledge-row-select" onClick={() => actions.openLoneAgent(agent.id)}>
      <TaskMark state={agent.mark} />
      <span className="task-row__text">
        <span className="task-row__title">{agent.title}</span>
        <small>{agent.meta.map(part => <span key={part}>{part}</span>)}</small>
      </span>
      <span className="task-row__state">{agent.state}</span>
    </button>
  </div>
));

function LooseWork({ loose, actions }) {
  const { agents, stopped } = loose;
  return (
    <>
      {agents.length || stopped ? (
        <section className="task-section" data-task-section="one-off" aria-label={COPY.oneOff}>
          <div className="task-section__head"><h2>{COPY.oneOff}</h2></div>
          <div className="task-rows" role="list" aria-label={COPY.oneOff}>
            <LoneAgents agents={agents} actions={actions} />
            {stopped ? <button type="button" className="task-more" data-action="show-stopped-agents" aria-expanded={stopped.open}
              onClick={() => actions.show("stoppedAgents", stopped.open ? 0 : 1)}><Chevron open={stopped.open} />{stopped.label}</button> : null}
            {stopped ? <LoneAgents agents={stopped.agents} actions={actions} /> : null}
          </div>
        </section>
      ) : null}
      {loose.terminals.length ? (
        <section className="task-section" data-task-section="terminals" aria-label={COPY.terminals}>
          <div className="task-section__head"><h2>{COPY.terminals}</h2><span className="task-tally">{loose.terminals.length}</span></div>
          <div className="task-rows" role="list" aria-label={COPY.terminals}>
            {loose.terminals.map(terminal => (
              <div key={terminal.id} className="knowledge-row task-terminal" role="listitem" data-window-id={terminal.id}>
                <span className="task-row__text"><span className="task-row__title">{terminal.title}</span>
                  {terminal.meta ? <small><span>{terminal.meta}</span></small> : null}</span>
                <button type="button" className="wizard-button is-compact" data-action="open-terminal" aria-label={say`Open ${terminal.title}`}
                  onClick={() => actions.openWindow(terminal.id)}>{COPY.open}</button>
                <button type="button" className="wizard-button is-compact" data-action="close-terminal" aria-label={say`Close ${terminal.title}`}
                  onClick={() => actions.closeWindow(terminal.id)}>{COPY.close}</button>
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </>
  );
}

// What the person asked the PM, folded until it is wanted (FR-083).
function Asked({ asked, actions }) {
  return (
    <section className="task-section" data-task-section="asked" aria-label={asked.title}>
      <div className="task-section__head">
        <button type="button" className="task-section__fold" aria-expanded={!asked.folded} onClick={() => actions.fold("asked", !asked.folded)}>
          <Chevron open={!asked.folded} /><h2>{asked.title}</h2></button>
        <span className="task-tally">{asked.tally}</span>
      </div>
      {asked.folded ? null : (
        <div className="task-rows" role="list" aria-label={asked.title}>
          {asked.problem ? <p className="task-note" role="status">{asked.problem}</p> : null}
          {asked.pending ? <p className="task-note">{COPY.notSorted(asked.pending)}</p> : null}
          {asked.rows.map(row => (
            <div key={row.key} className="knowledge-row" role="listitem" data-request={row.key}>
              <button type="button" className="knowledge-row-select" onClick={() => actions.openRequest(row.key)}>
                <span className="task-row__text">
                  <span className="task-row__title">{row.title}</span>
                  {row.notes.length ? <small>{row.notes.map(note => <span key={note}>{note}</span>)}</small> : null}
                </span>
                <span className="task-row__state">{row.state}</span>
              </button>
            </div>
          ))}
          {asked.more ? <button type="button" className="task-more" data-action="show-asked" onClick={() => actions.show("asked", asked.more.next)}>
            <Chevron open />{COPY.more(asked.more.rest)}</button> : null}
          {asked.unlisted ? <p className="task-note">{asked.unlisted}</p> : null}
        </div>
      )}
    </section>
  );
}

function SelectionBar({ selection, actions }) {
  return (
    <div className="issue-bulk-bar" role="toolbar" aria-label={say`Selected tasks`}>
      <b className="issue-bulk-count">{COPY.selected(selection.count)}</b>
      {selection.actions.map(action => (
        <button key={action.id} type="button" className="wizard-button is-compact" data-action={action.id} disabled={!action.enabled}
          onClick={() => actions.change(action.message)}>{action.label}</button>
      ))}
      <button type="button" className="wizard-button is-compact" data-action="bulk-clear" onClick={actions.clearPicked}>{COPY.clear}</button>
    </div>
  );
}

function List({ view: now, selected, actions }) {
  // A task goes from one section to another, so the whole screen waits.
  const [view, onPress] = usePressHold(now);
  const inputRef = useRef(null);
  const filters = useSlidingMark('[aria-pressed="true"]');
  // Rows slide when the work changes their order, not when the person asks for others.
  const scene = `${view.filters.find(filter => filter.current)?.key} ${view.query}`;
  const act = {
    ...actions,
    // The bar goes away with its last selection, so the focus needs a place.
    change: message => { actions.change(message); focusElement(inputRef.current); },
    clearPicked: () => { actions.clearPicked(); focusElement(inputRef.current); },
  };
  return (
    <>
      <RunBar run={view.run} autonomy={view.autonomy} actions={actions} />
      {view.town ? <Town town={view.town} /> : null}
      <div className="task-bar">
        <SearchBox query={view.query} onQuery={actions.search} inputRef={inputRef} />
        <div className="task-filters" role="group" aria-label={COPY.filters} ref={filters}>
          {view.filters.map(filter => (
            <button key={filter.key} type="button" className="task-chip" data-issue-list-filter={filter.key} aria-pressed={filter.current}
              onClick={() => actions.setFilter(filter.key)}>{filter.label}{filter.count === null ? null : <> <span><RollingNumber value={filter.count} /></span></>}</button>
          ))}
        </div>
        <span className="task-bar__actions">
          {actions.startByHand ? <button type="button" className="wizard-button is-compact" data-action="start-by-hand" aria-haspopup="dialog" onClick={() => actions.startByHand()}>{COPY.start}</button> : null}
          <button type="button" className="wizard-button is-compact" data-action="issue-new" aria-haspopup="dialog" onClick={actions.create}>＋ {COPY.add}</button>
          <ViewsMenu capacity={view.run.capacity} reloaded={view.reloaded} reloading={view.reloading} actions={actions} />
        </span>
      </div>
      <p className="issue-queue-feedback" role="status">{withTaskLinks(view.feedback, actions.open)}</p>
      {view.held ? <QueueAnyway onAdd={() => act.change(view.held)} /> : null}
      {view.otherNames.map(note => <p key={note.name} className="task-note" data-other-name={note.name}>{note.text}{" "}
        <button type="button" className="task-link" data-action="queue-adopt" onClick={() => act.change(note.change)}>{COPY.adopt}</button>{" "}{COPY.adoptHelp}</p>)}
      {view.selection ? <SelectionBar selection={view.selection} actions={act} /> : null}
      {view.failure ? <button type="button" className="task-link" data-action="load-failure" data-tone="blocked" aria-haspopup="dialog" onClick={actions.openFailure}>{view.failure}</button> : null}
      {view.failure ? <p className="task-note"><button type="button" className="task-link" data-action="load-again" onClick={actions.retry}>{COPY.again}</button></p> : null}
      {view.progress ? <><p className="task-note" role="status">{view.progress}</p>
        <div className="task-section task-unread" aria-hidden="true">{[70, 52, 63, 45].map(width => <span key={width} style={{ width: `${width}%` }} />)}</div></> : null}
      {view.searchNote ? <p className="task-note issue-search-gap" role="status">{view.searchNote}</p> : null}
      {view.themeNote ? <ThemeNote note={view.themeNote} onReadRest={actions.readRestOfThemes} /> : null}
      {view.notResumed ? <NotResumed view={view.notResumed} actions={actions} /> : null}
      {view.empty ? (
        <div className="task-empty issue-list-empty" data-kind={view.empty.kind}>
          <h2>{view.empty.title}</h2>
          <p>{view.empty.text}</p>
          <button type="button" className="wizard-button is-compact" data-action={`issue-list-${view.empty.kind}`}
            onClick={() => { actions.leaveEmpty(view.empty.kind); if (view.empty.kind === "search") focusElement(inputRef.current); }}>{view.empty.action}</button>
        </div>
      ) : null}
      {view.list ? (
        <div className="task-section" data-task-section="list" onPointerDownCapture={onPress}>
          <MovingRows order={orderOf(view.list.rows)} scene={scene} className="task-rows" role="list" aria-label={COPY.title}>
            {view.list.rows.map(row => <Row key={row.number} row={row} current={row.number === selected} actions={actions} />)}
            {view.list.more ? <button type="button" className="task-more" data-action="show-more" onClick={() => actions.show("list", view.list.more.next)}>
              <Chevron open />{COPY.more(view.list.more.rest)}</button> : null}
          </MovingRows>
        </div>
      ) : null}
      {view.finished ? <FinishedTasks view={view.finished} selected={selected} onOpen={actions.open}
        onReload={actions.loadFinished} onClearSearch={() => { actions.leaveEmpty("search"); focusElement(inputRef.current); }} /> : null}
      {view.sections.map(section => <Section key={section.id} section={section} selected={selected} scene={scene} onPress={onPress} actions={actions} />)}
      <LooseWork loose={view.loose} actions={actions} />
      {view.asked ? <Asked asked={view.asked} actions={actions} /> : null}
      {view.reportNote ? <p className="task-note">{view.reportNote}{" "}
        <button type="button" className="task-link" data-action="report-details" onClick={actions.openReports}>{say`What is sent`}</button></p> : null}
    </>
  );
}

const ThemeNote = ({ note, onReadRest }) => (
  <p className="task-note" role="status" data-some-themes="">{COPY.someThemes}{" "}
    {note.more ? <button type="button" className="task-link" data-action="read-rest" aria-disabled={note.reading || undefined} onClick={onReadRest}>{note.reading ? COPY.readingRest : COPY.readRest}</button> : null}
    {note.error ? ` ${said(note.error)}` : null}</p>
);

export function TasksScreen({ view, selected, actions }) {
  if (!view.split && !view.results) return <List view={view} selected={selected} actions={actions} />;
  const head = (
    <div className="task-subhead">
      <button type="button" className="wizard-button is-compact" data-issue-view="list" onClick={() => actions.setView("list")}>← {COPY.back}</button>
      <h2>{view.split ? COPY.split : COPY.results}</h2>
      {view.split && view.splitEmpty ? <p className="task-note">{view.splitEmpty}</p> : null}
    </div>
  );
  return view.split ? head : <>{head}<WorkResults view={view.results} onReload={actions.loadFinished} /></>;
}
