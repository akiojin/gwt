// The page of a project that is not open or cannot start, and the change of a folder's layout.
// Shared catalog navigation lives in app.js and the Agents/Works surfaces.
import { renderMigrationModal as renderMigrationModalView } from "/migration-modal.js";
import { createFolderPickerController } from "/folder-picker.js";
import { createUiStateStore } from "/ui-state-store.js";
import { shownPath } from "/home-path.js";
import { mountIsland, setCovered } from "/react/islands.js";

function shouldTriggerOpenFolderHotkey(event, { modalOpen = false } = {}) {
  const target = event?.target;
  return Boolean(event && !event.repeat && (event.metaKey || event.ctrlKey)
    && !event.shiftKey && !event.altKey && !modalOpen
    && !target?.closest?.('input, textarea, select, [contenteditable="true"]')
    && (String(event.key || '').toLowerCase() === 'o' || event.code === 'KeyO'));
}

export function createProjectShellSurface({
  send,
  getAppState,
  getProjectError,
  isProjectAwaited = () => false,
  activeProjectTab,
  migrationModal,
  migrationDialog,
  scheduleFrame,
  isModalOpen = () => false,
  onAddProject,
  onLeaveProject,
  signal,
}) {
      // The screen without a project, and the one for a folder gwt cannot work in.
      const entryModel = createUiStateStore({ shown: false, opening: false, error: "", recent: [], setup: null });

      // SPEC-1934 US-6: state for the migration confirmation / progress modal.
      // `tabId` identifies which tab the active migration belongs to so a
      // multi-project frontend never mixes events from different repos.
      const migrationModel = createUiStateStore({
        open: false,
        stage: "confirm", // "confirm" | "running" | "error"
        tabId: null,
        projectRoot: "",
        branch: null,
        hasDirty: false,
        lockedWorktrees: [],
        hasSubmodules: false,
        phase: "confirm",
        percent: 0,
        message: "",
        recovery: "",
      }, { scheduleFrame });
      let renderedMigrationSnapshot = null;
      // What the screen that asked does with the folder.
      let folderChosen = null;
      function chooseFolder(onChosen) {
        const begun = folderPicker.begin("clone_parent");
        if (begun) folderChosen = onChosen;
        return begun;
      }

      const folderPicker = createFolderPickerController({
        send,
        onChange: (pending, message) => { if (!pending) folderChosen?.(null, message); },
        onSelected: event => {
          folderChosen?.(event.path);
          folderChosen = null;
        },
      });

      function applyPickerReceiveEvent(event) { return folderPicker.receive(event); }
      const hubConnectionLost = () => folderPicker.connectionLost();

      // Recent projects are read only while they show.
      function renderProjectPicker(activeTab = activeProjectTab()) {
        const shown = !activeTab, error = getProjectError() || "";
        const opening = shown && !error && isProjectAwaited();
        const recent = shown ? (getAppState()?.recent_projects || []).slice(0, 12).map(({ title, kind, path }) => ({ title, kind, path })) : null;
        entryModel.update(current => {
          const same = !recent || (recent.length === current.recent.length
            && recent.every((project, index) => Object.keys(project).every(key => project[key] === current.recent[index][key])));
          if (same && current.shown === shown && current.opening === opening && current.error === error) return current;
          return { ...current, shown, opening, error, recent: same ? current.recent : recent };
        });
      }

      function renderProjectOnboarding(tab) {
        const setup = tab && tab.kind !== "git" ? { kind: tab.kind || "", root: shownPath(tab.project_root) } : null;
        entryModel.update(current => setup?.kind === current.setup?.kind && setup?.root === current.setup?.root ? current : { ...current, setup });
      }

      // Migration receivers and local actions commit data; this view reads
      // the same immutable snapshot; only running progress waits for a frame.
      function renderMigrationModal() {
        if (!migrationModal || !migrationDialog) return;
        const migrationModalState = migrationModel.read();
        renderMigrationModalView({
          modalEl: migrationModal,
          dialogEl: migrationDialog,
          state: { migrationModal: { ...migrationModalState, projectRoot: shownPath(migrationModalState.projectRoot) } },
          // "restore" and "keep" are for a change that stopped half way (FR-065).
          onMigrate: recover => {
            if (!migrationModalState.tabId) return;
            const tabId = migrationModalState.tabId;
            migrationModel.update(current => ({
              ...current, stage: "running", phase: recover ? "rolled_back" : "validate", percent: 0,
            }));
            send({ kind: "start_migration", tab_id: tabId, ...(recover && { recover }) });
          },
          // SPEC-1934 FR-064: the folder stays as it is, and so does the
          // question: nothing is sent, and this page is left behind.
          onLeave: () => onLeaveProject(),
        });
        renderedMigrationSnapshot = migrationModalState;
      }

      // SPEC-3064 Phase 3 (E7): receive() bodies for the migration events.
      // The case arms stay in app.js as thin delegates.
      function applyMigrationReceiveEvent(event) {
        const migrationModalState = migrationModel.read();
        switch (event.kind) {
          case "migration_detected": {
            // SPEC-1934 US-6.1: server says a project tab needs migration.
            migrationModel.update(() => ({
              open: true,
              stage: "confirm",
              tabId: event.tab_id,
              projectRoot: event.project_root || "",
              branch: event.branch || null,
              hasDirty: Boolean(event.has_dirty),
              lockedWorktrees: event.locked_worktrees || [],
              hasSubmodules: Boolean(event.has_submodules),
              phase: "confirm",
              percent: 0,
              message: "",
              recovery: "",
            }));
            break;
          }
          case "migration_progress": {
            // Phase tick from execute_migration. Ignore if the modal already
            // closed (e.g. user pressed Quit) so we never re-open it.
            if (
              !migrationModalState.open ||
              migrationModalState.tabId !== event.tab_id
            ) {
              break;
            }
            migrationModel.update(current => ({
              ...current,
              stage: "running",
              phase: event.phase || "confirm",
              percent: Number.isFinite(event.percent) ? event.percent : 0,
            }));
            break;
          }
          case "migration_done": {
            if (migrationModalState.tabId === event.tab_id) {
              migrationModel.update(current => ({
                ...current, open: false, stage: "confirm", percent: 0,
              }));
            }
            break;
          }
          case "migration_error": {
            if (migrationModalState.tabId !== event.tab_id) break;
            migrationModel.update(current => ({
              ...current, open: true, stage: "error",
              phase: event.phase || "error",
              message: event.message || "", recovery: event.recovery || "",
            }));
            break;
          }
          default:
            break;
        }
      }

      // SPEC-3064 Phase 3 (E7): the migration branch of the app.js global
      // Esc handler. Returns true when the open migration modal consumed
      // the event so the caller stops walking the remaining branches.
      function handleMigrationModalEscape(event) {
        if (migrationModel.read().open) {
          // SPEC-1934 US-7 / FR-032: the confirmation modal is never skipped.
          // Esc no longer routes to skip — at the confirm stage it is
          // swallowed (so the user can't bypass migration), at the error
          // stage it dismisses the failure UI without flipping
          // migration_pending so the next Open Project re-presents Accept.
          // Files that are not back yet are never dismissed that way (FR-065).
          if (migrationModel.read().stage === "error"
            && !["interrupted", "partial", "by_hand"].includes(migrationModel.read().recovery)) {
            migrationModel.update(current => ({
              ...current, open: false, stage: "confirm", message: "", recovery: "",
            }));
          }
          event.preventDefault();
          return true;
        }
        return false;
      }

      function projectShellModalOrDropdownOpen() {
        return (
          Boolean(isModalOpen?.()) ||
          migrationModel.read().open
        );
      }

      // SPEC-2013 US-10 / FR-025: Cmd+O (mac) / Ctrl+O (Windows/Linux) goes to
      // the screen that adds a project, as "Open a project" in the navigation does.
      function handleOpenFolderHotkey(event) {
        if (
          !shouldTriggerOpenFolderHotkey(event, {
            modalOpen: projectShellModalOrDropdownOpen(),
          })
        ) {
          return false;
        }
        event.preventDefault();
        onAddProject();
        return true;
      }

      // SPEC-2013 Phase 8: the standalone Open Project split-button was retired.
      // Projects are added on the Hub's own screen (HUB_OPEN_URL_PATH).
      let entryIsland = null;
      const unsubscribeEntry = entryModel.subscribe(state => Boolean(state.shown || state.setup),
        covered => setCovered(document.getElementById("split-surfaces"), covered));
      function installProjectShellChrome() {
        entryIsland = mountIsland("project-entry", document.getElementById("project-entry"), {
          store: entryModel, onAdd: onAddProject,
          onOpen: path => send({ kind: "reopen_recent_project", path }),
        });

        window.addEventListener(
          "keydown",
          (event) => {
            handleOpenFolderHotkey(event);
          },
          { capture: true, signal },
        );
      }

      // Keep open/close, actions and stage transitions synchronous. During a
      // run, progress changes share one frame and pull the latest snapshot.
      const unsubscribeMigration = migrationModel.subscribe(
        state => state.open && state.stage === "running" ? null : state,
        () => renderMigrationModal(),
      );
      const unsubscribeMigrationFrame = migrationModel.subscribeFrame(state => state, state => {
        if (state !== renderedMigrationSnapshot) renderMigrationModal();
      });
      return {
        dispose() { unsubscribeEntry(); unsubscribeMigration(); unsubscribeMigrationFrame(); folderPicker.dispose(); entryIsland?.unmount(); entryModel.dispose(); },
        renderProjectPicker,
        renderProjectOnboarding,
        applyPickerReceiveEvent,
        chooseFolder,
        hubConnectionLost,
        applyMigrationReceiveEvent,
        handleMigrationModalEscape,
        installProjectShellChrome,
      };
}
