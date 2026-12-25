import { useStoreSelector } from "../store/useStoreSelector.js";
import { OpenProjectPathForm } from "./OpenProjectPath.jsx";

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

// What a project's page shows while it has no project to show, and while its
// folder is not one gwt can work in.
export function ProjectEntry({ store, onChooseFolder, onClone, onOpen }) {
  const { shown, error, recent, choosing, setup } = useStoreSelector(store, selectState);
  const { title, copy } = SETUP[setup?.kind] ?? SETUP.other;
  return (
    <>
      <div className={`project-picker${shown ? " visible" : ""}`} id="project-picker">
        <div className="project-picker-card">
          <h2 className="project-picker-title">Open a project</h2>
          <p className="project-picker-copy">Restore previous work or choose a new folder.</p>
          <div className="project-picker-error" id="project-picker-error" role="alert" hidden={!error}>{error}</div>
          <button type="button" className="wizard-button primary" id="picker-open-project" aria-busy={choosing} onClick={onChooseFolder}>{choosing ? "Choosing folder…" : "Open Folder…"}</button>
          <button type="button" className="wizard-button" id="picker-clone-project" onClick={onClone}>Clone from GitHub…</button>
          <div className="picker-section-label">Recent</div>
          <div className="project-recent-list" id="recent-project-list"><Recent projects={recent} onOpen={onOpen} /></div>
          <OpenProjectPathForm onOpen={onOpen} />
        </div>
      </div>
      <div className={`project-onboarding${setup ? " visible" : ""}`} id="project-onboarding">
        <div className="project-onboarding-card">
          <h2 className="project-onboarding-title" id="project-onboarding-title">{title}</h2>
          <p className="project-onboarding-copy" id="project-onboarding-copy">{setup ? copy(setup.root) : ""}</p>
          <button type="button" className="wizard-button primary" id="onboarding-open-project" aria-busy={choosing} onClick={onChooseFolder}>{choosing ? "Choosing folder…" : "Open Another Project…"}</button>
          <OpenProjectPathForm onOpen={onOpen} />
        </div>
      </div>
    </>
  );
}
