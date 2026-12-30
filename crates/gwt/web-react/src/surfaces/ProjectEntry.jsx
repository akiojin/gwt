import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

function Recent({ projects, onOpen }) {
  if (!projects.length) return <div className="file-tree-empty workspace-empty-state">No recent projects</div>;
  return projects.map(({ title, kind, path }) => (
    // A long path is cut in the row, so all of it is in the tooltip.
    <button type="button" className="recent-project-row" key={path} title={`${kind} · ${path}`} onClick={() => onOpen(path)}>
      <span className="recent-project-title">{title}</span>
      <span className="recent-project-meta">{`${kind} · ${path}`}</span>
    </button>
  ));
}

const SETUP = {
  bare: { title: "Bare repository selected",
    copy: root => `No develop worktree was found for ${root}. Open a worktree folder or another project.` },
  other: { title: "Project setup required",
    copy: root => `${root} is not a Git workspace yet. Open another project or initialize this folder in your shell first.` },
};

// What a project's page shows while gwt opens its project, while it has none to
// show, and while its folder is not one gwt can work in. Folders and clones are chosen on the one
// screen that opens a project.
export function ProjectEntry({ store, onAdd, onOpen }) {
  const { shown, opening, error, recent, setup } = useStoreSelector(store, selectState);
  const { title, copy } = SETUP[setup?.kind] ?? SETUP.other;
  return (
    <>
      <div className={`project-picker${shown ? " visible" : ""}${opening ? " opening" : ""}`} id="project-picker">
        <div className="project-picker-card">
          <h2 className="project-picker-title">{opening ? "Opening this project…" : "This project is not open"}</h2>
          <p className="project-picker-copy" role="status">{opening
            ? "Right after gwt starts, this can take a minute."
            : "Open it from the list, or open another one."}</p>
          <div className="project-picker-error" id="project-picker-error" role="alert" hidden={!error}>{error}</div>
          {!opening && <>
            <div className="picker-section-label">Recent</div>
            <div className="project-recent-list" id="recent-project-list"><Recent projects={recent} onOpen={onOpen} /></div>
            <button type="button" className="wizard-button primary" id="picker-open-project" onClick={onAdd}>Open a project…</button>
          </>}
        </div>
      </div>
      <div className={`project-onboarding${setup ? " visible" : ""}`} id="project-onboarding">
        <div className="project-onboarding-card">
          <h2 className="project-onboarding-title" id="project-onboarding-title">{title}</h2>
          <p className="project-onboarding-copy" id="project-onboarding-copy">{setup ? copy(setup.root) : ""}</p>
          <button type="button" className="wizard-button primary" id="onboarding-open-project" onClick={onAdd}>Open another project…</button>
        </div>
      </div>
    </>
  );
}
