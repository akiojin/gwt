// Where the messages between agents are kept (Settings > Notifications &
// messages): a copy others can read always says so.
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createMessageStorage } from "../message-storage.js";

const settle = () => new Promise(resolve => setTimeout(resolve, 5));

function fixture(root = "/repo") {
  const { document, window } = parseHTML("<html><body><div id='host'></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const sent = [];
  const storage = createMessageStorage({ send: message => sent.push(message), projectRoot: () => root });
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
