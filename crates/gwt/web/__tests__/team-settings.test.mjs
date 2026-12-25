import assert from "node:assert/strict";
import test from "node:test";
import { parseHTML } from "linkedom";

import { createTeamSettings } from "../team-settings.js";
import { createUiStateStore } from "../ui-state-store.js";

const TEAM = {
  schema_version: 1,
  work: [
    { issue: 7, title: "Relay", person: "mio", machine: "mio-mac", this_machine: false, renewed_at: "2026-12-25T01:20:00Z", claimed_until: "2026-12-25T01:50:00Z",
      work: { state: "working", tool: "claude-code", branch: "work/issue-7", pull_request: 12 } },
    { issue: 8, title: "Login", person: "sota", machine: "sota-desk", this_machine: true, renewed_at: "2026-12-25T01:20:00Z", claimed_until: "2026-12-25T01:50:00Z", work: null },
  ],
  hand_overs: [{ issue: 9, title: "Docs", from: "mio", from_this_machine: false, to: "sota", branch: "work/issue-9", offered_at: "2026-12-25T01:00:00Z", reserved_until: "2026-12-26T01:00:00Z", declined: false }],
  not_fresh: [8],
};
const VIEW = {
  repository: "octo/app", visibility: "PRIVATE", board_shared: true, share_progress: false,
  questions_stopped: false, reply_limit: 6, questions: [],
};
const QUESTION = {
  id: "q", issue: 7, from: "mio", to: "sota", to_this_person: true, asked_at: "2026-12-25T01:00:00Z", text: "Which port?",
  replies: [], agent_replies_left: 6, waits_for_this_side: true,
};
const settle = () => new Promise(resolve => setTimeout(resolve, 5));

function setUp({ delivery = "sent" } = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sent = [];
  const replies = createUiStateStore(null);
  const settings = createTeamSettings({ replies, send: message => { sent.push(message); return delivery; } });
  const host = document.querySelector("main");
  let release = settings.mount(host);
  return {
    host, sent,
    text: () => host.textContent,
    labelled: label => host.querySelector(`[aria-label="${label}"]`),
    reopen: () => { release(); release = settings.mount(host); },
    leave: () => release(),
    answer: async (change = {}, id = sent.at(-1).request_id) => {
      replies.update(() => ({ kind: "team", request_id: id, ...VIEW, ...change }));
      await settle();
    },
  };
}

test("GitHub is asked once when the tab opens, and who works on what is named", async () => {
  const { sent, text, answer } = setUp();
  assert.deepEqual(sent, [{ kind: "team", request_id: 1, action: "status" }]);
  assert.match(text(), /Asking GitHub/);
  await answer({ team: TEAM });
  assert.match(text(), /#7 Relay.*mio-mac · working · claude-code · work\/issue-7 · PR #12/);
  assert.match(text(), /#8 Login.*this computer · last heard/);
  assert.match(text(), /mio offered this to sota, on work\/issue-9/);
  assert.match(text(), /did not answer about #8/);
  assert.doesNotMatch(text(), /everybody can read it/);
  assert.equal(sent.length, 1, "nothing polls");
});

test("a switch keeps the people on screen and shows what gwt saved", async () => {
  const { sent, text, labelled, answer } = setUp();
  await answer({ team: TEAM });
  labelled("Stop the questions").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "stop_questions", stopped: true });
  assert.ok(labelled("Stop the questions").disabled, "one press at a time");
  await answer({ questions_stopped: true });
  assert.ok(labelled("Stop the questions").checked);
  assert.match(text(), /Nothing is asked or answered/);
  assert.match(text(), /#7 Relay/);
  labelled("Show how far my work is").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 3, action: "share_progress", enabled: true });
  await answer({ share_progress: false, questions_stopped: true, error: "The setting was not saved: disk full" });
  assert.equal(labelled("Show how far my work is").checked, false);
  assert.match(text(), /disk full/);
});

test("questions say whose turn it is, and what to do at the limit", async () => {
  const { text, answer } = setUp();
  const replies = Array.from({ length: 6 }, (_, id) => ({ id: String(id), from: null, by_person: false, at: "2026-12-25T01:00:00Z", text: "x" }));
  await answer({ visibility: "PUBLIC", questions: [QUESTION, { ...QUESTION, id: "r", from: null, to: "mio", replies, agent_replies_left: 0, waits_for_this_side: false }] });
  assert.match(text(), /everybody can read it/);
  assert.match(text(), /Which port\?mio asks sota, about #7\. No answer yet\./);
  assert.match(text(), /Asked of mio, about #7\. 6 answers\. It waits for the other side\. The agents stopped/);
  assert.match(text(), /Nobody is working now|Connection/);
});

test("a project without GitHub, an unshared Board and a lost connection say so", async () => {
  const { text, answer } = setUp();
  await answer({ repository: null, board_shared: false });
  assert.match(text(), /No GitHub repository/);
  assert.match(text(), /Board is not shared/);
  assert.match(setUp({ delivery: "unavailable" }).text(), /Not connected to gwt/);
});

test("an answer to an older request, or of the project left behind, is dropped", async () => {
  const { text, answer, reopen } = setUp();
  reopen();
  await answer({ repository: "octo/old" }, 1);
  assert.doesNotMatch(text(), /octo\/old/);
  await answer();
  assert.match(text(), /octo\/app/);
});
