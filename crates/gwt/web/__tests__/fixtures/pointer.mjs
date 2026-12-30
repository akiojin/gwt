// linkedom has no capture phase: it runs those listeners last, on the way up.
// Here they run first, from the page down to what was pressed, as in a browser.
export function capturePresses(window, t) {
  const captures = new Map();
  let host = window.HTMLElement.prototype;
  while (!Object.hasOwn(host, "addEventListener")) host = Object.getPrototypeOf(host);
  const { addEventListener } = host;
  host.addEventListener = function (type, listener, options) {
    if (type !== "click" || !(options === true || options?.capture)) return addEventListener.call(this, type, listener, options);
    captures.set(this, [...(captures.get(this) ?? []), listener]);
  };
  t.after(() => { host.addEventListener = addEventListener; });

  // `detail` is 0 for a press with a key.
  return (node, { x = 200, y = 300, detail = 1 } = {}) => {
    const event = Object.assign(new window.Event("click", { bubbles: true, cancelable: true }), { clientX: x, clientY: y, detail });
    const path = [];
    for (let at = node; at; at = at.parentNode) path.unshift(at);
    let stopped = false;
    const seen = Object.create(event, { target: { value: node }, stopPropagation: { value: () => { stopped = true; } }, preventDefault: { value: () => event.preventDefault() } });
    for (const at of path) {
      for (const listener of captures.get(at) ?? []) listener.call(at, seen);
      if (stopped) return;
    }
    node.dispatchEvent(event);
  };
}
