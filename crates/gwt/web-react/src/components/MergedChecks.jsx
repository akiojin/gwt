import { useState } from "react";
import { TaskMark } from "./TaskMark.jsx";
import { sendsOnEnter } from "../hosts/keys.js";

// What a merged change still waits for (issue-completion-settlement FR-031,
// FR-032). A person answers their own checks here; everything else only says
// who looks at it.
const WHO = {
  user: "You check this", measurement: "Waits for a measurement", release: "Checked on a release", main_branch: "Checked on the main branch",
  other_computer: "Checked on another computer", project_manager: "Waits for the PM to certify it",
};
const TOLD = { works: "You said it works. The PM certifies it next.", fails: "You said it does not work. The PM adds a task for the fix." };

function Check({ check, onReport }) {
  const [note, setNote] = useState(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const mine = check.by === "user" && !check.done;
  const report = async (works, text) => {
    setBusy(true);
    setError("");
    const failed = await onReport(check, works, text);
    setBusy(false);
    setError(failed);
    if (!failed) setNote(null);
  };
  const fails = event => { event.preventDefault(); if (note.trim() && !busy) report(false, note.trim()); };
  const facts = [check.done ? "Done" : check.told ? TOLD[check.told] : WHO[check.by] ?? WHO.project_manager, !check.done && check.verifier].filter(Boolean);
  return (
    <li data-check={check.id} data-check-by={check.by} data-done={check.done || undefined}>
      <TaskMark state={check.done ? "done" : mine && !check.told ? "waiting" : "idle"} />
      <div className="task-checks__what"><b>{check.text}</b><small>{facts.join(" · ")}</small>
        {check.evidence && !check.done ? <small>{`Last result: ${check.evidence}`}</small> : null}</div>
      {mine && !check.told && note === null ? <div className="task-checks__answers">
        <button type="button" className="wizard-button primary" data-action="check-works" disabled={busy} onClick={() => report(true, "")}>It works</button>
        <button type="button" className="wizard-button" data-action="check-fails" disabled={busy} onClick={() => setNote("")}>It does not</button>
      </div> : null}
      {note === null ? null : <form className="task-talk__answer" onSubmit={fails}>
        <textarea rows={2} autoFocus aria-label="What does not work?" placeholder="What does not work?" value={note} readOnly={busy}
          onChange={event => setNote(event.target.value)} onKeyDown={event => { if (event.key === "Escape") setNote(null); else if (sendsOnEnter(event)) fails(event); }} />
        <button type="submit" className="wizard-button primary" data-action="check-send" disabled={busy || !note.trim()}>{busy ? "Sending…" : "Tell the PM"}</button>
        <button type="button" className="text-button" data-action="check-cancel" disabled={busy} onClick={() => setNote(null)}>Cancel</button>
      </form>}
      {error ? <p className="task-talk__error" role="alert">{error}</p> : null}
    </li>
  );
}

export function MergedChecks({ checks, onReport }) {
  const { rows, left, error } = checks;
  return (
    <section className="task-talk__question task-checks" data-merged-checks={left} aria-label="Checks after the merge">
      <h2>Checks after the merge{left ? <small>{left} left</small> : null}</h2>
      {rows.length ? <p className="task-talk__quiet">{left ? "The change is merged. The task closes once these are done." : "Everything is checked. The task closes next."}</p> : null}
      {rows.length ? <ul>{rows.map(check => <Check key={`${check.id}:${check.text}`} check={check} onReport={onReport} />)}</ul> : null}
      {error ? <p className="task-talk__error" role="alert">{error}</p> : null}
    </section>
  );
}
