// SPEC-2041 Phase 14 — unified GUI update CTA.
//
// The update notification must be one actionable bottom-right CTA, not a
// transient toast plus a separate persistent button. These tests exercise the
// CTA controller with DOM-like elements so regressions are caught by behavior,
// not source-string proximity.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";
import { createFooterInfo } from "../footer-info.js";
import {
  createUpdateCtaController,
  UPDATE_APPLY_FAILURE_STAGES,
  updateApplyFailureNotice,
  updateApplyResultNotice,
} from "../update-cta.js";

const previousWindow = globalThis.window;
test.afterEach(() => { globalThis.window = previousWindow; });

const here = dirname(fileURLToPath(import.meta.url));
const appSource = readFileSync(resolve(here, "../app.js"), "utf8");
const indexHtml = readFileSync(resolve(here, "../index.html"), "utf8");
const appCss = readFileSync(resolve(here, "../styles/app.css"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");
const backendUpdateSources = ["../../src/main.rs", "../../src/app_runtime/settings_update.rs"]
  .map(path => readFileSync(resolve(here, path), "utf8"));

function createManualCheckFixture() {
  const fixture = createFixture();
  const { document } = parseHTML(indexHtml);
  createFooterInfo({ document });
  assert.equal(document.getElementById("update-check").childElementCount, 0);
  assert.equal(document.getElementById("update-check-detail").childElementCount, 0);
  globalThis.window = document.defaultView;
  fixture.document = document;
  fixture.options.document = document;
  fixture.controller = createUpdateCtaController(fixture.options);
  return fixture;
}

test("manual update check sits beside the version and coalesces clicks until the result", () => {
  const fixture = createManualCheckFixture();
  const button = fixture.document.getElementById("update-check-button");
  assert.ok(button);
  assert.equal(fixture.document.getElementById("app-version").nextElementSibling.id, "update-check");
  const status = fixture.document.getElementById("update-check-status");
  assert.equal(status.getAttribute("role"), "status");
  assert.equal(status.getAttribute("aria-live"), "polite");
  assert.match(appSource, /case "update_check_result":/);
  assert.match(appSource, /handleUpdateCheckResult\(event\)/);
  const style = appCss.match(/\.update-check-status\s*\{[^}]+\}/)?.[0];
  assert.ok(style);
  assert.match(style, /var\(--color-text-muted\)/);
  assert.doesNotMatch(style, /#[0-9a-f]{3,8}\b|rgba?\(/i);
  assert.match(style, /white-space:\s*nowrap/);
  assert.match(style, /text-overflow:\s*ellipsis/);
  const detail = fixture.document.getElementById("update-check-detail");
  assert.ok(detail, "full update details need their own notice card");
  assert.equal(detail.parentElement.id, "operator-notice-stack");
  assert.equal(detail.hidden, true);
  const detailStyle = appCss.match(/\.update-check-detail\s*\{[^}]+\}/)?.[0];
  assert.ok(detailStyle);
  assert.match(detailStyle, /pointer-events:\s*auto/);
  assert.match(detailStyle, /var\(--color-raised\)/);
  assert.doesNotMatch(detailStyle, /position:\s*(?:fixed|absolute)|#[0-9a-f]{3,8}\b|rgba?\(/i);

  button.click();
  button.click();
  assert.deepEqual(fixture.sent, [{ kind: "check_for_updates" }]);
  assert.equal(button.disabled, true);
  assert.equal(status.textContent, "Checking…");
  fixture.controller.handleUpdateCheckResult({ checking: false, result: { state: "up_to_date" } });
  assert.equal(button.disabled, false);
  assert.equal(status.textContent, "Up to date");
  button.click();
  assert.equal(fixture.sent.length, 2);
});

test("manual update check displays errors and the rate-limit retry deadline", () => {
  const fixture = createManualCheckFixture();
  fixture.controller.handleUpdateCheckResult({
    checking: false,
    result: { state: "failed", message: "GitHub rate limit", retry_at: "2026-11-05T10:00:00Z" },
  });
  const said = fixture.document.getElementById("update-check-status");
  assert.equal(said.textContent, "Check failed", "the bar has no room for the reason");
  assert.match(said.title, /GitHub rate limit.*2026-11-05T10:00:00Z/);
  const detail = fixture.document.getElementById("update-check-detail");
  assert.equal(detail.hidden, false);
  assert.equal(fixture.document.getElementById("update-check-reason").textContent, "Check failed: GitHub rate limit — Retry after 2026-11-05T10:00:00Z");
  assert.equal(fixture.document.getElementById("update-check-button").disabled, false);
  fixture.controller.handleUpdateCheckResult({ checking: false, result: { state: "failed", message: "Network unavailable" } });
  assert.equal(fixture.document.getElementById("update-check-status").textContent, "Check failed");
  assert.equal(fixture.document.getElementById("update-check-reason").textContent, "Check failed: Network unavailable");
  fixture.controller.handleUpdateCheckResult({ checking: false, result: { state: "up_to_date" } });
  assert.equal(detail.hidden, true);
});

test("manual update check offers mismatch retry through the existing modal and manual installation", () => {
  const fixture = createManualCheckFixture();
  const available = {
    checking: false,
    result: { state: "available", current: "9.149.5", latest: "9.150.0", release_url: "https://github.com/akiojin/gwt/releases/tag/v9.150.0", asset_url: "https://github.com/akiojin/gwt/releases/download/v9.150.0/gwt.dmg" },
    previous_failure: { outcome: "failure", to_version: "9.150.0", observed_version: "9.149.0" },
  };
  fixture.controller.handleUpdateCheckResult(available);
  assert.match(fixture.document.getElementById("update-check-status").textContent, /Update available: v9.150.0/);
  assert.equal(fixture.document.getElementById("update-check-failure").textContent, "Previous update failed: expected v9.150.0, observed v9.149.0 after restart.");
  const detail = fixture.document.getElementById("update-check-detail");
  assert.equal(detail.hidden, false);
  assert.equal(detail.contains(fixture.document.getElementById("update-check-failure")), true);
  const install = fixture.document.getElementById("update-check-install");
  assert.equal(install.hidden, false);
  assert.equal(detail.contains(install), true);
  assert.equal(install.href, "https://github.com/akiojin/gwt/releases/tag/v9.150.0");
  assert.deepEqual(fixture.sent, [], "checking alone must not download or apply");
  const retry = fixture.document.getElementById("update-check-retry");
  assert.equal(retry.hidden, false);
  assert.equal(detail.contains(retry), true);
  fixture.controller.handleUpdateCheckResult({ checking: true });
  assert.equal(detail.hidden, false);
  assert.equal(retry.disabled, true);
  assert.equal(install.href, "https://github.com/akiojin/gwt/releases/tag/v9.150.0");
  fixture.controller.handleUpdateCheckResult(available);
  assert.equal(retry.disabled, false);
  retry.click();
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "downloading");
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }]);
  fixture.controller.handleUpdateCheckResult({ checking: false, result: { state: "up_to_date" }, previous_failure: null });
  assert.equal(retry.hidden, true);
  assert.equal(install.hidden, true);
  assert.equal(fixture.document.getElementById("update-check-failure").hidden, true);
});

test("manual discovery during a download keeps the active update identity until another Check", () => {
  const fixture = createManualCheckFixture();
  fixture.controller.handleUpdateState({ state: "available", current: "9.149.0", latest: "9.150.0" });
  fixture.document.getElementById("update-cta").click();
  const activeModal = fixture.document.getElementById("update-modal");

  fixture.controller.handleUpdateCheckResult({
    checking: false,
    offer_update: false,
    result: { state: "available", current: "9.149.0", latest: "9.151.0", asset_url: "https://github.com/akiojin/gwt/releases/download/v9.151.0/gwt.dmg" },
    previous_failure: { outcome: "failure", to_version: "9.151.0", observed_version: "9.149.0" },
  });

  assert.equal(fixture.document.getElementById("update-modal") === activeModal, true, "manual discovery must preserve the active modal");
  assert.equal(activeModal.dataset.state, "downloading");
  assert.equal(activeModal.dataset.version, "9.150.0");
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "applying");
  assert.equal(fixture.versionUpdates.at(-1).latest, "9.150.0");
  assert.match(fixture.document.getElementById("update-check-status").textContent, /Update available: v9.151.0.*Check again after the current download finishes/);
  assert.equal(fixture.document.getElementById("update-check-retry").hidden, true);
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }]);
});

test("manual sync restores the checking latch without claiming an unobserved result", () => {
  const fixture = createManualCheckFixture();
  const button = fixture.document.getElementById("update-check-button");
  const label = fixture.document.getElementById("update-check-status");
  button.click();
  fixture.controller.handleUpdateCheckResult({ checking: true, offer_update: false, result: null, previous_failure: null });
  assert.equal(button.disabled, true);
  assert.equal(label.textContent, "Checking…");
  fixture.controller.handleUpdateCheckResult({ checking: false, offer_update: false, result: null, previous_failure: null });
  assert.equal(button.disabled, false);
  assert.equal(label.textContent, "");
  assert.equal(label.dataset.state, "idle");
  button.click();
  assert.equal(fixture.sent.length, 2);
});

test("manual unavailable outcomes retract idle offers and preserve the active download", () => {
  const fixture = createManualCheckFixture();
  const controller = fixture.controller;
  const available = { state: "available", current: "9.149.0", latest: "9.150.0", asset_url: "https://github.com/akiojin/gwt/releases/download/v9.150.0/gwt.dmg" };
  controller.handleUpdateState(available);
  controller.handleUpdateCheckResult({ checking: false, offer_update: true, result: { ...available, asset_url: null } });
  assert.equal(Boolean(fixture.document.getElementById("update-cta")), false);
  assert.match(fixture.document.getElementById("update-check-status").textContent, /v9.150.0.*[Nn]o applicable asset/);
  assert.equal(fixture.versionUpdates.at(-1).latest, null);
  controller.handleUpdateState(available);
  controller.handleUpdateCheckResult({ checking: false, offer_update: true, result: { state: "up_to_date" } });
  assert.equal(Boolean(fixture.document.getElementById("update-cta")), false);
  assert.equal(fixture.versionUpdates.at(-1).latest, null);
  controller.handleUpdateState(available);
  fixture.document.getElementById("update-cta").click();
  const modal = fixture.document.getElementById("update-modal");
  controller.handleUpdateCheckResult({ checking: false, offer_update: true, result: { ...available, asset_url: null } });
  controller.handleUpdateCheckResult({ checking: false, offer_update: false, result: { state: "up_to_date" } });
  assert.equal(fixture.document.getElementById("update-modal") === modal, true);
  assert.equal(modal.dataset.state, "downloading");
  assert.equal(modal.dataset.version, "9.150.0");
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "applying");
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }]);
});

