// A window keeps its element for as long as it is open: moving it keeps its
// terminal, its scroll position and what was typed into it.
export function parkLiveView(element, parking) {
  parking.appendChild(element);
}

// Answers whether the window had to move to get here.
export function showLiveView(element, place) {
  const moved = element.parentElement !== place;
  if (moved) place.appendChild(element);
  element.hidden = false;
  return moved;
}
