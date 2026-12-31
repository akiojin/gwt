import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");

function assertParked(element) {
  assert.equal(element.parentElement?.className, "surface-cache");
  assert.equal(element.parentElement.hidden, true);
  assert.equal(element.parentElement.hasAttribute("inert"), true);
  assert.equal(element.isConnected, true, "parking preserves existing view lifecycle checks");
}

test("the title bar offers no second pane and one pane fills the surface area", () => {
  const { document } = parseHTML(html);
  assert.equal(document.getElementById("split-view-button"), null);
  assert.ok(document.querySelector(".surface-area #split-surfaces"));
  assert.equal(document.getElementById("canvas-stage"), null);
});

async function fixture(options = {}) {
  const { createUiStateStore } = await import("../ui-state-store.js");
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const model = createUiStateStore({ catalog: { version: 0 } }, {
    scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); },
  });
  const { createSplitSurfaces } = await import("../split-surfaces.js");
  const { document, window } = parseHTML(html);
  const parking = document.createDocumentFragment();
  const windows = [
    { id: "issues", preset: "issue" },
    { id: "issues", preset: "issue" },
    { id: "settings", preset: "settings" },
    { id: "a", preset: "agent" },
    { id: "b", preset: "codex" },
    { id: "pm", preset: "claude", is_pm: true },
  ];
  const elements = new Map(windows.map((data) => {
    const element = document.createElement("div");
    element.className = "workspace-window";
    element.dataset.id = data.id;
    element.style.left = "120px";
    element.style.width = "600px";
    if (data.preset === "settings") {
      for (const section of ["issues", "system"]) {
        const button = document.createElement("button");
        button.dataset.settingsTab = section;
        button.addEventListener("click", () => {
          data.settingsSection = section;
          model.update(state => ({ catalog: { version: state.catalog.version + 1 } }));
        });
        element.appendChild(button);
      }
    }
    parking.appendChild(element);
    return [data.id, element];
  }));
  const opened = [];
  const agentHosts = [];
  const agents = document.createElement("section");
  const keys = { sent: [], press: name => document.querySelector(`.split-pane__keys button[aria-label="${name}"]`).click() };
  const controller = createSplitSurfaces({
    document,
    sendKey: (id, data) => keys.sent.push([id, data]),
    windowCatalogModel: model,
    onAgentsHost: host => {
      agentHosts.push(host);
      if (host) host.appendChild(agents); else agents.remove();
    },
    getWindows: () => windows,
    getElement: (id) => elements.get(id),
    openSurface: (surface) => opened.push(surface),
    onChange: () => {},
    ...options,
    onLayout: () => {},
  });
  for (const element of elements.values()) controller.park(element);
  return { controller, model, frames, flush, document, window, windows, elements, opened, agents, agentHosts, keys };
}

const pane = document => document.querySelector(".split-pane");

test("one pane shows one surface at a time and reset parks its live DOM", async () => {
  const { controller, document, elements } = await fixture();
  controller.show("issues");
  assert.equal(document.querySelectorAll(".split-pane").length, 1);
  assert.equal(pane(document).dataset.surface, "issues");
  assert.equal(elements.get("issues").closest(".split-pane"), pane(document));
  controller.show("settings");
  assert.equal(pane(document).dataset.surface, "settings");
  assertParked(elements.get("issues"));
  assert.equal(controller.activeSurface(), "settings");
  assert.equal(controller.show("missing"), false);
  assert.equal(controller.focusWindow("settings"), true);
  assert.equal(controller.focusWindow("issues"), false);
  controller.close();
  assert.equal(controller.activeSurface(), null);
  for (const element of elements.values()) {
    assertParked(element);
    assert.equal(element.style.left, "120px");
    assert.equal(element.style.width, "600px");
  }
  assert.equal(document.getElementById("split-surfaces").hidden, false);
  assert.equal(pane(document).hidden, false);
});

