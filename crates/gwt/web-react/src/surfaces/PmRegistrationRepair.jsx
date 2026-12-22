import { useState } from "react";

export function PmRegistrationRepair({ message, error, allowUnlink, candidates, onSave, onCancel }) {
  const [session, setSession] = useState("");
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
              value={session} onChange={event => setSession(event.target.value)}>
              <option value="">Choose a Session…</option>
              {candidates.map(({ id, label }) => <option key={id} value={id}>{label}</option>)}
            </select>
          </label>
          <button type="button" className="wizard-button" data-role="pm-repair-register"
            disabled={!session} onClick={() => session && onSave(session)}>Register selected Session</button>
        </> : (
          <p className="settings-help">No eligible Sessions. To start over, use Restart with New Conversation.</p>
        )}
        <button type="button" className="text-button" onClick={onCancel}>Cancel</button>
      </>}
    </>
  );
}
