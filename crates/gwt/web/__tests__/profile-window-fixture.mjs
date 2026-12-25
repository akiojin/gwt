import { readFileSync } from "node:fs";

// The surface under its browser imports, loadable from Node.
export async function loadProfileWindowSurface() {
  const source = readFileSync(new URL("../profile-window-surface.js", import.meta.url), "utf8")
    .replace(/from "\/([^"]+)"/g, (_, path) => `from "${new URL(`../${path}`, import.meta.url).href}"`);
  return import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`);
}

// Types into a React field. React only watches real browsers for changes, so
// the value goes past its setter and the handler is called as React would.
export function typeInto(input, value) {
  const { set } = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value") || {};
  if (set) set.call(input, value);
  else input.value = value;
  input[Object.keys(input).find(key => key.startsWith("__reactProps$"))].onChange({ target: input });
}
