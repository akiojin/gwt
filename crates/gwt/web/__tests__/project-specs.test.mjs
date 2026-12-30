/* SPEC specs-screen — the Specs host: what it asks the backend, and what the
 * list, the open spec, a refusal and a stale reply look like.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createProjectSpecs } from "../project-specs.js";
import { createUiStateStore } from "../ui-state-store.js";

const source = { branch: "develop", commit: "0123456789abcdef0123456789abcdef01234567", committed_at: "2026-12-24T10:00:00Z" };
const spec = (id, extra = {}) => ({
  id, title: `Title of ${id}`, area: "core", version: 2, revision: 1, status: "current",
  issues: [], depends_on: [], purpose: "", requirements: 3, acceptance: 1, ...extra,
});
const SPECS = [
  spec("alpha", { issues: [7], depends_on: ["beta", "gone"], purpose: "Keeps the ledger **exact**." }),
  spec("beta", { area: "gui", status: "retired" }),
  spec("gamma", { area: "custom", issues: [7, 8] }),
];
const paragraph = text => [{ type: "paragraph", children: [{ type: "text", text }] }];
const progress = (state, issues = [], evidence = null) => ({
  state, evidence, issues: issues.map(number => ({ number, title: `Issue ${number}`, open: true })),
});
const detail = (row, extra = {}) => ({
  source, spec: row, url: `https://github.com/example/repo/blob/develop/specs/${row.area}/${row.id}.md`,
  sections: [
    { kind: "purpose", entries: [{ id: null, nodes: paragraph("Why it exists.") }] },
    { kind: "requirements", entries: [
      { id: null, nodes: paragraph("Reading") }, { id: "FR-001", nodes: paragraph("Reads the file.") },
    ] },
    { kind: "non_functional", entries: [] },
    { kind: "other", heading: "変更履歴", entries: [{ id: null, nodes: paragraph("First version.") }] },
    { kind: "other", heading: "Local notes", entries: [{ id: null, nodes: paragraph("Kept as written.") }] },
  ],
  ...extra,
});

const settle = async () => {
  for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve));
};

function fixture({ sendResult = "sent" } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const calls = { sent: [], issues: [], asked: [], changes: 0 };
  const repliesModel = createUiStateStore({ reply: null });
  const specs = createProjectSpecs({
    document, repliesModel,
    send: message => { calls.sent.push(message); return sendResult; },
    onOpenIssue: number => calls.issues.push(number),
    onAskProjectManager: spec => calls.asked.push(spec),
    onSpecsChange: () => { calls.changes += 1; },
    scheduleFrame: callback => { callback(); return () => {}; },
  });
  document.body.appendChild(specs.element);
  const reply = async event => { repliesModel.update(() => ({ reply: event })); await settle(); };
  const click = async selector => { document.querySelector(selector).click(); await settle(); };
  const list = (requestId, rows = SPECS, extra = {}) =>
    reply({ kind: "specs", request_id: requestId, view: { source, specs: rows, unreadable: [], ...extra } });
  return {
    ...calls, calls, document, specs, reply, click, list,
    find: selector => document.querySelector(selector),
    ids: () => [...document.querySelectorAll("[data-spec-id]")].map(row => row.dataset.specId),
    text: () => specs.element.textContent,
  };
}

async function type(page, value) {
  const input = page.find('input[type="search"]');
  // React tracks the value it last wrote, so the change goes past its setter.
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")?.set?.call(input, value);
  if (input.value !== value) input.value = value;
  const props = Object.keys(input).find(key => key.startsWith("__reactProps$"));
  input[props].onChange({ target: { value } });
  await settle();
}

test("the list groups the specs by area and says where they were read", async () => {
  const page = fixture();
  page.specs.reload();
  await settle();
  assert.deepEqual(page.sent, [{ kind: "load_specs", request_id: 1 }]);
  assert.match(page.text(), /Loading specs/);
  await page.list(1);

  assert.deepEqual([...page.document.querySelectorAll(".project-specs__group h2")].map(node => node.textContent),
    ["Core", "GUI", "Custom"], "known areas come first");
  assert.deepEqual([...page.document.querySelectorAll("[data-spec-area]")].map(node => node.textContent),
    ["All3", "Core1", "GUI1", "Custom1"]);
  const alpha = page.find('[data-spec-id="alpha"]').textContent;
  assert.match(alpha, /Title of alpha/);
  assert.match(alpha, /v2/);
  assert.match(alpha, /FR 3 · AC 1/);
  assert.doesNotMatch(alpha, /Retired/);
  assert.match(page.find('[data-spec-id="beta"]').textContent, /Retired/);
  assert.match(page.text(), /develop as last fetched · 01234567/);
  assert.match(page.find("[data-specs-choose]").textContent, /Choose a spec/);

  await page.click('[data-spec-area="gui"]');
  assert.deepEqual(page.ids(), ["beta"]);
  page.specs.dispose();
});

test("a spec is found by title, ID or purpose, and the search can be cleared", async () => {
  const page = fixture();
  page.specs.reload();
  await page.list(1);
  await type(page, "LEDGER");
  assert.deepEqual(page.ids(), ["alpha"], "the purpose is searched, whatever the case");
  await type(page, "gam");
  assert.deepEqual(page.ids(), ["gamma"]);
  await type(page, "nothing here");
  assert.match(page.find("[data-specs-none]").textContent, /No spec contains “nothing here”/);
  await page.click("[data-specs-none] button");
  assert.equal(page.ids().length, 3);
  assert.equal(page.sent.length, 1, "searching asks the backend nothing");
  page.specs.dispose();
});

test("an open spec shows its numbered items and leads to its issues and dependencies", async () => {
  const page = fixture();
  page.specs.reload();
  await page.list(1);
  await page.click('[data-spec-id="alpha"]');
  assert.deepEqual(page.sent.at(-1), { kind: "load_specs", request_id: 2, spec: "alpha" });
  assert.match(page.find("[data-specs-detail]").textContent, /Title of alpha.*Loading this spec/s);
  await page.reply({ kind: "spec_detail", request_id: 2, view: detail(SPECS[0]) });

  const pane = page.find("[data-specs-detail]");
  assert.match(pane.textContent, /Version 2 \(r1\)/);
  assert.equal(pane.querySelector('[data-spec-item="FR-001"]').textContent, "FR-001Reads the file.");
  assert.match(pane.querySelector('[data-spec-section="requirements"] h3').textContent, /Requirements 1/);
  assert.match(pane.querySelector('[data-spec-section="requirements"]').textContent, /Reading/, "text between items stays");
  assert.match(pane.querySelector('[data-spec-section="non_functional"]').textContent, /This section is empty/);
  assert.equal(pane.querySelector("a").getAttribute("href"), "https://github.com/example/repo/blob/develop/specs/core/alpha.md");

  const rest = [...pane.querySelectorAll("[data-spec-rest] details")];
  assert.deepEqual(rest.map(node => node.querySelector("summary").textContent), ["Change history", "Local notes"]);
  assert.match(rest[0].textContent, /First version/, "the whole file can be read here");

  await page.click('[data-spec-issue="7"]');
  assert.deepEqual(page.issues, [7]);
  await page.click("[data-spec-ask]");
  assert.deepEqual(page.asked, [{ id: "alpha", title: "Title of alpha" }]);
  // A dependency that is not listed is named and cannot be pressed.
  assert.equal(page.document.querySelectorAll("[data-spec-dependency]").length, 1);
  assert.match(pane.querySelector("[data-spec-dependencies]").textContent, /gone/);
  await page.click('[data-spec-dependency="beta"]');
  assert.equal(page.sent.at(-1).spec, "beta");
  assert.equal(page.find('[data-spec-id][aria-current="true"]').dataset.specId, "beta");
  // The answer about the spec left behind is not shown.
  await page.reply({ kind: "spec_detail", request_id: 2, view: detail(SPECS[0]) });
  assert.doesNotMatch(page.find("[data-specs-detail]").textContent, /Why it exists/);
  page.specs.dispose();
});

test("each criterion shows its Issue and evidence, read-only", async () => {
  const page = fixture();
  page.specs.reload();
  await page.list(1);
  await page.click('[data-spec-id="alpha"]');
  const entry = (id, value) => ({ id, nodes: paragraph(`Text of ${id}`), progress: value });
  const sections = entries => detail(SPECS[0], { sections: [{ kind: "requirements", entries }] });
  await page.reply({ kind: "spec_detail", request_id: 2, view: sections([entry("FR-001", progress("unassigned"))]) });
  assert.match(page.find("[data-spec-progress]").textContent, /No task takes on this spec's criteria yet/);
  assert.equal(page.find('[data-spec-item="FR-001"] [data-state]'), null, "not repeated on every row");

  await page.click("[data-specs-refresh]");
  await page.reply({ kind: "spec_detail", request_id: 4, view: sections([
    entry("FR-001", progress("met", [21], { text: "The test passes.", certified_at: "2026-12-24T00:00:00Z" })),
    entry("FR-002", progress("conflict", [21, 22])),
    entry("FR-003", progress("unassigned")),
    entry("FR-004", progress("met", [23], { text: null, certified_at: "2026-12-24T00:00:00Z" })),
  ]) });
  assert.equal(page.find("[data-spec-progress]").textContent, "Met 2More than one task 1No task 1");
  const row = id => page.find(`[data-spec-item="${id}"]`);
  assert.match(row("FR-001").textContent, /Met#21EvidenceThe test passes\.Certified/);
  assert.match(row("FR-002").textContent, /More than one task#21#22/);
  assert.match(row("FR-003").textContent, /No task/);
  assert.match(row("FR-004").textContent, /completed with every criterion certified/);
  await page.click('[data-spec-item="FR-002"] [data-criterion-issue="22"]');
  assert.deepEqual(page.issues, [22]);
  assert.equal(page.find("[data-specs-detail] input, [data-specs-detail] textarea, [data-specs-detail] select"), null);
  page.specs.dispose();
});

test("no GitHub link is offered for a spec that has none", async () => {
  const page = fixture();
  page.specs.reload();
  await page.list(1, SPECS, { source: { ...source, branch: null } });
  assert.match(page.text(), /Local HEAD · 01234567/);
  await page.click('[data-spec-id="alpha"]');
  await page.reply({ kind: "spec_detail", request_id: 2, view: detail(SPECS[0], { url: null }) });
  assert.equal(page.find("[data-specs-detail] a"), null);
  page.specs.dispose();
});

test("a task names its specs, and a spec opened from it is read there and leads back", async () => {
  const page = fixture();
  assert.deepEqual(page.specs.specsForIssue(7), []);
  page.specs.loadOnce();
  page.specs.loadOnce();
  assert.equal(page.sent.length, 1, "the list is read once for every Issue detail");
  await page.list(1);
  assert.equal(page.calls.changes, 1);
  assert.deepEqual(page.specs.specsForIssue(7).map(row => row.id), ["alpha", "gamma"]);

  // AC-012: what the task takes care of, asked when it is opened.
  const rule = id => ({ id, nodes: paragraph(`Text of ${id}`) });
  page.specs.loadRules(7);
  assert.deepEqual(page.sent.at(-1), { kind: "load_specs", request_id: 2, issue: 7 });
  await page.reply({ kind: "task_specs", request_id: 2, specs: [{ id: "alpha", title: "Title of alpha", status: "current", rules: [rule("FR-001")] },
    { id: "beta", title: "Title of beta", status: "retired", rules: [rule("AC-002")] }] });
  assert.equal(page.calls.changes, 2);
  assert.deepEqual(page.specs.specsForIssue(7).map(row => [row.id, row.retired, row.rules.map(({ id }) => id)]),
    [["alpha", false, ["FR-001"]], ["gamma", false, []], ["beta", true, ["AC-002"]]]);
  assert.deepEqual(page.specs.specsForIssue(8).map(row => [row.id, row.rules]), [["gamma", []]], "another task's rules are not its own");
  // A refusal leaves what is known, and says nothing on the Specs screen.
  page.specs.loadRules(7);
  await page.reply({ kind: "specs_error", request_id: 3, message: "Git is busy.", missing: false });
  assert.deepEqual(page.specs.specsForIssue(7)[0].rules.length, 1);
  assert.equal(page.find('[role="alert"]'), null);
  page.specs.loadRules(8);
  page.specs.updateConnection(false);
  page.specs.updateConnection(true);
  assert.deepEqual(page.sent.at(-1), { kind: "load_specs", request_id: 5, issue: 8 }, "an unanswered request is asked again");

  assert.equal(page.specs.fromTask(), false);
  page.specs.openSpec("gamma", { fromIssue: 7, fromTitle: "Count the stock" });
  await settle();
  assert.equal(page.specs.fromTask(), true);
  assert.equal(page.find("[data-spec-back-issue]").textContent, "‹ Count the stock");
  assert.equal(page.find(".project-specs").dataset.specsView, "task");
  assert.equal(page.find("[data-specs-back]"), null, "there is no list to go back to");
  const entry = (id, issues) => ({ id, nodes: paragraph(`Text of ${id}`), progress: progress("open", issues) });
  await page.reply({ kind: "spec_detail", request_id: page.sent.at(-1).request_id, view: detail(SPECS[2], { sections: [{ kind: "requirements", entries: [entry("FR-001", [7]), entry("FR-002", [8])] }] }) });
  const row = id => page.find(`[data-spec-item="${id}"]`);
  assert.match(row("FR-001").textContent, /In progressThis task/);
  assert.equal(row("FR-001").querySelector("[data-criterion-issue]"), null, "it is open already");
  assert.match(row("FR-002").textContent, /In progress#8/);
  await page.click("[data-spec-back-issue]");
  assert.deepEqual(page.issues, [7]);
  assert.equal(page.specs.fromTask(), true, "the browser's Back finds the spec as it was read, in the task");

  // The spec left the branch: that is said where the reader stands.
  page.specs.openSpec("gamma", { fromIssue: 7 });
  await page.reply({ kind: "specs_error", request_id: page.sent.at(-1).request_id, message: "The spec gamma is no longer in develop.", missing: true });
  assert.match(page.find("[data-specs-detail]").textContent, /no longer in develop/);
  assert.equal(page.find("[data-spec-back-issue]").textContent, "‹ Task #7");
  page.specs.openSpec("gamma", { fromIssue: 7 });
  page.specs.forgetIssue();
  await settle();
  assert.equal(page.find("[data-spec-back-issue]"), null, "the rail opens the screen without an Issue");
  assert.equal(page.find("[data-specs-view]").dataset.specsView, "list", "a narrow screen shows the list, not the spec that was read in the task");
  page.specs.dispose();
});

test("what could not be read is said, and what was read stays", async () => {
  const page = fixture();
  page.specs.reload();
  await page.reply({ kind: "specs_error", request_id: 1, message: "Specs are read from Git.", missing: false });
  assert.match(page.find('[role="alert"]').textContent, /Specs are read from Git/);
  assert.equal(page.find("[data-specs-refresh]").textContent, "Try again");
  await page.click("[data-specs-refresh]");
  await page.list(2, SPECS, { unreadable: [{ path: "specs/core/broken.md", reason: "The file does not start with a spec header." }] });
  assert.equal(page.find('[role="alert"]'), null);
  assert.match(page.find("[data-specs-unreadable]").textContent, /1 file could not be read as a spec.*specs\/core\/broken\.md/s);

  // A failed refresh keeps the list.
  await page.click("[data-specs-refresh]");
  await page.reply({ kind: "specs_error", request_id: 3, message: "Git is busy.", missing: false });
  assert.equal(page.ids().length, 3);

  await page.click('[data-spec-id="alpha"]');
  await page.reply({ kind: "specs_error", request_id: 4, message: "Git is busy.", missing: false });
  await page.click("[data-spec-retry]");
  await page.reply({ kind: "specs_error", request_id: 5, message: "The spec alpha is no longer in develop.", missing: true });
  assert.match(page.find("[data-specs-list]").textContent, /no longer in develop/);
  assert.ok(page.find("[data-specs-choose]"), "nothing is open");
  page.specs.dispose();
});

test("a project without specs says how to get one", async () => {
  const page = fixture();
  page.specs.reload();
  await page.list(1, []);
  assert.match(page.find("[data-specs-empty]").textContent, /No specs yet.*talk to this project's PM/s);
  assert.equal(page.find('input[type="search"]'), null);
  page.specs.dispose();
});

test("a lost connection is said, and an unanswered request is asked again", async () => {
  const offline = fixture({ sendResult: "unavailable" });
  offline.specs.reload();
  await settle();
  assert.match(offline.find('[role="alert"]').textContent, /Not connected to gwt/);
  offline.specs.loadRules(7);
  offline.specs.updateConnection(true);
  assert.deepEqual(offline.sent.at(-1), { kind: "load_specs", request_id: 3, issue: 7 }, "the rules of a task opened offline are asked for later");
  offline.specs.dispose();

  const page = fixture();
  page.specs.reload();
  page.specs.updateConnection(false);
  page.specs.updateConnection(true);
  assert.deepEqual(page.sent.map(message => message.request_id), [1, 2]);
  await page.list(2);
  page.specs.updateConnection(false);
  page.specs.updateConnection(true);
  assert.equal(page.sent.length, 2, "an answered request is not repeated");
  page.specs.dispose();
});
