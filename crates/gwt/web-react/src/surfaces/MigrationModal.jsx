import { useState } from "react";
import { useModalDialog } from "../hosts/useModalDialog.js";
import { Sheet } from "./Sheet.jsx";
import { say, said } from "../../../web/say.js";

const PHASE_LABELS = {
  confirm: say`Getting ready`,
  validate: say`Checking the folder`,
  backup: say`Saving a copy`,
  bareify: say`Moving Git's records`,
  worktrees: say`Making a folder for each branch`,
  submodules: say`Setting up the submodules again`,
  tracking: say`Connecting the branches to the remote again`,
  cleanup: say`Cleaning up`,
  done: say`Done`,
  error: say`Changing the layout`,
  rolled_back: say`Putting everything back`,
};

function describePhase(phase) {
  if (!phase) return PHASE_LABELS.confirm;
  return PHASE_LABELS[phase] || phase;
}

function describeRecovery(recovery) {
  switch (recovery) {
    case "untouched":
      return say`Nothing changed in the folder.`;
    case "rolled_back":
      return say`Everything was put back as it was.`;
    default:
      return "";
  }
}

const Secondary = ({ onClick, children }) => <button type="button" className="wizard-button" onClick={onClick}>{children}</button>;
const Primary = ({ onClick, children }) => <button type="button" className="wizard-button primary" onClick={onClick}>{children}</button>;

// A change that did not end: gwt stopped in the middle, a step failed, or it
// was put back (SPEC-1934 FR-057 / FR-065). Nothing here removes a file.
function Stopped({ m, onMigrate, onLeave }) {
  const [leaving, setLeaving] = useState(false);
  const known = m.recovery === "interrupted" || m.recovery === "partial";
  if (leaving) return <Sheet title={say`Leave the folder as it is now?`} actions={<>
      <Secondary onClick={() => setLeaving(false)}>{say`Back`}</Secondary>
      <Secondary onClick={() => onMigrate("keep")}>{say`Leave it as it is`}</Secondary>
    </>}>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">{say`Some of your files may be only in the copy, and gwt will no longer offer to put them back. The copy is not deleted: it stays in this folder as .gwt-migration-set-aside with the time.`}</p>
  </Sheet>;
  if (known || m.recovery === "by_hand") return <Sheet title={m.recovery === "partial" ? say`The folder could not be put back` : say`gwt stopped while it changed this folder`} actions={<>
      <Secondary onClick={onLeave}>{say`Not now`}</Secondary>
      <Secondary onClick={() => setLeaving(true)}>{say`Leave as it is…`}</Secondary>
      {known && <Secondary onClick={() => onMigrate()}>{say`Continue`}</Secondary>}
      {known && <Primary onClick={() => onMigrate("restore")}>{say`Put everything back`}</Primary>}
    </>}>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">{known
      ? say`Your files are safe, but some are in a hidden folder right now. Nothing starts in this project until they are back.`
      : say`Your files are safe in the folder below, but gwt cannot tell where all of them belong. Move them back yourself, then leave the folder as it is.`}</p>
    {m.recovery !== "interrupted" && m.message && <div className="migration-modal-error-message">{said(m.message)}</div>}
    {known && <ul className="migration-modal-details">
      <li>{say`“Put everything back” makes the folder what it was before the change.`}</li>
      <li>{say`“Continue” does that first, and then changes the layout from the start.`}</li>
      <li>{say`What is in the folder now moves to .gwt-migration-set-aside with the time. No file is deleted.`}</li>
    </ul>}
  </Sheet>;
  const settled = m.phase === "rolled_back";
  const recovery = describeRecovery(m.recovery);
  return <Sheet title={!settled ? say`The layout could not change` : m.recovery === "rolled_back" ? say`Everything is back as it was` : say`The folder stays as it is`} actions={<>
      <Secondary onClick={onLeave}>{say`Not now`}</Secondary>
      <Primary onClick={() => onMigrate()}>{settled ? say`Change the layout` : say`Try again`}</Primary>
    </>}>
    {settled ? <>
      <div className="migration-modal-subtitle">{m.projectRoot}</div>
      <p className="migration-modal-body">{m.recovery === "rolled_back" ? say`What was in the folder until now is kept here:` : say`The copy is kept here:`}</p>
    </> : <div className="migration-modal-subtitle">{say`While: ${describePhase(m.phase)}`}</div>}
    <div className="migration-modal-error-message">{said(m.message)}</div>
    {!settled && recovery && <div className="migration-modal-recovery">{recovery}</div>}
  </Sheet>;
}

// The shell publishes immutable snapshots, coalescing only progress frames.
// The unlock command as a person can paste it into a terminal in the project.
const unlockCommand = path => `git worktree unlock "${path.replaceAll(/["\\$`]/g, "\\$&")}"`;

export function MigrationModal({ model: m, modalEl, dialogEl, onMigrate, onLeave }) {
  useModalDialog(modalEl, dialogEl, m);
  if (!m?.open) return null;
  if (m.stage === "running") return <Sheet title={m.phase === "rolled_back" ? say`Putting everything back` : say`Changing how the folder is laid out`}>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <div className="migration-modal-phase-label" id="migration-modal-phase-label">{describePhase(m.phase)}</div>
    <progress className="migration-modal-progress" max={100} value={Number.isFinite(m.percent) ? m.percent : 0}
      aria-labelledby="migration-modal-phase-label" />
    <div className="migration-modal-hint">{say`Keep gwt open. The copy in .gwt-migration-backup/ stays until this is done.`}</div>
  </Sheet>;
  if (m.stage === "error") return <Stopped key={`${m.recovery} ${m.phase}`} m={m} onMigrate={onMigrate} onLeave={onLeave} />;

  // SPEC-1934 FR-032 / FR-064: nothing goes on without the change. "Not now"
  // only leaves the project's page, and the next visit asks again.
  const locked = m.lockedWorktrees || [];
  return <Sheet title={say`Change how this folder is laid out`} actions={<>
      <button type="button" className="wizard-button" onClick={onLeave}>{say`Not now`}</button>
      <button type="button" className="wizard-button primary" disabled={locked.length > 0} onClick={() => onMigrate()}>{say`Change the layout`}</button>
    </>}>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">{say`Each agent works in a folder of its own, so that agents do not change each other's files. For that, gwt moves Git's records into one folder in here, and the files of each branch into a folder named after the branch.`}</p>
    {(m.branch || m.hasDirty || m.hasSubmodules) && <ul className="migration-modal-details">
      {m.branch && <li>{say`Your files move into the folder “${m.branch}”. Open that one in your editor afterwards.`}</li>}
      {m.hasDirty && <li>{say`Changes that are not committed are kept as they are.`}</li>}
      {m.hasSubmodules && <li>{say`The submodules are set up again after the change.`}</li>}
    </ul>}
    {locked.length > 0 && <section className="migration-modal-locked" aria-label={say`Locked work folders`}>
      <p className="blocked">{locked.length === 1
        ? say`Git has locked a work folder. The layout cannot change until it is unlocked.`
        : say`Git has locked ${locked.length} work folders. The layout cannot change until they are unlocked.`}</p>
      <p>{locked.length === 1
        ? say`Run this command in a terminal in the project folder, then reload this page.`
        : say`Run these commands in a terminal in the project folder, then reload this page.`}</p>
      <pre>{locked.map(unlockCommand).join("\n")}</pre>
    </section>}
    <p className="migration-modal-hint">{say`gwt first saves a full copy in .gwt-migration-backup/, and puts everything back by itself if a step fails. Until the layout changes, no agent starts in this project.`}</p>
  </Sheet>;
}
