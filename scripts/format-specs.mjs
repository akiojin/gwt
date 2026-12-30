#!/usr/bin/env node
// format-specs: writes JSON specifications the one way they are written
// (specs/core/spec-management.md FR-056).
//
// Usage: node scripts/format-specs.mjs [file ...]
// With no file, every specs/<area>/<id>.json. A file that cannot be read is
// left as it is and named, and the exit code is 1.
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

import { formatSpec, parseSpecJson } from "./spec-file.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const folders = readdirSync(join(root, "specs"), { withFileTypes: true }).filter((entry) => entry.isDirectory());
const all = () => folders.flatMap(({ name }) => readdirSync(join(root, "specs", name)).filter((file) => file.endsWith(".json")).map((file) => join(root, "specs", name, file)));
const files = process.argv.length > 2 ? process.argv.slice(2) : all();
let written = 0;
for (const file of files) {
  const text = readFileSync(file, "utf8");
  const { spec, problem } = parseSpecJson(text);
  if (problem) {
    console.error(`${relative(root, file)}: ${problem}`);
    process.exitCode = 1;
    continue;
  }
  const wanted = formatSpec(spec);
  if (wanted === text) continue;
  writeFileSync(file, wanted);
  written += 1;
}
console.log(`format-specs: ${written} of ${files.length} file(s) written`);
