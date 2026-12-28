import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { createUiStateStore } from "../ui-state-store.js";
import { createWorkspaceStateNotice } from "../workspace-state-notice.js";

test("load errors preserve file and cause as text and Retry requests a real reload", () => {
  const { document } = parseHTML('<html><body><div id="app"></div></body></html>');
  const sent = [];
  const frames = [];
  const surface = createWorkspaceStateNotice({ document, send: message => sent.push(message),
    scheduleFrame: callback => { frames.push(callback); return () => {}; },
  });
  const notice = { kind: "load_error", path: '/state/<img src=x>/current.json', message: '<script>bad JSON</script>' };
  for (let index = 0; index < 50; index++) surface.receive({ ...notice, message: `error-${index}` });
  surface.receive(notice);
  assert.equal(document.querySelector(".workspace-state-notice") === null, true, "notifications wait for the frame");
  assert.equal(frames.length, 1, "one scheduled render for the entire burst");
  frames.shift()();
  assert.equal(document.querySelectorAll(".workspace-state-notice").length, 1);
  const banner = document.querySelector('[role="alert"]');
  assert.ok(banner.textContent.includes(notice.path));
  assert.ok(banner.textContent.includes(notice.message));
  assert.equal(banner.querySelector("img, script"), null);
  banner.querySelector("button").click();
  assert.deepEqual(sent, [{ kind: "retry_workspace_state_load" }]);
  assert.ok(document.querySelector('[role="alert"]'), "retry must not hide an unresolved failure");
  surface.receive(null);
  assert.equal(document.querySelector('[role="alert"]'), banner, "recovery waits for the frame too");
  frames.shift()();
  assert.equal(document.querySelector(".workspace-state-notice"), null);
  surface.receive(notice);
  surface.receive(null);
  frames.shift()();
  assert.equal(document.querySelector(".workspace-state-notice"), null);
});

test("goes back to the copy only after a second press, and says when that did not work", async () => {
  const { document } = parseHTML('<html><body><div id="app"></div></body></html>');
  const sent = [];
  let draw;
  const surface = createWorkspaceStateNotice({ document, send: message => sent.push(message),
    scheduleFrame: callback => { draw = callback; return () => {}; },
  });
  const notice = { kind: "load_error", path: "/state/current.json", message: "EOF", copy_from: null, restore_problem: null };
  const show = change => { surface.receive({ ...notice, ...change }); draw(); };
  const press = async label => {
    [...document.querySelectorAll("button")].find(button => button.textContent === label).click();
    await new Promise(resolve => setTimeout(resolve, 5));
  };
  show();
  assert.deepEqual([...document.querySelectorAll("button")].map(button => button.textContent), ["Try again"]);
  show({ copy_from: Date.parse("2026-12-27T03:10:00") / 1000 });
  await press("Go back to a copy…");
  assert.match(document.querySelector("[role=alert]").textContent, /copy made Dec 27, (2026, )?03:10\?.*is kept next to the copy/);
  await press("Not now");
  await press("Go back to a copy…");
  assert.deepEqual(sent, []);
  await press("Go back");
  assert.deepEqual(sent, [{ kind: "restore_workspace_state_copy", copy_from: Date.parse("2026-12-27T03:10:00") / 1000 }]);
  show({ copy_from: 1, restore_problem: "No space left on device" });
  assert.match(document.querySelector("[role=alert]").textContent, /did not work: No space left on device/);
});

