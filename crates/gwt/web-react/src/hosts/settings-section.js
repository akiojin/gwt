// The tab of a section that opened stays in view on a narrow screen.
export function revealTab(tab) {
  tab?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
}

// Take the reader to a section that something else asked for. Settings beside
// the Project Manager scroll on their own, so that the page stays where it is.
export function revealSection(panel, scroller) {
  if (!panel) return;
  panel.setAttribute("tabindex", "-1");
  if (scroller) scroller.scrollTop = Math.max(0, panel.offsetTop - scroller.offsetTop);
  else panel.scrollIntoView?.({ block: "start" });
  panel.focus({ preventScroll: true });
}
