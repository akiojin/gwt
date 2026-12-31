import { useState } from "react";

// The text of a field whose draft its model keeps. Typing shows at once; a
// draft the model changed itself, such as one it dropped after sending,
// replaces what is shown.
export function useDraft(draft, onDraft) {
  const [shown, setShown] = useState({ draft, value: draft });
  if (shown.draft !== draft) setShown({ draft, value: draft });
  return [shown.draft === draft ? shown.value : draft, value => {
    setShown(current => ({ ...current, value }));
    onDraft(value);
  }];
}
