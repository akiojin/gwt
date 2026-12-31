import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createRegistrationNotice } from "../registration-notice.js";

function mount() {
  const { document, window } = parseHTML("<main></main>");
  globalThis.window = window;
  globalThis.document = document;
  const sent = [], pauses = [];
  const container = document.querySelector("main");
  const notice = createRegistrationNotice({ container, send: event => sent.push(event), setTimeoutFn: go => pauses.push(go) });
  const items = () => [...container.querySelectorAll("li")].map(item => item.textContent);
  return { container, notice, sent, items, pauses };
}

test("a computer that knew registered agents is told until it was read", () => {
  const { container, notice, sent, items } = mount();
  notice.receive({ kind: "machine_settings", registration_notice: true, worker_count: 3, earlier_personalities: [{ name: "Cedar", text: "Measure first." }] });
  assert.match(container.textContent, /You no longer register agents/);
  assert.match(items().join(" "), /Tasks at once on this computer: 3\. .*Settings, under Tasks/);
  assert.match(items().join(" "), /stay in the history/);
  assert.match(items().join(" "), /no longer used\. You can read and copy it/);
  container.querySelector("button").click();
  assert.deepEqual(sent, [{ kind: "update_machine_settings", registration_notice_read: true }]);
  assert.ok(container.querySelector("section"), "it stays until gwt has saved it");
  notice.receive({ kind: "machine_settings", worker_count: 3 });
  assert.equal(container.querySelector("section"), null);
});

test("it claims no number and no personality this computer does not have", () => {
  const { container, notice, items } = mount();
  notice.receive({ kind: "machine_settings" });
  assert.equal(container.querySelector("section"), null, "a new computer is told nothing");
  notice.receive({ kind: "machine_settings", registration_notice: true });
  assert.equal(items().length, 3);
  assert.doesNotMatch(items().join(" "), /undefined|at once on/);
  notice.receive({ kind: "machine_settings", registration_notice: true, worker_count: 1 });
  assert.match(items().join(" "), /Tasks at once on this computer: 1\./);
});

test("a computer that worked without the overall Project Manager is told what it changes", () => {
  const { container, notice, sent, items } = mount();
  const both = { kind: "machine_settings", registration_notice: true, overall_pm_notice: true };
  notice.receive(both);
  assert.match(container.textContent, /You no longer register agents/);
  assert.equal(container.querySelectorAll("section").length, 1, "one at a time");
  notice.receive({ ...both, registration_notice: undefined });
  assert.match(container.textContent, /One Project Manager for all your projects/);
  assert.match(items().join(" "), /Each project keeps its own Project Manager.*uses some of your plans/);
  container.querySelector("button").click();
  assert.deepEqual(sent, [{ kind: "update_machine_settings", overall_pm_notice_read: true }]);
  notice.receive({ kind: "machine_settings" });
  assert.equal(container.querySelector("section"), null);
});

test("Claude Code's notice is asked for one account, with both answers and what they do", () => {
  const { container, notice, sent, items, pauses } = mount();
  const asked = { kind: "machine_settings", overall_pm_notice: true, bypass_question: { account_id: "claude-2", owner: "print", account: "Claude Code 2 (dev@example.com)" } };
  notice.receive(asked);
  assert.match(container.textContent, /Let Claude Code run without asking first\?/);
  assert.equal(container.querySelectorAll("section").length, 1, "work waits for it, so it goes first");
  const said = items().join(" ");
  assert.match(said, /Account: Claude Code 2 \(dev@example\.com\)/);
  assert.match(said, /changes files and runs commands .* without asking you/);
  assert.match(said, /you take responsibility/);
  assert.match(said, /this account only, and only for what gwt starts/);
  assert.match(said, /With No, Claude Code shows this warning in its own terminal/);
  assert.equal(container.querySelector("a").getAttribute("href"), "https://code.claude.com/docs/en/security");
  const [yes, no, ...more] = container.querySelectorAll("button");
  assert.deepEqual([yes.textContent, no.textContent, more.length], ["Yes, for this account", "No, ask me in the terminal", 0]);
  assert.equal(yes.className, no.className, "neither is suggested");
  notice.receive({ ...asked, error: "The folder cannot be used." });
  assert.equal(container.querySelector('[role="alert"]'), null, "another setting's error is not this one's");
  const press = label => [...container.querySelectorAll("button")].find(button => button.textContent.startsWith(label)).click();
  press("Yes");
  assert.ok([...container.querySelectorAll("button")].every(button => button.disabled), "one answer at a time");
  notice.receive({ kind: "bypass_notice", question: asked.bypass_question });
  assert.ok(container.querySelector("button").disabled, "the answer is still on its way");
  notice.receive({ ...asked, error: "The answer could not be saved." });
  assert.match(container.querySelector('[role="alert"]').textContent, /could not be saved/);
  press("No");
  const answers = [true, false].map(accept => ({ kind: "update_machine_settings", bypass_answer: { account_id: "claude-2", owner: "print", accept } }));
  assert.deepEqual(sent, answers);
  notice.receive({ ...asked, bypass_question: { account_id: "claude-3", account: "Claude Code 3" } });
  assert.match(items()[0], /Claude Code 3/);
  assert.ok(container.querySelector("button").disabled, "a second press does not answer for the next account");
  notice.receive({ kind: "bypass_notice", question: { account_id: "claude-3", account: "Claude Code 3" } });
  assert.ok(container.querySelector("button").disabled, "also once every window was told");
  pauses.splice(0).forEach(go => go());
  assert.equal(container.querySelector("button").disabled, false);
  notice.receive({ ...asked, bypass_question: undefined });
  assert.match(container.textContent, /One Project Manager for all your projects/);
  assert.equal(container.querySelector("a"), null);
});

test("a question that comes up while Home is open shows beside what was said before", () => {
  const { container, notice } = mount();
  notice.receive({ kind: "machine_settings", overall_pm_notice: true });
  notice.receive({ kind: "bypass_notice", question: { account_id: "claude", account: "Claude Code 1" } });
  assert.match(container.textContent, /Let Claude Code run without asking first\?/);
  assert.ok(container.querySelector("button").disabled, "a press meant for what stood there is no answer");
  notice.receive({ kind: "bypass_notice", question: null });
  assert.match(container.textContent, /One Project Manager for all your projects/);
});

test("why an answer did not count stays on the screen", () => {
  const { container, notice } = mount();
  const asked = owner => ({ account_id: "claude", owner, account: "Claude Code 1" });
  notice.receive({ kind: "machine_settings", bypass_question: asked("one") });
  container.querySelector("button").click();
  notice.receive({ kind: "machine_settings", bypass_question: asked("two"), error: "Somebody else is signed in to this account now." });
  notice.receive({ kind: "bypass_notice", question: asked("two") });
  assert.match(container.querySelector('[role="alert"]').textContent, /Somebody else is signed in/);
});
