import { useEffect, useRef } from "react";

// The mark of a running task turns slowly, the same way on every screen. Only
// `transform` moves (app.css), a mark out of sight or in a hidden window stands
// still, and all marks go with the page's own time, so redrawing never jumps.
let observer = null;
let watchedDocument = null;

// Everything that goes round does so on one beat, however late it began: the
// page is drawn once for all marks and figures, and rests in between. How often a
// page is drawn costs more than how much moves on it.
export function onOneBeat(element) {
  for (const motion of element.getAnimations?.({ subtree: true }) ?? []) {
    // To give one that stands still its time would start it.
    if (motion.startTime !== 0 && motion.playState !== "paused" && motion.effect?.getTiming().iterations === Infinity) {
      motion.startTime = 0;
    }
  }
}

function turn(element, on) {
  if (on) {
    element.dataset.turning = "true";
    onOneBeat(element);
  } else {
    delete element.dataset.turning;
  }
}

export function watchWindow(document) {
  if (watchedDocument === document) return;
  watchedDocument = document;
  document.addEventListener("visibilitychange", () => {
    document.documentElement.toggleAttribute("data-page-hidden", document.hidden);
    if (!document.hidden) onOneBeat(document.documentElement);
  });
  // At another zoom the figures are drawn another way (site.css). What goes round
  // begins anew then, and it begins on the beat.
  document.defaultView?.matchMedia?.("(resolution: 1dppx), (resolution: 2dppx)")
    .addEventListener?.("change", () => onOneBeat(document.documentElement));
}

export function useTurningMark(turning) {
  const ref = useRef(null);
  useEffect(() => {
    const element = ref.current;
    if (!turning || !element) return undefined;
    watchWindow(element.ownerDocument);
    if (typeof IntersectionObserver !== "function") {
      turn(element, true);
      return () => turn(element, false);
    }
    observer ??= new IntersectionObserver(entries => {
      for (const entry of entries) turn(entry.target, entry.isIntersecting);
    });
    observer.observe(element);
    return () => {
      observer.unobserve(element);
      turn(element, false);
    };
  }, [turning]);
  return ref;
}
