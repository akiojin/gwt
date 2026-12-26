import { createHomeConversation } from "./home-conversation.js";
import { placeIslandContainer, removeIslandContainer } from "./react/islands.js";

// The PM and Needs you tabs of a project's page (pm-conversation-home FR-031):
// Home's conversation, narrowed to this project. It talks over the page's Hub
// connection and asks for nothing while neither tab is on the screen.
export function createProjectChat({ document, window, projectKey, send, onOpenThemes, onOpenTask, onAskPm, onDecisionsChange, onPmAction = () => {}, notices }) {
  let view = null;
  const visible = () => view !== null && document.visibilityState !== "hidden";
  const home = createHomeConversation({
    document, window, projectKey, notices, onOpenTasks: onOpenThemes, onOpenTask, onAskPm, onProjectsChange: onDecisionsChange,
    // "Choose again": the accounts this project uses are in its settings.
    onNoticeAction: (id, notice, reply) => (id === "choose-accounts"
      ? document.dispatchEvent(new document.defaultView.CustomEvent("settings:open", { detail: { target: "issues" } }))
      : onPmAction(id, notice, reply)),
    send: message => (message.kind !== "load_home_conversation" || visible() ? send(message) : "skipped"),
  });
  const read = () => { if (view !== null) home.receiveCatalog({ open: 1, recent: 0 }); };
  return {
    receive: home.receive,
    showing: () => view !== null,
    connected() {
      home.connected();
      read();
    },
    connectionLost: home.connectionLost,
    pmStartRefused: home.pmStartRefused,
    // Called for each of the two tabs: `host` is where it shows, or null.
    setHost(tab, host) {
      if (!host) {
        if (view !== tab) return;
        view = null;
        removeIslandContainer(home.element);
        return;
      }
      if (view === tab && home.element.parentElement === host) return;
      view = tab;
      placeIslandContainer(home.element, host);
      home.showDecisions(tab === "needs");
      read();
    },
    openMessage: messageId => home.actions.openChannel(projectKey, messageId),
  };
}
