// Issue #4538 AC-1 / AC-2: route parsing, path-free URLs, route-derived
// WebSocket scope, and the bootstrap's single-application choice.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";

import {
  keepLastPlace,
  parseFrontendRoute,
  projectSessionUrlPath,
  projectUrlPath,
  readLastPlace,
  renderRouteNotFound,
  routeWebSocketUrl,
} from "../frontend-route.js";
import { bootFrontendRoute } from "../frontend-bootstrap.js";

const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const notFoundHtml = readFileSync(new URL("../project-not-found.html", import.meta.url), "utf8");

test("root is the Hub and a canonical hash is exactly one Project", () => {
  assert.deepEqual(parseFrontendRoute("/"), { kind: "hub", projectKey: null });
  assert.deepEqual(parseFrontendRoute("/p/0123456789abcdef"), {
    kind: "project",
    projectKey: "0123456789abcdef",
  });
});

test("invalid or extra route segments are not found", () => {
  for (const pathname of [
    "/p/",
    "/p/zzz",
    "/p/0123456789ABCDEF",
    "/p/0123456789abcdef0",
    "/p/0123456789abcdef/",
    "/p/0123456789abcdef/extra",
    "/p/..%2F..%2Fetc",
    "/projects",
    "",
  ]) {
    assert.equal(parseFrontendRoute(pathname).kind, "not_found", pathname);
  }
});

test("project URLs are built only from canonical keys", () => {
  assert.equal(projectUrlPath("fedcba9876543210"), "/p/fedcba9876543210");
  assert.throws(() => projectUrlPath("/Users/me/repo"));
  assert.throws(() => projectUrlPath(""));
});

test("a session link names the Issue and the exact window or Session it opens", () => {
  const key = "fedcba9876543210";
  assert.equal(projectSessionUrlPath(key, { issue: 12, window: "w-1" }), `/p/${key}?issue=12&window=w-1`);
  assert.equal(projectSessionUrlPath(key, { issue: 44, session: "s&1" }), `/p/${key}?issue=44&session=s%261`);
  assert.equal(projectSessionUrlPath(key, { issue: null, session: null }), `/p/${key}`);
  assert.throws(() => projectSessionUrlPath("/Users/me/repo", { issue: 1 }));
});

test("the WebSocket scope comes from the route, never from query or fragment", () => {
  const href = "http://127.0.0.1:4545/p/0123456789abcdef?token=x#frag";
  assert.equal(routeWebSocketUrl(href, "0123456789abcdef"), "ws://127.0.0.1:4545/ws?repo_hash=0123456789abcdef");
  assert.equal(routeWebSocketUrl("https://host/", null), "wss://host/ws");
});

test("not-found view is path-free and leads to Projects, a new project and Home", () => {
  const { document } = parseHTML(indexHtml);
  renderRouteNotFound(document);
  assert.equal(document.title, "gwt — Project not found");
  assert.equal(document.getElementById("app"), null, "no workspace remains");
  const ways = page => [...page.querySelectorAll("[data-route-not-found] a")].map(link => [link.textContent, link.getAttribute("href")]);
  const expected = [["Go to Projects", "/?view=projects"], ["Open a project…", "/?view=open"], ["Go to Home", "/"]];
  assert.deepEqual(ways(document), expected);
  assert.equal(document.querySelector('[data-destination="open"]').hasAttribute("aria-disabled"), false);
  // The server's own answer says the same, and takes the whole frame from here.
  assert.deepEqual(ways(parseHTML(notFoundHtml).document), expected);
  assert.match(notFoundHtml, /import \{ renderRouteNotFound \} from "\/frontend-route\.js"/);
  for (const html of [document.body.innerHTML, notFoundHtml]) {
    assert.match(html, /Project not found/);
    assert.doesNotMatch(html, /\bHub\b/, "no screen has that name");
    assert.doesNotMatch(html, /\/Users\/|\/home\/|[A-Z]:\\/);
  }
});

