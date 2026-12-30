import { useLayoutEffect, useRef } from "react";
import { useWindowElement } from "../hosts/window-element.js";
import { TerminalHost } from "../hosts/TerminalHost.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { IssueWindowHeader } from "./IssueWindowHeader.jsx";
import { WindowHeader } from "./WindowHeader.jsx";

const selectState = state => state;

// What a window shows below its header. A terminal is drawn here. Every other
// screen puts itself into the empty body, so the body is made anew only when
// the window changes what it is.
function WindowBody({ onBody, children }) {
  const body = useRef(null);
  useLayoutEffect(() => { onBody(body.current); }, [onBody]);
  return <div ref={body} className="window-body">{children}</div>;
}

// A window of the project: its header, and the terminal or the screen in it.
export function WorkspaceWindow({ id, element, store, onBody, onTerminal, onTerminalSelect, onPress, onIssueAction, ...header }) {
  const view = useStoreSelector(store, selectState);
  useWindowElement(element, view);
  return (
    <>
      <WindowHeader view={view} onPress={onPress} {...header} />
      {view.preset ? (
        <WindowBody key={view.preset} onBody={onBody}>
          {view.issue && <IssueWindowHeader view={view.issue} onAction={onIssueAction} />}
          {view.surface === "terminal" && <TerminalHost id={id} open={onTerminal} onPress={onPress} onSelect={onTerminalSelect} />}
        </WindowBody>
      ) : null}
    </>
  );
}