test("manual rediscovery preserves the active phase and scheduled Retry never cancels", () => {
  const fixture = createManualCheckFixture();
  const controller = fixture.controller;
  const result = { state: "available", current: "9.149.0", latest: "9.150.0", asset_url: "https://github.com/akiojin/gwt/releases/download/v9.150.0/gwt.dmg" };
  const manual = { checking: false, result, previous_failure: { outcome: "failure", to_version: "9.150.0", observed_version: "9.149.0" } };
  controller.handleUpdateCheckResult(manual);
  const retry = fixture.document.getElementById("update-check-retry");
  assert.equal(retry.hidden, false);
  controller.handleUpdateApplyPendingPersisted({ version: "9.150.0" });
  const stagedCta = fixture.document.getElementById("update-cta");
  controller.handleUpdateCheckResult({ ...manual, result: { ...result, latest: "9.151.0", asset_url: null } });
  assert.equal(fixture.document.getElementById("update-cta") === stagedCta, true);
  assert.equal(stagedCta.dataset.status, "ready");
  assert.equal(stagedCta.textContent, "Update v9.150.0 ready — Restart now");
  assert.deepEqual(fixture.sent, [], "assetless discovery must preserve the staged offer without a new download");
  controller.handleUpdateCheckResult(manual);
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "ready");
  controller.handleUpdateAutoApply({ version: "9.150.0", phase: "scheduled", grace_secs: 60 });
  assert.equal(retry.hidden, true);
  controller.handleUpdateCheckResult(manual);
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "scheduled");
  assert.equal(retry.hidden, true);
  retry.click();
  assert.deepEqual(fixture.sent, [], "Retry must never invoke scheduled cancellation");
  fixture.document.querySelector("[data-update-cta-cancel]").click();
  assert.deepEqual(fixture.sent, [{ kind: "cancel_update_auto_apply" }]);
  controller.handleUpdateAutoApply({ version: "9.150.0", phase: "postponed" });
  controller.handleUpdateCheckResult(manual);
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "draining");
  controller.handleUpdateAutoApply({ version: "9.150.0", phase: "applying" });
  controller.handleUpdateCheckResult(manual);
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "applying");
});

test("update_state renders one reusable update CTA", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);

  controller.handleUpdateState({
    state: "available",
    current: "9.22.0",
    latest: "9.23.0",
  });
  controller.handleUpdateState({
    state: "available",
    current: "9.22.0",
    latest: "9.23.0",
  });

  assert.equal(fixture.document.querySelectorAll("#update-cta").length, 1);
  const cta = fixture.document.getElementById("update-cta");
  const dismiss = fixture.document.querySelector("[data-update-cta-dismiss]");
  assert.equal(cta.tagName, "BUTTON");
  assert.equal(cta.textContent, "Update available: v9.23.0 - Click to update");
  assert.equal(cta.title, "Update available: v9.23.0 - Click to update");
  assert.equal(cta.getAttribute("aria-label"), "Update available: v9.23.0 - Click to update");
  assert.equal(dismiss.textContent, "\u00d7");
  assert.equal(dismiss.getAttribute("aria-label"), "Dismiss update notification");
  assert.equal(cta.title, "Update available: v9.23.0 - Click to update");
  assert.equal(cta.getAttribute("aria-label"), "Update available: v9.23.0 - Click to update");
  assert.equal(cta.dataset.status, "available");
  assert.equal(fixture.versionUpdates.length, 2);
});

// Phase 19 supersedes the Phase 14 window.confirm gate. The "click cancel"
// test is dropped because the new modal flow always sends apply_update_start;
// see the dedicated phase19 tests below for the modal-driven cancel path.
test("update CTA click sends apply_update_start and shows applying state with modal", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.23.0");

  fixture.document.getElementById("update-cta").click();

  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }]);
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "applying");
  assert.equal(cta.disabled, true);
  assert.equal(cta.textContent, "Applying update...");
  assert.equal(fixture.document.querySelector("[data-update-cta-dismiss]"), null);
});

test("duplicate update_state does not reset an applying CTA", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateState({
    state: "available",
    current: "9.22.0",
    latest: "9.23.0",
  });
  fixture.document.getElementById("update-cta").click();

  controller.handleUpdateState({
    state: "available",
    current: "9.22.0",
    latest: "9.23.0",
  });

  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "applying");
  assert.equal(cta.disabled, true);
  assert.equal(cta.textContent, "Applying update...");
});

test("update_apply_error reuses the same CTA and allows retry", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.23.0");
  fixture.document.getElementById("update-cta").click();

  controller.showError("Failed to start the update.");
  const cta = fixture.document.getElementById("update-cta");

  assert.equal(fixture.document.querySelectorAll("#update-cta").length, 1);
  assert.equal(cta.dataset.status, "error");
  assert.equal(cta.disabled, false);
  assert.match(cta.textContent, /Update failed/);
  assert.match(cta.textContent, /Failed to start the update/);
  assert.ok(fixture.document.querySelector("[data-update-cta-dismiss]"));

  cta.click();
  assert.deepEqual(fixture.sent, [
    { kind: "apply_update_start" },
    { kind: "apply_update_start" },
  ]);
});

test("issue #4933: a newer release removes the stale ready modal before offering its download", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateProgress({ downloaded: 100, total: 100 });
  controller.handleUpdateReady({ version: "9.26.0" });

  controller.handleUpdateState({ state: "available", current: "9.25.0", latest: "9.27.0" });

  assert.equal(Boolean(fixture.document.getElementById("update-modal")), false);
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "available");
  assert.match(cta.textContent, /v9\.27\.0/);
  cta.click();
  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "downloading");
  assert.equal(modal.dataset.version, "9.27.0");
  assert.equal(modal.querySelector("[data-update-modal-progress]").getAttribute("aria-valuenow"), "0");
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }, { kind: "apply_update_start" }]);
});

test("issue #4933: a newer release removes the failed update modal", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateApplyError({ reason: "Install failed" });

  controller.handleUpdateState({ state: "available", current: "9.25.0", latest: "9.27.0" });

  assert.equal(Boolean(fixture.document.getElementById("update-modal")), false);
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "available");
  assert.match(fixture.document.getElementById("update-cta").textContent, /v9\.27\.0/);
});

test("issue #6757: up_to_date clears the failed staged target and restores the running version", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateState({ state: "available", current: "9.149.0", latest: "9.147.0" });
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateProgress({ downloaded: 100, total: 100 });
  controller.handleUpdateReady({ version: "9.147.0" });
  controller.handleUpdateApplyPendingPersisted({ version: "9.147.0" });
  fixture.document.getElementById("update-cta").click();
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "ready");

  controller.handleUpdateState({ state: "up_to_date" });
  controller.handleUpdateState({ state: "up_to_date" });
  controller.handleSchedulerStatus({ update_drain: null });

  assert.equal(Boolean(fixture.document.getElementById("update-cta-shell")), false);
  assert.equal(Boolean(fixture.document.getElementById("update-modal")), false);
  assert.deepEqual(fixture.versionUpdates.at(-1), { current: undefined, latest: null });
  controller.handleUpdateState({ state: "available", current: "9.149.0", latest: "9.150.0" });
  fixture.document.getElementById("update-cta").click();
  assert.equal(fixture.document.querySelector("[data-update-modal-progress]").getAttribute("aria-valuenow"), "0");
});

test("update CTA dismiss hides available state without applying", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.23.0");

  fixture.document.querySelector("[data-update-cta-dismiss]").click();

  assert.equal(fixture.document.getElementById("update-cta"), null);
  assert.deepEqual(fixture.sent, []);
});

test("dismissed update CTA reappears on the next update_state", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.23.0");
  fixture.document.querySelector("[data-update-cta-dismiss]").click();

  controller.handleUpdateState({
    state: "available",
    current: "9.22.0",
    latest: "9.23.0",
  });

  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "available");
  assert.equal(
    cta.textContent,
    "Update available: v9.23.0 - Click to update",
  );
});

test("update CTA dismiss hides error state without retrying", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.23.0");
  fixture.document.getElementById("update-cta").click();
  controller.showError("Failed to start the update.");

  fixture.document.querySelector("[data-update-cta-dismiss]").click();

  assert.equal(fixture.document.getElementById("update-cta"), null);
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }]);
});

test("update_state removes stale split toast and button DOM before showing CTA", () => {
  const fixture = createFixture();
  const staleToast = fixture.document.createElement("button");
  staleToast.className = "update-toast";
  staleToast.textContent = "stale toast";
  const staleButton = fixture.document.createElement("button");
  staleButton.className = "update-button";
  staleButton.textContent = "stale button";
  const staleCta = fixture.document.createElement("div");
  staleCta.id = "update-cta";
  staleCta.textContent = "stale wrapper";
  fixture.document.body.appendChild(staleToast);
  fixture.document.body.appendChild(staleButton);
  fixture.document.body.appendChild(staleCta);
  const controller = createUpdateCtaController(fixture.options);

  controller.handleUpdateState({
    state: "available",
    current: "9.22.0",
    latest: "9.23.0",
  });

  assert.equal(Boolean(fixture.document.querySelector(".update-toast")), false);
  assert.equal(Boolean(fixture.document.querySelector(".update-button")), false);
  assert.equal(fixture.document.querySelectorAll("#update-cta").length, 1);
  assert.equal(fixture.document.getElementById("update-cta").tagName, "BUTTON");
});

