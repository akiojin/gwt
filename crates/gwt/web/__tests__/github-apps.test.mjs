import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createGithubApps } from "../github-apps.js";

const app = (status = "not_created", extra = {}) => ({
  record_id: status === "not_created" ? null : "r0", account: "octo", repository: "octo/tool", status,
  missing_permissions: [], used_by: [], ...extra,
});
const mine = (status, extra) => app(status, { repository: "octo", ...extra });
/** For the project; the person's own App is made, unless the project has none. */
const view = (status, extra, more) => ({
  repository: "octo/tool", identity: { kind: "login" }, app: app(status, extra), others: [], leftovers: [],
  mine: status && status !== "not_created" ? mine("created", extra) : mine(), ...more,
});
/** Without a project. */
const own = (status, extra, more) => ({ repository: "", identity: { kind: "login" }, mine: mine(status, extra), others: [], leftovers: [], ...more });
const VIEW = view();
const MADE = { name: "gwt-octo", bot_login: "gwt-octo[bot]" };
const READY = view("ready", MADE);
const LEFT = {
  record_id: "r1", name: "gwt-octo", stage: "delete_registration", unconfirmed: false,
  installation_may_remain: false, delete_url: "https://github.com/settings/apps/gwt-octo/advanced", can_keep: true,
};

