import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { parseHTML } from "linkedom";

async function mountProfile(t, envVars, disabledEnv = []) {
  const source = readFileSync(new URL("../profile-window-surface.js", import.meta.url), "utf8")
    .replace('"/ui-state-store.js"', JSON.stringify(new URL("../ui-state-store.js", import.meta.url).href));
  const { createProfileWindowSurface } = await import(
    `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`
  );
  const { document, window } = parseHTML(
    '<html><body><div class="pane"><div class="window-body"></div></div></body></html>',
  );
  // linkedom exposes HTMLSelectElement.value as getter-only.
  Object.defineProperty(window.HTMLSelectElement.prototype, "value", {
    configurable: true, writable: true, value: "",
  });
  const previousDocument = globalThis.document;
  globalThis.document = document;
  const pane = document.querySelector(".pane");
  const sends = [];
  const surface = createProfileWindowSurface({
    send: (event) => sends.push(event),
    windowMap: new Map([["profile", pane]]),
    createNode(tag, className, text = "") {
      const node = document.createElement(tag);
      node.className = className;
      node.textContent = text;
      return node;
    },
    focusWindowLocally() {},
    sendWindowFocus() {},
  });
  t.after(() => {
    surface.disposeProfileWindow("profile");
    globalThis.document = previousDocument;
  });
  surface.mountProfileWindow({ id: "profile" }, pane.firstChild);
  surface.applyProfileReceiveEvent({
    kind: "profile_snapshot",
    id: "profile",
    snapshot: {
      active_profile: "review",
      selected_profile: "review",
      os_env: [],
      profiles: [{ name: "review", description: "", env_vars: envVars, disabled_env: disabledEnv }],
    },
  });
  const keyInput = (key) =>
    pane.querySelector(`[data-env-key="${key}"] input[aria-label^="Environment variable key"]`);
  const type = (input, value) => {
    input.value = value;
    input.dispatchEvent(new window.Event("input"));
  };
  const saved = () => {
    surface.flushProfileSave("profile");
    const { env_vars, disabled_env } = sends.at(-1);
    return { env_vars, disabled_env };
  };
  return { pane, keyInput, type, saved, sends };
}

const API = { key: "API", value: "first" };
const OLD = { key: "OLD", value: "second" };

test("renaming a variable through another one's name leaves the other alone", async (t) => {
  const { pane, keyInput, type, saved, sends } = await mountProfile(t, [API, OLD]);
  const input = keyInput("OLD");
  const before = sends.length;

  type(input, "API");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.match(pane.querySelector(".profile-status").textContent, /already has this name/);
  assert.equal(input.value, "API", "the typed text stays");

  type(input, "API_KEY");
  assert.equal(input.getAttribute("aria-invalid"), "false");
  assert.doesNotMatch(pane.querySelector(".profile-status").textContent, /already has this name/);
  assert.deepEqual(saved(), {
    env_vars: [API, { key: "API_KEY", value: "second" }],
    disabled_env: [],
  });
  assert.equal(sends.length, before + 1);
});

test("a disabled variable keeps its own row while its name passes another one", async (t) => {
  const { keyInput, type, saved } = await mountProfile(t, [API], ["API2", "OLD"]);
  const input = keyInput("OLD");
  for (const typed of ["API", "API2", "API23"]) type(input, typed);
  assert.deepEqual(saved(), { env_vars: [API], disabled_env: ["API2", "API23"] });
});

test("a new variable cannot replace the value of an existing one", async (t) => {
  const { pane, type, saved } = await mountProfile(t, [API, OLD]);
  pane.querySelector(".profile-env-add-row").click();
  const row = pane.querySelector('[data-env-kind="pending"]');
  const [key, value] = row.querySelectorAll("input");
  for (const typed of ["A", "AP", "API"]) type(key, typed);
  type(value, "replacement");
  type(pane.querySelector(".profile-textarea"), "changed");
  assert.deepEqual(saved(), { env_vars: [API, OLD], disabled_env: [] });

  type(key, "API_NEW");
  assert.deepEqual(saved().env_vars, [API, { key: "API_NEW", value: "replacement" }, OLD]);
});