test("app.js delegates update handling to the unified update CTA controller", () => {
  assert.match(appSource, /createUpdateCtaController/);
  assert.match(appSource, /handleUpdateState: applyUpdateState/);
  assert.match(appSource, /applyUpdateState\(event\)/);
  // Phase 19 replaces showError() with handleUpdateApplyError().
  assert.match(appSource, /handleUpdateApplyError: applyUpdateApplyError/);
  assert.match(appSource, /applyUpdateApplyError\(/);
  assert.match(appSource, /handleUpdateProgress: applyUpdateProgress/);
  assert.match(appSource, /applyUpdateProgress\(/);
  assert.match(appSource, /handleUpdateReady: applyUpdateReady/);
  assert.match(appSource, /applyUpdateReady\(/);
  assert.match(appSource, /handleUpdateApplyPendingPersisted: applyUpdateApplyPendingPersisted/);
  assert.match(appSource, /applyUpdateApplyPendingPersisted\(/);
});

test("legacy split update toast and button surfaces are removed", () => {
  assert.doesNotMatch(appSource, /showUpdateToast/);
  assert.doesNotMatch(appSource, /showUpdateButton/);
  assert.doesNotMatch(indexHtml, /\.update-toast\b/);
  assert.doesNotMatch(indexHtml, /\.update-button\b/);
});

test("update CTA uses the shared fixed bottom-right notice host", () => {
  // SPEC-2356 established that the CTA must remain discoverable in the
  // bottom-right corner. SPEC-2041 Phase 23 keeps that placement while moving
  // fixed-position ownership to the shared alerts/CTA layout host.
  assert.match(indexHtml, /id="operator-notice-stack"/);
  const hostMatch = appCss.match(/\.operator-notice-stack\s*\{[^}]+\}/);
  assert.ok(hostMatch, "expected .operator-notice-stack rule inside app.css");
  assert.match(hostMatch[0], /position:\s*fixed/);
  assert.match(hostMatch[0], /bottom:/);
  assert.match(hostMatch[0], /right:/);
  const shellMatch = componentsCss.match(/\.update-cta-shell\s*\{[^}]+\}/);
  assert.ok(shellMatch, "expected .update-cta-shell rule inside components.css");
  assert.doesNotMatch(shellMatch[0], /position:\s*fixed/);
  assert.doesNotMatch(shellMatch[0], /\b(?:bottom|right|z-index)\s*:/);
  assert.doesNotMatch(indexHtml, /id="update-cta-anchor"/);
  const styleMatch = componentsCss.match(/\.update-cta\s*\{[^}]+\}/);
  assert.ok(styleMatch, "expected .update-cta rule inside components.css");
  assert.match(componentsCss, /\.update-cta\.is-applying\s*\{/);
  assert.match(componentsCss, /\.update-cta\.is-error\s*\{/);
  assert.match(componentsCss, /\.update-cta__dismiss\s*\{/);
  assert.doesNotMatch(indexHtml, /\.update-cta\s*\{/);
});

test("update CTA shell mounts in the shared notice host", () => {
  const { document } = parseHTML(
    '<!doctype html><html><body><div id="operator-notice-stack"></div></body></html>',
  );
  const sent = [];
  const controller = createUpdateCtaController({
    document,
    send: (m) => sent.push(m),
    setVersionState: () => {},
  });
  controller.showAvailable("9.50.0");
  const shell = document.getElementById("update-cta-shell");
  assert.ok(shell, "expected the update CTA shell to be created");
  assert.equal(
    shell.parentElement === document.getElementById("operator-notice-stack"),
    true,
    "shell mounts in the shared notice host",
  );
});

function createFixture({ now, scheduleFrame = callback => { callback(); return () => {}; } } = {}) {
  const { document } = parseHTML(
    '<!doctype html><html><body><div id="operator-notice-stack"></div></body></html>',
  );
  globalThis.window = document.defaultView;
  const sent = [];
  const versionUpdates = [];
  return {
    document,
    sent,
    versionUpdates,
    options: {
      document,
      scheduleFrame,
      ...(now ? { now } : {}),
      send(message) {
        sent.push(message);
      },
      setVersionState(current, latest) {
        versionUpdates.push({ current, latest });
      },
    },
  };
}

function cssRule(selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = componentsCss.match(new RegExp(`${escaped}\\s*\\{([^}]+)\\}`));
  assert.ok(match, `expected ${selector} rule inside components.css`);
  return match[1];
}

// SPEC-2041 Phase 19 (FR-052..066) — Post-click modal & restart UX.
//
// These tests pin the modal-driven state machine before implementation.
// They will fail against the current `update-cta.js` (which uses
// window.confirm and immediate apply_update_state_and_exit). The implementation
// in T-122 must satisfy these invariants without regressing earlier tests.

test("phase19: click no longer uses window.confirm and instead opens #update-modal in downloading state", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");

  fixture.document.getElementById("update-cta").click();

  const modal = fixture.document.getElementById("update-modal");
  assert.ok(modal, "expected #update-modal to be rendered after click");
  assert.equal(modal.dataset.state, "downloading");
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }]);
  assert.equal(
    fixture.document.getElementById("update-cta").dataset.status,
    "applying",
  );
});

test("update progress retains an immutable snapshot before the modal mounts", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  const payload = { downloaded: 1024 * 1024, total: 4 * 1024 * 1024 };
  controller.handleUpdateProgress(payload);
  payload.downloaded = payload.total;

  fixture.document.getElementById("update-cta").click();
  const progress = fixture.document.querySelector("[data-update-modal-progress]");
  const counter = fixture.document.querySelector("[data-update-modal-byte-counter]");
  assert.equal(progress.getAttribute("aria-valuenow"), "25");
  assert.equal(counter.textContent, "1.0 MB / 4.0 MB");

  controller.handleUpdateProgress({ downloaded: 3 * 1024 * 1024, total: payload.total });
  assert.equal(progress.getAttribute("aria-valuenow"), "75");
  assert.equal(counter.textContent, "3.0 MB / 4.0 MB");
});

test("update progress batches the latest snapshot without delaying mount, cancel, or lifecycle transitions", () => {
  const frames = [];
  const fixture = createFixture({ scheduleFrame: callback => { frames.push(callback); return () => {}; } });
  const flush = () => { for (const callback of frames.splice(0)) callback(); };
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  const mb = 1024 * 1024;
  const payload = { downloaded: mb, total: 4 * mb };
  controller.handleUpdateProgress(payload);
  payload.downloaded = 0;
  fixture.document.getElementById("update-cta").click();
  const modal = fixture.document.getElementById("update-modal");
  const progress = modal.querySelector("[data-update-modal-progress]");
  const counter = modal.querySelector("[data-update-modal-byte-counter]");
  assert.equal(progress.getAttribute("aria-valuenow"), "25", "mount reads the immutable model synchronously");
  flush();
  let renders = 0;
  const setAttribute = progress.setAttribute.bind(progress);
  progress.setAttribute = (name, value) => {
    if (name === "aria-valuenow") renders++;
    setAttribute(name, value);
  };
  for (let index = 1; index <= 50; index++) {
    controller.handleUpdateProgress({ downloaded: index * mb, total: 100 * mb });
  }
  assert.equal(progress.getAttribute("aria-valuenow"), "25", "existing DOM waits for the frame");
  assert.equal(frames.length, 1);
  assert.equal(renders, 0);
  flush();
  assert.equal(renders, 1);
  assert.equal(progress.getAttribute("aria-valuenow"), "50");
  assert.equal(counter.textContent, "50.0 MB / 100.0 MB");

  controller.handleUpdateProgress({ downloaded: 75 * mb, total: 100 * mb });
  controller.handleUpdateReady({ version: "9.26.0" });
  flush();
  assert.equal(modal.dataset.state, "ready", "pending progress cannot replace the ready modal");
  controller.beginDownloadingFor("9.26.0");
  controller.handleUpdateProgress({ downloaded: 80 * mb, total: 100 * mb });
  fixture.document.querySelector("[data-update-modal-cancel]").click();
  assert.deepEqual(fixture.sent.at(-1), { kind: "cancel_update_download", version: "9.26.0" }, "cancel sends synchronously");
  assert.equal(fixture.document.getElementById("update-modal"), null);
  flush();
  assert.equal(fixture.document.getElementById("update-modal"), null, "pending progress cannot reopen the modal");
  fixture.document.getElementById("update-cta").click();
  assert.equal(fixture.document.querySelector("[data-update-modal-progress]").getAttribute("aria-valuenow"), "0");

  controller.handleUpdateProgress({ downloaded: 90 * mb, total: 100 * mb });
  controller.handleUpdateApplyError({ reason: "Fixture failure" });
  flush();
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "failed");
  fixture.document.querySelector("[data-update-modal-close]").click();
  fixture.document.getElementById("update-cta").click();
  assert.equal(fixture.document.querySelector("[data-update-modal-progress]").getAttribute("aria-valuenow"), "90");
});

test("phase19: cancel during download sends cancel_update_download and returns CTA to available", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();

  fixture.document
    .querySelector("[data-update-modal-cancel]")
    .click();

  assert.deepEqual(fixture.sent, [
    { kind: "apply_update_start" },
    { kind: "cancel_update_download", version: "9.26.0" },
  ]);
  assert.equal(fixture.document.getElementById("update-modal"), null);
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "available");
  cta.click();
  controller.handleUpdateReady({ version: "9.26.0" });
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "downloading");
  controller.handleUpdateDownloadStatus({ version: "9.26.0", cancelled: true });
  controller.handleUpdateDownloadStatus({ version: "9.26.0", cancelled: false });
  controller.handleUpdateReady({ version: "9.26.0" });
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "ready");
});

test("phase19: update_ready transitions modal to ready state with [Later] [Restart now]", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();

  controller.handleUpdateReady({
    version: "9.26.0",
    asset_path: "/Users/x/.gwt/pending-update/9.26.0/gwt-macos-arm64.tar.gz",
  });

  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "ready");
  assert.ok(modal.querySelector("[data-update-modal-restart-now]"));
  assert.ok(modal.querySelector("[data-update-modal-later]"));
});

test("phase19: repeated update_ready for the same version is idempotent (Playwright update-modal.spec.ts harness)", () => {
  // Live backend re-polls update_state / re-emits update_ready while the
  // Playwright spec is driving the post-click flow. The old implementation
  // recreated the entire modal panel on every call, detaching the
  // [Later] / [Restart now] buttons mid-click and exhausting Playwright's
  // detach-retry. Pinning idempotency here keeps that harness path green
  // and protects the production runtime from button churn on transient
  // duplicate emissions from the update poller.
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();

  controller.handleUpdateReady({ version: "9.26.0", asset_path: "/x" });
  const laterFirst = fixture.document.querySelector("[data-update-modal-later]");
  assert.ok(laterFirst, "first ready render must produce a Later button");

  controller.handleUpdateReady({ version: "9.26.0", asset_path: "/x" });
  const laterSecond = fixture.document.querySelector("[data-update-modal-later]");
  assert.strictEqual(
    laterSecond,
    laterFirst,
    "duplicate update_ready with same version must reuse the existing Later button (no detach)",
  );

  // A new version, in contrast, MUST re-render the panel.
  controller.handleUpdateReady({ version: "9.27.0", asset_path: "/x" });
  const laterThird = fixture.document.querySelector("[data-update-modal-later]");
  assert.notStrictEqual(
    laterThird,
    laterFirst,
    "update_ready with new version must replace the Later button",
  );
});

