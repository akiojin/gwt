import { useState } from "react";

// The mark of a project, as side-list.js made it. The name always stands beside
// it. The letters come back when a chosen picture cannot be shown.
export function ProjectIcon({ project, small = false }) {
  const [lost, setLost] = useState(null);
  const picture = project.picture && project.picture !== lost ? project.picture : null;
  const kind = picture ? " side-row__icon--picture" : project.wideIcon ? " side-row__icon--wide" : "";
  return <span className={`side-row__icon${small ? " side-row__icon--small" : ""}${kind}`} aria-hidden="true">
    {picture ? <img src={picture} alt="" draggable={false} onError={() => setLost(picture)} /> : project.icon}
  </span>;
}
