// The small pictures of the screens stand on the dots of the building site.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import test from "node:test";

const at = path => new URL(`../../web-react/src/${path}`, import.meta.url);
const pixel = readFileSync(at("components/Pixel.jsx"), "utf8");
const sources = ["components/", "surfaces/"].flatMap(folder => readdirSync(at(folder))
  .filter(name => name.endsWith(".jsx")).map(name => [name, readFileSync(at(`${folder}${name}`), "utf8")]));
const table = pixel.slice(pixel.indexOf("const MARKS = {"));
const names = new Set([...table.matchAll(/^ {2}(\w+):/gm)].map(match => match[1]));

test("every picture is eight rows of eight dots", () => {
  const drawn = [...pixel.matchAll(/^ {2}(\w+): "([01 ]+)",$/gm)];
  assert.ok(drawn.length > 35, `${drawn.length} pictures`);
  for (const [, name, rows] of drawn) assert.match(rows, /^[01]{8}( [01]{8}){7}$/, name);
});

test("a picture that a screen asks for is drawn", () => {
  const asked = sources.flatMap(([file, text]) => [...text.matchAll(/<PixelIcon name="(\w+)"/g)].map(match => [file, match[1]]));
  assert.ok(asked.length > 5);
  for (const [file, name] of asked) assert.ok(names.has(name), `${file}: ${name}`);
  for (const [file, text] of sources) {
    const own = /const (?:ICONS|PICTURES|NAMES|SHAPES|MARKS) = (\{[^}]*\});/.exec(text)?.[1];
    if (file === "Pixel.jsx" || !own || !text.includes("PixelIcon")) continue;
    for (const [, name] of own.matchAll(/: "(\w+)"/g)) assert.ok(names.has(name), `${file}: ${name}`);
  }
});

test("no screen draws a picture of its own with thin lines", () => {
  const drawing = sources.filter(([, text]) => text.includes("<svg")).map(([file]) => file);
  // The code that a phone's camera reads is a picture of another kind.
  assert.deepEqual(drawing.sort(), ["PhoneConnection.jsx", "Pixel.jsx"]);
});
