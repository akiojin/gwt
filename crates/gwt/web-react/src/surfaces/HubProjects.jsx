import { useMemo } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { ProjectAutonomy } from "./ProjectAutonomy.jsx";
import { ProjectIcon } from "../components/ProjectIcon.jsx";
import { TaskMark } from "../components/TaskMark.jsx";

const selectState = state => state;

// What the page says above its views: a lost connection, a project that
// opened, and what went wrong.
export function HubNotices({ store, onDismissError, onOpen }) {
  const { offline, opened, error, needs } = useStoreSelector(store, selectState);
  return (
    <>
      <p className="gwt-hub__offline" role="status" hidden={!offline}>{offline}</p>
      <p className="gwt-hub__notice" role="status" hidden={!opened}>{opened ? <>
        <span>Opened {opened.name}. </span>
        <a className="gwt-hub__notice-link" href={opened.href} data-project-key={opened.key} onClick={onOpen}>Go to the project</a>
      </> : null}</p>
      <p className="gwt-hub__notice" role="status" data-hub-needs-project="" hidden={!needs}>{needs}</p>
      <div className="gwt-hub__failure" hidden={!error}>
        <p className="gwt-hub__error" role="alert" hidden={!error}>{error}</p>
        {error ? <button type="button" className="text-button" data-hub-action="dismiss-error" onClick={onDismissError}>Dismiss</button> : null}
      </div>
    </>
  );
}

// What this computer did today and how many tasks it runs at once. A number
// that is not known is not here (project-list-screen FR-010).
function Now({ store, canChange, onChange }) {
  const { today, hours, atOnce } = useStoreSelector(store, selectState);
  if (!today.length && !atOnce) return null;
  return (
    <div className="gwt-hub__now" data-hub-now="">
      {today.length ? (
        <p className="gwt-hub__today">
          <span>Today</span>
          {today.map(({ kind, value, label }) => <span key={kind} data-today={kind}><b>{value}</b> {label}</span>)}
          {hours ? <span className="gwt-hub__hours" role="img" aria-label={hours.label} data-hours="">
            {hours.bars.map(({ share, label }) => <i key={label} title={label} data-used={share ? "" : undefined} style={{ height: `${share ? Math.max(12, share) : 4}%` }} />)}
          </span> : null}
        </p>
      ) : null}
      {atOnce ? (
        <p className="gwt-hub__at-once" data-at-once="">
          <span>Tasks at once</span>
          <span><b>{atOnce.running}</b> of {atOnce.limit}</span>
          <span className="gwt-hub__places cells" aria-hidden="true">
            {Array.from({ length: atOnce.limit }, (_, index) => <i key={index} data-on={index < atOnce.running ? "" : undefined} data-full={index < atOnce.running || undefined} data-held={index >= atOnce.running && index < atOnce.taken ? "" : undefined} />)}
          </span>
          {atOnce.taken > atOnce.running ? <span data-held-places="">{`${atOnce.taken - atOnce.running} more ${atOnce.taken - atOnce.running === 1 ? "place is" : "places are"} kept by agents that wait or review`}</span> : null}
          <span>{atOnce.free ? `${atOnce.free} more can start` : "No more can start now"}</span>
          {canChange ? <button type="button" className="text-button" data-hub-action="change-at-once" onClick={onChange}>Change</button> : null}
        </p>
      ) : null}
    </div>
  );
}

const selectNext = state => state.next;

// The first tasks in line of all projects (project-list-screen FR-009).
function NextTasks({ store }) {
  const next = useStoreSelector(store, selectNext);
  if (!next.length) return null;
  return (
    <section className="gwt-hub__section" aria-labelledby="gwt-hub-next-title">
      <h2 className="gwt-hub__section-title" id="gwt-hub-next-title">Next to start</h2>
      <ul className="gwt-hub__list" data-hub-list="next">
        {next.map(task => (
          <li className="gwt-hub__item" key={task.id}>
            <a className="gwt-hub__next" href={task.url} data-next-task={task.id}>
              <TaskMark state="queued" />
              <span className="gwt-hub__next-title">{task.title}</span>
              <span className="gwt-hub__next-place">{task.project} · No. {task.position} in line</span>
            </a>
          </li>
        ))}
      </ul>
    </section>
  );
}

