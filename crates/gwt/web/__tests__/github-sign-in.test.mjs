/* pm-conversation-home FR-035 — signing in to GitHub again where gwt says so. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

import { createGithubSignIn } from "../github-sign-in.js";

function page({ online = true } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  Object.assign(globalThis, { document, window });
  window.HTMLElement.prototype.focus = () => {};
  const sent = [], written = [], problems = [], connection = { online };
  let type = null;
  const signIn = createGithubSignIn({
    document, onProblem: problem => problems.push(problem),
    send: message => { if (!connection.online) return "unavailable"; sent.push(message); return "sent"; },
    openLoginTerminal: (_element, onData) => { type = onData; return { appendOutput: data => written.push(data), dispose() {} }; },
  });
  document.body.append(signIn.element);
  const settle = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };
  return {
    signIn, written, problems, connection, settle,
    sent: () => sent.splice(0),
    type: data => type(data),
    dialog: () => document.querySelector("[data-github-sign-in]"),
    start: async permission => { signIn.start(permission); await settle(); },
    receive: async event => { const own = signIn.receive(event); await settle(); return own; },
    press: async name => { document.querySelector(`[data-github-sign-in-${name}]`).click(); await settle(); },
  };
}
const started = (login_id, account_id = "github") => ({ kind: "pool_account_login_started", login_id, account_id });
const checks = github => ({ kind: "setup_checks", checks: [{ id: "git", state: "ready" }, { id: "github", ...github }] });

test("AC-054: the sign-in runs over the screen, and closes once GitHub says that it works", async () => {
  const at = page();
  assert.equal(at.dialog(), null);
  await at.start();
  await at.start();
  assert.deepEqual(at.sent(), [{ kind: "start_github_sign_in" }], "one at a time");
  assert.equal(await at.receive(started("other", "claude")), false, "another tool's sign-in is not this one's");
  assert.equal(await at.receive(started("l1")), true);
  assert.equal(await at.receive({ kind: "pool_account_login_output", login_id: "l1", data_base64: "YQ==" }), true);
  assert.equal(await at.receive({ kind: "pool_account_login_output", login_id: "l2", data_base64: "Yg==" }), false);
  assert.deepEqual(at.written, ["YQ=="]);
  at.type("x");
  assert.deepEqual(at.sent(), [{ kind: "pool_account_login_input", login_id: "l1", data: "x" }]);
  await at.receive({ kind: "pool_account_login_finished", login_id: "l1" });
  assert.deepEqual(at.sent(), [{ kind: "get_setup_checks" }]);
  assert.match(at.dialog().textContent, /Checking with GitHub/);
  assert.equal(await at.receive(checks({ state: "ready", account: "octo" })), false, "Settings draws the checks too");
  assert.equal(at.dialog(), null);
  assert.deepEqual(at.problems, [null]);
  assert.deepEqual(at.sent(), []);
});

test("AC-054: a sign-in that did not work says why and can be tried again", async () => {
  const at = page();
  await at.start(true);
  assert.deepEqual(at.sent(), [{ kind: "start_github_sign_in", add_permission: true }]);
  await at.receive(started("l1"));
  await at.receive({ kind: "pool_account_login_finished", login_id: "l1" });
  await at.receive(checks({ state: "missing", reason: "permission_needed", missing: ["workflow"] }));
  assert.match(at.dialog().textContent, /still missing: workflow/);
  assert.deepEqual(at.problems, [{ problem: "permission_missing", missing: ["workflow"] }]);
  at.sent();
  await at.press("again");
  assert.deepEqual(at.sent(), [{ kind: "start_github_sign_in", add_permission: true }]);
  await at.receive({ kind: "first_run_setup_error", message: "gh was not found." });
  assert.match(at.dialog().textContent, /gh was not found/);
  await at.press("close");
  assert.equal(at.dialog(), null);
  assert.equal(await at.receive({ kind: "first_run_setup_error", message: "Something else." }), false);
  await at.receive(checks({ state: "unknown", reason: "offline" }));
  assert.equal(at.problems.length, 1, "a check that could not run says nothing");
});

test("a sign-in that was given up is closed, also when gwt opens it late", async () => {
  const at = page();
  await at.start();
  await at.receive(started("l1"));
  at.sent();
  await at.press("close");
  assert.deepEqual(at.sent(), [{ kind: "close_pool_account_login", login_id: "l1" }]);
  await at.start();
  await at.press("close");
  at.sent();
  assert.equal(await at.receive(started("l2")), true);
  assert.deepEqual(at.sent(), [{ kind: "close_pool_account_login", login_id: "l2" }]);
  assert.equal(at.dialog(), null);
  assert.equal(await at.receive(started("l3")), false, "the first setup signs in by itself");
});

test("without a connection nothing is started later", async () => {
  const at = page({ online: false });
  await at.start();
  assert.match(at.dialog().textContent, /not connected to gwt/);
  at.connection.online = true;
  await at.press("again");
  await at.receive(started("l1"));
  at.signIn.connectionLost();
  await at.settle();
  assert.match(at.dialog().textContent, /connection to gwt was lost/);
  assert.equal(await at.receive({ kind: "pool_account_login_finished", login_id: "l1" }), false);
});