function page({ hostname = "127.0.0.1", send = () => "sent", popup = true, post, localStorage } = {}) {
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
      location: { hostname, href: `http://${hostname}:1234/p/k` }, localStorage,
      addEventListener: (name, run) => { listeners[name] = run; },
      setTimeout: run => timers.push(run), clearTimeout: () => { timers.length = 0; },
      open: () => {
        if (!popup) return null;
        const tab = { closed: false, opener: {}, location: { href: "about:blank" }, close() { this.closed = true; } };
        tabs.push(tab);
        return tab;
      },
    },
    post,
    send: message => { const result = send(message); if (result !== "unavailable") sent.push(message); return result; },
  });
  document.body.append(apps.element);
  const settle = () => new Promise(resolve => setTimeout(resolve, 20));
  const find = selector => document.querySelector(selector);
  return {
    document, apps, sent, tabs, timers, settle, find,
    main: document.querySelector("main"),
    actions: () => sent.splice(0).map(message => message.action),
    messages: () => sent.splice(0).map(({ action, person }) => [action.kind, Boolean(person)]),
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

const settled = async (at, answer) => {
  await at.answer(answer);
  // gwt looks for an App of another computer: in the account, then in the repository.
  while (at.messages().some(([kind]) => kind === "find")) await at.answer(answer);
};

/** A page whose sheet for this project's App is open. */
async function opened(answer = VIEW, options) {
  const at = page(options);
  at.apps.mountIdentity(at.main);
  await settled(at, answer);
  at.find(".settings-row-control button").click();
  await at.settle();
  at.actions();
  return at;
}

/** A page whose sheet for the person's own App is open from the settings. */
async function openedMine(answer = own(), options) {
  const at = page(options);
  at.apps.mountApps(at.main);
  await settled(at, answer);
  at.find('[data-github-app="mine"] button').click();
  await at.settle();
  at.actions();
  return at;
}

test("one App stands for everyone, and later is one press away", async () => {
  const at = page();
  at.apps.mountApps(at.main);
  assert.deepEqual(at.messages(), [["read", false]]);
  await at.answer();
  assert.equal(at.document.querySelectorAll("[data-github-app]").length, 1);
  assert.deepEqual(at.messages(), [["find", true]], "another computer may have made it");
  await at.answer();
  assert.deepEqual(at.messages(), [["find", false]], "or it wrote in this repository");
  await at.answer();
  assert.deepEqual(at.actions(), [], "asked once");
  await at.press("Create: gwt's GitHub App");
  await at.answer();
  assert.match(at.text(), /name and number in a secret gist of yours/);
  assert.match(at.text(), /does not let you approve your own/);
  assert.match(at.text(), /Create GitHub App/);
  assert.match(at.text(), /install it on the repository of each project/);
  assert.match(at.text(), /Only under octo/);
  assert.equal(at.find(".modal-footer button").textContent, "Later");
  at.actions();
  await at.press("Later");
  assert.equal(at.find("[role=dialog]"), null);
  assert.deepEqual(at.actions(), [], "nothing was started");
  at.restore();
});

test("AC-024: the App is made without a project, from the first setup", async () => {
  const at = page();
  const ready = [];
  at.apps.setSignedIn(false);
  at.apps.mountSetup(at.main, { onReady: value => ready.push(value) });
  await at.answer(own("not_created", { account: "" }));
  assert.match(at.main.textContent, /Once you sign in to GitHub, gwt looks for one/);
  assert.equal(at.find("[data-github-app-start]").disabled, true);
  assert.deepEqual(at.messages(), [["read", false]], "nobody is signed in yet");
  at.apps.setSignedIn(true);
  await at.settle();
  assert.deepEqual(at.messages(), [["find", true]]);
  assert.match(at.main.textContent, /Looking on GitHub/);
  assert.equal(at.find("[data-github-app-start]"), null);
  await at.answer(own());
  assert.match(at.main.textContent, /None from another computer was found.*Find it by its App ID/s);
  await at.press("Create: gwt's GitHub App");
  await at.answer(own());
  assert.equal(at.document.querySelectorAll(".gwt-ghapp__presses li").length, 1, "there is no repository to install it on");
  at.messages();
  await at.press("Create on GitHub");
  assert.deepEqual(at.messages(), [["set_up", true]]);
  await at.answer(own("waiting"), { open: "/github-app/new?ticket=t" });
  assert.equal(at.tabs[0].location.href, "http://127.0.0.1:1234/github-app/new?ticket=t");
  await at.answer(own("created", MADE));
  assert.match(at.find("[role=dialog]").textContent, /Ready to install.*gwt-octo\[bot\].*No repository yet/s);
  await at.press("Close");
  assert.match(at.main.textContent, /gwt-octo\[bot\] is ready\. Once it is installed on a project's repository, you can approve/);
  assert.equal(at.find("[data-github-app-start]"), null);
  assert.deepEqual(ready, [false, true]);
  at.restore();
});

test("AC-026: a computer that cannot keep a key goes on without the App", async () => {
  const at = page();
  const settled = [];
  at.apps.mountSetup(at.main, { onReady: (...value) => settled.push(value) });
  await at.answer({ ...own(), unavailable: "This computer has no credential store." });
  assert.deepEqual(at.messages(), [["read", false]], "nothing is looked for that could not be used");
  assert.match(at.main.textContent, /This computer has no credential store\. gwt writes with your own login\./);
  assert.equal(at.find("[data-github-app-start]"), null);
  assert.equal(at.find("[data-github-app-by-id]"), null);
  assert.deepEqual(settled, [[false, true], [true, false]]);
  at.restore();
});

test("FR-048: a second computer finds the App and takes only a key of its own", async () => {
  const posted = [];
  let refuse = "GitHub does not accept this key for this App ID.";
  const at = page({ post: async (path, fields) => { posted.push([path, fields]); return { error: refuse }; } });
  at.apps.mountSetup(at.main);
  const found = own("key_missing", { ...MADE, settings_url: "https://github.com/settings/apps/gwt-octo/" });
  await at.answer(found);
  assert.match(at.main.textContent, /Found gwt-octo\[bot\], which you made on another computer/);
  await at.press("Use it here: gwt's GitHub App");
  await at.answer(found);
  assert.match(at.text(), /never copies one from another computer/);
  assert.equal(at.find("[data-github-app-go]"), null, "no second App");
  assert.equal(at.find("[data-github-app-make-key]").getAttribute("href"), "https://github.com/settings/apps/gwt-octo/");
  const choose = async file => {
    const input = at.find("[data-github-app-file]");
    Object.defineProperty(input, "files", { value: [file], configurable: true });
    input.dispatchEvent(new at.document.defaultView.Event("change", { bubbles: true }));
    await at.settle();
  };
  at.find("[data-github-app-make-key]").click();
  await at.settle();
  assert.equal(at.find("[data-github-app-steps]").dataset.githubAppSteps, "2");
  at.actions();
  await choose({ size: 1_000_000, text: async () => "" });
  assert.match(at.find("[role=dialog] [role=alert]").textContent, /not a private key/);
  assert.deepEqual(at.messages(), [], "a file that cannot be a key goes nowhere");

  await choose({ size: 1700, text: async () => "PEM" });
  assert.deepEqual(at.messages(), [["add_key", true]]);
  assert.equal(at.find("[data-github-app-steps]").dataset.githubAppSteps, "3");
  await at.answer(found, { open: "/github-app/key?ticket=t1" });
  assert.deepEqual(posted, [["/github-app/key", { ticket: "t1", answer: "json", key: "PEM" }]]);
  await at.answer(found);
  assert.match(at.find("[role=dialog] [role=alert]").textContent, /does not accept this key/);
  assert.equal(at.find("[data-github-app-steps]").dataset.githubAppSteps, "2", "another file can be chosen");
  assert.equal(at.tabs.length, 0);

  refuse = null;
  await choose({ size: 1700, text: async () => "PEM" });
  await at.answer(found, { open: "/github-app/key?ticket=t2" });
  await at.answer(own("created", { ...MADE, key_fingerprint: "SHA256:abc=", settings_url: "https://github.com/settings/apps/gwt-octo/" }));
  assert.match(at.text(), /can use the App on this computer now\. Delete the file.*SHA256:abc=.*Lost a computer\?/s);
  assert.ok(!JSON.stringify(at.sent).includes("PEM"), "the key goes only to the address that takes it");
  at.restore();
});

test("an App is made only under the person's own account", async () => {
  const at = page();
  at.apps.mountIdentity(at.main);
  const answer = view("not_created", { account: "acme", repository: "acme/site" });
  await settled(at, answer);
  assert.match(at.main.textContent, /belongs to acme.*writes here with your own login/);
  assert.equal(at.main.querySelector("button"), null);
  at.restore();
});

test("gwt offers no App here before it knows whose account the person has", async () => {
  const elsewhere = { account: "acme", repository: "acme/site" };
  const unknown = view("not_created", elsewhere, { mine: mine("not_created", { account: "", repository: "" }) });
  const at = page();
  at.apps.mountIdentity(at.main);
  await settled(at, unknown);
  assert.equal(at.main.querySelector("button"), null);
  assert.doesNotMatch(at.main.textContent, /belongs to/);
  at.restore();

  // A dialog that is open when it turns out goes away.
  const open = await opened();
  assert.ok(open.find("[data-github-app-go]"));
  await open.answer(view("not_created", elsewhere));
  assert.equal(open.find("[role=dialog]"), null);
  assert.deepEqual(open.actions(), []);
  open.restore();
});

test("a key on its way keeps the App from being changed, and its outcome stays with its App", async () => {
  let done;
  const at = page({ post: () => new Promise(resolve => { done = resolve; }) });
  at.apps.mountApps(at.main);
  const other = app("ready", { record_id: "r9", account: "acme", repository: "acme/site", name: "gwt-acme", bot_login: "gwt-acme[bot]" });
  const found = own("key_missing", { ...MADE, settings_url: "https://github.com/settings/apps/gwt-octo/" }, { others: [other] });
  await settled(at, found);
  at.find('[data-github-app="mine"] button').click();
  await at.settle();
  await at.answer(found);
  at.find("[data-github-app-make-key]").click();
  await at.settle();
  const input = at.find("[data-github-app-file]");
  Object.defineProperty(input, "files", { value: [{ size: 1700, text: async () => "PEM" }], configurable: true });
  input.dispatchEvent(new at.document.defaultView.Event("change", { bubbles: true }));
  await at.settle();
  await at.answer(found, { open: "/github-app/key?ticket=t1" });

  // Coming back to the window reads again; the answer does not end the upload.
  at.actions();
  at.focus();
  await at.answer(found);
  at.apps.connectionLost();
  await at.settle();
  assert.doesNotMatch(at.text(), /connection to gwt was lost/i);
  assert.ok(at.find("[data-github-app-remove]").disabled);

  // Another App's dialog stays when the upload ends.
  await at.press("Close");
  at.find('[data-github-app="r9"] button').click();
  await at.settle();
  done({ error: "GitHub does not accept this key." });
  await at.settle();
  assert.match(at.find("[role=dialog]").textContent, /gwt-acme/);
  assert.doesNotMatch(at.find("[role=dialog]").textContent, /does not accept this key/);
  assert.ok(!at.find("[data-github-app-remove]").disabled);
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

test("the App can be named by hand when it was not found", async () => {
  const at = await openedMine();
  await at.answer(own());
  await at.press("Add a key for this computer");
  assert.deepEqual(at.messages(), [["add_key", true]]);
  await at.answer(own(), { open: "/github-app/key?ticket=t" });
  assert.equal(at.tabs[0].location.href, "http://127.0.0.1:1234/github-app/key?ticket=t");
  assert.equal(at.timers.length, 1, "the key is sent from the other tab");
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
});

test("AC-014: every state has its own words and one way on", async () => {
  for (const [status, words, action, extra = {}] of [
    ["waiting", /Continue on GitHub/, "Open GitHub again"],
    ["not_returned", /did not come back/, "Start again", { repair_url: "https://github.com/settings/apps" }],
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
  const answer = own("created", { ...MADE, used_by: ["octo/tool", "octo/other"], key_fingerprint: "SHA256:abc=" });
  const at = await openedMine(answer);
  await at.answer(answer);
  await at.press("Remove the App…");
  assert.equal(at.find("[role=dialog] h2").textContent, "Remove the GitHub App gwt-octo?");
  assert.match(at.find("[role=dialog]").textContent,
    /cannot be undone.*deletes its key.*octo\/tool, octo\/other.*own login.*Other computers.*yourself.*ghost.*keep the registration/s);
  assert.equal(at.find(".modal-footer button").textContent, "Keep it");
  assert.deepEqual(at.actions(), [], "the warning asks first");
  await at.press("Keep it");
  assert.ok(at.find('[data-github-app-sheet="created"]'));
  await at.press("Remove the App…");
  assert.match(at.find("[role=dialog]").textContent, /App stays for your other computers.*SHA256:abc=/s);
  await at.press("Only this computer");
  assert.deepEqual(at.actions(), [{ kind: "forget_key", record_id: "r0" }]);
  await at.answer(answer);
  await at.press("Details: gwt's GitHub App");
  await at.answer(answer);
  at.actions();
  await at.press("Remove the App…");
  await at.press("Remove the App");
  assert.deepEqual(at.actions(), [{ kind: "remove", record_id: "r0" }]);
  assert.equal(at.find("[role=dialog]"), null);
  at.restore();
});

test("a project goes back to the person's login only after a question", async () => {
  const at = page();
  at.apps.mountIdentity(at.main);
  await settled(at, VIEW);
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
  await settled(at, VIEW);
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
  await settled(at, VIEW);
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

test("AC-027: a project whose repository lacks the App offers to install it, without asking GitHub", async () => {
  const kept = new Map();
  const localStorage = { getItem: key => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) };
  const at = page({ localStorage });
  const heard = [];
  const guide = at.apps.guide("p1", value => heard.push(value));
  at.apps.reconnected();
  assert.deepEqual(at.messages(), [["read", false]]);
  await at.answer(view("not_installed", MADE));
  assert.deepEqual(heard.at(-1), { repository: "octo/tool" });
  assert.deepEqual(at.messages(), [], "GitHub is not asked");
  assert.equal(at.find("[role=dialog]"), null, "nothing opens by itself");

  guide.open();
  await at.settle();
  assert.match(at.find("[role=dialog]").textContent, /Not installed on this repository/);
  await at.answer(view("not_installed", MADE));
  await at.press("Install on GitHub");
  assert.deepEqual(at.actions().at(-1), { kind: "set_up" });
  await at.answer(view("ready", MADE, { identity: { kind: "app" } }));
  assert.deepEqual(heard.at(-1), { done: "gwt-octo[bot]" });

  await at.answer(view("not_installed", MADE));
  guide.dismiss();
  assert.equal(heard.at(-1), null);
  at.restore();
  const again = page({ localStorage });
  const later = [];
  again.apps.guide("p1", value => later.push(value));
  const other = [];
  again.apps.guide("p2", value => other.push(value));
  await again.answer(view("not_installed", MADE));
  assert.deepEqual([later.at(-1), other.at(-1)], [null, { repository: "octo/tool" }], "remembered for each project");
  again.restore();
});

test("AC-027: nothing is offered where installing would not help or is not the person's to do", async () => {
  for (const [name, answered, options] of [
    ["the App is not made", VIEW],
    ["somebody else's repository", view("not_installed", { ...MADE, record_id: null, account: "company", repository: "company/tool" }, { mine: mine("created", MADE) })],
    ["the project uses the App already", view("not_installed", MADE, { identity: { kind: "app" } })],
    ["the App is installed", view("ready", MADE)],
    ["no place for a key", view("not_installed", MADE, { unavailable: "This computer has no credential store." })],
    ["a browser on another computer", view("not_installed", MADE), { hostname: "gwt.example" }],
    ["no repository", own("created", MADE)],
  ]) {
    const at = page(options);
    let heard = null;
    at.apps.guide("p1", value => { heard = value; });
    await at.answer(answered);
    assert.equal(heard, null, name);
    at.restore();
  }
});

test("AC-028: a check from the chat says that it asks, then what came of it", async () => {
  let online = true;
  const at = await opened(VIEW, { send: () => (online ? "sent" : "unavailable") });
  await at.answer();
  at.sent.length = 0;
  const heard = [];
  const check = () => at.apps.recheck(answer => heard.push(answer));
  check();
  check();
  assert.deepEqual(at.actions(), [{ kind: "check" }], "one check at a time");
  await at.answer(view("write_stopped", MADE, { identity: { kind: "app" } }));
  assert.deepEqual(heard, [{ asking: true }, { error: "GitHub still does not let the App write here." }]);
  check();
  await at.answer(view("ready", MADE, { identity: { kind: "app" } }));
  assert.deepEqual(heard.at(-1), { error: "" });
  online = false;
  check();
  assert.match(heard.at(-1).error, /Not connected to gwt/);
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
