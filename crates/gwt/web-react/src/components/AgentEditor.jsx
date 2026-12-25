import { useEffect, useId, useRef } from "react";
import { focusElement } from "../hosts/focus.js";
import { takeFile } from "../hosts/file-input.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";

// What a person decides about the Project Manager or an agent: name, icon,
// speed and personality. The host owns the draft, the rules and the strings.
// With `lookNote` the name and icon are only shown, with the reason.
export function Avatar({ avatar, large }) {
  return (
    <span className="gwt-face" aria-hidden="true" data-large={large ? "" : undefined} data-kind={avatar.kind} data-color={avatar.color || undefined}>
      {avatar.kind === "upload" ? <img src={avatar.imageUrl} alt="" /> : avatar.glyph}
    </span>
  );
}

function Choice({ checked, label, onPick, children }) {
  return (
    <button type="button" className="gwt-agent-editor__choice" role="radio" aria-checked={checked} aria-label={label} title={label} onClick={onPick}>
      {children}
    </button>
  );
}

export function AgentEditor({ view, actions }) {
  const id = useId();
  const dialog = useFocusTrap(true);
  const name = useRef(null);
  useEffect(() => focusElement(name.current), []);
  const { copy, draft, avatar } = view;
  const letter = { kind: "default", glyph: Array.from(draft.name.trim() || "?")[0] };
  const kind = avatar.kind;
  const over = view.length > view.personalityMax;
  return (
    <div className="modal-backdrop open gwt-agent-editor" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); actions.cancelEdit(); } }}>
      <form
        ref={dialog} className="modal-shell" role="dialog" aria-modal="true" aria-labelledby={`${id}-title`} data-agent-editor
        onSubmit={event => { event.preventDefault(); actions.saveEdit(); }}
      >
        <header className="modal-header"><h2 id={`${id}-title`}>{view.title}</h2></header>
        <div className="modal-body">
          {view.lookNote ? (
            <div className="gwt-agent-editor__icon">
              <Avatar avatar={avatar} large />
              <p><b>{draft.name}</b><br /><span className="gwt-agent-editor__note">{view.lookNote}</span></p>
            </div>
          ) : (
            <>
              <label className="gwt-agent-editor__field">
                {copy.name}
                <input
                  type="text" data-agent-name maxLength={view.nameMax} autoComplete="off" ref={name}
                  defaultValue={draft.name} onInput={event => actions.change({ name: event.currentTarget.value })}
                />
              </label>
              <section>
                <h3 className="gwt-agent-editor__label" id={`${id}-icon`}>{copy.icon}</h3>
                <div className="gwt-agent-editor__icon">
                  <Avatar avatar={avatar} large />
                  <div className="gwt-agent-editor__choices" role="radiogroup" aria-labelledby={`${id}-icon`}>
                    <Choice checked={kind === "default" && !avatar.color} label={copy.letter} onPick={() => actions.change({ avatar: undefined })}><Avatar avatar={letter} /></Choice>
                    {view.colors.map(color => (
                      <Choice key={color} checked={kind === "default" && avatar.color === color} label={`${copy.color} ${color}`} onPick={() => actions.change({ avatar: { kind: "default", color } })}>
                        <Avatar avatar={{ ...letter, color }} />
                      </Choice>
                    ))}
                    {view.presets.map(preset => (
                      <Choice key={preset.id} checked={kind === "preset" && avatar.presetId === preset.id} label={preset.label} onPick={() => actions.change({ avatar: { kind: "preset", preset_id: preset.id } })}>
                        <Avatar avatar={{ kind: "preset", glyph: preset.glyph }} />
                      </Choice>
                    ))}
                    <label className="wizard-button gwt-agent-editor__image">
                      {copy.image}
                      <input
                        type="file" accept="image/png,image/jpeg,image/webp,image/gif" data-agent-image
                        onChange={event => { const file = takeFile(event.currentTarget); if (file) actions.chooseImage(file); }}
                      />
                    </label>
                  </div>
                </div>
                {view.avatarError ? <p className="gwt-agent-editor__error" role="alert">{view.avatarError}</p> : null}
              </section>
            </>
          )}
          {view.speeds ? (
            <section>
              <h3 className="gwt-agent-editor__label" id={`${id}-speed`}>{copy.speed}</h3>
              <div className="gwt-open__sources" role="group" aria-labelledby={`${id}-speed`}>
                {view.speeds.map(speed => (
                  <button key={speed.value} type="button" aria-pressed={speed.chosen} onClick={() => actions.change({ speed: speed.value || undefined })}>{speed.label}</button>
                ))}
              </div>
              {view.speedHint ? <p className="gwt-agent-editor__note">{view.speedHint}</p> : null}
            </section>
          ) : null}
          {view.modelNote ? <p className="gwt-agent-editor__note">{view.modelNote}</p> : null}
          <label className="gwt-agent-editor__field">
            {copy.personality}
            <textarea
              rows={4} data-agent-personality placeholder={copy.personalityPlaceholder} aria-describedby={`${id}-count ${id}-hint`}
              defaultValue={draft.personality || ""} onInput={event => actions.change({ personality: event.currentTarget.value })}
            />
          </label>
          <p className="gwt-agent-editor__note" id={`${id}-count`} data-over={over || undefined}>
            {`${view.length.toLocaleString("en-US")} / ${view.personalityMax.toLocaleString("en-US")} characters`}
          </p>
          <p className="gwt-agent-editor__note" id={`${id}-hint`}>{copy.personalityHint}</p>
        </div>
        <footer className="modal-footer">
          {view.showRemove ? (
            <button type="button" className="wizard-button gwt-agent-editor__remove" data-agent-remove disabled={!view.canRemove} onClick={actions.remove}>{copy.remove}</button>
          ) : null}
          <button type="button" className="wizard-button" data-agent-cancel onClick={actions.cancelEdit}>{copy.cancel}</button>
          <button type="submit" className="wizard-button primary" data-agent-save disabled={!view.canSave}>{view.adding ? copy.add : copy.save}</button>
        </footer>
        {view.reason || (view.showRemove && !view.canRemove) ? (
          <p className="gwt-agent-editor__reason" data-agent-reason>{view.reason || copy.last}</p>
        ) : null}
      </form>
    </div>
  );
}