const ProjectLink = ({ project }) => (
  <a className="gwt-hub__project" href={project.href} data-project-key={project.key}>{project.name}</a>
);

// What the navigation knows of one project: its mark, and what is wrong with it.
const useSideRow = (side, key) => useStoreSelector(side, useMemo(() => state => state.projects.find(project => project.key === key) ?? null, [key]));

// One Project row: pressing it anywhere but on a control opens the project; its
// states sit apart from the name and from each other (Issue #8079 AC-3).
function OpenRow({ project, side, actions }) {
  const { key, name, health, autonomy, facts } = project;
  const known = useSideRow(side, key);
  const screen = (view, label) => <a className="text-button plank" href={`${project.href}?view=${view}`} aria-label={`${label} of ${name}`}>{label}</a>;
  const wrong = [
    known?.trouble ? ["trouble", known.trouble] : null,
    known?.errors ? ["error", `${known.errors} ${known.errors === 1 ? "error" : "errors"}`] : null,
    known?.limit ? ["limit", known.limit] : null,
  ].filter(Boolean);
  // Agents that wait for a limit are open, and none of them works.
  const now = known?.limit ? facts.filter(([kind]) => kind !== "working") : facts;
  return (
    <div className="gwt-hub__row" data-project-row={key}>
      {known ? <ProjectIcon project={known} /> : null}
      <div className="gwt-hub__main">
        <ProjectLink project={project} />
        <p className="gwt-hub__facts" data-project-facts={key}>{[...wrong, ...now].map(([kind, text]) => <span className="gwt-hub__fact" key={kind} data-fact={kind}>{text}</span>)}</p>
      </div>
      {known?.mark ? <TaskMark state={known.mark} label={known.note} /> : null}
      <span className="gwt-hub__project-status" data-project-status="">
        {health ? <span className="project-owner-health" role="status" data-project-health={key} data-state={health.state} title={health.detail}>{health.label}</span> : null}
        <span data-project-autonomy={key}><ProjectAutonomy autonomy={autonomy} projectTitle={name} onSetRunning={(...how) => actions.setRunning(key, ...how)} /></span>
      </span>
      <span className="gwt-hub__screens">
        {screen("issues", "Tasks")}{screen("project-settings", "Settings")}
        <button type="button" className="text-button plank" data-close-project={key} onClick={() => actions.close(key)}>Close Project</button>
      </span>
    </div>
  );
}

// The runtime finds the key of a closed project later; until then it is shown
// and leads nowhere, because a link must never carry a path.
function ClosedRow({ project, actions }) {
  const { gone, opened, off } = project;
  if (off) return <div className="gwt-hub__row" data-off-list={project.key}>
    <div className="gwt-hub__main"><p className="gwt-hub__off">{project.name} is off this list. Its files and records stay. Opening it brings it back.</p></div>
    <span className="gwt-hub__screens"><button type="button" className="text-button plank" data-put-back="" aria-label={`Undo: put ${project.name} back on this list`} onClick={() => actions.setListed(project.key, true)}>Undo</button></span>
  </div>;
  return project.key ? <div className="gwt-hub__row" data-project-row={project.key}>
    <div className="gwt-hub__main">
      <ProjectLink project={project} />
      {gone || opened ? <p className="gwt-hub__facts">{gone ? <span className="gwt-hub__fact" data-fact="unknown">The project was moved, renamed or deleted</span> : null}
        {opened ? <span className="gwt-hub__fact" data-fact="at">{opened}</span> : null}</p> : null}
    </div>
    <span className="gwt-hub__screens">
      {gone ? <button type="button" className="text-button plank" data-find-folder="" aria-label={`Open the folder of ${project.name} from where it is now`} onClick={actions.openFolder}>Open its folder…</button> : null}
      <button type="button" className="text-button plank" data-take-off-list="" aria-label={`Take ${project.name} off the list`} onClick={() => actions.setListed(project.key, false)}>Take off the list</button>
    </span>
  </div>
    : <span className="gwt-hub__project is-pending" aria-disabled="true">{project.name}</span>;
}

