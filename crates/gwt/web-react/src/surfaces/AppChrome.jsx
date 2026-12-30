import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { MovingRows } from "../components/MovingRows.jsx";
import { ProjectIcon } from "../components/ProjectIcon.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { TaskMark } from "../components/TaskMark.jsx";
import { Connection, FootCount, ServerUrl } from "../components/FootParts.jsx";
import { focusElement } from "../hosts/focus.js";
import { focusMain } from "../hosts/page.js";
import { useMenu } from "../hosts/useMenu.js";
import { useSheet } from "../hosts/useSheet.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { ThemeToggle } from "./ThemeToggle.jsx";
import { say } from "../../../web/say.js";

// The frame every page shares (Issue #7740, SPEC #7007 F-1): the header, the
// navigation on the left, the tabs of a phone, and the footer.
// The store carries the entries the host derived from its one destination
// definition; nothing about a destination is decided here. An entry with a
// `reason` cannot be chosen: it stays in place and shows that reason.
const selectModel = state => state;
const selectProjects = state => state.projects;
const selectFooterVersion = state => state.footer.version;
const selectCurrentProject = state => state.projects.find(project => project.current) ?? null;

// One line icon for each screen, drawn with the text's colour.
const ICONS = {
  home: ["M3 11l9-8 9 8", "M5 9.5V21h14V9.5", "M10 21v-6h4v6"],
  notifications: ["M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9", "M13.7 21a2 2 0 0 1-3.4 0"],
  projects: ["M3 6h6l2 2h10v11H3z"],
  environments: ["M4 4h16v7H4z", "M4 13h16v7H4z", "M8 7.5h.01", "M8 16.5h.01"],
  updates: ["M20 11a8 8 0 1 0-2.3 5.7", "M20 5v6h-6"],
  bug: ["M8 9a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0z", "M9.5 5.5L8 3", "M14.5 5.5L16 3", "M8 12H4", "M20 12h-4", "M8 8L5 6.5", "M16 8l3-1.5", "M8 16l-3 1.5", "M16 16l3 1.5"],
  settings: ["M4 8h16", "M4 16h16", "M14 6v4", "M9 14v4"],
  open: ["M12 5v14", "M5 12h14"],
  tasks: ["M4 6h16", "M4 12h16", "M4 18h10"],
  more: ["M4 4h6v6H4z", "M14 4h6v6h-6z", "M4 14h6v6H4z", "M14 14h6v6h-6z"],
  history: ["M3.5 12a8.5 8.5 0 1 0 2.8-6.3", "M4 4v4.5h4.5", "M12 8v4.5l3 2"],
  specs: ["M6 3h8l4 4v14H6z", "M14 3v4h4", "M9 12h6", "M9 16h6"],
  index: ["M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14z", "M20 20l-4-4"],
  branches: ["M6 9a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z", "M6 20a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z", "M18 9a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z", "M6 9v6", "M18 9c0 4-5 4.5-9.5 7"],
  logs: ["M3 5h18v14H3z", "M7 9.5l3 2.5-3 2.5", "M12.5 15H17"],
};
ICONS["project-settings"] = ICONS.settings;

const ScreenIcon = ({ name }) => ICONS[name] ? (
  <svg className="app-head__icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    {ICONS[name].map(path => <path key={path} d={path} />)}
  </svg>
) : null;

