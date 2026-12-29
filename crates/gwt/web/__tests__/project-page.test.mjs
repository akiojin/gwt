// project-per-browser-tab FR-047 to FR-049: another project opens in place,
// under the frame that is there, and nothing of the one before it stays.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parse } from "acorn";
import { parseHTML } from "linkedom";
import { createPages } from "../project-page.js";
import { markIslands, mountIsland, unmountIslandsAfter } from "../react/islands.js";

const HERE = "http://localhost";
const KEY = name => name.repeat(16);
const A = KEY("a"), B = KEY("b"), C = KEY("c");
const at = key => `/p/${key}`;

function fixture({ mount, path = at(A), project = true } = {}) {
  const { document, Event, window: dom } = parseHTML(`<html><body>
    <div id="app"><aside id="side"></aside><main><div id="canvas">shipped</div></main><footer id="app-foot"></footer></div>
    <div id="wizard-modal"></div><div id="branch-cleanup-modal"></div><div id="migration-modal"></div>
    <div id="operator-notice-stack"></div></body></html>`);
  const log = [], projects = [], errors = [];
  const window = new EventTarget();
  Object.assign(window, {
    AbortController, performance: { now: () => 70 }, console: { error: (...words) => errors.push(words) },
    location: {
      get href() { return HERE + this.pathname + this.search; }, origin: HERE, pathname: path, search: "",
      assign: url => log.push(["load", url]), reload: () => log.push(["reload"]), replace: url => log.push(["replace", url]),
    },
    history: { pushState: (_state, _title, url) => { log.push(["push", url]); go(url); }, replaceState: (_state, _title, url) => { log.push(["swap", url]); go(url); } },
  });
  function go(url) { const next = new URL(url, HERE); window.location.pathname = next.pathname; window.location.search = next.search; }
  const page = kind => options => {
    const project = { ...options, kind, path: window.location.pathname, left: 0 };
    projects.push(project);
    mount?.(project, { document, dom, projects });
    return () => { project.left += 1; project.whenLeft?.(); };
  };
  const module = Promise.withResolvers();
  const pages = createPages({ window, document, loadProject: () => { log.push(["module"]); return module.promise; } });
  const frames = [];
  const provideProject = () => pages.provide("project", { mount: page("project"),
    frame: ({ signal }) => { const made = { signal }; frames.push(made); return made; } });
  pages.provide("hub", { mount: options => {
    const main = document.createElement("main");
    main.className = "gwt-hub-page";
    document.body.className = "route-body";
    document.body.replaceChildren(main);
    return page("hub")(options);
  } });
  if (project) provideProject();
  pages.start({ kind: path.startsWith("/p/") ? "project" : "hub" });
  const click = (href, event = {}, attributes = {}) => {
    const link = document.createElement("a");
    link.setAttribute("href", href);
    // linkedom does not resolve addresses.
    Object.defineProperty(link, "href", { value: new URL(href, window.location.href).href });
    Object.defineProperty(link, "target", { value: attributes.target ?? "" });
    if (attributes.download) link.setAttribute("download", "");
    (attributes.from ?? document.getElementById("side")).append(link);
    const press = Object.assign(new Event("click", { bubbles: true, cancelable: true }), { button: 0, ...event });
    link.dispatchEvent(press);
    return press.defaultPrevented;
  };
  const back = (url, place) => {
    go(url);
    window.dispatchEvent(Object.assign(new globalThis.Event("popstate"), { state: place === undefined ? null : { gwtPlace: place } }));
  };
  return { document, window, projects, log, errors, click, back, frames, provideProject, module };
}

test("a press on another project's link opens it in place, at the address of the link", () => {
  const { projects, log, click } = fixture();
  assert.equal(projects.length, 1);
  assert.equal(projects[0].first, true);
  assert.equal(projects[0].startedAt, 0, "the first project counts from the navigation");
  assert.equal(click(`${at(B)}?view=chat`), true, "the browser must not load it as well");
  assert.deepEqual(log, [["push", `${at(B)}?view=chat`]]);
  assert.equal(projects.length, 2);
  assert.equal(projects[1].path, at(B), "the address is the new project's before it is mounted");
  assert.equal(projects[1].first, false);
  assert.equal(projects[1].startedAt, 70);
  assert.equal(projects[0].signal.aborted, true);
  assert.equal(projects[0].left, 1);
  assert.equal(projects[1].signal.aborted, false);
});

