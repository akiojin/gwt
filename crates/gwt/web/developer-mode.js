// Settings > Measurement > Developer Mode (SPEC developer-mode): detailed
// records of gwt's own work. They change what is recorded, never what gwt does.
//
// Nothing polls. The state is read when the tab opens, after every request and
// once when a running record reaches its end.

import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

const NOT_CONNECTED = say`Not connected to gwt. Try again once the connection is back.`;

/** `replies` holds gwt's latest answer; the socket only writes it there. */
export function createDeveloperMode({
  send, replies, scheduleTimeout = setTimeout.bind(globalThis), cancelTimeout = clearTimeout.bind(globalThis),
}) {
  const model = createUiStateStore({ status: null, text: null, error: "", pending: false });
  let request = 0;
  let shown = 0;
  let timer = null;

  function ask(action) {
    cancelTimeout(timer);
    request += 1;
    model.update(state => ({ ...state, pending: true, error: "" }));
    if (send({ kind: "developer_mode", request_id: request, ...action }) === "unavailable") {
      model.update(state => ({ ...state, pending: false, error: NOT_CONNECTED }));
    }
  }

  function apply(reply) {
    // A later press already asked for something newer.
    if (reply?.request_id !== request) return;
    const { status, document: text, error = "" } = reply;
    const { capture } = status;
    model.update(state => ({ status, error: error ?? "", pending: false, text: capture?.ended ? text ?? state.text : null }));
    if (shown && capture && !capture.ended) {
      const left = Date.parse(capture.started_at) + capture.seconds * 1000 - Date.now();
      timer = scheduleTimeout(() => ask({ action: "status" }), Math.max(left, 0) + 500);
    }
  }
  replies.subscribe(reply => reply, apply);

  const actions = Object.freeze({
    setEnabled: enabled => ask({ action: "set_enabled", enabled }),
    reserveNextStart: scope => ask({ action: "reserve_next_start", scope }),
    start: (scope, seconds) => ask({ action: "start_capture", scope, seconds }),
    stop: () => ask({ action: "stop_capture" }),
    review: () => ask({ action: "document" }),
    discard: () => ask({ action: "discard_capture" }),
  });

  return Object.freeze({
    /** Show it in `container` and read the state once. The returned function takes it away. */
    mount(container) {
      const host = createIslandContainer(container);
      const island = mountIsland("developer-mode", host, { store: model, actions });
      shown += 1;
      ask({ action: "status" });
      return () => {
        shown -= 1;
        if (!shown) cancelTimeout(timer);
        island.unmount();
        removeIslandContainer(host);
      };
    },
    /** What was on its way when the connection went is never answered. */
    connected() {
      if (!model.read().pending) return;
      if (shown) ask({ action: "status" });
      else model.update(state => ({ ...state, pending: false }));
    },
  });
}
