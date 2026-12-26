import assert from "node:assert/strict";
import test from "node:test";
import { parseHTML } from "linkedom";

import { createProjectContainers } from "../project-containers.js";
import { createUiStateStore } from "../ui-state-store.js";
import { settle } from "./settings-harness.mjs";

const APP = { folder: "/work/one", branch: "work/one", service: "app", state: "running", agents: ["Akane"] };
const DB = { folder: "/work/main", service: "db", state: "stopped", agents: [] };

function page() {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sent = [], replies = createUiStateStore(null), host = document.querySelector("main");
  const section = createProjectContainers({ replies, send: message => { sent.push(message); } });
  section.mount(host);
  return {
    host, sent, text: () => host.textContent,
    named: label => host.querySelector(`[aria-label="${label}"]`),
    button: name => [...host.querySelectorAll("button")].find(item => item.textContent === name),
    answer: async view => {
      replies.update(() => ({ kind: "containers", request_id: sent.at(-1).request_id, uses_compose: true, containers: [APP, DB], ...view }));
      await settle();
    },
  };
}

// docker-devcontainer-ui AC-031.
test("the containers show where they are, how they are and who works in them", async () => {
  const { sent, text, named, answer } = page();
  assert.deepEqual(sent, [{ kind: "load_containers", request_id: 1 }]);
  assert.equal(text(), "", "nothing is shown before gwt knows that the project uses Compose");
  await answer({});
  assert.match(text(), /appwork\/one\. Running\. Akane works in it\./);
  assert.match(text(), /dbmain\. Stopped\./);
  assert.ok(named("Stop app in work/one") && named("Recreate db in main") && named("Start db in main"));
  assert.equal(named("Stop db in main"), null, "a stopped one is not stopped again");
});

test("a project without Compose has no such section", async () => {
  const { text, answer } = page();
  await answer({ uses_compose: false, containers: [] });
  assert.equal(text(), "");
});

// docker-devcontainer-ui AC-032, AC-033.
test("a question names who stops, and only the answer changes the container", async () => {
  const { sent, text, named, button, answer } = page();
  await answer({});
  named("Stop app in work/one").click();
  await settle();
  assert.deepEqual(sent.at(-1), { kind: "change_container", request_id: 2, action: "stop", folder: "/work/one", service: "app", agreed_agents: null });
  assert.match(text(), /work\/one\. Stopping…/);
  const confirm = { folder: "/work/one", service: "app", action: "stop", agents: ["Akane"] };
  await answer({ confirm });
  assert.match(text(), /Stop this container\?Akane works in it and stops too\. gwt starts the container again/);
  button("Leave it").click();
  await settle();
  assert.doesNotMatch(text(), /Stop this container\?/);
  assert.equal(sent.length, 2, "leaving it asks gwt nothing");

  named("Recreate app in work/one").click();
  await settle();
  await answer({ confirm: { ...confirm, action: "recreate", agents: [] } });
  assert.match(text(), /Recreate this container\?What was changed inside the container is lost\. Named volumes stay\./);
  button("Recreate").click();
  await settle();
  assert.equal(sent.at(-1).agreed_agents, 0);
  await answer({ error: "no space left" });
  assert.match(text(), /no space left/);
  assert.doesNotMatch(text(), /Recreate this container\?/);
});
