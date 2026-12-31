// notification-toast-center FR-029 / FR-031: this computer's notifications.
//
// Two parts of one state: whether the browser or gwt may notify (asked only by
// the user's press), and which notices do (kept by gwt in its settings). The
// Settings screen places `mount(container)`; the notification screen places
// the short form, which opens to the same rows.

import { createIslandContainer, mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

const LATER_KEY = "gwt:notifications:ask-later";

/**
 * One answer from the two permissions. gwt's own counts as given only where
 * the user had to give it (macOS); the server reports it as unavailable where
 * the system switches it on by itself.
 */
export function notificationPermission(browser, native) {
  if (browser === "granted" || native === "granted") return "on";
  if (browser === "default" || native === "undecided") return "undecided";
  return browser === "unsupported" && native !== "denied" ? "unavailable" : "blocked";
}

export function createNotificationSettings({ window: windowRef, send, onPermissionChange = () => {} }) {
  const browserPermission = () => windowRef.Notification?.permission || "unsupported";
  const model = createUiStateStore({
    browser: browserPermission(), native: null, permission: notificationPermission(browserPermission(), null),
    asking: false, offered: false, settings: null, error: null,
  });
  // The offer appears when a decision waits, and only while nothing is decided.
  let offerWanted = false;
  let unanswered = 0;
  const update = change => model.update(state => {
    const next = { ...state, ...change };
    next.permission = notificationPermission(next.browser, next.native);
    next.offered = offerWanted && next.permission === "undecided";
    return next;
  });

  function readLater() {
    try { return windowRef.localStorage.getItem(LATER_KEY) !== null; } catch { return false; }
  }

  // Reads both permissions again; the user can change either outside this page.
  function refresh() {
    update({ browser: browserPermission() });
    send({ kind: "native_notification_permission", ask: false });
    if (!model.read().settings) send({ kind: "get_notification_settings" });
  }

  const actions = Object.freeze({
    refresh,
    async turnOn() {
      if (model.read().asking) return;
      offerWanted = false;
      update({ asking: true });
      send({ kind: "native_notification_permission", ask: true });
      try {
        if (windowRef.Notification?.permission === "default") await windowRef.Notification.requestPermission();
      } catch {
        // The state shown below stays as the browser reports it.
      }
      update({ asking: false, browser: browserPermission() });
      onPermissionChange();
    },
    later() {
      try { windowRef.localStorage.setItem(LATER_KEY, "1"); } catch { /* asked again after a reload */ }
      offerWanted = false;
      update({});
    },
    save(change) {
      const { settings } = model.read();
      if (!settings) return;
      const next = { ...settings, ...change, quiet_hours: { ...settings.quiet_hours, ...change.quiet_hours } };
      if (send({ kind: "update_notification_settings", settings: next }) === "unavailable") {
        update({ error: say`Not connected to gwt. Try again once the connection is back.` });
        return;
      }
      unanswered += 1;
      update({ settings: next, error: null });
    },
  });

  return Object.freeze({
    model, actions, refresh,
    /** The full rows, or with `compact` a line that opens to them. */
    mount(container, { compact = false } = {}) {
      return mountIsland("notification-settings", createIslandContainer(container), { store: model, actions, compact });
    },
    mountOffer(container) {
      return mountIsland("notification-offer", createIslandContainer(container), { store: model, actions });
    },
    /** A notice waits for the user: offer once, while nothing is decided. */
    decisionArrived() {
      if (offerWanted || model.read().permission === "on" || readLater()) return;
      offerWanted = true;
      refresh();
    },
    applyNativePermission: native => update({ native }),
    // gwt answers with what it has, so a refused change goes back. An answer
    // to an earlier change does not undo a later one.
    applySettings({ settings, error = null }) {
      unanswered = Math.max(0, unanswered - 1);
      if (!unanswered || error) update({ settings, error });
    },
  });
}
