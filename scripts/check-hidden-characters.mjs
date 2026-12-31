#!/usr/bin/env node
// Fails when a file of this repository holds characters that no editor and no
// review shows (specs/core/autonomous-execution-auto-merge.md FR-016).
//
// Programs have been hidden in variation selectors and orders for an AI in tag
// characters. This repository needs neither, so the rule is stricter than the
// one gwt keeps for the repositories it works on (crates/gwt-core/src/
// hidden_text.rs): only an emoji may carry a selector or a joiner. Write any
// other one as an escape such as \u{200b}.

import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HIDDEN =
  /[\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u202a-\u202e\u2028\u2029\u2060-\u206f\u2800\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb\u{13430}-\u{13455}\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0000}-\u{e0fff}]|[\ue000-\uf8ff\u{f0000}-\u{fffff}\u{100000}-\u{10ffff}]{3,}/gu;
const SIGN = /\p{Extended_Pictographic}|\p{Emoji_Modifier}/u;
// What a picture or a font may hold by chance stays below this.
const BINARY_RUN = 8;

/** The places in `text` that hide something, as `{ line, code }`. */
export function hiddenIn(text) {
  const found = [];
  const places = [];
  for (const { 0: match, index } of text.matchAll(HIDDEN)) {
    const before = [...text.slice(Math.max(0, index - 4), index)].at(-1) ?? "";
    const placed =
      (match === "\ufeff" && index === 0) ||
      (match === "\ufe0f" && (SIGN.test(before) || /[0-9#*]/u.test(before))) ||
      (match === "\u200d" && (SIGN.test(before) || before === "\ufe0f"));
    if (!placed) places.push({ index, end: index + match.length, match });
  }
  const run = (at) =>
    places
      .slice(at, at + BINARY_RUN)
      .every((place, next, all) => next === 0 || all[next - 1].end === place.index) &&
    at + BINARY_RUN <= places.length;
  if (text.includes("\0") && !places.some((_, at) => run(at))) return found;
  for (const { index, match } of places) {
    found.push({
      line: text.slice(0, index).split("\n").length,
      code: `U+${match.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}`,
    });
    if (found.length === 20) break;
  }
  return found;
}

function main(root) {
  const files = execFileSync("git", ["ls-files", "-z"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 1 << 28,
  })
    .split("\0")
    .filter(Boolean);
  let failed = false;
  const report = (file, where, code) => {
    // The name itself may be what hides something.
    console.error(`check-hidden-characters: ${JSON.stringify(file.replace(HIDDEN, "?"))}${where}: ${code}`);
    failed = true;
  };
  for (const file of files) {
    for (const { code } of hiddenIn(file)) report(file, " (its name)", code);
    let text;
    try {
      text = readFileSync(join(root, file), "utf8");
    } catch {
      continue; // A link to nowhere, or a submodule.
    }
    for (const { line, code } of hiddenIn(text)) report(file, `:${line}`, code);
  }
  if (failed) {
    console.error(
      "These characters are invisible. Take them out, or write them as an escape such as \\u{200b}.",
    );
    process.exit(1);
  }
  console.log(`check-hidden-characters: ${files.length} files ok`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  main(join(dirname(fileURLToPath(import.meta.url)), ".."));
}
