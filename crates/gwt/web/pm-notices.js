import { formatClockTime } from "./time-format.js";
import { say, said } from "./say.js";

// Why a project's PM does not answer (pm-conversation-home FR-040, FR-042):
// one line at the end of its chat with what puts it right, and a few words
// under the box that say what happens to a message sent now. Both come from
// the read of the conversation, so nothing here asks for anything. `account`
// marks what the notice on the project's chosen accounts tells already.

const COPY = {
  limit: {
    title: until => until ? say`The PM is at its usage limit. It answers ${until}` : say`The PM is at its usage limit. It answers when the limit resets`,
    text: say`What you send is kept, and it reads it then, in the order you wrote it. Tasks at the same limit wait too; the others go on.`,
    hint: until => until ? say`You can send now. The PM reads it ${until}.` : say`You can send now. The PM reads it when the limit resets.`,
    held: until => until ? say`Kept. The PM reads it ${until}.` : say`Kept. The PM reads it when the limit resets.`,
  },
  starting: { hint: say`The PM is starting. You can send in a moment.` },
  stopped: {
    title: say`The PM is not running`,
    text: say`Nobody reads what you write here until it runs. The running tasks go on.`,
    failed: say`The PM could not start`,
    hint: say`The PM is not running, so nothing can be sent.`,
  },
  asking: {
    title: say`The PM waits for your answer in its terminal`,
    text: say`It asks for something that has to be answered there.`,
    detail: detail => say`It says: ${said(detail)}`,
    hint: say`The PM waits in its terminal. What you send now goes to what it asks there.`,
  },
  signedOut: {
    title: tool => say`The PM is signed out of ${tool}`,
    text: say`Sign in again, then send a message here, and the PM goes on.`,
    hint: say`The PM is signed out. Sign in again before you send.`,
  },
  noAccount: {
    title: say`The PM has no account it can go on with`,
    text: detail => { const read = said(detail); return read === detail ? `${detail.charAt(0).toUpperCase()}${detail.slice(1)}` : read; },
    hint: say`You can send now. It is kept until the PM goes on.`,
    held: say`Kept. The PM reads it once it goes on.`,
  },
  overall: {
    title: say`The overall Project Manager is not running`,
    failed: say`The overall Project Manager could not start`,
    text: say`What you send is kept, and it reads it once it runs. The PM of each project goes on.`,
    asking: say`The overall Project Manager waits for an answer in its terminal`,
    askingText: say`Start it again to go on.`,
    noAccount: say`The overall Project Manager has no account it can go on with`,
    hint: say`You can send now. It is kept until the overall Project Manager runs.`,
  },
  heldNext: say`Kept. The PM reads it next.`,
  asked: say`Starting…`,
};

const ACTIONS = {
  start: { id: "pm-start", label: say`Start the PM` },
  again: { id: "pm-start", label: say`Try again` },
  settings: { id: "pm-settings", label: say`Open PM settings` },
  accounts: { id: "pm-accounts", label: say`Open accounts` },
  terminal: { id: "pm-terminal", label: say`Open its terminal` },
  startAgain: { id: "overall-start", label: say`Start again` },
  startOver: { id: "overall-start-over", label: say`Start a new conversation` },
  project: { id: "open-project", label: say`Open the project` },
};

const whenBack = limit => (limit.returns_at ? formatClockTime(limit.returns_at).text : "");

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
    const reason = [said(block?.reason), canStart ? "" : said(block.required_operation)].filter(Boolean);
    return view({ title: block ? COPY.stopped.failed : COPY.stopped.title, text: said(start?.error) || reason[0] || COPY.stopped.text,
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
    notice: { id: "pm", tone, title, text: said(start?.error) || text, steps: [], actions: actions.map(starting) } });
  switch (hold?.why) {
    case "stopped": return notice("error", hold.block ? copy.failed : copy.title, said(hold.block?.reason) || copy.text, overallStarts(hold.block?.kind));
    case "asking": return notice("wait", copy.asking, hold.detail ? `${COPY.asking.detail(hold.detail)} ${copy.askingText}` : copy.askingText, [ACTIONS.startAgain]);
    case "no_account": return notice("error", copy.noAccount, COPY.noAccount.text(hold.detail), [ACTIONS.accounts]);
    default: return null;
  }
}

function overallLimitNotice(limit) {
  const until = whenBack(limit);
  return { notice: { id: "pm", tone: "wait", 
    title: until ? say`The overall Project Manager is at its usage limit. It answers ${until}` : say`The overall Project Manager is at its usage limit. It answers when the limit resets`,
    text: COPY.limit.text, steps: [], actions: [] }, hint: COPY.limit.hint(until) };
}
