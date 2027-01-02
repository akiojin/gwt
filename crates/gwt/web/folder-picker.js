import { createUiStateStore } from "./ui-state-store.js";
import { say, said } from "./say.js";

// The system's folder dialog. One may be open for each page.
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
          feedback: { message: said(event.message ?? "") } };
      }
      if (!pending || event.purpose !== pending.purpose) return current;
      if (event.kind === "picker_started") {
        return pending.request_id === null
          ? { ...current, pending: { ...pending, request_id: event.request_id } } : current;
      }
      if (pending.request_id === null || event.request_id !== pending.request_id) return current;
      if (!["picker_selected", "picker_cancelled", "picker_error"].includes(event.kind)) return current;
      return { ...current, pending: null,
        feedback: { message: event.kind === "picker_error" ? said(event.message ?? "") : "" },
        selected: event.kind === "picker_selected" ? event : current.selected };
    });
    return true;
  }

  return {
    begin(purpose) {
      if (model.read().pending) {
        model.update(current => ({ ...current,
          feedback: { message: say`A folder picker is already open. Finish or cancel it first.` },
        }));
        return false;
      }
      model.update(current => ({ ...current, pending: { purpose, request_id: null }, feedback: { message: "" } }));
      send({ kind: "select_clone_project_parent" });
      return true;
    },
    receive: applyFolderPickerReceiveEvent,
    connectionLost() { model.update(current => ({ ...current, pending: null, feedback: { message: "" } })); },
    dispose() { unsubscribeChanges(); unsubscribeSelected(); model.dispose(); },
  };
}
