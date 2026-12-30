import { createHomeConversation } from "./home-conversation.js";
import { placeIslandContainer, removeIslandContainer } from "./react/islands.js";
import { say } from "./say.js";

// The PM and Needs you tabs of a project's page (pm-conversation-home FR-031):
// Home's conversation, narrowed to this project. It talks over the page's Hub
// connection and asks for nothing while neither tab is on the screen.
export function createProjectChat({ document, window, projectKey, send, sendToProject, onOpenTask, onAskPm = () => {}, onOpenNeeds = () => {}, onDecisionsChange, onPmAction = () => {}, notices }) {
  let view = null;
  const visible = () => view !== null && document.visibilityState !== "hidden";
  const home = createHomeConversation({
    document, window, projectKey, sendToProject, notices, onOpenTask, onAskPm, onProjectsChange: onDecisionsChange,
    // "Choose again": the accounts this project uses are in its settings.
    onNoticeAction: (id, notice, reply) => (id === "choose-accounts"
      ? document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", { detail: { target: "issues" } }))
      : onPmAction(id, notice, reply)),
    send: message => (message.kind !== "load_home_conversation" || visible() ? send(message) : "skipped"),
  });
  const read = () => { if (view !== null) home.receiveCatalog({ open: 1, recent: 0 }); };
  return {
    receive: home.receive,
    receiveSession: home.receiveSession,
    showing: () => view !== null,
    connected() {
      home.connected();
      read();
    },
    connectionLost: home.connectionLost,
    pmStartRefused: home.pmStartRefused,
    dispose: home.dispose,
    // The PM started or stopped: say so now, not at the next read.
    pmChanged: read,
    // Called for each of the two tabs: `host` is where it shows, or null.
    setHost(tab, host) {
      if (!host) {
        if (view !== tab) return;
        view = null;
        home.show({ message: null, decision: null });
        removeIslandContainer(home.element);
        return;
      }
      if (view === tab && home.element.parentElement === host) return;
      view = tab;
      placeIslandContainer(home.element, host);
      home.show(tab === "needs" ? { decisions: true, message: null } : { decisions: false, decision: null });
      read();
    },
    // Each opens its tab on one thing: a message, a decision, or a new message
    // that starts with what it is about.
    openMessage(message, session = null) { home.show({ message, session }); onAskPm(); },
    // What a request to the PM was recorded from: it names no conversation.
    openSource(sourceKey) { home.show({ message: sourceKey, bySource: true }); onAskPm(); },
    openDecision(decision) { home.show({ decision }); onOpenNeeds(); },
    ask: ({ number, spec, theme, title, request = "" }) => {
      const name = String(title || "").trim();
      home.ask(spec ? say`About the spec ${spec} “${name}”:\n${request}` : theme ? say`About theme #${theme} “${name}”:\n${request}` : say`About issue #${number} “${name}”:\n${request}`);
    },
    // What was typed where the PM no longer reads. It waits as a draft.
    continueDraft: text => home.ask(text),
    // What a person just did on another screen. Whether it went shows in the
    // chat; while another message is on its way it waits there as a draft.
    tell: home.tell,
  };
}
