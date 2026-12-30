// The browser's Back and Forward go between the screens of one page
// (gui-full-refresh FR-010). The address stays as it is: it names the page,
// and the entry in the browser's history names the screen.
//
// A place is an object of plain values with a `screen`. `show(place)` brings a
// place back; `seen(place)` is told every time a screen comes up, whoever
// brought it up. `touched` says whether a person has used what the page shows.
export function createScreenHistory({ window, show, touched = () => window.navigator?.userActivation?.hasBeenActive !== false }) {
  const history = window.history;
  let current = null, restoring = false;
  const same = (one, other) => JSON.stringify(one) === JSON.stringify(other);
  // A window that is still being made has no id yet: it is the same screen.
  const filledIn = (before, after) => before.screen === after.screen && before.window === null;

  function seen(place) {
    if (!place?.screen || same(place, current)) return;
    // Screens that come up by themselves before anyone touched the page, or
    // while one is brought back, are not places a person came from.
    const chosen = current && !restoring && !filledIn(current, place)
      && touched();
    current = place;
    const state = { ...history?.state, gwtPlace: place };
    if (chosen) history?.pushState?.(state, "");
    else history?.replaceState?.(state, "");
  }

  function onPopState(event) {
    const place = event.state?.gwtPlace;
    if (!place?.screen) return;
    current = place;
    restoring = true;
    try { show(place); } finally { restoring = false; }
  }
  window.addEventListener?.("popstate", onPopState);
  return { seen, dispose: () => window.removeEventListener?.("popstate", onPopState) };
}
