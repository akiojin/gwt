import { mountIsland } from "./react/islands.js";
import { createFocusTrap } from "./focus-trap.js";
import { createUiStateStore } from "./ui-state-store.js";

const focusReturnMap = new WeakMap();
const focusTrapMap = new WeakMap();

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

export function createOpenProjectPathForm(ownerDoc, onOpen) {
  const details = ownerDoc.createElement("details");
  const summary = ownerDoc.createElement("summary");
  summary.textContent = "Enter folder path…";
  const { wrapper, input } = labeledInput(ownerDoc, "", "Project folder path", "", "Full folder path", () => {
    submit.disabled = !input.value.trim();
  });
  input.dataset.openProjectPath = "";
  const submit = button(ownerDoc, "Open path", "wizard-button", () => {
    if (input.value.trim()) onOpen(input.value.trim());
  }, true);
  submit.dataset.openProjectSubmit = "";
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && input.value.trim()) { event.preventDefault(); onOpen(input.value.trim()); }
  });
  details.append(summary, wrapper, submit);
  return details;
}

export function createOpenProjectPathDialog(ownerDoc, { onChoose, onOpen }) {
  const model = createUiStateStore({ open: false, awaitingOpen: null, pending: false, message: "" });
  const node = (tag, className, text) => {
    const element = ownerDoc.createElement(tag);
    element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  };
  const modal = node("div", "modal-backdrop");
  modal.id = "open-project-path-modal";
  modal.setAttribute("aria-hidden", "true");
  const dialog = node("div", "modal-shell");
  dialog.setAttribute("role", "dialog");
  dialog.setAttribute("aria-modal", "true");
  dialog.setAttribute("aria-labelledby", "open-project-path-title");
  dialog.tabIndex = -1;
  const header = node("div", "modal-header");
  const title = node("h2", "", "Open Project");
  title.id = "open-project-path-title";
  header.append(title);
  const body = node("div", "modal-body");
  const status = node("p", "project-picker-copy", "");
  status.setAttribute("role", "status");
  status.hidden = true;
  const form = createOpenProjectPathForm(ownerDoc, (path) => {
    const requestId = globalThis.crypto?.randomUUID?.()
      ?? `open-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
    waitForOpen(path, requestId);
    onOpen(path, requestId);
  });
  form.open = true;
  body.append(status, form);
  const footer = node("div", "modal-footer");
  const choose = button(ownerDoc, "Choose Folder…", "wizard-button", onChoose);
  footer.append(button(ownerDoc, "Close", "text-button", hide), choose);
  dialog.append(header, body, footer);
  modal.append(dialog);
  function hide() { model.update(current => ({ ...current, open: false, awaitingOpen: null })); }
  function waitForOpen(path, requestId) {
    const input = form.querySelector('[data-open-project-path]');
    input.value = path;
    form.querySelector('[data-open-project-submit]').disabled = !path.trim();
    model.update(current => ({ ...current, open: true, awaitingOpen: requestId, message: "Opening project…" }));
  }
  function applyOpenProjectPathResultReceiveEvent(event) {
    model.update(current => {
      if (!current.awaitingOpen || event.request_id !== current.awaitingOpen || !["project_opened", "project_open_error"].includes(event.kind)) return current;
      return { ...current, awaitingOpen: null, open: event.kind !== "project_opened",
        message: event.kind === "project_open_error" ? event.message || "Could not open the project." : current.message };
    });
  }
  modal.addEventListener("click", (event) => { if (event.target === modal) hide(); });
  modal.addEventListener("keydown", (event) => {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); hide(); }
  });
  const unsubscribe = model.subscribe(current => current, current => {
    if (current.open && !modal.classList.contains("open")) openModal(modal, dialog, ownerDoc);
    if (!current.open && modal.classList.contains("open")) closeModal(modal, dialog);
    choose.textContent = current.pending ? "Choosing folder…" : "Choose Folder…";
    dialog.setAttribute("aria-busy", String(current.open && current.pending));
    status.textContent = current.message;
    status.hidden = !current.message;
  });
  return {
    modal,
    hide,
    waitForOpen,
    receive: applyOpenProjectPathResultReceiveEvent,
    dispose() { unsubscribe(); model.dispose(); },
    open() { model.update(current => ({ ...current, open: true })); },
    update(pending, message) {
      model.update(current => ({ ...current, pending: Boolean(pending),
        message: message || (pending ? "Choose a folder in the system dialog, or cancel to return." : "") }));
    },
  };
}

function button(ownerDoc, label, className, onClick, disabled = false) {
  const element = ownerDoc.createElement("button");
  element.type = "button";
  element.className = className;
  element.textContent = label;
  element.disabled = disabled;
  element.addEventListener("click", onClick);
  return element;
}

function labeledInput(ownerDoc, id, label, value, placeholder, onInput) {
  const wrapper = ownerDoc.createElement("label");
  wrapper.className = "clone-project-field";
  const text = ownerDoc.createElement("span");
  text.className = "clone-project-field-label";
  text.textContent = label;
  const input = ownerDoc.createElement("input");
  input.id = id;
  input.type = "text";
  input.value = value || "";
  input.placeholder = placeholder;
  input.spellcheck = false;
  input.addEventListener("input", () => onInput(input.value));
  wrapper.append(text, input);
  return { wrapper, input };
}

function closeModal(modalEl, dialogEl) {
  modalEl.classList.remove("open");
  modalEl.setAttribute("aria-hidden", "true");
  dialogEl.setAttribute("aria-busy", "false");
  const releaseTrap = focusTrapMap.get(modalEl);
  if (typeof releaseTrap === "function") {
    releaseTrap();
  }
  focusTrapMap.delete(modalEl);
  const returnEl = focusReturnMap.get(modalEl);
  if (returnEl && typeof returnEl.focus === "function") {
    try { returnEl.focus({ preventScroll: true }); }
    catch { returnEl.focus(); }
  }
  focusReturnMap.delete(modalEl);
}

function openModal(modalEl, dialogEl, ownerDoc) {
  const wasOpen = modalEl.classList.contains("open");
  if (!wasOpen) {
    focusReturnMap.set(modalEl, ownerDoc.activeElement);
  }
  modalEl.classList.add("open");
  modalEl.removeAttribute("aria-hidden");
  if (!wasOpen) {
    try { dialogEl.focus({ preventScroll: true }); }
    catch { dialogEl.focus(); }
    const release = createFocusTrap(dialogEl, { document: ownerDoc });
    focusTrapMap.set(modalEl, release);
  }
}

const cloneIslands = new WeakMap();

export function renderProjectCloneModal(props) {
  const { dialogEl } = props;
  const next = { ...props, createTrap: createFocusTrap };
  const island = cloneIslands.get(dialogEl);
  if (island) island.update(next);
  else cloneIslands.set(dialogEl, mountIsland("project-clone-modal", dialogEl, next));
}