test("once another version of gwt answered, the next project is loaded and gets its scripts", () => {
  const { projects, log, click, back } = fixture();
  projects[0].gwtAnswered("1.0.0");
  click(at(B));
  projects[1].gwtAnswered("1.0.0");
  projects[1].gwtAnswered("1.1.0");
  log.length = 0;
  assert.equal(click(at(C)), true);
  assert.deepEqual(log, [["load", at(C)]]);
  back(at(A));
  assert.deepEqual(log.at(-1), ["reload"]);
  assert.equal(projects.length, 2);
});

test("the browser keeps every other press on a link", () => {
  const { projects, log, click } = fixture();
  for (const [href, event, attributes] of [
    [at(B), { metaKey: true }], [at(B), { ctrlKey: true }], [at(B), { shiftKey: true }], [at(B), { altKey: true }], [at(B), { button: 1 }],
    [at(B), {}, { target: "_blank" }], [at(B), {}, { download: true }],
    [at(A)], ["/api/health"], [`https://example.com${at(B)}`],
  ]) assert.equal(click(href, event, attributes), false, href + JSON.stringify([event, attributes]));
  assert.equal(projects.length, 1);
  assert.deepEqual(log, []);
});

test("the old project ends before anything of the new one begins, and no address of it opens one later", () => {
  const order = [];
  const { projects, log, click } = fixture({ mount: project => {
    order.push(`mount ${project.path}`);
    project.signal.addEventListener("abort", () => order.push(`abort ${project.path}`));
    project.whenLeft = () => order.push(`leave ${project.path}`);
  } });
  click(at(B));
  assert.deepEqual(order, [`mount ${at(A)}`, `abort ${at(A)}`, `leave ${at(A)}`, `mount ${at(B)}`]);
  // An answer that project A was still waiting for asks for a third project.
  log.length = 0;
  projects[0].open(at(C));
  assert.equal(projects.length, 2);
  assert.deepEqual(log, [], "a project that was left must not take the person anywhere");
});

test("what a project drew goes with it, and the frame and its islands stay", () => {
  const frame = [];
  const { document, click } = fixture({ mount: (project, { document }) => {
    document.getElementById("canvas").textContent = `drawn by ${project.path}`;
    document.getElementById("canvas").dataset.owner = project.path;
    document.body.append(Object.assign(document.createElement("div"), { id: `menu${project.path}` }));
    document.getElementById("app").append(Object.assign(document.createElement("div"), { id: `sheet${project.path}` }));
    const note = document.createElement("div");
    note.className = "app-head-popover";
    document.body.append(note);
    if (project.first) frame.push(document.getElementById("side"), note);
  } });
  const canvas = document.getElementById("canvas");
  click(at(B));
  assert.notEqual(document.getElementById("canvas"), canvas, "listeners on the old elements go with them");
  assert.equal(document.getElementById("canvas").textContent, `drawn by ${at(B)}`);
  assert.equal(document.getElementById(`menu${at(A)}`), null);
  assert.equal(document.getElementById(`sheet${at(A)}`), null);
  assert.ok(document.getElementById(`menu${at(B)}`));
  assert.equal(document.getElementById("side"), frame[0]);
  assert.equal(frame[1].isConnected, true, "a note the frame has open stays open");
  click(at(C));
  assert.equal(document.getElementById(`menu${at(B)}`), null);
  assert.equal(document.querySelectorAll("main").length, 1);
  for (const id of ["app-foot", "wizard-modal", "branch-cleanup-modal", "migration-modal", "operator-notice-stack"]) {
    assert.equal(document.querySelectorAll(`#${id}`).length, 1, id);
  }
});

test("Back and Forward open the project of the address, at the screen of its entry", () => {
  const { projects, log, back } = fixture();
  back(at(B), { screen: "task", issue: 7 });
  assert.equal(projects[1].path, at(B));
  assert.deepEqual(projects[1].place, { screen: "task", issue: 7 });
  assert.deepEqual(log, [], "the entry is there already");
  back(at(A));
  assert.equal(projects[2].path, at(A));
  assert.equal(projects[2].place, null);
  back(`${at(A)}?view=chat`, { screen: "tasks" });
  assert.equal(projects.length, 3, "a screen of the project on the page is its own to show");
});

