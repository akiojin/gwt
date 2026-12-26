import { useState } from "react";
import { useModalDialog } from "../hosts/useModalDialog.js";

const PHASE_LABELS = {
  confirm: "Getting ready",
  validate: "Checking the folder",
  backup: "Saving a copy",
  bareify: "Moving Git's records",
  worktrees: "Making a folder for each branch",
  submodules: "Setting up the submodules again",
  tracking: "Connecting the branches to the remote again",
  cleanup: "Cleaning up",
  done: "Done",
  error: "Changing the layout",
  rolled_back: "Putting everything back",
};

function describePhase(phase) {
  if (!phase) return PHASE_LABELS.confirm;
  return PHASE_LABELS[phase] || phase;
}

function describeRecovery(recovery) {
  switch (recovery) {
    case "untouched":
      return "Nothing changed in the folder.";
    case "rolled_back":
      return "Everything was put back as it was.";
    default:
      return "";
  }
}

const Actions = ({ children }) => <div className="modal-footer">{children}</div>;
const Secondary = ({ onClick, children }) => <button type="button" className="wizard-button" onClick={onClick}>{children}</button>;
const Primary = ({ onClick, children }) => <button type="button" className="wizard-button primary" onClick={onClick}>{children}</button>;

// A change that did not end: gwt stopped in the middle, a step failed, or it
// was put back (SPEC-1934 FR-057 / FR-065). Nothing here removes a file.
function Stopped({ m, onMigrate, onLeave }) {
  const [leaving, setLeaving] = useState(false);
  const known = m.recovery === "interrupted" || m.recovery === "partial";
  if (leaving) return <>
    <h2>Leave the folder as it is now?</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">Some of your files may be only in the copy, and gwt will no longer offer to put them back. The copy is not deleted: it stays in this folder as .gwt-migration-set-aside with the time.</p>
    <Actions>
      <Secondary onClick={() => setLeaving(false)}>Back</Secondary>
      <Secondary onClick={() => onMigrate("keep")}>Leave it as it is</Secondary>
    </Actions>
  </>;
  if (known || m.recovery === "by_hand") return <>
    <h2>{m.recovery === "partial" ? "The folder could not be put back" : "gwt stopped while it changed this folder"}</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">{known
      ? "Your files are safe, but some are in a hidden folder right now. Nothing starts in this project until they are back."
      : "Your files are safe in the folder below, but gwt cannot tell where all of them belong. Move them back yourself, then leave the folder as it is."}</p>
    {m.recovery !== "interrupted" && m.message && <div className="migration-modal-error-message">{m.message}</div>}
    {known && <ul className="migration-modal-details">
      <li>“Put everything back” makes the folder what it was before the change.</li>
      <li>“Continue” does that first, and then changes the layout from the start.</li>
      <li>What is in the folder now moves to .gwt-migration-set-aside with the time. No file is deleted.</li>
    </ul>}
    <Actions>
      <Secondary onClick={onLeave}>Not now</Secondary>
      <Secondary onClick={() => setLeaving(true)}>Leave as it is…</Secondary>
      {known && <Secondary onClick={() => onMigrate()}>Continue</Secondary>}
      {known && <Primary onClick={() => onMigrate("restore")}>Put everything back</Primary>}
    </Actions>
  </>;
  const settled = m.phase === "rolled_back";
  const recovery = describeRecovery(m.recovery);
  return <>
    <h2>{!settled ? "The layout could not change" : m.recovery === "rolled_back" ? "Everything is back as it was" : "The folder stays as it is"}</h2>
    {settled ? <>
      <div className="migration-modal-subtitle">{m.projectRoot}</div>
      <p className="migration-modal-body">{m.recovery === "rolled_back" ? "What was in the folder until now is kept here:" : "The copy is kept here:"}</p>
    </> : <div className="migration-modal-subtitle">While: {describePhase(m.phase)}</div>}
    <div className="migration-modal-error-message">{m.message}</div>
    {!settled && recovery && <div className="migration-modal-recovery">{recovery}</div>}
    <Actions>
      <Secondary onClick={onLeave}>Not now</Secondary>
      <Primary onClick={() => onMigrate()}>{settled ? "Change the layout" : "Try again"}</Primary>
    </Actions>
  </>;
}

// The shell publishes immutable snapshots, coalescing only progress frames.
// The unlock command as a person can paste it into a terminal in the project.
const unlockCommand = path => `git worktree unlock "${path.replaceAll(/["\\$`]/g, "\\$&")}"`;

export function MigrationModal({ model: m, modalEl, dialogEl, onMigrate, onLeave }) {
  useModalDialog(modalEl, dialogEl, m);
  if (!m?.open) return null;
  if (m.stage === "running") return <>
    <h2>{m.phase === "rolled_back" ? "Putting everything back" : "Changing how the folder is laid out"}</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <div className="migration-modal-phase-label" id="migration-modal-phase-label">{describePhase(m.phase)}</div>
    <progress className="migration-modal-progress" max={100} value={Number.isFinite(m.percent) ? m.percent : 0}
      aria-labelledby="migration-modal-phase-label" />
    <div className="migration-modal-hint">Keep gwt open. The copy in .gwt-migration-backup/ stays until this is done.</div>
  </>;
  if (m.stage === "error") return <Stopped key={`${m.recovery} ${m.phase}`} m={m} onMigrate={onMigrate} onLeave={onLeave} />;

  // SPEC-1934 FR-032 / FR-064: nothing goes on without the change. "Not now"
  // only leaves the project's page, and the next visit asks again.
  const locked = m.lockedWorktrees || [];
  return <>
    <h2>Change how this folder is laid out</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">Each agent works in a folder of its own, so that agents do not change each other's files. For that, gwt moves Git's records into one folder in here, and the files of each branch into a folder named after the branch.</p>
    {(m.branch || m.hasDirty || m.hasSubmodules) && <ul className="migration-modal-details">
      {m.branch && <li>Your files move into the folder “{m.branch}”. Open that one in your editor afterwards.</li>}
      {m.hasDirty && <li>Changes that are not committed are kept as they are.</li>}
      {m.hasSubmodules && <li>The submodules are set up again after the change.</li>}
    </ul>}
    {locked.length > 0 && <section className="migration-modal-locked" aria-label="Locked work folders">
      <p className="blocked">Git has locked {locked.length === 1 ? "a work folder" : `${locked.length} work folders`}. The layout cannot change until {locked.length === 1 ? "it is" : "they are"} unlocked.</p>
      <p>Run {locked.length === 1 ? "this command" : "these commands"} in a terminal in the project folder, then reload this page.</p>
      <pre>{locked.map(unlockCommand).join("\n")}</pre>
    </section>}
    <p className="migration-modal-hint">gwt first saves a full copy in .gwt-migration-backup/, and puts everything back by itself if a step fails. Until the layout changes, no agent starts in this project.</p>
    <div className="modal-footer">
      <button type="button" className="wizard-button" onClick={onLeave}>Not now</button>
      <button type="button" className="wizard-button primary" disabled={locked.length > 0} onClick={() => onMigrate()}>Change the layout</button>
    </div>
  </>;
}