test("the keys under a terminal belong to the window on screen", async () => {
  const { controller, document, keys } = await fixture();
  keys.press("Esc");
  controller.showWindow("a");
  assert.ok(document.querySelector(".split-pane__body + .split-pane__keys"));
  keys.press("Esc");
  controller.showWindow("b");
  keys.press("Tab");
  controller.show("agents");
  keys.press("Up");
  assert.deepEqual(keys.sent, [["a", "\u001b"], ["b", "\t"]]);
});

test("catalog bursts reconcile once, local navigation stays synchronous and disposal cancels the frame", async () => {
  const { controller, model, frames, flush, windows, elements, document, agentHosts } = await fixture();
  const settings = document.createElement("select");
  settings.innerHTML = '<option value="Normal" disabled>Normal</option><option value="Continue" selected>Continue</option>';
  elements.get("issues").appendChild(settings);
  controller.show("issues");
  const second = { id: "second-issues", preset: "issue" };
  const element = document.createElement("div");
  controller.park(element);
  elements.set(second.id, element);
  windows.unshift(second);
  const before = model.read();
  const notifications = agentHosts.length;
  for (let version = 1; version <= 50; version++) model.update(() => ({ catalog: { version } }));
  assert.equal(model.read().catalog.version, 50);
  assert.equal(before.catalog.version, 0);
  assert.equal(agentHosts.length, notifications, "receipt must not reconcile hosts before the frame");
  assert.equal(frames.size, 1);
  flush();
  assert.equal(settings.value, "Continue", "host sync must preserve embedded settings choices");
  assert.equal(settings.options[0].hasAttribute("disabled"), true);
  assertParked(element);
  assert.equal(controller.containsWindow("issues"), true, "the view on screen stays while another of its kind arrives");
  assert.equal(pane(document).dataset.catalogVersion, "50");
  assert.equal(agentHosts.length, notifications + 1, "the latest catalog reconciles once");
  model.update(state => ({ ...state, unrelated: 1 }));
  assert.equal(frames.size, 0);
  model.update(() => ({ catalog: { version: 51 } }));
  assert.equal(controller.showWindow(second.id), true, "local navigation reads the latest catalog immediately");
  assert.equal(pane(document).dataset.catalogVersion, "51");
  const afterNavigation = agentHosts.length;
  flush();
  assert.equal(agentHosts.length, afterNavigation, "the pending frame skips a synchronously rendered catalog");
  controller.sync();
  assert.equal(agentHosts.length, afterNavigation + 1, "explicit layout sync still runs at the same revision");
  model.update(() => ({ catalog: { version: 52 } }));
  const last = pane(document);
  controller.dispose();
  assert.equal(frames.size, 0);
  windows.splice(windows.indexOf(second), 1);
  model.update(() => ({ catalog: { version: 53 } }));
  flush();
  assert.equal(last.dataset.catalogVersion, "51");
});

test("Agents hosts its dedicated grid and releases it when switching surfaces", async () => {
  const { controller, elements, agents, agentHosts, opened } = await fixture();
  controller.show("agents");
  assert.equal(agents.closest(".split-pane").dataset.surface, "agents");
  assertParked(elements.get("a"));
  assertParked(elements.get("pm"));
  controller.show("settings");
  assert.equal(agents.parentElement, null);
  assert.equal(agentHosts.at(-1), null);
  controller.show("specs");
  assert.deepEqual(opened, [], "hosted surfaces never ask for a window");
});

