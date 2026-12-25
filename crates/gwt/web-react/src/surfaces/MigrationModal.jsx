import { useModalDialog } from "../hosts/useModalDialog.js";

const PHASE_LABELS = {
  confirm: "Preparing",
  validate: "Validating workspace",
  backup: "Creating backup",
  bareify: "Building bare repository",
  worktrees: "Setting up worktrees",
  submodules: "Restoring submodules",
  tracking: "Restoring upstream tracking",
  cleanup: "Cleaning up",
  done: "Done",
  error: "Error",
  rolled_back: "Rolled back",
};

function describePhase(phase) {
  if (!phase) return PHASE_LABELS.confirm;
  return PHASE_LABELS[phase] || phase;
}

function describeRecovery(recovery) {
  switch (recovery) {
    case "untouched":
      return "No changes were made to your repository.";
    case "rolled_back":
      return "All partial changes were rolled back. The original layout was restored.";
    case "partial":
      return "Some changes could not be rolled back automatically. Inspect the migration backup directory before continuing.";
    default:
      return "";
  }
}

// The shell publishes immutable snapshots, coalescing only progress frames.
// The unlock command as a person can paste it into a terminal in the project.
const unlockCommand = path => `git worktree unlock "${path.replaceAll(/["\\$`]/g, "\\$&")}"`;

export function MigrationModal({ model: m, modalEl, dialogEl, onMigrate, onClose }) {
  useModalDialog(modalEl, dialogEl, m);
  if (!m?.open) return null;
  if (m.stage === "running") return <>
    <h2>Migrating repository</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <div className="migration-modal-phase-label" id="migration-modal-phase-label">{describePhase(m.phase)}</div>
    <progress className="migration-modal-progress" max={100} value={Number.isFinite(m.percent) ? m.percent : 0}
      aria-labelledby="migration-modal-phase-label" />
    <div className="migration-modal-hint">A backup is being kept under .gwt-migration-backup/ until the run succeeds.</div>
  </>;
  if (m.stage === "error") {
    const recovery = describeRecovery(m.recovery);
    return <>
      <h2>Migration failed</h2>
      <div className="migration-modal-subtitle">Phase: {describePhase(m.phase)}</div>
      <div className="migration-modal-error-message">{m.message}</div>
      {recovery && <div className="migration-modal-recovery">{recovery}</div>}
      <div className="modal-footer">
        <button type="button" className="wizard-button primary" onClick={onClose}>Close</button>
      </div>
    </>;
  }

  // SPEC-1934 FR-032: confirmation is accept-only, even for a locked checkout.
  const locked = m.lockedWorktrees || [];
  return <>
    <h2>Migrate to Bare + Worktree layout</h2>
    <div className="migration-modal-subtitle">{m.projectRoot}</div>
    <p className="migration-modal-body">gwt manages each project as &lt;project&gt;.git/ + &lt;branch&gt;/. This repository is currently a Normal Git checkout. Migrate to keep it consistent with the rest of your workspace.</p>
    {(m.branch || m.hasDirty || m.hasSubmodules) && <ul className="migration-modal-details">
      {m.branch && <li>Active branch: {m.branch}</li>}
      {m.hasDirty && <li>Uncommitted changes detected — they will be evacuated and restored.</li>}
      {m.hasSubmodules && <li>Submodules detected — `git submodule update --init --recursive` will run after the migration.</li>}
    </ul>}
    {locked.length > 0 && <section className="migration-modal-locked" aria-label="Locked worktrees">
      <p className="blocked">{locked.length === 1 ? "A worktree is locked" : `${locked.length} worktrees are locked`}. Migration cannot start until {locked.length === 1 ? "it is" : "they are"} unlocked.</p>
      <p>Run {locked.length === 1 ? "this command" : "these commands"} in a terminal in the project folder, then reload this page.</p>
      <pre>{locked.map(unlockCommand).join("\n")}</pre>
    </section>}
    <p className="migration-modal-hint">A full snapshot will be saved to .gwt-migration-backup/ before any change. On any failure the original layout is restored automatically.</p>
    <div className="modal-footer">
      <button type="button" className="wizard-button primary" disabled={locked.length > 0} onClick={onMigrate}>Migrate</button>
    </div>
  </>;
}
