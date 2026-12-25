export function RegistrationNotice({ lines, actions }) {
  return (
    <section className="gwt-hub__notice gwt-hub__change" aria-labelledby="registration-notice-title">
      <h2 id="registration-notice-title">You no longer register agents</h2>
      <ul>{lines.map((line) => <li key={line}>{line}</li>)}</ul>
      <button type="button" className="wizard-button" onClick={actions.read}>Got it</button>
    </section>
  );
}
