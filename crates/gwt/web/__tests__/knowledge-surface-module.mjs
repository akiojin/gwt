// Loads the Issues surface for a unit test: its page-only imports are stubs and
// every other import is the real module.
import { readFileSync } from "node:fs";

let loads = 0;

// `module` is `new URL("../knowledge-kanban-surface.js", import.meta.url)`: each
// test names what it loads, which is how the unused-export check knows it.
export function importKnowledgeSurface(module, { operationId = "test-operation", edit = source => source } = {}) {
  const stub = code => `from "data:text/javascript,${encodeURIComponent(code)}"`;
  const source = edit(readFileSync(module, "utf8"))
    .replace('from "/focus-trap.js"', stub("export function createFocusTrap(){return()=>{}}"))
    .replace('from "./launch-pending-controller.js"', stub(`export function createLaunchOperationId(){return ${JSON.stringify(operationId)}}`))
    .replace(/from "\.\/([^"]+)"/g, (_, name) => `from "${new URL(`../${name}`, import.meta.url).href}"`);
  // Each load is a module of its own, as each page has.
  return import(`data:text/javascript;base64,${Buffer.from(`${source}\n// ${++loads}`).toString("base64")}`);
}

// React commits a click's state change on a later task in this DOM.
const settle = () => new Promise(resolve => setTimeout(resolve));

export async function openTasksMenu(body, item) {
  body.querySelector('[data-action="task-views"]').click();
  await settle();
  body.querySelector(`.task-menu ${item}`).click();
  await settle();
}
