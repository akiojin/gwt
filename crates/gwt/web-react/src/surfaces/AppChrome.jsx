import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { useSheet } from "../hosts/useSheet.js";
import { ThemeToggle } from "./ThemeToggle.jsx";

// The frame every page shares (Issue #7740, SPEC #7007 F-1): the header, the
// navigation on the left, the tabs of a phone, and the footer.
// The store carries the entries the host derived from its one destination
// definition; nothing about a destination is decided here. An entry with a
// `reason` cannot be chosen: it stays in place and shows that reason.
const selectModel = state => state;
const selectProjects = state => state.projects;
const selectFooterVersion = state => state.footer.version;
const selectFooterPm = state => state.footer.pm;

// One line icon for each screen, drawn with the text's colour.
const ICONS = {
  home: ["M3 11l9-8 9 8", "M5 9.5V21h14V9.5", "M10 21v-6h4v6"],
  notifications: ["M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9", "M13.7 21a2 2 0 0 1-3.4 0"],
  projects: ["M3 6h6l2 2h10v11H3z"],
  environments: ["M4 4h16v7H4z", "M4 13h16v7H4z", "M8 7.5h.01", "M8 16.5h.01"],
  agents: ["M12 4a4 4 0 1 0 0 8 4 4 0 0 0 0-8z", "M4 21c0-4 4-6 8-6s8 2 8 6"],
  updates: ["M20 11a8 8 0 1 0-2.3 5.7", "M20 5v6h-6"],
  bug: ["M8 9a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0z", "M9.5 5.5L8 3", "M14.5 5.5L16 3", "M8 12H4", "M20 12h-4", "M8 8L5 6.5", "M16 8l3-1.5", "M8 16l-3 1.5", "M16 16l3 1.5"],
  settings: ["M4 8h16", "M4 16h16", "M14 6v4", "M9 14v4"],
  open: ["M12 5v14", "M5 12h14"],
  tasks: ["M4 6h16", "M4 12h16", "M4 18h10"],
  more: ["M4 4h6v6H4z", "M14 4h6v6h-6z", "M4 14h6v6H4z", "M14 14h6v6h-6z"],
};

function Entry({ entry, onActivate }) {
  const expanded = entry.expanded;
  const icon = entry.avatar ? null : ICONS[entry.icon];
  return (
    <button
      type="button"
      className="app-head__item"
      id={entry.elementId}
      data-destination={entry.id}
      data-surface={entry.surface}
      data-unread={entry.unread}
      data-has-error={entry.hasError === undefined ? undefined : String(entry.hasError)}
      title={entry.title}
      aria-label={entry.ariaLabel}
      aria-controls={entry.controls}
      aria-disabled={entry.reason ? "true" : undefined}
      aria-current={entry.current ? "page" : undefined}
      aria-expanded={expanded === undefined ? undefined : String(expanded)}
      onClick={event => onActivate(entry, event.currentTarget)}
    >
      {entry.avatar ? (
        <span className="app-head__avatar" aria-hidden="true">
          {entry.avatarImage ? <img className="agent-avatar-image" src={entry.avatarImage} alt="" /> : entry.avatar}
        </span>
      ) : null}
      {icon ? (
        <svg className="app-head__icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
          {icon.map(path => <path key={path} d={path} />)}
        </svg>
      ) : null}
      <span className="app-head__label">{entry.label}</span>
      {entry.count === undefined ? null : (
        <span className="app-head__count" hidden={!entry.count}>{entry.count}</span>
      )}
      {entry.hasError === undefined ? null : (
        <span className="app-head__error" hidden={!entry.hasError} aria-hidden="true">!</span>
      )}
    </button>
  );
}

