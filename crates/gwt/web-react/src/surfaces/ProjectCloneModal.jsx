import { useModalDialog } from "../hosts/useModalDialog.js";

function Field({ name, label, value, placeholder, onEdit }) {
  return <label className="clone-project-field">
    <span className="clone-project-field-label">{label}</span>
    <input id={`clone-project-${name}-input`} type="text" spellCheck={false}
      value={value ?? ""} placeholder={placeholder} onInput={event => onEdit(event.currentTarget.value)} />
  </label>;
}

function Results({ state, onSelect }) {
  const repositories = Array.isArray(state.repositories) ? state.repositories : [];
  return <div className="clone-project-results">
    {state.searching || !repositories.length
      ? <div className="clone-project-empty">{state.searching ? "Searching repositories..." : "No repositories selected"}</div>
      : repositories.map(repo => <button type="button" key={repo.url || repo.full_name}
          className={repo.url && repo.url === state.selectedRepositoryUrl ? "clone-project-result selected" : "clone-project-result"}
          data-clone-repository-url={repo.url || ""} onClick={() => onSelect(repo.url || "")}>
          <span className="clone-project-result-title">{repo.full_name || repo.url}</span>
          <span className="clone-project-result-description">{repo.description || "No description"}</span>
          <span className="clone-project-result-meta">{[
            repo.visibility, repo.default_branch && `default: ${repo.default_branch}`, repo.updated_at,
          ].filter(Boolean).join(" | ")}</span>
        </button>)}
  </div>;
}

export function ProjectCloneModal({
  modalEl, dialogEl, state: s, createTrap, onClose, onModeChange, onUrlChange,
  onParentSelect, onParentChange, onSearchQueryChange, onSearch, onRepositorySelect, onClone,
}) {
  useModalDialog(modalEl, dialogEl, {
    open: s?.open, stage: s?.open && (s.cloning || s.searching) ? "running" : "idle",
  }, createTrap);
  if (!s?.open) return null;
  const search = s.mode === "search";
  const url = search ? s.selectedRepositoryUrl : s.url;
  return <>
    <div className="modal-header clone-project-header">
      <div>
        <h2 id="clone-project-modal-title">Clone Project</h2>
        <p className="clone-project-subtitle">Create a new gwt project from a GitHub repository.</p>
      </div>
      <button type="button" className="text-button" onClick={onClose} disabled={s.cloning}>Close</button>
    </div>
    <div className="modal-body clone-project-body">
      <div className="clone-project-mode-row">
        {["url", "search"].map(mode => <button type="button" key={mode} data-clone-mode={mode}
          className="clone-project-mode-button" aria-pressed={s.mode === mode} disabled={s.cloning}
          onClick={() => onModeChange(mode)}>{mode === "url" ? "URL" : "Search"}</button>)}
      </div>
      {search ? <>
        <div className="clone-project-search-row">
          <Field name="search" label="Repository search" value={s.query}
            placeholder="owner/name or keywords" onEdit={onSearchQueryChange} />
          <button type="button" className="wizard-button" onClick={onSearch}
            disabled={s.searching || s.cloning || !s.query?.trim()}>{s.searching ? "Searching..." : "Search"}</button>
        </div>
        <Results state={s} onSelect={onRepositorySelect} />
      </> : <Field name="url" label="Repository URL" value={s.url}
        placeholder="https://github.com/owner/repo.git or git@github.com:owner/repo.git" onEdit={onUrlChange} />}
      <div className="clone-project-destination">
        <Field name="parent" label="Destination parent" value={s.parentPath}
          placeholder="Full destination folder path" onEdit={onParentChange} />
        <button type="button" id="clone-project-parent-button" className="wizard-button"
          onClick={onParentSelect} disabled={s.cloning}>{s.pickerPending ? "Choosing folder…" : "Choose Folder..."}</button>
      </div>
      {s.pickerMessage && <p className="clone-project-progress">{s.pickerMessage}</p>}
      {s.progress && <div className="clone-project-progress">{s.progress}</div>}
      {s.error && <div className="clone-project-error">{s.error}</div>}
      {s.existingProjectUrl && <a href={s.existingProjectUrl} target="_blank" rel="noopener">Open existing project</a>}
    </div>
    <div className="modal-footer clone-project-footer">
      <button type="button" className="text-button" onClick={onClose} disabled={s.cloning}>Cancel</button>
      <button type="button" className="wizard-button primary" id="clone-project-start" onClick={onClone}
        disabled={s.cloning || !url?.trim() || !s.parentPath?.trim()}>{s.cloning ? "Cloning..." : "Clone"}</button>
    </div>
  </>;
}
