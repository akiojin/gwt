import { say, said } from "../../../web/say.js";

// What a project address that matches no project shows. The server's own
// response for `/p/<invalid>` says the same. A project that gwt knows but
// could not open says what happened to its folder and what to do next.
const REASONS = {
  gone: {
    copy: say`Its folder was moved, renamed or deleted.`,
    next: say`If you moved or renamed it, open it from where it is now. gwt deleted nothing.`,
  },
  no_repository: {
    copy: say`Its folder is there, but the project's Git repository is not in it any more.`,
    next: say`If you moved the project, open it from where it is now. gwt deleted nothing.`,
  },
  unreachable: {
    copy: say`The disk or network drive that holds its folder does not seem to be connected.`,
    next: say`Connect it, then look again. If the folder is somewhere else now, open it from there.`,
  },
  no_access: {
    copy: say`This computer does not let gwt read its folder.`,
    next: say`Allow gwt to read it, then look again.`,
  },
  failed: {
    copy: say`Its folder is there, but gwt could not open it.`,
    next: say`Once that is fixed, look again.`,
  },
  superseded: {
    copy: say`gwt was asked to open another project before this one was ready.`,
    next: say`Look again to open it now.`,
  },
};

function ProjectFolder({ folder, projectsHref, openHref, onRetry }) {
  const { copy, next } = REASONS[folder.state] || REASONS.failed;
  const gone = folder.state === "gone" || folder.state === "no_repository";
  const retry = <button type="button" key="retry" className={`wizard-button${gone ? "" : " primary"}`} data-route-retry="" onClick={onRetry}>{say`Look again`}</button>;
  const open = <a key="open" className={`wizard-button${gone ? " primary" : ""}`} data-route-open="" href={openHref}>{say`Open its folder…`}</a>;
  return <main className="route-not-found" data-route-not-found="" data-folder-state={folder.state}>
    <h1 className="route-not-found__title">{say`${folder.title} did not open`}</h1>
    {folder.state === "superseded" ? <p className="route-not-found__copy">{copy}</p> : <>
      <p className="route-not-found__copy">{copy} {say`gwt looked here:`}</p>
      <p className="route-not-found__path">{folder.path}</p>
    </>}
    {folder.detail ? <p className="route-not-found__copy" data-folder-detail="">{say`What went wrong: ${said(folder.detail)}`}</p> : null}
    <p className="route-not-found__copy">{next}</p>
    <div className="route-not-found__actions">
      {gone ? [open, retry] : folder.state === "unreachable" ? [retry, open] : retry}
      <a className="wizard-button" href={projectsHref}>{say`Go to Projects`}</a>
    </div>
  </main>;
}

// The names are those of the navigation (gui-full-refresh FR-009).
export function RouteNotFound({ homeHref, chooseHref, folder = null, ...ways }) {
  if (folder) return <ProjectFolder folder={folder} {...ways} />;
  return <main className="route-not-found" data-route-not-found="">
    <h1 className="route-not-found__title">{say`Project not found`}</h1>
    <p className="route-not-found__copy">{say`This link does not lead to a project that is open here or was open lately. The project may be on another computer.`}</p>
    <div className="route-not-found__actions">
      <a className="wizard-button primary" href={ways.projectsHref}>{say`Go to Projects`}</a>
      <a className="wizard-button" href={chooseHref}>{say`Open a project…`}</a>
      <a className="wizard-button" href={homeHref}>{say`Go to Home`}</a>
    </div>
  </main>;
}
