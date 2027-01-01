// SPEC release-notes-window (#2780) — DOM tests of the "gwt updates" screen.

import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createReleaseNotesWindow } from "../release-notes-window.js";
import { createUpdateCtaController } from "../update-cta.js";

const originalWindow = globalThis.window;
test.afterEach(() => {
  globalThis.window = originalWindow;
});

const immediate = (callback) => {
  callback();
  return () => {};
};

// The screen with the real update CTA: both read one update state.
function makeFixture({
  entries = sampleEntries(),
  scheduleFrame = immediate,
  sendReceipt,
  current = null,
  latest = null,
  ctaOptions = {},
} = {}) {
  const { document } = parseHTML("<!doctype html><html><body><div id=\"area\"></div></body></html>");
  globalThis.window = document.defaultView;
  const sent = [];
  const send = (message) => {
    sent.push(message);
    return sendReceipt;
  };
  const versions = { current, latest };
  let requestSequence = 0;
  let shown = 0;
  let clock = 0;
  let controller;
  const cta = createUpdateCtaController({
    document, send, scheduleFrame, now: () => clock,
    setVersionState: (next, newest) => {
      if (next) versions.current = next;
      versions.latest = newest;
    },
    openReleaseNotes: (version) => controller.open(version),
    onStagedChange: () => controller.refreshStaged(),
    ...ctaOptions,
  });
  const downloadingCalls = [];
  controller = createReleaseNotesWindow({
    document,
    send,
    generateId: () => `rn-test-${++requestSequence}`,
    beginUpdateDownloading: (version) => {
      downloadingCalls.push([version, sent.filter((m) => m.kind === "apply_update_to_version").length]);
      cta.beginDownloadingFor(version);
    },
    show: () => { shown++; controller.setVisible(true); },
    overviewModel: cta.overviewModel,
    overviewActions: cta.overviewActions,
    getVersions: () => versions,
    scheduleFrame,
  });
  document.getElementById("area").appendChild(controller.element);
  const q = (selector) => document.querySelector(selector);
  return {
    document, controller, cta, sent, entries, downloadingCalls, q, qa: (selector) => [...document.querySelectorAll(selector)],
    shown: () => shown,
    advance: (ms) => { clock += ms; },
    kinds: (kind) => sent.filter((message) => message.kind === kind),
    row: (version) => q(`.gwt-updates__release[data-version="${version}"]`),
    head: (version) => q(`.gwt-updates__release[data-version="${version}"] .gwt-updates__release-head`),
    // Opens the screen and answers its request for the change list.
    load: (payload = {}) => {
      controller.open(payload.focus_version ?? null);
      controller.handlePayload({ id: sent.filter((m) => m.kind === "open_release_notes").at(-1).id, entries, ...payload });
    },
    available: (extra = {}) => cta.handleUpdateState({
      state: "available", current: "9.37.0", latest: "9.38.0",
      asset_url: "https://example.test/a", release_url: "https://example.test/r",
      checked_at: "2026-12-25T00:00:00Z", ...extra,
    }),
  };
}

// SPEC #5016 AC-019 (T-HTML-3): the host sends a typed Markdown node tree.
// Fixture items use the CHANGELOG shape "**scope:** text" or plain text.
function itemTree(items) {
  return [
    {
      type: "list",
      ordered: false,
      items: items.map((item) => {
        const scoped = /^\*\*([^*]+)\*\* (.*)$/.exec(item);
        const children = scoped
          ? [
              { type: "strong", children: [{ type: "text", text: scoped[1] }] },
              { type: "text", text: ` ${scoped[2]}` },
            ]
          : [{ type: "text", text: item }];
        return { children: [{ type: "paragraph", children }] };
      }),
    },
  ];
}

function withTrees(entries) {
  return entries.map((entry) => ({
    ...entry,
    sections: entry.sections.map((section) => ({
      ...section,
      body_tree: itemTree(section.items),
    })),
  }));
}

function sampleEntries() {
  return withTrees([
    {
      version: "9.38.0",
      date: "2026-05-19",
      sections: [
        {
          heading: "Bug Fixes",
          items: [
            "**gui:** Keep tao::Window alive for the event_loop lifetime",
            "**installer:** Pin gwt.exe Name",
          ],
        },
        {
          heading: "Features",
          items: ["**serve:** Open default browser unless --no-open is passed"],
        },
      ],
    },
    {
      version: "9.37.0",
      date: "2026-05-19",
      sections: [
        {
          heading: "Bug Fixes",
          items: ["Stabilize terminal resize"],
        },
      ],
    },
    {
      version: "9.36.0",
      date: "2026-05-18",
      sections: [
        {
          heading: "Features",
          items: ["**file-tree:** Add file content read domain"],
        },
      ],
    },
  ]);
}

