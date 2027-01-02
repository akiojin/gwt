import { SheetClose } from "../components/SheetClose.jsx";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusElement, focusWithoutScroll } from "../hosts/focus.js";
import { PhoneLogin } from "./PhoneLogin.jsx";
import { say } from "../../../web/say.js";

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
    // It is read from its top, also where the button is further down.
    focusWithoutScroll(dialog.querySelector(initialFocus));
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
        <span>{say`GitHub login`}</span>
        <input name="login" defaultValue={login} readOnly={Boolean(login)}
          autoComplete="off" maxLength={39} required />
      </label>
      <label className="exec-env__field">
        <span>{say`Fine-grained personal access token`}</span>
        <input name="token" type="password" autoComplete="off" spellCheck={false} maxLength={267} required />
      </label>
      <p className="exec-env__hint">{say`Grant the token the Copilot Requests permission. gwt checks the GitHub login and saves the token in this computer's credential store.`}</p>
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
    <AccountDialog title={say`Sign in to ${row.title}`} initialFocus={login ? '[name="token"]' : '[name="login"]'} onDismiss={onDismiss}>
      <form onSubmit={event => {
        event.preventDefault();
        if (!saving) submitCopilot(event.currentTarget, (login, token) => onSave(row.id, login, token));
      }}>
        <div className="modal-body"><CopilotTokenFields login={login} /></div>
        <div className="modal-footer">
          <button type="button" className="text-button" onClick={onDismiss}>{say`Cancel`}</button>
          <button type="submit" className="wizard-button primary" disabled={saving}>{say`Save sign-in`}</button>
        </div>
      </form>
    </AccountDialog>
  );
}

export function DeletionImpact({ impact }) {
  if (!impact) return null;
  const { sessions = [], unknown_sessions = [] } = impact;
  if (!sessions.length && !unknown_sessions.length) return <p className="exec-env__hint">{say`No task is using it.`}</p>;
  return (
    <dl className="exec-env__facts">
      {sessions.length ? <div>
        <dt>{say`Using it now. They go on with another account after their turn`}</dt>
        <dd><ul>{sessions.map((name, index) => <li key={index}>{name}</li>)}</ul></dd>
      </div> : null}
      {unknown_sessions.length ? <div>
        <dt>{say`gwt could not tell whether these use it`}</dt>
        <dd><ul>{unknown_sessions.map((name, index) => <li key={index}>{name}</li>)}</ul></dd>
      </div> : null}
    </dl>
  );
}

// What is taken from this computer with the row (runtime-environment-model FR-033).
function whatGoes(row) {
  if (!row.account) return say`The sign-in inside ${row.toolName} stays.`;
  if (row.keyMaker) return say`gwt deletes this key from this computer once no task uses it. It stays valid at ${row.keyMaker} until you delete it there.`;
  const gone = say`gwt stops using this sign-in, in every tool that uses the same plan, and deletes it from this computer once no task uses it.`;
  return row.endsAt ? `${gone} ${row.endsAt}` : gone;
}

export function DeleteRow({ row, onlyIn = [], onDelete, onDismiss }) {
  const projects = row.environment.projects || [];
  // The projects keep the tool while another sign-in of it remains.
  const listed = projects.length > 0 && !(row.account && row.name !== row.environment.name);
  return (
    <AccountDialog title={say`Delete ${row.title}?`} initialFocus="[data-account-cancel]" onDismiss={onDismiss}>
      <div className="modal-body">
        <p data-what-goes>{whatGoes(row)}</p>
        {listed ? <p>{say`Taken off the list of ${projects.map(project => project.title).join(", ")}.`}</p> : null}
        {onlyIn.length ? <p data-only-in>{onlyIn.length === 1
          ? say`${onlyIn[0].title} uses only this account. The Project Manager and the tasks there stop until you choose another.`
          : say`${onlyIn.map(project => project.title).join(", ")} use only this account. The Project Manager and the tasks there stop until you choose another.`}</p> : null}
        <DeletionImpact impact={row.deleteImpact} />
      </div>
      <div className="modal-footer">
        <button type="button" className="text-button" data-account-cancel onClick={onDismiss}>{say`Cancel`}</button>
        <button type="button" className="wizard-button destructive" onClick={onDelete}>{say`Delete`}</button>
      </div>
    </AccountDialog>
  );
}

