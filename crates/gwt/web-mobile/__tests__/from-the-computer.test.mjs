// The talk with the PM, as the computer really sends it: `phone_chat_test.rs`
// writes from-the-computer.json, and fails when gwt sends something else.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { ProjectScreen } from "../project.js";

const SENDS = JSON.parse(readFileSync(new URL("./from-the-computer.json", import.meta.url), "utf8"));

function open() {
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  const element = (name, properties = {}, ...children) => {
    const node = Object.assign(document.createElement(name), properties);
    node.append(...children);
    return node;
  };
  const screen = new ProjectScreen(element, { ask: () => new Promise(() => {}), now: () => new Date("2026-12-26T09:20:00Z") });
  document.body.append(screen.node);
  screen.follows(true);
  return screen;
}
const all = (screen, selector) => [...screen.log.querySelectorAll(selector)];
const texts = (screen, selector) => all(screen, selector).map(node => node.textContent);
const mine = screen => all(screen, ".mine").map(node => node.querySelector(".words").textContent.replace("You: ", ""));

test("words on their way and one that did not go stand in the talk, and are gone once the PM has them", () => {
  const screen = open();
  screen.receive(SENDS["on the way"]);
  const long = SENDS["on the way"].messages[0].text;
  assert.deepEqual(mine(screen), [long, "Look around", "Go on", "And this"]);
  const trouble = all(screen, ".trouble");
  assert.equal(trouble.length, 1, "only one did not go");
  assert.match(trouble[0].textContent, /The PM is not running\./);

  screen.receive(SENDS.answered);
  assert.deepEqual(mine(screen), [long, "Go on"], "each stands there once");
  assert.equal(all(screen, ".trouble").length, 0, "no word of a failure stays");
});

test("an answer of the PM is drawn as what it is, and shows none of its signs", () => {
  const screen = open();
  screen.receive(SENDS.answered);
  const answer = all(screen, ".words").at(-1);
  assert.equal(answer.querySelector("a").getAttribute("href"), "https://example.com/settings");
  assert.equal(answer.querySelector("a").textContent, "the page");
  assert.deepEqual([...answer.querySelectorAll("ul li")].map(node => node.textContent), ["the first part", "the second part"]);
  assert.equal(answer.querySelectorAll("ol li").length, 2);
  assert.equal(answer.querySelectorAll("table tr").length, 3);
  assert.match(answer.querySelector("pre").textContent, /npm test/);
  const plain = answer.cloneNode(true);
  plain.querySelector("pre").remove();
  assert.doesNotMatch(plain.textContent, /\*\*|\]\(|\| ---|```|`/);
});