test("the screen opens before the change list arrives and keeps the update state readable", () => {
  const { controller, sent, shown, q, kinds, entries } = makeFixture({ current: "9.37.0" });
  controller.open("9.37.0");
  assert.equal(shown(), 1);
  assert.deepEqual(kinds("open_release_notes"), [
    { kind: "open_release_notes", id: "rn-test-1", focus_version: "9.37.0" },
  ]);
  assert.equal(kinds("get_update_settings").length, 1, "opening reads the preference and the staged release once");
  assert.equal(q("[data-updates-version]").textContent, "9.37.0");
  assert.match(q("[data-updates-status]").textContent, /Not checked yet/);
  assert.match(q(".gwt-updates__changes").textContent, /Loading release notes…/);
  assert.equal(q("[data-updates-check]").disabled, false);
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: "9.37.0", current_version: "9.37.0" });
  assert.doesNotMatch(q(".gwt-updates__changes").textContent, /Loading/);
  assert.equal(sent.length, 2);
});

test("a lost or queued change list request is repeated once by reconnect", () => {
  const { controller, sent, entries, kinds, q } = makeFixture({ sendReceipt: "queued" });
  const requests = () => kinds("open_release_notes");
  controller.open(null);
  assert.equal(requests()[0].focus_version, null);
  controller.reconnect();
  controller.reconnect("another-request");
  assert.equal(requests().length, 1, "only a matching queue replay can promote this read");
  controller.reconnect("rn-test-1");
  assert.equal(requests().length, 1, "the existing queue sends an offline-first read once");
  controller.reconnect();
  assert.equal(requests().length, 2, "a later disconnect replaces the now-sent read");
  controller.handlePayload({ id: "rn-test-1", entries });
  assert.ok(!q(".gwt-updates__releases"), "an old response cannot settle the replacement");
  controller.handlePayload({ id: "rn-test-2", entries });
  assert.equal(q(".gwt-updates__releases").children.length, entries.length);
  controller.reconnect();
  assert.equal(requests().length, 2, "a completed read never retries");
  assert.ok(sent.every((message) => message.kind !== "apply_update_start"));
});

test("showing the screen from the navigation asks for the newest known release", () => {
  const { controller, available, kinds, entries } = makeFixture();
  available();
  controller.setVisible(true);
  assert.equal(kinds("open_release_notes")[0].focus_version, "9.38.0");
  controller.handlePayload({ id: "rn-test-1", entries, current_version: "9.37.0" });
  controller.setVisible(false);
  controller.setVisible(true);
  assert.equal(kinds("open_release_notes").length, 1, "the list is kept between visits");
});

test("releases are rows that open independently, with the asked one open first", () => {
  const { load, head, row } = makeFixture();
  load({ focus_version: "9.38.0", current_version: "9.37.0" });
  assert.equal(head("9.38.0").getAttribute("aria-expanded"), "true");
  assert.equal(head("9.37.0").getAttribute("aria-expanded"), "false");
  assert.match(head("9.38.0").textContent, /New.*Features 1 · Bug Fixes 2.*2026-05-19/);
  assert.match(head("9.37.0").textContent, /In use/);
  assert.doesNotMatch(head("9.36.0").textContent, /In use|New/);
  head("9.36.0").click();
  assert.equal(head("9.36.0").getAttribute("aria-expanded"), "true");
  assert.equal(head("9.38.0").getAttribute("aria-expanded"), "true", "another row stays open");
  assert.match(row("9.36.0").textContent, /Add file content read domain/);
  head("9.38.0").click();
  assert.ok(!row("9.38.0").querySelector(".gwt-updates__detail"));
});

test("without a requested release the newest row is open", () => {
  const { load, head } = makeFixture();
  load({ current_version: "9.38.0" });
  assert.equal(head("9.38.0").getAttribute("aria-expanded"), "true");
});

test("a release that cannot be read keeps the bundled notes and the update actions", () => {
  const { controller, available, kinds, entries, q } = makeFixture({ entries: undefined });
  available();
  controller.open("9.38.0");
  controller.handleError("Release notes for v9.38.0 could not be loaded.", "rn-test-1");
  assert.deepEqual(kinds("open_release_notes").map((m) => m.focus_version), ["9.38.0", null]);
  controller.handlePayload({ id: "rn-test-2", entries: entries.slice(1), current_version: "9.37.0" });
  const error = q(".gwt-updates__error");
  assert.match(error.textContent, /v9\.38\.0 could not be loaded/);
  assert.match(error.querySelector("a").href, /akiojin\/gwt\/blob\/main\/CHANGELOG\.md$/);
  assert.equal(q(".gwt-updates__releases").children.length, entries.length - 1);
  assert.equal(q("[data-updates-apply]").disabled, false);
  assert.equal(kinds("open_release_notes").length, 2, "a release that failed is not asked for again");
});

