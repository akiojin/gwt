import { useStoreSelector } from "../store/useStoreSelector.js";

const selectNotice = notice => notice;

// Persistent project-state load diagnostics, cleared only after a successful retry.
export function WorkspaceStateNotice({ store, send }) {
  const notice = useStoreSelector(store, selectNotice, { frame: true });
  if (!notice) return null;
  return (
    <div className="workspace-state-notice" role="alert">
      <div>
        <b>gwt could not read its record of this project</b>
        <p>Tasks and agents may be missing here until it can. Your code and what is on GitHub are not affected.</p>
        <details><summary>What went wrong</summary><p>{notice.message}</p><code>{notice.path}</code></details>
      </div>
      <button type="button" className="wizard-button" onClick={() => send({ kind: "retry_workspace_state_load" })}>Try again</button>
    </div>
  );
}
