// gwt settings > PM: what the Project Manager is called and drawn as
// (work-slots FR-002, settings-and-profiles FR-048).
import { useEffect, useId, useRef, useState } from "react";
import { PM_ROLE, pmFace, pmWho } from "../../../web/pm-look.js";
import { PmFace } from "../components/PmFace.jsx";
import { SettingsButton } from "../components/SettingsControls.jsx";
import { SettingsRow } from "../components/SettingsRow.jsx";
import { takeFile } from "../hosts/file-input.js";
import { useNativeChange } from "../hosts/useNativeChange.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;
const selectLook = state => state.pmLook;
const MOST_ZOOM = 4;
const STEPS = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };

// It counts once the field is left or Enter is pressed.
function Name({ id, value, onCommit }) {
  const [draft, setDraft] = useState(null);
  const input = useNativeChange(text => { setDraft(null); if (text.trim() !== value) onCommit(text); });
  return <input ref={input} id={id} type="text" className="settings-input" autoComplete="off" maxLength={40} placeholder={PM_ROLE}
    value={draft ?? value} onChange={event => setDraft(event.target.value)} onBlur={() => setDraft(null)} />;
}

// The part of a picture that stands for the Project Manager. It is moved
// by dragging or with the arrow keys, and made larger with the slider.
function Crop({ image, name, cropOf, onUse, onCancel }) {
  const [chosen, setChosen] = useState({ zoom: 1, x: 0.5, y: 0.5 });
  const zoomId = useId(), grip = useRef(null);
  const size = { width: image.naturalWidth, height: image.naturalHeight };
  const { left, top, side, x, y } = cropOf(size, chosen);
  const move = (across, down) => setChosen(({ zoom }) => ({ zoom, x: x + across / size.width, y: y + down / size.height }));
  const drag = event => {
    const from = grip.current, stage = event.currentTarget.getBoundingClientRect().width;
    if (!from || !stage) return;
    move((from.x - event.clientX) * side / stage, (from.y - event.clientY) * side / stage);
    grip.current = { x: event.clientX, y: event.clientY };
  };
  const release = () => { grip.current = null; };
  const percent = part => `${part * 100}%`;
  return <div className="pm-crop" data-pm-crop="">
    <div className="pm-crop__stage" role="group" tabIndex={0} aria-label="The part of the picture that is used. Drag it, or move it with the arrow keys."
      onPointerDown={event => { grip.current = { x: event.clientX, y: event.clientY }; event.currentTarget.setPointerCapture?.(event.pointerId); }}
      onPointerMove={drag} onPointerUp={release} onPointerCancel={release}
      onKeyDown={event => {
        const step = STEPS[event.key];
        if (!step) return;
        event.preventDefault();
        move(step[0] * side / 20, step[1] * side / 20);
      }}>
      <img src={image.src} alt="" draggable={false} style={{ width: percent(size.width / side), height: percent(size.height / side), left: percent(-left / side), top: percent(-top / side) }} />
    </div>
    <div className="pm-crop__side">
      <p className="settings-help">{name}</p>
      <label className="settings-inline-field" htmlFor={zoomId}>Size
        <input id={zoomId} type="range" min="1" max={MOST_ZOOM} step="0.05" value={chosen.zoom} onChange={event => setChosen({ zoom: Number(event.target.value), x, y })} /></label>
      <div className="settings-link-row">
        <button type="button" className="wizard-button primary" onClick={() => onUse(image, chosen)}>Use this picture</button>
        <SettingsButton onClick={onCancel}>Cancel</SettingsButton>
      </div>
    </div>
  </div>;
}

function Choices({ label, children }) {
  const id = useId();
  return <div className="pm-look__choices">
    <p className="settings-help" id={id}>{label}</p>
    <div className="settings-mark-choices" role="group" aria-labelledby={id}>{children}</div>
  </div>;
}

