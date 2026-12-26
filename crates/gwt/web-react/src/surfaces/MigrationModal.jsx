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
    case "partial":
      return "Some of it could not be put back. Look at the copy in .gwt-migration-backup/ before you go on.";
    default:
      return "";
  }
}

// The shell publishes immutable snapshots, coalescing only progress frames.
// The unlock command as a person can paste it into a terminal in the project.
const unlockCommand = path => `git worktree unlock "${path.replaceAll(/["\\$`]/g, "\\$&")}"`;

export function MigrationModal({ model: m, modalEl, dialogEl, onMigrate, onLeave, onClose }) {
  useModalDialog(modalEl, dialogEl, m);
  if (!m?.open) return null;
  if (m.stage === "running") return <>
    <h2>Changing how the folder is laid out</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <div className="migration-modal-phase-label" id="migration-modal-phase-label">{describePhase(m.phase)}</div>
    <progress className="migration-modal-progress" max={100} value={Number.isFinite(m.percent) ? m.percent : 0}
      aria-labelledby="migration-modal-phase-label" />
    <div className="migration-modal-hint">Keep gwt open. The copy in .gwt-migration-backup/ stays until this is done.</div>
  </>;
  if (m.stage === "error") {
    const recovery = describeRecovery(m.recovery);
    return <>
      <h2>The layout could not change</h2>
      <div className="migration-modal-subtitle">While: {describePhase(m.phase)}</div>
      <div className="migration-modal-error-message">{m.message}</div>
      {recovery && <div className="migration-modal-recovery">{recovery}</div>}
      <div className="modal-footer">
        <button type="button" className="wizard-button primary" onClick={onClose}>Close</button>
      </div>
    </>;
  }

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
      <button type="button" className="wizard-button primary" disabled={locked.length > 0} onClick={onMigrate}>Change the layout</button>
    </div>
  </>;
}
