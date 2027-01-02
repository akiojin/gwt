// SPEC-2041 Phase 19 — Post-click modal & restart UX (FR-052..066).
//
// Update state and host commands stay here. React owns the check, CTA and dialog.
import {
  createIslandContainer, ensureUpdateShell, focusWithoutScroll, mountIsland,
  removeIslandContainer, removeLegacyUpdateSurfaces, setUpdateDetailVisibility,
} from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

// Issue #7248 AC-1: every stage the backend attaches to `update_apply_error`
// (`null` is the stage-less legacy message). The CTA modal only opens for
// the flow it is showing, so app.js records each of these in the
// notification center and Settings status whatever the CTA status is.
export const UPDATE_APPLY_FAILURE_STAGES = Object.freeze([
  "Update check",
  "Resolve release",
  "Replace staged update",
  "Download asset",
  "Persist pending",
  "Cancel download",
  "Apply update",
  "Restart now",
  "Apply after agents finish",
  null,
]);

// What an agent that holds an update back does now.
const BLOCKER_STATES = {
  running: say`running`, starting: say`starting`, idle: say`idle`, waiting: say`waiting`, stopped: say`stopped`, error: say`error`, interrupted: say`interrupted`,
};

function updateFailureReason(payload) {
  return said(payload?.reason || payload?.message) || say`Unknown reason`;
}

/** Notification-center row for one `update_apply_error` event. */
export function updateApplyFailureNotice(payload) {
  if (!payload) return null;
  const stage = payload.stage || null;
  return {
    key: `update-apply-error:${stage || "unknown"}`,
    title: stage ? say`Update failed: ${said(stage)}` : say`Update failed`,
    message: updateFailureReason(payload),
    details: payload.log_path ? say`Log: ${payload.log_path}` : say`Log: ~/.gwt/logs (update log)`,
  };
}

/** Notification-center row for a settled apply that failed after restart. */
export function updateApplyResultNotice(result) {
  if (result?.outcome !== "failure") return null;
  return {
    key: `update-apply-result:${result.recorded_at}`,
    title: say`Update failed: v${result.from_version} → v${result.to_version}`,
    message: say`After restart: expected v${result.to_version}, observed v${result.observed_version}.`,
    details: [said(result.message), say`Recorded ${result.recorded_at}`, say`Log: ~/.gwt/logs (update log)`]
      .filter(Boolean).join("\n"),
  };
}

const TOLD_KEY = "gwt:update-told";
const TELL_WITHIN_MS = 24 * 60 * 60 * 1000;

/** Notification-center row for an update that worked. This browser is told once,
 * and not about one of long ago. */
export function updateDoneNotice(result, { storage, now = Date.now() }) {
  if (!result || result.outcome === "failure" || !(now - Date.parse(result.recorded_at) < TELL_WITHIN_MS)) return null;
  try {
    if (storage.getItem(TOLD_KEY) === result.recorded_at) return null;
    storage.setItem(TOLD_KEY, result.recorded_at);
  } catch {
    // Without a storage it would be told on every page.
    return null;
  }
  return {
    key: `update-apply-result:${result.recorded_at}`,
    title: say`gwt was updated to v${result.to_version}`,
    message: say`What changed is under gwt updates.`,
  };
}

/** What a manual check found, for the header menu and Settings > General. */
export function updateCheckLabel(payload) {
  if (payload?.checking) return say`Checking…`;
  const result = payload?.result;
  switch (result?.state) {
    case "available": {
      const label = say`Update available: v${result.latest}`;
      if (payload.offer_update === false) return say`${label} — Check again after the current download finishes.`;
      return result.asset_url ? label : say`${label} — No applicable asset for this platform.`;
    }
    case "failed":
      return result.retry_at ? say`Check failed: ${said(result.message)} — Retry after ${result.retry_at}` : say`Check failed: ${said(result.message)}`;
    case "up_to_date":
      return say`Up to date`;
    default:
      return "";
  }
}

