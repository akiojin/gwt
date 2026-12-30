import { useState } from "react";

export function PmRegistrationRepair({ message, error, allowUnlink, candidates, onSave, onCancel }) {
  const [session, setSession] = useState("");
  const selected = candidates?.find(candidate => candidate.id === session);
  const reason = selected ? undefined : "Choose a Session to register it as Project Manager.";
  return (
    <>
      <p data-react-island="pm-registration-repair" className="settings-status" role={error ? "alert" : "status"}>{message}</p>
      {onSave && <>
        {allowUnlink && (
          <button type="button" className="wizard-button" data-role="pm-repair-unlink"
            onClick={() => onSave(null)}>Unlink invalid registration</button>
        )}
        {candidates.length ? <>
          <label className="pm-repair-candidates">
            Verified Sessions for this project
            <select className="settings-select" data-role="pm-repair-session"
              value={session} title={selected?.title} onChange={event => setSession(event.target.value)}>
              <option value="">Choose a Session…</option>
              {candidates.map(({ id, label, title }) => <option key={id} value={id} title={title}>{label}</option>)}
            </select>
          </label>
          {selected && <details key={selected.id}>
            <summary>Full Session ID</summary>
            <code>{selected.id}</code>
          </details>}
          {reason && <p className="settings-help">{reason}</p>}
          <button type="button" className="wizard-button" data-role="pm-repair-register"
            disabled={!selected} aria-description={reason} title={reason}
            onClick={() => selected && onSave(selected.id)}>Register selected Session</button>
        </> : (
          <p className="settings-help">No eligible Sessions. To start over, use Restart with New Conversation.</p>
        )}
        <button type="button" className="text-button" onClick={onCancel}>Cancel</button>
      </>}
    </>
  );
}
