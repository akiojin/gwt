import assert from "node:assert/strict";
import test from "node:test";
import { parseHTML } from "linkedom";

import { conditionText, createPmOverview, createPmReview, createStandingInstructions } from "../pm-overview.js";
import { createUiStateStore } from "../ui-state-store.js";
import { flip, settle } from "./settings-harness.mjs";
import { shownIn, typeInto } from "./type-into.mjs";

function page(create, more = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sent = [], replies = createUiStateStore(null), host = document.querySelector("main");
  const section = create({ replies, send: message => { sent.push(message); }, ...more });
  return {
    host, sent, section, text: () => host.textContent,
    named: label => host.querySelector(`[aria-label="${label}"]`),
    button: name => [...host.querySelectorAll("button")].find(item => item.textContent === name),
    answer: async view => {
      const { kind, request_id } = sent.at(-1);
      replies.update(() => ({ kind, request_id, ...view }));
      await settle();
    },
  };
}

// settings-and-profiles FR-039.
test("every Project Manager is listed with how it is and the way to it", async () => {
  const went = [], listeners = new Set();
  const { host, sent, section, text, named, button, answer } = page(createPmOverview, { projectKey: "a",
    changes: listener => { listeners.add(listener); return () => listeners.delete(listener); },
    open: { home: () => went.push("home"), chat: key => went.push(`chat ${key}`), fix: key => went.push(`fix ${key}`) } });
  const release = section.mount(host);
  assert.deepEqual(sent, [{ kind: "load_pm_overview", request_id: 1 }]);
  await answer({ overall_on: false, projects: [
    { project_key: "a", name: "Alpha", state: "running" },
    { project_key: "b", name: "Beta", state: "waiting", detail: "Trust this folder?" },
    { project_key: "c", name: "Gamma", state: "blocked", detail: "the tool is not installed.", next_step: "Install it." },
  ] });
  assert.match(text(), /Overall PM.*Not in use on this computer/);
  assert.equal(button("Open Home"), undefined);
  assert.match(text(), /AlphaRunning/);
  assert.match(text(), /BetaNeeds you in its terminal: Trust this folder\?/);
  assert.match(text(), /GammaIt could not start: the tool is not installed\. Install it\./);
  assert.equal(host.querySelectorAll('[data-kind="error"]').length, 1);
  named("Open the chat with the PM of Beta").click();
  named("Fix the PM of Gamma").click();

  for (const listener of listeners) listener();
  await settle();
  assert.equal(sent.length, 2, "asked again when the list of projects changed");
  assert.match(text(), /Alpha/, "what is known stays meanwhile");
  await answer({ overall_on: true, overall: { project_key: "o", name: "Overall PM", state: "limit" }, projects: [] });
  assert.match(text(), /At its limit\. It goes on when the limit resets\./);
  button("Open Home").click();
  assert.deepEqual(went, ["chat b", "fix c", "home"]);
  release();
  assert.equal(listeners.size, 0, "nothing is asked once the section is closed");
});

test("the project on screen is put right below, and a limit names its time", async () => {
  const { host, section, named, answer } = page(createPmOverview, { projectKey: "a", changes: () => () => {}, open: {} });
  section.mount(host);
  await answer({ overall_on: true, projects: [{ project_key: "a", name: "Alpha", state: "blocked", detail: "x", next_step: "y" }] });
  assert.equal(named("Fix the PM of Alpha"), null);
  assert.equal(host.querySelector('[data-pm-row="overall"] [data-pm-state]').textContent, "Starting");
  assert.match(conditionText({ state: "limit", returns_at: new Date(Date.now() + 60_000).toISOString() }), /It goes on (today|tomorrow) at \d\d:\d\d\.$/);
  assert.equal(conditionText({ state: "stopped" }), "Not running");
});