test("a release found while the screen is open is read once", () => {
  const { load, available, kinds, entries } = makeFixture({ entries: undefined });
  load({ entries: entries.slice(1), current_version: "9.37.0" });
  available();
  assert.deepEqual(kinds("open_release_notes").map((m) => m.focus_version), [null, "9.38.0"]);
});

test("the change list keeps the committed snapshot when a received payload changes", () => {
  const { load, entries, row, head } = makeFixture();
  load({ current_version: "9.38.0" });
  entries[1].version = "mutated";
  entries[1].sections[0].heading = "mutated";
  head("9.37.0").click();
  assert.equal(row("9.37.0").querySelector("h3").textContent, "Bug Fixes");
});

test("payload bursts draw only the latest snapshot of a frame", () => {
  const frames = [];
  const { controller, q } = makeFixture({ scheduleFrame: (callback) => { frames.push(callback); return () => {}; } });
  controller.open();
  frames.splice(0).forEach((frame) => frame());
  for (let index = 1; index <= 50; index++) {
    controller.handlePayload({ entries: [{ version: `9.0.${index}`, sections: [] }] });
  }
  assert.equal(frames.length, 1);
  assert.ok(!q(".gwt-updates__releases"));
  frames.shift()();
  assert.equal(q(".gwt-updates__release-version").textContent, "9.0.50");
});

// FR-015 / FR-016: the action of an open release.
for (const [current, focus, label, tone, disabled] of [
  ["9.37.0", "9.37.0", "Current version", "is-current", true],
  ["9.36.0", "9.38.0", "Update to v9.38.0", "is-update", false],
  ["9.38.0", "9.36.0", "Downgrade to v9.36.0", "is-downgrade", false],
]) {
  test(`an open release offers "${label}"`, () => {
    const { load, row } = makeFixture();
    load({ focus_version: focus, current_version: current });
    const button = row(focus).querySelector(".release-notes-update-action");
    assert.equal(button.textContent.trim(), label);
    assert.equal(button.disabled, disabled);
    assert.ok(button.classList.contains(tone));
  });
}

test("an unknown running version offers no release action", () => {
  const { load, q } = makeFixture();
  load();
  assert.ok(!q(".release-notes-update-action"));
});

test("choosing a release starts its download behind the modal and keeps the screen", () => {
  const { load, row, kinds, downloadingCalls, q } = makeFixture();
  load({ focus_version: "9.38.0", current_version: "9.36.0" });
  row("9.38.0").querySelector(".release-notes-update-action").click();
  assert.deepEqual(downloadingCalls, [["9.38.0", 0]], "the modal is ready before the request is sent");
  assert.deepEqual(kinds("apply_update_to_version"), [{ kind: "apply_update_to_version", version: "9.38.0" }]);
  assert.equal(q("#update-modal").dataset.state, "downloading");
  assert.ok(q("#release-notes-window"));
});

test("a downgrade is applied only from its confirmation", () => {
  const { load, row, kinds, downloadingCalls, q } = makeFixture();
  load({ focus_version: "9.36.0", current_version: "9.38.0" });
  const downgrade = () => row("9.36.0").querySelector(".release-notes-update-action").click();
  downgrade();
  assert.match(q(".release-notes-downgrade-confirm").textContent, /not guaranteed\s+to be backward-compatible/);
  assert.equal(q(".release-notes-downgrade-confirm .modal-shell").getAttribute("aria-modal"), "true");
  q(".release-notes-downgrade-confirm__cancel").click();
  assert.ok(!q(".release-notes-downgrade-confirm"));
  assert.deepEqual([kinds("apply_update_to_version").length, downloadingCalls.length], [0, 0]);
  downgrade();
  q(".release-notes-downgrade-confirm__confirm").click();
  assert.deepEqual(downloadingCalls, [["9.36.0", 0]]);
  assert.equal(kinds("apply_update_to_version")[0].version, "9.36.0");
});

