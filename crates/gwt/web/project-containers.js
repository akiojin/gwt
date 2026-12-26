// Project settings: the containers of this project's working folders
// (docker-devcontainer-ui FR-030 to FR-032).
//
// Nothing polls. Docker is asked when the section opens and on a press.

import { createSection } from "./team-settings.js";

export const createProjectContainers = ({ send, replies }) => createSection({
  replies, island: "project-containers",
  send: ({ kind: _kind, request_id, action, ...change }) => send(action === "status"
    ? { kind: "load_containers", request_id }
    : { kind: "change_container", request_id, action, ...change }),
  actions: ask => ({
    /** `agreed` is how many agents the person was told would stop, once they agreed. */
    change: ({ folder, service }, action, agreed = null) => ask(action, { folder, service, agreed_agents: agreed }),
  }),
});
