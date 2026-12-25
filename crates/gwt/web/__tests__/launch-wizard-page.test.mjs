// What the launch wizard needs from the page around it: the empty dialog, its
// styles, and app.js, which carries its messages. The wizard itself is tested
// drawn, in launch-wizard-surface.test.mjs and launch-wizard-holder.test.mjs.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
const app = read("../app.js");
const css = read("../styles/app.css");

test("the page holds an empty, named dialog that starts closed", () => {
  const { document } = parseHTML(read("../index.html"));
  const modal = document.getElementById("wizard-modal"), dialog = modal.firstElementChild;
  assert.equal(modal.getAttribute("aria-hidden"), "true");
  assert.equal(dialog.className, "modal-shell is-wizard");
  assert.equal(dialog.childNodes.length, 0);
  assert.deepEqual(["role", "aria-modal", "aria-labelledby", "tabindex"].map(name => dialog.getAttribute(name)), ["dialog", "true", "wizard-title", "-1"]);
});

test("app.js tells the wizard about the connection, and passes the search and its answer", () => {
  assert.match(app, /function\s+setConnectionState\(connected,\s*recoverSnapshots\s*=\s*false\)[\s\S]{0,500}?handleLaunchWizardTransportChange\(connected\)/);
  assert.match(app, /function requestWorkAdvisory\([\s\S]{0,300}?kind:\s*"request_work_advisory"/);
  assert.match(app, /case "work_advisory_result":/);
  assert.match(app, /applyWorkAdvisoryResultEvent\(event\)/);
});

test("the wizard's own parts are styled with Operator tokens only", () => {
  for (const [from, to] of [
    [".launch-agent-sets {", ".launch-agent-sets__footer {"],
    [".launch-agent-setup {", ".launch-agent-setup__action"],
    [".launch-environment", ".launch-environment__title"],
    [".launch-pool-impact {", ".launch-pool-impact__title"],
    [".issue-plan-tool", "/* end issue-plan */"],
    [".launch-multi-choice {", "}"],
  ]) {
    const start = css.indexOf(from);
    assert.notEqual(start, -1, from);
    const last = css.indexOf(to, start);
    assert.notEqual(last, -1, to);
    const block = css.slice(start, css.indexOf("}", last) + 1);
    assert.doesNotMatch(block, /#[0-9a-fA-F]{3,8}\b|rgba?\(/, from);
    assert.match(block, /var\(--(color|space)-/, from);
  }
});
