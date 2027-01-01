import { readLogin } from "../../../web/login-text.js";

// What to do in the sign-in of each tool at a phone, and how to go on where a
// maker does not allow it (mobile-remote-access FR-073).
const STEPS = {
  claude: "Open the sign-in page and sign in. Copy the code it shows, come back and send it here.",
  codex: "Open the sign-in page, sign in and enter the code below there.",
  grok: "Open the sign-in page, sign in and check that it shows the same code.",
  agy: "Open the sign-in page and sign in to Google. Copy the code it shows, come back and send it here. Then send the number of your plan.",
};
const OTHERWISE = {
  codex: "If ChatGPT refuses the code, turn on sign-in with a device code in ChatGPT under Settings > Security. For a work account, its admin has to allow it. Without it, add an API key instead, or sign in on the computer.",
};

// A terminal is no use on a phone: the text of it, its links and its code, and
// a field that a phone's keyboard can paste into.
export function PhoneLogin({ login, tool, onSend, onCopy }) {
  const { parts, links, code } = readLogin(login.text, login.typed);
  const waiting = login.finished || login.away;
  return (
    <div className="exec-env__phone-login" data-phone-login tabIndex={-1}>
      <p>{STEPS[tool] || "Follow what the sign-in says."}</p>
      {links.map((link, index) => (
        <a key={link.href} className={index ? "wizard-button" : "wizard-button primary"} href={link.href} target="_blank" rel="noopener noreferrer" data-sign-in-page>
          {index ? `Open ${link.host}` : `Open the sign-in page (${link.host})`}
        </a>
      ))}
      {code ? (
        <p className="exec-env__phone-code">
          <span>Code</span> <strong data-sign-in-code>{code}</strong> <button type="button" className="wizard-button" onClick={() => onCopy(code)}>Copy</button>
        </p>
      ) : null}
      {login.finished ? null : (
        <form aria-label="Answer the sign-in" onSubmit={event => {
          event.preventDefault();
          if (waiting) return;
          const answer = event.currentTarget.querySelector('[name="answer"]').value;
          event.currentTarget.reset();
          onSend(answer.trim());
        }}>
          <label className="exec-env__field">
            <span>Code or answer</span>
            <input type="text" name="answer" autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} enterKeyHint="send" />
            <small>Send it empty to press Enter.</small>
          </label>
          <button type="submit" className="wizard-button" disabled={waiting}>Send</button>
        </form>
      )}
      {OTHERWISE[tool] ? <p className="exec-env__hint" data-otherwise>{OTHERWISE[tool]}</p> : null}
      {login.finished ? null : <p className="exec-env__hint">You can leave this page to sign in. gwt waits for you for 15 minutes.</p>}
      {login.text ? (
        <details className="exec-env__phone-said" open={!links.length || tool === "agy"}>
          <summary>What the sign-in says</summary>
          <pre>{parts.map((part, index) => part.href ? <a key={index} href={part.href} target="_blank" rel="noopener noreferrer">{part.text}</a> : part.text)}</pre>
        </details>
      ) : null}
    </div>
  );
}
