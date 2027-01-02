import { useEffect, useRef } from "react";
import { onOneBeat, watchWindow } from "./useTurningMark.js";

// Figures move by style alone. One out of sight stands still, and what it was
// told is over when it comes back: nothing is played late. What was only there to
// be told is gone then; a person or a wall stays as it is.
let observer = null;
// A picture that becomes wider or narrower may be drawn another way (site.css: a
// site draws itself where it stands on half a pixel). What goes round begins anew
// then, and it begins on the beat.
let sized = null;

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
    sized ??= typeof ResizeObserver === "function" ? new ResizeObserver(entries => { for (const { target } of entries) onOneBeat(target); }) : null;
    sized?.observe(element);
    return () => { observer.unobserve(element); sized?.unobserve(element); };
  }, [which]);
  // A new stance is a new motion.
  useEffect(() => { if (ref.current) onOneBeat(ref.current); });
  return ref;
}
