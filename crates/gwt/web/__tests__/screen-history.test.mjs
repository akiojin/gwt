import test from "node:test";
import assert from "node:assert/strict";
import { createScreenHistory } from "../screen-history.js";

// The part of the browser's history a page has.
function browser({ touched = true } = {}) {
  const entries = [{ state: null }];
  let at = 0, onPop = null;
  const window = {
    navigator: { userActivation: { hasBeenActive: touched } },
    history: {
      get state() { return entries[at].state; },
      pushState: state => { entries.splice(at + 1, entries.length, { state }); at += 1; },
      replaceState: state => { entries[at] = { state }; },
    },
    addEventListener: (_type, listener) => { onPop = listener; },
    removeEventListener: () => { onPop = null; },
  };
  const go = by => { at += by; onPop?.({ state: entries[at].state }); };
  return { window, entries, touch: () => { window.navigator.userActivation.hasBeenActive = true; }, back: () => go(-1), forward: () => go(1) };
}

test("Back and Forward show the screens a person came from", () => {
  const page = browser();
  const shown = [];
  const places = createScreenHistory({ window: page.window, show: place => { shown.push(place); places.seen(place); } });
  const chat = { screen: "chat", window: null }, task = { screen: "task", issue: 44, lone: null, title: "Ship it" };
  const specs = { screen: "specs", window: null };
  for (const place of [chat, task, task, specs]) places.seen(place);
  assert.equal(page.entries.length, 3, "the same screen twice is one place");
  page.back();
  page.back();
  assert.deepEqual(shown, [task, chat]);
  page.forward();
  assert.deepEqual(shown.at(-1), task);
  assert.equal(page.entries.length, 3, "going back adds nothing");
  places.seen(chat);
  assert.equal(page.entries.length, 3, "a new choice takes the place of what lay ahead");
});

test("screens that come up by themselves are not places to go back to", () => {
  const page = browser({ touched: false });
  const places = createScreenHistory({ window: page.window, show: () => {} });
  places.seen({ screen: "issues", window: null });
  places.seen({ screen: "chat", window: null });
  assert.equal(page.entries.length, 1);
  page.touch();
  places.seen({ screen: "issues", window: null });
  places.seen({ screen: "issues", window: "tab-1::issue-1" });
  assert.equal(page.entries.length, 2, "its window arrives for the same screen");
  assert.equal(page.entries[1].state.gwtPlace.window, "tab-1::issue-1");
});

test("a screen that is gone leaves the entry on what is shown instead", () => {
  const page = browser();
  const places = createScreenHistory({ window: page.window, show: () => places.seen({ screen: "chat", window: null }) });
  places.seen({ screen: "agent", window: "tab-1::agent-1" });
  places.seen({ screen: "specs", window: null });
  page.back();
  assert.equal(page.entries.length, 2);
  assert.equal(page.entries[0].state.gwtPlace.screen, "chat");
});