// settings-and-profiles FR-039.
test("an overall PM that could not start is started again from its row", async () => {
  const starts = createUiStateStore(null);
  const { sent, section, text, button, answer } = page(createPmOverview, { projectKey: "a", starts, changes: () => () => {}, open: {} });
  section.mount(document.querySelector("main"));
  const stopped = block => ({ overall_on: true, projects: [], overall: { project_key: "o", name: "Overall PM", state: "blocked", detail: "claude ended at once", next_step: "Use Restart", block } });
  await answer(stopped("launch_failed"));
  assert.match(text(), /It could not start: claude ended at once\./);
  assert.doesNotMatch(text(), /Use Restart/, "that way is a project's");
  assert.ok(button("Start a new conversation"));
  button("Start again").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "start_overall_pm", request_id: 1 });
  assert.equal(button("Starting…").disabled, true);
  starts.update(() => ({ request_id: 1, error: "Finish the project migration." }));
  await settle();
  assert.match(text(), /Finish the project migration\./);
  assert.equal(sent.at(-1).kind, "load_pm_overview", "how it is now is read again");
  await answer(stopped("registration_review"));
  assert.equal(button("Start again"), undefined, "the earlier conversation is not taken blindly");
  button("Start a new conversation").click();
  assert.deepEqual(sent.at(-1), { kind: "start_overall_pm", request_id: 2, new_conversation: true });
});

const item = (id, text, more = {}) => ({ id, text, added_at: "2026-12-26T01:00:00Z", in_settings: true, ...more });
const lists = (every = [], own = [], told = []) => ({ lists: [
  { scope: "every_project", items: every }, { scope: "overall_pm", items: told }, { scope: "project", items: own }] });

