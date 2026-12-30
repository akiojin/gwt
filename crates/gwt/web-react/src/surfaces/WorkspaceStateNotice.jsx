import { useEffect, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateAndClock } from "../../../web/time-format.js";
import { say, said } from "../../../web/say.js";

const selectNotice = notice => notice;
const selectRepair = health => health?.record_repair ?? null;
const moment = unix => dateAndClock(unix * 1000);
const Press = ({ children, ...rest }) => <button type="button" className="wizard-button" {...rest}>{children}</button>;

function Notice({ notice, send }) {
  // gwt never goes back by itself: what it noted since the copy would be gone
  // without anybody knowing.
  const [asking, setAsking] = useState(false);
  if (asking && notice.copy_from) return (
    <div className="workspace-state-notice" role="alert">
      <div>
        <b>{say`Go back to the copy made ${moment(notice.copy_from)}?`}</b>
        <p>{say`What gwt noted about this project after that will be missing. The record it cannot read is kept next to the copy.`}</p>
      </div>
      <Press onClick={() => setAsking(false)}>{say`Not now`}</Press>
      <Press autoFocus onClick={() => { setAsking(false); send({ kind: "restore_workspace_state_copy", copy_from: notice.copy_from }); }}>{say`Go back`}</Press>
    </div>
  );
  return (
    <div className="workspace-state-notice" role="alert">
      <div>
        <b>{say`gwt could not read its record of this project`}</b>
        <p>{notice.restore_problem ? say`Going back to the copy did not work: ${said(notice.restore_problem)}`
          : say`Tasks and agents may be missing here until it can. Your code and what is on GitHub are not affected.`}</p>
        <details><summary>{say`What went wrong`}</summary><p>{said(notice.message)}</p><code>{notice.path}</code></details>
      </div>
      <Press onClick={() => send({ kind: "retry_workspace_state_load" })}>{say`Try again`}</Press>
      {notice.copy_from && <Press onClick={() => setAsking(true)}>{say`Go back to a copy…`}</Press>}
    </div>
  );
}

function Folder({ folder, note, busy, onUse }) {
  return (
    <li>
      <Press disabled={busy} aria-label={say`Use this folder: ${folder.path}`} onClick={onUse}>{say`Use this folder`}</Press>
      <code>{folder.path}</code>
      <span>{note} {folder.found ? say`This project's Git repository is here.` : say`This project's Git repository is not here now.`}</span>
    </li>
  );
}

// gwt refuses a record that something else changed, so nothing runs in the
// project. It never chooses by itself: only a person knows which side is right.
function RecordRepair({ repair, send }) {
  const [busy, setBusy] = useState(false);
  // An answer that did not work brings the same offer again.
  useEffect(() => setBusy(false), [repair]);
  const keep = side => { if (send({ kind: "repair_project_record", id: repair.id, keep: side }) !== "unavailable") setBusy(true); };
  const { folders, recorded } = repair;
  const changed = repair.changed_at ? dateAndClock(repair.changed_at) : "";
  if (!folders) return (
    <div className="workspace-state-notice" role="alert" data-record-repair="">
      <div>
        <b>{say`gwt's file for this project was changed outside gwt`}</b>
        <p>{changed ? say`It was changed on ${changed}, and nothing starts here until you restore it.` : say`It was changed, and nothing starts here until you restore it.`}{" "}
          {say`gwt goes back to what it saved itself. The changed version is kept beside it, and your code is not touched.`}</p>
        {recorded && !recorded.found ? <p>{say`What gwt saved says that the project is in ${<code key="path">{recorded.path}</code>}. Its Git repository is not there any more.`}</p> : null}
      </div>
      <Press disabled={busy} onClick={() => keep("recorded")}>{say`Restore what gwt saved`}</Press>
    </div>
  );
  return (
    <div className="workspace-state-notice" role="alert" data-record-repair="">
      <div>
        <b>{say`Which folder does this project work in?`}</b>
        <p>{say`gwt found two folders for this project, so nothing starts here until you choose. gwt then works in that folder. Nothing in the other one is changed or deleted, and both versions of gwt's file are kept.`}</p>
        <ul className="workspace-state-notice__folders">
          <Folder folder={folders.changed} note={changed ? say`Set outside gwt on ${changed}.` : say`Set outside gwt.`} busy={busy} onUse={() => keep("changed")} />
          <Folder folder={folders.recorded} note={say`gwt worked here before.`} busy={busy} onUse={() => keep("recorded")} />
        </ul>
      </div>
    </div>
  );
}

// Persistent project-state load diagnostics, cleared only after a successful
// retry. A refused record comes first: nothing else works until it is right.
export function WorkspaceStateNotice({ store, health, send }) {
  const notice = useStoreSelector(store, selectNotice, { frame: true });
  const repair = useStoreSelector(health, selectRepair, { frame: true });
  if (repair) return <RecordRepair key={repair.id} repair={repair} send={send} />;
  return notice ? <Notice notice={notice} send={send} /> : null;
}
