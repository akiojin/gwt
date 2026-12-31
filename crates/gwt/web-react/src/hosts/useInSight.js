import { useEffect, useRef } from "react";
import { watchWindow } from "./useTurningMark.js";

// Figures move by style alone. One out of sight stands still, and what it was
// told is over when it comes back: nothing is played late. What was only there to
// be told is gone then; a person or a wall stays as it is.
let observer = null;

// Everything that goes round does so on one beat, however late it began: the
// page is drawn once for all figures, and rests in between.
export function onOneBeat(element) {
  for (const motion of element.getAnimations?.({ subtree: true }) ?? []) {
    if (motion.effect?.getTiming().iterations === Infinity) motion.startTime = 0;
  }
}

// `which` names the picture: another one is another element to watch.
export function useInSight(which = "") {
  const ref = useRef(null);
  useEffect(() => {
    const element = ref.current;
    if (!element) return undefined;
    watchWindow(element.ownerDocument);
    if (typeof IntersectionObserver !== "function") return undefined;
    observer ??= new IntersectionObserver(entries => {
      for (const { target, isIntersecting } of entries) {
        target.toggleAttribute("data-out-of-sight", !isIntersecting);
        if (isIntersecting) onOneBeat(target);
        else for (const told of target.querySelectorAll("[data-told]")) {
          if (told.matches('.site-bit, [data-told="goes"]')) told.dataset.told = "over";
          else told.removeAttribute("data-told");
        }
      }
    });
    observer.observe(element);
    return () => observer.unobserve(element);
  }, [which]);
  // A new stance is a new motion. In a hidden window all of them are paused, and
  // to give one its time would start it.
  useEffect(() => { if (ref.current && !ref.current.ownerDocument.hidden) onOneBeat(ref.current); });
  return ref;
}
