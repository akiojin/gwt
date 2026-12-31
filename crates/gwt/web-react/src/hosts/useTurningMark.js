import { useEffect, useRef } from "react";

// The mark of a running task turns slowly, the same way on every screen. Only
// `transform` moves (components.css), a mark out of sight or in a hidden window
// stands still, and the angle follows the clock, so redrawing never jumps.
const TURN_MS = 3200;
const inSight = new Set();
let observer = null;
let watchedDocument = null;

function turn(element, on) {
  if (on) {
    inSight.add(element);
    element.style.animationDelay = `${-(Date.now() % TURN_MS)}ms`;
    element.dataset.turning = "true";
  } else {
    inSight.delete(element);
    delete element.dataset.turning;
  }
}

export function watchWindow(document) {
  if (watchedDocument === document) return;
  watchedDocument = document;
  document.addEventListener("visibilitychange", () => {
    document.documentElement.toggleAttribute("data-page-hidden", document.hidden);
    if (!document.hidden) for (const element of inSight) turn(element, true);
  });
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
