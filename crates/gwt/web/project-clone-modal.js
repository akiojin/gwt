import { createLaunchOperationId } from "./launch-pending-controller.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

// One native picker may be pending on each client, across both entry points.
export function createFolderPickerController({ send, onChange, onSelected }) {
  const model = createUiStateStore({ pending: null, feedback: null, selected: null });
  // Request acknowledgement changes authority without rebuilding focused forms.
  const unsubscribeChanges = model.subscribe(current => current.feedback, feedback => {
    if (feedback) onChange(model.read().pending, feedback.message);
  });
  const unsubscribeSelected = model.subscribe(current => current.selected, event => {
    if (event) onSelected(event);
  });

  function applyFolderPickerReceiveEvent(event) {
    if (!event.kind?.startsWith("picker_")) return false;
    model.update(current => {
      const pending = current.pending;
      if (event.kind === "picker_busy") {
        return { ...current, pending: pending?.request_id === null ? null : pending,
          feedback: { message: event.message ?? "" } };
      }
      if (!pending || event.purpose !== pending.purpose) return current;
      if (event.kind === "picker_started") {
        return pending.request_id === null
          ? { ...current, pending: { ...pending, request_id: event.request_id } } : current;
      }
      if (pending.request_id === null || event.request_id !== pending.request_id) return current;
      if (!["picker_selected", "picker_cancelled", "picker_error"].includes(event.kind)) return current;
      return { ...current, pending: null,
        feedback: { message: event.kind === "picker_error" ? event.message ?? "" : "" },
        selected: event.kind === "picker_selected" ? event : current.selected };
    });
    return true;
  }

  return {
    begin(purpose) {
      if (model.read().pending) {
        model.update(current => ({ ...current,
          feedback: { message: "A folder picker is already open. Finish or cancel it first." },
        }));
        return false;
      }
      model.update(current => ({ ...current, pending: { purpose, request_id: null }, feedback: { message: "" } }));
      send({ kind: purpose === "open" ? "open_project_dialog" : "select_clone_project_parent" });
      return true;
    },
    receive: applyFolderPickerReceiveEvent,
    connectionLost() { model.update(current => ({ ...current, pending: null, feedback: { message: "" } })); },
    dispose() { unsubscribeChanges(); unsubscribeSelected(); model.dispose(); },
  };
}

// The element holds a field for a folder's path; the caller places it.
export function createOpenProjectPathForm(document, onOpen) {
  const element = createDetachedIslandContainer(document);
  mountIsland("open-project-path-form", element, { onOpen });
  return element;
}

export function createOpenProjectPathDialog(document, { onChoose, onOpen }) {
  const model = createUiStateStore({ open: false, awaitingOpen: null, pending: false, message: "", path: "" });
  const element = createDetachedIslandContainer(document);
  const edit = path => model.update(current => ({ ...current, path }));
  function hide() { model.update(current => ({ ...current, open: false, awaitingOpen: null })); }
  function waitForOpen(path, requestId) {
    model.update(current => ({ ...current, open: true, path, awaitingOpen: requestId, message: "Opening project…" }));
  }
  function applyOpenProjectPathResultReceiveEvent(event) {
    model.update(current => {
      if (!current.awaitingOpen || event.request_id !== current.awaitingOpen || !["project_opened", "project_open_error"].includes(event.kind)) return current;
      return { ...current, awaitingOpen: null, open: event.kind !== "project_opened",
        message: event.kind === "project_open_error" ? event.message || "Could not open the project." : current.message };
    });
  }
  const island = mountIsland("open-project-path-dialog", element, { store: model, onChoose, onEdit: edit, onClose: hide,
    onOpen(path) {
      const requestId = createLaunchOperationId("open");
      waitForOpen(path, requestId);
      onOpen(path, requestId);
    } });
  return {
    element,
    hide,
    waitForOpen,
    receive: applyOpenProjectPathResultReceiveEvent,
    dispose() { island.unmount(); model.dispose(); },
    isOpen: () => model.read().open,
    open() { model.update(current => ({ ...current, open: true })); },
    update(pending, message) {
      model.update(current => ({ ...current, pending: Boolean(pending),
        message: message || (pending ? "Choose a folder in the system dialog, or cancel to return." : "") }));
    },
  };
}

const cloneIslands = new WeakMap();

export function renderProjectCloneModal(props) {
  const { dialogEl } = props;
  const island = cloneIslands.get(dialogEl);
  if (island) island.update(props);
  else cloneIslands.set(dialogEl, mountIsland("project-clone-modal", dialogEl, props));
}