// FR-028..FR-031: the version card and the update CTA share one state.
test("an update is downloaded once and restarts only from the confirmed impact", () => {
  const { load, available, cta, kinds, q } = makeFixture();
  load({ current_version: "9.37.0" });
  available();
  assert.match(q("[data-updates-status]").textContent, /Update available \(9\.38\.0\)/);
  assert.match(q(".gwt-updates__card").textContent, /running agents stop.*lets you wait until all of them finish/);
  q("[data-updates-apply]").click();
  assert.equal(q("[data-updates-apply]").disabled, true);
  assert.equal(q("#update-modal").dataset.state, "downloading");
  cta.handleUpdateReady({ version: "9.38.0" });
  q("[data-update-modal-restart-now]").click();
  assert.equal(kinds("apply_update_start").length, 1);
  // The screen reads the impact too. The question before the restart is its own.
  const asked = kinds("get_update_restart_impact").filter(({ request_id }) => request_id.startsWith("update-restart-"));
  assert.equal(asked.length, 1);
  assert.equal(kinds("apply_update_restart_now").length, 0, "the impact is shown before anything restarts");
  const request = asked[0].request_id;
  cta.handleUpdateRestartImpact({ request_id: request, issue_numbers: [11], blocking: [{ kind: "active_pane", label: "Builder", state: "running" }] });
  assert.ok(q("[data-update-modal-wait-for-idle]"), "waiting for every agent stays offered");
  assert.equal(kinds("apply_update_restart_now").length, 0);
});

test("the screen says what updating now would stop, before it is pressed", (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const { load, available, cta, controller, kinds, q } = makeFixture();
  const asks = () => kinds("get_update_restart_impact");
  const answer = (blocking, more = {}) => cta.handleUpdateRestartImpact({ request_id: asks().at(-1).request_id, issue_numbers: [], blocking, continuing_agents: 0, ...more });
  const said = () => q("[data-updates-impact]").textContent;
  const agent = (label) => ({ kind: "active_pane", window_id: label, label, state: "running" });
  load({ current_version: "9.37.0" });
  assert.equal(asks().length, 0, "nothing is offered, so nothing is asked");
  available();
  assert.equal(asks().length, 1);
  assert.match(said(), /running agents stop/);
  answer([]);
  assert.equal(said(), "Nothing is running now, so updating stops no work.");
  t.mock.timers.tick(30_000);
  assert.equal(asks().length, 2);
  t.mock.timers.tick(30_000);
  assert.equal(asks().length, 2, "one question at a time");
  answer([agent("a"), agent("b"), { kind: "pending_acquire_claim", issue_number: 4 }]);
  assert.equal(said(), "Running now: 2 agents, 1 task about to start. If you update now, they stop. Before gwt restarts, it asks you and can wait until all of them finish.");
  t.mock.timers.tick(30_000);
  answer([agent("a"), agent("b")], { continuing_agents: 2 });
  assert.equal(said(), "Running now: 2 agents. The agents keep working while gwt restarts.");
  t.mock.timers.tick(30_000);
  answer([agent("a"), agent("b")], { continuing_agents: 1 });
  assert.match(said(), /1 of 2 agents stop and the others keep working\./);
  t.mock.timers.tick(30_000);
  answer([agent("a"), { kind: "held_verification_lease", lease_id: "l" }], { continuing_agents: 1 });
  assert.match(said(), /the agents keep working\. Tasks about to start and checks are interrupted, and begin again\./);
  t.mock.timers.tick(30_000);
  const before = asks().length;
  controller.reconnect();
  assert.equal(asks().length, before + 1, "an answer lost with the connection is asked for again");
  answer([], { error: "unreadable" });
  assert.match(said(), /running agents stop/, "what could not be read is not told as nothing");
  t.mock.timers.tick(30_000);
  controller.setVisible(false);
  t.mock.timers.tick(120_000);
  assert.equal(asks().length, before + 2, "a closed screen asks nothing");
  // The last question was lost with the connection while the screen was closed.
  cta.connectionLost();
  controller.reconnect();
  controller.setVisible(true);
  assert.equal(asks().length, before + 3);
});

test("an update dismissed from the corner is still offered on the screen", () => {
  const { load, available, cta, kinds, q } = makeFixture();
  load({ current_version: "9.37.0" });
  available();
  q("[data-update-cta-dismiss]").click();
  assert.ok(!q("#update-cta"));
  q("[data-updates-apply]").click();
  assert.equal(kinds("apply_update_start").length, 1);
  cta.handleUpdateReady({ version: "9.38.0" });
  assert.equal(q("#update-modal").dataset.state, "ready");
});

