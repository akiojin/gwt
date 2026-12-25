import { createUiStateStore } from "./ui-state-store.js";
import { createTaskConversation } from "./task-conversation.js";
import { taskOf } from "./task-sessions.js";
import { createDetachedIslandContainer, mountIsland, placeIslandContainer, removeIslandContainer } from "./react/islands.js";

// The screen of one task on a project's page (task-conversation-screen). It
// draws what the page already holds and follows `sources`, so nothing is asked
// on a timer, and nothing at all while it is not on the screen.
//
// `read` gives the page's own state as `taskOf` needs it. `openTerminal` puts an
// agent's terminal into an element and returns how to give it back, and
// `terminalActions` copies from it, attaches files to it and sends it keys.
export function createTaskScreen({ document, read, sources = [], send, openTerminal, terminalActions, onStop, onOpen, onOpenIssue, onBack }) {
  const element = createDetachedIslandContainer(document);
  const place = createUiStateStore({ number: null, title: "", shown: false });
  const talk = createTaskConversation({
    // The PM's window counts its own requests on this connection.
    send, onStop, requestsAfter: 1_000_000_000,
    onRetry: task => send({ kind: "issue_monitor_requeue", issue_number: task.number }),
  });
  const props = { store: talk.store, actions: { ...talk.actions, ...terminalActions, openIssue: () => onOpenIssue(place.read().number) }, openTerminal, onBack };
  let island = null, drawn = null, wanted = null, onTerminal = false;
  const taskFor = (number, title) => taskOf(number, { ...read(), title });
  const draw = () => {
    const { number, title, shown } = place.read();
    if (!shown || number === null) return;
    drawn = number;
    const task = taskFor(number, title);
    talk.show(task);
    const session = task.sessions.find(({ windowId }) => windowId && windowId === wanted);
    wanted = null;
    if (session) talk.actions.select(session.id, onTerminal ? "terminal" : "conversation");
    onTerminal = false;
  };
  const stops = [place.subscribe(state => state, draw), ...sources.map(source => source.subscribeFrame(state => state, draw))];
  return {
    // Whether the task has something to show: an agent, or why none started.
    // With `windowId`, whether that window's agent is one of the task's.
    has(number, windowId = null) {
      const task = taskFor(number);
      return windowId ? task.sessions.some(session => session.windowId === windowId) : task.sessions.length > 0 || task.failure !== null;
    },
    // `title` is what the caller knows, for a task the queue does not hold.
    // `windowId` names the agent to begin with, when the task has several, and
    // `terminal` starts on that agent's terminal instead of the conversation.
    open(number, { title = "", windowId = null, terminal = false } = {}) {
      wanted = windowId;
      onTerminal = terminal;
      place.update(state => ({ ...state, number, title: title || (number === state.number ? state.title : "") }));
    },
    // `host` is where the screen stands, or null once another one takes its
    // place. A screen that left holds no terminal; what was written is kept.
    setHost(host) {
      if (Boolean(island) === Boolean(host)) return;
      if (host) {
        placeIslandContainer(element, host);
        // Nobody followed the conversation in the meantime.
        if (drawn === place.read().number) talk.refresh();
        place.update(state => ({ ...state, shown: true }));
        island = mountIsland("task-conversation", element, props);
        onOpen();
        return;
      }
      place.update(state => ({ ...state, shown: false }));
      island.unmount();
      island = null;
      removeIslandContainer(element);
    },
    receive: talk.receive,
    // What was said while the connection was away is read again.
    connected() { if (island) talk.refresh(); },
    dispose() { for (const stop of stops) stop(); talk.dispose(); island?.unmount(); },
  };
}
