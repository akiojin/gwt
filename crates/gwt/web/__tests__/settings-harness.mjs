import { parseHTML } from "linkedom";
import { createSettingsSurface } from "../settings-surface.js";
import { typeInto } from "./type-into.mjs";

// The real Settings window on a page without a browser. Frames wait for `flush`.
export function createSettings({ onSend, project = { project_root: "/projects/A", title: "Project A" }, phone, ...deps } = {}) {
  const { document, window } = parseHTML("<html><body><main></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  window.gwtPhone = phone;
  const sent = [], focused = [], frames = new Set();
  const flush = () => { for (const run of [...frames]) { frames.delete(run); run(); } };
  const send = message => { const result = onSend?.(message); sent.push(message); return result; };
  const none = () => null;
  const surface = createSettingsSurface({
    send, scheduleFrame: run => { frames.add(run); return () => frames.delete(run); },
    focusWindowLocally: none, activeProjectTab: () => project, focusOrSpawnPreset: (...args) => focused.push(args),
    mountPmSettings: none, mountProjectsFolder: none, renderProjectEnvironments: none, mountEnvironmentSets: none,
    mountNotificationSettings: none, mountMessageStorage: none, mountGithubApps: none, mountGithubIdentity: none, ...deps,
  });
  const show = (body, id = "settings", more = {}) => { surface.renderSettingsWindow(body, { id, title: "Settings", ...more }); return body; };
  return {
    surface, document, window, sent, focused, frames, flush, show,
    body: document.querySelector("main"),
    another: id => show(document.body.appendChild(document.createElement("main")), id),
    open: detail => document.dispatchEvent(new window.CustomEvent("settings:open", { detail })),
  };
}

export const system = (body, name) => body.querySelector(`[id$="-settings-system-${name}"]`);
export const machine = (body, name) => body.querySelector(`[data-machine-setting="${name}"]`);
export const panel = (body, id) => body.querySelector(`[data-settings-panel="${id}"]`);
export const openTab = (body, id) => body.querySelector(`[data-settings-tab="${id}"]`).click();
export const saveStatus = body => body.querySelector('[data-role="system-settings-status"]').textContent;
export const rowTitles = element => [...element.querySelectorAll(".settings-row-title")].map(title => title.textContent);

export function choose(select, value) {
  const options = [...select.querySelectorAll("option")];
  for (const option of options) option.selected = false;
  options.find(option => option.getAttribute("value") === value).selected = true;
  select.dispatchEvent(new globalThis.window.Event("change", { bubbles: true }));
}
export const chosen = select => [...select.querySelectorAll("option")].find(option => option.selected)?.getAttribute("value");

// linkedom leaves the state of a switch to its caller.
export function flip(input) {
  input.checked = !input.checked;
  input.click();
}

// Outside a browser React waits some turns before it draws what a press changed.
export async function settle() {
  for (let turn = 0; turn < 10; turn += 1) await new Promise(resolve => setTimeout(resolve, 3));
}

// A number counts once its field is left.
export function enterNumber(input, value) {
  typeInto(input, value);
  input.dispatchEvent(new globalThis.window.Event("change", { bubbles: true }));
}
