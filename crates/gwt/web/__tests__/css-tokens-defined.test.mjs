// SPEC operator-design-system FR-001: colours come from the design tokens. A
// token that is defined nowhere makes the browser drop the whole declaration,
// so an error loses its colour without any warning.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
const files = (directory, pattern) => readdirSync(new URL(directory, import.meta.url))
  .filter(name => pattern.test(name)).map(name => `${directory}${name}`);

test("every custom property the styles rely on is defined", () => {
  const styles = files("../styles/", /\.css$/);
  const scripts = [...files("../", /\.js$/), ...files("../../web-react/src/surfaces/", /\.jsx$/),
    ...files("../../web-react/src/components/", /\.jsx$/)];
  const defined = new Set();
  for (const path of [...styles, "../index.html", ...scripts]) {
    for (const [, name] of read(path).matchAll(/(?<!var\(\s*)(--[\w-]+)["'`]?\s*[:,]/g)) defined.add(name);
  }
  const missing = styles.flatMap(path => [...read(path).matchAll(/var\(\s*(--[\w-]+)\s*\)/g)]
    .filter(([, name]) => !defined.has(name)).map(([, name]) => `${path.split("/").at(-1)}: ${name}`));
  assert.deepEqual([...new Set(missing)], []);
});