test("phase19: repeated downloading render for same version preserves [Cancel] button (Playwright update-modal.spec.ts harness)", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();

  const cancelFirst = fixture.document.querySelector("[data-update-modal-cancel]");
  assert.ok(cancelFirst, "downloading render must produce a Cancel button");

  // Same-version progress events used to trigger re-render via
  // updateProgressDisplay paths in older revisions. Calling showAvailable
  // again (live backend often re-broadcasts on reconnect) used to clear
  // the modal too. Pin idempotency at the renderModalDownloading layer.
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  const cancelSecond = fixture.document.querySelector("[data-update-modal-cancel]");
  assert.strictEqual(
    cancelSecond,
    cancelFirst,
    "repeated downloading entry for same version must reuse the existing Cancel button",
  );
});

test("SPEC-2780: ready modal exposes 'View release notes' when openReleaseNotes is wired", () => {
  const fixture = createFixture();
  const releaseNotesCalls = [];
  const controller = createUpdateCtaController({
    ...fixture.options,
    openReleaseNotes: (version) => releaseNotesCalls.push(version),
  });
  controller.showAvailable("9.40.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.40.0", asset_path: "/x" });

  const link = fixture.document.querySelector(
    "[data-update-modal-release-notes]",
  );
  assert.ok(link, "release notes link must be present when wired");
  link.click();
  assert.deepEqual(releaseNotesCalls, ["9.40.0"]);
});

test("phase20: ready modal copy names gwt and keeps release notes out of the action group", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController({
    ...fixture.options,
    openReleaseNotes: () => {},
  });
  controller.showAvailable("9.48.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.48.0", asset_path: "/x" });

  const modal = fixture.document.getElementById("update-modal");
  const version = modal.querySelector(".update-modal__version");
  const releaseNotes = modal.querySelector("[data-update-modal-release-notes]");
  const actions = modal.querySelector(".update-modal__actions");

  assert.equal(version.textContent, "gwt v9.48.0 is ready to install.");
  assert.ok(releaseNotes, "release notes action must be present");
  assert.equal(releaseNotes.className, "update-modal__link");
  assert.equal(
    actions.contains(releaseNotes),
    false,
    "release notes must not be grouped with Later / Restart now buttons",
  );
  assert.deepEqual(
    [...actions.children].map((node) => node.textContent),
    ["Later", "Restart now"],
  );
});

test("phase20: update modal composes shared primitives with compact Operator styling", () => {
  const modalRule = cssRule(".update-modal");
  const panelRule = cssRule(".update-modal__panel");
  const actionRule = cssRule(".update-modal__actions");
  const buttonRule = cssRule(".update-modal__btn");
  const linkRule = cssRule(".update-modal__link");

  assert.doesNotMatch(modalRule, /position:\s*fixed|inset:|display:\s*flex/);
  // Its width, ground and frame are those of every sheet (.modal-shell).
  assert.doesNotMatch(panelRule, /width:|padding:|background:|border/);
  assert.match(actionRule, /align-items:\s*center/);
  assert.match(buttonRule, /min-height:\s*30px/);
  assert.match(buttonRule, /font-size:\s*var\(--type-caption\)/);
  assert.match(cssRule(".update-modal__btn--primary"), /background:\s*var\(--color-button-bg\);\s*color:\s*var\(--color-button-fg\)/);
  assert.match(linkRule, /border:\s*0/);
  assert.match(linkRule, /background:\s*transparent/);
  assert.match(linkRule, /color:\s*var\(--color-link\)/);
});

test("SPEC-2780: ready modal omits release notes link when openReleaseNotes is absent", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.40.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.40.0", asset_path: "/x" });

  const link = fixture.document.querySelector(
    "[data-update-modal-release-notes]",
  );
  assert.equal(link, null);
});

test("issue #5646: Restart now previews typed impact and requires an explicit confirmation", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.26.0", asset_path: "/x" });

  fixture.document
    .querySelector("[data-update-modal-restart-now]")
    .click();

  const request = fixture.sent.at(-1);
  assert.equal(request.kind, "get_update_restart_impact");
  assert.equal(typeof request.request_id, "string");
  const preview = fixture.document.getElementById("update-modal");
  assert.equal(preview.dataset.state, "restart-preview");
  assert.equal(preview.querySelector("[data-update-modal-confirm-restart]").disabled, true);
  const focused = [];
  const prototype = Object.getPrototypeOf(preview.querySelector("button"));
  const originalFocus = prototype.focus;
  prototype.focus = function () { focused.push(this); };
  try {
    controller.handleUpdateRestartImpact({
      request_id: request.request_id,
      blocking: [
        { kind: "active_pane", label: "agent-one", state: "running" },
        { kind: "active_pane", label: "agent-two", state: "starting" },
        { kind: "pending_acquire_claim", issue_number: 42 },
        { kind: "held_verification_lease", lease_id: "lease" },
      ],
      issue_numbers: [42, 43],
    });
  } finally {
    prototype.focus = originalFocus;
  }
  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "restart-confirm");
  assert.match(modal.textContent, /Now: 2 agents, 1 task about to start, 1 check of finished work\./);
  assert.match(modal.textContent, /Tasks: #42, #43\./);
  assert.equal(focused.at(-1), modal.querySelector("[data-update-modal-wait-for-idle]"));
  assert.equal(fixture.sent.some((event) => event.kind === "apply_update_restart_now"), false);
  assert.ok(modal.classList.contains("modal-backdrop"));
  const panel = modal.querySelector(".modal-shell");
  assert.equal(panel.getAttribute("role"), "dialog");
  assert.equal(panel.getAttribute("aria-modal"), "true");
  assert.ok(panel.querySelector(".modal-header"));
  assert.ok(panel.querySelector(".modal-body"));
  assert.ok(panel.querySelector(".modal-footer"));
  const confirm = modal.querySelector("[data-update-modal-confirm-restart]");
  confirm.click();
  confirm.click();
  assert.deepEqual(fixture.sent.filter((event) => event.kind === "apply_update_restart_now"), [{ kind: "apply_update_restart_now", sure: true }]);
});

// mobile-remote-access FR-071. On a phone the buttons lay under the folders of
// six worktrees.
test("what an update waits for is a list of tasks, and the buttons stay in view", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController({ ...fixture.options, ownProject: () => "own" });
  const folder = issue => `/Users/someone/Workspace/gwt/work/issue-${issue}`;
  controller.handleSchedulerStatus({ update_drain: { version: "9.99.0", since: "2026-09-15T00:00:00Z", reason: "auto", blocking: [
    { kind: "active_pane", window_id: "w1", label: "gwt: Draw a phone", state: "running", project_key: "own", issue_number: 7, title: "Draw a phone" },
    { kind: "active_execution", worktree: folder(7), project_key: "own", issue_number: 7, title: "Draw a phone" },
    { kind: "active_execution", worktree: folder(8128), project_key: "own", issue_number: 8128, title: "Start by itself" },
    { kind: "active_execution", worktree: folder(9), project_key: "own", issue_number: 9 },
    { kind: "active_execution", worktree: "" },
    { kind: "active_pane", window_id: "elsewhere-4", label: "", state: "running", elsewhere: true },
  ] } });
  const cta = fixture.document.getElementById("update-cta");
  assert.match(cta.title, /Waiting for: #7 Draw a phone \(running\), #8128 Start by itself, #9, a change being made, work in another project\./);
  const rows = controller.overviewModel.read().waitingFor;
  assert.deepEqual(rows.map(row => row.task), [{ issue: 7, projectKey: "own" }, { issue: 8128, projectKey: "own" }, { issue: 9, projectKey: "own" }, null, null]);
  cta.click();
  const modal = fixture.document.getElementById("update-modal");
  assert.deepEqual([...modal.querySelectorAll(".update-modal__waiting li")].map(row => [...row.children].map(part => part.textContent)), [
    ["#7 Draw a phone", "Running"], ["#8128 Start by itself", "Not finished"], ["#9", "Not finished"],
    ["A change being made", "Not finished"], ["Work in another project", "Running"],
  ]);
  assert.doesNotMatch(modal.textContent + cta.title, /someone/);
  // The title and the buttons of a sheet do not scroll away with the list.
  assert.ok(modal.querySelector(".modal-shell.is-sheet > .modal-footer [data-update-modal-restart-now]"));
  // An open dialog follows what is left.
  controller.handleSchedulerStatus({ update_drain: { version: "9.99.0", since: "2026-09-15T00:00:00Z", reason: "auto", blocking: [{ kind: "active_execution", worktree: "", issue_number: 9 }] } });
  assert.deepEqual([...fixture.document.querySelectorAll(".update-modal__waiting li > span")].map(row => row.textContent), ["#9"]);
});

test("a phone hears what else a restart stops, and that gwt may not come back by itself", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController({ ...fixture.options, phone: true });
  controller.showReadyPending("9.99.0");
  fixture.document.getElementById("update-cta").click();
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  const agent = { kind: "active_pane", window_id: "w1", label: "", state: "running" };
  controller.handleUpdateRestartImpact({ request_id: fixture.sent.at(-1).request_id, blocking: [agent, { ...agent, elsewhere: true }], issue_numbers: [7] });
  const { textContent } = fixture.document.getElementById("update-modal");
  assert.match(textContent, /Now: 2 agents\. 1 of the agents works in other projects\./);
  assert.match(textContent, /someone has to open it on the computer/);
  // gwt's own log is on the computer.
  fixture.document.querySelector("[data-update-modal-cancel-restart]").click();
  controller.handleUpdateApplyError({ stage: "Restart now", reason: "No room" });
  const failed = fixture.document.getElementById("update-modal");
  assert.equal(failed.dataset.state, "failed");
  assert.equal(failed.querySelector("[data-update-modal-open-log]"), null);
  assert.match(failed.textContent, /No room/);
});

const updateSteps = (document) => [...document.querySelectorAll(".update-modal__steps li")].map((step) => step.dataset.state);

test("the modal says whether the update is downloaded, checked or restarting", () => {
  const { document, options } = createFixture();
  const controller = createUpdateCtaController(options);
  controller.showAvailable("9.26.0");
  document.getElementById("update-cta").click();
  const said = () => document.querySelector("#update-modal .update-modal__version").textContent;
  assert.deepEqual(updateSteps(document), ["current", "next", "next"]);
  controller.handleUpdateProgress({ downloaded: 0, total: 400, version: "9.26.0" });
  controller.handleUpdateProgress({ downloaded: 399, total: 400, version: "9.26.0" });
  assert.equal(said(), "Downloading v9.26.0");
  assert.deepEqual(updateSteps(document), ["current", "next", "next"]);
  controller.handleUpdateProgress({ downloaded: 400, total: 400, version: "9.26.0" });
  assert.equal(said(), "Checking v9.26.0 before it is used");
  assert.deepEqual(updateSteps(document), ["done", "current", "next"]);
  assert.equal(document.querySelector('.update-modal__steps [aria-current="step"]').textContent, "2Check");
  assert.ok(document.querySelector("[data-update-modal-cancel]"), "the update can still be cancelled");
});

