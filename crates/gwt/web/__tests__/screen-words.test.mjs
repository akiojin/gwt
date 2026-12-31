// SPEC screen-languages: a screen that is shown in another language has no English
// left in it. Every table in web/words/ is held to the same rules. This reads the sources, so a sentence is missed when it is written and
// not when somebody meets it on the screen.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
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
const LANGUAGES = own("web/words/").map(path => /^web\/words\/(\w+)\.js$/.exec(path)[1]).sort();
const screens = SCREENS.map(path => ({ path, ...wordsOf(read(path)) }));
// A sentence may name one value twice.
const slots = text => [...new Set([...text.matchAll(/\{(\d+)!?\}/g)].map(found => found[1]))].sort().join();

// `notShown` looks like a sentence and is not shown: names in a log, codes, and
// what goes to a program or into a public Issue. `putTogether` is a sentence of
// the Rust side that stands in no one string there.
const { notShown: NOT_SHOWN, putTogether: PUT_TOGETHER } = JSON.parse(read("web/__tests__/screen-words-known.json"));

test("every sentence of the screens goes through say", () => {
  const found = screens.flatMap(({ path, bare }) => [...new Set(bare.map(({ text }) => text))].map(text => `${path}: ${text}`));
  assert.deepEqual(found.filter(entry => !NOT_SHOWN.includes(entry)), [],
    "Write say`…` around it, or add it to screen-words-known.json when no person reads it.");
  assert.deepEqual(NOT_SHOWN.filter(entry => !found.includes(entry)), [], "These are gone: take them out of screen-words-known.json.");
});

// index.html is served as it is; web-react/src/hosts/page-words.js says its words again.
test("every word of index.html is said again in the language of the page", () => {
  const page = read("web/index.html").replace(/<!--[\s\S]*?-->|<(script|style|title)[\s\S]*?<\/\1>/g, "");
  const found = [...page.matchAll(/>([^<>]+)<|(?:aria-label|title|placeholder|alt)="([^"]+)"/g)]
    .map(([, text, label]) => (text ?? label).trim()).filter(text => /\p{L}{2}/u.test(text) && text !== "gwt");
  const said = new Set(wordsOf(read("web-react/src/hosts/page-words.js")).said.map(({ key }) => key));
  assert.deepEqual([...new Set(found)].filter(text => !said.has(text)), []);
});

test("gwt is shown in Japanese and in Simplified Chinese", () => assert.deepEqual(LANGUAGES, ["ja", "zh"]));

for (const language of LANGUAGES) {
  test(`every sentence of the screens has its words in ${language}`, () => {
    const { lang, words } = wordsIn(language);
    assert.equal(lang, language);
    const missing = screens.flatMap(({ path, said }) => said.filter(({ key }) => !Object.hasOwn(words, key)).map(({ key, line }) => `${path}:${line}: ${JSON.stringify(key)}`));
    assert.deepEqual(missing, [], `Add a line for each to web/words/${language}.js.`);
  });

  test(`a translation keeps every value of its sentence, and the lines stand in order, in ${language}`, () => {
    const table = wordsIn(language);
    for (const part of [table.words, table.sent]) {
      const keys = Object.keys(part);
      assert.deepEqual(keys.filter(key => slots(key) !== slots(part[key])), []);
      assert.deepEqual(keys, [...keys].sort(), "One line for each sentence, in the order of the English one.");
      assert.deepEqual(keys.filter(key => !part[key].trim()), []);
    }
  });
}

// What one language has, a person who reads another one misses.
test("every language has the same sentences", () => {
  const [first, ...others] = LANGUAGES;
  for (const part of ["words", "sent"]) {
    const keys = Object.keys(wordsIn(first)[part]);
    for (const other of others) {
      const has = Object.keys(wordsIn(other)[part]);
      assert.deepEqual(keys.filter(key => !has.includes(key)), [], `Add these to \`${part}\` in web/words/${other}.js.`);
      assert.deepEqual(has.filter(key => !keys.includes(key)), [], `Add these to \`${part}\` in web/words/${first}.js, or take them out of ${other}.js.`);
    }
  }
});

// A sentence that Rust says in other words now would read in English again.
test("every sentence that gwt sends is still one that its Rust side has", () => {
  const keys = Object.keys(wordsIn(LANGUAGES[0]).sent);
  const crates = new URL("../", crate);
  const sources = readdirSync(crates).flatMap(name => {
    const folder = new URL(`${name}/src/`, crates);
    return existsSync(folder) ? readdirSync(folder, { recursive: true }).filter(file => String(file).endsWith(".rs"))
      .map(file => readFileSync(new URL(String(file).replaceAll("\\", "/"), folder), "utf8")) : [];
  });
  // Every run of 20 letters from the start of a word, of every string: looking
  // each sentence up in the whole source would take minutes.
  const LONG = 20, runs = new Set();
  const starts = text => [...text.matchAll(/(?<![\p{L}\p{N}])[\p{L}\p{N}]/gu)].map(({ index }) => index);
  const add = text => { for (const at of starts(text)) runs.add(text.slice(at, at + LONG)); };
  const strings = /\/\/[^\n]*|'(?:\\.[^']*|[^'\\])'|\br(#*)"([\s\S]*?)"\1|"((?:[^"\\]|\\[\s\S])*)"/g;
  for (const source of sources) {
    for (const [, , raw, plain] of source.matchAll(strings)) {
      // As Rust reads it: a backslash at the end of a line joins it to the next.
      if (raw ?? plain) add(raw ?? plain.replace(/\\\r?\n\s*/g, "").replaceAll('\\"', '"').replaceAll("\\n", "\n")
        .replace(/\\u\{([0-9a-f]+)\}/gi, (_, code) => String.fromCodePoint(parseInt(code, 16))));
    }
  }
  for (const { said, bare } of screens) for (const { key, text } of [...said, ...bare]) add(key ?? text);
  // Some sentences are put together from two or three strings, so a few runs
  // of a sentence stand in no string: at most half of them.
  const gone = keys.filter(key => {
    const all = key.split(/\{\d+\}/).flatMap(piece => starts(piece).filter(at => at + LONG <= piece.length).map(at => piece.slice(at, at + LONG)));
    return all.filter(run => !runs.has(run)).length > all.length / 2;
  });
  assert.deepEqual(gone.filter(key => !PUT_TOGETHER.includes(key)), [], "Change these in the `sent` part of every file of web/words/ to what the Rust side says.");
  assert.deepEqual(PUT_TOGETHER.filter(key => !keys.includes(key)), []);
});
