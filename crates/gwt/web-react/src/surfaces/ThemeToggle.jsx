import { focusElement } from "../hosts/focus.js";
import { useRef } from "react";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const options = ["auto", "dark", "light"];
const NAMES = { auto: say`AUTO`, dark: say`DARK`, light: say`LIGHT` };
const EFFECTIVE = { dark: say`dark##screen`, light: say`light##screen` };
const selectTheme = state => state;

export function ThemeToggle({ store, onSelect }) {
  const { preference, effective } = useStoreSelector(store, selectTheme);
  const buttons = useRef([]);
  const list = useSlidingMark('[aria-checked="true"]');
  const label = preference === "auto" ? say`Theme: auto (currently ${EFFECTIVE[effective] ?? effective})##screen` : say`Theme: ${EFFECTIVE[preference] ?? preference}##screen`;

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
    <div id="op-theme-toggle" className="op-theme-toggle" role="radiogroup" ref={list} aria-label={label}>
      {options.map((value, index) => (
        <button key={value} type="button" role="radio" className="op-theme-toggle__option"
          ref={node => { buttons.current[index] = node; }}
          data-theme-value={value} aria-checked={preference === value}
          tabIndex={preference === value ? 0 : -1}
          onClick={() => onSelect(value)} onKeyDown={event => handleKey(event, index)}>
          {value === "auto" ? (
            <>
              <span className="op-theme-toggle__label">{NAMES.auto}</span>
              {/* Drawn, not written: no font has to hold the shape. */}
              <span className="op-theme-toggle__indicator" id="op-theme-effective-indicator"
                data-effective={effective} aria-hidden="true" />
            </>
          ) : NAMES[value]}
        </button>
      ))}
    </div>
  );
}