function restartingFixture() {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.26.0" });
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  controller.handleUpdateRestartImpact({ request_id: fixture.sent.at(-1).request_id, blocking: [], issue_numbers: [] });
  return { ...fixture, controller, confirm: () => fixture.document.querySelector("[data-update-modal-confirm-restart]").click() };
}

test("a confirmed restart is the last step, and ends when the new gwt answers", () => {
  const { document, controller, confirm, versionUpdates } = restartingFixture();
  const modal = () => document.getElementById("update-modal");
  // A connection that is lost before the restart was confirmed changes nothing.
  controller.connectionLost();
  controller.gwtAnswered("9.25.0");
  assert.equal(modal().dataset.state, "restart-confirm");
  confirm();
  assert.equal(modal().dataset.state, "restarting");
  assert.deepEqual(updateSteps(document), ["done", "done", "current"]);
  assert.match(modal().textContent, /Restarting gwt to use v9\.26\.0\. This page connects again by itself\./);
  assert.deepEqual([...modal().querySelectorAll("button")].map((button) => button.textContent), ["Close"], "nothing here can stop or repeat it");
  // What the gwt that is about to close still says does not end the wait.
  controller.gwtAnswered("9.25.0");
  assert.equal(modal().dataset.state, "restarting");
  controller.connectionLost();
  assert.match(modal().textContent, /gwt v9\.26\.0 is starting\..*open gwt again on the computer it runs on/);
  controller.gwtAnswered("9.26.0");
  assert.equal(modal(), null);
  assert.equal(document.getElementById("update-cta"), null);
  assert.equal(controller.overviewModel.read().phase, "idle");
  assert.deepEqual(versionUpdates.at(-1), { current: "9.26.0", latest: null });
});

test("a page that did not begin the restart offers the update no longer once it runs", () => {
  const drain = { version: "9.26.0", since: new Date().toISOString(), reason: "auto", blocking: [] };
  const shown = {
    waiting: controller => controller.handleSchedulerStatus({ update_drain: drain }),
    applying: controller => controller.handleUpdateAutoApply({ version: "9.26.0", phase: "applying" }),
    ready: controller => controller.handleUpdateAutoApply({ version: "9.26.0", phase: "cancelled" }),
  };
  for (const [what, show] of Object.entries(shown)) {
    const { document, options, versionUpdates } = createFixture();
    const controller = createUpdateCtaController(options);
    controller.gwtAnswered("9.25.0");
    show(controller);
    controller.connectionLost();
    // Only the connection was short of a moment.
    controller.gwtAnswered("9.25.0");
    assert.ok(document.getElementById("update-cta"), what);
    controller.connectionLost();
    controller.gwtAnswered("9.26.0");
    controller.handleSchedulerStatus({ update_drain: null });
    assert.equal(document.getElementById("update-cta"), null, what);
    assert.equal(controller.overviewModel.read().phase, "idle", what);
    assert.deepEqual(versionUpdates.at(-1), { current: "9.26.0", latest: null }, what);
  }
});

test("a gwt that came back with the old version promises no staged update, and asks gwt what happened", () => {
  const { document, controller, confirm, sent } = restartingFixture();
  confirm();
  controller.connectionLost();
  const before = sent.length;
  controller.gwtAnswered("9.25.0");
  assert.equal(document.getElementById("update-modal"), null);
  assert.equal(document.getElementById("update-cta"), null, "a restart that failed left nothing staged");
  assert.deepEqual(sent.slice(before), [{ kind: "get_update_settings" }]);
  controller.handleUpdateSettings({ last_apply_result: { outcome: "failure", to_version: "9.26.0", observed_version: "9.25.0", message: "msiexec 1603" } });
  assert.match(controller.overviewModel.read().failure.text, /expected v9\.26\.0, observed v9\.25\.0 after restart\. msiexec 1603/);
  // Only the connection was short of a moment: the restart goes on, and the new gwt ends it.
  controller.handleUpdateState({ state: "available", current: "9.25.0", latest: "9.26.0" });
  controller.connectionLost();
  controller.gwtAnswered("9.26.0");
  assert.equal(document.getElementById("update-cta"), null);
  assert.equal(controller.overviewModel.read().phase, "idle");
});

test("what gwt offers while the page waits is offered after it, except the version that runs", () => {
  for (const [running, phase] of [["9.25.0", "available"], ["9.26.0", "idle"]]) {
    const { controller, confirm } = restartingFixture();
    confirm();
    controller.connectionLost();
    controller.handleUpdateState({ state: "available", current: running, latest: "9.26.0" });
    controller.gwtAnswered(running);
    assert.equal(controller.overviewModel.read().phase, phase, running);
  }
});

test("a restart that is put off or refused leaves a way on", () => {
  const putOff = restartingFixture();
  putOff.confirm();
  putOff.document.querySelector("[data-update-modal-close]").click();
  assert.equal(putOff.document.getElementById("update-modal"), null);
  assert.equal(putOff.controller.overviewModel.read().phase, "ready");
  // The dialog was closed, and the restart came after all.
  putOff.controller.connectionLost();
  putOff.controller.gwtAnswered("9.26.0");
  assert.equal(putOff.controller.overviewModel.read().phase, "idle");

  const refused = restartingFixture();
  refused.confirm();
  refused.controller.handleUpdateApplyError({ stage: "Restart now", reason: "The helper did not start." });
  assert.equal(refused.document.getElementById("update-modal").dataset.state, "failed");
  refused.controller.connectionLost();
  refused.controller.gwtAnswered("9.25.0");
  assert.equal(refused.document.getElementById("update-modal").dataset.state, "failed", "a later reconnect keeps the reason");
});

test("a try after a failed check starts from the first step", () => {
  const { document, options } = createFixture();
  const controller = createUpdateCtaController(options);
  controller.showAvailable("9.26.0");
  document.getElementById("update-cta").click();
  controller.handleUpdateProgress({ downloaded: 400, total: 400, version: "9.26.0" });
  controller.handleUpdateApplyError({ stage: "Download asset", reason: "checksum mismatch" });
  document.querySelector("[data-update-modal-close]").click();
  document.getElementById("update-cta").click();
  assert.deepEqual(updateSteps(document), ["current", "next", "next"]);
});

test("the pages tell the update when the connection is lost and which gwt answers", () => {
  assert.match(appSource, /updateCtaController\.connectionLost\(\)/);
  assert.match(appSource, /updateCtaController\.gwtAnswered\(hub\.app_version\)/);
});

test("agents in a seat host are announced as continuing, and only real losses ask to wait", () => {
  const preview = (impact) => {
    const fixture = createFixture();
    const controller = createUpdateCtaController(fixture.options);
    controller.showReadyPending("9.26.0");
    fixture.document.getElementById("update-cta").click();
    fixture.document.querySelector("[data-update-modal-restart-now]").click();
    controller.handleUpdateRestartImpact({
      request_id: fixture.sent.at(-1).request_id, issue_numbers: [42], ...impact,
    });
    const modal = fixture.document.getElementById("update-modal");
    const primary = (name) => modal.querySelector(`[data-update-modal-${name}]`)
      .classList.contains("update-modal__btn--primary");
    return { text: modal.textContent, restart: primary("confirm-restart"), wait: primary("wait-for-idle") };
  };
  const agent = { kind: "active_pane", state: "running" };
  const claim = { kind: "pending_acquire_claim", issue_number: 42 };

  const all = preview({ blocking: [agent, agent], continuing_agents: 2 });
  assert.match(all.text, /Restart gwt\?/);
  assert.match(all.text, /The agents keep working while gwt restarts/);
  assert.doesNotMatch(all.text, /stops|interrupted/);
  assert.deepEqual([all.restart, all.wait], [true, false]);

  const some = preview({ blocking: [agent, agent], continuing_agents: 1 });
  assert.match(some.text, /1 of 2 agents keep working.*Restart now stops the others/);
  assert.deepEqual([some.restart, some.wait], [false, true]);

  const claimed = preview({ blocking: [agent, claim], continuing_agents: 1 });
  assert.match(claimed.text, /The agents keep working.*Tasks about to start and checks are interrupted/);
  assert.deepEqual([claimed.restart, claimed.wait], [false, true]);

  const none = preview({ blocking: [agent], continuing_agents: 0 });
  assert.match(none.text, /Restart now stops them\./);
  assert.deepEqual([none.restart, none.wait], [false, true]);

  const toolUpdate = { kind: "active_pane", window_id: "agent-maintenance", state: "running" };
  const updating = preview({ blocking: [agent, toolUpdate], continuing_agents: 1 });
  assert.match(updating.text, /Now: 1 agent, 1 update of an AI tool\./, "it is counted as what it is");
  assert.match(updating.text, /gwt cannot restart while an AI tool is being updated/);
  assert.deepEqual([updating.restart, updating.wait], [false, true]);
});

test("issue #5646: waiting for all agents uses the idle apply route", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showReadyPending("9.26.0");
  fixture.document.getElementById("update-cta").click();
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  controller.handleUpdateRestartImpact({
    request_id: fixture.sent.at(-1).request_id,
    blocking: [{ kind: "pending_acquire_claim", issue_number: 42 }],
    issue_numbers: [42],
  });
  fixture.document.querySelector("[data-update-modal-wait-for-idle]").click();
  assert.equal(fixture.sent.at(-1).kind, "apply_update_when_idle");
  assert.equal(fixture.document.getElementById("update-modal"), null);
  controller.handleSchedulerStatus({
    update_drain: { reason: "auto", version: "9.26.0", blocking: [], since: "2026-10-16T00:00:00Z" },
  });
  controller.handleUpdateApplyError({ stage: "Apply after agents finish", reason: "Could not save every project drain" });
  assert.equal(fixture.document.getElementById("update-modal")?.dataset.state, "failed");
  assert.match(fixture.document.getElementById("update-modal").textContent, /Could not save every project drain/);
});