// Chooses an entry, or says why it cannot be chosen: a popover fixed to the
// viewport and portalled to <body>, so a scrolling part never clips it.
function useEntries(store, onChoose) {
  const model = useStoreSelector(store, selectModel);
  const [open, setOpen] = useState(null);
  const popoverRef = useRef(null);

  useEffect(() => {
    if (!open) return undefined;
    const document = open.trigger.ownerDocument;
    const view = document.defaultView;
    const close = () => setOpen(null);
    const onClick = event => {
      if (!open.trigger.contains(event.target) && !popoverRef.current?.contains(event.target)) close();
    };
    const onKeyDown = event => {
      if (event.key !== "Escape") return;
      close();
      focusElement(open.trigger);
    };
    document.addEventListener("click", onClick);
    document.addEventListener("keydown", onKeyDown);
    view?.addEventListener("resize", close);
    return () => {
      document.removeEventListener("click", onClick);
      document.removeEventListener("keydown", onKeyDown);
      view?.removeEventListener("resize", close);
    };
  }, [open]);

  const activate = (entry, trigger) => {
    if (!entry.reason) {
      setOpen(null);
      onChoose(entry.opens);
      return;
    }
    if (open?.id === entry.id) {
      setOpen(null);
      return;
    }
    const rect = trigger.getBoundingClientRect?.();
    setOpen({ id: entry.id, trigger, top: Math.round((rect?.bottom || 0) + 4), left: Math.round(rect?.left || 0) });
  };
  const reason = open ? model.entries.find(entry => entry.id === open.id)?.reason : "";
  return {
    model,
    draw: (...places) => model.entries.filter(entry => places.includes(entry.place))
      .map(entry => <Entry key={entry.id} entry={entry} onActivate={activate} />),
    popover: reason ? createPortal(
      <div
        className="app-head-popover"
        ref={popoverRef}
        role="status"
        style={{ top: `min(${open.top}px, calc(100vh - 96px))`, left: `clamp(8px, ${open.left}px, calc(100vw - 328px))` }}
      >
        <p className="app-head-popover__note">{reason}</p>
      </div>,
      open.trigger.ownerDocument.body,
    ) : null,
  };
}

// What a project or a task is doing. The shape says it, the colour repeats it.
const MARKS = {
  waiting: <><circle cx="8" cy="8" r="6" /><path d="M5.4 8h5.2" /></>,
  error: <><circle className="side-mark__solid" cx="8" cy="8" r="6.5" /><path className="side-mark__cut" d="M5.9 5.9l4.2 4.2m0-4.2l-4.2 4.2" /></>,
  running: <><circle className="side-mark__track" cx="8" cy="8" r="6" /><path className="side-mark__turn" d="M8 2a6 6 0 0 1 6 6" /></>,
  stopped: <><circle cx="8" cy="8" r="6" /><path d="M6.4 5.8v4.4M9.6 5.8v4.4" /></>,
  idle: <circle cx="8" cy="8" r="6" strokeDasharray="2.4 2.3" />,
};

function Mark({ state, label }) {
  return MARKS[state] ? (
    <span className="side-mark" data-state={state} title={label}>
      <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">{MARKS[state]}</svg>
      <span className="side-mark__label">{label}</span>
    </span>
  ) : null;
}

const Badge = ({ project }) => project.needs
  ? <span className="app-head__count side-row__needs" title={project.needsLabel} aria-label={project.needsLabel}>{project.needs}</span> : null;

function TaskRow({ task, onFollow }) {
  return (
    <li>
      <a className="side-row side-row--task" href={task.url} data-side-task={task.id} title={`${task.project}: ${task.title}`} onClick={event => onFollow(task, event)}>
        <span className="side-row__icon side-row__icon--small" aria-hidden="true">{task.initial}</span>
        <span className="side-mark__label">{task.project}</span>
        <span className="side-row__name">{task.title}</span>
        <Mark state={task.state} label={task.stateLabel} />
      </a>
    </li>
  );
}

