// Types into a field. React only watches real browsers for changes, so for its
// fields the value goes past the setter and the handler is called as React would.
export function typeInto(input, value) {
  const { set } = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value") || {};
  if (set) set.call(input, value);
  else input.value = value;
  const props = Object.keys(input).find(key => key.startsWith("__reactProps$"));
  if (props) input[props].onChange({ target: input });
  else input.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }));
}

// What a React field shows. linkedom does not start a textarea with its value.
export function shownIn(input) {
  return input[Object.keys(input).find(key => key.startsWith("__reactProps$"))].value;
}
