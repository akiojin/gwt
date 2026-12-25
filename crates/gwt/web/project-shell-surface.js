// Project picker/onboarding, Open/Clone project dialogs and migration chrome.
// Shared catalog navigation lives in app.js and the Agents/Works surfaces.
import { renderMigrationModal as renderMigrationModalView } from "/migration-modal.js";
import { renderProjectCloneModal as renderProjectCloneModalView, createFolderPickerController, createOpenProjectPathDialog } from "/project-clone-modal.js";
import { createUiStateStore } from "/ui-state-store.js";
import { mountIsland, placeIslandContainer } from "/react/islands.js";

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
  activeProjectTab,
  cloneProjectModal,
  cloneProjectDialog,
  migrationModal,
  migrationDialog,
  scheduleFrame,
  isModalOpen = () => false,
}) {
      // The screen without a project, and the one for a folder gwt cannot work in.
      const entryModel = createUiStateStore({ shown: false, error: "", recent: [], choosing: false, setup: null });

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
      // Draft edits are model updates too, but do not rebuild focused inputs.
      const cloneProjectModel = createUiStateStore({
        form: { url: "", parentPath: "", query: "" },
        modal: {
          open: false,
          mode: "url",
          repositories: [],
          selectedRepositoryUrl: "",
          searching: false,
          cloning: false,
          progress: "",
          error: "",
        },
      }, { scheduleFrame });
      let observedCloneState = null;
      let renderedCloneSnapshot = null;

      function sendOpenProjectDialog() {
        openPathDialog.open();
        folderPicker.begin("open");
      }

      const openPathDialog = createOpenProjectPathDialog(document, {
        onChoose: () => folderPicker.begin("open"),
        onOpen: (path, request_id) => send({ kind: "reopen_recent_project", path, request_id }),
      });

      // What a screen other than the clone dialog does with the folder.
      let folderChosen = null;
      function chooseFolder(onChosen) {
        const begun = folderPicker.begin("clone_parent");
        if (begun) folderChosen = onChosen;
        return begun;
      }

      const folderPicker = createFolderPickerController({
        send,
        onChange: (pending, message) => {
          if (!pending) folderChosen?.(null, message);
          openPathDialog.update(pending, message);
          entryModel.update(current => ({ ...current, choosing: Boolean(pending) }));
          cloneProjectModel.update(current => ({ ...current,
            modal: { ...current.modal, pickerPending: Boolean(pending), pickerMessage: message },
          }));
        },
        onSelected: (event) => {
          if (event.purpose === "open") openPathDialog.waitForOpen(event.path, `picker:${event.request_id}`);
          if (event.purpose === "clone_parent" && folderChosen) {
            folderChosen(event.path);
            folderChosen = null;
          } else if (event.purpose === "clone_parent") {
            cloneProjectModel.update(current => ({
              form: { ...current.form, parentPath: event.path },
              modal: { ...current.modal, error: "" },
            }));
          }
        },
      });

      function applyPickerReceiveEvent(event) { return folderPicker.receive(event); }
      function applyProjectOpenReceiveEvent(event) { openPathDialog.receive(event); }
      function hubConnectionLost() {
        folderPicker.connectionLost();
        // The answer to a running clone went to the connection that closed.
        if (!cloneProjectModel.read().modal.cloning) return;
        cloneProjectModel.update(current => ({ ...current,
          modal: { ...current.modal, cloning: false, progress: "",
            error: "Connection lost while cloning. Check the project list before retrying." },
        }));
      }

      function openCloneProjectModal() {
        cloneProjectModel.update(current => ({ ...current,
          modal: { ...current.modal, open: true, error: "", progress: "" },
        }));
        if (!cloneProjectModel.read().form.parentPath) send({ kind: "get_machine_settings" });
      }

      // Where this computer puts new projects is where a clone starts from.
      function proposeCloneParent(folder) {
        const { form, modal } = cloneProjectModel.read();
        if (!modal.open || modal.cloning || form.parentPath || !folder) return;
        cloneProjectModel.update(current => ({ ...current, form: { ...current.form, parentPath: folder } }));
      }

      function closeCloneProjectModal() {
        if (cloneProjectModel.read().modal.cloning) return;
        cloneProjectModel.update(current => ({ ...current,
          modal: { ...current.modal, open: false, searching: false, error: "", progress: "" },
        }));
      }

      function resyncCloneProjectSearch(replayedQueries = []) {
        const { form, modal } = cloneProjectModel.read();
        const query = form.query.trim();
        if (!modal.open || !modal.searching || modal.cloning) return;
        if (!query) {
          cloneProjectModel.update(current => ({ ...current, modal: { ...current.modal, searching: false } }));
        } else if (!replayedQueries.includes(query)) {
          send({ kind: "github_repository_search", query });
        }
      }

      function renderProjectCloneModal() {
        if (!cloneProjectModal || !cloneProjectDialog) return;
        const { form, modal } = cloneProjectModel.read();
        renderProjectCloneModalView({
          modalEl: cloneProjectModal,
          dialogEl: cloneProjectDialog,
          state: { ...modal, ...form },
          onClose: closeCloneProjectModal,
          onModeChange: (mode) => {
            cloneProjectModel.update(current => ({ ...current,
              modal: { ...current.modal, mode, error: "", progress: "" },
            }));
          },
          onUrlChange: (url) => {
            cloneProjectModel.update(current => ({ ...current, form: { ...current.form, url } }));
          },
          onParentSelect: () => { if (folderPicker.begin("clone_parent")) folderChosen = null; },
          onParentChange: (parentPath) => {
            cloneProjectModel.update(current => ({ ...current, form: { ...current.form, parentPath } }));
          },
          onSearchQueryChange: (query) => {
            cloneProjectModel.update(current => ({ ...current, form: { ...current.form, query } }));
          },
          onSearch: () => {
            const query = cloneProjectModel.read().form.query.trim();
            if (!query) return;
            cloneProjectModel.update(current => ({ ...current,
              modal: { ...current.modal, searching: true, error: "" },
            }));
            send({ kind: "github_repository_search", query });
          },
          onRepositorySelect: (url) => {
            cloneProjectModel.update(current => ({
              form: { ...current.form, url },
              modal: { ...current.modal, selectedRepositoryUrl: url, error: "" },
            }));
          },
          onClone: () => {
            const { form, modal } = cloneProjectModel.read();
            const url = (modal.mode === "search" ? modal.selectedRepositoryUrl : form.url).trim();
            const parentPath = form.parentPath.trim();
            if (!url || !parentPath) {
              cloneProjectModel.update(current => ({ ...current,
                modal: { ...current.modal, error: !url
                  ? "Select or enter a repository URL."
                  : "Choose a destination parent folder." },
              }));
              return;
            }
            cloneProjectModel.update(current => ({ ...current,
              modal: { ...current.modal, cloning: true, progress: "Cloning repository...", error: "" },
            }));
            send({ kind: "clone_project_start", url, parent_path: parentPath });
          },
        });
        renderedCloneSnapshot = modal;
      }

      // Recent projects are read only while they show.
      function renderProjectPicker(activeTab = activeProjectTab()) {
        const shown = !activeTab, error = getProjectError() || "";
        const recent = shown ? (getAppState()?.recent_projects || []).map(({ title, kind, path }) => ({ title, kind, path })) : null;
        entryModel.update(current => {
          const same = !recent || (recent.length === current.recent.length
            && recent.every((project, index) => Object.keys(project).every(key => project[key] === current.recent[index][key])));
          if (same && current.shown === shown && current.error === error) return current;
          return { ...current, shown, error, recent: same ? current.recent : recent };
        });
      }

      function renderProjectOnboarding(tab) {
        const setup = tab && tab.kind !== "git" ? { kind: tab.kind || "", root: tab.project_root || "" } : null;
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
          state: { migrationModal: migrationModalState },
          onMigrate: () => {
            if (!migrationModalState.tabId) return;
            const tabId = migrationModalState.tabId;
            migrationModel.update(current => ({
              ...current, stage: "running", phase: "validate", percent: 0,
            }));
            send({ kind: "start_migration", tab_id: tabId });
          },
          // SPEC-1934 US-7 / FR-032: only the error stage exposes a dismissal
          // affordance ("Close"), and it must not flip migration_pending —
          // the tab keeps its pending status so the next Open Project shows
          // the Accept-only modal again.
          onClose: () => {
            migrationModel.update(current => ({
              ...current, open: false, stage: "confirm", message: "", recovery: "",
            }));
          },
        });
        renderedMigrationSnapshot = migrationModalState;
      }

      // SPEC-3064 Phase 3 (E7): receive() bodies for the clone-project /
      // GitHub repository search events. The case arms stay in app.js as
      // thin delegates.
      function applyCloneProjectReceiveEvent(event) {
        cloneProjectModel.update(current => {
          const { form, modal } = current;
          switch (event.kind) {
            case "clone_project_parent_selected":
              return { form: { ...form, parentPath: event.path || "" },
                modal: { ...modal, error: "" } };
            case "github_repository_search_results":
              if (event.query !== form.query.trim()) return current;
              return { ...current, modal: { ...modal, repositories: event.repositories || [],
                selectedRepositoryUrl: "", searching: false, error: "" } };
            case "github_repository_search_error":
              if (event.query !== form.query.trim()) return current;
              return { ...current, modal: { ...modal, searching: false,
                error: event.message || "Repository search failed." } };
            case "clone_project_progress":
              return { ...current, modal: { ...modal, cloning: true,
                progress: event.message || "Cloning repository...", error: "" } };
            case "clone_project_done":
              return { ...current, modal: { ...modal, open: false, cloning: false,
                searching: false, progress: "", error: "" } };
            case "clone_project_error":
              return { ...current, modal: { ...modal, cloning: false,
                progress: "", error: event.message || "Clone failed." } };
            default:
              return current;
          }
        });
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
        if (migrationModal && migrationModal.classList.contains("open")) {
          // SPEC-1934 US-7 / FR-032: the confirmation modal is Accept-only.
          // Esc no longer routes to skip — at the confirm stage it is
          // swallowed (so the user can't bypass migration), at the error
          // stage it dismisses the failure UI without flipping
          // migration_pending so the next Open Project re-presents Accept.
          if (migrationModel.read().stage === "error") {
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
          document.getElementById("close-project-modal")?.classList.contains("open") ||
          openPathDialog.isOpen() ||
          cloneProjectModal?.classList.contains("open") ||
          migrationModal?.classList.contains("open")
        );
      }

      // SPEC-2013 US-10 / FR-025: Cmd+O (mac) / Ctrl+O (Windows/Linux) opens the
      // native folder dialog directly, recovering the one-press Open Folder the
      // retired split button's primary half used to give.
      function handleOpenFolderHotkey(event) {
        if (
          !shouldTriggerOpenFolderHotkey(event, {
            modalOpen: projectShellModalOrDropdownOpen(),
          })
        ) {
          return false;
        }
        event.preventDefault();
        sendOpenProjectDialog();
        return true;
      }

      // Project picker and onboarding entry points share the existing dialogs.
      //
      // SPEC-2013 Phase 8: the standalone Open Project split-button was retired.
      // Open Folder / Clone now live inside the consolidated `Projects ▾`
      // switcher (onOpenFolder / onCloneFromGithub above) and Open Folder is
      // also reachable via the Cmd+O / Ctrl+O hotkey (handleOpenFolderHotkey).
      let entryIsland = null;
      function installProjectShellChrome() {
        placeIslandContainer(openPathDialog.element, document.body);
        entryIsland = mountIsland("project-entry", document.getElementById("project-entry"), {
          store: entryModel, onChooseFolder: sendOpenProjectDialog, onClone: openCloneProjectModal,
          onOpen: path => send({ kind: "reopen_recent_project", path }),
        });

        window.addEventListener(
          "keydown",
          (event) => {
            handleOpenFolderHotkey(event);
          },
          true,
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
      // Only progress-only updates wait for a frame. Picker results and
      // actions stay synchronous, while draft-only changes never rebuild inputs.
      const unsubscribeClone = cloneProjectModel.subscribe(state => state, state => {
        const previous = observedCloneState;
        observedCloneState = state;
        if (previous && (
          state.form === previous.form && state.modal.open && previous.modal.open
          && state.modal.cloning && previous.modal.cloning
          && Object.keys(state.modal).every(key => key === "progress"
            || Object.is(state.modal[key], previous.modal[key]))
        )) return;
        renderProjectCloneModal();
      });
      const unsubscribeCloneFrame = cloneProjectModel.subscribeFrame(state => state.modal, modal => {
        if (modal !== renderedCloneSnapshot) renderProjectCloneModal();
      });

      return {
        dispose() { unsubscribeMigration(); unsubscribeMigrationFrame(); unsubscribeClone(); unsubscribeCloneFrame(); folderPicker.dispose(); openPathDialog.dispose(); entryIsland?.unmount(); entryModel.dispose(); },
        sendOpenProjectDialog,
        closeCloneProjectModal,
        resyncCloneProjectSearch,
        renderProjectPicker,
        renderProjectOnboarding,
        applyCloneProjectReceiveEvent,
        applyPickerReceiveEvent,
        chooseFolder,
        proposeCloneParent,
        applyProjectOpenReceiveEvent,
        hubConnectionLost,
        applyMigrationReceiveEvent,
        handleMigrationModalEscape,
        installProjectShellChrome,
      };
}
