import { useState } from "react";

// The face of the Project Manager (work-slots FR-002): its picture, or a
// drawing or letter, which also stand in when the picture cannot be shown.
export function PmFace({ face }) {
  const [lost, setLost] = useState(null);
  const picture = face.imageUrl && face.imageUrl !== lost ? face.imageUrl : null;
  return (
    <span className="gwt-home__face" aria-hidden="true" data-pm-color={picture ? undefined : face.color} data-pm-drawing={picture ? undefined : face.drawing} data-pm-picture={picture ? "" : undefined}>
      {picture ? <img src={picture} alt="" draggable={false} onError={() => setLost(picture)} /> : face.glyph}
    </span>
  );
}
