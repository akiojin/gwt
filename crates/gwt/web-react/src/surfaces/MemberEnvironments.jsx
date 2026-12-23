export function MemberEnvironments({ model, memberId, restoredMessage, onSave, pick, onPick }) {
  const { view, agentPriorityPending, agentPriorityError } = model.read();
  const priority = view?.agent_priorities?.[memberId];
  const ids = priority?.environment_ids || [];
  const environments = view?.environments || [];
  const options = environments.filter(environment => !ids.includes(environment.id));
  const disabled = !view || !!agentPriorityPending;
  const error = agentPriorityError?.memberId === memberId && agentPriorityError.message;
  const status = !view ? "Loading execution environments…" : priority?.reverted_to_project
    ? restoredMessage : ids.length ? "" : "Using the project's order";

  // An acknowledgement can arrive before the surface's next frame.
  function edit(change) {
    const state = model.read();
    if (!state.view || state.agentPriorityPending) return;
    const current = state.view.agent_priorities?.[memberId];
    const next = [...(current?.environment_ids || [])];
    const allowed = new Set(current?.downgrade_environment_ids);
    if (change(next, allowed)) onSave(memberId, next, next.filter(id => allowed.has(id)));
  }

  function move(id, offset) {
    edit(next => {
      const from = next.indexOf(id), to = from + offset;
      if (from < 0 || to < 0 || to >= next.length) return false;
      if (offset) [next[from], next[to]] = [next[to], next[from]];
      else next.splice(from, 1);
      return true;
    });
  }

  function add(event) {
    event.preventDefault();
    const id = event.currentTarget.querySelector("select").value;
    edit(next => id && !next.includes(id) && next.push(id));
  }

  return (
    <>
      <legend>Execution environment priority</legend>
      <p className="settings-help">Only environments allowed by the project can be used. Clear the list to use the project's order.</p>
      <ol className="project-environments__list" aria-label="Execution environments in priority order" hidden={!ids.length}>
        {ids.map((id, index) => {
          const name = environments.find(environment => environment.id === id)?.name || id;
          return (
            <li key={id} className="project-environments__item" data-environment-id={id}>
              <span className="project-environments__name">{name}</span>
              <label className="settings-checkbox-label">
                <input type="checkbox" className="settings-checkbox" aria-label={`Allow downgrade for ${name}`}
                  disabled={disabled} ref={input => {
                    if (!input) return;
                    if (!agentPriorityPending) input.checked = !!priority.downgrade_environment_ids?.includes(id);
                    const update = () => edit((next, allowed) => {
                      if (!next.includes(id)) return false;
                      if (input.checked) allowed.add(id);
                      else allowed.delete(id);
                      return true;
                    });
                    input.addEventListener("change", update);
                    return () => input.removeEventListener("change", update);
                  }} />Allow downgrade
              </label>
              <div className="project-environments__actions">
                {[["Move up", -1], ["Move down", 1], ["Remove", 0]].map(([label, offset]) => (
                  <button key={label} type="button" className="wizard-button" aria-label={`${label} ${name}`}
                    disabled={disabled || index + offset < 0 || index + offset >= ids.length}
                    onClick={() => move(id, offset)}>{label}</button>
                ))}
              </div>
            </li>
          );
        })}
      </ol>
      <p className="settings-help" role="status">{status}</p>
      <form className="project-environments__add" hidden={!options.length} onSubmit={add}>
        <label className="settings-field"><span>Add an execution environment</span>
          <select className="settings-select" disabled={disabled || !options.length} defaultValue={pick}
            onChange={event => onPick(event.target.value)}>
            {options.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
          </select>
        </label>
        <button type="submit" className="wizard-button" disabled={disabled || !options.length}>Add to the end</button>
      </form>
      <p className="settings-status" data-kind="error" role="alert" hidden={!error}>{error}</p>
    </>
  );
}