test("the next start is promised and withdrawn only by the backend's answer", () => {
  const { load, available, cta, kinds, q } = makeFixture();
  load({ current_version: "9.37.0" });
  available();
  q("[data-updates-next-start]").click();
  assert.equal(kinds("apply_update_start").length, 1);
  cta.handleUpdateReady({ version: "9.38.0" });
  assert.ok(!q("#update-modal"), "putting it off does not invite a restart");
  assert.equal(kinds("apply_update_later").length, 1);
  assert.ok(!q("[data-updates-reserved]"));
  cta.handleUpdateApplyPendingPersisted({ version: "9.38.0" });
  const staged = (applies_on_next_start) => cta.handleUpdateSettings({
    auto_apply_updates_effective: false, staged_update: { version: "9.38.0", applies_on_next_start },
  });
  staged(false);
  assert.ok(!q("[data-updates-reserved]"), "a held or automatic release is not promised");
  staged(true);
  assert.equal(q("[data-updates-reserved]").textContent, "Updates when gwt next opens");
  q("[data-updates-discard]").click();
  assert.deepEqual(kinds("cancel_update_download"), [{ kind: "cancel_update_download", version: "9.38.0" }]);
  assert.ok(q("[data-updates-reserved]"), "nothing is reported as cancelled before the backend says so");
  const reads = kinds("get_update_settings").length;
  cta.handleUpdateDownloadStatus({ version: "9.38.0", cancelled: true });
  assert.equal(kinds("get_update_settings").length, reads + 1);
  cta.handleUpdateSettings({ auto_apply_updates_effective: false });
  assert.ok(!q("[data-updates-reserved]"));
  assert.ok(q("[data-updates-next-start]"));
});

// SPEC installer-and-update FR-108.
test("an installed version that waits for Windows says so, and offers nothing else", () => {
  const { load, available, cta, q, document } = makeFixture();
  load({ current_version: "9.37.0" });
  available();
  cta.handleUpdateSettings({ auto_apply_updates_effective: false, awaiting_os_restart: "9.38.0",
    last_apply_result: { outcome: "failure", to_version: "9.36.0", observed_version: "9.35.0" } });
  assert.equal(q("[data-updates-status]").textContent, "9.38.0 is installed");
  assert.equal(q("[data-updates-os-restart]").textContent, "Restart Windows to start using 9.38.0. gwt does not restart Windows by itself.");
  for (const absent of ["[data-updates-apply]", "[data-updates-check]", "[data-updates-next-start]", "[data-updates-last-failure]"]) {
    assert.ok(!q(absent), absent);
  }
  assert.ok([...document.querySelectorAll(".release-notes-update-action")].every(button => button.disabled));
  cta.handleUpdateCheckResult({ checking: false, offer_update: false, result: { state: "available", latest: "9.38.0", asset_url: "x" } });
  assert.equal(cta.overviewModel.read().check.reason, "v9.38.0 is installed. Restart Windows to start using it.");
});

test("a failed download is not put off later", () => {
  const { load, available, cta, kinds, q } = makeFixture();
  load({ current_version: "9.37.0" });
  available();
  q("[data-updates-next-start]").click();
  cta.handleUpdateApplyError({ stage: "Download asset", reason: "connection reset", log_path: "/logs/update.log" });
  q("[data-update-modal-close]").click();
  assert.equal(q("[data-updates-error]").textContent, "Download asset: connection reset");
  assert.equal(q("[data-updates-still-runs]").textContent, "gwt 9.37.0 is still running, and no agent was stopped.");
  assert.doesNotMatch(q(".gwt-updates__card").textContent, /running agents stop/, "beside a failure it would read as if they had stopped");
  q("[data-updates-open-log]").click();
  assert.deepEqual(kinds("open_update_log"), [{ kind: "open_update_log", log_path: "/logs/update.log" }]);
  q("[data-updates-apply]").click();
  assert.ok(!q("[data-updates-error]"), "a new attempt clears the old failure");
  cta.handleUpdateReady({ version: "9.38.0" });
  assert.equal(q("#update-modal").dataset.state, "ready");
  assert.equal(kinds("apply_update_later").length, 0);
});

test("the automatic update preference follows the backend", () => {
  const { load, cta, kinds, q } = makeFixture();
  load();
  const toggle = q(".gwt-updates__switch");
  assert.equal(toggle.disabled, true, "unknown until the backend answers");
  cta.handleUpdateSettings({ auto_apply_updates_effective: false });
  assert.equal(toggle.disabled, false);
  toggle.click();
  assert.deepEqual(kinds("set_auto_apply_updates"), [{ kind: "set_auto_apply_updates", enabled: true }]);
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  cta.handleUpdateSettings({ auto_apply_updates_effective: true });
  assert.equal(toggle.getAttribute("aria-checked"), "true");
});