test("a missing surface requests the existing launcher once and mounts the arriving window", async () => {
  const { controller, model, flush, windows, opened, document } = await fixture();
  windows.splice(windows.findIndex((w) => w.id === "settings"), 1);
  controller.show("settings");
  controller.sync();
  assert.equal(document.querySelector(".split-pane__empty").textContent, "Opening Settings…");
  controller.show("issues");
  assert.equal(document.querySelector(".split-pane__empty").hidden, true);
  controller.show("settings");
  assert.deepEqual(opened, ["settings"], "leaving and returning preserves the in-flight launch");
  controller.show("agents");
  windows.push({ id: "settings", preset: "settings" });
  model.update(() => ({ catalog: { version: 1 } }));
  windows.splice(windows.findIndex(w => w.id === "settings"), 1);
  model.update(() => ({ catalog: { version: 2 } }));
  flush();
  controller.show("settings");
  assert.deepEqual(opened, ["settings", "settings"], "a view that arrived and closed elsewhere can be launched again");
  windows.push({ id: "settings", preset: "settings" });
  controller.sync();
  assert.equal(controller.containsWindow("settings"), true);
});

// Each load of `?view=issues` used to add one more window that nobody saw.
test("no window is asked for before the project's windows are known", async () => {
  const { controller, model, windows, opened, flush } = await fixture({ isRead: catalog => catalog.version > 0 });
  const known = windows.splice(0);
  controller.show("issues");
  assert.deepEqual(opened, []);
  windows.push(...known);
  model.update(() => ({ catalog: { version: 1 } }));
  flush();
  assert.deepEqual(opened, [], "it is there");
  assert.equal(controller.activeWindowId(), "issues");
  controller.dispose();
});

test("Issues and Settings select their canonical views, not legacy windows sharing a rail category", async () => {
  const { controller, windows, elements, document } = await fixture();
  for (const preset of ["work", "index", "agent_kanban", "profile", "branches"]) {
    const element = document.createElement("div");
    controller.park(element);
    elements.set(preset, element);
    windows.unshift({ id: preset, preset });
  }
  controller.show("issues");
  assert.equal(controller.containsWindow("issues"), true);
  controller.show("settings");
  assert.equal(controller.containsWindow("settings"), true);
  assert.equal(controller.containsWindow("branches"), false);
});

test("PM uses its own window and retains its live DOM", async () => {
  const { controller, document, elements, opened } = await fixture();
  const pm = elements.get("pm");
  const input = document.createElement("textarea");
  pm.appendChild(input);
  controller.show("agents");
  assert.equal(controller.showWindow("pm"), true);
  assert.equal(controller.activeSurface(), "pm");
  assert.equal(pm.closest(".split-pane").dataset.surface, "pm");
  controller.sync();
  assert.deepEqual(opened, [], "PM sync never starts a window");
  controller.show("agents");
  assertParked(pm);
  assert.equal(controller.showWindow("pm"), true);
  assert.equal(pm.querySelector("textarea"), input);
});

test("an agent's window that ends leaves the task list, and asks for no window", async () => {
  const { controller, model, flush, document, windows, opened } = await fixture();
  controller.showWindow("a");
  assert.equal(document.querySelector(".split-pane").dataset.surface, "agent");
  windows.splice(windows.findIndex(data => data.id === "a"), 1);
  model.update(state => ({ catalog: { version: state.catalog.version + 1 } }));
  flush();
  assert.equal(document.querySelector(".split-pane").dataset.surface, "issues");
  assert.deepEqual(opened, []);
});

test("PM auxiliary selection survives sync and returns to the existing PM only after catalog removal", async () => {
  const { controller, model, flush, document, windows, elements, opened } = await fixture();
  const auxiliary = { id: "pm-settings", preset: "settings", surface_owner: "pm" };
  const element = document.createElement("div");
  controller.park(element);
  elements.set(auxiliary.id, element);
  windows.unshift(auxiliary);
  controller.show("settings");
  assert.equal(controller.containsWindow(auxiliary.id), false, "core Settings does not steal PM-owned Settings");
  controller.showWindow(auxiliary.id);
  controller.sync();
  assert.equal(controller.containsWindow(auxiliary.id), true, "a cancelled close or metadata update preserves the auxiliary selection");
  windows.splice(windows.indexOf(auxiliary), 1);
  model.update(() => ({ catalog: { version: 1 } }));
  flush();
  assert.equal(controller.activeSurface(), "pm");
  assert.equal(controller.containsWindow("pm"), true);
  assert.equal(controller.containsWindow(auxiliary.id), false);
  windows.splice(windows.findIndex(data => data.id === "pm"), 1);
  model.update(() => ({ catalog: { version: 2 } }));
  controller.sync();
  assert.equal(controller.containsWindow("pm"), false);
  assert.equal(controller.activeSurface(), "pm");
  assert.deepEqual(opened, [], "removal does not implicitly respawn the PM");
  assert.equal(controller.showWindow("missing-pm"), false);
});

