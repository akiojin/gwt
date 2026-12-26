import { SheetClose } from "../components/SheetClose.jsx";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusElement } from "../hosts/focus.js";

function AccountDialog({ title, initialFocus, onDismiss, terminal = false, children }) {
  const titleId = useId();
  const root = useRef(null);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;
  useEffect(() => {
    const dialog = root.current;
    const document = dialog.ownerDocument;
    const previous = document.activeElement;
    const release = createFocusTrap(dialog, { document });
    focusElement(dialog.querySelector(initialFocus));
    const onKeyDown = event => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      dismiss.current();
    };
    dialog.addEventListener("keydown", onKeyDown);
    return () => {
      dialog.removeEventListener("keydown", onKeyDown);
      release();
      if (previous?.isConnected) focusElement(previous);
    };
  }, [initialFocus]);
  return createPortal(
    <div className="modal-backdrop open">
      <div className={terminal ? "modal-shell exec-env__login-dialog" : "modal-shell"}
        ref={root} role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="modal-header"><h2 id={titleId}>{title}</h2><SheetClose onClose={onDismiss} /></div>
        {children}
      </div>
    </div>,
    document.body,
  );
}

export function CopilotTokenFields({ login }) {
  return (
    <>
      <label className="exec-env__field">
        <span>GitHub login</span>
        <input name="login" defaultValue={login} readOnly={Boolean(login)}
          autoComplete="off" maxLength={39} required />
      </label>
      <label className="exec-env__field">
        <span>Fine-grained personal access token</span>
        <input name="token" type="password" autoComplete="off" spellCheck={false} maxLength={267} required />
      </label>
      <p className="exec-env__hint">Grant the token the Copilot Requests permission. gwt checks the GitHub login and saves the token in this computer&apos;s credential store.</p>
    </>
  );
}

export function submitCopilot(form, callback) {
  const login = form.querySelector('[name="login"]').value;
  const token = form.querySelector('[name="token"]').value;
  form.reset();
  callback(login, token);
}

export function CopilotSignIn({ row, saving, onSave, onDismiss }) {
  const login = row.account.signInIdentity?.split("/")[1];
  return (
    <AccountDialog title={`Sign in to ${row.title}`} initialFocus={login ? '[name="token"]' : '[name="login"]'} onDismiss={onDismiss}>
      <form onSubmit={event => {
        event.preventDefault();
        if (!saving) submitCopilot(event.currentTarget, (login, token) => onSave(row.id, login, token));
      }}>
        <div className="modal-body"><CopilotTokenFields login={login} /></div>
        <div className="modal-footer">
          <button type="button" className="text-button" onClick={onDismiss}>Cancel</button>
          <button type="submit" className="wizard-button primary" disabled={saving}>Save sign-in</button>
        </div>
      </form>
    </AccountDialog>
  );
}

export function DeletionImpact({ impact }) {
  if (!impact) return null;
  const { sessions = [], agents = [], unknown_sessions = [] } = impact;
  return (
    <dl className="exec-env__facts">
      <div>
        <dt>Sessions to resume after their turn</dt>
        <dd>{sessions.length ? <ul>{sessions.map((name, index) => <li key={index}>{name}</li>)}</ul> : "None"}</dd>
      </div>
      {unknown_sessions.length ? <div>
        <dt>Impact unknown</dt>
        <dd><ul>{unknown_sessions.map((name, index) => <li key={index}>{name}</li>)}</ul></dd>
      </div> : null}
      <div>
        <dt>Agents whose priorities will change</dt>
        <dd>{agents.length ? <ul>{agents.map((name, index) => <li key={index}>{name}</li>)}</ul> : "None"}</dd>
      </div>
    </dl>
  );
}

