// gwt settings > PM: the name and icon of the Project Manager (work-slots
// FR-002, settings-and-profiles FR-048). Each choice is saved at once; what
// holds comes back to every page with the list on the left.

import { NOT_SENT } from "./connection-overlay.js";
import { mountIsland } from "./react/islands.js";
import { PM_COLORS, PM_DRAWINGS } from "./pm-look.js";
import { cropOf, drawCrop, openPicture } from "./project-picture.js";
import { createUiStateStore } from "./ui-state-store.js";

export function createPmLookSettings({ window, send, side, open = openPicture, draw = drawCrop }) {
  // `asked` changes were sent and `answered` came back; `saved` is the last answer.
  const store = createUiStateStore({ error: "", answered: 0, saved: false });
  let asked = 0;
  function receive({ error }) {
    store.update(state => ({ error: error || "", answered: state.answered + 1, saved: !error }));
  }
  // The number of this change, for whoever waits until gwt has it.
  function save(change) {
    asked += 1;
    store.update(state => ({ ...state, error: "" }));
    if (send({ kind: "set_pm_look", ...change }) === "unavailable") receive({ error: NOT_SENT });
    return asked;
  }
  // No answer comes any more, so nobody can say whether it was saved.
  function connectionLost() {
    if (asked === store.read().answered) return;
    store.update(() => ({ answered: asked, saved: false,
      error: "The connection was lost before gwt answered. Look at what is shown once it is back, and choose again if needed." }));
  }
  const actions = {
    setName: name => save({ name }),
    setLetter: color => save({ icon: { kind: "initial", ...(color && { color }) } }),
    setDrawing: id => save({ icon: { kind: "drawing", id } }),
    reset: () => save({ name: "", icon: { kind: "initial" } }),
    openPicture: file => open(window, file),
    cropOf,
    // Draws the part that was chosen and saves it. Rejects with a sentence.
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
