import { formatClockTime } from "./time-format.js";

// Why a project's PM does not answer (pm-conversation-home FR-040, FR-042):
// one line at the end of its chat with what puts it right, and a few words
// under the box that say what happens to a message sent now. Both come from
// the read of the conversation, so nothing here asks for anything. `account`
// marks what the notice on the project's chosen accounts tells already.

const COPY = {
  limit: {
    title: until => `The PM is at its usage limit. It answers ${until}`,
    text: "What you send is kept, and it reads it then, in the order you wrote it. Tasks at the same limit wait too; the others go on.",
    hint: until => `You can send now. The PM reads it ${until}.`,
    held: until => `Kept. The PM reads it ${until}.`,
  },
  starting: { hint: "The PM is starting. You can send in a moment." },
  stopped: {
    title: "The PM is not running",
    text: "Nobody reads what you write here until it runs. The running tasks go on.",
    failed: "The PM could not start",
    hint: "The PM is not running, so nothing can be sent.",
  },
  asking: {
    title: "The PM waits for your answer in its terminal",
    text: "It asks for something that has to be answered there.",
    detail: detail => `It says: ${detail}`,
    hint: "The PM waits in its terminal. What you send now goes to what it asks there.",
  },
  signedOut: {
    title: tool => `The PM is signed out of ${tool}`,
    text: "Sign in again, then send a message here, and the PM goes on.",
    hint: "The PM is signed out. Sign in again before you send.",
  },
  noAccount: {
    title: "The PM has no account it can go on with",
    text: detail => `${detail.charAt(0).toUpperCase()}${detail.slice(1)}`,
    hint: "You can send now. It is kept until the PM goes on.",
    held: "Kept. The PM reads it once it goes on.",
  },
  overall: {
    title: "The overall Project Manager is not running",
    failed: "The overall Project Manager could not start",
    text: "What you send is kept, and it reads it once it runs. The PM of each project goes on.",
    asking: "The overall Project Manager waits for an answer in its terminal",
    askingText: "Start it again to go on.",
    noAccount: "The overall Project Manager has no account it can go on with",
    hint: "You can send now. It is kept until the overall Project Manager runs.",
  },
  heldNext: "Kept. The PM reads it next.",
  asked: "Starting…",
};

const ACTIONS = {
  start: { id: "pm-start", label: "Start the PM" },
  again: { id: "pm-start", label: "Try again" },
  settings: { id: "pm-settings", label: "Open PM settings" },
  accounts: { id: "pm-accounts", label: "Open accounts" },
  terminal: { id: "pm-terminal", label: "Open its terminal" },
  startAgain: { id: "overall-start", label: "Start again" },
  startOver: { id: "overall-start-over", label: "Start a new conversation" },
  project: { id: "open-project", label: "Open the project" },
};

const whenBack = limit => (limit.returns_at ? formatClockTime(limit.returns_at).text : "when the limit resets");

// `inProject` is false on Home, which reaches no project's settings: there the
// one way on is the project's own page.
export function pmState(project, { inProject = false, start = null } = {}) {
  const view = (copy, tone, actions, rest) => ({ sendable: true, held: COPY.heldNext, ...rest,
    notice: { id: "pm", tone, steps: [], ...copy, projectKey: project.key, windowId: project.windowId ?? null,
      actions: inProject || !actions.length ? actions : [ACTIONS.project] } });
  if (project.pmLimit) {
    const until = whenBack(project.pmLimit);
    return view({ title: COPY.limit.title(until), text: COPY.limit.text, account: true }, "wait", [], { hint: COPY.limit.hint(until), held: COPY.limit.held(until) });
  }
  const hold = project.pmHold;
  if (hold?.why === "starting") return { sendable: false, hint: COPY.starting.hint, held: COPY.heldNext, notice: null };
  if (hold?.why === "stopped") {
    const { block } = hold;
    const canStart = !block || block.restart_clears_it;
    const actions = [...(canStart ? [block ? ACTIONS.again : ACTIONS.start] : []), ...(block ? [ACTIONS.settings] : [])];
    const reason = [block?.reason, canStart ? "" : block.required_operation].filter(Boolean);
    return view({ title: block ? COPY.stopped.failed : COPY.stopped.title, text: start?.error || reason[0] || COPY.stopped.text,
      steps: start?.error ? [] : reason.slice(1) }, "error",
    start?.asked && inProject ? actions.map(action => (action.id === "pm-start" ? { ...action, label: COPY.asked, busy: true } : action)) : actions,
    { sendable: false, hint: COPY.stopped.hint });
  }
  if (hold?.why === "asking") {
    return view({ title: COPY.asking.title, text: hold.detail ? COPY.asking.detail(hold.detail) : COPY.asking.text }, "wait", [ACTIONS.terminal], { hint: COPY.asking.hint });
  }
  if (hold?.why === "signed_out") {
    return view({ title: COPY.signedOut.title(hold.tool), text: COPY.signedOut.text, account: true }, "error", [ACTIONS.accounts, ACTIONS.terminal], { hint: COPY.signedOut.hint });
  }
  if (hold?.why === "no_account") {
    return view({ title: COPY.noAccount.title, text: COPY.noAccount.text(hold.detail), account: true }, "error", [ACTIONS.accounts, ACTIONS.settings],
      { hint: COPY.noAccount.hint, held: COPY.noAccount.held });
  }
  return { sendable: true, hint: "", held: COPY.heldNext, notice: null };
}

/** The ways to start the overall PM, by what stopped its last start. An earlier
 * conversation that gwt cannot tell is its own is left as it is. */
export function overallStarts(block) {
  if (block === "registration_review") return [ACTIONS.startOver];
  return block === "launch_failed" ? [ACTIONS.startAgain, ACTIONS.startOver] : [ACTIONS.startAgain];
}

/** Why the overall PM does not answer, or null while it does or is starting. */
export function overallNotice({ pm_limit: limit, pm_hold: hold }, start = null) {
  if (limit) return overallLimitNotice(limit);
  const copy = COPY.overall;
  const starting = action => (start?.asked === action.id ? { ...action, label: COPY.asked, busy: true } : start?.asked ? { ...action, busy: true } : action);
  const notice = (tone, title, text, actions) => ({ hint: copy.hint,
    notice: { id: "pm", tone, title, text: start?.error || text, steps: [], actions: actions.map(starting) } });
  switch (hold?.why) {
    case "stopped": return notice("error", hold.block ? copy.failed : copy.title, hold.block?.reason || copy.text, overallStarts(hold.block?.kind));
    case "asking": return notice("wait", copy.asking, hold.detail ? `${COPY.asking.detail(hold.detail)} ${copy.askingText}` : copy.askingText, [ACTIONS.startAgain]);
    case "no_account": return notice("error", copy.noAccount, COPY.noAccount.text(hold.detail), [ACTIONS.accounts]);
    default: return null;
  }
}

function overallLimitNotice(limit) {
  const until = whenBack(limit);
  return { notice: { id: "pm", tone: "wait", title: `The overall Project Manager is at its usage limit. It answers ${until}`,
    text: COPY.limit.text, steps: [], actions: [] }, hint: COPY.limit.hint(until) };
}