test("issue #5646: zero impact still confirms and missing, cancelled or obsolete previews never restart", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showReadyPending("9.26.0");
  fixture.document.getElementById("update-cta").click();
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  const firstRequest = fixture.sent.at(-1);
  controller.handleUpdateRestartImpact({ request_id: firstRequest.request_id });
  assert.equal(fixture.document.querySelector("[data-update-modal-confirm-restart]").disabled, true);
  fixture.document.querySelector("[data-update-modal-confirm-restart]").click();
  assert.equal(fixture.sent.length, 1, "missing impact cannot submit a restart");
  fixture.document.querySelector("[data-update-modal-cancel-restart]").click();
  controller.handleUpdateRestartImpact({ request_id: firstRequest.request_id, error: "Late failure", blocking: [], issue_numbers: [] });
  controller.handleUpdateRestartImpact({ request_id: firstRequest.request_id, blocking: [], issue_numbers: [] });
  assert.equal(fixture.document.getElementById("update-modal"), null);
  fixture.document.getElementById("update-cta").click();
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  const secondRequest = fixture.sent.at(-1);
  controller.handleUpdateRestartImpact({ request_id: firstRequest.request_id, blocking: [], issue_numbers: [] });
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "restart-preview");
  controller.handleUpdateRestartImpact({ request_id: secondRequest.request_id, blocking: [], issue_numbers: [] });
  assert.equal(fixture.document.getElementById("update-modal-title").textContent, "Restart gwt?");
  assert.equal(fixture.document.querySelector("[data-update-modal-confirm-restart]").disabled, false);
  controller.handleUpdateState({ state: "available", latest: "9.27.0" });
  controller.handleUpdateRestartImpact({ request_id: secondRequest.request_id, blocking: [], issue_numbers: [] });
  assert.equal(fixture.document.getElementById("update-modal"), null);
  assert.equal(fixture.sent.some((event) => event.kind === "apply_update_restart_now"), false);
});

test("issue #5646: a failed impact request removes restart confirmation and ignores its late response", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showReadyPending("9.26.0");
  fixture.document.getElementById("update-cta").click();
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  const request = fixture.sent.at(-1);
  controller.handleUpdateRestartImpact({ request_id: request.request_id, error: "Unable to read active work", blocking: [], issue_numbers: [] });
  controller.handleUpdateRestartImpact({ request_id: request.request_id, blocking: [], issue_numbers: [] });
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "failed");
  assert.equal(fixture.document.querySelector("[data-update-modal-confirm-restart]"), null);
  assert.equal(fixture.sent.some((event) => event.kind === "apply_update_restart_now"), false);
});

test("issue #5646: app routes restart impact to the controller", () => {
  assert.match(appSource, /case "update_restart_impact":[\s\S]{0,100}updateRestartImpactModel\.update\(\(\) => event\)/);
  assert.match(appSource, /updateRestartImpactModel\.subscribe\(impact => impact, impact => \{\s*if \(impact\) updateCtaController\.handleUpdateRestartImpact\(impact\)/);
});

test("phase19: [Later] closes modal, sends apply_update_later, and morphs CTA to ready state", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.26.0", asset_path: "/x" });

  fixture.document
    .querySelector("[data-update-modal-later]")
    .click();

  assert.deepEqual(fixture.sent, [
    { kind: "apply_update_start" },
    { kind: "apply_update_later" },
  ]);
  assert.equal(fixture.document.getElementById("update-modal"), null);
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "ready");
  assert.match(cta.textContent, /Update v9.26.0 ready\s*[—-]\s*Restart now/);
  assert.ok(fixture.document.querySelector("[data-update-cta-dismiss]"));

  // Issue #4933 AC-5: periodic polls must not undo Later for this release.
  controller.handleUpdateState({ state: "available", current: "9.25.0", latest: "9.26.0" });
  assert.equal(cta.dataset.status, "ready");
  assert.equal(fixture.document.getElementById("update-modal"), null);
  controller.handleUpdateState({ state: "available", current: "9.25.0", latest: "9.27.0" });
  assert.equal(cta.dataset.status, "available");
  assert.match(cta.textContent, /v9\.27\.0/);
});

test("phase19: re-clicking CTA in ready state opens modal at ready (no re-download)", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.26.0", asset_path: "/x" });
  fixture.document.querySelector("[data-update-modal-later]").click();

  fixture.document.getElementById("update-cta").click();

  const modal = fixture.document.getElementById("update-modal");
  assert.ok(modal, "modal should reopen on re-click");
  assert.equal(modal.dataset.state, "ready");
  assert.deepEqual(fixture.sent, [
    { kind: "apply_update_start" },
    { kind: "apply_update_later" },
  ]);
});

test("phase19: dismiss in ready state hides CTA without losing pending binary", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.26.0", asset_path: "/x" });
  fixture.document.querySelector("[data-update-modal-later]").click();

  fixture.document
    .querySelector("[data-update-cta-dismiss]")
    .click();

  assert.equal(fixture.document.getElementById("update-cta"), null);
  assert.deepEqual(fixture.sent, [
    { kind: "apply_update_start" },
    { kind: "apply_update_later" },
  ]);
});

test("phase19: update_apply_error transitions modal to failed state with stage/reason/log/buttons", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();

  controller.handleUpdateApplyError({
    stage: "Download asset",
    reason: "HTTP 503",
    log_path: "/Users/x/.gwt/logs/update-2026-05-10.log",
  });

  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "failed");
  const stage = modal.querySelector("[data-update-modal-stage]");
  const reason = modal.querySelector("[data-update-modal-reason]");
  const log = modal.querySelector("[data-update-modal-log]");
  assert.match(stage.textContent, /Download asset/);
  assert.match(reason.textContent, /HTTP 503/);
  assert.match(log.textContent, /update-2026-05-10/);
  assert.ok(modal.querySelector("[data-update-modal-open-log]"));
  assert.ok(modal.querySelector("[data-update-modal-retry]"));
  assert.ok(modal.querySelector("[data-update-modal-close]"));
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "error");
  assert.match(cta.textContent, /Update failed: HTTP 503 Click to retry\./);
});

test("phase19: failed-state [Retry] resends apply_update_start and switches modal back to downloading", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateApplyError({
    stage: "Download asset",
    reason: "HTTP 503",
    log_path: "/x.log",
  });

  fixture.document
    .querySelector("[data-update-modal-retry]")
    .click();

  assert.deepEqual(fixture.sent, [
    { kind: "apply_update_start" },
    { kind: "apply_update_start" },
  ]);
  assert.equal(
    fixture.document.getElementById("update-modal").dataset.state,
    "downloading",
  );
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "applying");
  assert.equal(cta.textContent, "Applying update...");
});

test("phase19: failed-state [Open log] sends open_update_log with the log_path", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateApplyError({
    stage: "Replace binary",
    reason: "EPERM",
    log_path: "/Users/x/.gwt/logs/update-2026-05-10.log",
  });

  fixture.document
    .querySelector("[data-update-modal-open-log]")
    .click();

  assert.deepEqual(fixture.sent.slice(-1), [
    {
      kind: "open_update_log",
      log_path: "/Users/x/.gwt/logs/update-2026-05-10.log",
    },
  ]);
});

// installer-and-update FR-065 with logs-window FR-010.
test("a page with Logs shows gwt's own log instead of opening a file elsewhere", () => {
  const fixture = createFixture();
  let shown = 0;
  const controller = createUpdateCtaController({ ...fixture.options, showLog: () => { shown += 1; } });
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateApplyError({ stage: "Replace binary", reason: "EPERM", log_path: "/logs/update.log" });
  fixture.document.querySelector("[data-update-modal-open-log]").click();
  assert.equal(shown, 1);
  assert.ok(!fixture.document.querySelector("[data-update-modal-open-log]"), "the log is not behind the dialog");
  assert.equal(fixture.sent.some(message => message.kind === "open_update_log"), false);
});

test("phase19: failed-state [Close] closes modal and returns CTA to available", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.26.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateApplyError({
    stage: "Download asset",
    reason: "HTTP 503",
    log_path: "/x.log",
  });

  fixture.document
    .querySelector("[data-update-modal-close]")
    .click();

  assert.equal(fixture.document.getElementById("update-modal"), null);
  assert.equal(
    fixture.document.getElementById("update-cta").dataset.status,
    "available",
  );
});

test("phase19: update_apply_pending_persisted morphs CTA directly to ready state (next-launch path)", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);

  controller.handleUpdateApplyPendingPersisted({ version: "9.26.0" });

  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "ready");
  assert.match(cta.textContent, /Update v9.26.0 ready\s*[—-]\s*Restart now/);
  assert.ok(fixture.document.querySelector("[data-update-cta-dismiss]"));
});

// SPEC-2041 Phase 19 (FR-064 follow-up, CodeRabbit review on PR #2635):
// Later -> commit_update_later_pending can detect that the manifest persisted
// by ApplyUpdateStart's worker thread vanished (external cleanup, disk-full
// race). In that case backend emits update_apply_error AFTER the CTA has
// already morphed to "ready". The frontend must surface the failure modal
// even though status === "ready" so the user is not silently misled.
test("phase19: update_apply_error in ready state re-opens failed modal", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);

  // Simulate the post-Later state that the next-launch path lands in.
  controller.handleUpdateApplyPendingPersisted({ version: "9.26.0" });
  const ctaBefore = fixture.document.getElementById("update-cta");
  assert.equal(ctaBefore.dataset.status, "ready");

  // Backend reports the persisted manifest is gone.
  controller.handleUpdateApplyError({
    stage: "Persist pending",
    reason: "Pending update manifest is missing; download did not persist.",
    log_path: "/Users/x/.gwt/logs/update-2026-05-10.log",
  });

  const modal = fixture.document.getElementById("update-modal");
  assert.ok(modal, "modal must reopen so the failure is visible");
  assert.equal(modal.dataset.state, "failed");
  assert.match(
    modal.querySelector("[data-update-modal-stage]").textContent,
    /Persist pending/,
  );
  assert.match(
    modal.querySelector("[data-update-modal-reason]").textContent,
    /manifest is missing/,
  );

  const cta = fixture.document.getElementById("update-cta");
  assert.equal(
    cta.dataset.status,
    "error",
    "CTA mirrors the failed modal instead of leaving a stale applying message",
  );
  assert.match(cta.textContent, /Update failed: Pending update manifest is missing/);
});

test("phase19: controller exposes the Phase 19 event handlers required by app.js wiring", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);

  assert.equal(typeof controller.handleUpdateProgress, "function");
  assert.equal(typeof controller.handleUpdateReady, "function");
  assert.equal(typeof controller.handleUpdateApplyError, "function");
  assert.equal(typeof controller.handleUpdateApplyPendingPersisted, "function");
  // Issue #3906 AC-12: the drain state arrives on issue_monitor_status.
  assert.equal(typeof controller.handleSchedulerStatus, "function");
  assert.match(
    appSource,
    /schedulerModel\.subscribe\(model => model\.status, status =>\s*updateCtaController\.handleSchedulerStatus\(status\)\)/,
    "update CTA must subscribe independently to the committed Issues status",
  );
});

