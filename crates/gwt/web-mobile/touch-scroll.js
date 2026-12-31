// A finger moves what a terminal shows. The browser cannot: the lines above are
// the terminal's own, or those of the program in it, and no part of the page.

/// Shorter moves are a tap that slipped.
const TAP_PX = 6;
/// The speed of the finger is that of its last moments.
const LAST_MS = 100;
/// How fast it slows down once the finger is gone, and when it stands still.
const SLOWS_MS = 325;
const STILL = 0.03;

/// `move` moves by this many pixels, down the text with more than 0, and says
/// whether anything moved. `at` is where the finger is, or was when it `glides`.
export function touchScroll(node, move) {
  let last = null;
  let trail = [];
  let turn = null;
  const stop = () => {
    cancelAnimationFrame(turn);
    turn = null;
  };
  const glide = (speed, at) => {
    let before = performance.now();
    const step = now => {
      const passed = Math.max(0, now - before);
      before = now;
      const slower = speed * Math.exp(-passed / SLOWS_MS);
      if (Math.abs(slower) < STILL || !move(((speed + slower) / 2) * passed, at, true)) return stop();
      speed = slower;
      turn = requestAnimationFrame(step);
    };
    turn = requestAnimationFrame(step);
  };
  const start = event => {
    stop();
    const [{ clientX, clientY }] = event.touches;
    last = event.touches.length === 1 ? { x: clientX, y: clientY, axis: null } : null;
    trail = [];
  };
  const moved = event => {
    if (!last || event.touches.length !== 1) return;
    const [{ clientX: x, clientY: y }] = event.touches;
    if (!last.axis) {
      const [across, along] = [Math.abs(x - last.x), Math.abs(y - last.y)];
      if (Math.max(across, along) < TAP_PX) return;
      // A terminal that is wider than the screen moves sideways by itself.
      last.axis = along > across ? "along" : "across";
      if (last.axis === "along") last.y = y;
    }
    if (last.axis !== "along") return;
    // Neither the page nor its "pull to refresh" moves with it.
    if (event.cancelable) event.preventDefault();
    const by = last.y - y;
    last.y = y;
    trail.push({ by, at: event.timeStamp });
    if (by) move(by, { x, y });
  };
  const end = event => {
    if (event.touches.length) return;
    const from = event.timeStamp - LAST_MS;
    const recent = trail.filter(({ at }) => at >= from);
    const way = recent.reduce((sum, { by }) => sum + by, 0);
    if (last?.axis === "along" && way) glide(way / Math.max(16, event.timeStamp - recent[0].at), { x: last.x, y: last.y });
    last = null;
  };
  node.addEventListener("touchstart", start, { passive: true });
  node.addEventListener("touchmove", moved, { passive: false });
  node.addEventListener("touchend", end, { passive: true });
  node.addEventListener("touchcancel", () => (last = null), { passive: true });
  return stop;
}
