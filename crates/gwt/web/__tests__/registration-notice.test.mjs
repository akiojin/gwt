import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createRegistrationNotice } from "../registration-notice.js";

function mount() {
  const { document, window } = parseHTML("<main></main>");
  globalThis.window = window;
  globalThis.document = document;
  const sent = [];
  const container = document.querySelector("main");
  const notice = createRegistrationNotice({ container, send: event => sent.push(event) });
  const items = () => [...container.querySelectorAll("li")].map(item => item.textContent);
  return { container, notice, sent, items };
}

test("a computer that knew registered agents is told until it was read", () => {
  const { container, notice, sent, items } = mount();
  notice.receive({ kind: "machine_settings", registration_notice: true, worker_count: 3, earlier_personalities: [{ name: "Cedar", text: "Measure first." }] });
  assert.match(container.textContent, /You no longer register agents/);
  assert.match(items().join(" "), /Up to 3 tasks run at once.*Settings, under Tasks/);
  assert.match(items().join(" "), /stay in the history/);
  assert.match(items().join(" "), /no longer used\. You can read and copy it/);
  container.querySelector("button").click();
  assert.deepEqual(sent, [{ kind: "update_machine_settings", registration_notice_read: true }]);
  assert.ok(container.querySelector("section"), "it stays until gwt has saved it");
  notice.receive({ kind: "machine_settings", worker_count: 3 });
  assert.equal(container.querySelector("section"), null);
});

test("it claims no number and no personality this computer does not have", () => {
  const { container, notice, items } = mount();
  notice.receive({ kind: "machine_settings" });
  assert.equal(container.querySelector("section"), null, "a new computer is told nothing");
  notice.receive({ kind: "machine_settings", registration_notice: true });
  assert.equal(items().length, 3);
  assert.doesNotMatch(items().join(" "), /undefined|Up to/);
  notice.receive({ kind: "machine_settings", registration_notice: true, worker_count: 1 });
  assert.match(items().join(" "), /Up to 1 task runs at once/);
});
