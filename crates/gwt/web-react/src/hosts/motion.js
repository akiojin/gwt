// Movement says that something changed, and nothing else moves
// (operator-design-system FR-089). A person who asked for less motion and a
// page out of sight get the new state at once.
export const mayMove = view => Boolean(view?.matchMedia
  && !view.matchMedia("(prefers-reduced-motion: reduce)").matches && !view.document.hidden);

// Work that goes on changes one thing after another, and showing each of them
// would keep the page drawing. A change moves only after a calm time, together
// with what changes at the same moment; the ones that follow are simply there.
const CALM_MS = 10_000;
const SAME_MOMENT_MS = 300;
let began = -Infinity, latest = -Infinity;
export function mayShowChange(view) {
  if (!mayMove(view)) return false;
  const now = performance.now();
  if (now - latest >= CALM_MS) began = now;
  latest = now;
  return now - began <= SAME_MOMENT_MS;
}

const CURVE = "cubic-bezier(.2,.8,.2,1)";
export const SPRING = "cubic-bezier(.3,1.4,.6,1)";
const MOVE_MS = 260;
// Beyond this many rows a list is a new list, not the same one in another order.
const MOST_ROWS = 40;
const moves = new WeakMap();

// The rows of a list: its children, or what `items` names inside it.
const rowsOf = (list, items) => [...(items ? list?.querySelectorAll(items) : list?.children) || []];

// Where each row of a list stands now. A list too long to move is not measured.
export function placesOf(list, items) {
  const rows = rowsOf(list, items);
  return new Map(rows.length > MOST_ROWS ? [] : rows.map(row => [row, row.getBoundingClientRect().top]));
}

// Slides the rows that stand elsewhere than `before`, and lets new ones appear.
export function slideFrom(list, before, items) {
  const view = list.ownerDocument.defaultView;
  const rows = rowsOf(list, items);
  if (!before.size || rows.length > MOST_ROWS || !mayMove(view)) return;
  const inView = top => top > -100 && top < view.innerHeight + 100;
  // A row still on its way is measured where it comes to rest.
  for (const row of rows) moves.get(row)?.cancel();
  // All places are read before the first row moves, so the page is laid out once.
  const steps = rows.map(row => [row, before.get(row), row.getBoundingClientRect().top]);
  for (const [row, was, now] of steps) {
    if (was === undefined) {
      if (inView(now)) moveIn(row, "new", { opacity: 0, transform: "translateY(-6px)" });
    } else if (Math.abs(was - now) > 1 && (inView(was) || inView(now))) {
      moveIn(row, was > now ? "up" : "down", { transform: `translateY(${was - now}px)` });
    }
  }
}

// The rows on their way stand still, until the function it returns is called.
export function holdMoves(list, items) {
  const held = rowsOf(list, items).map(row => moves.get(row)).filter(Boolean);
  for (const move of held) move.pause();
  return () => { for (const move of held) if (move.playState === "paused") move.play(); };
}

// `data-moving` gives the row its own ground on the way, above the ones it passes.
function moveIn(row, way, from) {
  const move = row.animate?.([from, { opacity: 1, transform: "none" }], { duration: MOVE_MS, easing: CURVE });
  if (!move) return;
  row.dataset.moving = way;
  moves.set(row, move);
  move.onfinish = move.oncancel = () => {
    if (moves.get(row) !== move) return;
    moves.delete(row);
    delete row.dataset.moving;
  };
}

// The mark of the chosen one of a few is drawn by its `pseudo` element. It
// starts where the mark of the one chosen before stood.
export function slideMark(from, to, pseudo) {
  if (!mayMove(to.ownerDocument.defaultView)) return;
  const was = from.getBoundingClientRect(), now = to.getBoundingClientRect();
  if (!was.width || !now.width || Math.abs(was.top - now.top) > 1) return;
  to.animate?.([
    { transform: `translateX(${was.left - now.left}px) scaleX(${was.width / now.width})`, transformOrigin: "0 50%" },
    { transform: "none", transformOrigin: "0 50%" },
  ], { duration: MOVE_MS, easing: CURVE, pseudoElement: pseudo });
}

// A mark that turned into another shape.
export function pop(element) {
  if (mayShowChange(element.ownerDocument.defaultView)) element.animate?.([{ transform: "scale(.6)" }, { transform: "none" }], { duration: MOVE_MS, easing: SPRING });
}
