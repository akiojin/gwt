import { useEffect, useRef } from "react";
import { watchWindow } from "./useTurningMark.js";

// Figures move by style alone. One out of sight stands still, and what it was
// told is over when it comes back: nothing is played late.
let observer = null;

// Everything that goes round does so on one beat, however late it began: the
// page is drawn once for all figures, and rests in between.
export function onOneBeat(element) {
  for (const motion of element.getAnimations?.({ subtree: true }) ?? []) {
    if (motion.effect?.getTiming().iterations === Infinity) motion.startTime = 0;
  }
}

export function useInSight() {
  const ref = useRef(null);
  useEffect(() => {
    const element = ref.current;
    if (!element) return undefined;
    watchWindow(element.ownerDocument);
    if (typeof IntersectionObserver !== "function") return undefined;
    observer ??= new IntersectionObserver(entries => {
      for (const { target, isIntersecting } of entries) {
        target.toggleAttribute("data-out-of-sight", !isIntersecting);
        if (!isIntersecting) for (const told of [target, ...target.querySelectorAll("[data-told]")]) told.removeAttribute("data-told");
        else onOneBeat(target);
      }
    });
    observer.observe(element);
    return () => observer.unobserve(element);
  }, []);
  // A new stance is a new motion.
  useEffect(() => { if (ref.current) onOneBeat(ref.current); });
  return ref;
}
