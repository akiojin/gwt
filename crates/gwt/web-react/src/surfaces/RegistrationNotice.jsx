import { say } from "../../../web/say.js";

export function RegistrationNotice({ title, lines, actions }) {
  return (
    <section className="gwt-hub__notice gwt-hub__change" aria-labelledby="registration-notice-title">
      <h2 id="registration-notice-title">{title}</h2>
      <ul>{lines.map((line) => <li key={line}>{line}</li>)}</ul>
      <button type="button" className="wizard-button" onClick={actions.read}>{say`Got it`}</button>
    </section>
  );
}