// settings-and-profiles FR-040.
test("an instruction for every project is added, kept while refused, and withdrawn", async () => {
  const { host, sent, section, text, named, button, answer } = page(createStandingInstructions);
  section.mount(host);
  assert.deepEqual(sent, [{ kind: "standing_instructions", request_id: 1, action: "status" }]);
  await answer(lists([], [item("p", "Only here")]));
  assert.match(text(), /None yet/);
  assert.doesNotMatch(text(), /Only here/);
  const field = named("New standing instruction"), add = async () => {
    host.querySelector("[data-standing-instructions] form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
    await settle();
  };
  assert.ok(button("Add").disabled);
  typeInto(field, "Report in Japanese");
  await settle();
  await add();
  assert.deepEqual(sent.at(-1), { kind: "standing_instructions", request_id: 2, action: "add", scope: "every_project", text: "Report in Japanese" });
  await answer({ ...lists(), error: "Not saved: the disk is full" });
  assert.match(text(), /the disk is full/);
  assert.equal(shownIn(field), "Report in Japanese", "the words stay until they are saved");
  await add();
  await answer(lists([item("e", "Report in Japanese")], [], [item("t", "Ask before a release", { in_settings: false, issues: [7], added_at: "2026-12-25T01:00:00Z" })]));
  assert.equal(shownIn(field), "");
  assert.match(text(), /Report in JapaneseAdded Dec 26.*Ask before a releaseSaid to the overall PM on Dec 25/);
  named("Withdraw: Report in Japanese").click();
  assert.deepEqual(sent.at(-1), { kind: "standing_instructions", request_id: 4, action: "withdraw", scope: "every_project", id: "e" });
  await answer(lists([], [], [item("t", "Ask before a release", { in_settings: false, issues: [7] })]));

  named("Withdraw: Ask before a release").click();
  await settle();
  assert.equal(sent.length, 4, "asked first when a task may start because of it");
  assert.match(named("Withdraw this instruction?").textContent, /#7 may start by itself because of it/);
  [...named("Withdraw this instruction?").querySelectorAll("button")].at(-1).click();
  assert.deepEqual(sent.at(-1), { kind: "standing_instructions", request_id: 5, action: "withdraw", scope: "overall_pm", id: "t" });
});

test("a project shows its own, names the others, and changes nothing it cannot read", async () => {
  const { host, sent, section, text, named, button, answer } = page(createStandingInstructions);
  let opened = 0;
  section.mount(host, { project: true, openOther: () => { opened += 1; } });
  await answer(lists([item("e", "Everywhere")], [item("p", "Only here", { in_settings: false })]));
  assert.match(text(), /1 more for every project is in gwt settings/);
  assert.match(text(), /Only hereSaid to the PM on Dec 26/);
  assert.doesNotMatch(text(), /Everywhere/);
  button("gwt settings").click();
  assert.equal(opened, 1);
  section.refresh();
  await answer({ lists: [{ scope: "every_project", items: [] }, { scope: "project", items: [], unreadable: true }] });
  assert.match(text(), /could not be read/);
  assert.doesNotMatch(text(), /None yet/);
  assert.ok(named("New standing instruction").disabled);
  assert.equal(sent.length, 2);
});

test("the words of an instruction stay when its section closes and opens again", async () => {
  const { host, sent, section, named, button, answer } = page(createStandingInstructions);
  const went = [];
  let release = section.mount(host, { project: true, openOther: () => went.push("first") });
  await answer(lists());
  typeInto(named("New standing instruction"), "Report in Japanese");
  await settle();
  release();
  assert.equal(host.textContent, "");
  const everywhere = section.mount(host);
  await answer(lists());
  assert.equal(shownIn(named("New standing instruction")), "", "those for every project are written elsewhere");
  everywhere();
  release = section.mount(host, { project: true, openOther: () => went.push("second") });
  await answer(lists());
  assert.equal(shownIn(named("New standing instruction")), "Report in Japanese");
  button("gwt settings").click();
  assert.deepEqual(went, ["second"]);

  host.querySelector("[data-standing-instructions] form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await settle();
  const { request_id } = sent.at(-1), asked = sent.length;
  release();
  section.mount(host, { project: true });
  assert.equal(sent.length, asked, "the answer to the change brings the list");
  await answer({ ...lists(), error: "Not saved: the disk is full" });
  assert.equal(sent.at(-1).request_id, request_id);
  assert.match(host.textContent, /the disk is full/);
  assert.equal(shownIn(named("New standing instruction")), "Report in Japanese");
});

const rule = (id, kind, text, more = {}) => item(id, text, { rule: kind, ...more });

// settings-and-profiles FR-047.
test("a rule is added, changed and removed under its kind, apart from the instructions", async () => {
  const { host, sent, section, text, named, button, answer } = page(createStandingInstructions);
  const rules = () => host.querySelector("[data-rules]");
  const submit = async form => { form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })); await settle(); };
  const request = message => { const { kind: _kind, request_id: _id, ...asked } = message; return asked; };
  section.mount(host);
  const held = rule("a", "ask_first", "Closing Issues", { in_settings: false, stops: [{ operation: "issue.close", words: "close an Issue" }, { operation: "pr.close", words: "close a pull request" }] });
  await answer(lists([rule("g", "go_ahead", "Everything else"), held, rule("n", "never", "Force push"), item("e", "Report in Japanese")]));
  assert.deepEqual([...rules().querySelectorAll("[data-rule-group]")].map(group => group.dataset.ruleGroup), ["never", "ask_first", "go_ahead"], "the strictest first");
  assert.match(rules().textContent, /Closing IssuesYou approved it on Dec 26.*gwt stops AI before it can: close an Issue, close a pull request/);
  assert.doesNotMatch(rules().textContent, /Report in Japanese/);
  assert.doesNotMatch(host.querySelector("[data-standing-instructions]").textContent, /Force push|Closing Issues/);

  // The words stay until gwt has them, and its refusal stands where it was pressed.
  typeInto(named("New rule"), " Fixes that\n pass ");
  [...rules().querySelectorAll(".rule-add button")].find(node => node.textContent === "Go ahead").click();
  await settle();
  await submit(rules().querySelector(".rule-add form"));
  assert.deepEqual(request(sent.at(-1)), { action: "add_rule", scope: "every_project", text: "Fixes that pass", rule: "go_ahead" });
  await answer({ ...lists([held]), error: "There are too many rules to follow at once." });
  assert.match(rules().querySelector('[role="alert"]').textContent, /too many rules/);
  assert.equal(host.querySelector('[data-standing-instructions] [role="alert"]'), null);
  assert.match(shownIn(named("New rule")), /Fixes that/);

  // A change takes away what gwt stops, and never adds to it.
  named("Change: Closing Issues").click();
  await settle();
  const form = host.querySelector(".rule-edit form"), [, pulls] = form.querySelectorAll('input[type="checkbox"]');
  assert.equal(form.querySelectorAll('input[type="checkbox"]').length, 2);
  pulls.checked = false;
  pulls.dispatchEvent(new window.Event("click", { bubbles: true }));
  [...form.querySelectorAll("button")].find(node => node.textContent === "Never").click();
  await settle();
  await submit(host.querySelector(".rule-edit form"));
  assert.deepEqual(request(sent.at(-1)), { action: "change_rule", scope: "every_project", id: "a", text: "Closing Issues", rule: "never", stops: ["issue.close"] });
  await answer(lists([rule("b", "never", "Closing Issues")]));
  assert.equal(host.querySelector(".rule-edit"), null);

  named("Remove: Closing Issues").click();
  assert.deepEqual(request(sent.at(-1)), { action: "withdraw", scope: "every_project", id: "b" });
  await answer(lists());
  assert.match(rules().textContent, /None yet/);
  assert.equal(button("Start a new record"), undefined);
  assert.match(text(), /Standing instructions/);
});

