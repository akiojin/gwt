import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createGithubApps } from "../github-apps.js";

const app = (status = "not_created", extra = {}) => ({
  record_id: status === "not_created" ? null : "r0", account: "octo", repository: "octo/tool", status,
  missing_permissions: [], used_by: [], ...extra,
});
const view = (status, extra, more) => ({ repository: "octo/tool", identity: { kind: "login" }, app: app(status, extra), others: [], leftovers: [], ...more });
const VIEW = view();
const MADE = { name: "gwt-octo", bot_login: "gwt-octo[bot]" };
const READY = view("ready", MADE);
const LEFT = {
  record_id: "r1", name: "gwt-octo", stage: "delete_registration", unconfirmed: false,
  installation_may_remain: false, delete_url: "https://github.com/settings/apps/gwt-octo/advanced", can_keep: true,
};

function page({ hostname = "127.0.0.1", send = () => "sent", popup = true } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body><main></main></body></html>");
  const previous = { document: globalThis.document, window: globalThis.window };
  Object.assign(globalThis, { document, window });
  window.HTMLElement.prototype.focus = () => {};
  const listeners = {};
  const timers = [];
  const tabs = [];
  const sent = [];
  const apps = createGithubApps({
    document,
    window: {
      location: { hostname, href: `http://${hostname}:1234/p/k` },
      addEventListener: (name, run) => { listeners[name] = run; },
      setTimeout: run => timers.push(run), clearTimeout: () => { timers.length = 0; },
      open: () => {
        if (!popup) return null;
        const tab = { closed: false, opener: {}, location: { href: "about:blank" }, close() { this.closed = true; } };
        tabs.push(tab);
        return tab;
      },
    },
    send: message => { const result = send(message); if (result !== "unavailable") sent.push(message); return result; },
  });
  document.body.append(apps.element);
  const settle = () => new Promise(resolve => setTimeout(resolve, 20));
  const find = selector => document.querySelector(selector);
  return {
    document, apps, sent, tabs, timers, settle, find,
    main: document.querySelector("main"),
    actions: () => sent.splice(0).map(message => message.action),
    text: () => document.body.textContent,
    focus: () => listeners.focus(),
    press: async label => {
      const button = [...document.querySelectorAll("button")].find(item => (item.getAttribute("aria-label") || item.textContent) === label);
      assert.ok(button, `no button ${label}`);
      assert.ok(!button.disabled, `${label} is disabled`);
      button.click();
      await settle();
    },
    answer: async (view = VIEW, more = {}) => { apps.received({ kind: "github_apps", ...(view && { view }), ...more }); await settle(); },
    restore: () => Object.assign(globalThis, previous),
  };
}

/** A page whose sheet for this project's App is open. */
async function opened(answer = VIEW, options) {
  const at = page(options);
  at.apps.mountApps(at.main);
  await at.answer(answer);
  if (answer.app?.status === "not_created") await at.answer(answer);
  at.find('[data-github-app="here"] button').click();
  await at.settle();
  at.actions();
  return at;
}

test("one App stands for everyone, and later is one press away", async () => {
  const at = page();
  at.apps.mountApps(at.main);
  assert.deepEqual(at.actions(), [{ kind: "read" }]);
  await at.answer();
  assert.equal(at.document.querySelectorAll("[data-github-app]").length, 1);
  assert.deepEqual(at.actions(), [{ kind: "find" }], "another computer may have made it");
  await at.answer();
  assert.deepEqual(at.actions(), [], "asked once");
  await at.press("Create: gwt's GitHub App");
  await at.answer();
  assert.match(at.text(), /name and number in a secret gist of yours/);
  assert.match(at.text(), /does not let you approve your own/);
  assert.match(at.text(), /Create GitHub App.*Install/s);
  assert.match(at.text(), /Only under octo/);
  assert.match(at.text(), /Once it is ready, gwt writes to octo\/tool with it/);
  assert.equal(at.find(".modal-footer button").textContent, "Later");
  at.actions();
  await at.press("Later");
  assert.equal(at.find("[role=dialog]"), null);
  assert.deepEqual(at.actions(), [], "nothing was started");
  at.restore();
});