export function PmLook({ side, store, actions, colors, drawings }) {
  const look = useStoreSelector(side, selectLook), { error, answered, saved } = useStoreSelector(store, selectState);
  const [open, setOpen] = useState(false), [picture, setPicture] = useState(null), [problem, setProblem] = useState("");
  const nameId = useId(), input = useRef(null), asked = useRef(0), sent = useRef(null);
  // The chosen part stays until gwt has it, so that a refusal keeps it.
  useEffect(() => {
    if (sent.current === null || answered < sent.current) return;
    sent.current = null;
    if (saved) setPicture(null);
  }, [answered, saved]);
  if (!look) return null;
  const { name, role } = pmWho(look), letter = !look.drawing && !look.picture;
  const own = Boolean(look.name || look.color || !letter);
  // The last file that was asked for counts, not the last one that is ready.
  const choose = async file => {
    const ask = asked.current += 1;
    setProblem(""); setPicture(null); sent.current = null;
    let image = null, failure = "";
    try { image = await actions.openPicture(file); } catch (refused) { failure = refused.message; }
    if (asked.current !== ask) return;
    setProblem(failure);
    if (image) setPicture({ image, name: file.name });
  };
  const use = async (image, chosen) => {
    const ask = asked.current;
    try {
      const number = await actions.usePicture(image, chosen);
      if (asked.current === ask && store.read().answered < number) sent.current = number;
    } catch (refused) { setProblem(refused.message); }
  };
  const pick = change => () => { asked.current += 1; sent.current = null; setPicture(null); setProblem(""); change(); };
  const face = (key, label, shown, pressed, change) => <button key={key} type="button" className="pm-look__choice" aria-label={label} title={label}
    aria-pressed={pressed} onClick={pick(change)}><PmFace face={shown} /></button>;
  return <div data-pm-look="">
    <h3 className="settings-card-title">Name and icon of the Project Manager</h3>
    <div className="settings-card">
      <SettingsRow title="Name" labelFor={nameId}
        help="Shown on this computer and your phone, with its role beside it. It is not written into Issues or pull requests, and agents do not get it.">
        <Name id={nameId} value={look.name} onCommit={actions.setName} />
      </SettingsRow>
      <SettingsRow title="Icon">
        <span className="pm-look__now"><PmFace face={pmFace(look)} /><span>{name}{role ? <small>{role}</small> : null}</span></span>
        <SettingsButton aria-expanded={open} aria-label={open ? "Close the choice of an icon" : "Change the icon"} onClick={() => { setOpen(!open); setPicture(null); setProblem(""); }}>{open ? "Close" : "Change"}</SettingsButton>
      </SettingsRow>
      {open ? <div className="settings-mark-form pm-look__open">
        <Choices label="The first letter">
          {[0, ...colors].map(color => face(color, color ? `Letter on color ${color}` : look.name ? "Letter without a color" : "The foreman",
            pmFace({ name: look.name, color }), letter && (look.color ?? 0) === color, () => actions.setLetter(color)))}
        </Choices>
        <Choices label="A drawing of gwt">
          {drawings.map(({ id, label }) => face(id, label, pmFace({ drawing: id }), !look.picture && look.drawing === id, () => actions.setDrawing(id)))}
        </Choices>
        <Choices label="Your own picture. It stays on this computer.">
          <SettingsButton onClick={() => input.current.click()}>Choose a picture…</SettingsButton>
          <input ref={input} type="file" accept="image/*,.ico" hidden data-pm-picture-file="" onChange={event => {
            const file = takeFile(event.currentTarget);
            if (file) choose(file);
          }} />
        </Choices>
        {picture ? <Crop key={asked.current} image={picture.image} name={picture.name} cropOf={actions.cropOf} onUse={use} onCancel={() => setPicture(null)} /> : null}
      </div> : null}
      <p className="settings-help settings-row-reason pm-look__problem" role="alert">{problem || error}</p>
      {own ? <SettingsRow title="Go back" help="No name and no icon: it is called Project Manager again.">
        <SettingsButton onClick={pick(actions.reset)}>Remove name and icon</SettingsButton>
      </SettingsRow> : null}
    </div>
  </div>;
}
