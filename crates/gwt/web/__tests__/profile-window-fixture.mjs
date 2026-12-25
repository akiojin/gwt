import { readFileSync } from "node:fs";

// The surface under its browser imports, loadable from Node.
export async function loadProfileWindowSurface() {
  const source = readFileSync(new URL("../profile-window-surface.js", import.meta.url), "utf8")
    .replace(/from "\/([^"]+)"/g, (_, path) => `from "${new URL(`../${path}`, import.meta.url).href}"`);
  return import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`);
}

export { typeInto } from "./type-into.mjs";