test("a record that names two folders asks which one, and an answer that failed can be given again", async () => {
  const { document } = parseHTML('<html><body><div id="app"></div></body></html>');
  const sent = [];
  const health = createUiStateStore(null, { scheduleFrame: callback => { callback(); return () => {}; } });
  const surface = createWorkspaceStateNotice({ document, health, send: message => { sent.push(message); return "sent"; },
    scheduleFrame: callback => { callback(); return () => {}; } });
  const settle = () => new Promise(resolve => setTimeout(resolve, 5));
  const repair = { id: "offer-1", folders: { recorded: { path: "E:\\<b>gwt", found: true }, changed: { path: "~/Workspace/gwt", found: false } } };
  const show = async record_repair => { health.update(() => ({ state: "degraded", record_repair })); await settle(); };
  surface.receive({ kind: "load_error", path: "/state/current.json", message: "EOF" });
  await show(repair);
  const [banner, ...others] = document.querySelectorAll("[role=alert]");
  assert.equal(others.length, 0, "the two notices never share one place");
  assert.match(banner.textContent, /Which folder does this project work in\?.*Nothing in the other one is changed or deleted, and both versions/);
  assert.deepEqual([...banner.querySelectorAll("li")].map(row => row.querySelector("code").textContent + "|" + row.querySelector("span").textContent), [
    "~/Workspace/gwt|Set outside gwt. This project's Git repository is not here now.", "E:\\<b>gwt|gwt worked here before. This project's Git repository is here."]);
  const buttons = () => [...document.querySelectorAll("[role=alert] button")];
  buttons()[1].click();
  await settle();
  assert.deepEqual(sent, [{ kind: "repair_project_record", id: "offer-1", keep: "recorded" }]);
  assert.ok(buttons().every(button => button.disabled), "one answer at a time");
  await show({ ...repair });
  assert.ok(buttons().every(button => !button.disabled), "the same offer came again");
  buttons()[0].click();
  assert.deepEqual(sent.at(-1), { kind: "repair_project_record", id: "offer-1", keep: "changed" });

  await show({ ...repair, changed_at: new Date(2026, 11, 13, 3, 35).toISOString() });
  assert.match(document.querySelector("[role=alert] li span").textContent, /^Set outside gwt on Dec 13, (2026, )?03:35\./);

  await show({ id: "offer-2", recorded: { path: "E:\\gwt", found: false } });
  assert.match(document.querySelector("[role=alert]").textContent, /the project is in E:\\gwt\. Its Git repository is not there any more/);
  await show({ id: "offer-2", recorded: { path: "E:\\gwt", found: true } });
  assert.doesNotMatch(document.querySelector("[role=alert]").textContent, /not there any more/);
  assert.match(document.querySelector("[role=alert]").textContent, /changed outside gwt.*changed version is kept/);
  buttons()[0].click();
  assert.deepEqual(sent.at(-1), { kind: "repair_project_record", id: "offer-2", keep: "recorded" });
  await show(undefined);
  assert.match(document.querySelector("[role=alert]").textContent, /could not read its record/, "the other notice is there again");
});

test("notice is embedded, dispatched, and styled with Operator tokens in the existing shell", () => {
  const app = readFileSync(new URL('../app.js', import.meta.url), 'utf8');
  const manifest = readFileSync(new URL('../../src/embedded_web.rs', import.meta.url), 'utf8');
  const styles = readFileSync(new URL('../styles/components.css', import.meta.url), 'utf8');
  assert.match(app, /case "workspace_state_notice":/);
  assert.match(app, /receive: applyWorkspaceStateNoticeReceiveEvent/);
  assert.match(app, /applyWorkspaceStateNoticeReceiveEvent\(event\.notice\)/);
  assert.match(manifest, /"workspace-state-notice.js" => "createWorkspaceStateNotice"/);
  const rule = styles.match(/\.workspace-state-notice\s*\{([^}]+)\}/)?.[1];
  assert.ok(rule);
  assert.match(rule, /var\(--color-/);
  assert.doesNotMatch(rule, /#[0-9a-f]{3,8}\b|rgba?\(|position:\s*(fixed|absolute)/i);
});

test("the notice adds a row to the frame and takes no part of it away", () => {
  const css = readFileSync(new URL('../styles/components.css', import.meta.url), 'utf8');
  const areas = selector => [...css.matchAll(/^( *)([^\n{}]+) \{\n([^{}]*)(?=\})/gm)]
    .filter(([, , name, body]) => name === selector && body.includes("grid-template-areas"))
    .map(([, indent, , body]) => ({ narrow: indent !== "",
      names: new Set(body.split("grid-template-areas:")[1].split(";")[0].match(/[a-z]+/g)),
      rows: body.match(/grid-template-rows: ([^;]+);/)[1].replace(/\([^)]*\)/g, "").split(" ").length,
      lines: body.split("grid-template-areas:")[1].split(";")[0].match(/"/g).length / 2 }));
  const frame = areas("#app"), withNotice = areas("#app:has(> .react-island > .workspace-state-notice)");
  assert.deepEqual([frame.length, withNotice.length], [2, 2], "the desktop and the narrow frame");
  for (const [index, { names, rows, lines, narrow }] of withNotice.entries()) {
    assert.equal(narrow, frame[index].narrow);
    assert.deepEqual([...names].filter(name => name !== "notice").sort(), [...frame[index].names].sort());
    assert.equal(rows, lines, "each area has its row");
  }
});
