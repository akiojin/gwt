// An answer that nobody can take back, on a phone (mobile-remote-access
// FR-065). gwt keeps none of those back on a computer. To a phone it says what
// to ask once more (`asks` holds that result), and takes the same answer with
// `sure`. The screens hear of the end alone: what was recorded, or that nothing
// was sent.
export function createAskedTwice({ asks, send, ask, tell }) {
  // The answers on their way, by their numbers.
  const given = new Map();
  asks.subscribe(result => result, async result => {
    if (!result) return;
    const answer = given.get(result.request_id), { sure, ...ended } = result;
    given.delete(result.request_id);
    const option = answer?.answer.replace(/^\d+\. /, "").split(" — ")[0];
    if (!answer || !(await ask(sure, { title: "Are you sure?", action: option }))) tell({ ...ended, error: "Nothing was sent." });
    else if (send({ ...answer, sure: true }) !== "sent") tell({ ...ended, error: "Not connected to gwt. Answer again when the connection is back." });
  });
  return {
    sends(message) {
      if (message.kind === "answer_decision") given.set(message.request_id, message);
    },
    // No result comes any more.
    lost: () => given.clear(),
  };
}
