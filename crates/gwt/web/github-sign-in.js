import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { say, said } from "./say.js";

// Signing in to GitHub where gwt says that it has to: in the chat, on Home and
// in Settings (pm-conversation-home FR-035, settings-and-profiles FR-032). It
// is the sign-in of the first setup, in a dialog over the screen the person is
// on. Only a person's press starts it. Rendered by the React surface
// `GithubSignIn`; this host owns the state and every string.

const COPY = {
  title: say`Sign in to GitHub`,
  permissionTitle: say`Add a permission on GitHub`,
  lead: say`Follow the steps below. Your browser opens GitHub, and gwt goes on here once you are done.`,
  starting: say`Opening GitHub's sign-in…`,
  checking: say`Checking with GitHub…`,
  cancel: say`Cancel`,
  close: say`Close`,
  again: say`Try again`,
  offline: say`This page is not connected to gwt. Try again once it is.`,
  lost: say`The connection to gwt was lost. If you had not finished on GitHub, start again.`,
  failed: say`The sign-in could not be opened.`,
  signedOut: say`GitHub says that you are not signed in yet.`,
  unknown: say`gwt could not check it with GitHub. Check the connection of this computer, then try again.`,
};
const CLOSED = Object.freeze({ phase: "", addPermission: false, login: null, error: "" });

function signInView({ phase, addPermission, login, error }) {
  if (!phase) return null;
  return {
    title: addPermission ? COPY.permissionTitle : COPY.title,
    lead: phase === "open" ? COPY.lead : "",
    status: phase === "starting" ? COPY.starting : phase === "checking" ? COPY.checking : "",
    login: phase === "open" ? login : null,
    error,
    close: phase === "failed" ? COPY.close : COPY.cancel,
    again: phase === "failed" ? COPY.again : "",
  };
}

const stillMissing = missing => say`A permission is still missing: ${missing?.join(", ")}.`;

/** What a check of the setup says about the sign-in: null when all is well,
 * and undefined when it says nothing. */
function signInProblem(checks) {
  const github = checks?.find(({ id }) => id === "github");
  if (github?.state === "ready") return null;
  if (github?.reason === "not_signed_in") return { problem: "signed_out" };
  if (github?.reason === "permission_needed") return { problem: "permission_missing", missing: github.missing };
  return undefined;
}

/** `onProblem` hears what every check says about the sign-in. */
export function createGithubSignIn({ document, send, openLoginTerminal, onProblem = () => {} }) {
  const state = createUiStateStore(CLOSED);
  const model = createUiStateStore(null);
  const set = patch => {
    state.update(current => ({ ...current, ...patch }));
    model.update(() => signInView(state.read()));
  };
  // The bytes of the open sign-in never enter the state.
  let login = null;
  // Sign-ins that were given up before gwt had opened them.
  let givenUp = 0;

  function start(addPermission = false) {
    if (["starting", "open", "checking"].includes(state.read().phase)) return;
    const sent = send({ kind: "start_github_sign_in", ...(addPermission && { add_permission: true }) }) !== "unavailable";
    set({ ...CLOSED, addPermission, ...(sent ? { phase: "starting" } : { phase: "failed", error: COPY.offline }) });
  }
  function close() {
    if (state.read().phase === "starting") givenUp += 1;
    if (login) send({ kind: "close_pool_account_login", login_id: login.id });
    login = null;
    set(CLOSED);
  }
  const actions = Object.freeze({
    close,
    again: () => start(state.read().addPermission),
    mountTerminal(element, id) {
      if (login?.id !== id) return undefined;
      const current = login;
      const terminal = openLoginTerminal(element, data => {
        if (login === current) send({ kind: "pool_account_login_input", login_id: id, data });
      });
      current.terminal = terminal;
      for (const chunk of current.chunks.splice(0)) terminal.appendOutput(chunk);
      return () => {
        terminal.dispose();
        current.terminal = null;
      };
    },
  });

  const element = createDetachedIslandContainer(document);
  mountIsland("github-sign-in", element, { store: model, actions });

  return Object.freeze({
    element,
    start,
    /** Whether the event belongs to this sign-in alone. */
    receive(event) {
      const { phase } = state.read();
      switch (event?.kind) {
        case "pool_account_login_started":
          if (event.account_id !== "github" || (!givenUp && phase !== "starting")) return false;
          if (givenUp) {
            givenUp -= 1;
            send({ kind: "close_pool_account_login", login_id: event.login_id });
            return true;
          }
          login = { id: event.login_id, chunks: [], terminal: null };
          set({ phase: "open", login: event.login_id });
          return true;
        case "pool_account_login_output":
          if (login?.id !== event.login_id) return false;
          if (login.terminal) login.terminal.appendOutput(event.data_base64);
          else login.chunks.push(event.data_base64);
          return true;
        case "pool_account_login_finished":
          if (login?.id !== event.login_id) return false;
          login = null;
          // Only GitHub says whether it worked.
          if (send({ kind: "get_setup_checks" }) === "unavailable") set({ phase: "failed", login: null, error: COPY.lost });
          else set({ phase: "checking", login: null });
          return true;
        case "first_run_setup_error":
          if (givenUp && phase !== "starting") { givenUp -= 1; return true; }
          if (!["starting", "checking"].includes(phase)) return false;
          set({ phase: "failed", error: said(event.message) || COPY.failed });
          return true;
        case "setup_checks": {
          const problem = signInProblem(event.checks);
          if (problem !== undefined) onProblem(problem);
          if (phase === "checking") {
            if (problem === null) set(CLOSED);
            else set({ phase: "failed", error: !problem ? COPY.unknown : problem.missing ? stillMissing(problem.missing) : COPY.signedOut });
          }
          // Settings and the setup draw the checks themselves.
          return false;
        }
        default:
          return false;
      }
    },
    connectionLost() {
      givenUp = 0;
      login = null;
      if (["starting", "open", "checking"].includes(state.read().phase)) set({ phase: "failed", login: null, error: COPY.lost });
    },
  });
}
