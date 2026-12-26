import { test } from "node:test";
import assert from "node:assert/strict";
import { createFolderPickerController } from "../folder-picker.js";

test("folder picker callbacks read immutable authority and selected data in order", () => {
  const changes = [], selected = [], sends = [];
  const picker = createFolderPickerController({
    send: event => sends.push(event),
    onChange: (pending, message) => changes.push({ pending, message }),
    onSelected: event => selected.push({ event, pending: changes.at(-1).pending }),
  });
  assert.equal(changes.length, 0, "mount does not notify existing callbacks");
  picker.begin("clone_parent");
  const pending = changes.at(-1).pending;
  assert.ok(Object.isFrozen(pending), "observers cannot mutate request authority");
  picker.receive({ kind: "picker_started", purpose: "clone_parent", request_id: 7 });
  assert.equal(changes.length, 1, "request acknowledgement does not rebuild the form");
  assert.equal(pending.request_id, null, "previous snapshots stay unchanged");
  const event = { kind: "picker_selected", purpose: "clone_parent", request_id: 7, path: "/projects" };
  picker.receive(event);
  event.path = "/mutated";
  assert.equal(selected[0].event.path, "/projects");
  assert.ok(Object.isFrozen(selected[0].event));
  assert.equal(selected[0].pending, null, "clear busy state before delivering the destination");
  assert.deepEqual(sends, [{ kind: "select_clone_project_parent" }]);
  picker.dispose();
});