export function DeleteRow({ row, onlyIn = [], onDelete, onDismiss }) {
  const projects = row.environment.projects || [];
  // The projects keep the tool while another sign-in of it remains.
  const listed = projects.length > 0 && !(row.account && row.name !== row.environment.name);
  return (
    <AccountDialog title={`Delete ${row.title}?`} initialFocus="[data-account-cancel]" onDismiss={onDismiss}>
      <div className="modal-body">
        <p>{row.account ? "gwt stops using this sign-in. Environments that use the same plan are deleted too." : `The sign-in inside ${row.toolName} stays.`}</p>
        {listed ? <p>{`Taken off the list of ${projects.map(project => project.title).join(", ")}.`}</p> : null}
        {onlyIn.length ? <p data-only-in>{`${onlyIn.map(project => project.title).join(", ")} ${onlyIn.length > 1 ? "use" : "uses"} only this account. The Project Manager and the tasks there stop until you choose another.`}</p> : null}
        <DeletionImpact impact={row.deleteImpact} />
      </div>
      <div className="modal-footer">
        <button type="button" className="text-button" data-account-cancel onClick={onDismiss}>Cancel</button>
        <button type="button" className="wizard-button destructive" onClick={onDelete}>Delete</button>
      </div>
    </AccountDialog>
  );
}

export function AccountLogin({ login, row, error, onMount, onClose }) {
  const terminal = useRef(null);
  useEffect(() => onMount(terminal.current, login.id), [login.id, onMount]);
  let status = "Complete sign-in in the terminal.";
  if (login.finished) {
    status = error ? "The terminal has closed."
      : login.checking ? "Checking sign-in…"
        : row?.account?.signedIn ? "Signed in" : "Sign-in is still pending. Sign in again to retry.";
  }
  return (
    <AccountDialog title={row ? `Sign in to ${row.title}` : "Sign in"} terminal
      initialFocus="[data-account-close-login]" onDismiss={onClose}>
      <div className="modal-body">
        <div className="exec-env__login-terminal" data-account-login-terminal ref={terminal} />
        <p role="status" className="exec-env__hint">{status}</p>
        {error ? <p className="exec-env__error" role="alert">{error}</p> : null}
      </div>
      <div className="modal-footer">
        <button type="button" className="text-button" data-account-close-login onClick={onClose}>{login.finished ? "Done" : "Close terminal"}</button>
      </div>
    </AccountDialog>
  );
}

export function AccountSessions({ sessions, rows, saving, onResume }) {
  const usingAccounts = sessions.filter(session => session.execution_account?.account_id);
  if (!usingAccounts.length) return null;
  const name = id => rows.find(row => row.id === id)?.title || id;
  return (
    <section className="exec-env__manage" aria-label="Active sessions">
      <h2>Active sessions</h2>
      <ul className="exec-env__list">
        {usingAccounts.map(session => (
          <li className="exec-env__card" key={session.id} data-account-session={session.id}>
            <div className="exec-env__card-head"><h2>{session.title}</h2></div>
            <p className="exec-env__meta">{`Using ${name(session.execution_account.account_id)}`}</p>
            {session.account_switches?.length ? (
              <ul className="exec-env__reasons" aria-label="Changes of sign-in">
                {session.account_switches.map(change => (
                  <li key={`${change.at}:${change.from}:${change.to}`}>
                    {`${name(change.from)} → ${name(change.to)} (${change.reason === "rate_limit" ? "rate limit" : "manual"})`}
                  </li>
                ))}
              </ul>
            ) : null}
            <div className="exec-env__actions">
              <button type="button" disabled={saving || session.account_switch_pending || Boolean(session.resume_blocked_reason)}
                onClick={() => onResume(session.id)}>
                {session.is_pm ? "Resume PM on the next sign-in" : "Resume on the next sign-in"}
              </button>
            </div>
            {session.resume_blocked_reason ? <p className="exec-env__reason">{session.resume_blocked_reason}</p> : null}
            {session.account_switch_pending ? <p className="exec-env__hint" role="status">Waiting to resume on the next sign-in</p> : null}
          </li>
        ))}
      </ul>
    </section>
  );
}
