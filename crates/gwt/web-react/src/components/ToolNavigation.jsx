// #8713: the v4 tool sections are destinations, not settings tab IDs.
const sections = [
  ["agents", "Agents"],
  ["tools", "Tools"],
  ["accounts", "Accounts"],
  ["envs", "Execution environments"],
  ["dist", "Distribution"],
  ["hooks", "Hooks"],
];

export function ToolNavigation({ current, actions, detail = false }) {
  if (!current) return null;
  return (
    <nav className="tool-navigation" aria-label="Tool sections">
      {sections.map(([id, label]) => {
        const open = actions[id];
        const reason = id === "dist" ? "Distribution status is not available in this version."
          : !open ? "Open a project to use this section." : undefined;
        return (
          <button type="button" key={id} data-tool-section={id}
            aria-label={`${label} section`}
            aria-current={id === current ? "page" : undefined}
            aria-disabled={!open || undefined}
            aria-description={reason} title={reason}
            onClick={id === current && !detail ? undefined : open}>
            {label}
          </button>
        );
      })}
    </nav>
  );
}
