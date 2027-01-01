// Hosts own imperative DOM (SPEC #6943): scrolling is an imperative
// operation, so surfaces decide *where* a scroll container should be and this
// module performs the scroll itself.
export function scrollToEnd(element) {
  if (element) element.scrollTop = element.scrollHeight;
}

// Keeps `element` at its end while `following()` holds, also when its box or
// what is inside changes size later: a font that loads, a header that wraps, a
// message that grows. `show` is where it goes then. Answers how to stop.
export function followEnd(element, following, show = scrollToEnd) {
  const Observer = element?.ownerDocument?.defaultView?.ResizeObserver;
  if (!Observer) return undefined;
  const observer = new Observer(() => { if (following()) show(element); });
  observer.observe(element);
  for (const child of element.children) observer.observe(child);
  return () => observer.disconnect();
}

export function scrollToNearest(element) {
  element?.scrollIntoView?.({ block: "nearest" });
}

export function scrollIntoCenter(element) {
  element?.scrollIntoView?.({ block: "center" });
}

// Puts a scroll position back after what is inside changed.
export function setScrollTop(element, top) {
  element.scrollTop = top;
}

export function restoreScrollAnchor(container, element, top) {
  container.scrollTop += element.getBoundingClientRect().top - top;
}

// Brings `element` into the middle of `container` when it is out of sight.
export function scrollIntoContainer(container, element) {
  if (!container || !element) return;
  const box = container.getBoundingClientRect();
  const row = element.getBoundingClientRect();
  if (row.top >= box.top && row.bottom <= box.bottom) return;
  restoreScrollAnchor(container, element, box.top + (box.height - row.height) / 2);
}

// Moves only `container`. `scrollIntoView` would also move the page around it.
export function scrollToTopOf(container, element) {
  if (container && element) restoreScrollAnchor(container, element, container.getBoundingClientRect().top);
}