test("setting up opens GitHub in the tab the press reserved, and follows it", async () => {
  const at = await opened();
  await at.answer();
  await at.press("Create on GitHub");
  assert.deepEqual(at.actions(), [{ kind: "set_up" }]);
  assert.equal(at.tabs[0].opener, null);
  assert.equal(at.find("[data-github-app-go]").disabled, true, "one request at a time");
  await at.answer(view("waiting"), { open: "/github-app/new?ticket=t" });
  assert.equal(at.tabs[0].location.href, "http://127.0.0.1:1234/github-app/new?ticket=t");
  assert.match(at.text(), /Continue on GitHub/);
  at.timers.shift()();
  assert.deepEqual(at.actions(), [{ kind: "read" }]);
  await at.answer(view("not_installed", MADE));
  at.focus();
  assert.deepEqual(at.actions(), [{ kind: "check", record_id: "r0" }], "back from GitHub, gwt asks GitHub");
  await at.answer(view("ready", { ...MADE, used_by: ["octo/tool"] }, { identity: { kind: "app" } }));
  assert.match(at.text(), /You can approve the pull requests gwt makes.*gwt-octo\[bot\]/s);
  assert.equal(at.timers.length, 0, "nothing is left to follow");
  at.restore();
});

test("FR-048: a second computer adds a key instead of making a second App", async () => {
  const at = await opened();
  await at.answer();
  await at.press("Add a key for this computer");
  assert.deepEqual(at.actions(), [{ kind: "add_key" }]);
  await at.answer(VIEW, { open: "/github-app/key?ticket=t" });
  assert.equal(at.tabs[0].location.href, "http://127.0.0.1:1234/github-app/key?ticket=t");
  assert.equal(at.timers.length, 1, "the key is sent from the other tab");
  at.restore();
});

test("FR-050: the App another computer made is found, and one lost key can be told apart", async () => {
  const at = await opened();
  await at.answer(view("key_missing", MADE));
  assert.match(at.text(), /gwt-octo\[bot\]/);
  assert.match(at.text(), /Every computer has its own key/);
  await at.press("Add a key");
  assert.deepEqual(at.actions(), [{ kind: "set_up" }]);
  await at.answer(view("ready", { ...MADE, key_fingerprint: "SHA256:abc=", settings_url: "https://github.com/settings/apps/gwt-octo/" }));
  assert.match(at.text(), /SHA256:abc=.*Lost a computer\?/s);
  assert.equal(at.find(".gwt-ghapp__link").getAttribute("href"), "https://github.com/settings/apps/gwt-octo/");
  at.restore();
});

test("a refused start closes the reserved tab, and a blocked tab leaves a link", async () => {
  const at = await opened();
  await at.answer();
  await at.press("Create on GitHub");
  await at.answer(VIEW, { error: "GitHub did not answer." });
  assert.equal(at.tabs[0].closed, true);
  assert.match(at.find("[role=alert]").textContent, /GitHub did not answer/);
  at.focus();
  await at.answer();
  assert.match(at.text(), /GitHub did not answer/, "a later read does not hide what the press ran into");
  at.restore();

  const blocked = await opened(VIEW, { popup: false });
  await blocked.answer();
  await blocked.press("Create on GitHub");
  await blocked.answer(VIEW, { open: "https://github.com/apps/gwt-octo/installations/new" });
  assert.equal(blocked.find(".gwt-ghapp__problem a").getAttribute("href"), "https://github.com/apps/gwt-octo/installations/new");
  await blocked.press("Create on GitHub");
  await blocked.answer(VIEW, { open: "https://example.com/" });
  assert.equal(blocked.find(".gwt-ghapp__problem a"), null, "no other address is opened");
  blocked.restore();
});

test("AC-018: nothing starts away from this computer, or without a place for the key", async () => {
  for (const [options, answer, reason] of [
    [{ hostname: "studio.example.net" }, VIEW, /computer it runs on/],
    [{}, { ...VIEW, unavailable: "The keychain is locked." }, /keychain is locked/],
  ]) {
    const at = await opened(answer, options);
    assert.match(at.find("[role=alert]").textContent, reason);
    assert.equal(at.find("[data-github-app-go]").disabled, true);
    assert.equal(at.find("[data-github-app-key]").disabled, true);
    at.restore();
  }
  const none = page();
  none.apps.mountApps(none.main);
  await none.answer({ repository: "", identity: { kind: "login" }, app: null, others: [], leftovers: [] });
  assert.match(none.main.textContent, /Open a project with a GitHub repository/);
  none.restore();
});

