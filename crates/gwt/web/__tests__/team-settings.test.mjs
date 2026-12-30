import assert from "node:assert/strict";
import test from "node:test";
import { parseHTML } from "linkedom";

import { createOwnComputers, createTeamSettings, sharingMark } from "../team-settings.js";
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

const OFF = { address: null, this_computer: "desk", computers: [], unreadable: [], waiting: 0, last_success: null, last_error: null };

function setUp({ delivery = "sent", create = createTeamSettings, kind = "team", base = VIEW } = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sent = [];
  const replies = createUiStateStore(null);
  const settings = create({ replies, send: message => { sent.push(message); return delivery; } });
  const host = document.querySelector("main");
  let release = settings.mount(host);
  return {
    host, sent, settings,
    text: () => host.textContent,
    labelled: label => host.querySelector(`[aria-label="${label}"]`),
    reopen: () => { release(); release = settings.mount(host); },
    leave: () => release(),
    answer: async (change = {}, id = sent.at(-1).request_id) => {
      replies.update(() => ({ kind, request_id: id, ...base, ...change }));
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

test("work is offered, taken back and refused from the screen", async () => {
  const opened = [];
  const { host, sent, text, labelled, answer } = setUp({ create: deps => createTeamSettings({ ...deps, openTask: issue => opened.push(issue) }) });
  const button = name => [...host.querySelectorAll("button")].find(({ textContent }) => textContent === name);
  const [offer] = TEAM.hand_overs;
  const withOffer = change => ({ team: { ...TEAM, hand_overs: [{ ...offer, ...change }] } });
  await answer(withOffer({ to_this_person: true }));
  assert.match(text(), /To take it, start the task/);
  button("Open the task").click();
  assert.deepEqual(opened, [9], "taking it is starting the task");
  button("Say no").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "change", issue: 9, change: { kind: "decline" } });
  await answer(withOffer({ to_this_person: true, declined: true }));
  assert.equal(button("Say no"), undefined);

  await answer(withOffer({ to_this_person: false, from_this_machine: true }));
  button("Take back").click();
  assert.deepEqual(sent.at(-1).change, { kind: "withdraw" });
  await answer(withOffer({ to_this_person: null }));
  assert.match(text(), /did not say whether that is you/);
  assert.equal(button("Take back"), undefined);

  const press = () => host.querySelector(".team-offer").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  const asked = sent.length;
  press();
  assert.equal(sent.length, asked, "an empty form asks nothing");
  labelled("Issue number").value = "#12";
  labelled("GitHub account").value = "@mio";
  press();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: asked + 1, action: "change", issue: 12, change: { kind: "hand_over", to: "mio" } });
  labelled("Branch to continue").value = "work/issue-12";
  await answer({ team: TEAM, error: "#12 did not change: mio works on the Issue." });
  assert.equal(labelled("Issue number").value, "#12", "what was typed stays with the reason");
  press();
  assert.equal(sent.at(-1).change.branch, "work/issue-12");
  await answer({ team: TEAM });
  assert.equal(labelled("Issue number").value, "", "the next offer starts empty");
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

// SPEC team-work-on-github FR-036 (AC-025).
test("one switch stops the questions of every project", async () => {
  const { sent, text, labelled, answer } = setUp();
  await answer({ team: TEAM, all_questions_stopped: false });
  labelled("Stop them in every project").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "stop_all_questions", stopped: true });
  await answer({ all_questions_stopped: true, questions_stopped: true });
  assert.ok(labelled("Stop them in every project").checked);
  assert.match(text(), /in any project until you turn this off/);
  assert.doesNotMatch(text(), /in this project until/, "one reason at a time");
  const mark = sharingMark({ ...VIEW, all_questions_stopped: true });
  assert.deepEqual([mark.label, mark.paused], ["Questions stopped", true]);
  assert.match(mark.title, /stopped in every project\./);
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

// SPEC team-work-on-github FR-037 to FR-039.
test("the PM of another person talks with yours after one press, and one press stops it", async () => {
  const { host, sent, text, labelled, answer } = setUp();
  const said = { id: "a", from: "mio", by_person: false, at: "2026-12-25T01:00:00Z", text: "The one\nin the setup guide" };
  await answer({ questions: [{ ...QUESTION, held: "not_agreed", replies: [said, { ...said, id: "b", from: null, text: "Thanks" }, { ...said, id: "c", by_person: true }] }],
    people: [{ account: "mio", talk: "asked" }, { account: "rei", talk: "not_agreed" }, { account: "ken", talk: "of_a_newer_gwt" }] });
  assert.match(text(), /mio's PM asks yours something.*sees none of it until you agree/);
  assert.match(text(), /rei: only answers to your questions/);
  assert.doesNotMatch(text(), /ken/);
  const replies = [...host.querySelectorAll(".team-question-replies li")].map(row => row.textContent);
  assert.match(replies[0], /^mio's PM · .*The one\nin the setup guide$/s);
  assert.match(replies[1], /^Your PM · .*Thanks$/);
  assert.match(replies[2], /^mio · /);
  labelled("Let our PMs talk: mio").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "stop_person", account: "mio", stopped: false });
  assert.ok(labelled("Stop: rei").disabled, "one press at a time");
  await answer({ people: [{ account: "mio", talk: "agreed" }], record: [{ at: said.at, act: "person_agreed", role: "person", with: "mio" }] });
  assert.match(text(), /mio: the PMs talk/);
  assert.match(text(), /You let your PM talk with mio's/);
  assert.equal(labelled("Let our PMs talk: mio"), null);
  labelled("Stop: mio").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 3, action: "stop_person", account: "mio", stopped: true });
  await answer({ people: [{ account: "mio", talk: "stopped" }], record: [{ at: said.at, act: "person_stopped", role: "person", with: "mio" }] });
  assert.match(text(), /mio: stopped/);
  assert.match(text(), /You stopped the questions with mio/);
  assert.equal(labelled("Stop: mio"), null);
  await answer({ people: [{ account: "mio", talk: "stopped" }], record: [{ at: said.at, act: "not_sent", role: "pm", with: "mio", issue: 7 }] });
  assert.match(text(), /to mio about #7 did not go: the questions with mio were stopped/);
});

// SPEC direct-pm-talk.
test("the PMs talk directly after a press for the person and for each new computer", async () => {
  const { sent, text, labelled, answer } = setUp();
  const people = [{ account: "mio", talk: "agreed" }, { account: "rei", talk: "asked" }];
  const mac = { id: "aa", name: "a Mac", number: "11111 00000 00000 22222", connected: true, unused: false, clocks_differ: false };
  const direct = change => ({ people, direct: { people: [], own: [], ...change } });
  const mio = change => direct({ number: "66666 00000 00000 55555", people: [{ account: "mio", wanted: true, told: true, computers: [], offered: [], ...change }] });
  await answer(direct({ hindrance: "app" }));
  assert.ok(labelled("Talk directly: mio").disabled);
  assert.match(text(), /an App stands for no person/);
  await answer(direct({}));
  assert.match(text(), /mio: questions go through GitHub.*sees the addresses of yours, on the internet and in your home/);
  assert.equal(labelled("Talk directly: rei"), null, "their PM may not talk yet");
  labelled("Talk directly: mio").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "talk_directly", account: "mio", enabled: true });

  await answer(mio({ told: false }));
  assert.match(text(), /is told about this computer in the next question/);
  await answer(mio({}));
  assert.match(text(), /number 66666 00000 00000 55555\. The PMs talk directly once mio agrees, too/);
  await answer(mio({ computers: [mac], offered: [{ ...mac, id: "bb", number: "22222 00000 00000 22222", connected: false }] }));
  assert.match(text(), /mio: the PMs talk directly.*a Mac, number 11111 00000 00000 22222: connected now\./);
  assert.match(text(), /mio offers a computer: a Mac, number 22222 00000 00000 22222If you do not know of it/);
  labelled("Talk directly: mio, 22222 00000 00000 22222").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 3, action: "agree_to_computer", account: "mio", computer: "bb" });
  await answer(mio({ computers: [{ ...mac, connected: false, clocks_differ: true }] }));
  assert.match(text(), /connects when there is something to say; its clock and the one here may differ/);
  await answer(mio({ computers: [{ ...mac, connected: false, unused: true }] }));
  assert.match(text(), /mio: the PMs talk directly/);
  assert.match(text(), /mio's computer was away for long: a Mac, number 11111 00000 00000 22222Nothing comes from it/);
  assert.ok(labelled("Talk directly: mio, 11111 00000 00000 22222"));
  labelled("End direct talk: mio").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 4, action: "talk_directly", account: "mio", enabled: false });
});

