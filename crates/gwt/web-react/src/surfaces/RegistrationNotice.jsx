import { said } from "../../../web/say.js";

export function RegistrationNotice({ id, title, lines, link, buttons, error, busy, actions }) {
  return (
    <section className="gwt-hub__notice gwt-hub__change" aria-labelledby="registration-notice-title" key={id}>
      <h2 id="registration-notice-title">{title}</h2>
      <ul>{lines.map((line) => <li key={line}>{line}</li>)}</ul>
      {link ? <a className="gwt-hub__notice-link" href={link.href} target="_blank" rel="noopener noreferrer">{link.label}</a> : null}
      {error ? <p role="alert">{said(error)}</p> : null}
      <div className="gwt-hub__change-actions">
        {buttons.map(({ label, change }) => <button type="button" className="wizard-button" disabled={busy} key={label} onClick={() => actions.press(change)}>{label}</button>)}
      </div>
    </section>
  );
}
