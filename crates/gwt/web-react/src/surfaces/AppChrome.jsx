import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { ThemeToggle } from "./ThemeToggle.jsx";

// The frame every page shares (Issue #7740, SPEC #7007 F-1): the header, the
// navigation on the left, the tabs of a phone, and the footer.
// The store carries the entries the host derived from its one destination
// definition; nothing about a destination is decided here. An entry with a
// `reason` cannot be chosen: it stays in place and shows that reason.
const selectModel = state => state;
const selectFooterVersion = state => state.footer.version;
const selectFooterPm = state => state.footer.pm;

// One line icon for each screen, drawn with the text's colour.
const ICONS = {
  home: ["M3 11l9-8 9 8", "M5 9.5V21h14V9.5", "M10 21v-6h4v6"],
  decisions: ["M22 12h-6l-2 3h-4l-2-3H2", "M5.5 5h13L22 12v6a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-6z"],
  notifications: ["M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9", "M13.7 21a2 2 0 0 1-3.4 0"],
  themes: ["M4 6h16", "M8 12h12", "M8 18h12", "M4 12v6"],
  issues: ["M3 4h5v16H3z", "M9.5 4h5v11h-5z", "M16 4h5v8h-5z"],
  works: ["M22 12h-4l-3 8L9 4l-3 8H2"],
  board: ["M4 5h16v11H9l-5 4z"],
  specs: ["M8 5H5v16h14V5h-3", "M8 3h8v4H8z", "M9 12h6", "M9 16h6"],
  index: ["M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14z", "M20 20l-4-4"],
  projects: ["M3 6h6l2 2h10v11H3z"],
  environments: ["M4 4h16v7H4z", "M4 13h16v7H4z", "M8 7.5h.01", "M8 16.5h.01"],
  agents: ["M12 4a4 4 0 1 0 0 8 4 4 0 0 0 0-8z", "M4 21c0-4 4-6 8-6s8 2 8 6"],
  updates: ["M20 11a8 8 0 1 0-2.3 5.7", "M20 5v6h-6"],
  bug: ["M8 9a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0z", "M9.5 5.5L8 3", "M14.5 5.5L16 3", "M8 12H4", "M20 12h-4", "M8 8L5 6.5", "M16 8l3-1.5", "M8 16l-3 1.5", "M16 16l3 1.5"],
  settings: ["M4 8h16", "M4 16h16", "M14 6v4", "M9 14v4"],
  more: ["M4 4h6v6H4z", "M14 4h6v6h-6z", "M4 14h6v6H4z", "M14 14h6v6h-6z"],
};

function Entry({ entry, onActivate }) {
  const expanded = entry.expanded;
  const icon = entry.avatar || entry.place === "head" ? null : ICONS[entry.icon];
  return (
    <button
      type="button"
      className="app-head__item"
      id={entry.elementId}
      data-destination={entry.id}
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
        <span className="app-head__count" data-unknown={entry.unknown} hidden={!entry.count}>{entry.count}</span>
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

// The header's own entries. A project page also ships the skeleton of its
// navigation and tabs, whose shared entries are drawn into `hosts`.
export function AppHeaderNav({ store, onChoose, hosts: { head, ...hosts } = {} }) {
  const { model, draw, popover } = useEntries(store, onChoose);
  return (
    <>
      <nav className="app-head__nav" aria-label={model.navLabel}>{draw("head")}</nav>
      {head ? createPortal(<SideHead model={model} />, head) : null}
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
      {model.device ? <span className="app-head__device" title="This machine">{model.device}</span> : null}
    </>
  );
}

// The navigation of a page without a project's own rail.
export function AppSide({ store, onChoose, theme }) {
  const { model, draw, popover } = useEntries(store, onChoose);
  return (
    <aside className="workspace-tools" id="workspace-tools" aria-label={model.sideLabel}>
      <div className="app-side__head"><SideHead model={model} /></div>
      <nav className="op-rail__group op-rail__group--surfaces app-side__main" aria-label={model.sideLabel}>
        {draw("main", "project")}
      </nav>
      <div className="app-tools op-rail__group" role="group" aria-label={model.machineLabel}>
        <span className="app-tools__label">{model.machineLabel}</span>
        {draw("machine", "page-machine")}
      </div>
      <div className="app-side__pm">
        {draw("pm")}
        {theme ? <ThemeToggle store={theme.store} onSelect={theme.onSelect} /> : null}
      </div>
      {popover}
    </aside>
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
