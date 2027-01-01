// The one question gwt asks before something that cannot be taken back.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { createConfirmSheet } from "../confirm-sheet.js";

function page() {
  const { document, window } = parseHTML("<!doctype html><html><body><button id='opener'>Discard</button></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const sheet = createConfirmSheet({ document });
  const dialog = () => document.querySelector('[role="alertdialog"]');
  const press = async answer => { dialog().querySelector(`[data-confirm="${answer}"]`).click(); await new Promise(setImmediate); };
  return { document, window, sheet, dialog, press };
}

test("only the button that names the act says yes", async () => {
  const { sheet, dialog, press, document, window } = page();
  assert.equal(dialog(), null);
  const first = sheet.ask("Delete \"review\"?\nIts values are gone too.", { title: "Delete this set", action: "Delete" });
  await new Promise(setImmediate);
  assert.equal(dialog().querySelector("h2").textContent, "Delete this set");
  assert.deepEqual([...dialog().querySelectorAll("p")].map(line => line.textContent), ['Delete "review"?', "Its values are gone too."]);
  assert.deepEqual([...dialog().querySelectorAll(".modal-footer button")].map(button => button.textContent), ["Cancel", "Delete"]);
  await press("no");
  assert.equal(await first, false);
  assert.equal(dialog(), null, "the sheet is gone once answered");

  const second = sheet.ask("Delete it?", { title: "Delete", action: "Delete" });
  await new Promise(setImmediate);
  await press("yes");
  assert.equal(await second, true);

  const third = sheet.ask("Delete it?", { title: "Delete", action: "Delete" });
  await new Promise(setImmediate);
  const escape = new window.Event("keydown", { bubbles: true, cancelable: true });
  escape.key = "Escape";
  dialog().dispatchEvent(escape);
  assert.equal(await third, false);

  const older = sheet.ask("Delete one?", { title: "Delete", action: "Delete" });
  const newer = sheet.ask("Delete two?", { title: "Delete", action: "Delete" });
  assert.equal(await older, false, "a question that was replaced is a no");
  await new Promise(setImmediate);
  assert.match(dialog().textContent, /Delete two/);
  document.querySelector(".confirm-sheet").click();
  assert.equal(await newer, false, "a press beside the sheet is a no");

  const gone = sheet.ask("Delete it?", { title: "Delete", action: "Delete" });
  sheet.dismiss();
  assert.equal(await gone, false, "a question that holds no more is a no");
  sheet.dismiss();
});

test("no screen opens a window of the browser to ask or to tell", () => {
  const roots = [new URL("../", import.meta.url), new URL("../../web-react/src/surfaces/", import.meta.url)];
  const using = roots.flatMap(root => readdirSync(root).filter(name => /\.jsx?$/.test(name))
    .filter(name => /(?:window|defaultView\??)\.(?:confirm|alert|prompt)\b/.test(readFileSync(new URL(name, root), "utf8"))));
  assert.deepEqual(using, []);
});
