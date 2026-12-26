// Where the messages between agents are kept (Settings > Notifications &
// messages): a copy others can read always says so.
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createMessageStorage } from "../message-storage.js";
import { createTeamSettings } from "../team-settings.js";
import { createUiStateStore } from "../ui-state-store.js";

const settle = () => new Promise(resolve => setTimeout(resolve, 5));

function fixture(root = "/repo", delivery, more = {}) {
  const { document, window } = parseHTML("<html><body><div id='host'></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const storage = createMessageStorage({ send: message => { sent.push(message); return delivery; }, projectRoot: () => root, ...more });
  const host = document.getElementById("host");
  return { sent, storage, host };
}

const config = (more = {}) => ({ kind: "project_board_config", project_root: "/repo", resolved_provider: "local", ...more });

test("the project's place is read once its settings open, and an answer for another project is ignored", async () => {
  const { sent, storage, host } = fixture();
  storage.mount(host);
  assert.deepEqual(sent, [{ kind: "get_project_board_config", project_root: "/repo" }]);
  storage.receive(config({ project_root: "/other" }));
  await settle();
  assert.equal(host.textContent, "", "nothing is claimed before the answer");
  storage.receive(config());
  await settle();
  assert.match(host.textContent, /Kept on this computer/);
  assert.equal(host.querySelector("button"), null);
  assert.equal(host.querySelector('[role="switch"]').checked, false, "sharing starts off");
});

test("messages copied to GitHub Discussions say who can read them, and why a copy failed", async () => {
  const { storage, host } = fixture();
  storage.mount(host);
  storage.receive(config({ discussion: { repository: "owner/repo", problem: "signed_out" } }));
  await settle();
  assert.match(host.textContent, /Copied to GitHub Discussions owner\/repo/);
  assert.match(host.textContent, /Anyone who can open the repository can read them/);
  assert.match(host.querySelector('[role="alert"]').textContent, /not signed in to GitHub/);
});

test("a place that is no longer offered is named, and one press brings the messages back", async () => {
  const { sent, storage, host } = fixture();
  storage.mount(host);
  storage.receive(config({ resolved_provider: "slack" }));
  await settle();
  assert.match(host.textContent, /still kept in Slack, which gwt no longer offers/);
  host.querySelector('[data-action="project-messages-keep-here"]').click();
  assert.deepEqual(sent.at(-1), { kind: "update_project_board_config", project_root: "/repo", provider: "local" });
});

test("without an open project there is nothing to show or ask", () => {
  const { sent, storage, host } = fixture("");
  assert.equal(storage.mount(host), null);
  assert.deepEqual(sent, []);
});

const SHARED = { enabled: true, category: "General", repository: "octo/app", url: "https://github.com/octo/app/discussions", unsent: 0, refused: 0 };
const press = element => element.dispatchEvent(new globalThis.window.Event("click", { bubbles: true }));
// A browser flips a checkbox before the page hears of the press.
const flip = input => { input.checked = !input.checked; press(input); };

test("FR-034: sharing says who will read the messages, and starts only after a second press", async () => {
  const { sent, storage, host } = fixture();
  storage.mount(host);
  storage.receive(config({ sharing: { ...SHARED, enabled: false, visibility: "PUBLIC", unsent: 2 } }));
  await settle();
  const share = () => host.querySelector('[role="switch"]');
  flip(share());
  await settle();
  assert.equal(sent.length, 1, "the switch alone sends nothing");
  const ask = host.querySelector("[data-share-ask]");
  assert.match(ask.textContent, /octo\/app is public: everybody on the internet can read them/);
  assert.match(ask.textContent, /every project on this computer/);
  assert.match(ask.textContent, /2 messages from the last time this was on also go out/);
  assert.match(ask.textContent, /What is on GitHub stays there/);
  press([...ask.querySelectorAll("button")].find(button => button.textContent === "Do not share"));
  await settle();
  assert.equal(host.querySelector("[data-share-ask]"), null);
  assert.equal(sent.length, 1);

  flip(share());
  await settle();
  press(host.querySelector('[data-action="share-messages"]'));
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "update_board_discussions", enabled: true });
  assert.equal(share().disabled, true, "until gwt answers");
  storage.receive(config({ sharing: { ...SHARED, visibility: "PRIVATE", last_checked: "2026-12-26T01:00:00Z" } }));
  await settle();
  assert.equal(share().checked, true);
  assert.match(host.textContent, /Shared in the Discussions of octo\/app\. Everybody who can open octo\/app can read them/);
  assert.doesNotMatch(host.textContent, /Kept on this computer/);

  flip(share());
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "update_board_discussions", enabled: false }, "stopping needs no second press");
});