test("AC-014: every state has its own words and one way on", async () => {
  for (const [status, words, action, extra = {}] of [
    ["waiting", /Continue on GitHub/, "Open GitHub again"],
    ["not_returned", /did not come back/, "Start again", { repair_url: "https://github.com/settings/apps" }],
    ["key_missing", /has no key/, "Add a key"],
    ["wrong_account", /another account/, "Make a new App"],
    ["not_installed", /Not installed/, "Install on GitHub"],
    ["permissions_missing", /Missing\s*issues/, "Review on GitHub", { missing_permissions: ["issues"] }],
    ["write_stopped", /Writing stopped.*no token/s, "Try again", { write_stop: "GitHub gave no token." }],
  ]) {
    const at = await opened(view(status, extra));
    assert.match(at.text(), words);
    assert.equal(at.find("[data-github-app-go]").textContent, action);
    assert.equal(at.find(".gwt-ghapp__link")?.getAttribute("href"), extra.repair_url);
    at.restore();
  }
});

test("a stopped App is tried again without a new tab", async () => {
  const at = await opened(view("write_stopped", { write_stop: "No token." }), { hostname: "studio.example.net" });
  await at.answer(view("write_stopped", { write_stop: "No token." }));
  await at.press("Try again");
  assert.deepEqual(at.actions(), [{ kind: "check", record_id: "r0" }]);
  assert.equal(at.tabs.length, 0);
  at.restore();
});

test("AC-019: the warning names the App and what cannot be undone, and starts on keeping it", async () => {
  const at = await opened(view("ready", { ...MADE, used_by: ["octo/tool", "octo/other"] }, { identity: { kind: "app" } }));
  await at.answer(view("ready", { ...MADE, used_by: ["octo/tool", "octo/other"] }, { identity: { kind: "app" } }));
  await at.press("Remove the App…");
  assert.equal(at.find("[role=dialog] h2").textContent, "Remove the GitHub App gwt-octo?");
  assert.match(at.find("[role=dialog]").textContent,
    /cannot be undone.*deletes its key.*octo\/tool, octo\/other.*own login.*Other computers.*yourself.*ghost.*keep the registration/s);
  assert.equal(at.find(".modal-footer button").textContent, "Keep it");
  assert.deepEqual(at.actions(), [], "the warning asks first");
  await at.press("Keep it");
  assert.ok(at.find('[data-github-app-sheet="ready"]'));
  await at.press("Remove the App…");
  await at.press("Remove the App");
  assert.deepEqual(at.actions(), [{ kind: "remove", record_id: "r0" }]);
  assert.equal(at.find("[role=dialog]"), null);
  at.restore();
});