test("only what the person does on the new project counts as touching it", () => {
  const { window, projects, click } = fixture();
  assert.equal(projects[0].touched, undefined);
  click(at(B));
  assert.equal(projects[1].touched(), false);
  window.dispatchEvent(new globalThis.Event("pointerdown"));
  assert.equal(projects[1].touched(), true);
  click(at(C));
  assert.equal(projects[2].touched(), false);
});

test("a project that does not open in place is loaded by the browser, once", () => {
  for (const [broken, load] of [["leave", ["load", at(B)]], ["mount", ["reload"]]]) {
    const { window, projects, log, errors, click } = fixture({ mount: project => {
      if (broken === "leave") project.whenLeft = () => { throw new Error("did not end"); };
      else if (!project.first) throw new Error("did not start");
    } });
    click(at(B));
    assert.deepEqual(log.at(-1), load, "at the address of the project that was asked for");
    assert.equal(errors.length, 1);
    const seen = projects.length;
    click(at(C));
    assert.equal(projects.length, seen, "nothing more happens on a page that is going away");
    assert.equal(log.filter(([what]) => what !== "push").length, 1);
    const shown = persisted => window.dispatchEvent(Object.assign(new globalThis.Event("pageshow"), { persisted }));
    shown(false);
    assert.equal(log.filter(([what]) => what !== "push").length, 1);
    shown(true);
    assert.deepEqual(log.at(-1), ["reload"], "Back brought the page that gave up out of the browser's memory");
  }
});

test("open() goes in place to another page of gwt only", () => {
  const { projects, log } = fixture();
  projects[0].open(`${at(A)}?view=chat`);
  projects[0].open("/api/health");
  projects[0].open("https://example.com/");
  assert.deepEqual(log, [["load", `${at(A)}?view=chat`], ["load", "/api/health"], ["load", "https://example.com/"]]);
  projects[0].open(`${at(B)}?view=pm-settings`);
  assert.deepEqual(log.at(-1), ["push", `${at(B)}?view=pm-settings`]);
  assert.equal(projects.length, 2);
});

test("a page that shows no project any more leaves for the next one by loading it", () => {
  const { document, log, click } = fixture();
  for (const part of ["main", "#app-foot"]) document.querySelector(part).remove();
  click(at(B));
  assert.deepEqual(log, [["load", at(B)]]);

  // It said so: nothing takes apart what is not there any more.
  const missing = fixture();
  missing.projects[0].pageReplaced();
  missing.click(at(B));
  assert.deepEqual(missing.log, [["load", at(B)]]);
  assert.equal(missing.projects[0].left, 0);
  assert.deepEqual(missing.errors, []);
});

test("an island of the project goes with it, and an island of the frame stays", async () => {
  const { document } = parseHTML("<html><body><i id=frame></i><i id=project></i></body></html>");
  const shown = id => document.getElementById(id).childNodes.length > 0;
  mountIsland("route-not-found", document.getElementById("frame"), { homeHref: "/" });
  const mark = markIslands(document);
  const late = mountIsland("route-not-found", document.getElementById("project"), { homeHref: "/" });
  assert.ok(shown("frame") && shown("project"));
  unmountIslandsAfter(document, mark);
  assert.equal(shown("frame"), true);
  assert.equal(shown("project"), false);
  // Its owner may still speak to it, or put it away, without harm.
  late.update({ homeHref: "/again" });
  late.unmount();
  assert.equal(shown("project"), false);
});