test("rules that cannot be read say what is stopped, where the file is and the way out", async () => {
  const { host, sent, section, named, button, answer } = page(createStandingInstructions);
  section.mount(host, { project: true, openOther() {} });
  const lost = scope => ({ scope, items: [], unreadable: true, file: `~/.gwt/${scope}/user-instructions.json` });
  await answer({ lists: [{ scope: "every_project", items: [rule("n", "never", "Force push")] }, lost("project")] });
  const notice = host.querySelector("[data-rules] .rule-unread");
  assert.match(notice.textContent, /AI cannot do what a rule may hold back.*put it back.*Start a new record/s);
  assert.match(notice.textContent, /~\/\.gwt\/project\/user-instructions\.json/);
  assert.match(host.querySelector("[data-rules]").textContent, /1 more for every project is in gwt settings/);
  assert.ok(named("New rule").disabled);
  button("Start a new record").click();
  assert.equal(sent.at(-1).action, "start_anew");
  assert.equal(sent.at(-1).scope, "project");
  // One for every project holds this one back too.
  await answer({ lists: [lost("every_project"), { scope: "project", items: [] }] });
  assert.match(host.querySelector(".rule-unread").textContent, /every_project/);
  assert.equal(named("New rule").disabled, false);
  button("Start a new record").click();
  assert.equal(sent.at(-1).scope, "every_project");
  // A file that is gone is said to be, and no old file is promised.
  await answer({ lists: [{ scope: "every_project", items: [] }, { ...lost("project"), missing: true }] });
  assert.match(host.querySelector(".rule-unread").textContent, /is missing\.There were rules in it\. Until.*AI cannot do.*put it back.*~\/\.gwt\/project/s);
  assert.doesNotMatch(host.querySelector(".rule-unread").textContent, /old file/);
  assert.ok(button("Start a new record"));
  // The empty list says why it is empty and where the old record is.
  await answer({ lists: [{ scope: "every_project", items: [] }, { scope: "project", items: [], put_aside: "~/.gwt/x/user-instructions.unreadable-1.json" }] });
  assert.equal(host.querySelector(".rule-unread"), null);
  const aside = () => host.querySelector("[data-rules-aside]");
  assert.match(aside().textContent, /not in use until you add them again.*~\/\.gwt\/x\/user-instructions\.unreadable-1\.json/s);
  section.refresh();
  await answer(lists());
  assert.equal(aside(), null);
});

test("a request that waits for the connection is not asked twice", async () => {
  const sent = [], replies = createUiStateStore(null);
  page(createStandingInstructions);
  const section = createStandingInstructions({ replies, send: message => { sent.push(message); return "queued"; } });
  section.mount(document.querySelector("main"));
  section.connected();
  assert.equal(sent.length, 1);
});

const times = (count, median, longest) => ({ count, median_seconds: median, longest_seconds: longest });
const evaluation = {
  overruled: { undone: 1, kept: 3, taken_up_again: 0, other_than_recommended: 1, recommendations: 6 },
  questions: { asked: 8, answered: 6, as_recommended: 4, needless: 1 },
  waits: { answered: times(5, 720, 7200), waiting: 1, longest_waiting_seconds: 10_800, not_written_down: 2 },
  levels: null, replies: times(0, null, null), unread: ["The results of the work could not be read: locked"], not_counted: ["What you said"],
};
const finding = (id, kind, what = "It was <b>not</b> done.") => ({ id, kind, what, should: "Wait for the merge.",
  about: { label: "A progress report", at: "2026-12-29T01:00:00Z", text: "#12 is done." }, evidence: [{ label: "What gwt knows of Issue #12", text: "open" }] });
const check = (more = {}) => ({ id: "c", at: "2026-12-29T02:00:00Z", why: "release", version: "9.200.0", tool: "Codex", same_tool: false, records: 40, left: 2, findings: [], states: [], ...more });