test("a scheduled update counts down with the CTA and is skipped once", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { load, available, cta, kinds, q, advance } = makeFixture();
  load({ current_version: "9.37.0" });
  available();
  cta.handleUpdateAutoApply({ version: "9.38.0", phase: "scheduled", grace_secs: 45 });
  assert.equal(q("[data-updates-countdown]").textContent, "gwt updates automatically in 45 s.");
  assert.ok(!q("[data-updates-apply]"));
  advance(1000);
  t.mock.timers.tick(1000);
  assert.equal(q("[data-updates-countdown]").textContent, "gwt updates automatically in 44 s.");
  assert.match(q("#update-cta").textContent, /applies in 44 s/);
  q("[data-updates-skip]").click();
  assert.equal(q("[data-updates-skip]").disabled, true);
  assert.equal(kinds("cancel_update_auto_apply").length, 1);
});

test("a waiting update lists what it waits for, opens a task and can stop waiting", () => {
  const opened = [];
  const { load, available, cta, kinds, q, qa } = makeFixture({ ctaOptions: {
    findTask: id => (id === "tab-2::agent-1" ? { windowId: id, issue: 42, title: "#42 Tidy the list", project: "Beta", projectKey: "beta", url: "/p/beta" } : null),
    openTask: task => opened.push(task),
  } });
  load({ current_version: "9.37.0" });
  available();
  const drain = blocking => cta.handleSchedulerStatus({ update_drain: { version: "9.38.0", reason: "auto", since: "2026-12-25T00:00:00Z", blocking } });
  drain([
    { kind: "active_pane", window_id: "tab-2::agent-1", label: "Beta: Tidy", state: "running" },
    { kind: "active_pane", window_id: "tab-9::agent-1", label: "Gone: Builder", state: "starting" },
    { kind: "pending_acquire_claim", issue_number: 7 },
  ]);
  assert.match(q("[data-updates-waiting]").textContent, /^Waiting for 3 tasks to finish\. gwt starts no new tasks/);
  assert.deepEqual(qa(".gwt-updates__waiting-row").map(row => [row.tagName, row.textContent]),
    [["BUTTON", "Beta#42 Tidy the listRunning"], ["DIV", "Gone: BuilderStarting"], ["BUTTON", "Task #7Starting"]]);
  for (const row of qa("[data-updates-waiting-task]")) row.click();
  assert.deepEqual(opened, [{ windowId: "tab-2::agent-1", issue: 42, projectKey: "beta", url: "/p/beta" }, { issue: 7 }]);
  drain([{ kind: "held_verification_lease", lease_id: "lease-1" }]);
  assert.match(q("[data-updates-waiting]").textContent, /^Waiting for 1 step to finish/);
  assert.equal(qa("[data-updates-waiting-task]").length, 0);
  drain([]);
  assert.match(q("[data-updates-waiting]").textContent, /Everything has finished/);
  q("[data-updates-stop-waiting]").click();
  assert.equal(kinds("cancel_update_auto_apply").length, 1);
});

test("a check that failed and an update that did not take effect stay on the screen", () => {
  const { load, cta, q } = makeFixture({ current: "9.37.0" });
  load({ current_version: "9.37.0" });
  cta.handleUpdateSettings({ auto_apply_updates_effective: false, last_apply_result: {
    outcome: "failure", from_version: "9.37.0", to_version: "9.38.0", observed_version: "9.37.0",
    message: "Restart Windows to finish the installation.", recorded_at: "2026-12-25T00:00:00Z",
  } });
  assert.match(q("[data-updates-last-failure]").textContent, /expected v9\.38\.0, observed v9\.37\.0.*Restart Windows/);
  cta.handleUpdateCheckResult({ checking: false, result: { state: "failed", message: "Network unavailable", failed_at: "2026-12-25T00:00:00Z" } });
  assert.match(q("[data-updates-status]").textContent, /Check failed/);
  assert.match(q('.gwt-updates__card [role="alert"]').textContent, /Network unavailable/);
  assert.equal(q("[data-updates-check]").disabled, false);
});

test("a release without a download for this machine offers its page, not an update", () => {
  const { load, cta, q } = makeFixture({ current: "9.37.0" });
  load({ current_version: "9.37.0" });
  cta.handleUpdateCheckResult({ checking: false, result: { state: "available", current: "9.37.0", latest: "9.38.0", release_url: "https://example.test/r" } });
  assert.match(q(".gwt-updates__card").textContent, /9\.38\.0 is out.*no download for this computer/);
  assert.ok(!q("[data-updates-apply]"));
  assert.equal(q(".gwt-updates__notice a").getAttribute("href"), "https://example.test/r");
});

