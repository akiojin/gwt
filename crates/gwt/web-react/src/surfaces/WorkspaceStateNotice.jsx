import { useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectNotice = notice => notice;
const moment = unix => new Date(unix * 1000)
  .toLocaleString("en-US", { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
const Press = ({ children, ...rest }) => <button type="button" className="wizard-button" {...rest}>{children}</button>;

function Notice({ notice, send }) {
  // gwt never goes back by itself: what it noted since the copy would be gone
  // without anybody knowing.
  const [asking, setAsking] = useState(false);
  if (asking && notice.copy_from) return (
    <div className="workspace-state-notice" role="alert">
      <div>
        <b>Go back to the copy made {moment(notice.copy_from)}?</b>
        <p>What gwt noted about this project after that will be missing. The record it cannot read is kept next to the copy.</p>
      </div>
      <Press onClick={() => setAsking(false)}>Not now</Press>
      <Press autoFocus onClick={() => { setAsking(false); send({ kind: "restore_workspace_state_copy", copy_from: notice.copy_from }); }}>Go back</Press>
    </div>
  );
  return (
    <div className="workspace-state-notice" role="alert">
      <div>
        <b>gwt could not read its record of this project</b>
        <p>{notice.restore_problem ? `Going back to the copy did not work: ${notice.restore_problem}`
          : "Tasks and agents may be missing here until it can. Your code and what is on GitHub are not affected."}</p>
        <details><summary>What went wrong</summary><p>{notice.message}</p><code>{notice.path}</code></details>
      </div>
      <Press onClick={() => send({ kind: "retry_workspace_state_load" })}>Try again</Press>
      {notice.copy_from && <Press onClick={() => setAsking(true)}>Go back to a copy…</Press>}
    </div>
  );
}

// Persistent project-state load diagnostics, cleared only after a successful retry.
export function WorkspaceStateNotice({ store, send }) {
  const notice = useStoreSelector(store, selectNotice, { frame: true });
  return notice ? <Notice notice={notice} send={send} /> : null;
}
