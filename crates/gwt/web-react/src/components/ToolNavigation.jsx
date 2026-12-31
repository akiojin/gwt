// #8713: the v4 tool sections are destinations, not settings tab IDs.
const sections = [
  ["envs", "Accounts"],
  ["tools", "Tools"],
];

export function ToolNavigation({ current, actions, attention = 0, detail = false }) {
  if (!current) return null;
  return (
    <nav className="tool-navigation" aria-label="Tool sections">
      {sections.map(([id, label]) => {
        const open = actions[id];
        const reason = open ? undefined : "Open a project to use this section.";
        return (
          <button type="button" key={id} data-tool-section={id}
            aria-label={`${label} section${id === "tools" && attention ? `, ${attention} need${attention === 1 ? "s" : ""} you` : ""}`}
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
