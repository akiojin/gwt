import { useLayoutEffect, useRef } from "react";

// A `value` prop would also write the value into the element's attribute,
// where any copy of the page's markup carries it. This keeps it in the field.
export function useSecretInput(value) {
  const input = useRef(null);
  useLayoutEffect(() => {
    if (input.current.value !== value) input.current.value = value;
  }, [value]);
  return input;
}
