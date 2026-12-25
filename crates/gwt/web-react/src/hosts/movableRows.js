// Rows of a list that change places (hosts own imperative DOM, SPEC #6943).
// Every row carries `data-account`.
// Moves a row with its handle. The others make room; nothing is saved before
// the row is let go somewhere else.
export function dragRow(event, list, id, onDrop) {
  if (event.button) return;
  event.preventDefault();
  const handle = event.currentTarget;
  const rows = [...list.children];
  const from = rows.findIndex(row => row.dataset.account === id);
  // A row that is still sliding is measured where it comes to rest.
  for (const row of rows) for (const slide of row.getAnimations?.() || []) slide.finish();
  const boxes = rows.map(row => row.getBoundingClientRect());
  const { height, top } = boxes[from];
  let to = from;
  rows[from].dataset.dragging = "";
  handle.setPointerCapture(event.pointerId);
  const move = ({ clientY }) => {
    const shift = Math.max(boxes[0].top - top, Math.min(boxes.at(-1).bottom - top - height, clientY - event.clientY));
    const middle = top + height / 2 + shift;
    to = boxes.filter((box, index) => index !== from && box.top + box.height / 2 < middle).length;
    rows.forEach((row, index) => {
      const step = index > from && index <= to ? -height : index < from && index >= to ? height : 0;
      row.style.transform = index === from ? `translateY(${shift}px)` : step ? `translateY(${step}px)` : "";
    });
  };
  const end = ({ type }) => {
    for (const kind of ["pointermove", "pointerup", "pointercancel"]) handle.removeEventListener(kind, kind === "pointermove" ? move : end);
    delete rows[from].dataset.dragging;
    for (const row of rows) row.style.transform = "";
    if (type === "pointerup" && to !== from) onDrop(to);
  };
  handle.addEventListener("pointermove", move);
  handle.addEventListener("pointerup", end);
  handle.addEventListener("pointercancel", end);
}

export function rowTops(list) {
  return new Map([...(list?.children || [])].map(row => [row.dataset.account, row.getBoundingClientRect().top]));
}

// Slides each row from where it was, unless the person asked for less motion.
export function slideRows(list, before, now) {
  if (list.ownerDocument.defaultView.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
  for (const row of list.children) {
    const { account } = row.dataset;
    const shift = (before.get(account) ?? now.get(account)) - now.get(account);
    if (Math.abs(shift) > 1) row.animate?.([{ transform: `translateY(${shift}px)` }, { transform: "none" }], { duration: 240, easing: "cubic-bezier(.2,.7,.2,1)" });
  }
}
