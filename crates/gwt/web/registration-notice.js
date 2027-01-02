import { createIslandContainer, mountIsland } from "./react/islands.js";
import { say } from "./say.js";

// What a computer that knew registered agents is told once (work-slots
// FR-025), what the overall Project Manager changes for one that worked
// without it (first-run-setup FR-023), and what it is asked once for each
// account of Claude Code (first-run-setup FR-053). The backend keeps saying it
// until the person has read or answered it, so a page that was closed too early
// loses nothing.

function linesOf({ worker_count: count, earlier_personalities: texts }) {
  return [
    say`gwt picks a tool and an account for each task by itself.`,
    [Number.isInteger(count) && say`Tasks at once on this computer: ${count}.`, say`You can change the number in Settings, under Tasks.`].filter(Boolean).join(" "),
    say`The names your agents had stay in the history, and running work goes on.`,
    ...(texts?.length
      ? [say`What you wrote about how each agent should work is no longer used. You can read and copy it in Settings, under Tasks.`]
      : []),
  ];
}

const OVERALL_PM_LINES = [
  say`Write to it here. It passes what you say on to the Project Manager of the right project, and tells you here what comes back.`,
  say`Each project keeps its own Project Manager, its settings and its conversation. Running work goes on.`,
  say`It is one more agent that runs, so it uses some of your plans too.`,
];

const gotIt = field => [{ label: say`Got it`, change: { [field]: true } }];

// The notice of Claude Code itself, which nobody would see in the terminal of
// what gwt starts by itself.
function askedAbout({ account_id, owner, account }) {
  const answer = (label, accept) => ({ label, change: { bypass_answer: { account_id, owner, accept } } });
  return {
    title: say`Let Claude Code run without asking first?`,
    lines: [
      say`Account: ${account}`,
      say`With Yes, Claude Code changes files and runs commands on this computer without asking you before each one. Claude Code recommends this only in a sandbox with restricted internet access, and you take responsibility for what it does.`,
      say`Yes is for this account only, and only for what gwt starts. gwt does not change Claude Code's own settings.`,
      say`With No, Claude Code shows this warning in its own terminal, and the Project Manager or a task waits there until you answer it.`,
      say`Until you answer, gwt starts nothing by itself with this account.`,
    ],
    link: { label: say`What Claude Code says about security`, href: "https://code.claude.com/docs/en/security" },
    buttons: [answer(say`Yes, for this account`, true), answer(say`No, ask me in the terminal`, false)],
  };
}

// One at a time: the next one shows once this one was read. Work can wait for
// the question, so it goes first.
function noticeOf(event) {
  if (event.bypass_question) return askedAbout(event.bypass_question);
  if (event.registration_notice) return { title: say`You no longer register agents`, lines: linesOf(event), buttons: gotIt("registration_notice_read") };
  if (event.overall_pm_notice) return { title: say`One Project Manager for all your projects`, lines: OVERALL_PM_LINES, buttons: gotIt("overall_pm_notice_read") };
  return null;
}

// A second press that was meant for the answer before does not answer for the
// next account.
const NEXT_QUESTION_PAUSE_MS = 800;

export function createRegistrationNotice({ container, send, setTimeoutFn = setTimeout }) {
  let island = null, props = null, last = { kind: "machine_settings" };
  // The question on the screen, whether its answer is on its way, and whether
  // it just took the place of another one.
  let shown = null, sending = false, settling = 0;
  const show = () => {
    const now = { ...props, busy: sending || settling > 0 };
    if (island) island.update(now);
    else island = mountIsland("registration-notice", createIslandContainer(container), now);
  };
  const press = change => {
    sending = Boolean(change.bypass_answer);
    if (sending) show();
    send({ kind: "update_machine_settings", ...change });
  };
  return {
    // The settings with an answer, or only what is asked now (`bypass_notice`).
    receive(said) {
      const pushed = said.kind === "bypass_notice";
      const question = (pushed ? said.question : said.bypass_question) ?? null;
      const id = question && `${question.account_id} ${question.owner ?? ""}`;
      // It says nothing new, and an answer or its error stands there.
      if (pushed && id && id === shown) return;
      const event = pushed ? { ...last, error: undefined, bypass_question: question ?? undefined } : said;
      // The error of another setting is not one of this answer.
      const error = sending && !pushed && question && said.error || "";
      const follows = Boolean(island && id && id !== shown);
      last = event;
      shown = id;
      sending = false;
      const notice = noticeOf(event);
      if (!notice) {
        island?.unmount();
        island = null;
        return;
      }
      props = { link: null, ...notice, id: id ?? notice.title, error, actions: { press } };
      if (follows) {
        settling += 1;
        setTimeoutFn(() => { settling -= 1; if (island) show(); }, NEXT_QUESTION_PAUSE_MS);
      }
      show();
    },
  };
}