test("a lost computer is taken back with a second press", async () => {
  const { host, sent, text, labelled, answer } = setUp();
  const own = [{ id: "cc", name: "a Windows PC", number: "33333 00000 00000 33333", connected: false, unused: false, clocks_differ: false }];
  await answer({ direct: { people: [], own, problem: "disk full" } });
  assert.match(text(), /tries again in a minute: disk full/);
  labelled("Take back: 33333 00000 00000 33333").click();
  await settle();
  assert.equal(sent.length, 1, "nothing is done yet");
  assert.match(text(), /This cannot be undone/);
  [...host.querySelectorAll("button")].find(({ textContent }) => textContent === "Take it back for good").click();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "take_back_computer", computer: "cc" });
});

test("a direct question says that it is not on GitHub, and what did not arrive", async () => {
  const { text, answer } = setUp();
  const reply = { id: "a", from: null, by_person: false, at: "2026-12-25T01:00:00Z", text: "8080", direct: "dropped" };
  await answer({ questions: [{ ...QUESTION, from: null, to: "mio", direct: "waiting", agent_replies_left: 0, replies: [reply] }],
    record: [{ at: reply.at, act: "direct_agreed", role: "person", with: "mio" }] });
  assert.match(text(), /Tell your PM if it should ask again\. It goes directly, not through GitHub\. Its arrival is not confirmed yet\./);
  assert.match(text(), /arrival was not confirmed, and it is not sent any more/);
  assert.match(text(), /You let the PMs talk directly with mio's computer/);
  await answer({ questions: [{ ...QUESTION, from: null, to: "mio", direct: "refused" }] });
  assert.match(text(), /The other computer did not take it, and it is not sent again\./);
});

// SPEC team-work-on-github FR-043 and FR-046.
test("work that meets here and a post that waits for a press are named", async () => {
  const { text, answer } = setUp();
  const meet = { issue: 7, title: "Relay", person: "mio", machine: "mio-mac", branch: "work/issue-7", branch_here: "work/issue-9", issue_here: 9, same_issue: false, files: ["src/a.rs", "src/b.rs"], more_files: 3 };
  await answer({ team: { ...TEAM, overlaps: [meet, { ...meet, branch_here: "work/issue-7-b", issue_here: 7, same_issue: true, files: [], more_files: 0 }] },
    unsent: [{ question: "u", to: "mio", issue: 7, text: "Who changes src/a.rs?" }] });
  assert.match(text(), /#9 here, on work\/issue-9, changes the same files: src\/a\.rs, src\/b\.rs and 3 more files\./);
  assert.match(text(), /work\/issue-7-b here works on the same task\./);
  assert.match(text(), /Who changes src\/a\.rs\?Not sent yet\. Your PM wants to tell mio's PM this, about #7\. Answer under "Needs you"\./);
});

// SPEC request-task-sharing FR-033 and FR-036.
test("a question between two own computers says so and needs no Discussion", async () => {
  const { host, text, answer } = setUp();
  const at = "2026-12-25T01:00:00Z";
  await answer({ board_shared: false, questions: [{ ...QUESTION, from: "laptop", to: "desk", own_computers: true, agent_replies_left: 0 }],
    record: [{ at, act: "asked", role: "pm", by: "laptop", own_computers: true }] });
  assert.match(text(), /laptop asks desk, about #7.*Tell your PM if it should ask again\. Between your computers, through the repository only you can read\./);
  assert.doesNotMatch(text(), /Comment in the Discussion/);
  assert.match(text(), /Your own computers ask each other once they are connected/);
  assert.match(labelledRecord(host).textContent, /laptop's PM asked the other sideDec 25, .* · between your computers/);
});

test("the record says who did what, on which computer, and what an answer cost", async () => {
  const { host, text, answer } = setUp();
  await answer({ questions: [{ ...QUESTION, spent: { new: 3400, cached: 212000 } }] });
  assert.match(text(), /Your PM's answers used about 3,400 tokens, and 212,000 read again from the cache\./);
  assert.equal(labelledRecord(host), null, "nothing happened yet");
  const at = "2026-12-25T01:00:00Z";
  await answer({ record: [
    { at, act: "questions_stopped", role: "person", machine: "desk" },
    { at, act: "closed", role: "pm", by: "mio", with: "sota", issue: 7, ending: "resolved" },
    { at, act: "answered", role: "pm", with: "mio", issue: 7, spent: { new: 900, cached: 0 } },
    { at, act: "taken_up", role: "pm", by: "sota", machine: "sota-desk", issue: 9 },
    { at, act: "change_asked", role: "pm", machine: "desk", with: "laptop", own_computers: true },
    { at, act: "of_a_newer_gwt", role: "pm" },
  ] });
  const rows = [...labelledRecord(host).querySelectorAll(".settings-card > *")].map(row => row.textContent);
  assert.equal(rows.length, 5);
  assert.match(rows[0], /^You stopped the questions.* · desk$/);
  assert.match(rows[1], /^mio's PM closed the question to sota about #7: answered/);
  assert.match(rows[2], /^Your PM answered mio about #7.*about 900 tokens$/);
  assert.match(rows[3], /^sota's PM took #9 up.*sota-desk$/);
  assert.match(rows[4], /^Your PM asked laptop to change a request.*between your computers · desk$/);
});

test("a project without GitHub, an unshared Board and a lost connection say so", async () => {
  const { text, answer } = setUp();
  await answer({ repository: null, board_shared: false });
  assert.match(text(), /No GitHub repository/);
  assert.match(text(), /messages between agents are not shared there/);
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

test("a section goes on after the connection was away, and says when a change may be lost", async () => {
  const { sent, text, labelled, answer, settings, reopen, leave } = setUp();
  settings.connected();
  assert.deepEqual(sent.at(-1), { kind: "team", request_id: 2, action: "status" }, "the answer to the first one never comes");
  await answer({ team: TEAM });
  assert.match(text(), /#7 Relay/);
  settings.connected();
  assert.equal(sent.length, 2, "nothing was on its way, so GitHub is not asked");
  labelled("Stop the questions").click();
  settings.connected();
  assert.deepEqual(sent.slice(2).map(message => message.action), ["stop_questions", "status"], "a change is not sent twice");
  await answer({ team: TEAM });
  assert.match(text(), /connection was lost, so this change may not have been made/);
  assert.equal(labelled("Stop the questions").disabled, false);
  labelled("Stop the questions").click();
  await answer({ team: TEAM, questions_stopped: true });
  assert.doesNotMatch(text(), /connection was lost/);
  reopen();
  leave();
  const asked = sent.length;
  settings.connected();
  assert.equal(sent.length, asked, "a closed section asks nothing");
});

test("closing one of two windows does not leave the other one asking for ever", async () => {
  const { host, text, answer, settings } = setUp();
  const other = settings.mount(host.ownerDocument.body.appendChild(host.ownerDocument.createElement("section")));
  other();
  await answer({ team: TEAM });
  assert.match(text(), /#7 Relay/);
});

const labelledRecord = host => host.querySelector('[aria-label="Record"]');

const ownComputers = options => setUp({ create: createOwnComputers, kind: "own_machines", base: OFF, ...options });
const ON = { address: "https://example.com/me/shared.git", last_success: "2026-12-25T01:20:00Z" };

test("an address is sent once it is entered, and a refused one stays in the field", async () => {
  const { host, sent, text, labelled, answer } = ownComputers();
  assert.deepEqual(sent, [{ kind: "own_machines", request_id: 1, action: "status" }]);
  await answer();
  assert.match(text(), /only you can read/);
  const connect = host.querySelector("button[type=submit]");
  assert.ok(connect.disabled);
  const field = labelled("Repository address");
  field.value = ON.address;
  field.dispatchEvent(new window.Event("input", { bubbles: true }));
  await settle();
  assert.ok(!connect.disabled);
  host.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "own_machines", request_id: 2, action: "connect", address: ON.address });
  assert.match(text(), /Asking…/);
  await answer({ error: "The address did not answer, so nothing was changed: refused" });
  assert.match(text(), /nothing was changed/);
  assert.equal(labelled("Repository address").value, ON.address);
  await answer(ON);
  assert.match(text(), /shared\.gitConnected\. Last exchange/);
  assert.match(text(), /No other computer yet/);
});

// SPEC request-task-sharing FR-040.
test("one press connects, and says before it that a repository is created", async () => {
  const { host, sent, text, answer } = ownComputers();
  await answer({ this_computer: "desk", computers: [], unreadable: [] });
  assert.match(text(), /The first time, gwt creates the private repository gwt-my-computers in your GitHub account/);
  assert.equal(sent.length, 1, "nothing is created before the press");
  assert.ok(!host.querySelector("details").hasAttribute("open"), "an address of one's own is the second way");
  [...host.querySelectorAll("button")].find(button => button.textContent === "Connect my computers").click();
  assert.equal(sent.at(-1).action, "connect_mine");
  await answer({ ...ON, address: "https://github.com/octo/gwt-my-computers.git" });
  assert.match(text(), /No other computer yetPress Connect my computers there too/);
});

test("the other computers, one that cannot be read and a failed exchange are all shown", async () => {
  const { host, sent, text, answer } = ownComputers();
  await answer({ ...ON, waiting: 1, computers: [{ name: "laptop", changed_at: "2026-12-25T01:10:00Z",
    requests: [{ title: "Order the desk", goal: "A desk before May", status: "waiting", next: "The size of the room", change_waiting: true }],
    work: [{ issue: 7, title: "Fix the login", state: "needs_person", doing: "Reading the log" }, { issue: 9, title: "Write the guide", state: "queued" }] },
  { name: "tablet", changed_at: "2026-12-25T01:10:00Z", older_gwt: true, requests: [], work: [] }],
    unreadable: [{ machine: "m-2", reason: "made by another version of gwt" }] });
  assert.match(text(), /laptop1 request · 2 working on tasks · last change/);
  const [contents, ...more] = host.querySelectorAll("details");
  assert.equal(more.length, 0, "a computer without anything has nothing to open");
  assert.ok(!contents.hasAttribute("open"));
  assert.match(contents.textContent, /Order the deskWaitingA desk before MayWhy it waits: The size of the roomA change asked from here/);
  assert.match(contents.textContent, /#7 Fix the loginNeeds you thereReading the log#9 Write the guideQueued$/);
  assert.match(text(), /tablet0 requests.*Update gwt on tablet\. Its older gwt cannot read/);
  assert.doesNotMatch(text(), /Update gwt on laptop/);
  assert.match(text(), /cannot be readmade by another version/);
  assert.match(text(), /1 change asked of another computer/);
  assert.doesNotMatch(text(), /No other computer yet/);
  const press = name => [...host.querySelectorAll("button")].find(button => button.textContent === name).click();
  press("Exchange now");
  assert.equal(sent.at(-1).action, "sync");
  await answer({ ...ON, last_error: "unreachable: no route" });
  assert.match(text(), /Not reached\. Last exchange.*unreachable: no route/);
  press("Turn off");
  assert.equal(sent.at(-1).action, "turn_off");
  await answer();
  assert.match(text(), /Share between my computers/);
  assert.match(ownComputers({ delivery: "unavailable" }).text(), /Not connected to gwt.*The state is not known/);
});

// SPEC team-work-on-github FR-035 (AC-024).
test("the mark says what is shared, and is absent when only claims are", () => {
  const sent = [];
  createTeamSettings({ send: message => sent.push(message), replies: createUiStateStore(null) }).askSharing();
  assert.deepEqual(sent, [{ kind: "team", request_id: 0, action: "sharing" }]);
  assert.equal(sharingMark({ ...VIEW, board_shared: false }), null);
  assert.equal(sharingMark({ ...VIEW, repository: null }), null);
  assert.deepEqual(sharingMark(VIEW), { label: "Shared through GitHub", paused: false,
    title: "octo/app shares the Board and questions between PMs. Open the Team settings" });
  const all = sharingMark({ ...VIEW, visibility: "PUBLIC", share_progress: true, questions_stopped: true });
  assert.deepEqual([all.label, all.paused], ["Questions stopped", true]);
  assert.equal(all.title, "octo/app shares the Board and questions between PMs, and how far running work is. Everybody can read it. " +
    "Questions between PMs are stopped. Open the Team settings");
  assert.equal(sharingMark({ ...VIEW, board_shared: false, share_progress: true, questions_stopped: true }).paused, false, "without the Board there are no questions");
});
