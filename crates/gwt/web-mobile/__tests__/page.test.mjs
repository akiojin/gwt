import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";

const settle = () => new Promise(resolve => setTimeout(resolve, 10));

/// A phone that already knows one computer, which cannot be reached from here.
function phone() {
  const { document } = parseHTML('<!doctype html><html><body><div id="page"></div></body></html>');
  const later = result => {
    const request = { result };
    queueMicrotask(() => request.onsuccess?.());
    return request;
  };
  const stored = new Map([["current", { title: "Shop", hostName: "Shop", expiresAt: Date.now(), mailbox: {} }]]);
  const objectStore = () => ({ get: name => ({ result: stored.get(name) }), delete: name => ({ result: stored.delete(name) }) });
  const transaction = () => {
    const made = { objectStore };
    queueMicrotask(() => made.oncomplete());
    return made;
  };
  document.visibilityState = "visible";
  const window = { top: null, self: null };
  Object.assign(globalThis, {
    document,
    window,
    visualViewport: null,
    scrollTo() {},
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    indexedDB: { open: () => later({ transaction, close() {} }) },
  });
  return document;
}

test("the code being pasted stays when the person comes back from another app", async () => {
  const document = phone();
  const page = document.getElementById("page");
  const press = label => [...page.querySelectorAll("button")].find(button => button.textContent === label).onclick();
  const comeBack = async () => {
    document.dispatchEvent(new document.defaultView.Event("visibilitychange"));
    await settle();
  };
  await import("../page.js");
  await settle();
  press("Cancel");
  await comeBack();
  assert.match(page.textContent, /Connecting to Shop/, "a page at rest connects again");
  press("Cancel");
  press("Pair with another computer");
  press("Paste the code instead");
  page.querySelector("textarea").value = "gwt1:half";
  await comeBack();
  assert.equal(page.querySelector("textarea")?.value, "gwt1:half");
  press("Back");
  assert.match(page.textContent, /Scan the code/);
});
