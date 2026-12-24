// Hosts own imperative DOM (SPEC #6943): scrolling is an imperative
// operation, so surfaces decide *where* a scroll container should be and this
// module performs the scroll itself.
export function scrollToEnd(element) {
  if (element) element.scrollTop = element.scrollHeight;
}

export function scrollToNearest(element) {
  element?.scrollIntoView?.({ block: "nearest" });
}

export function scrollIntoCenter(element) {
  element?.scrollIntoView?.({ block: "center" });
}


export function restoreScrollAnchor(container, element, top) {
  container.scrollTop += element.getBoundingClientRect().top - top;
}

// Moves only `container`. `scrollIntoView` would also move the page around it.
export function scrollToTopOf(container, element) {
  if (container && element) restoreScrollAnchor(container, element, container.getBoundingClientRect().top);
}