test("FR-027: what keeps messages from GitHub is named with the way out", async () => {
  const { sent, storage, host } = fixture();
  storage.mount(host);
  const shown = async more => {
    storage.receive(config({ sharing: { ...SHARED, ...more } }));
    await settle();
    return host.querySelector("[data-project-messages]").textContent;
  };
  const again = () => host.querySelector('[data-action="share-again"]');
  assert.match(await shown({ problem: "discussions_disabled", unsent: 1 }), /Discussions are off in octo\/app\. Turn them on.*1 message not on GitHub yet/s);
  assert.match(await shown({ problem: "category_missing", category: "Ideas" }), /no Discussions category named Ideas/);
  assert.match(await shown({ problem: "no_permission" }), /cannot write Discussions in octo\/app/);
  assert.match(await shown({ problem: "something_new" }), /could not be sent/);
  assert.match(await shown({ refused: 1 }), /1 message could not be sent, and stays on this computer/);
  press(again());
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "retry_board_sharing", project_root: "/repo" });
  assert.equal(again().textContent, "Trying…");
  assert.match(await shown({ problem: "rate_limited", retry_at: "2026-12-26T01:00:00Z" }), /request limit.*tries again at/);
  assert.equal(again(), null, "a limit has to pass");
  assert.match(await shown({ elsewhere: 2 }), /2 messages written while this project pointed to another repository stay on this computer/);
  assert.equal(again(), null, "trying again would not move them");
  assert.match(await shown({ repository: undefined, problem: "no_repository" }), /no GitHub repository, so its messages stay/);
  assert.equal(again(), null);
});

test("a press while the connection is gone, and a setting that was not saved, say so", async () => {
  const { storage, host } = fixture("/repo", "unavailable");
  storage.mount(host);
  storage.receive(config({ sharing: SHARED }));
  await settle();
  flip(host.querySelector('[role="switch"]'));
  await settle();
  assert.match(host.textContent, /Not connected to gwt/);
  assert.equal(host.querySelector('[role="switch"]').disabled, false);
  storage.receive(config({ sharing: SHARED, message: "The setting was not saved: read-only" }));
  await settle();
  assert.match(host.textContent, /not saved: read-only/);
});

test("FR-036: a repository that became public gets nothing until the person agrees", async () => {
  const { sent, storage, host } = fixture();
  storage.mount(host);
  storage.receive(config({ sharing: { ...SHARED, visibility: "PUBLIC", problem: "became_public", retry_at: "2026-12-26T01:00:00Z", unsent: 2 } }));
  await settle();
  const shown = host.querySelector("[data-project-messages]").textContent;
  assert.match(shown, /octo\/app is public now, and was not before\. gwt stopped sending/);
  assert.match(shown, /2 messages written before go out too/);
  assert.doesNotMatch(shown, /tries again at/);
  assert.equal(host.querySelector('[data-action="share-again"]'), null, "trying again is not the answer");
  assert.equal(sent.length, 1);
  press(host.querySelector('[data-action="share-public"]'));
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "retry_board_sharing", project_root: "/repo", allow_public: "octo/app" });
  assert.equal(host.querySelector('[data-action="share-public"]').disabled, true);
});

test("the buttons come back after a lost connection, with the place read again", async () => {
  const { sent, storage, host } = fixture();
  storage.connected();
  assert.deepEqual(sent, [], "nothing was on its way");
  storage.mount(host);
  storage.receive(config({ sharing: SHARED }));
  await settle();
  storage.connected();
  assert.equal(sent.length, 1);
  flip(host.querySelector('[role="switch"]'));
  await settle();
  assert.equal(host.querySelector('[role="switch"]').disabled, true);
  storage.connected();
  await settle();
  assert.equal(host.querySelector('[role="switch"]').disabled, false);
  assert.deepEqual(sent.at(-1), { kind: "get_project_board_config", project_root: "/repo" });
  assert.equal(sent.filter(message => message.kind === "update_board_discussions").length, 1, "a change is not sent twice");
});

// SPEC team-work-on-github FR-035.
test("the mark at the top is read again when sharing is switched on or off", () => {
  const asked = [];
  const team = createTeamSettings({ send: message => asked.push(message.action), replies: createUiStateStore(null) });
  const { storage } = fixture("/repo", "sent", { onSharingChanged: team.askSharing });
  const off = config({ sharing: { ...SHARED, enabled: false } }), on = config({ sharing: SHARED });
  storage.receive(off);
  storage.receive(off);
  assert.deepEqual(asked, [], "each connection asks once already");
  storage.receive(on);
  storage.receive(on);
  storage.receive(off);
  assert.deepEqual(asked, ["sharing", "sharing"]);
});
