// The mark of a project, as side-list.js made it. The name always stands beside it.
export const ProjectIcon = ({ project, small = false }) =>
  <span className={`side-row__icon${small ? " side-row__icon--small" : ""}${project.wideIcon ? " side-row__icon--wide" : ""}`} aria-hidden="true">{project.icon}</span>;