test("a project goes back to the person's login only after a question", async () => {
  const at = page();
  at.apps.mountIdentity(at.main);
  await at.answer();
  assert.match(at.main.textContent, /Your own login.*cannot approve/);
  assert.equal(at.find("[data-github-identity-on]"), null, "there is no App to use yet");
  await at.answer(READY);
  at.actions();
  await at.press("Use gwt's App");
  assert.deepEqual(at.actions(), [{ kind: "set_identity", identity: { kind: "app" } }]);
  await at.answer(view("ready", MADE, { identity: { kind: "app" } }));
  assert.match(at.main.textContent, /gwt's GitHub App.*gwt-octo\[bot\]/);
  await at.press("Use your own login");
  assert.match(at.text(), /can no longer approve gwt's pull requests yourself/);
  assert.deepEqual(at.actions(), [], "the question asks first");
  await at.press("Cancel");
  await at.press("Use your own login");
  at.find("[data-github-identity-confirm]").click();
  await at.settle();
  assert.deepEqual(at.actions(), [{ kind: "set_identity", identity: { kind: "login" } }]);
  at.restore();
});

test("FR-013: a project whose App stopped says that nobody writes instead", async () => {
  const at = page();
  at.apps.mountIdentity(at.main);
  await at.answer(view("write_stopped", { write_stop: "GitHub gave no token." }, { identity: { kind: "app" } }));
  assert.match(at.main.textContent, /cannot write to GitHub now, and does not use your login instead\. GitHub gave no token/);
  await at.press("Fix");
  assert.ok(at.find('[data-github-app-sheet="write_stopped"]'));
  at.restore();
});

test("the App of another account is listed beside this project's", async () => {
  const at = page();
  at.apps.mountApps(at.main);
  await at.answer({ ...VIEW, others: [app("ready", { ...MADE, record_id: "r9", account: "acme", repository: "acme/site", used_by: ["acme/site"] })] });
  assert.match(at.find('[data-github-app="r9"]').textContent, /gwt's GitHub App for acme.*used by 1 project/);
  await at.press("Details: gwt's GitHub App for acme");
  assert.equal(at.find("[role=dialog] h2").textContent, "gwt's GitHub App for acme");
  const url = "https://github.com/organizations/acme/settings/installations";
  await at.answer({ ...VIEW, others: [app("not_installed", { ...MADE, record_id: "r9", account: "acme", repair_url: url })] });
  assert.equal(at.find(".gwt-ghapp__link").getAttribute("href"), url);
  at.actions();
  await at.press("Check again");
  assert.deepEqual(at.actions(), [{ kind: "check", record_id: "r9" }], "setting up is for this project's App only");
  assert.equal(at.tabs.length, 0);
  at.restore();
});

test("AC-016: an App stays listed until the person says what became of it", async () => {
  const at = page();
  at.apps.mountApps(at.main);
  await at.answer();
  assert.equal(at.find("[data-github-app-leftovers]"), null);
  const running = { ...LEFT, stage: "uninstall", can_keep: false };
  await at.answer({ ...VIEW, leftovers: [running] });
  assert.match(at.main.textContent, /gwt-octo.*Clearing away/s);
  assert.equal(at.timers.length, 1, "gwt goes on by itself, and the page follows");
  await at.answer({ ...VIEW, leftovers: [{ ...running, error: "GitHub answered 500." }] });
  assert.match(at.main.textContent, /500.*tries again by itself/);
  at.actions();
  await at.press("Try again: gwt-octo");
  assert.deepEqual(at.actions(), [{ kind: "retry_removal", record_id: "r1" }]);
  await at.answer({ ...VIEW, leftovers: [LEFT] });
  assert.deepEqual([...at.document.querySelectorAll(".gwt-ghapp__stages li")].map(item => item.dataset.state), ["done", "done", "yours"]);
  assert.equal(at.find(".gwt-ghapp__link").getAttribute("href"), LEFT.delete_url);
  await at.press("I deleted it: gwt-octo");
  assert.deepEqual(at.actions(), [{ kind: "confirm_deleted", record_id: "r1" }]);
  await at.answer({ ...VIEW, leftovers: [LEFT] }, { error: "The App is still on GitHub." });
  assert.match(at.main.textContent, /still on GitHub/);
  await at.press("Keep the registration: gwt-octo");
  assert.deepEqual(at.actions(), [{ kind: "keep_registration", record_id: "r1" }]);
  await at.answer({ ...VIEW, leftovers: [{ ...LEFT, can_keep: false, installation_may_remain: true }] });
  assert.match(at.main.textContent, /not possible.*Deleting the registration uninstalls it too/s);
  assert.equal([...at.document.querySelectorAll("button")].some(item => item.textContent === "Keep the registration"), false);
  at.restore();
});

test("a lost connection leaves nothing waiting", async () => {
  let online = true;
  const at = await opened(VIEW, { send: () => (online ? "sent" : "unavailable") });
  await at.answer();
  await at.press("Create on GitHub");
  online = false;
  at.apps.connectionLost();
  await at.settle();
  assert.equal(at.tabs[0].closed, true);
  assert.match(at.text(), /connection was lost before gwt answered/);
  await at.press("Create on GitHub");
  assert.match(at.text(), /Not connected to gwt/);
  assert.equal(at.tabs[1].closed, true);
  online = true;
  at.sent.length = 0;
  at.apps.reconnected();
  assert.deepEqual(at.actions(), [{ kind: "read" }]);
  at.restore();
});
