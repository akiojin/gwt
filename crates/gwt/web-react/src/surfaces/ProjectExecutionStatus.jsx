// One line on whether the project is running, and why.
export function ProjectExecutionStatus({ tone, title, text }) {
  return <p className="settings-status" data-project-execution-status="" role="status" aria-live="polite"
    data-state={tone} title={title}>{text}</p>;
}