test("a project whose folder is away says why, where gwt looked and what to do", () => {
  const seen = (state, detail) => {
    const { document } = parseHTML(indexHtml);
    renderRouteNotFound(document, { title: "shop", path: "/Volumes/Work/shop", state, ...(detail && { detail }) });
    const view = document.querySelector("[data-route-not-found]");
    return { document, view, text: view.textContent, first: view.querySelector(".route-not-found__actions .primary").textContent };
  };
  const gone = seen("gone");
  assert.equal(gone.document.title, "gwt — shop did not open");
  assert.match(gone.text, /moved, renamed or deleted.*\/Volumes\/Work\/shop.*gwt deleted nothing/);
  assert.equal(gone.first, "Open its folder…");
  assert.equal(gone.view.querySelector("[data-route-open]").getAttribute("href"), "/?action=open-folder");
  const away = seen("unreachable");
  assert.match(away.text, /does not seem to be connected/);
  assert.equal(away.first, "Look again");
  assert.ok(away.view.querySelector("[data-route-open]"));
  assert.equal(seen("no_access").view.querySelector("[data-route-open]"), null, "another folder does not help here");
  assert.match(seen("failed", "broken workspace").text, /What went wrong: broken workspace/);
  const waited = seen("superseded");
  assert.match(waited.text, /asked to open another project before this one was ready/);
  assert.doesNotMatch(waited.text, /Volumes/, "the folder was never the matter");
  assert.equal(waited.first, "Look again");
});

test("index.html boots only the route bootstrap without a header Hub link", () => {
  const scripts = [...indexHtml.matchAll(/<script type="module" src="([^"]+)"/g)].map((match) => match[1]);
  assert.deepEqual(scripts, ["/frontend-bootstrap.js"]);
  const { document } = parseHTML(indexHtml);
  assert.equal(Boolean(document.getElementById("project-home-link")), false);
  assert.equal(Boolean(document.querySelector('header a[aria-label="Open the gwt Hub in a new tab"]')), false);
});

function bootIn(pathname) {
  const { document, window } = parseHTML(indexHtml);
  const sockets = [];
  const win = Object.assign(window, {
    location: { href: `http://127.0.0.1:4545${pathname}`, origin: "http://127.0.0.1:4545", pathname },
    WebSocket: class {
      static OPEN = 1;
      constructor(url) { this.url = url; sockets.push(this); }
      addEventListener() {}
      send() {}
    },
    setTimeout: () => 0,
    clearTimeout() {},
  });
  const route = bootFrontendRoute({ window: win, document });
  return { route, document, sockets };
}

test("bootstrap loads the Project app only for a Project route", () => {
  const { route, document, sockets } = bootIn("/p/0123456789abcdef");
  assert.equal(route.kind, "project");
  assert.equal(document.documentElement.dataset.route, "project");
  const scripts = [...document.head.querySelectorAll('script[type="module"]')].map((script) => script.getAttribute("src"));
  assert.deepEqual(scripts, ["/app.js"]);
  assert.ok(document.getElementById("app"), "the Project workspace shell stays");
  assert.equal(sockets.length, 0, "the Project app owns its own connections");
});

test("bootstrap mounts the Hub for root without the Project app", () => {
  const { route, document, sockets } = bootIn("/");
  assert.equal(route.kind, "hub");
  assert.equal(document.head.querySelector('script[src="/app.js"]'), null);
  assert.equal(document.getElementById("app"), null);
  assert.ok(document.querySelector("[data-hub]"));
  assert.equal(sockets.length, 1);
});

test("bootstrap renders not-found for any other route", () => {
  const { route, document, sockets } = bootIn("/p/not-a-key");
  assert.equal(route.kind, "not_found");
  assert.ok(document.querySelector("[data-route-not-found]"));
  assert.equal(document.head.querySelector('script[src="/app.js"]'), null);
  assert.equal(sockets.length, 0);
});

test("the last place is kept by name, and its address is built only from what gwt knows", () => {
  const kept = new Map();
  const view = { localStorage: { getItem: key => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) } };
  const key = "0123456789abcdef";
  assert.deepEqual(readLastPlace(view), { projectKey: null, url: null, screen: "" });
  const urlAfter = surface => { keepLastPlace(view, key, surface); return readLastPlace(view).url; };
  assert.equal(urlAfter("logs"), `/p/${key}?view=logs`);
  assert.equal(urlAfter("project-agents"), `/p/${key}?view=agents`);
  assert.equal(urlAfter("task"), `/p/${key}?view=issues`, "one task is a page of Tasks");
  assert.equal(urlAfter("task-spec"), `/p/${key}?view=issues`, "so is the spec read from it");
  assert.equal(urlAfter("branches"), `/p/${key}`, "a screen without a link opens its project");
  keepLastPlace(view, null, "projects");
  assert.deepEqual(readLastPlace(view), { projectKey: null, url: null, screen: "projects" });
  kept.set("gwt.lastPlace", "//example.invalid logs");
  assert.equal(readLastPlace(view).url, null);
  assert.equal(readLastPlace({ get localStorage() { throw new Error("blocked"); } }).url, null);
});