// The tool keeps one account, so the next sign-in takes the place of this one
// (tools-and-accounts FR-048).
export function ReplaceSignIn({ row, sessions, onSignIn, onDismiss }) {
  return (
    <AccountDialog title={say`Sign in with another account?`} initialFocus="[data-account-cancel]" onDismiss={onDismiss}>
      <div className="modal-body">
        <p>{row.who ? say`${row.toolName} keeps one account at a time. gwt signs out ${row.who} first. To use it here again, you have to sign in to it again.`
          : say`${row.toolName} keeps one account at a time. gwt signs out this one first. To use it here again, you have to sign in to it again.`}</p>
        {sessions.length ? <dl className="exec-env__facts">
          <div>
            <dt>{say`Using it now. They stop`}</dt>
            <dd><ul>{sessions.map((name, index) => <li key={index}>{name}</li>)}</ul></dd>
          </div>
        </dl> : null}
      </div>
      <div className="modal-footer">
        <button type="button" className="text-button" data-account-cancel onClick={onDismiss}>{say`Cancel`}</button>
        <button type="button" className="wizard-button primary" onClick={onSignIn}>{say`Sign out and sign in`}</button>
      </div>
    </AccountDialog>
  );
}

// What the terminal of a tool asks for, where its words alone are not enough.
const LOGIN_HELP = { agy: say`Open the link it shows, sign in to Google and paste the code here. Then choose your plan by its number.` };

export function AccountLogin({ login, row, already, error, onMount, onClose, onPhone = false, onAnswer, onCopy }) {
  const terminal = useRef(null);
  useEffect(() => terminal.current ? onMount(terminal.current, login.id) : undefined, [login.id, onMount]);
  let status = onPhone ? login.away ? say`Connecting to the computer again…` : login.text ? "" : say`Starting the sign-in…`
    : LOGIN_HELP[row?.tool] || say`Complete sign-in in the terminal.`;
  if (login.finished) {
    status = error ? onPhone ? say`The sign-in has ended.` : say`The terminal has closed.`
      : login.checking ? say`Checking sign-in…`
        : already ? say`You already have this account: ${already.title}. Nothing was added.`
        : row?.account?.signedIn ? say`Signed in` : say`Sign-in is still pending. Sign in again to retry.`;
  }
  const ends = onPhone && login.finished;
  return (
    <AccountDialog title={row ? say`Sign in to ${row.title}` : say`Sign in`} terminal
      initialFocus={onPhone ? "[data-phone-login]" : "[data-account-close-login]"} onDismiss={onClose}>
      <div className="modal-body">
        {onPhone ? <PhoneLogin key={login.id} login={login} tool={row?.tool} failed={Boolean(error) || (!login.checking && !already && !row?.account?.signedIn)} onSend={onAnswer} onCopy={onCopy} />
          : <div className="exec-env__login-terminal" data-account-login-terminal ref={terminal} />}
        <p role="status" className={ends ? "exec-env__phone-end" : "exec-env__hint"}>{status}</p>
        {error ? <p className="exec-env__error" role="alert">{error}</p> : null}
      </div>
      <div className="modal-footer">
        <button type="button" className={ends ? "wizard-button primary" : "text-button"} data-account-close-login onClick={onClose}>{login.finished ? say`Done` : onPhone ? say`Stop signing in` : say`Close terminal`}</button>
      </div>
    </AccountDialog>
  );
}

// The tasks at work and the account each one uses: all of them, or those of `account`.
export function AccountSessions({ sessions, rows, saving, account = null, onResume }) {
  const usingAccounts = sessions.filter(({ execution_account: used }) => used?.account_id && (!account || used.account_id === account));
  if (!usingAccounts.length) return null;
  const name = id => rows.find(row => row.id === id)?.title || id;
  return (
    <section className={account ? "exec-env__detail" : "exec-env__manage"} aria-label={account ? say`Using it now` : say`Tasks at work`}>
      <h2>{account ? say`Using it now` : say`Tasks at work`}</h2>
      <ul className="exec-env__list">
        {usingAccounts.map(session => (
          <li className="exec-env__card" key={session.id} data-account-session={session.id}>
            <div className="exec-env__card-head"><h2>{session.url ? <a href={session.url}>{session.title}</a> : session.title}</h2></div>
            {account ? null : <p className="exec-env__meta">{say`Using ${name(session.execution_account.account_id)}`}</p>}
            {session.account_switches?.length ? (
              <ul className="exec-env__reasons" aria-label={say`Changes of sign-in`}>
                {session.account_switches.map(change => (
                  <li key={`${change.at}:${change.from}:${change.to}`}>
                    {change.reason === "rate_limit" ? say`${name(change.from)} → ${name(change.to)} (rate limit)` : say`${name(change.from)} → ${name(change.to)} (manual)`}
                  </li>
                ))}
              </ul>
            ) : null}
            <div className="exec-env__actions">
              {session.other_account_ids?.length ? session.other_account_ids.map(id => <button key={id} type="button" disabled={saving} onClick={() => onResume(session.id, id)}>{say`Go on with ${name(id)}`}</button>)
                : <p className="exec-env__hint">{say`No other account of this tool is signed in.`}</p>}
            </div>
          </li>
        ))}
      </ul>
      {usingAccounts.some(session => session.other_account_ids?.length) ? <p className="exec-env__hint">{say`It changes after the reply at work. The conversation goes on from where it was.`}</p> : null}
    </section>
  );
}