export function createUpdateCtaController({
  document,
  // Ends when another project takes over the page.
  signal,
  send,
  setVersionState = () => {},
  // SPEC #2780 — when present, the "View release notes" button in the
  // ready/failed modal calls this with the latest version, letting the
  // user inspect the changelog before committing to a restart.
  openReleaseNotes = null,
  // Called when the backend staged, put off or discarded a release, so an
  // open updates screen can read the staged release again.
  onStagedChange = () => {},
  // False where the page marks an update in another place.
  showNotice = true,
  // Shows gwt's own log. Without one, the file opens where gwt runs.
  showLog = null,
  // The task in one window of any open project, or the one with this number, as
  // the navigation lists it.
  findTask = () => null,
  ownProject = () => null,
  // The page is on a phone: gwt's computer is somewhere else.
  phone = false,
  // Opens what an update waits for.
  openTask = () => {},
  // Injectable clock for the drain and auto-apply countdown.
  now = () => Date.now(),
  scheduleFrame,
}) {
  let modalView = null;
  let modalHost = null;
  let modalIsland = null;
  let latestVersion = null;
  let pendingVersion = null;
  let cancelledDownloadVersion = null;
  let waitingForDownloadCancel = false;
  let pendingReadyReason = null;
  let status = "idle";
  // What the dismissed CTA was showing: the updates screen keeps offering it.
  let dismissedStatus = null;
  let autoApplyTimer;
  // The countdown draws by itself: it must not go on over the project that came after.
  signal?.addEventListener("abort", () => clearTimeout(autoApplyTimer));
  // SPEC release-notes-window FR-028: the updates screen reads this one
  // state and calls the same handlers as the CTA; it keeps none of its own.
  let checkedAt = null;
  let noAsset = null;
  const settingsModel = createUiStateStore(null);
  settingsModel.subscribe(value => value, settings => { if (settings) publishOverview(); });
  const stagedRevisionModel = createUiStateStore(0);
  stagedRevisionModel.subscribe(value => value, revision => { if (revision) onStagedChange(); });
  // The last failed attempt stays readable after its dialog closes, until
  // the next attempt starts (FR-031).
  let lastError = null;
  // The release to put off as soon as its download is staged (FR-030).
  let nextStartVersion = null;
  const overviewModel = createUiStateStore({ phase: "idle" }, { scheduleFrame });
  const availabilityModel = createUiStateStore(null);
  availabilityModel.subscribe(value => value, available => {
    if (available) renderUpdateState(available);
  });
  const downloadStatusModel = createUiStateStore(null);
  downloadStatusModel.subscribe(value => value, download => {
    if (download) renderUpdateDownloadStatus(download);
  });
  const autoApplyModel = createUiStateStore(null);
  autoApplyModel.subscribe(value => value, autoApply => {
    if (autoApply) renderUpdateAutoApply(autoApply);
  });
  const stagedModel = createUiStateStore(null);
  stagedModel.subscribe(value => value, staged => {
    if (!staged) return;
    pendingVersion = staged.version;
    if (staged.phase === "persisted") {
      showReadyPending(staged.version);
    } else if (nextStartVersion === staged.version) {
      nextStartVersion = null;
      onApplyLater();
    } else if (status === "applying") {
      renderModalReady(staged.version);
    }
  });
  const progressModel = createUiStateStore(null, { scheduleFrame });
  progressModel.subscribeFrame(value => value, progress => {
    if (progress && modalView?.state === "downloading") {
      paintModal({ ...modalView, progress });
    }
  });
  const errorModel = createUiStateStore(null);
  errorModel.subscribe(value => value, error => {
    if (!error) return;
    nextStartVersion = null;
    restarting = null;
    // What was complete and failed its check is not checked again on the next try.
    progressModel.update(progress => progress && progress.downloaded >= progress.total ? null : progress);
    lastError = {
      stage: error.stage || "", reason: updateFailureDetail(error), logPath: error.log_path || "",
    };
    showError(updateFailureDetail(error));
    renderModalFailed(error);
  });
  // Issue #3906 AC-12: the version whose draining CTA the user dismissed, so
  // the periodic issue_monitor_status ticks do not resurrect it.
  let dismissedDrainVersion = null;
  // Issue #4376 AC-5: what the drain is waiting for, as last reported by
  // issue_monitor_status, so the CTA title and the draining modal can name it.
  let drainBlockers = [];
  let lastDrain = null;
  let cancelScheduled = null;
  let restartPreview = null;
  let restartRequestSequence = 0;
  // What a restart would stop now, for the updates screen (FR-040 of
  // release-notes-window), and the question that is not answered yet.
  let impact = null;
  let impactRequest = null;
  // The restart that was confirmed on this page, until the new gwt answers. It
  // outlives its dialog, which can be closed.
  let restarting = null;
  // The version that answered last.
  let lastRunning = null;
  let modalReturnFocus = null;
  const checkHost = document.getElementById("update-check");
  const detail = document.getElementById("update-check-detail");
  let checkView = { detail, checking: false, state: "idle", label: "", onCheck, onRetry };
  const checkIsland = checkHost && mountIsland("manual-update-check", checkHost, checkView);

  function updateCheckView(changes) {
    checkView = { ...checkView, ...changes };
    setUpdateDetailVisibility(detail, Boolean(checkView.reason || checkView.failure));
    checkIsland?.update(checkView);
    publishOverview();
  }

  function publishOverview(patch = {}) {
    const phase = status === "dismissed" ? dismissedStatus : status;
    const settings = settingsModel.read();
    overviewModel.update(() => ({
      phase: phase || "idle",
      version: pendingVersion || latestVersion,
      checking: checkView.checking,
      check: { state: checkView.state, reason: checkView.reason || "" },
      failure: lastFailure(settings),
      error: lastError,
      readyReason: phase === "ready" ? pendingReadyReason?.reason || "" : "",
      checkedAt,
      noAsset,
      autoUpdate: settings ? Boolean(settings.auto_apply_updates_effective) : null,
      staged: settings?.staged_update || null,
      awaitingOsRestart: settings?.awaiting_os_restart || null,
      nightOnly: settings?.update_hours === "night",
      history: settings?.history || [],
      impact,
      waiting: phase === "draining" ? waitingForText() : "",
      waitingFor: phase === "draining" ? waitingRows() : [],
      remainingSeconds: null,
      cancelling: false,
      ...patch,
    }));
  }

  // The preference and the staged release, as the backend last answered.
  function handleUpdateSettings(next) {
    if (next) settingsModel.update(() => next);
  }

  // A settled apply that did not take effect, checked for in this page or
  // reported by the backend's status.
  function lastFailure(settings) {
    const result = settings?.last_apply_result;
    const text = checkView.failure
      || (result?.outcome === "failure" && result.to_version !== result.observed_version
        ? say`Previous update failed: expected v${result.to_version}, observed v${result.observed_version} after restart.` : "");
    return {
      text: [text, text && said(result?.message)].filter(Boolean).join(" "),
      canRetry: Boolean(checkView.canRetry),
      installUrl: checkView.installUrl || "https://github.com/akiojin/gwt/releases/latest",
    };
  }

  function readUpdateSettings() {
    send({ kind: "get_update_settings" });
  }

  function setAutoUpdate(enabled) {
    send({ kind: "set_auto_apply_updates", enabled });
  }

  // FR-029: the same confirmed path as the CTA, also after it was dismissed.
  function onUpdateNow() {
    if (status === "dismissed") status = dismissedStatus;
    handleClick();
  }

  // FR-030: stage the release if needed, then put it off without inviting a
  // restart. The backend decides whether the next launch will apply it.
  function onUpdateNextStart() {
    if (status === "dismissed") status = dismissedStatus;
    if (["applying", "scheduled", "draining"].includes(status)) return;
    if (status === "ready" && pendingVersion) {
      onApplyLater();
      return;
    }
    nextStartVersion = latestVersion;
    handleClick();
  }

  // Discard the staged release. Nothing is reported as cancelled until the
  // backend's own status says so.
  function onDiscardStaged() {
    const version = settingsModel.read()?.staged_update?.version || pendingVersion;
    if (version) send({ kind: "cancel_update_download", version });
  }

  function onCheck() {
    if (checkView.checking) return;
    handleUpdateCheckResult({ checking: true });
    send({ kind: "check_for_updates" });
  }

  function onRetry() {
    if (checkView.checking || !checkView.canRetry || status === "scheduled") return;
    handleClick();
  }

  function recordCheck(result) {
    checkedAt = result?.checked_at || result?.failed_at || checkedAt;
    if (result?.state === "available") {
      noAsset = result.asset_url ? null : { version: result.latest, url: result.release_url };
    } else if (result?.state === "up_to_date") {
      noAsset = null;
    }
  }

  function retractIdleManualOffer() {
    if (status !== "available") return;
    latestVersion = null;
    pendingVersion = null;
    pendingReadyReason = null;
    availabilityModel.update(() => null);
    removeShell();
    status = "idle";
    setVersionState(null, null);
    announceUpdateDismissed();
  }

  function handleUpdateCheckResult(payload) {
    if (!payload) return;
    const checking = Boolean(payload.checking);
    const result = payload.result;
    if (!checking) recordCheck(result);
    const offerUpdate = payload.offer_update !== false;
    // Keep the previous details visible while a new check is pending.
    if (checking) {
      updateCheckView({ checking, label: updateCheckLabel(payload), state: "checking" });
      return;
    }
    const installed = !offerUpdate && settingsModel.read()?.awaiting_os_restart;
    const label = installed ? say`v${installed} is installed. Restart Windows to start using it.` : updateCheckLabel(payload);
    if (result?.state === "available" && offerUpdate) {
      if (!result.asset_url) {
        retractIdleManualOffer();
      } else {
        const sameActiveTarget = (pendingVersion || latestVersion) === result.latest
          && ["applying", "ready", "draining", "scheduled"].includes(status);
        if (!sameActiveTarget) handleUpdateState(result);
      }
    } else if (result?.state === "up_to_date" && offerUpdate) {
      retractIdleManualOffer();
    }
    const failure = payload.previous_failure;
    const mismatch = failure?.outcome === "failure"
      && failure.to_version !== failure.observed_version;
    const detailReason = result?.state === "failed" || (result?.state === "available" && (!offerUpdate || !result.asset_url))
      ? label : "";
    updateCheckView({
      checking, label, state: result?.state || "idle", reason: detailReason,
      failure: mismatch
        ? say`Previous update failed: expected v${failure.to_version}, observed v${failure.observed_version} after restart.`
        : "",
      canRetry: status !== "scheduled" && offerUpdate && mismatch && result?.state === "available" && Boolean(result.asset_url),
      installUrl: !mismatch ? undefined : result?.state === "available"
        ? `https://github.com/akiojin/gwt/releases/tag/v${encodeURIComponent(result.latest)}`
        : "https://github.com/akiojin/gwt/releases/latest",
    });
  }

  // User verification 2026-06-12 keeps the CTA in its discoverable
  // bottom-right home. SPEC-2041 Phase 23 lets one roleless layout host own
  // that corner with alerts; body remains a fixture/compatibility fallback.
  function ctaMountParent() {
    return document.getElementById("operator-notice-stack") || document.body;
  }

  // SPEC-2356 — announce update availability so the operator shell can peek /
  // badge the auto-hidden sidebar; the user notices without hovering.
  function announceUpdateAvailable() {
    try {
      document.dispatchEvent(new CustomEvent("op:update-available"));
    } catch {
      /* no-op */
    }
  }

  function announceUpdateDismissed() {
    try {
      document.dispatchEvent(new CustomEvent("op:update-dismissed"));
    } catch {
      /* no-op */
    }
  }

  let ctaIsland = null;
  let ctaShell = null;

  function removeShell() {
    clearTimeout(autoApplyTimer);
    ctaIsland?.unmount();
    ctaIsland = null;
    if (ctaShell) removeIslandContainer(ctaShell);
    ctaShell = null;
    publishOverview();
  }

  function paintCta(props) {
    if (!showNotice) return null;
    const shell = ensureUpdateShell(ctaMountParent());
    if (shell !== ctaShell) {
      ctaIsland?.unmount();
      ctaShell = shell;
      ctaIsland = mountIsland("update-cta", shell, props);
    } else {
      ctaIsland.update(props);
    }
    return shell.querySelector("#update-cta");
  }

  function renderCta(nextStatus, text, title = text) {
    clearTimeout(autoApplyTimer);
    status = nextStatus;
    const cta = paintCta({ status, text, title, onApply: handleClick, onDismiss: dismissCta });
    publishOverview();
    return cta;
  }

  function showAvailable(version) {
    if (!version) return null;
    removeLegacyUpdateSurfaces(document);
    if (pendingReadyReason?.version !== version) pendingReadyReason = null;
    latestVersion = version;
    const cta = renderCta("available", say`Update available: v${version} - Click to update`);
    announceUpdateAvailable();
    return cta;
  }

  function showReadyPending(version, reason = null) {
    if (!version) return null;
    removeLegacyUpdateSurfaces(document);
    if (reason) {
      pendingReadyReason = { version, reason };
    } else if (pendingReadyReason?.version !== version) {
      pendingReadyReason = null;
    }
    pendingVersion = version;
    const cta = renderCta("ready", pendingReadyReason
      ? say`Update v${version} ready — ${pendingReadyReason.reason} — Restart now` : say`Update v${version} ready — Restart now`);
    announceUpdateAvailable();
    return cta;
  }

  function showError(message) {
    const detail = said(message) || say`Failed to start the update.`;
    return renderCta("error", `${say`Update failed: ${detail}`} ${say`Click to retry.`}`);
  }

  // Issue #3906 AC-12 — drain-and-apply. `update_drain` on
  // issue_monitor_status means Issues is holding new launches for
  // a staged update and waiting for the host to go quiet. The CTA names the
  // version, how many blockers remain and how long the drain has lasted.
  function drainMinutes(since) {
    const started = Date.parse(since || "");
    if (!Number.isFinite(started)) return 0;
    return Math.max(0, Math.floor((now() - started) / 60000));
  }

  // Issue #4376 AC-5: one `update_drain.blocking[]` entry as the user reads
  // it — the agent's work name and state, or the Issue a claim is pending for.
  function describeBlocker(blocker) {
    if (blocker?.elsewhere) return ELSEWHERE;
    const name = taskName(blocker);
    switch (blocker?.kind) {
      case "active_pane":
        return `${name || blocker.label} (${BLOCKER_STATES[blocker.state] ?? blocker.state})`;
      case "pending_acquire_claim":
        return say`task #${blocker.issue_number}, which is about to start`;
      case "active_execution":
        return name || say`a change being made`;
      case "held_verification_lease":
        return say`a check of finished work`;
      default:
        return null;
    }
  }

  const ELSEWHERE = say`work in another project`;
  const taskName = blocker => blocker?.issue_number && blocker.kind !== "pending_acquire_claim"
    ? [`#${blocker.issue_number}`, blocker.title].filter(Boolean).join(" ") : "";

  // An agent that runs and the change it makes are one task, not two.
  function onceEach(blocking) {
    const running = new Set(blocking.filter(({ kind, issue_number: issue }) => kind === "active_pane" && issue)
      .map(({ project_key: project, issue_number: issue }) => `${project}:${issue}`));
    return blocking.filter(({ kind, project_key: project, issue_number: issue }) =>
      kind !== "active_execution" || !running.has(`${project}:${issue}`));
  }

  // One row of what the drain waits for. Only a task that has a place to open
  // can be pressed.
  function waitingRow(blocker) {
    const label = describeBlocker(blocker);
    if (!label) return null;
    const { issue_number: issue = null, project_key: projectKey = null } = blocker;
    const own = issue && projectKey && projectKey === ownProject() ? { issue, projectKey } : null;
    if (blocker.kind === "pending_acquire_claim") {
      return { key: `claim:${blocker.issue_number}`, title: say`Task #${blocker.issue_number}`, state: say`Starting`, task: { issue: blocker.issue_number } };
    }
    if (blocker.kind === "held_verification_lease") return { key: `${blocker.kind}:${blocker.lease_id}`, title: label, state: "", task: null };
    const task = blocker.elsewhere ? null : findTask(blocker.window_id ?? null, projectKey, issue);
    return {
      key: blocker.window_id ?? `${blocker.kind}:${projectKey}:${issue}:${blocker.worktree}`,
      project: task?.project || "", title: task?.title || taskName(blocker) || (blocker.elsewhere ? say`Work in another project` : blocker.label || say`A change being made`),
      // Its agent is done or gone, and the task is not.
      state: blocker.kind === "active_execution" ? say`Not finished` : blocker.state === "starting" ? say`Starting` : say`Running`,
      task: task ? { windowId: task.windowId, issue: task.issue, projectKey: task.projectKey, url: task.url } : own,
    };
  }

  const waitingRows = () => drainBlockers.map(waitingRow).filter(Boolean);

  function waitingForText() {
    const names = drainBlockers.map(describeBlocker).filter(Boolean);
    return names.length ? say`Waiting for: ${names.reduce((all, name) => say`${all}, ${name}`)}.` : say`Waiting until nothing is running.`;
  }

  function showDraining(drain) {
    const version = drain?.version;
    if (!version) return null;
    removeLegacyUpdateSurfaces(document);
    pendingVersion = version;
    lastDrain = drain;
    drainBlockers = onceEach(Array.isArray(drain.blocking) ? drain.blocking : []);
    const blocking = drainBlockers.length;
    const minutes = drainMinutes(drain.since);
    const entering = status !== "draining";
    // A manual drain (#4037 operator control) carries the running gwt
    // version, not a staged one, so it is named as what it is.
    const subject =
      drain.reason === "manual" ? say`Manual update drain` : say`Update v${version} pending`;
    const text = say`${subject} — draining ${blocking} agents (${minutes} min)`;
    // Issue #4376 AC-5: the CTA itself tells what the wait is for and how to
    // end it, so a manual Update click that landed on running agents is
    // never a silent hang.
    const title = [say`${text}. ${waitingForText()}`, say`New launches are held; agents are never stopped.`,
      say`Click to apply now anyway or stop waiting.`].join(" ");
    // issue_monitor_status ticks every scan; only the transition into the
    // draining state is worth a sidebar peek.
    const cta = renderCta("draining", text, title);
    if (entering) announceUpdateAvailable();
    return cta;
  }

  function handleSchedulerStatus(monitorStatus) {
    const drain = monitorStatus?.update_drain;
    if (drain && drain.version) {
      if (drain.version === cancelledDownloadVersion) return;
      if (status === "applying") {
        // Issue #4076 AC-2 (2026-09-07 01:52Z): the drain is raised the
        // moment the download is persisted, while the ready modal is still
        // inviting "Restart now". Unattended, that modal must give way to
        // the draining CTA — the only automatic route to a restart is the
        // drain tick. A download still in flight keeps its modal, and so does
        // a person who opened it during the wait: it shows what is left now.
        if (modalView?.anyway) {
          lastDrain = drain;
          drainBlockers = onceEach(Array.isArray(drain.blocking) ? drain.blocking : []);
          paintModal({ ...modalView, waitingFor: waitingRows() });
          return;
        }
        if (drain.reason !== "auto" || modalView?.state !== "ready") return;
        closeModal();
      }
      // Issue #3906 AC-7: a scheduled apply is superseded by the drain view
      // only when the backend withdraws it (`update_auto_apply` postponed /
      // cancelled); status ticks alone never hide the cancel control.
      if (status === "scheduled") return;
      if (status === "dismissed" && dismissedDrainVersion === drain.version) return;
      showDraining(drain);
      return;
    }
    if (status === "draining") {
      // The drain cleared without a restart (manual clear or apply failure):
      // fall back to the staged state the CTA was in before.
      if (pendingVersion) {
        showReadyPending(pendingVersion);
      } else if (latestVersion) {
        showAvailable(latestVersion);
      }
    }
  }

  const updateFailureDetail = updateFailureReason;

  function handleUpdateState(event) {
    if (!event || (event.state !== "available" && event.state !== "up_to_date")) {
      return;
    }
    recordCheck(event);
    availabilityModel.update(() => ({ state: event.state, current: event.current, latest: event.latest }));
  }

  function renderUpdateState(event) {
    removeLegacyUpdateSurfaces(document);
    if (event.state === "up_to_date") {
      if (!checkView.checking) checkView = { ...checkView, state: "up_to_date" };
      // The backend has discarded a failed or obsolete staged release.
      latestVersion = null;
      pendingVersion = null;
      pendingReadyReason = null;
      status = "idle";
      clearTimeout(autoApplyTimer);
      autoApplyModel.update(() => null);
      stagedModel.update(() => null);
      progressModel.update(() => null);
      errorModel.update(() => null);
      drainBlockers = [];
      dismissedDrainVersion = null;
      closeModal();
      removeShell();
      setVersionState(event.current, null);
      announceUpdateDismissed();
      return;
    }
    setVersionState(event.current, event.latest);
    const previousVersion = pendingVersion || latestVersion;
    if (event.latest && previousVersion && previousVersion !== event.latest) {
      // Issue #4933: the authoritative target supersedes the staged release,
      // including any open Restart action and its download progress.
      pendingVersion = null;
      progressModel.update(() => null);
      drainBlockers = [];
      dismissedDrainVersion = null;
      closeModal();
      showAvailable(event.latest);
      return;
    }
    if (status === "applying" && latestVersion === event.latest) {
      return;
    }
    if ((status === "ready" || status === "scheduled") && pendingVersion === event.latest) {
      return;
    }
    showAvailable(event.latest);
  }

  function handleUpdateProgress(payload) {
    if (!payload || (payload.version && payload.version === cancelledDownloadVersion)) return;
    progressModel.update(() => payload);
  }

  function handleUpdateReady(payload) {
    if (!payload?.version || payload.version === cancelledDownloadVersion) return;
    stagedModel.update(() => ({ version: payload.version, phase: "downloaded" }));
    stagedRevisionModel.update(revision => revision + 1);
  }

  function handleUpdateApplyError(payload) {
    if (!payload) return;
    // SPEC-2041 Phase 19 (FR-064 follow-up, CodeRabbit review on PR #2635):
    // Later can fail when commit_update_later_pending detects the persisted
    // manifest is gone. The CTA was already morphed to `ready` by then, so
    // surface the failure modal even in the `ready` state — silently dropping
    // the error would leave the user believing Restart is safe when it isn't.
    // A successful project snapshot can precede another project's wait failure.
    if (status === "applying" || status === "ready"
      || (status === "draining" && payload.stage === "Apply after agents finish")) {
      errorModel.update(() => payload);
    }
  }

  // Only the backend can withdraw the grace window or start the restart.
  function handleUpdateAutoApply(payload) {
    if (!payload?.version || payload.version === cancelledDownloadVersion) return;
    autoApplyModel.update(() => ({
      version: payload.version,
      phase: payload.phase,
      grace_secs: payload.grace_secs,
    }));
  }

  function renderUpdateAutoApply(payload) {
    const version = payload?.version;
    if (!version) return;
    switch (payload.phase) {
      case "scheduled": {
        if (status === "scheduled" && pendingVersion === version) return;
        removeLegacyUpdateSurfaces(document);
        closeModal();
        if (checkView.canRetry) updateCheckView({ canRetry: false });
        pendingVersion = version;
        const grace = Number.isFinite(payload.grace_secs) ? payload.grace_secs : 60;
        showScheduledUpdate(version, grace);
        announceUpdateAvailable();
        return;
      }
      case "postponed":
        pendingVersion = version;
        renderCta("draining", say`Update v${version} pending — waiting until nothing is running`);
        return;
      case "cancelled":
        pendingVersion = version;
        showReadyPending(version);
        return;
      case "elevation_required":
        closeModal();
        showReadyPending(version, say`Administrator privileges required`);
        return;
      case "applying":
        closeModal();
        pendingVersion = version;
        renderCta("applying", say`Applying update v${version}…`);
        return;
      default:
        return;
    }
  }

  function showScheduledUpdate(version, grace) {
    clearTimeout(autoApplyTimer);
    status = "scheduled";
    const deadline = now() + grace * 1000;
    let cancelling = false;
    cancelScheduled = onCancel;
    function onCancel(event) {
      if (status !== "scheduled" || event?.currentTarget?.isConnected === false || cancelling) return;
      if (send({ kind: "cancel_update_auto_apply" }) === "unavailable") return;
      cancelling = true;
      clearTimeout(autoApplyTimer);
      paintCta({ status, text: say`Cancelling automatic update…`, cancelling, onCancel });
      publishOverview({ cancelling });
    }
    function renderRemaining() {
      const remaining = Math.max(0, deadline - now());
      const text = say`Update v${version} applies in ${Math.ceil(remaining / 1000)} s`;
      paintCta({ status, text, cancelling, onCancel });
      publishOverview({ remainingSeconds: Math.ceil(remaining / 1000), cancelling });
      if (remaining > 0) autoApplyTimer = setTimeout(renderRemaining, remaining % 1000 || 1000);
    }
    renderRemaining();
  }

  function handleUpdateApplyPendingPersisted(payload) {
    if (!payload?.version || payload.version === cancelledDownloadVersion) return;
    stagedModel.update(() => ({ version: payload.version, phase: "persisted" }));
    stagedRevisionModel.update(revision => revision + 1);
  }

  function dismissCta(event) {
    event?.stopPropagation();
    closeModal();
    removeShell();
    dismissedDrainVersion = status === "draining" ? pendingVersion : null;
    dismissedStatus = status;
    status = "dismissed";
    publishOverview();
    announceUpdateDismissed();
  }

  function handleClick() {
    if (status === "applying" || status === "scheduled") return;
    if (status === "draining" && pendingVersion) {
      // Issue #3906 AC-13: "Apply now anyway" — the user's explicit override
      // of the drain, on the same graceful route as Restart now.
      renderCta("applying", say`Applying update...`);
      renderModalReady(pendingVersion, { anyway: true });
      return;
    }
    if (status === "ready" && pendingVersion) {
      // Re-open the modal at the ready panel; no second download.
      renderCta("applying", say`Applying update...`);
      renderModalReady(pendingVersion);
      return;
    }
    const version = latestVersion || pendingVersion;
    if (!version) return;
    latestVersion = version;
    renderCta("applying", say`Applying update...`);
    renderModalDownloading(version);
    send({ kind: "apply_update_start" });
  }

  function paintModal(view) {
    modalView = view;
    if (modalIsland) {
      modalIsland.update(view);
    } else {
      modalReturnFocus = document.activeElement;
      modalHost = createIslandContainer(document.body);
      modalIsland = mountIsland("update-modal", modalHost, view);
    }
  }

  function closeModal() {
    restartPreview = null;
    modalView = null;
    modalIsland?.unmount();
    modalIsland = null;
    if (modalHost) removeIslandContainer(modalHost);
    modalHost = null;
    const returnTo = modalReturnFocus;
    modalReturnFocus = null;
    if (returnTo?.isConnected) focusWithoutScroll(returnTo);
  }

  function renderModalDownloading(version) {
    restartPreview = null;
    if (modalView?.state === "downloading" && modalView.version === version) return;
    lastError = null;
    publishOverview();
    paintModal({
      state: "downloading", version, progress: progressModel.read(), onCancel: onCancelDownload,
    });
  }

  function renderModalReady(version, { anyway = false } = {}) {
    if (restartPreview?.version === version) return;
    restartPreview = null;
    if (modalView?.state === "ready" && modalView.version === version && modalView.anyway === anyway) return;
    paintModal({
      state: "ready", version, anyway, waitingFor: anyway ? waitingRows() : [],
      openReleaseNotes: openReleaseNotes && onOpenReleaseNotes, onStopWaiting, onLater: onApplyLater, onRestart: onApplyRestartNow,
    });
  }

  // The release opens on a screen behind this modal, so the modal steps
  // aside; the staged release stays (SPEC release-notes-window FR-033).
  function onOpenReleaseNotes(version) {
    const { anyway } = modalView;
    closeModal();
    if (anyway && lastDrain) showDraining(lastDrain);
    else showReadyPending(version);
    openReleaseNotes(version);
  }

  function openUpdateLog(logPath) {
    if (showLog) return showLog();
    send({ kind: "open_update_log", ...(logPath ? { log_path: logPath } : {}) });
  }

  function renderModalFailed({ stage, reason, log_path, message }) {
    restartPreview = null;
    paintModal({
      state: "failed", phone, stage, reason: reason || message, logPath: log_path,
      onOpenLog: () => { if (showLog) onCloseFailed(); openUpdateLog(log_path); },
      onRetry: onRetryFailed, onClose: onCloseFailed,
    });
  }

  function clearCancelledDownload(version) {
    nextStartVersion = null;
    cancelledDownloadVersion = version;
    pendingVersion = null;
    pendingReadyReason = null;
    clearTimeout(autoApplyTimer);
    stagedModel.update(() => null);
    autoApplyModel.update(() => null);
    progressModel.update(() => null);
    closeModal();
    showAvailable(version);
  }

  function onCancelDownload() {
    const version = latestVersion;
    if (!version) return;
    waitingForDownloadCancel = true;
    clearCancelledDownload(version);
    send({ kind: "cancel_update_download", version });
  }

  function handleUpdateDownloadStatus({ version, cancelled }) {
    if (!version) return;
    downloadStatusModel.update(() => ({ version, cancelled }));
    if (cancelled) stagedRevisionModel.update(revision => revision + 1);
  }

  function renderUpdateDownloadStatus({ version, cancelled }) {
    if (!cancelled) {
      if (version === cancelledDownloadVersion && !waitingForDownloadCancel) {
        cancelledDownloadVersion = null;
      }
      return;
    }
    if (version === cancelledDownloadVersion) {
      waitingForDownloadCancel = false;
    } else if (version === latestVersion || version === pendingVersion) {
      waitingForDownloadCancel = false;
      clearCancelledDownload(version);
    }
  }

  function onApplyLater() {
    send({ kind: "apply_update_later" });
    closeModal();
    if (pendingVersion) {
      showReadyPending(pendingVersion);
    }
  }

  function onApplyRestartNow() {
    if (modalView?.state !== "ready") return;
    restartPreview = {
      requestId: `update-restart-${++restartRequestSequence}`,
      version: modalView.version,
      impact: null,
      submitted: false,
    };
    renderRestartConfirmation();
    send({ kind: "get_update_restart_impact", request_id: restartPreview.requestId });
  }

  // One question at a time. `again` asks anew after the connection was lost.
  function readImpact({ again = false } = {}) {
    if (impactRequest && !again) return;
    impactRequest = `update-impact-${++restartRequestSequence}`;
    if (send({ kind: "get_update_restart_impact", request_id: impactRequest }) === "unavailable") impactRequest = null;
  }

  function handleUpdateRestartImpact(event) {
    if (event?.request_id && event.request_id === impactRequest) {
      impactRequest = null;
      impact = !event.error && Array.isArray(event.blocking) ? event : null;
      publishOverview();
      return;
    }
    if (!restartPreview || event?.request_id !== restartPreview.requestId) return;
    if (modalView?.state !== "restart-preview") return;
    if (event.error) {
      showError(event.error);
      renderModalFailed({ stage: say`Check restart impact`, reason: event.error });
      return;
    }
    if (!Array.isArray(event.blocking) || !Array.isArray(event.issue_numbers)) return;
    restartPreview.impact = event;
    renderRestartConfirmation();
  }

  function onCancelRestart() {
    const version = restartPreview?.version;
    closeModal();
    if (version) showReadyPending(version);
  }

  function renderRestartConfirmation() {
    const { version, impact, submitted } = restartPreview;
    paintModal({
      state: submitted ? "restarting" : impact ? "restart-confirm" : "restart-preview",
      version, impact, phone, lost: Boolean(restarting?.lost), onCancelRestart,
      onWait: () => submitRestart("apply_update_when_idle"),
      onConfirm: () => submitRestart("apply_update_restart_now"),
    });
  }

  function submitRestart(kind) {
    if (!restartPreview?.impact || restartPreview.submitted) return;
    const { version } = restartPreview;
    restartPreview.submitted = true;
    if (kind === "apply_update_when_idle") {
      send({ kind });
      closeModal();
      showReadyPending(version);
      return;
    }
    restarting = { version, lost: false, answered: false };
    renderRestartConfirmation();
    // A phone's gwt takes it only with the word that the person was asked.
    send({ kind, sure: true });
  }

  // gwt closes to restart, and this page waits for the new one. An answer that
  // was on its way is lost with the connection.
  function connectionLost() {
    impactRequest = null;
    impact = null;
    publishOverview();
    if (!restarting) return;
    restarting.lost = true;
    availabilityModel.update(() => null);
    if (restartPreview?.submitted) renderRestartConfirmation();
  }

  // The first word of the gwt that runs now ends the wait. After a confirmed
  // restart nothing is staged any more, so what this page knew is dropped:
  // gwt's own settings say whether it failed, waits for Windows or is still
  // staged, and gwt offers the update again where it can be tried again.
  function gwtAnswered(running) {
    if (!running) return;
    const before = lastRunning;
    lastRunning = running;
    // A phone, another page or gwt itself can have begun the restart.
    const updated = before !== null && before !== running && running === (pendingVersion || latestVersion);
    if (!updated && !restarting?.lost) return;
    if (restarting) restarting.lost = false;
    if (updated || running === restarting.version) restarting = null;
    // The old gwt also answers when only the connection was short of a moment.
    else if (restarting.answered) return;
    else restarting.answered = true;
    closeModal();
    latestVersion = null;
    pendingVersion = null;
    pendingReadyReason = null;
    status = "idle";
    removeShell();
    setVersionState(running, null);
    announceUpdateDismissed();
    const offered = availabilityModel.read();
    if (offered?.state === "available" && offered.latest !== running) renderUpdateState(offered);
    readUpdateSettings();
  }

  // Issue #4376 AC-5 / AC-6: stop waiting for the agents. The backend
  // releases the drain (launches resume, the update stays staged) and
  // answers with `update_auto_apply` cancelled, which returns the CTA to
  // the ready state.
  function onStopWaiting() {
    send({ kind: "cancel_update_auto_apply" });
    closeModal();
    if (ctaShell) renderCta(status, say`Stopping the wait…`);
  }

  function onRetryFailed() {
    progressModel.update(() => null);
    renderCta("applying", say`Applying update...`);
    renderModalDownloading(latestVersion || pendingVersion || "");
    send({ kind: "apply_update_start" });
  }

  function onCloseFailed() {
    closeModal();
    if (latestVersion) {
      showAvailable(latestVersion);
    }
  }

  // SPEC #2780 v2 Amendment (FR-014, Codex review on PR #2917): Release
  // Notes window drives the apply pipeline for an arbitrary version. The
  // modal must be in `downloading` state before subsequent
  // `UpdateProgress` / `UpdateReady` events arrive, otherwise the
  // existing handlers above drop them silently (because `status !==
  // "applying"`). External callers invoke this to transition the CTA into
  // the same state `handleClick()` produces for the standard latest-update
  // path, without sending `apply_update_start` themselves.
  function beginDownloadingFor(version) {
    if (!version) return;
    if (pendingReadyReason?.version !== version) pendingReadyReason = null;
    pendingVersion = null;
    progressModel.update(() => null);
    latestVersion = version;
    renderCta("applying", say`Applying update...`);
    renderModalDownloading(version);
  }

  return {
    overviewModel,
    overviewActions: {
      check: onCheck,
      update: onUpdateNow,
      updateOnNextStart: onUpdateNextStart,
      discardStaged: onDiscardStaged,
      skipScheduled: () => cancelScheduled?.(),
      stopWaiting: onStopWaiting,
      openWaiting: openTask,
      openLog: () => openUpdateLog(lastError?.logPath),
      setAutoUpdate,
      refresh: readUpdateSettings,
      readImpact,
    },
    connectionLost,
    gwtAnswered,
    handleUpdateSettings,
    handleUpdateCheckResult,
    handleUpdateState,
    handleUpdateProgress,
    handleUpdateReady,
    handleUpdateDownloadStatus,
    handleUpdateApplyError,
    handleUpdateApplyPendingPersisted,
    handleSchedulerStatus,
    handleUpdateAutoApply,
    handleUpdateRestartImpact,
    showAvailable,
    showReadyPending,
    showError,
    beginDownloadingFor,
  };
}
