// SPEC #7007 T-014: window_command_error events carry only an internal
// backend message ({ id, operation, message } in protocol.rs — no error
// kind and no retryable flag). The presentation translates each operation
// into the user-visible impact and the next supported action; the
// original wording travels as `details`, so it stays reachable in the
// notification history and the Log surface without becoming the headline
// text (AC-5). Nothing here promises a storage or recovery outcome the
// backend did not state.
const PRESENTATIONS = {
  resize: {
    title: "Resize failed",
    message: "The terminal size may be out of date. Reopen the window to refresh it.",
  },
  input: {
    title: "Input failed",
    message: "Your input did not reach the window. If its agent has ended, write in the conversation of its task: the agent starts again and reads it first.",
  },
  // Issue #9048: nothing failed. The program is not there yet, and what was
  // typed is not kept for it.
  input_while_starting: {
    title: "Still starting",
    message: "Your input was not delivered because the window is still starting. Type it again once it has started.",
    passing: true,
  },
  stop: {
    title: "Stop failed",
    message: "The window could not be stopped and may still be running. You can try stopping it again from the window.",
  },
  // SPEC #3340 FR-012 / AS-08: a restart refusal is written for the user by
  // the backend, so its reason is the headline rather than hidden details.
  restart: {
    title: "Restart failed",
    message: "The agent was not restarted.",
    reasonIsHeadline: true,
    nextAction: "Resume the agent from its Work instead.",
  },
};

const FALLBACK = {
  title: "Window command failed",
  message: "The command was not delivered to the window. Reopen the window and try again.",
};

export function windowCommandErrorPresentation(event) {
  const presentation = PRESENTATIONS[event?.operation] || FALLBACK;
  const details = event?.message ? String(event.message) : null;
  const headline = presentation.reasonIsHeadline && details ? details : presentation.message;
  return {
    key: `window-command:${event?.id}:${event?.operation}`,
    title: presentation.title,
    message: presentation.nextAction ? `${headline} ${presentation.nextAction}` : headline,
    details,
    passing: presentation.passing === true,
  };
}
