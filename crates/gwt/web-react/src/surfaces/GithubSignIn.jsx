import { SignInTerminal } from "../components/SignInTerminal.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { Dialog } from "./GithubApps.jsx";

// Signing in to GitHub, over the screen that said it is needed. The host
// (crates/gwt/web/github-sign-in.js) owns the state and the strings.
const all = state => state;

export function GithubSignIn({ store, actions }) {
  const view = useStoreSelector(store, all);
  if (!view) return null;
  return (
    <Dialog
      title={view.title} onClose={actions.close} data-github-sign-in
      actions={<>
        <button type="button" className="wizard-button" data-github-sign-in-close onClick={actions.close}>{view.close}</button>
        {view.again ? <button type="button" className="wizard-button primary" data-github-sign-in-again onClick={actions.again}>{view.again}</button> : null}
      </>}
    >
      {view.lead ? <p>{view.lead}</p> : null}
      <p className="gwt-ghapp__note" role="status">{view.status}</p>
      {view.login ? <SignInTerminal id={view.login} onMount={actions.mountTerminal} /> : null}
      {view.error ? <p className="gwt-ghapp__problem" role="alert">{view.error}</p> : null}
    </Dialog>
  );
}