// The open projects and the tasks at work, the same on every page. They have a
// store of their own, so a changed row redraws nothing else of the frame.
function SideProjects({ store, onFollow }) {
  const projects = useStoreSelector(store, selectProjects);
  return (
    <ul className="side-list" data-side-projects aria-label="Projects">
      {projects.map(project => (
        <li key={project.key}>
          <a className="side-row" href={project.url} data-side-project={project.key} title={project.name}
            aria-current={project.current ? "page" : undefined} onClick={event => onFollow(project, event)}>
            <span className="side-row__icon" aria-hidden="true">{project.initial}</span>
            <span className="side-row__name">{project.name}</span>
            <Mark state={project.mark} label={project.note} />
            <Badge project={project} />
          </a>
        </li>
      ))}
    </ul>
  );
}

function SideTasks({ store, onFollow }) {
  const { loaded, tasks, more } = useStoreSelector(store, selectModel);
  const [open, setOpen] = useState(false);
  const row = task => <TaskRow key={task.id} task={task} onFollow={onFollow} />;
  return (
    <section className="side-tasks" data-side-tasks aria-labelledby="side-tasks-title">
      <h2 className="side-heading" id="side-tasks-title">Tasks</h2>
      {tasks.length || more.length ? (
        <ul className="side-list">
          {tasks.map(row)}
          {more.length ? (
            <li>
              <button type="button" className="side-fold" data-side-more aria-expanded={open} onClick={() => setOpen(!open)}>
                <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d={open ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"} /></svg>
                {open ? "Show fewer" : `${more.length} more`}
              </button>
            </li>
          ) : null}
          {open ? more.map(row) : null}
        </ul>
      ) : <p className="side-note">{loaded ? "No tasks in progress" : "Loading tasks…"}</p>}
    </section>
  );
}

function SideMain({ draw, side, onFollow }) {
  return (
    <>
      <div className="side-group">
        {draw("main", "projects")}
        <SideProjects store={side} onFollow={onFollow} />
        {draw("open")}
      </div>
      <SideTasks store={side} onFollow={onFollow} />
    </>
  );
}

// The header's own entries. A project page also ships the skeleton of its
// navigation and tabs, whose shared entries are drawn into `hosts`.
export function AppHeaderNav({ store, side, onChoose, onFollow, hosts: { head, main, ...hosts } = {} }) {
  const { model, draw, popover } = useEntries(store, onChoose);
  useSheet(main?.ownerDocument.getElementById("workspace-tools"), model.navigationOpen);
  return (
    <>
      <nav className="app-head__nav" aria-label={model.navLabel}>{draw("head")}</nav>
      {head ? createPortal(<SideHead model={model} />, head) : null}
      {main ? createPortal(<SideMain draw={draw} side={side} onFollow={onFollow} />, main) : null}
      {Object.entries(hosts).map(([place, host]) => host ? createPortal(draw(place), host, place) : null)}
      {popover}
    </>
  );
}

// Which gwt this is: the machine it runs on.
function SideHead({ model }) {
  return (
    <>
      <span className="app-head__brand">{model.brand}</span>
      {model.device ? <span className="app-head__device" title="This computer">{model.device}</span> : null}
    </>
  );
}

// The navigation of a page that does not ship its skeleton.
export function AppSide({ store, side, onChoose, onFollow, theme }) {
  const { model, draw, popover } = useEntries(store, onChoose);
  return (
    <aside className="workspace-tools" id="workspace-tools" aria-label={model.sideLabel} data-sheet={model.navigationOpen || ""}>
      <div className="app-side__head"><SideHead model={model} /></div>
      <nav className="app-side__main" aria-label="Projects and tasks">
        <SideMain draw={draw} side={side} onFollow={onFollow} />
      </nav>
      <div className="app-tools" role="group" aria-label={model.machineLabel}>
        <span className="side-heading">{model.machineLabel}</span>
        {draw("machine")}
      </div>
      <div className="app-side__pm">
        {draw("pm")}
        {theme ? <ThemeToggle store={theme.store} onSelect={theme.onSelect} /> : null}
        {draw("bug")}
      </div>
      {popover}
    </aside>
  );
}

// The screens of one project: three tabs, and the rest behind More.
export function ProjectScreens({ store, onChoose }) {
  const model = useStoreSelector(store, selectModel);
  const [open, setOpen] = useState(false);
  const menuRef = useRef(null);
  const moreRef = useRef(null);
  const rest = model.entries.filter(entry => entry.place === "project-more");
  const current = rest.find(entry => entry.current);

  useEffect(() => {
    if (!open) return undefined;
    const document = moreRef.current.ownerDocument;
    const onClick = event => {
      if (!moreRef.current.contains(event.target) && !menuRef.current.contains(event.target)) setOpen(false);
    };
    const onKeyDown = event => {
      if (event.key !== "Escape") return;
      setOpen(false);
      focusElement(moreRef.current);
    };
    document.addEventListener("click", onClick);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("click", onClick);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const choose = entry => {
    setOpen(false);
    onChoose(entry.opens);
  };
  return (
    <nav className="project-screens" aria-label={model.tabsLabel}>
      {model.entries.filter(entry => entry.place === "project").map(entry => (
        <button type="button" key={entry.id} className="project-screens__tab" data-destination={entry.id} data-surface={entry.surface}
          title={entry.title} aria-label={entry.ariaLabel} aria-current={entry.current ? "page" : undefined} onClick={() => choose(entry)}>
          {entry.label}
          {entry.count ? <span className="app-head__count">{entry.count}</span> : null}
        </button>
      ))}
      <button type="button" className="project-screens__tab" ref={moreRef} data-project-more aria-haspopup="menu" aria-expanded={open}
        aria-controls="project-more" aria-current={current ? "page" : undefined} onClick={() => setOpen(!open)}>
        {current ? current.label : "More"}
        <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M4 6l4 4 4-4" /></svg>
      </button>
      <div className="project-screens__menu" id="project-more" role="menu" aria-label="More screens" hidden={!open} ref={menuRef}>
        {rest.map(entry => (
          <button type="button" key={entry.id} role="menuitem" data-destination={entry.id} data-surface={entry.surface}
            title={entry.title} aria-current={entry.current ? "page" : undefined} onClick={() => choose(entry)}>{entry.label}</button>
        ))}
      </div>
    </nav>
  );
}

export function AppTabs({ store, onChoose }) {
  const { model, draw, popover } = useEntries(store, onChoose);
  return <nav className="app-tabs" aria-label={model.navLabel}>{draw("tabs")}{popover}</nav>;
}

const selectBrand = state => state.brand;
const selectProject = state => state.project;

// The project of a project page, with its state as a shape and a word, not
// colour alone.
export function AppHeaderContext({ store }) {
  const project = useStoreSelector(store, selectProject);
  return project ? (
    <span className="app-head__project">
      <span className="app-head__project-name" title={project.name}>{project.name}</span>
      {project.state ? (
        <span className="app-head__project-state" data-state={project.state}>{project.label}</span>
      ) : null}
    </span>
  ) : null;
}

// The whole header, for pages that do not ship its skeleton in their HTML.
export function AppHeader({ store, onChoose }) {
  const brand = useStoreSelector(store, selectBrand);
  return (
    <header className="app-head">
      <span className="app-head__brand">{brand}</span>
      <AppHeaderContext store={store} />
      <div className="app-head__row">
        <AppHeaderNav store={store} onChoose={onChoose} />
      </div>
    </header>
  );
}

export function AppFooterPm({ store }) {
  return <span className="app-foot__pm">{useStoreSelector(store, selectFooterPm)}</span>;
}

// Hub and not-found pages have no project telemetry.
export function AppFooter({ store }) {
  const version = useStoreSelector(store, selectFooterVersion);
  const connection = useStoreSelector(store, state => state.footer.connection);
  return (
    <footer className="app-foot">
      <div className="op-status-strip" role="status" aria-label="Operator status strip">
        <span className="op-status-strip__label">{connection}</span>
      </div>
      <div className="app-foot__info">
        {version ? <span className="app-foot__version">{version}</span> : null}
        <AppFooterPm store={store} />
      </div>
    </footer>
  );
}