function Entry({ entry, onActivate }) {
  const expanded = entry.expanded;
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
      <ScreenIcon name={entry.icon} />
      <span className="app-head__label">{entry.label}</span>
      {entry.mark ? <TaskMark state={entry.mark} /> : null}
      {entry.state ? <span className="app-head__project-state app-head__state" data-state={entry.state.tone}>{entry.state.label}</span> : null}
      {entry.pill ? <span className="app-head__pill">{entry.pill}</span> : null}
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

const Badge = ({ project }) => project.needs
  ? <span className="app-head__count side-row__needs" title={project.needsLabel} aria-label={project.needsLabel}>{project.needs}</span> : null;

function TaskRow({ task, onFollow }) {
  return (
    <li>
      <a className="side-row side-row--task" href={task.url} data-side-task={task.id} title={`${task.project}: ${task.title}`}
        aria-current={task.current ? "page" : undefined} onClick={event => onFollow(task, event)}>
        <ProjectIcon project={task} small />
        <span className="task-mark__label">{task.project}</span>
        <span className="side-row__name">{task.title}</span>
        <TaskMark state={task.state} label={task.stateLabel} />
      </a>
    </li>
  );
}

function ProjectRow({ project, onFollow, ...link }) {
  return (
    <a className="side-row" href={project.url} title={project.name} {...link}
      aria-current={project.current ? "page" : undefined} onClick={event => onFollow(project, event)}>
      <ProjectIcon project={project} />
      <span className="side-row__name">{project.name}</span>
      <TaskMark state={project.mark} label={project.note} />
      <Badge project={project} />
    </a>
  );
}

// The open projects and the tasks at work, the same on every page. They have a
// store of their own, so a changed row redraws nothing else of the frame.
function SideProjects({ store, onFollow }) {
  const projects = useStoreSelector(store, selectProjects);
  return (
    <ul className="side-list" data-side-projects aria-label={say`Projects`}>
      {projects.map(project => <li key={project.key}><ProjectRow project={project} onFollow={onFollow} data-side-project={project.key} /></li>)}
    </ul>
  );
}

function SideTasks({ store, onFollow }) {
  const { loaded, tasks, more } = useStoreSelector(store, selectModel);
  const [open, setOpen] = useState(false);
  const row = task => <TaskRow key={task.id} task={task} onFollow={onFollow} />;
  return (
    <section className="side-tasks" data-side-tasks aria-labelledby="side-tasks-title">
      <h2 className="side-heading" id="side-tasks-title">{say`Tasks`}</h2>
      {tasks.length || more.length ? (
        <MovingRows as="ul" order={tasks.map(task => task.id).join()} scene={open} className="side-list">
          {tasks.map(row)}
          {more.length ? (
            <li>
              <button type="button" className="side-fold" data-side-more aria-expanded={open} onClick={() => setOpen(!open)}>
                <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d={open ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"} /></svg>
                {open ? say`Show fewer` : say`${more.length} more`}
              </button>
            </li>
          ) : null}
          {open ? more.map(row) : null}
        </MovingRows>
      ) : <p className="side-note">{loaded ? say`No tasks in progress` : say`Loading tasks…`}</p>}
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
      <span className="app-side__logo" aria-hidden="true">g</span>
      <span className="app-head__brand">{model.brand}</span>
      {model.device ? <span className="app-head__device" title={say`This computer`}>{model.device}</span> : null}
    </>
  );
}

// The navigation of a page that does not ship its skeleton.
export function AppSide({ store, side, onChoose, onFollow, theme }) {
  const { model, draw, popover } = useEntries(store, onChoose);
  return (
    <aside className="workspace-tools" id="workspace-tools" aria-label={model.sideLabel} data-sheet={model.navigationOpen || ""}>
      <div className="app-side__head"><SideHead model={model} /></div>
      <nav className="app-side__main" aria-label={say`Projects and tasks`}>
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
  const tabs = useSlidingMark('.project-screens__tab[aria-current="page"]', "::after");
  const rest = model.entries.filter(entry => entry.place === "project-more");
  const current = rest.find(entry => entry.current);

  useMenu({ open, close: () => setOpen(false), button: moreRef, menu: menuRef });

  const choose = entry => {
    // The menu closes over its focused item, so the focus goes to the tab that
    // now names the screen; a screen with a place to type takes it from there.
    if (open) focusElement(moreRef.current);
    setOpen(false);
    onChoose(entry.opens);
  };
  return (
    <nav className="project-screens" aria-label={model.tabsLabel} ref={tabs}>
      {model.entries.filter(entry => entry.place === "project").map(entry => (
        <button type="button" key={entry.id} className="project-screens__tab" data-destination={entry.id} data-surface={entry.surface}
          title={entry.title} aria-label={entry.ariaLabel} aria-current={entry.current ? "page" : undefined} onClick={() => choose(entry)}>
          {entry.label}
          {entry.count ? <span className="app-head__count">{entry.count}</span> : null}
        </button>
      ))}
      <button type="button" className="project-screens__tab" ref={moreRef} data-project-more aria-haspopup="menu" aria-expanded={open}
        aria-controls="project-more" aria-current={current ? "page" : undefined} onClick={() => setOpen(!open)}>
        {current ? current.label : say`More`}
        <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M4 6l4 4 4-4" /></svg>
      </button>
      <div className="project-screens__menu" id="project-more" role="menu" aria-label={say`More screens`} hidden={!open} ref={menuRef}>
        {rest.map(entry => (
          <button type="button" key={entry.id} role="menuitem" data-destination={entry.id} data-surface={entry.surface}
            title={entry.title} aria-current={entry.current ? "page" : undefined} onClick={() => choose(entry)}><ScreenIcon name={entry.icon} />{entry.label}</button>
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
const selectSharing = state => state.sharing;
const selectSwitchLabel = state => state.switchLabel;

// On a phone the navigation is a sheet, so the project's name switches the
// project: the same rows as in the navigation, in a menu of their own.
function ProjectSwitch({ name, label, side, onChoose, onFollow }) {
  const projects = useStoreSelector(side, selectProjects), current = useStoreSelector(side, selectCurrentProject);
  const [open, setOpen] = useState(false);
  const button = useRef(null), menu = useRef(null);
  useEffect(() => {
    if (!open) return undefined;
    const document = button.current.ownerDocument;
    const onPress = event => {
      if (!button.current?.contains(event.target) && !menu.current?.contains(event.target)) setOpen(false);
    };
    const onKeyDown = event => {
      if (event.key !== "Escape") return;
      setOpen(false);
      focusElement(button.current);
    };
    document.addEventListener("click", onPress);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("click", onPress);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);
  const follow = (project, event) => { setOpen(false); onFollow(project, event); };
  return (
    <div className="project-switch">
      <button type="button" className="project-switch__button" data-project-switch ref={button} aria-label={say`${label}: ${name}`}
        aria-expanded={open} aria-controls="project-switch-menu" onClick={() => setOpen(!open)}>
        {current ? <ProjectIcon project={current} /> : null}
        <span className="app-head__project-name">{name}</span>
        <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d={open ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"} /></svg>
      </button>
      <nav className="project-switch__menu" id="project-switch-menu" ref={menu} aria-label={label} hidden={!open}>
        <ul className="side-list">
          {projects.map(project => <li key={project.key}><ProjectRow project={project} onFollow={follow} data-switch-project={project.key} /></li>)}
          <li>
            <button type="button" className="side-row" data-switch-open onClick={() => { setOpen(false); onChoose("open"); }}>
              <ScreenIcon name="open" />
              <span className="side-row__name">{say`Open a project`}</span>
            </button>
          </li>
        </ul>
      </nav>
    </div>
  );
}

const selectOwnPm = state => state.ownPm;
const selectShowNavigation = state => state.showNavigation;

// Brings back a navigation that was hidden to give the page its width.
function ShowNavigation({ store, onToggleNavigation }) {
  const copy = useStoreSelector(store, selectShowNavigation);
  return copy ? (
    <button type="button" className="app-head__item app-head__show" data-show-navigation title={copy.title} aria-label={copy.label} onClick={onToggleNavigation}>
      <svg className="app-head__icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M4 5h16v14H4z" /><path d="M9 5v14" /></svg>
    </button>
  ) : null;
}

// That others see work of this project through GitHub; it opens what they see.
function Sharing({ store, onChoose }) {
  const sharing = useStoreSelector(store, selectSharing);
  return sharing ? (
    <button type="button" className="app-head__sharing" data-project-sharing={sharing.paused ? "paused" : "on"}
      title={sharing.title} aria-label={say`${sharing.label}. ${sharing.title}`} onClick={() => onChoose("team")}>
      <svg className="app-head__icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
        <path d="M9 11a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z" /><path d="M2.5 20a6.5 6.5 0 0 1 13 0" /><path d="M16 4.5a3.5 3.5 0 0 1 0 6.5" /><path d="M18 14.5a6.5 6.5 0 0 1 3.5 5.5" />
      </svg>
      <span className="app-head__sharing-label">{sharing.label}</span>
    </button>
  ) : null;
}

// The first thing a Tab reaches on every page; it shows only then.
const SkipLink = () => <button type="button" className="skip-link" onClick={event => focusMain(event.currentTarget.ownerDocument)}>{say`Skip to the page`}</button>;

// What the PM of this project does now. A press opens what can be done with it.
function OwnPm({ store, onChoose }) {
  const pm = useStoreSelector(store, selectOwnPm);
  return pm ? (
    <button type="button" className="app-head__pm" data-project-pm title={pm.title} aria-label={say`${pm.label}. ${pm.title}`} onClick={() => onChoose("pm-settings")}>
      <span className="app-head__project-state" data-state={pm.tone}>{pm.label}</span>
    </button>
  ) : null;
}

const CurrentProjectIcon = ({ side }) => {
  const project = useStoreSelector(side, selectCurrentProject);
  return project ? <ProjectIcon project={project} /> : null;
};

const selectPage = state => state.page;

// Which screen of gwt this is, on a page without a project. The screen keeps
// its own heading for a screen reader, so this one is for the eye.
function PageTitle({ store }) {
  const page = useStoreSelector(store, selectPage);
  return page ? (
    <p className="app-head__page" data-page-title>
      <b>{page.title}</b>
      {page.about ? <span title={page.about}>{page.about}</span> : null}
    </p>
  ) : null;
}

// The project of a project page, with its state as a shape and a word, not
// colour alone.
export function AppHeaderContext({ store, side, onChoose, onFollow, onToggleNavigation }) {
  const project = useStoreSelector(store, selectProject);
  const label = useStoreSelector(store, selectSwitchLabel);
  const show = <><SkipLink /><ShowNavigation store={store} onToggleNavigation={onToggleNavigation} /></>;
  return project ? (
    <>
      {show}
      <ProjectSwitch name={project.name} label={label} side={side} onChoose={onChoose} onFollow={onFollow} />
      <span className="app-head__project">
        <CurrentProjectIcon side={side} />
        <span className="app-head__project-name" title={project.name}>{project.name}</span>
        {project.state ? (
          <span className="app-head__project-state" data-state={project.state}>{project.label}</span>
        ) : null}
      </span>
      <OwnPm store={store} onChoose={onChoose} />
      <Sharing store={store} onChoose={onChoose} />
    </>
  ) : show;
}

// The whole header, for pages that do not ship its skeleton in their HTML.
export function AppHeader({ store, side, onChoose, onFollow, onToggleNavigation }) {
  const brand = useStoreSelector(store, selectBrand);
  return (
    <header className="app-head">
      <span className="app-head__brand">{brand}</span>
      <AppHeaderContext store={store} side={side} onChoose={onChoose} onFollow={onFollow} onToggleNavigation={onToggleNavigation} />
      <PageTitle store={store} />
      <div className="app-head__row">
        <AppHeaderNav store={store} onChoose={onChoose} />
      </div>
    </header>
  );
}

const selectConnection = state => state.footer.connection;
const selectConnected = state => state.footer.connected;
const selectUrl = state => state.footer.url;
const selectOpensTasks = state => state.footer.opensTasks;
const selectVersionTitle = state => state.footer.versionTitle;
const selectCounts = state => state.counts;

// The tasks of all projects by state, from the list that the navigation draws.
// Until it has arrived there is no number, never a zero.
function TaskCounts({ side, onOpen }) {
  const counts = useStoreSelector(side, selectCounts);
  if (!counts) return null;
  return (
    <button type="button" className="op-status-strip__tasks" data-foot-tasks aria-label={counts.label} title={counts.label} onClick={onOpen}>
      <FootCount kind="running" mark="running" label={say`Running`} count={counts.running} />
      <FootCount kind="waiting" mark="waiting" label={say`Needs you`} count={counts.waiting} alert={counts.waiting > 0} />
      <FootCount kind="error" mark="error" label={say`Error`} count={counts.error} alert={counts.error > 0} />
    </button>
  );
}

// The same bar on a page without a project: only what reaches that page.
export function AppFooter({ store, side, onChoose }) {
  const version = useStoreSelector(store, selectFooterVersion), versionTitle = useStoreSelector(store, selectVersionTitle);
  const connection = useStoreSelector(store, selectConnection), connected = useStoreSelector(store, selectConnected);
  const url = useStoreSelector(store, selectUrl), opensTasks = useStoreSelector(store, selectOpensTasks);
  return (
    <footer className="app-foot">
      <div className="op-status-strip" role="status" aria-label={say`Operator status strip`}>
        <ServerUrl url={url} />
        <span className="op-status-strip__space" />
        {opensTasks ? <TaskCounts side={side} onOpen={() => onChoose("tasksAtWork")} /> : null}
        <Connection connected={connected} label={connection} />
      </div>
      <div className="app-foot__info">
        {!version ? null : versionTitle
          ? <button type="button" className="app-foot__version" title={versionTitle} onClick={() => onChoose("updates")}>{version}</button>
          : <span className="app-foot__version">{version}</span>}
      </div>
    </footer>
  );
}