test("Home and a project take turns, each on the page as it was shipped", () => {
  const { document, projects, log, frames, click, back } = fixture({ path: "/" });
  assert.equal(projects[0].kind, "hub");
  assert.equal(document.getElementById("app"), null);
  assert.equal(frames.length, 0);
  click(`${at(A)}?view=chat`, {}, { from: document.body });
  assert.equal(projects[1].kind, "project");
  assert.equal(document.documentElement.dataset.route, "project");
  assert.equal(document.getElementById("canvas").textContent, "shipped");
  assert.equal(document.body.className, "");
  assert.equal(projects[0].left, 1);
  assert.equal(projects[1].chrome, projects[0].chrome, "the navigation keeps what it knows");
  assert.equal(projects[1].frame, frames[0]);
  projects[1].open(at(B));
  assert.equal(frames.length, 1, "from project to project the frame stays");
  assert.equal(frames[0].signal.aborted, false);
  projects[2].open("/?view=projects");
  assert.equal(projects[3].kind, "hub");
  assert.equal(frames[0].signal.aborted, true, "Home has a frame of its own");
  assert.equal(document.documentElement.dataset.route, "hub");
  assert.equal(document.getElementById("canvas"), null);
  back(at(B), { screen: "chat" });
  assert.equal(projects[4].kind, "project");
  assert.deepEqual(projects[4].place, { screen: "chat" });
  assert.equal(frames.length, 2);
  back("/", { screen: "projects" });
  assert.deepEqual([projects[5].kind, projects[5].place], ["hub", { screen: "projects" }]);
  assert.deepEqual(log.filter(([what]) => what !== "push"), [], "nothing was loaded");
});

test("Home stays in view until the module of a project is there", async () => {
  const { document, projects, log, provideProject, module } = fixture({ path: "/", project: false });
  projects[0].open(at(A));
  projects[0].open(at(B));
  assert.equal(projects.length, 1);
  assert.equal(projects[0].signal.aborted, false);
  assert.ok(document.querySelector(".gwt-hub-page"));
  provideProject();
  module.resolve();
  await module.promise;
  assert.equal(projects.length, 2);
  assert.equal(projects[1].path, at(B), "the last one asked for");
  assert.deepEqual(log.filter(([what]) => what === "push"), [["push", at(B)]]);
});

test("Home does not mix its scripts with those of another version of gwt", () => {
  const { projects, log } = fixture({ path: "/", project: false });
  projects[0].gwtAnswered("1.0.0");
  projects[0].gwtAnswered("1.1.0");
  projects[0].open(at(A));
  assert.deepEqual(log, [["load", at(A)]], "the project's module is not asked for");
});

test("a module that does not load leaves the way to the browser", async () => {
  const { projects, log, module } = fixture({ path: "/", project: false });
  projects[0].open(at(A));
  module.reject(new Error("offline"));
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(log.at(-1), ["load", at(A)]);
});

test("a page can take the place of the one before it in the history", () => {
  const { projects, log } = fixture({ path: "/" });
  projects[0].open(at(A), { replace: true });
  assert.deepEqual(log, [["swap", at(A)]]);
  projects[1].open(at(A), { replace: true });
  assert.deepEqual(log.at(-1), ["replace", at(A)]);
});

// What a project puts on the window or the document outlives its elements, so
// each of these ends with `signal`, or is taken off where it was put on.
test("nothing that a page starts for good is left out of its signal", () => {
  const loose = [];
  let kept = 0;
  for (const [file, name] of [["app.js", "mountProject"], ["app.js", "mountProjectFrame"], ["hub-app.js", "createHubApp"]]) {
    const source = readFileSync(new URL(`../${file}`, import.meta.url), "utf8");
    const project = parse(source, { ecmaVersion: "latest", sourceType: "module", locations: true }).body
      .find(node => node.type === "FunctionDeclaration" && node.id.name === name);
    (function walk(node) {
      if (!node || typeof node !== "object") return;
      if (Array.isArray(node)) return node.forEach(walk);
      if (node.type === "CallExpression") {
        const { callee, arguments: given } = node;
        const name = callee.property?.name ?? callee.name;
        const owner = callee.object?.name;
        if (name === "addEventListener" && ["window", "document", "win", "doc"].includes(owner)) {
          const tied = given[2]?.type === "ObjectExpression" && given[2].properties.some(property => property.key?.name === "signal");
          if (tied) kept += 1; else loose.push(`${file}:${node.loc.start.line}`);
        }
        if (name === "setInterval" && !source.slice(0, node.start).endsWith("const timer = ")) loose.push(`${file}:${node.loc.start.line}`);
      }
      for (const [key, value] of Object.entries(node)) if (key !== "loc") walk(value);
    })(project);
  }
  assert.deepEqual(loose, []);
  assert.ok(kept > 10);
});