// pm-evaluation-and-audit AC-003, AC-012.
test("how each Project Manager did opens for one project at a time", async () => {
  const { host, sent, section, text, named, button, answer } = page(createPmReview);
  section.mount(host);
  assert.deepEqual(sent, [{ kind: "pm_review", request_id: 1, action: "status" }]);
  const projects = [
    { project_key: "a", name: "Alpha", running: false, last: { at: new Date(Date.now() - 7_200_000).toISOString(), tool: "Codex", findings: 2, unanswered: 1 } },
    { project_key: "b", name: "Beta", running: false, waits_because: "Near its limits." },
  ];
  await answer({ enabled: true, projects });
  assert.match(text(), /AlphaChecked 2 hours ago by Codex: 2 findings\. 1 waits for the PM\./);
  assert.match(text(), /BetaNear its limits\./);
  assert.equal(host.querySelector("[data-pm-review-shown]"), null, "nothing is open at first");

  named("Show how the PM of Alpha did").click();
  assert.deepEqual(sent.at(-1), { shown: "a", kind: "pm_review", request_id: 2, action: "status" });
  const questions = [{ id: "q", question: "Blue or green?", answer: "Green", answered_at: "2026-12-28T01:00:00Z", needless: false }];
  const checks = { changed_outside: false, audits: [
    check({ findings: [finding("f", "said_done_but_is_not"), finding("g", "old_information")], states: [
      { state: "waits_for_user", says: "Said to be done, but is not", important: true, reply: { text: "It was merged." } },
      { state: "waits_for_pm", says: "Acted on old information", important: false }] }),
    check({ id: "d", same_tool: true, why: "day", left: 0 })] };
  await answer({ enabled: true, projects, shown: { project_key: "a", evaluation, questions, checks } });
  assert.match(text(), /You decided otherwise2You undid 1 of 4 changes/);
  assert.match(text(), /Usually 12 min5 answers, the longest after 2 h\. 1 waits now, for up to 3 h\. 2 answers not written down yet\./);
  assert.match(text(), /The results of the work could not be read: locked/);
  assert.doesNotMatch(text(), /The level it chose/, "what could not be read is not shown as 0");
  assert.match(text(), /It replied to youNone/);
  assert.match(text(), /by Codex before release 9\.200\.0It read 40 records\. 2 are left for the next check\./);
  assert.match(text(), /It was <b>not<\/b> done\./, "the other tool's words stay text");
  assert.match(text(), /Home asks you who is right: It was merged\./);
  assert.equal(host.querySelectorAll("[data-important]").length, 1);
  assert.match(text(), /the tool the PM uses itself.*It found nothing wrong\./);

  named("Not needed: Blue or green?").click();
  assert.deepEqual(sent.at(-1), { shown: "a", kind: "pm_review", request_id: 3, action: "needless", decision: "q", needless: true });
  await answer({ enabled: true, projects, shown: { project_key: "a", evaluation, questions: [{ ...questions[0], needless: true }], checks } });
  assert.equal(named("This was not needed: Blue or green?").getAttribute("aria-pressed"), "true");
  assert.ok(button("Check now"));
});

// pm-evaluation-and-audit FR-030, FR-031.
test("a check is started, goes on, and tells when it is over", async () => {
  const { host, sent, section, text, button, named, answer } = page(createPmReview);
  section.mount(host);
  const projects = running => [{ project_key: "a", name: "Alpha", running }];
  const shown = { project_key: "a", evaluation, questions: [], checks: { audits: [] } };
  await answer({ enabled: true, projects: projects(false) });
  assert.match(text(), /AlphaNot checked yet/);
  named("Show how the PM of Alpha did").click();
  await answer({ enabled: true, projects: projects(false), shown });
  button("Check now").click();
  assert.deepEqual(sent.at(-1), { shown: "a", kind: "pm_review", request_id: 3, action: "run" });
  await answer({ enabled: true, projects: projects(true), shown });
  assert.equal(button("Checking…").disabled, true);
  await answer({ enabled: true, projects: projects(false), shown, error: "There is nothing new to check since the last time." });
  assert.match(text(), /There is nothing new to check/);

  const toggle = host.querySelector("#pm-review-switch");
  assert.equal(toggle.checked, true);
  flip(toggle);
  assert.deepEqual(sent.at(-1), { shown: "a", kind: "pm_review", request_id: 4, action: "switch", enabled: false });
});
