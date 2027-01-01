import { useState } from "react";
import { PmFigure } from "./Site.jsx";

// The face of the Project Manager (work-slots FR-002): its picture, or a
// drawing or letter, which also stand in when the picture cannot be shown.
// Where nothing was chosen it is the foreman, which moves as `stance` and `told`
// say.
export function PmFace({ face, stance, told }) {
  const [lost, setLost] = useState(null);
  if (face.foreman) return <span className="gwt-home__face" aria-hidden="true" data-pm-foreman=""><PmFigure stance={stance} told={told} /></span>;
  const picture = face.imageUrl && face.imageUrl !== lost ? face.imageUrl : null;
  return (
    <span className="gwt-home__face" aria-hidden="true" data-pm-color={picture ? undefined : face.color} data-pm-drawing={picture ? undefined : face.drawing} data-pm-picture={picture ? "" : undefined}>
      {picture ? <img src={picture} alt="" draggable={false} onError={() => setLost(picture)} /> : face.glyph}
    </span>
  );
}