test("showWindow selects any classified view by id without geometry or tab-group state", async () => {
  const { controller, document, windows, elements, agents, model } = await fixture();
  const secondary = { id: "specific-settings", preset: "settings", tab_group_active: false,
    bounds: { x: 4000, y: 4000, width: 10, height: 10 } };
  const logs = { id: "logs", preset: "logs" };
  const consoleView = { id: "console", preset: "console" };
  for (const data of [secondary, logs, consoleView]) {
    const element = document.createElement("div");
    elements.set(data.id, element);
    windows.push(data);
    controller.park(element);
  }
  const input = document.createElement("textarea");
  elements.get(secondary.id).appendChild(input);
  controller.show("issues");
  assert.equal(controller.showWindow(secondary.id), true);
  assert.equal(controller.activeSurface(), "settings");
  assert.equal(controller.containsWindow(secondary.id), true);
  assert.equal(elements.get(secondary.id).hidden, false);
  model.update(() => ({ catalog: { version: 1 } }));
  assert.equal(controller.containsWindow(secondary.id), true, "metadata sync preserves explicit selection");
  controller.show("issues");
  assertParked(elements.get(secondary.id));
  assert.equal(controller.showWindow(secondary.id), true);
  assert.equal(elements.get(secondary.id).querySelector("textarea"), input);
  assert.equal(controller.showWindow(logs.id), true);
  assert.equal(controller.containsWindow(logs.id), true, "classified auxiliary views use the same host");
  assert.equal(controller.showWindow(consoleView.id), true);
  assert.equal(controller.containsWindow(consoleView.id), true, "console keeps its own live view");
  assert.equal(controller.showWindow("a"), true);
  assert.equal(controller.activeSurface(), "agent");
  assert.equal(controller.containsWindow("a"), true, "an agent without a task shows its own window");
  assert.equal(controller.showWindow("missing"), false);
});

test("inactive live views stay in a hidden inert cache outside the pane", async () => {
  const { controller, document, elements } = await fixture();
  controller.show("issues");
  const cache = document.querySelector("#split-surfaces > .surface-cache");
  assert.equal(cache.getAttribute("aria-hidden"), "true");
  assert.equal(cache.closest(".split-pane"), null);
  assertParked(elements.get("settings"));
  controller.show("settings");
  assert.equal(elements.get("settings").closest(".split-pane").hidden, false);
  assertParked(elements.get("issues"));
  assertParked(elements.get("issues"));
});

test("Settings and Issues preserve drafts across surface and section changes", async () => {
  const { controller, windows, elements, model, flush } = await fixture();
  const settings = elements.get("settings"), issues = elements.get("issues");
  const input = addInput(settings, "unsaved labels"), search = addInput(issues, "issue query");
  controller.show("issues");
  controller.show("settings");
  settings.querySelector('[data-settings-tab="issues"]').click();
  model.update(() => ({ catalog: { version: 1 } })); flush();
  assert.equal(controller.activeSurface(), "settings");
  assert.equal(windows.find(data => data.id === "settings").settingsSection, "issues");
  controller.show("issues");
  assert.equal(controller.containsWindow("issues"), true);
  assert.equal(search.value, "issue query");
  assert.equal(input.value, "unsaved labels");
});

function addInput(element, value) {
  const input = element.ownerDocument.createElement("input");
  input.value = value;
  element.appendChild(input);
  return input;
}
