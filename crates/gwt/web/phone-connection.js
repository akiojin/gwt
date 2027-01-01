// Settings > Phone connection (Issue #6476): turn it on, show a phone its
// code, allow the phone, and end a phone's access. Served only to the screen
// on this computer; agents have no command for it.

import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { qrPath } from "./qr-code.js";

const ENDPOINT = "/internal/mobile/panel";
// Asked only while the person waits for the next step of a pairing, or for the
// look at GitHub they asked for.
const WAITING_MS = 1_000;
// While it is on and looked at: whether a phone could connect, and why not.
const ON_MS = 5_000;
const MOVING = new Set(["preparing", "approve_at_github", "scan", "waiting"]);

const request = action => ({
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify(action),
  cache: "no-store",
});

export function createPhoneConnection({ window, project }) {
  const model = createUiStateStore({ view: null, qr: null, error: "", now: 0 });
  let shown = 0;
  let timer = null;
  let latest = 0;
  let drawn = null;

  // The code holds a key: it stays in this closure and reaches the page only
  // as a picture, or on the person's own clipboard.
  let code = "";
  const update = change => model.update(state => ({ ...state, ...change, now: Math.floor(Date.now() / 1000) }));

  function accept(view) {
    code = view.pairing.code ?? "";
    if (drawn?.code !== code) drawn = code ? { code, qr: qrPath(code) } : null;
    const { code: _key, ...pairing } = view.pairing;
    update({ view: { ...view, pairing }, qr: drawn?.qr ?? null, error: "" });
  }

  async function act(action) {
    const mine = (latest += 1);
    window.clearTimeout(timer);
    let answer;
    try {
      const response = await window.fetch(ENDPOINT, request(action));
      const body = await response.json().catch(() => ({}));
      answer = response.ok ? { view: body } : { error: body.error || "gwt could not do this. Try again." };
    } catch {
      answer = { error: "Not connected to gwt. Try again once the connection is back." };
    }
    // A later press already asked for something newer.
    if (mine !== latest) return;
    if (answer.view) accept(answer.view);
    else update({ error: answer.error });
    look();
  }

  function look() {
    window.clearTimeout(timer);
    if (!shown || !(moving() || (model.read().view?.enabled && !window.document.hidden))) return;
    const { link, widening } = model.read().view;
    const soon = moving() || link.looking_again || widening?.asking;
    timer = window.setTimeout(() => act({ action: "status" }), soon ? WAITING_MS : ON_MS);
  }

  const moving = () => MOVING.has(model.read().view?.pairing.stage) || !!model.read().view?.resuming?.again;

  const actions = Object.freeze({
    turnOn: () => act({ action: "enable" }),
    turnOff: () => act({ action: "disable" }),
    pair(createRepository = false) {
      const key = project();
      if (!key) return update({ error: "Open a project first. The phone starts with it, and sees the others too." });
      return act({ action: "pair", project: key, create_repository: createRepository });
    },
    cancelPairing: () => act({ action: "cancel_pairing" }),
    approve: requestId => act({ action: "approve", request_id: requestId }),
    refuse: requestId => act({ action: "refuse", request_id: requestId }),
    endAccess: deviceId => act({ action: "revoke", device_id: deviceId }),
    allowAllProjects: deviceId => act({ action: "allow_all_projects", device_id: deviceId }),
    removeKeys: () => act({ action: "remove_keys" }),
    lookAgain: () => act({ action: "look_again" }),
    keysChecked: () => act({ action: "keys_checked" }),
    fixedPort: on => act({ action: "fixed_port", on }),
    copyCode: () => window.navigator.clipboard.writeText(code),
  });

  return Object.freeze({
    model,
    actions,
    /// Show the panel in `container` and read the state once. The returned
    /// function takes it away again.
    mount(container) {
      const host = createIslandContainer(container);
      const island = mountIsland("phone-connection", host, { store: model, actions });
      shown += 1;
      act({ action: "status" });
      // Closing the tab leaves the code too.
      const left = () => moving() && window.fetch(ENDPOINT, { ...request({ action: "cancel_pairing" }), keepalive: true });
      window.addEventListener("pagehide", left);
      const back = () => !window.document.hidden && act({ action: "status" });
      window.document.addEventListener("visibilitychange", back);
      return () => {
        window.document.removeEventListener("visibilitychange", back);
        window.removeEventListener("pagehide", left);
        shown -= 1;
        island.unmount();
        removeIslandContainer(host);
        if (shown) return;
        window.clearTimeout(timer);
        // A code left on a screen nobody looks at could be photographed.
        if (moving()) actions.cancelPairing();
      };
    },
  });
}
