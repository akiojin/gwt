// An answer that nobody can take back, on a phone (mobile-remote-access
// FR-065). gwt keeps none of those back on a computer. To a phone it says what
// to ask once more (`asks` holds that result), and takes the same answer with
// `sure`. The screens hear of the end alone: what was recorded, or that nothing
// was sent.
export function createAskedTwice({ asks, send, ask, tell }) {
  // The answers on their way, by their numbers.
  const given = new Map();
  let connection = 0;
  asks.subscribe(result => result, async result => {
    if (!result) return;
    const answer = given.get(result.request_id), { sure, ...ended } = result;
    const asked = connection;
    given.delete(result.request_id);
    const option = answer?.answer.replace(/^\d+\. /, "").split(" — ")[0];
    if (answer?.decision_id !== result.decision_id || !(await ask(sure, { title: "Are you sure?", action: option }))) tell({ ...ended, error: "Nothing was sent." });
    else if (asked !== connection || send({ ...answer, sure: true }) !== "sent") tell({ ...ended, error: "Not connected to gwt. Answer again when the connection is back." });
  });
  return {
    sends(message) {
      if (message.kind === "answer_decision") given.set(message.request_id, message);
    },
    // No result comes any more, and a yes from before is not for what the
    // screen shows after.
    lost() {
      connection++;
      given.clear();
    },
  };
}
