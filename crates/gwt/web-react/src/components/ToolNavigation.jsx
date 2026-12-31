import { say } from "../../../web/say.js";

// #8713: the v4 tool sections are destinations, not settings tab IDs.
const sections = [
  ["envs", say`Accounts`],
  ["tools", say`Tools`],
];

export function ToolNavigation({ current, actions, attention = 0, detail = false }) {
  if (!current) return null;
  return (
    <nav className="tool-navigation" aria-label={say`Tool sections`}>
      {sections.map(([id, label]) => {
        const open = actions[id];
        const reason = open ? undefined : say`Open a project to use this section.`;
        const called = id !== "tools" || !attention ? say`${label} section`
          : attention === 1 ? say`${label} section, 1 needs you` : say`${label} section, ${attention} need you`;
        return (
          <button type="button" key={id} data-tool-section={id}
            aria-label={called}
            aria-current={id === current ? "page" : undefined}
            aria-disabled={!open || undefined}
            aria-description={reason} title={reason}
            onClick={id === current && !detail ? undefined : open}>
            {label}{id === "tools" && attention ? <span className="tool-navigation__count" aria-hidden="true">{attention}</span> : null}
          </button>
        );
      })}
    </nav>
  );
}
