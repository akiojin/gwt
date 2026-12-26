import { useEffect, useRef } from "react";

/** The terminal of an open sign-in: `onMount` draws into it. */
export function SignInTerminal({ id, onMount }) {
  const element = useRef(null);
  useEffect(() => onMount(element.current, id), [id, onMount]);
  return <div className="gwt-initial__terminal" data-setup-terminal ref={element} />;
}