function OrphanRow({ project, actions }) {
  return (
    <div className="gwt-hub__orphan">
      <span className="gwt-hub__project">{project.name}</span>
      <span className="gwt-hub__orphan-detail">{project.detail}</span>
      <button type="button" className="text-button plank" data-orphan-retry="" disabled={!project.token || project.retried} onClick={() => actions.retry(project.token)}>Retry shutdown</button>
    </div>
  );
}

// `about` says what the list is for while there is nothing in it.
function Section({ id, title, list, copy, hidden, items, empty, about, row, children }) {
  return (
    <section className="gwt-hub__section" aria-labelledby={id} hidden={hidden}>
      <h2 className="gwt-hub__section-title" id={id}>{title}</h2>
      {copy ? <p className="gwt-hub__section-copy">{copy}</p> : null}
      <ul className="gwt-hub__list" data-hub-list={list}>
        {items.length ? items.map((item, index) => <li className="gwt-hub__item" key={item.key || `${item.name}-${index}`}>{row(item)}</li>)
          : <li className="gwt-hub__empty">{empty}</li>}
      </ul>
      {about ? <p className="gwt-hub__about" data-hub-about>{about}</p> : null}
      {children}
    </section>
  );
}

export function HubProjects({ store, side, now, actions }) {
  const { shown, open, closed, orphans, search } = useStoreSelector(store, selectState);
  // A computer without a project has one thing to do here, so the button stands
  // below what it does.
  const first = !open.total && !closed.total && !orphans.length;
  return (
    <section className="gwt-hub" data-hub-projects="" data-first={first || undefined} aria-labelledby="gwt-hub-title" hidden={!shown}>
      <header className="gwt-hub__header">
        <h1 className="gwt-hub__title" id="gwt-hub-title">Projects</h1>
        <p className="gwt-hub__lead">The projects on this computer.</p>
      </header>
      <div className="gwt-hub__top" data-hub-add="">
        <input type="search" className="gwt-hub__search" data-hub-search="" aria-label="Search projects" placeholder="Search projects…"
          hidden={search === null} value={search ?? ""} onInput={event => actions.search(event.currentTarget.value)} />
        <button type="button" className="wizard-button primary" data-hub-action="open-project" onClick={actions.openProject}>Open a project…</button>
      </div>
      <Now store={now} canChange={open.total > 0} onChange={actions.changeAtOnce} />
      <Section id="gwt-hub-orphans-title" title="Still shutting down" list="orphans" hidden={!orphans.length} items={orphans.filter(project => project.shown)} empty="No project matches."
        copy="These projects were closed but did not finish shutting down. Retry to finish it." row={project => <OrphanRow project={project} actions={actions} />}>
        <button type="button" className="text-button" data-hub-action="refresh-orphans" onClick={actions.checkOrphans}>Check again</button>
      </Section>
      <Section id="gwt-hub-open-title" title="Open" list="open" items={open.rows} empty={open.total ? "No project matches." : "No open projects"}
        about={open.total ? "" : "Once a project is open, its own Project Manager reads its tasks and suggests which to start first."}
        row={project => <OpenRow project={project} side={side} actions={actions} />} />
      <NextTasks store={side} />
      <Section id="gwt-hub-recent-title" title="Closed projects" list="recent" hidden={!closed.total} items={closed.rows} empty={closed.total ? "No project matches." : "No closed projects"}
        row={project => <ClosedRow project={project} actions={actions} />} />
    </section>
  );
}
