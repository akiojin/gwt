// Branches keeps list controls local; cleanup lifecycle data and its active
// owner live in one immutable shared model. The modal and owner views subscribe
// independently. WebSocket operation IDs, reconnect sync and cleanup actions
// retain their existing contracts.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - windowMap: workspace window element map owned by app.js.
// - focusWindowLocally(windowId) / sendWindowFocus(windowId): focus paths.
// - branchCleanupModal / branchCleanupDialog: modal chrome elements owned
//   by app.js (its Esc handler and backdrop click also reference them).
// - launchPending: shared Resume/Launch pending controller instance.

// - getActiveWorkProjection(): read accessor for the active Work
//   projection (app.js owns the let).
// - renderWorkspaceWindows(): late-bound Workspace Overview re-render.
import { createUiStateStore } from "/ui-state-store.js";
import { renderBranchCleanupModal as renderBranchCleanupModalView } from "/branch-cleanup-modal.js";
import {
  markBranchDetailInterrupted,
  branchLoadStatusSummary,
} from "/branch-list-state.js";

export function createBranchesCleanupSurface({
  send,
  windowMap,
  focusWindowLocally,
  sendWindowFocus,
  branchCleanupModal,
  branchCleanupDialog,
  launchPending,
  getActiveWorkProjection,
  renderWorkspaceWindows,
}) {
      const branchListStateMap = new Map();
      const cleanupModel = createUiStateStore({ owner: null, byWindowId: {} });
      const branchErrorModel = createUiStateStore(null);

      function readBranchCleanupState(windowId) {
        return cleanupModel.read().byWindowId[windowId]?.modal || null;
      }

      function updateCleanupState(windowId, changes) {
        cleanupModel.update(current => ({
          owner: windowId,
          byWindowId: {
            ...current.byWindowId,
            [windowId]: {
              windowId,
              modal: { ...idleBranchCleanupModalState(), ...current.byWindowId[windowId]?.modal, ...changes },
            },
          },
        }));
      }
      const WORKSPACE_CLEANUP_WINDOW_ID = "__workspace_cleanup__";
      // Issue #4433: every cleanup run carries an id the backend echoes on
      // progress / result, so a client that reconnects mid-cleanup can
      // re-subscribe to the run it started and drop a superseded run's events.
      let branchCleanupOperationSequence = 0;

      function newBranchCleanupOperationId(windowId) {
        branchCleanupOperationSequence += 1;
        const safeWindowId = String(windowId || "cleanup").replace(
          /[^a-zA-Z0-9_-]/g,
          "-",
        );
        return `${safeWindowId}-${Date.now()}-${branchCleanupOperationSequence}`;
      }

      function idleBranchCleanupModalState() {
        return {
          open: false,
          stage: "confirm",
          progress: null,
          results: [],
          operationId: null,
          connectionInterrupted: false,
        };
      }

      function workspaceCleanupEntry(candidate) {
        return {
          name: candidate.branch,
          cleanup_ready: true,
          cleanup: {
            // Not "safe": the row comes from a background scan. The backend
            // judges the worktree itself once the cleanup runs.
            availability: "ready",
            upstream: candidate.remote_delete_available
              ? `origin/${candidate.branch}`
              : null,
            merge_target: { kind: "judged_on_run" },
            execution_branch: candidate.branch,
            risks: [],
          },
        };
      }

      function openWorkspaceCleanup(candidateOverride, sourceWindowId) {
        // The Workspace detail passes the selected row, the list header
        // passes ALL merged rows (user verification 2026-06-12: completed
        // local branches need a bulk cleanup path); without an override the
        // projection-level cleanup candidate is used. When the caller knows
        // its real window id the run rides the multi-branch
        // `run_branch_cleanup` machinery (per-branch progress + failure
        // reasons); the synthetic id keeps the legacy single-candidate wire.
        const overrides = Array.isArray(candidateOverride)
          ? candidateOverride
          : [candidateOverride];
        const candidates = (candidateOverride
          ? overrides
          : [getActiveWorkProjection()?.cleanup_candidate]
        ).filter((candidate) => candidate?.branch);
        if (candidates.length === 0) return;
        const cleanupWindowId = sourceWindowId || WORKSPACE_CLEANUP_WINDOW_ID;
        const state = ensureBranchListState(cleanupWindowId);
        state.entries = candidates.map((candidate) => workspaceCleanupEntry(candidate));
        state.cleanupSelected = new Set(candidates.map((candidate) => candidate.branch));
        state.notice = "";
        state.cleanupKept = [];
        // Workspace cleanup is local-only even when the wire has default_delete_remote.
        state.cleanupOptions = { deleteRemote: false, forceFilesystemDelete: false };
        updateCleanupState(cleanupWindowId, { ...idleBranchCleanupModalState(), open: true });
      }

      // The Branches screen checks what a person picked before it asks: `ready`
      // passed every check a moment ago, `kept` would stay and says why. Only
      // `ready` is sent, and the backend judges each one again.
      function openCheckedCleanup(ownerId, { base, ready, kept }) {
        const state = ensureBranchListState(ownerId);
        state.entries = ready.map(({ branch, pushed }) => ({
          name: branch,
          cleanup_ready: true,
          cleanup: {
            availability: "ready",
            upstream: pushed ? `origin/${branch}` : null,
            merge_target: { kind: "checked", reference: `origin/${base}` },
            execution_branch: branch,
            risks: [],
          },
        }));
        state.cleanupSelected = new Set(ready.map(({ branch }) => branch));
        state.cleanupKept = kept;
        state.notice = "";
        state.cleanupOptions = { deleteRemote: false, forceFilesystemDelete: false };
        updateCleanupState(ownerId, { ...idleBranchCleanupModalState(), open: true });
      }

      function ensureBranchListState(windowId) {
        if (!branchListStateMap.has(windowId)) {
          branchListStateMap.set(windowId, {
            entries: [],
            phase: "hydrated",
            receivedFreshEntries: false,
            loading: false,
            error: "",
            selectedBranchName: "",
            filter: "local",
            cleanupSelected: new Set(),
            notice: "",
            // SPEC-2009 Phase 7 (FR-064..FR-067): detail-check reconnect state.
            lastHydratedByName: new Map(),
            lastLoadId: 0,
            detailCheckStale: false,
            needsResync: false,
            cleanupOptions: { deleteRemote: false, forceFilesystemDelete: false },
            cleanupKept: [],
          });
        }
        return branchListStateMap.get(windowId);
      }

      function requestBranches(windowId) {
        const state = ensureBranchListState(windowId);
        if (state.loading) {
          return;
        }
        state.loading = true;
        state.receivedFreshEntries = false;
        send({
          kind: "load_branches",
          id: windowId,
        });
      }

      function resyncBranches(windowIds) {
        const ids = [...windowIds];
        for (const windowId of ids) {
          const state = branchListStateMap.get(windowId);
          if (!state) continue;
          state.loading = false;
          // Cleanup owners can be hosted in an Issue window without a list.
          if (windowMap.get(windowId)?.querySelector(".branch-list-root")) {
            requestBranches(windowId);
          }
        }
        syncRunningBranchCleanups(ids);
      }

      function createBranchRow(windowId, branchName) {
        const row = document.createElement("div");
        row.className = "branch-row";
        row.dataset.branchName = branchName;
        // SPEC-2356 — make the row keyboard-navigable. tabindex=0 puts
        // the row in the natural Tab order; role="button" tells assistive
        // tech the row is activatable. The keydown handler below mirrors
        // the click handler for Enter/Space (matches the file tree
        // pattern from PR #2464).
        row.tabIndex = 0;
        row.setAttribute("role", "button");

        const toggle = document.createElement("button");
        toggle.type = "button";
        toggle.className = "branch-cleanup-toggle";
        toggle.addEventListener("click", (event) => {
          event.stopPropagation();
          toggleBranchCleanupSelection(windowId, branchName);
        });
        row.appendChild(toggle);

        const main = document.createElement("div");
        main.className = "branch-main";

        const nameContainer = document.createElement("div");
        nameContainer.className = "branch-name";
        const nameText = document.createElement("span");
        nameText.className = "branch-name-text";
        nameContainer.appendChild(nameText);
        main.appendChild(nameContainer);

        const upstream = document.createElement("div");
        upstream.className = "branch-upstream";
        main.appendChild(upstream);

        const date = document.createElement("div");
        date.className = "branch-date";
        main.appendChild(date);

        row.appendChild(main);

        const meta = document.createElement("div");
        meta.className = "branch-meta";
        const scope = document.createElement("span");
        scope.className = "branch-scope";
        meta.appendChild(scope);
        const cleanupBadge = document.createElement("span");
        cleanupBadge.className = "branch-cleanup-badge";
        meta.appendChild(cleanupBadge);
        const summary = document.createElement("span");
        summary.className = "branch-summary";
        meta.appendChild(summary);
        row.appendChild(meta);

        const actions = document.createElement("div");
        actions.className = "branch-row-actions";
        actions.addEventListener("click", (event) => event.stopPropagation());
        actions.addEventListener("dblclick", (event) => event.stopPropagation());

        const resumeButton = document.createElement("button");
        resumeButton.type = "button";
        resumeButton.className = "branch-row-action";
        resumeButton.textContent = "Resume";
        resumeButton.setAttribute("data-branch-row-action", "resume");
        actions.appendChild(resumeButton);

        const launchButton = document.createElement("button");
        launchButton.type = "button";
        launchButton.className = "branch-row-action primary";
        launchButton.textContent = "Launch";
        launchButton.setAttribute("data-branch-row-action", "launch");
        actions.appendChild(launchButton);

        row.appendChild(actions);

        row._fields = {
          toggle,
          main,
          nameContainer,
          nameText,
          headBadge: null,
          upstream,
          date,
          cleanupDetail: null,
          scope,
          cleanupBadge,
          summary,
          actions,
          resumeButton,
          launchButton,
        };

        const select = () => {
          const state = ensureBranchListState(windowId);
          state.selectedBranchName = branchName;
          state.notice = "";
          renderBranches(windowId);
        };
        const activate = () => {
          select();
          send({
            kind: "open_launch_wizard",
            id: windowId,
            branch_name: branchName,
          });
        };
        const resume = () => {
          select();
          // SPEC-2359 W-17 (FR-398): guard double-clicks while the backend
          // materializes the resume; settled by the started ack / branch_error.
          if (!launchPending.begin(`branch:${branchName}`, "Resume")) {
            return;
          }
          send({
            kind: "resume_branch_latest_agent",
            id: windowId,
            branch_name: branchName,
          });
        };
        resumeButton.addEventListener("click", (event) => {
          event.stopPropagation();
          if (resumeButton.disabled) return;
          resume();
        });
        launchButton.addEventListener("click", (event) => {
          event.stopPropagation();
          activate();
        });
        row.addEventListener("click", select);
        row.addEventListener("dblclick", activate);
        // SPEC-2356 — keyboard activation parity:
        //   Enter/Space → select (same as click)
        //   Cmd/Ctrl+Enter → activate (same as dblclick — open wizard)
        // Without this, keyboard-only users could Tab to a branch row
        // (after the tabindex/role wiring above) but couldn't select
        // or open the launch wizard from it.
        row.addEventListener("keydown", (event) => {
          if (event.key !== "Enter" && event.key !== " ") return;
          event.preventDefault();
          if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
            activate();
          } else {
            select();
          }
        });

        return row;
      }

      function updateBranchRow(row, entry, state) {
        const fields = row._fields;
        row.classList.toggle("selected", state.selectedBranchName === entry.name);
        row.classList.toggle("cleanup-selected", state.cleanupSelected.has(entry.name));

        fields.toggle.className = `branch-cleanup-toggle ${cleanupToggleClass(entry, state)}`;
        fields.toggle.textContent = cleanupToggleSymbol(entry, state);
        fields.toggle.title = cleanupToggleTitle(entry, state);

        fields.nameText.textContent = entry.name;

        if (entry.is_head) {
          if (!fields.headBadge) {
            const head = document.createElement("span");
            head.className = "branch-head";
            head.textContent = "HEAD";
            fields.nameContainer.appendChild(head);
            fields.headBadge = head;
          }
        } else if (fields.headBadge) {
          fields.headBadge.remove();
          fields.headBadge = null;
        }

        fields.upstream.textContent = entry.upstream || "No upstream";
        fields.date.textContent = entry.last_commit_date || "No commit date";

        const cleanupDetail = cleanupDetailText(entry, state);
        if (cleanupDetail) {
          if (!fields.cleanupDetail) {
            const detail = document.createElement("div");
            fields.main.appendChild(detail);
            fields.cleanupDetail = detail;
          }
          fields.cleanupDetail.className = `branch-cleanup-detail ${
            cleanupAvailabilityForRender(entry, state) === "blocked" ? "blocked" : ""
          }`.trim();
          fields.cleanupDetail.textContent = cleanupDetail;
        } else if (fields.cleanupDetail) {
          fields.cleanupDetail.remove();
          fields.cleanupDetail = null;
        }

        fields.scope.textContent = entry.scope;
        fields.cleanupBadge.className =
          `branch-cleanup-badge ${cleanupAvailabilityForRender(entry, state)}`;
        fields.cleanupBadge.textContent = cleanupBadgeText(entry, state);
        fields.summary.textContent =
          entry.ahead || entry.behind ? `↑${entry.ahead} ↓${entry.behind}` : "synced";

        const resumeAvailable = entry.resume && entry.resume.available;
        const resumeReason = entry.resume?.reason || "No resumable session";
        fields.resumeButton.disabled = !resumeAvailable;
        fields.resumeButton.title = resumeAvailable
          ? `Resume latest agent on ${entry.name}`
          : resumeReason;
        fields.resumeButton.setAttribute(
          "aria-label",
          resumeAvailable
            ? `Resume latest agent on ${entry.name}`
            : `Resume unavailable for ${entry.name}: ${resumeReason}`,
        );
        fields.launchButton.title = `Launch Agent on ${entry.name}`;
        fields.launchButton.setAttribute("aria-label", `Launch Agent on ${entry.name}`);
      }

      function setBranchListPlaceholder(list, text) {
        let placeholder = null;
        for (const child of Array.from(list.children)) {
          if (!placeholder && child.classList.contains("branch-empty")) {
            placeholder = child;
          } else {
            child.remove();
          }
        }
        if (!placeholder) {
          placeholder = document.createElement("div");
          placeholder.className = "branch-empty workspace-empty-state";
          list.appendChild(placeholder);
        }
        placeholder.textContent = text;
      }

      function renderBranches(windowId, renderCleanup = true) {
        const element = windowMap.get(windowId);
        if (!element) {
          return;
        }
        const state = ensureBranchListState(windowId);
        syncBranchSelectionState(state);
        const list = element.querySelector(".branch-list");
        const notice = element.querySelector(".branch-notice");
        const cleanupButton = element.querySelector("[data-action='open-branch-cleanup']");
        if (!list) {
          return;
        }

        for (const button of element.querySelectorAll("[data-branch-filter]")) {
          button.classList.toggle("active", button.dataset.branchFilter === state.filter);
        }
        if (cleanupButton) {
          const selectedCount = selectedBranchCleanupEntries(windowId).length;
          cleanupButton.disabled = selectedCount === 0;
          cleanupButton.textContent =
            selectedCount === 0 ? "Clean Up" : `Clean Up (${selectedCount})`;
        }
        renderBranchLoadStatusSummary(notice, branchLoadStatusSummary(state));

        if (state.error) {
          setBranchListPlaceholder(list, state.error);
          if (renderCleanup) renderBranchCleanupModal();
          return;
        }

        if (state.loading && state.entries.length === 0) {
          setBranchListPlaceholder(list, "Loading branches");
          if (renderCleanup) renderBranchCleanupModal();
          return;
        }

        const visibleEntries = filteredBranchEntries(state);
        if (visibleEntries.length === 0) {
          setBranchListPlaceholder(
            list,
            state.entries.length === 0 ? "No branches" : "No branches in this filter",
          );
          if (renderCleanup) renderBranchCleanupModal();
          return;
        }

        const existingRows = new Map();
        for (const child of Array.from(list.children)) {
          if (child.classList.contains("branch-row") && child.dataset.branchName) {
            existingRows.set(child.dataset.branchName, child);
          } else {
            child.remove();
          }
        }

        let prevSibling = null;
        const usedNames = new Set();
        for (const entry of visibleEntries) {
          let row = existingRows.get(entry.name);
          if (!row) {
            row = createBranchRow(windowId, entry.name);
          }
          updateBranchRow(row, entry, state);
          const targetPosition = prevSibling ? prevSibling.nextSibling : list.firstChild;
          if (row !== targetPosition) {
            list.insertBefore(row, targetPosition);
          }
          prevSibling = row;
          usedNames.add(entry.name);
        }

        for (const [name, row] of existingRows) {
          if (!usedNames.has(name)) {
            row.remove();
          }
        }

        if (renderCleanup) renderBranchCleanupModal();
      }

      function filteredBranchEntries(state) {
        if (state.filter === "all") {
          return state.entries;
        }
        return state.entries.filter((entry) =>
          state.filter === "local" ? entry.scope === "local" : entry.scope === "remote",
        );
      }

      function syncBranchSelectionState(state) {
        const validBranchNames = new Set(state.entries.map((entry) => entry.name));
        state.cleanupSelected = new Set(
          Array.from(state.cleanupSelected).filter((name) => validBranchNames.has(name)),
        );
        if (state.selectedBranchName && !validBranchNames.has(state.selectedBranchName)) {
          state.selectedBranchName = "";
        }
      }

      function selectedBranchCleanupEntries(windowId) {
        const state = ensureBranchListState(windowId);
        const entriesByName = new Map(state.entries.map((entry) => [entry.name, entry]));
        return Array.from(state.cleanupSelected)
          .map((name) => entriesByName.get(name))
          .filter((entry) => Boolean(entry?.cleanup_ready));
      }

      function branchCleanupFailureResults(state, message) {
        const selectedBranches = Array.from(state.cleanupSelected);
        if (selectedBranches.length === 0) {
          return [
            {
              branch: "Cleanup request",
              execution_branch: null,
              status: "failed",
              message,
            },
          ];
        }
        return selectedBranches.map((branch) => ({
          branch,
          execution_branch: null,
          status: "failed",
          message,
        }));
      }

      function initialBranchCleanupProgress(branches) {
        return {
          current: null,
          items: branches.map((branch) => ({
            branch,
            status: "pending",
            message: "",
          })),
        };
      }

      function updateBranchCleanupProgress(windowId, event) {
        const state = ensureBranchListState(windowId);
        const modal = readBranchCleanupState(windowId) || idleBranchCleanupModalState();
        const branches = Array.from(state.cleanupSelected);
        const progress = modal.progress || initialBranchCleanupProgress(
          branches.length > 0 ? branches : [event.branch],
        );
        const item = {
          branch: event.branch,
          executionBranch: event.execution_branch || null,
          status: event.phase || "running",
          message: event.message || "",
        };
        const items = progress.items.some(candidate => candidate.branch === event.branch)
          ? progress.items.map(candidate => candidate.branch === event.branch ? item : candidate)
          : [...progress.items, item];
        updateCleanupState(windowId, {
          open: true,
          stage: "running",
          operationId: event.operation_id || modal.operationId,
          connectionInterrupted: false,
          progress: {
            current: {
              branch: event.branch,
              executionBranch: event.execution_branch || null,
              index: event.index,
              total: event.total,
              phase: event.phase,
              message: event.message || "",
            },
            items,
          },
        });
      }

      function failRunningBranchCleanup(windowId, message) {
        const modal = readBranchCleanupState(windowId);
        if (modal?.stage !== "running") return false;
        updateCleanupState(windowId, {
          open: true,
          stage: "result",
          results: branchCleanupFailureResults(ensureBranchListState(windowId), message),
          connectionInterrupted: false,
        });
        return true;
      }

      // Issue #4433: losing the WebSocket says nothing about the cleanup, which
      // keeps running on the backend. Mark the status feed as interrupted
      // instead of inventing a failure the user would act on. Repaints through
      // the owner dispatcher because a Workspace-hosted cleanup has no
      // `.branch-list` for `renderBranches` to paint into.
      function markRunningBranchCleanupConnectionInterrupted(windowId) {
        if (readBranchCleanupState(windowId)?.stage !== "running") return false;
        updateCleanupState(windowId, { open: true, connectionInterrupted: true });
        return true;
      }

      // Issue #4433 AC-2: after reconnecting, re-subscribe to every cleanup
      // this client still shows as running. The backend replies with the
      // operation's latest progress or its final result.
      function syncRunningBranchCleanups(windowIds = Object.keys(cleanupModel.read().byWindowId)) {
        for (const windowId of windowIds) {
          const modal = readBranchCleanupState(windowId);
          if (modal?.stage !== "running" || !modal.operationId) continue;
          send({ kind: "sync_branch_cleanup", id: windowId, operation_id: modal.operationId });
        }
      }

      // Issue #4433: progress is broadcast now, so it can land on a client that
      // never started the run — a reloaded page, or a second window. Adopt it
      // into the running view, except when it would rewind a cleanup that has
      // already reported its result or interrupt a confirm dialog the user is
      // still filling in.
      function branchCleanupProgressIsAdoptable(modal, event) {
        if (modal.stage === "running") {
          return true;
        }
        if (modal.stage === "result") {
          return false;
        }
        return !modal.open && Boolean(event.operation_id);
      }

      // Issue #4433: a tagged event from any run other than the one this
      // window is showing belongs to a superseded cleanup and is dropped.
      function branchCleanupEventIsStale(modal, event) {
        return Boolean(
          event.operation_id &&
            modal.operationId &&
            modal.operationId !== event.operation_id,
        );
      }

      function cleanupToggleClass(entry, state) {
        if (state.cleanupSelected.has(entry.name)) {
          return "selected";
        }
        return cleanupAvailabilityForRender(entry, state);
      }

      function cleanupToggleSymbol(entry, state) {
        if (state.cleanupSelected.has(entry.name)) {
          return "●";
        }
        if (!entry.cleanup_ready) {
          return "…";
        }
        switch (entry.cleanup.availability) {
          case "safe":
            return "✓";
          case "risky":
            return "·";
          default:
            return "–";
        }
      }

      function cleanupToggleTitle(entry, state) {
        if (state.cleanupSelected.has(entry.name)) {
          return "Selected for cleanup";
        }
        if (!entry.cleanup_ready) {
          return branchCleanupPendingText(state);
        }
        if (entry.cleanup.availability === "blocked") {
          return cleanupBlockedReasonText(entry.cleanup.blocked_reason);
        }
        if (entry.cleanup.risks?.length) {
          return cleanupRiskLabels(entry.cleanup.risks).join(", ");
        }
        return "Select for cleanup";
      }

      function cleanupInfoDetailText(cleanup) {
        if (cleanup.availability === "blocked") {
          return cleanupBlockedReasonText(cleanup.blocked_reason);
        }
        if (cleanup.risks?.length) {
          return cleanupRiskLabels(cleanup.risks).join(", ");
        }
        return cleanupMergeTargetText(cleanup.merge_target);
      }

      function cleanupDetailText(entry, state) {
        if (!entry.cleanup_ready) {
          // FR-065: keep the last verified detail visible while re-checking.
          if (entry.cleanup_stale && entry.cleanup) {
            const base = cleanupInfoDetailText(entry.cleanup);
            return base ? `${base} · re-checking` : "Re-checking cleanup safety";
          }
          return branchCleanupPendingText(state);
        }
        return cleanupInfoDetailText(entry.cleanup);
      }

      function cleanupBlockedReasonText(reason) {
        switch (reason) {
          case "protected_branch":
            return "Protected branches cannot be cleaned up";
          case "current_head":
            return "The current HEAD branch cannot be cleaned up";
          case "active_session":
            return "A running agent session is using this branch";
          case "remote_tracking_without_local":
            return "Remote-tracking branch without a local counterpart";
          case "non_workspace_branch":
            return "Only gwt-managed work can be cleaned up";
          default:
            return "This branch cannot be cleaned up";
        }
      }

      function cleanupRiskLabels(risks) {
        return (risks || []).map((risk) => {
          switch (risk) {
            case "remote_tracking":
              return "remote-tracking";
            case "unmerged":
              return "unmerged";
            case "protected_base":
              return "protected base (remote kept)";
            default:
              return "warning";
          }
        });
      }

      function cleanupMergeTargetText(target) {
        if (!target) {
          return "";
        }
        if (target.kind === "gone") {
            return "upstream is gone";
        }
        if (target.kind === "checked") {
          return `Its work is in ${target.reference}, and nothing in it would be lost.`;
        }
        if (target.kind === "judged_on_run") {
          return "Checked again before anything is deleted. It stays if its work is not in the base branch or if anything would be lost.";
        }
        return target.reference ? `merged to ${target.reference}` : "";
      }

      function renderBranchLoadStatusSummary(notice, summary) {
        if (!notice) {
          return;
        }
        notice.textContent = "";
        notice.hidden = !summary;
        if (!summary) {
          notice.removeAttribute("data-branch-status");
          return;
        }
        notice.dataset.branchStatus = summary.kind;

        const title = document.createElement("div");
        title.className = "branch-notice-title";
        title.textContent = summary.title;
        notice.appendChild(title);

        if (summary.detail) {
          const detail = document.createElement("div");
          detail.className = "branch-notice-detail";
          detail.textContent = summary.detail;
          notice.appendChild(detail);
        }

        if (summary.hint) {
          const hint = document.createElement("div");
          hint.className = "branch-notice-hint";
          hint.textContent = summary.hint;
          notice.appendChild(hint);
        }
      }

      function failLoadingBranchesOnConnectionLoss(windowId, state) {
        // FR-064/FR-065: keep the rows + last-known cleanup badges, flag the
        // window for auto re-hydration on reconnect, and stop the spinner —
        // never collapse every row to "Safety unknown" or a manual-refresh-only
        // banner. markBranchDetailInterrupted owns the state transition.
        const changed = markBranchDetailInterrupted(state);
        if (changed) {
          syncBranchSelectionState(state);
        }
        return changed;
      }

      function branchCleanupPendingText(state) {
        // FR-064/FR-066: the detail check now recovers automatically on
        // reconnect, so we never tell the user to manually "Refresh to verify".
        return state.loading ? "Checking cleanup safety" : "Re-checking cleanup safety";
      }

      function cleanupAvailabilityForRender(entry, state) {
        if (entry.cleanup_ready) {
          return entry.cleanup.availability;
        }
        // FR-065: show the last verified availability while a re-check is
        // pending instead of dropping to "unknown".
        if (entry.cleanup_stale && entry.cleanup) {
          return entry.cleanup.availability;
        }
        if (state.loading) {
          return "loading";
        }
        return "unknown";
      }

      function cleanupBadgeText(entry, state) {
        if (entry.cleanup_ready) {
          return entry.cleanup.availability;
        }
        // FR-065: keep showing the last verified badge during re-hydration.
        if (entry.cleanup_stale && entry.cleanup) {
          return entry.cleanup.availability;
        }
        return state.loading ? "checking" : "Safety unknown";
      }

      function toggleBranchCleanupSelection(windowId, branchName) {
        const state = ensureBranchListState(windowId);
        const entry = state.entries.find((candidate) => candidate.name === branchName);
        if (!entry) {
          return;
        }
        if (!entry.cleanup_ready) {
          state.notice = branchCleanupPendingText(state);
          renderBranches(windowId);
          return;
        }
        if (entry.cleanup.availability === "blocked") {
          state.notice = cleanupBlockedReasonText(entry.cleanup.blocked_reason);
          renderBranches(windowId);
          return;
        }
        state.notice = "";
        if (state.cleanupSelected.has(branchName)) {
          state.cleanupSelected.delete(branchName);
        } else {
          state.cleanupSelected.add(branchName);
        }
        renderBranches(windowId);
      }

      function openBranchCleanupModal(windowId) {
        const state = ensureBranchListState(windowId);
        if (selectedBranchCleanupEntries(windowId).length === 0) {
          state.notice = "Select at least one branch for cleanup";
          renderBranches(windowId);
          return;
        }
        state.notice = "";
        state.cleanupOptions = { deleteRemote: false, forceFilesystemDelete: false };
        updateCleanupState(windowId, { ...idleBranchCleanupModalState(), open: true });
      }

      function closeBranchCleanupModal(windowId = cleanupModel.read().owner) {
        const modal = readBranchCleanupState(windowId);
        if (modal?.stage === "running" && !modal.connectionInterrupted) return;
        const operationId = modal?.operationId;
        cleanupModel.update(current => ({
          owner: current.owner === windowId ? null : current.owner,
          byWindowId: {
            ...current.byWindowId,
            ...(windowId ? { [windowId]: { windowId, modal: idleBranchCleanupModalState() } } : {}),
          },
        }));
        if (operationId) {
          send({ kind: "clear_branch_cleanup_status", id: windowId, operation_id: operationId });
        }
      }

      function runBranchCleanup(windowId) {
        const state = ensureBranchListState(windowId);
        const branches = Array.from(state.cleanupSelected);
        if (branches.length === 0) {
          state.notice = "Select at least one branch for cleanup";
          renderBranches(windowId);
          return;
        }
        state.notice = "";
        const operationId = newBranchCleanupOperationId(windowId);
        updateCleanupState(windowId, {
          stage: "running",
          progress: initialBranchCleanupProgress(branches),
          results: [],
          operationId,
          connectionInterrupted: false,
        });
        const options = {
          delete_remote: state.cleanupOptions.deleteRemote,
          force_filesystem_delete: state.cleanupOptions.forceFilesystemDelete,
          operation_id: operationId,
        };
        if (windowId === WORKSPACE_CLEANUP_WINDOW_ID) {
          send({ kind: "run_workspace_cleanup", branch: branches[0], ...options });
        } else {
          send({ kind: "run_branch_cleanup", id: windowId, branches, ...options });
        }
      }

      function branchCleanupResultSummary(results) {
        const counts = { success: 0, partial: 0, failed: 0 };
        for (const result of results || []) {
          counts[result.status] = (counts[result.status] || 0) + 1;
        }
        return `success ${counts.success} · partial ${counts.partial} · failed ${counts.failed}`;
      }

      function renderBranchCleanupModal() {
        const windowId = cleanupModel.read().owner;
        const local = windowId ? ensureBranchListState(windowId) : null;
        const state = local ? {
          ...local,
          cleanupModal: {
            ...readBranchCleanupState(windowId),
            kept: local.cleanupKept,
            // These controls remain local and do not trigger lifecycle renders.
            get deleteRemote() { return local.cleanupOptions.deleteRemote; },
            set deleteRemote(value) { local.cleanupOptions.deleteRemote = value; },
            get forceFilesystemDelete() { return local.cleanupOptions.forceFilesystemDelete; },
            set forceFilesystemDelete(value) { local.cleanupOptions.forceFilesystemDelete = value; },
          },
        } : null;
        const selectedEntries = windowId
          ? selectedBranchCleanupEntries(windowId)
          : [];
        renderBranchCleanupModalView({
          modalEl: branchCleanupModal,
          dialogEl: branchCleanupDialog,
          windowId,
          state,
          selectedEntries,
          resultSummary: branchCleanupResultSummary,
          mergeTargetText: cleanupMergeTargetText,
          riskLabels: cleanupRiskLabels,
          onCancel: () => closeBranchCleanupModal(windowId),
          onSubmit: () => runBranchCleanup(windowId),
          onDeleteRemoteToggle: (checked) => {
            if (state) {
              state.cleanupModal.deleteRemote = checked;
              renderBranchCleanupModal();
            }
          },
          onForceFilesystemDeleteToggle: (checked) => {
            if (state) {
              state.cleanupModal.forceFilesystemDelete = checked;
              renderBranchCleanupModal();
            }
          },
        });
      }

      function renderBranchCleanupOwner(windowId) {
        const element = windowMap.get(windowId);
        if (element?.querySelector(".branch-list")) {
          renderBranches(windowId, false);
          return;
        }
        const modal = readBranchCleanupState(windowId);
        // Opening/starting locally must retain the trigger node for Cancel's
        // focus restoration. Backend progress, results and interruptions keep
        // the existing Workspace refresh behavior.
        if (modal?.stage === "result" || modal?.progress?.current || modal?.connectionInterrupted) {
          renderWorkspaceWindows();
        }
      }
      // SPEC-3064 Phase 3 (E6b): Branches window mount moved verbatim from
      // app.js mountWindowBody (surface === "branches" branch).
      function mountBranchesWindow(windowData, body) {
          body.innerHTML = `
            <div class="branch-list-root">
              <div class="branch-toolbar workspace-toolbar is-stacked">
                <div class="branch-toolbar-main workspace-toolbar-main">
                  <div class="branch-heading">Repository branches</div>
                  <div class="branch-filter-group">
                    <button class="branch-filter-button" type="button" data-branch-filter="local">Local</button>
                    <button class="branch-filter-button" type="button" data-branch-filter="remote">Remote</button>
                    <button class="branch-filter-button" type="button" data-branch-filter="all">All</button>
                  </div>
                </div>
                <div class="branch-toolbar-actions workspace-toolbar-actions">
                  <div class="branch-selection-actions">
                    <button class="wizard-button branch-cleanup-trigger" type="button" data-action="open-branch-cleanup">Clean Up</button>
                  </div>
                  <button class="icon-button" data-action="refresh-branches" aria-label="Refresh branches">↻</button>
                </div>
              </div>
              <div class="branch-notice" hidden></div>
              <div class="branch-scroll workspace-scroll">
                <div class="branch-list"></div>
              </div>
            </div>
          `;
          body.addEventListener("mousedown", () => {
            focusWindowLocally(windowData.id);
            sendWindowFocus(windowData.id);
          });
          body
            .querySelector("[data-action='refresh-branches']")
            .addEventListener("click", (event) => {
              event.stopPropagation();
              const state = ensureBranchListState(
                windowData.id,
              );
              state.error = "";
              state.notice = "";
              requestBranches(windowData.id);
              renderBranches(windowData.id);
            });
          for (const button of body.querySelectorAll("[data-branch-filter]")) {
            button.addEventListener("click", (event) => {
              event.stopPropagation();
              const state = ensureBranchListState(
                windowData.id,
              );
              state.filter = button.dataset.branchFilter;
              renderBranches(windowData.id);
            });
          }
          body
            .querySelector("[data-action='open-branch-cleanup']")
            .addEventListener("click", (event) => {
              event.stopPropagation();
              openBranchCleanupModal(
                windowData.id,
              );
            });
          const state = ensureBranchListState(
            windowData.id,
          );
          if (state.entries.length === 0 && !state.loading && !state.error) {
            requestBranches(windowData.id);
          }
          renderBranches(windowData.id);
          return;
      }

      // Window removal releases the canonical cleanup snapshot and active owner.
      function clearBranchCleanupForWindow(windowId) {
        cleanupModel.update(current => {
          if (!current.byWindowId[windowId]) return current;
          const byWindowId = { ...current.byWindowId };
          delete byWindowId[windowId];
          return { owner: current.owner === windowId ? null : current.owner, byWindowId };
        });
      }

      // Cleanup lifecycle and branch errors commit shared data; branch list
      // inventory/telemetry remain on their existing migration boundary.
      function applyBranchCleanupReceiveEvent(event) {
        switch (event.kind) {
          case "branch_cleanup_result": {
            const state = ensureBranchListState(event.id);
            const modal = readBranchCleanupState(event.id) || idleBranchCleanupModalState();
            if (branchCleanupEventIsStale(modal, event)) break;
            state.cleanupSelected.clear();
            updateCleanupState(event.id, {
              open: true,
              stage: "result",
              results: event.results || [],
              connectionInterrupted: false,
              operationId: event.operation_id || modal.operationId,
            });
            break;
          }
          case "branch_cleanup_progress": {
            const modal = readBranchCleanupState(event.id) || idleBranchCleanupModalState();
            if (branchCleanupEventIsStale(modal, event) ||
                !branchCleanupProgressIsAdoptable(modal, event)) break;
            updateBranchCleanupProgress(event.id, event);
            break;
          }
          case "branch_error": {
            branchErrorModel.update(() => ({ windowId: event.id, message: event.message }));
            break;
          }
          default:
            break;
        }
      }

      // Synchronous notification preserves Resume settlement and cleanup priority.
      // Only the latest receipt is retained; a repeated message still notifies.
      branchErrorModel.subscribe(state => state, error => {
        if (!error) return;
        launchPending.settleWhere("branch:");
        const state = ensureBranchListState(error.windowId);
        state.loading = false;
        if (failRunningBranchCleanup(error.windowId, error.message)) return;
        if (state.receivedFreshEntries) {
          state.notice = error.message;
          state.error = "";
        } else {
          state.error = error.message;
        }
        renderBranches(error.windowId);
      });

      // Stable active-window selectors isolate unrelated changes. Separate
      // subscribers keep one view's failure from preventing the other update.
      cleanupModel.subscribe(
        state => state.byWindowId[state.owner] || null,
        () => renderBranchCleanupModal(),
      );
      cleanupModel.subscribe(
        state => state.byWindowId[state.owner] || null,
        owner => { if (owner) renderBranchCleanupOwner(owner.windowId); },
      );

      return {
        branchListStateMap,
        readBranchCleanupState,
        ensureBranchListState,
        requestBranches,
        resyncBranches,
        renderBranches,
        syncBranchSelectionState,
        openBranchCleanupModal,
        closeBranchCleanupModal,
        renderBranchCleanupModal,
        updateBranchCleanupProgress,
        failRunningBranchCleanup,
        markRunningBranchCleanupConnectionInterrupted,
        syncRunningBranchCleanups,
        failLoadingBranchesOnConnectionLoss,
        openWorkspaceCleanup,
        openCheckedCleanup,
        mountBranchesWindow,
        clearBranchCleanupForWindow,
        applyBranchCleanupReceiveEvent,
      };
}
