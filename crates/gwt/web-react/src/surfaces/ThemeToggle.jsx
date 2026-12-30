import { focusElement } from "../hosts/focus.js";
import { useRef } from "react";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const options = ["auto", "dark", "light"];
const selectTheme = state => state;

export function ThemeToggle({ store, onSelect }) {
  const { preference, effective } = useStoreSelector(store, selectTheme);
  const buttons = useRef([]);
  const list = useSlidingMark('[aria-checked="true"]');
  const label = preference === "auto" ? `auto (currently ${effective})` : preference;

  function handleKey(event, index) {
    const { key } = event;
    if (key === "ArrowLeft" || key === "ArrowRight") {
      event.preventDefault();
      const step = key === "ArrowLeft" ? -1 : 1;
      focusElement(buttons.current[(index + step + options.length) % options.length]);
    } else if (key === "Enter" || key === " ") {
      event.preventDefault();
      onSelect(options[index]);
    }
  }

  return (
    <div id="op-theme-toggle" className="op-theme-toggle" role="radiogroup" ref={list} aria-label={say`Theme: ${label}`}>
      {options.map((value, index) => (
        <button key={value} type="button" role="radio" className="op-theme-toggle__option"
          ref={node => { buttons.current[index] = node; }}
          data-theme-value={value} aria-checked={preference === value}
          tabIndex={preference === value ? 0 : -1}
          onClick={() => onSelect(value)} onKeyDown={event => handleKey(event, index)}>
          {value === "auto" ? (
            <>
              <span className="op-theme-toggle__label">{say`AUTO`}</span>
              {/* Drawn, not written: no font has to hold the shape. */}
              <span className="op-theme-toggle__indicator" id="op-theme-effective-indicator"
                data-effective={effective} aria-hidden="true" />
            </>
          ) : value.toUpperCase()}
        </button>
      ))}
    </div>
  );
}
