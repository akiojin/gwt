import { createHomeTasksModel } from './home-tasks-model.js';
import { createDetachedIslandContainer, mountIsland } from './react/islands.js';

export function createHomeTasks({ document, window, projects, onBack }) {
  const model = createHomeTasksModel({ window });
  const element = createDetachedIslandContainer(document);
  let epoch = 0;
  const actions = {
    back: onBack,
    openProject: key => model.open(key),
    detail: key => model.detail(key),
    refresh: force => model.refresh(force),
    complete: (reason, evidence) => model.complete(reason, evidence),
    cancel: reason => model.cancel(reason),
    reopen: reason => model.reopen(reason),
    update: (reason, draft) => model.update(reason, draft),
  };
  const island = mountIsland('home-tasks', element, { store: model.store, projects: [], actions, epoch });
  function open() {
    const available = projects().filter(project => project.project_key);
    epoch += 1;
    island.update({ store: model.store, projects: available, actions, epoch });
    if (available.length) model.open(available[0].project_key);
    else model.clear();
  }
  return { element, open, refresh: () => model.refresh(), dispose: () => model.dispose() };
}
