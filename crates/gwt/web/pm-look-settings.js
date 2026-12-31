// gwt settings > PM: the name and icon of the Project Manager (work-slots
// FR-002, settings-and-profiles FR-048). Each choice is saved at once; what
// holds comes back to every page with the list on the left.

import { NOT_SENT } from "./connection-overlay.js";
import { mountIsland } from "./react/islands.js";
import { PM_COLORS, PM_DRAWINGS } from "./pm-look.js";
import { cropOf, drawCrop, openPicture } from "./project-picture.js";
import { createUiStateStore } from "./ui-state-store.js";

export function createPmLookSettings({ window, send, side, open = openPicture, draw = drawCrop }) {
  const store = createUiStateStore({ error: "" });
  const waiting = []; // What was asked for, in the order the answers come.
  function receive({ error }) {
    store.update(() => ({ error: error || "" }));
    waiting.shift()?.(!error);
  }
  // Whether gwt has saved it.
  function save(change) {
    store.update(() => ({ error: "" }));
    return new Promise(done => {
      waiting.push(done);
      if (send({ kind: "set_pm_look", ...change }) !== "unavailable") return;
      waiting.pop();
      store.update(() => ({ error: NOT_SENT }));
      done(false);
    });
  }
  // No answer comes any more, so nobody can say whether it was saved.
  function connectionLost() {
    if (!waiting.length) return;
    store.update(() => ({ error: "The connection was lost before gwt answered. Look at what is shown once it is back, and choose again if needed." }));
    for (const done of waiting.splice(0)) done(false);
  }
  const actions = {
    setName: name => save({ name }),
    setLetter: color => save({ icon: { kind: "initial", ...(color && { color }) } }),
    setDrawing: id => save({ icon: { kind: "drawing", id } }),
    reset: () => save({ name: "", icon: { kind: "initial" } }),
    openPicture: file => open(window, file),
    cropOf,
    // Draws the part that was chosen and saves it. Rejects with a sentence.
    // Answers whether it was saved.
    async usePicture(image, chosen) {
      const picture = await draw(window, image, chosen);
      return save({ icon: { kind: "picture", png: picture.split(",")[1] } });
    },
  };
  return {
    receive,
    connectionLost,
    mount(container) {
      const island = mountIsland("pm-look", container, { side, store, actions, colors: PM_COLORS, drawings: PM_DRAWINGS });
      return () => island.unmount();
    },
  };
}
