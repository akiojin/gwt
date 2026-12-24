import { focusFirstEnabledButton, focusWithoutScroll } from "./focus.js";
import { scrollIntoCenter, scrollToEnd } from "./scroll.js";

// The window owns the root. React owns all of its children. Measure before
// publishing a snapshot, while the old scroll geometry is still available.
export function createPmChatHost(root) {
  const document = root.ownerDocument;
  let log, draft, focused;
  const following = node => node.scrollHeight - node.clientHeight - node.scrollTop <= 32;
  function reset() {
    if (draft) draft.value = "";
  }
  root.classList.add("pm-chat");
  return {
    log(node) { log = node; },
    input(node) { draft = node; },
    draft: () => draft?.value,
    clearDraft() { draft.value = ""; },
    focusDraft() { draft.focus(); },
    end: () => scrollToEnd(log),
    following: () => !log || following(log),
    reset,
    beforeUpdate() {
      const active = document.activeElement;
      if (root.contains(active) && active?.matches(".pm-chat__decision-options button, .pm-chat__task-detail-button, .pm-chat__task-criteria summary, .pm-chat__task-cancel *")) focused = active;
      else if (active && active !== document.body) focused = null;
    },
    afterUpdate() {
      if (!focused) return;
      if (focused.closest("[hidden]")?.matches(".pm-chat__task-cancel, .pm-chat__task-cancel button")) {
        root.querySelector(".pm-chat__task-detail button")?.focus();
      } else if (focused.disabled && root.contains(focused)) return;
      else if (root.contains(focused) && (!document.activeElement || document.activeElement === document.body)) focusWithoutScroll(focused);
      focused = null;
    },
    sync(view, revision) {
      root.classList.toggle("pm-chat--logs", view === "log");
      root.classList.toggle("pm-chat--chat", view === "chat");
      root.dataset.stateVersion = String(revision);
    },
    reveal(id) {
      const bubble = [...log.querySelectorAll(".pm-chat__bubble--user")].find(node => node.dataset.messageId === id);
      scrollIntoCenter(bubble);
      focusWithoutScroll(bubble);
      return Boolean(bubble);
    },
    focusNext() { focusFirstEnabledButton(log.querySelector(".pm-chat__decision")); },
    focusDetail(node) {
      node.scrollTop = 0;
      node.querySelector("h3").focus();
    },
    returnToTask(key) {
      const row = [...root.querySelectorAll(".pm-chat__task")].find(node => node.dataset.taskKey === key);
      (row?.querySelector(".pm-chat__task-detail-button") || root.querySelector(".pm-chat__tasks button")).focus();
    },
    dispose() {
      root.classList.remove("pm-chat", "pm-chat--logs", "pm-chat--chat");
    },
  };
}