test("View release notes leaves the staged release and shows the screen", () => {
  const { available, cta, kinds, q, shown } = makeFixture();
  available();
  q("#update-cta").click();
  cta.handleUpdateReady({ version: "9.38.0" });
  q("[data-update-modal-release-notes]").click();
  assert.ok(!q("#update-modal"));
  assert.equal(shown(), 1);
  assert.equal(kinds("open_release_notes")[0].focus_version, "9.38.0");
  assert.match(q("[data-updates-status]").textContent, /9\.38\.0 is downloaded/);
  assert.equal(kinds("cancel_update_download").length, 0);
});

test("what a user can notice comes first, and the builders' part is folded", () => {
  const { document, load } = makeFixture();
  const sections = ["Documentation", "UX", "Bug Fixes", "Testing", "Features", "Security"].map(heading => ({ heading, items: [`${heading} text`] }));
  load({ entries: [{ version: "1.0.0", sections }] });
  const detail = document.querySelector(".gwt-updates__detail"), headings = root => [...root.querySelectorAll("h3")].map(node => node.textContent);
  assert.deepEqual(headings(detail), ["Security", "Features", "Bug Fixes", "UX", "Documentation", "Testing"]);
  const folded = detail.querySelector("details");
  assert.deepEqual(headings(folded), ["Documentation", "Testing"]);
  assert.equal(folded.hasAttribute("open"), false);
});