// Issue #3906 AC-12 — drain-and-apply: while Issues holds new
// launches for a staged update, the CTA says what it is waiting for.
test("issue #3906: update_drain in issue_monitor_status renders the draining CTA with blockers and minutes", () => {
  const fixture = createFixture({ now: () => Date.parse("2026-09-06T12:47:30Z") });
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateApplyPendingPersisted({ version: "9.91.0" });

  controller.handleSchedulerStatus({
    update_drain: {
      version: "9.91.0",
      since: "2026-09-06T12:35:00Z",
      reason: "auto",
      blocking: [
        { kind: "active_pane", window_id: "w1", label: "work/issue-1", state: "running" },
        { kind: "pending_acquire_claim", issue_number: 42 },
      ],
    },
  });

  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "draining");
  assert.equal(cta.className, "update-cta is-draining");
  assert.equal(cta.textContent, "Update v9.91.0 pending — draining 2 agents (12 min)");
  // Issue #4376 AC-5: the title carries the blockers and the exits.
  assert.match(cta.title, /^Update v9\.91\.0 pending — draining 2 agents \(12 min\)\. Waiting for: /);
  assert.equal(cta.disabled, false, "draining is informational; the user may still act");
  assert.ok(fixture.document.querySelector("[data-update-cta-dismiss]"));

  // Pre-#3906 daemons omit `blocking`; the count degrades to 0 instead of NaN.
  // An operator drain carries the running version, so it is named as manual.
  controller.handleSchedulerStatus({
    update_drain: { version: "9.91.0", since: "2026-09-06T12:47:00Z", reason: "manual" },
  });
  assert.equal(
    fixture.document.getElementById("update-cta").textContent,
    "Manual update drain — draining 0 agents (0 min)",
  );
});

test("issue #3906: clearing update_drain returns the CTA to the staged (ready) state", () => {
  const fixture = createFixture({ now: () => Date.parse("2026-09-06T12:47:30Z") });
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateApplyPendingPersisted({ version: "9.91.0" });
  controller.handleSchedulerStatus({
    update_drain: { version: "9.91.0", since: "2026-09-06T12:35:00Z", reason: "auto", blocking: [] },
  });
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "draining");

  controller.handleSchedulerStatus({ enabled: true, state: "idle" });
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "ready");
  assert.equal(cta.textContent, "Update v9.91.0 ready — Restart now");

  // A status without a drain never conjures a CTA on its own.
  const quiet = createFixture();
  const quietController = createUpdateCtaController(quiet.options);
  quietController.handleSchedulerStatus({ enabled: true, state: "idle" });
  assert.equal(quiet.document.getElementById("update-cta"), null);
});

test("issue #3906: a dismissed draining CTA stays dismissed for that version across status ticks", () => {
  const fixture = createFixture({ now: () => Date.parse("2026-09-06T12:47:30Z") });
  const controller = createUpdateCtaController(fixture.options);
  const drain = {
    update_drain: { version: "9.91.0", since: "2026-09-06T12:35:00Z", reason: "auto", blocking: [] },
  };
  controller.handleSchedulerStatus(drain);
  fixture.document.querySelector("[data-update-cta-dismiss]").click();
  assert.equal(fixture.document.getElementById("update-cta"), null);

  controller.handleSchedulerStatus(drain);
  assert.equal(fixture.document.getElementById("update-cta"), null, "same version stays dismissed");

  controller.handleSchedulerStatus({
    update_drain: { version: "9.92.0", since: "2026-09-06T12:40:00Z", reason: "auto", blocking: [] },
  });
  assert.equal(
    fixture.document.getElementById("update-cta").textContent,
    "Update v9.92.0 pending — draining 0 agents (7 min)",
  );
});

test("issue #3906: .update-cta.is-draining is styled with Operator state tokens", () => {
  const rule = cssRule(".update-cta.is-draining");
  assert.match(rule, /var\(--color-state-needs-input/);
  assert.doesNotMatch(rule, /#[0-9a-f]{3,8}\b|rgba?\(/i, "no raw colors");
});

// Issue #4076 AC-2 (the 2026-09-07 01:52Z incident): the only sender of
// `apply_update_restart_now` is the ready modal's button. When the drain is
// raised right after the download (autonomous auto-apply), that modal must
// give way to the draining CTA instead of inviting an immediate restart.
test("issue #4076: an auto drain arriving on the ready modal closes it and shows the draining CTA", () => {
  const fixture = createFixture({ now: () => Date.parse("2026-09-07T01:52:00Z") });
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.91.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.91.0", asset_path: "/x" });
  assert.equal(fixture.document.getElementById("update-modal").dataset.state, "ready");

  controller.handleSchedulerStatus({
    autonomous_mode: true,
    update_drain: { version: "9.91.0", since: "2026-09-07T01:51:57Z", reason: "auto", blocking: [] },
  });
  assert.equal(fixture.document.getElementById("update-modal") === null, true, "the ready modal is gone");
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "draining");
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }], "nothing restarts by itself");

  // A drain that arrives while the download is still running leaves the
  // downloading modal alone; the ready transition then drains as above.
  const downloading = createFixture();
  const downloadingController = createUpdateCtaController(downloading.options);
  downloadingController.showAvailable("9.91.0");
  downloading.document.getElementById("update-cta").click();
  downloadingController.handleSchedulerStatus({
    update_drain: { version: "9.91.0", since: "2026-09-07T01:51:57Z", reason: "auto", blocking: [] },
  });
  assert.equal(downloading.document.getElementById("update-modal").dataset.state, "downloading");
});

// Issue #3906 AC-13: "Apply now anyway" is the user's explicit override of
// the drain and rides the same graceful route as Restart now.
test("issue #3906: clicking the draining CTA offers Apply now anyway through apply_update_restart_now", () => {
  const fixture = createFixture({ now: () => Date.parse("2026-09-07T02:00:00Z") });
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateApplyPendingPersisted({ version: "9.91.0" });
  controller.handleSchedulerStatus({
    update_drain: {
      version: "9.91.0",
      since: "2026-09-07T01:51:57Z",
      reason: "auto",
      blocking: [{ kind: "active_pane", window_id: "w1", label: "work/issue-1", state: "running" }],
    },
  });
  fixture.document.getElementById("update-cta").click();
  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "ready");
  const anyway = modal.querySelector("[data-update-modal-restart-now]");
  assert.equal(anyway.textContent, "Apply now anyway");
  assert.match(modal.textContent, /gwt starts no new tasks/);
  anyway.click();
  assert.equal(fixture.sent.at(-1).kind, "get_update_restart_impact");
  controller.handleUpdateRestartImpact({ request_id: fixture.sent.at(-1).request_id, blocking: [], issue_numbers: [] });
  fixture.document.querySelector("[data-update-modal-confirm-restart]").click();
  assert.equal(fixture.sent.at(-1).kind, "apply_update_restart_now");
});

// Issue #4376 AC-5 / AC-6: a manual Update click that is waiting for agents
// must read, from the CTA alone, that it is waiting, what it is waiting for
// (the blocking agents and their Issues) and how to stop waiting. The
// draining modal lists the blockers and offers Stop waiting, which releases
// the drain through the existing cancel_update_auto_apply control.
test("issue #4376: the draining CTA names its blockers and the modal offers Stop waiting", () => {
  const fixture = createFixture({ now: () => Date.parse("2026-09-15T00:12:00Z") });
  const controller = createUpdateCtaController(fixture.options);
  controller.showAvailable("9.99.0");
  fixture.document.getElementById("update-cta").click();
  controller.handleUpdateReady({ version: "9.99.0", asset_path: "/x" });
  controller.handleSchedulerStatus({
    update_drain: {
      version: "9.99.0",
      since: "2026-09-15T00:00:00Z",
      reason: "auto",
      blocking: [
        { kind: "active_pane", window_id: "w1", label: "work/issue-4376", state: "running" },
        { kind: "pending_acquire_claim", issue_number: 42 },
      ],
    },
  });
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "draining");
  assert.equal(cta.textContent, "Update v9.99.0 pending — draining 2 agents (12 min)");
  assert.equal(
    cta.title,
    "Update v9.99.0 pending — draining 2 agents (12 min). Waiting for: work/issue-4376 (running), task #42, which is about to start. New launches are held; agents are never stopped. Click to apply now anyway or stop waiting.",
  );

  cta.click();
  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "ready");
  assert.equal(modal.dataset.variant, "anyway");
  assert.deepEqual([...modal.querySelectorAll(".update-modal__waiting li")].map(row => [...row.children].map(part => part.textContent)),
    [["work/issue-4376", "Running"], ["Task #42", "Starting"]]);
  assert.equal(modal.querySelector("[data-update-modal-later]"), null, "Later is not offered while draining");
  const stopWaiting = modal.querySelector("[data-update-modal-stop-waiting]");
  assert.equal(stopWaiting.textContent, "Stop waiting");
  assert.equal(modal.querySelector("[data-update-modal-restart-now]").textContent, "Apply now anyway");

  stopWaiting.click();
  assert.deepEqual(fixture.sent, [{ kind: "apply_update_start" }, { kind: "cancel_update_auto_apply" }]);
  assert.equal(fixture.document.getElementById("update-modal"), null, "the modal closes");
  assert.equal(fixture.document.getElementById("update-cta").textContent, "Stopping the wait…");

  controller.handleUpdateAutoApply({ version: "9.99.0", phase: "cancelled" });
  assert.equal(fixture.document.getElementById("update-cta").dataset.status, "ready");
  assert.equal(fixture.document.getElementById("update-cta").textContent, "Update v9.99.0 ready — Restart now");
});

test("the countdown ends with the project that showed it, and is not drawn over the next one", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] });
  const fixture = createFixture(), project = new AbortController();
  const controller = createUpdateCtaController({ ...fixture.options, signal: project.signal });
  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "scheduled", grace_secs: 60 });
  assert.match(fixture.document.getElementById("update-cta").textContent, /applies in 60 s/);
  project.abort();
  fixture.document.getElementById("update-cta").parentElement.remove();
  t.mock.timers.tick(5000);
  assert.equal(fixture.document.querySelector("[data-update-cta-cancel]"), null, "nobody hears this Cancel any more");
});

