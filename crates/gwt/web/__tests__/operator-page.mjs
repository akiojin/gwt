// A project's page with its strip and its hotkey reference, for tests that read
// what the strip shows. The functions feed it as app.js does.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";
import { initOperatorShell, mountStatusStrip } from "../operator-shell.js";
import { createUiStateStore } from "../ui-state-store.js";

export const html = readFileSync(fileURLToPath(new URL("../index.html", import.meta.url)), "utf8");
const pages = new WeakMap();

export function operatorPage(view = {}) {
  const { document, window } = parseHTML(html);
  globalThis.window ??= window;
  globalThis.document ??= document;
  return { document, window, strip: mountStrip(document, view) };
}

// The whole page as it first shows, the hotkey reference included.
export function shownPage() {
  const page = operatorPage();
  return { ...page, ...initOperatorShell({ document: page.document, window: { localStorage: null } }) };
}

// The strip alone, for a document that has no page around it.
export function mountStrip(document, view = {}) {
  if (!document.getElementById("app-foot-strip")) {
    const container = document.createElement("div");
    container.id = "app-foot-strip";
    document.body.append(container);
  }
  const page = { focusWindow: null, send: null };
  page.strip = mountStatusStrip({ document,
    view: { document, Date, setTimeout: () => 0, clearTimeout() {}, ...view },
    onFocusWindow: id => page.focusWindow?.(id), sendRestart: message => page.send?.(message) });
  pages.set(document, page);
  return page.strip;
}

export const settled = () => new Promise(resolve => setImmediate(resolve));
// Points at the strip's Load cell, which opens its detail.
export async function openLoadDetail(document, window, event = "mouseover") {
  document.getElementById("op-strip-runtime-health").dispatchEvent(new window.Event(event, { bubbles: true }));
  await settled();
  return document.getElementById("op-runtime-health-detail");
}

const atOnce = value => createUiStateStore(value, { scheduleFrame: run => { run(); return () => {}; } });
export const applyTelemetryCounts = (document, counts) => pages.get(document).strip.applyTelemetryCounts(counts);
export const subscribeOperatorSummary = (document, model) => pages.get(document).strip.watchSummary(model);
export const subscribeRuntimeHealth = (document, model) => pages.get(document).strip.watchRuntimeHealth(model);
export function applyRuntimeHealth(document, snapshot, { focusWindow = null } = {}) {
  pages.get(document).focusWindow = focusWindow;
  subscribeRuntimeHealth(document, atOnce(snapshot));
}
export function subscribeProjectOwnerHealth(document, model, { send = null } = {}) {
  pages.get(document).send = send;
  return pages.get(document).strip.watchOwnerHealth(model);
}
export const renderIssueMonitorStatus = (document, status) => subscribeOperatorSummary(document, atOnce({ autoRun: status,
  queued: status.queue_len ?? 0, active: status.active_count ?? 0, maxActive: status.max_active_agents ?? 1 }));
export { initOperatorShell };