test("renders the typed Markdown tree as elements without parsing HTML", () => {
  const { document, load } = makeFixture();
  load({
    entries: [
      {
        version: "1.0.0",
        sections: [
          {
            heading: "Notes",
            items: ["Use `gwt` and [docs](https://example.com) <b>raw</b>"],
            body_tree: [
              {
                type: "list",
                ordered: false,
                items: [
                  {
                    children: [
                      {
                        type: "paragraph",
                        children: [
                          { type: "text", text: "Use " },
                          { type: "code", text: "gwt" },
                          { type: "text", text: " and " },
                          {
                            type: "link",
                            href: "https://example.com",
                            children: [{ type: "text", text: "docs" }],
                          },
                          { type: "text", text: " <b>raw</b>" },
                          { type: "unknown_kind", text: "dropped" },
                        ],
                      },
                    ],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  });

  const body = document.querySelector(
    ".gwt-updates__detail .knowledge-markdown-body",
  );
  assert.ok(body, "release notes keep the shared Markdown body styling");
  assert.equal(body.querySelector("li code").textContent, "gwt");
  const link = body.querySelector("li a");
  assert.equal(link.getAttribute("href"), "https://example.com");
  assert.equal(link.getAttribute("rel"), "noopener noreferrer");
  assert.ok(
    !body.querySelector("b"),
    "text that looks like HTML stays text",
  );
  assert.ok(body.textContent.includes("<b>raw</b>"));
  assert.ok(
    !body.textContent.includes("dropped"),
    "unknown node kinds are not rendered",
  );
  assert.equal(body.querySelectorAll("ul > li").length, 1);
});

test("a link the host did not allow is not rendered as a link", () => {
  const { document, load } = makeFixture();
  load({
    entries: [
      {
        version: "1.0.0",
        sections: [
          {
            heading: "Notes",
            items: ["x"],
            body_tree: [
              {
                type: "paragraph",
                children: [
                  {
                    type: "link",
                    href: "javascript:alert(1)",
                    children: [{ type: "text", text: "label" }],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  });
  const body = document.querySelector(
    ".gwt-updates__detail .knowledge-markdown-body",
  );
  assert.ok(!body.querySelector("a"));
  assert.equal(body.textContent, "label");
});

test("payload without body_tree keeps list items as plain text", () => {
  const { document, load } = makeFixture();
  load({
    entries: [
      {
        version: "1.0.0",
        sections: [
          {
            heading: "Notes",
            items: ["**literal** <script>text</script>"],
            body_html: "<ul><li><strong>stale host html</strong></li></ul>",
          },
        ],
      },
    ],
  });

  const item = document.querySelector(".gwt-updates__detail li");
  assert.equal(item.textContent, "**literal** <script>text</script>");
  assert.equal(
    item.children.length,
    0,
    "HTML from an older host is never rendered",
  );
});

test("does not interpret HTML-like text inside items", () => {
  const { document, load } = makeFixture();
  const entries = withTrees([
    {
      version: "1.0.0",
      date: "2025-01-01",
      sections: [
        {
          heading: "Notes",
          items: ["payload <script>alert(1)</script> end"],
        },
      ],
    },
  ]);
  load({ entries });
  const content = document.querySelector(".gwt-updates__detail");
  const li = content.querySelector("li");
  assert.equal(li.querySelectorAll("script").length, 0);
  assert.ok(li.textContent.includes("<script>"));
});

// FR-036, FR-037.
test("the history lists every update, and goes back from the one in use", () => {
  const { q, qa, cta, load, kinds } = makeFixture();
  load({ current_version: "9.37.0" });
  assert.equal(q(".gwt-updates__history"), null, "nothing was updated yet");
  const result = (outcome, from_version, to_version, recorded_at, extra = {}) => ({
    outcome, from_version, to_version, observed_version: to_version, attempt: 1, recorded_at, ...extra });
  const answer = (history, auto) => cta.handleUpdateSettings({ auto_apply_updates_effective: auto, history });
  answer([
    result("success", "9.36.0", "9.37.0", "2026-12-24T01:00:00Z"),
    result("failure", "9.36.0", "9.37.0", "2026-12-23T01:00:00Z", { attempt: 3, message: "The connection was lost." }),
    result("success", "9.37.0", "9.36.0", "2026-12-22T01:00:00Z"),
  ], true);
  const rows = qa(".gwt-updates__history-row");
  assert.deepEqual(rows.map((row) => row.querySelector("strong").textContent),
    ["Updated to 9.37.0", "Could not update to 9.37.0", "Went back to 9.36.0"]);
  assert.match(rows[1].textContent, /tried 3 times · The connection was lost\./);
  assert.equal(qa("[data-updates-go-back]").length, 1, "only the update in use can be undone");

  q("[data-updates-go-back]").click();
  assert.deepEqual(kinds("apply_update_to_version"), [], "it asks first");
  assert.match(q("[data-downgrade-stops-automatic]").textContent, /Automatic updates turn off/);
  q(".release-notes-downgrade-confirm__confirm").click();
  assert.deepEqual(kinds("set_auto_apply_updates"), [{ kind: "set_auto_apply_updates", enabled: false }]);
  assert.deepEqual(kinds("apply_update_to_version"), [{ kind: "apply_update_to_version", version: "9.36.0", sure: true }]);
});

// FR-015: candidates of one version differ only after its number.
test("a candidate goes back to the one before it, and a release to its candidate", () => {
  for (const [from_version, to_version] of [["9.38.0-rc.99", "9.38.0-rc.100"], ["9.38.0-rc.100", "9.38.0"]]) {
    const { q, qa, cta, load, kinds } = makeFixture();
    load({ current_version: to_version });
    cta.handleUpdateSettings({ auto_apply_updates_effective: false, history: [
      { outcome: "success", from_version, to_version, recorded_at: "2026-12-26T01:00:00Z", attempt: 1 }] });
    assert.equal(q(".gwt-updates__history-row strong").textContent, `Updated to ${to_version}`);
    assert.equal(qa("[data-updates-go-back]").length, 1);
    q("[data-updates-go-back]").click();
    q(".release-notes-downgrade-confirm__confirm").click();
    assert.deepEqual(kinds("apply_update_to_version"), [{ kind: "apply_update_to_version", version: from_version, sure: true }]);
  }
});

test("a gwt that was replaced by hand offers no way back", () => {
  const { qa, cta, load } = makeFixture();
  load({ current_version: "9.37.0" });
  cta.handleUpdateSettings({ auto_apply_updates_effective: false, history: [
    { outcome: "success", from_version: "9.35.0", to_version: "9.36.0", recorded_at: "2026-12-24T01:00:00Z", attempt: 1 }] });
  assert.equal(qa(".gwt-updates__history-row").length, 1);
  assert.equal(qa("[data-updates-go-back]").length, 0);
});

// installer-and-update FR-RC6.
test("the screen says when automatic updates keep to the night", () => {
  const { q, cta, load } = makeFixture();
  load({ current_version: "9.37.0" });
  cta.handleUpdateSettings({ auto_apply_updates_effective: true, update_hours: "night" });
  assert.match(q(".gwt-updates__facts").textContent, /by itself between 23:00 and 6:00/);
  cta.handleUpdateSettings({ auto_apply_updates_effective: true, update_hours: "any" });
  assert.doesNotMatch(q(".gwt-updates__facts").textContent, /23:00/);
});
