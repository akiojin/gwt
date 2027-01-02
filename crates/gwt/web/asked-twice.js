import { say, said } from "./say.js";

// An answer that nobody can take back, on a phone (mobile-remote-access
// FR-065). gwt keeps none of those back on a computer. To a phone it says what
// to ask once more (`asks` holds that result), and takes the same answer with
// `sure`. The screens hear of the end alone: what was recorded, or that nothing
// was sent.
export function createAskedTwice({ asks, send, sheet, tell }) {
  // The answers on their way, by their numbers.
  const given = new Map();
  // The one that the sheet asks about now.
  let open = null;
  asks.subscribe(result => result, async result => {
    if (!result) return;
    const answer = given.get(result.request_id), { sure, ...ended } = result;
    given.delete(result.request_id);
    const option = answer?.answer.replace(/^\d+\. /, "").split(" — ")[0];
    let yes = false;
    if (answer?.decision_id === result.decision_id) {
      open = result;
      yes = await sheet.ask(said(sure), { title: say`Are you sure?`, action: option });
      if (open === result) open = null;
    }
    if (!yes) tell({ ...ended, error: say`Nothing was sent.` });
    else if (send({ ...answer, sure: true }) !== "sent") tell({ ...ended, error: say`Not connected to gwt. Answer again when the connection is back.` });
  });
  return {
    sends(message) {
      if (message.kind === "answer_decision") given.set(message.request_id, message);
    },
    // No result comes any more. The screens forget the answer too, so nothing
    // is asked about it either: the person presses once more.
    lost() {
      given.clear();
      if (open) sheet.dismiss();
    },
  };
}
