// The launch wizard as the page has it: the empty dialog of index.html, the
// surface that keeps its state, and what was sent to gwt.
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

export function launchWizard(overrides = {}) {
  return { title: "Launch Agent", branch_name: "work/one", selected_branch_name: "work/one", branch_mode: "use_selected", show_back_button: true,
    show_branch_controls: true, show_manual_setup: false, show_runtime_confirmation: false, show_confirm: false, show_start_methods: false,
    runtime_context_resolved: true, primary_action_enabled: true, launch_summary: [], progress_steps: [], ...overrides };
}

export async function launchWizardHarness({ sendResult = "sent" } = {}) {
  const { document, window } = parseHTML(`<!doctype html><html><body><button id="opener">Open</button>
    <div class="modal-backdrop" id="wizard-modal" aria-hidden="true">
      <div class="modal-shell is-wizard" role="dialog" aria-modal="true" aria-labelledby="wizard-title" tabindex="-1"></div>
    </div></body></html>`);
  globalThis.window = window;
  globalThis.document = document;
  // linkedom keeps no focus, and its selects cannot be set.
  let focused = document.getElementById("opener");
  Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused?.isConnected ? focused : document.body });
  window.HTMLElement.prototype.focus = function () {
    if (focused === this) return;
    const left = focused;
    focused = this;
    left?.dispatchEvent(new window.Event("focusout", { bubbles: true }));
    this.dispatchEvent(new window.Event("focusin", { bubbles: true }));
  };
  window.HTMLElement.prototype.attachEvent = window.HTMLElement.prototype.detachEvent = () => {};
  const { createLaunchWizardSurface } = await import("../launch-wizard-surface.js");
  const harness = { document, sent: [], options: [], searches: [], opened: [], project: "/one", sendResult };
  const surface = createLaunchWizardSurface({
    document,
    sendWizardAction: (action, options) => { harness.sent.push(action); harness.options.push(options); return harness.sendResult; },
    requestWorkAdvisory: request => harness.searches.push(request),
    similarWork: { opens: result => Boolean(result.target?.issue_number), open: result => harness.opened.push(result.title) },
    currentProject: () => harness.project,
  });
  const event = (type, extra) => Object.assign(new window.Event(type, { bubbles: true, cancelable: true }), extra);
  const props = node => node[Object.keys(node).find(key => key.startsWith("__reactProps"))];
  // Called outside an event, React draws a moment later.
  const drawn = () => new Promise(resolve => setImmediate(resolve));
  const element = target => {
    const node = typeof target === "string" ? document.querySelector(target) : target;
    assert.ok(node, String(target));
    return node;
  };
  return Object.assign(harness, {
    surface,
    show: overrides => surface.applyLaunchWizardStateEvent({ wizard: overrides && launchWizard(overrides) }),
    find: selector => document.querySelector(selector),
    texts: selector => [...document.querySelectorAll(selector)].map(node => node.textContent),
    body: () => document.getElementById("wizard-body")?.textContent ?? "",
    // A disabled button takes no press, as in a browser.
    click(target) { const node = element(target); if (!node.disabled) node.dispatchEvent(event("click")); },
    key(target, key) { const press = event("keydown", { key }); element(target).dispatchEvent(press); return press; },
    // Typing, or moving a slider: React's own change. The browser's comes once
    // the value is settled.
    async write(target, value) { props(element(target)).onChange({ target: { value } }); await drawn(); },
    async settle(target, value) {
      const node = element(target);
      await this.write(node, value);
      Object.defineProperty(node, "value", { configurable: true, writable: true, value });
      node.dispatchEvent(event("change"));
      delete node.value;
      await drawn();
    },
    choose: (label, value) => harness.write(`select[aria-label="${label}"]`, value),
    async check(target, checked) { props(element(target)).onChange({ target: { checked } }); await drawn(); },
    leave(target) { element(target).dispatchEvent(event("focusout")); },
    selected: label => props(element(`select[aria-label="${label}"]`)).value,
    checked: target => props(element(target)).checked,
    value: target => props(element(target)).value,
    last: () => harness.sent.at(-1),
  });
}
