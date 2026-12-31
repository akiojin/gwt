import { useState } from "react";
import { TaskMark } from "./TaskMark.jsx";
import { sendsOnEnter } from "../hosts/keys.js";
import { say } from "../../../web/say.js";

// What a merged change still waits for (issue-completion-settlement FR-031,
// FR-032). A person answers their own checks here; everything else only says
// who looks at it.
const WHO = {
  user: say`You check this`, measurement: say`Waits for a measurement`, release: say`Checked on a release`, main_branch: say`Checked on the main branch`,
  other_computer: say`Checked on another computer`, project_manager: say`Waits for the PM to certify it`,
};
const TOLD = { works: say`You said it works. The PM certifies it next.`, fails: say`You said it does not work. The PM adds a task for the fix.` };

function Check({ check, onReport }) {
  const [note, setNote] = useState(null);
  // What is on its way: that it works, or what does not.
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const mine = check.by === "user" && !check.done;
  const report = async (works, text) => {
    setBusy(works ? "works" : "fails");
    setError("");
    const failed = await onReport(check, works, text);
    setBusy("");
    setError(failed);
    if (!failed) setNote(null);
  };
  const fails = event => { event.preventDefault(); if (note.trim() && !busy) report(false, note.trim()); };
  const facts = [check.done ? say`Done` : check.told ? TOLD[check.told] : WHO[check.by] ?? WHO.project_manager, !check.done && check.verifier].filter(Boolean);
  return (
    <li data-check={check.id} data-check-by={check.by} data-done={check.done || undefined}>
      <TaskMark state={check.done ? "done" : mine && !check.told ? "waiting" : "idle"} />
      <div className="task-checks__what"><b>{check.text}</b><small>{facts.join(" · ")}</small>
        {check.evidence && !check.done ? <small>{say`Last result: ${check.evidence}`}</small> : null}</div>
      {mine && !check.told && note === null ? <div className="task-checks__answers">
        <button type="button" className="wizard-button primary" data-action="check-works" disabled={Boolean(busy)} aria-busy={busy === "works" || undefined} onClick={() => report(true, "")}>{busy ? say`Telling the PM it works…` : say`It works`}</button>
        <button type="button" className="wizard-button" data-action="check-fails" disabled={Boolean(busy)} onClick={() => setNote("")}>{say`It does not`}</button>
      </div> : null}
      {note === null ? null : <form className="task-talk__answer" onSubmit={fails}>
        <textarea rows={2} autoFocus aria-label={say`What does not work?`} placeholder={say`What does not work?`} value={note} readOnly={Boolean(busy)}
          onChange={event => setNote(event.target.value)} onKeyDown={event => { if (event.key === "Escape") setNote(null); else if (sendsOnEnter(event)) fails(event); }} />
        <button type="submit" className="wizard-button primary" data-action="check-send" disabled={Boolean(busy) || !note.trim()} aria-busy={busy === "fails" || undefined}>{busy ? say`Telling the PM…` : say`Tell the PM`}</button>
        <button type="button" className="text-button" data-action="check-cancel" disabled={Boolean(busy)} onClick={() => setNote(null)}>{say`Cancel`}</button>
      </form>}
      {error ? <p className="task-talk__error" role="alert">{error}</p> : null}
    </li>
  );
}

export function MergedChecks({ checks, onReport }) {
  const { rows, left, error } = checks;
  return (
    <section className="task-talk__question task-checks" data-merged-checks={left} aria-label={say`Checks after the merge`}>
      <h2>{say`Checks after the merge`}{left ? <small>{say`${left} left##checks`}</small> : null}</h2>
      {rows.length ? <p className="task-talk__quiet">{left ? say`The change is merged. The task closes once these are done.` : say`Everything is checked. The task closes next.`}</p> : null}
      {rows.length ? <ul>{rows.map(check => <Check key={`${check.id}:${check.text}`} check={check} onReport={onReport} />)}</ul> : null}
      {error ? <p className="task-talk__error" role="alert">{error}</p> : null}
    </section>
  );
}