test("issue #7250: scheduled auto-apply shows a countdown and a dedicated cancel button", (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] });
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateApplyPendingPersisted({ version: "9.91.0" });
  controller.handleSchedulerStatus({
    update_drain: { version: "9.91.0", since: "2026-09-07T01:51:57Z", reason: "auto", blocking: [] },
  });

  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "scheduled", grace_secs: 60 });
  let cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "scheduled");
  assert.equal(cta.className, "update-cta is-scheduled");
  assert.equal(cta.textContent, "Update v9.91.0 applies in 60 s");
  const cancel = fixture.document.querySelector("[data-update-cta-cancel]");
  assert.equal(cancel.tagName, "BUTTON");
  assert.equal(cancel.textContent, "Cancel automatic update");
  assert.equal(cta.contains(cancel), false);
  assert.equal(fixture.document.getElementById("update-modal") === null, true);

  cta.click();
  assert.deepEqual(fixture.sent, []);
  t.mock.timers.tick(17000);
  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "scheduled", grace_secs: 60 });
  assert.equal(cta.textContent, "Update v9.91.0 applies in 43 s");
  cancel.click();
  cancel.click();
  assert.deepEqual(fixture.sent, [{ kind: "cancel_update_auto_apply" }]);
  t.mock.timers.tick(1000);
  assert.equal(fixture.document.getElementById("update-cta").textContent, "Cancelling automatic update…");

  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "cancelled" });
  cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "ready");
  assert.equal(cta.textContent, "Update v9.91.0 ready — Restart now");
  assert.equal(fixture.document.querySelector("[data-update-cta-cancel]"), null);

  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "scheduled", grace_secs: 60 });
  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "postponed" });
  cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "draining");
  assert.equal(cta.textContent, "Update v9.91.0 pending — waiting until nothing is running");

  controller.handleUpdateAutoApply({ version: "9.91.0", phase: "applying" });
  cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "applying");
  assert.equal(cta.textContent, "Applying update v9.91.0…");
  assert.equal(cta.disabled, true);

  assert.match(cssRule(".update-cta.is-scheduled"), /var\(--color-state-needs-input\)/);
  assert.match(cssRule(".update-cta__cancel"), /var\(--color-text\)/);
  assert.match(
    appSource,
    /case "update_auto_apply":[\s\S]{0,200}applyUpdateAutoApply\(/,
    "app.js must hand update_auto_apply to the update CTA controller",
  );
});

test("issue #5343: elevation_required keeps the staged update manual and explains why", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateApplyPendingPersisted({ version: "9.106.0" });
  controller.handleUpdateAutoApply({ version: "9.106.0", phase: "scheduled", grace_secs: 60 });

  controller.handleUpdateAutoApply({ version: "9.106.0", phase: "elevation_required" });
  controller.handleUpdateState({ state: "available", current: "9.105.0", latest: "9.106.0" });
  controller.handleSchedulerStatus({ enabled: true, state: "idle" });

  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.dataset.status, "ready");
  assert.match(cta.textContent, /Update v9\.106\.0 ready/);
  assert.match(cta.textContent, /Administrator privileges required/);
  assert.match(cta.textContent, /Restart now/);
  assert.equal(cta.title, cta.textContent);
  assert.equal(cta.getAttribute("aria-label"), cta.textContent);
  assert.equal(cta.disabled, false);
  assert.equal(fixture.document.getElementById("update-modal"), null);
  assert.deepEqual(fixture.sent, []);

  cta.click();
  const modal = fixture.document.getElementById("update-modal");
  assert.equal(modal.dataset.state, "ready");
  assert.equal(modal.dataset.version, "9.106.0");
  assert.deepEqual(fixture.sent, []);
  modal.querySelector("[data-update-modal-later]").click();
  assert.equal(fixture.document.getElementById("update-modal"), null);
  assert.equal(cta.dataset.status, "ready");
  assert.match(cta.textContent, /Administrator privileges required/);

  controller.handleUpdateApplyPendingPersisted({ version: "9.106.0" });
  assert.match(cta.textContent, /Administrator privileges required/);
  assert.equal(cta.title, cta.textContent);
  assert.equal(cta.getAttribute("aria-label"), cta.textContent);
  cta.click();
  fixture.document.querySelector("[data-update-modal-restart-now]").click();
  assert.equal(fixture.sent.at(-1).kind, "get_update_restart_impact");
  controller.handleUpdateRestartImpact({ request_id: fixture.sent.at(-1).request_id, blocking: [], issue_numbers: [] });
  fixture.document.querySelector("[data-update-modal-confirm-restart]").click();
  assert.equal(fixture.sent.at(-1).kind, "apply_update_restart_now");
});

test("issue #5343: a different ready target clears the administrator reason", () => {
  const fixture = createFixture();
  const controller = createUpdateCtaController(fixture.options);
  controller.handleUpdateAutoApply({ version: "9.106.0", phase: "elevation_required" });

  // cancelled assigns pendingVersion before asking showReadyPending to render.
  controller.handleUpdateAutoApply({ version: "9.107.0", phase: "cancelled" });
  const cta = fixture.document.getElementById("update-cta");
  assert.equal(cta.textContent, "Update v9.107.0 ready — Restart now");
  controller.handleUpdateApplyPendingPersisted({ version: "9.106.0" });
  assert.equal(cta.textContent, "Update v9.106.0 ready — Restart now");
});

// Issue #7248 AC-1: every stage the backend can attach to update_apply_error.
test("issue #7248: the failure stage inventory covers every backend update_apply_error stage", () => {
  const emitted = new Set();
  const patterns = [
    /update_download_failure\(\s*"([^"]+)"/g,
    /update_apply_error_failed\(\s*"([^"]+)"/g,
    /UpdateApplyError \{[^}]*?stage: Some\("([^"]+)"/gs,
    /spawn_update_apply_resolution\([^;]*?"([^"]+)",\s*"[a-z_]+",?\s*\)/gs,
  ];
  for (const source of backendUpdateSources) {
    for (const pattern of patterns) {
      for (const match of source.matchAll(pattern)) emitted.add(match[1]);
    }
  }
  assert.ok(emitted.size >= 8, `expected the backend stage scan to find stages, got ${[...emitted]}`);
  for (const stage of emitted) {
    assert.ok(UPDATE_APPLY_FAILURE_STAGES.includes(stage), `stage "${stage}" is missing from UPDATE_APPLY_FAILURE_STAGES`);
  }
  assert.ok(UPDATE_APPLY_FAILURE_STAGES.includes(null), "message-only failures carry no stage");
});

// Issue #7248 AC-3: each stage has a stable notification row with the log route.
test("issue #7248: every failure stage maps to a keyed notification notice with reason and log", () => {
  const keys = new Set();
  for (const stage of UPDATE_APPLY_FAILURE_STAGES) {
    const payload = { stage, reason: `reason for ${stage}`, log_path: "/home/.gwt/logs/update.log" };
    const notice = updateApplyFailureNotice(payload);
    assert.equal(notice.key, `update-apply-error:${stage || "unknown"}`);
    keys.add(notice.key);
    assert.equal(notice.title, stage ? `Update failed: ${stage}` : "Update failed");
    assert.equal(notice.message, `reason for ${stage}`);
    assert.match(notice.details, /Log: \/home\/\.gwt\/logs\/update\.log/);
  }
  assert.equal(keys.size, UPDATE_APPLY_FAILURE_STAGES.length, "stages never share a row");
  assert.equal(updateApplyFailureNotice({ message: "legacy" }).message, "legacy");
  assert.equal(updateApplyFailureNotice(null), null);
});

test("issue #7248: a settled apply failure names expected and observed versions", () => {
  const notice = updateApplyResultNotice({
    outcome: "failure", from_version: "1.0.0", to_version: "1.1.0", observed_version: "1.0.0",
    attempt: 2, recorded_at: "2026-11-11T00:00:00Z", message: "mismatch",
  });
  assert.equal(notice.key, "update-apply-result:2026-11-11T00:00:00Z");
  assert.equal(notice.title, "Update failed: v1.0.0 → v1.1.0");
  assert.match(notice.message, /expected v1\.1\.0, observed v1\.0\.0/);
  assert.match(notice.details, /mismatch/);
  assert.equal(updateApplyResultNotice({ outcome: "success", to_version: "1.1.0" }), null);
  assert.equal(updateApplyResultNotice(null), null);
});

test("issue #7248: app.js records every apply failure outside the CTA status gate", () => {
  const block = appSource.match(/case "update_apply_error":[\s\S]*?break;/)?.[0];
  assert.ok(block);
  assert.match(block, /updateApplyFailureModel\.update\(\(\) => failure\)/);
  assert.match(block, /applyUpdateApplyError\(failure\)/);
  const failureSink = appSource.match(/updateApplyFailureModel\.subscribe\([\s\S]*?\n      \}\);/)?.[0];
  assert.match(failureSink, /notificationCenter\.recordError\(\{ category: "info", target: SETTINGS_SCREEN, \.\.\.updateApplyFailureNotice\(failure\) \}\)/);
  assert.match(failureSink, /applyUpdateApplyFailure\(failure\)/);
  assert.doesNotMatch(failureSink, /status/, "the history sink never reads the CTA status");
  const resultSink = appSource.match(/updateApplyResultModel\.subscribe\([\s\S]*?\n      \}\);/)?.[0];
  assert.match(resultSink, /recordUpdateFailureNotice\(updateApplyResultNotice\(result\)\)/);
  assert.match(appSource, /updateApplyResultModel\.update\(\(\) => event\.previous_failure \?\? null\)/);
  const settings = appSource.match(/case "update_settings":[\s\S]*?break;/)?.[0];
  assert.match(settings, /updateApplyResultModel\.update\(\(\) => event\.status\?\.last_apply_result \?\? null\)/);
});

test("React update CTA keeps the action through ready and applying transitions", async () => {
  const { mountIsland } = await import("../react/islands.js");
  const { document, window } = parseHTML("<html><body><div></div></body></html>");
  globalThis.window = window;
  const shell = document.querySelector("div");
  const calls = [];
  const actions = { onApply: () => calls.push("apply"), onDismiss: () => calls.push("dismiss") };
  const island = mountIsland("update-cta", shell, { ...actions, status: "available", text: "Update available" });
  try {
    const button = shell.querySelector("#update-cta");
    assert.ok(button);
    island.update({ ...actions, status: "ready", text: "Restart now" });
    assert.equal(shell.querySelector("#update-cta"), button);
    assert.equal(button.getAttribute("aria-label"), "Restart now");
    button.dispatchEvent(new window.Event("click", { bubbles: true }));
    assert.deepEqual(calls, ["apply"]);
    island.update({ ...actions, status: "applying", text: "Applying update..." });
    assert.equal(shell.querySelector("#update-cta"), button);
    assert.equal(button.disabled, true);
    assert.equal(shell.querySelector("[data-update-cta-dismiss]"), null);
  } finally {
    island.unmount();
  }
  assert.equal(shell.childElementCount, 0);
});
