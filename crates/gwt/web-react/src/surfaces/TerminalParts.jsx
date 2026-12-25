import { useLayoutEffect, useRef } from "react";
import { focusFirstEnabledButton } from "../hosts/focus.js";

// What is drawn around a terminal. The terminal itself belongs to xterm.

export function TerminalTextPreview({ text }) {
  return <pre className="terminal-text-preview" aria-label="Read-only terminal preview">{text}</pre>;
}

function MenuItem({ disabled, onChoose, children }) {
  return <button type="button" className="terminal-context-menu__item" role="menuitem" disabled={disabled} onClick={event => {
    event.preventDefault();
    event.stopPropagation();
    onChoose();
  }}>{children}</button>;
}

// Mounted while it is open, at the pointer.
export function TerminalContextMenu({ x, y, canCopy, onCopy, onPaste }) {
  const menu = useRef(null);
  useLayoutEffect(() => focusFirstEnabledButton(menu.current), []);
  return <div ref={menu} className="terminal-context-menu" role="menu" aria-label="Terminal" style={{ left: `${x}px`, top: `${y}px` }}>
    <MenuItem disabled={!canCopy} onChoose={onCopy}>Copy</MenuItem>
    <MenuItem onChoose={onPaste}>Paste</MenuItem>
  </div>;
}

// Stays in the page while hidden, so that a screen reader hears the next one.
export function AttachmentProgress({ hidden, tone, label, percent }) {
  return <div className="attachment-progress" role="status" aria-live="polite" hidden={hidden} data-state={tone}>
    <div className="attachment-progress__row"><span className="attachment-progress__label">{label}</span></div>
    <div className="attachment-progress__track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
      <div className="attachment-progress__bar" style={{ width: `${percent}%` }} />
    </div>
  </div>;
}
