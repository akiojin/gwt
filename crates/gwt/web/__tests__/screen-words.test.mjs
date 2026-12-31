// SPEC screen-languages: a screen that is shown in Japanese has no English left
// in it. This reads the sources, so a sentence is missed when it is written and
// not when somebody meets it on the screen.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { wordsOf } from "./_screen-words.mjs";

const crate = new URL("../../", import.meta.url);
const read = path => readFileSync(new URL(path, crate), "utf8");
const own = folder => readdirSync(new URL(folder, crate), { recursive: true }).map(name => `${folder}${String(name).replaceAll("\\", "/")}`);
const SCREENS = [
  ...own("web/").filter(path => /^web\/[^/]+\.js$/.test(path) && !/\/(?:words|say)\.js$/.test(path)),
  ...own("web-react/src/").filter(path => /\.jsx?$/.test(path)),
  ...own("web-mobile/").filter(path => /^web-mobile\/(?!build)[^/]+\.js$/.test(path)),
];
const wordsIn = language => {
  const page = {};
  vm.runInNewContext(read(`web/words/${language}.js`), page);
  return page.gwtWords;
};
const screens = SCREENS.map(path => ({ path, ...wordsOf(read(path)) }));
// A sentence may name one value twice.
const slots = text => [...new Set([...text.matchAll(/\{(\d+)!?\}/g)].map(found => found[1]))].sort().join();

// Looks like a sentence and is not shown: names in a log, codes, and what goes
// to a program or into a public Issue.
const NOT_SHOWN = JSON.parse(read("web/__tests__/screen-words-not-shown.json"));

test("every sentence of the screens goes through say", () => {
  const found = screens.flatMap(({ path, bare }) => [...new Set(bare.map(({ text }) => text))].map(text => `${path}: ${text}`));
  assert.deepEqual(found.filter(entry => !NOT_SHOWN.includes(entry)), [],
    "Write say`…` around it, or add it to screen-words-not-shown.json when no person reads it.");
  assert.deepEqual(NOT_SHOWN.filter(entry => !found.includes(entry)), [], "These are gone: take them out of screen-words-not-shown.json.");
});

test("every sentence of the screens has its Japanese words", () => {
  const { lang, words } = wordsIn("ja");
  assert.equal(lang, "ja");
  const missing = screens.flatMap(({ path, said }) => said.filter(({ key }) => !Object.hasOwn(words, key)).map(({ key, line }) => `${path}:${line}: ${JSON.stringify(key)}`));
  assert.deepEqual(missing, [], "Add a line for each to web/words/ja.js.");
});

test("a translation keeps every value of its sentence, and the lines stand in order", () => {
  const { words } = wordsIn("ja"), keys = Object.keys(words);
  assert.deepEqual(keys.filter(key => slots(key) !== slots(words[key])), []);
  assert.deepEqual(keys, [...keys].sort(), "One line for each sentence, in the order of the English one.");
  assert.deepEqual(keys.filter(key => !words[key].trim()), []);
});
