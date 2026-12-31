// Settings > Measurement > Developer Mode (specs/core/developer-mode.md FR-029).
import { useEffect, useState } from "react";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { clockOf } from "../../../web/time-format.js";
import { say, said } from "../../../web/say.js";

const COPY = {
  mode: [say`Developer Mode`, say`Adds detailed records to gwt's log: what ran, how long it took and how much was sent to the screen. It changes only what is recorded, not how gwt works. Prompts, terminal text, Issue text, paths and keys are never recorded. It stays on until you turn it off.`],
  capture: [say`Record for a while`, say`Keeps the same records in memory, also while Developer Mode is off. You can read them before you save a file.`],
  contents: [say`Recorded data`, say`This is all that the file will hold. gwt sends it nowhere.`],
  next: [say`Record the next start`, say`Records the first 2 minutes of the next start, once.`],
  loading: say`Loading…`,
};
const SCOPES = [
  ["all", say`Everything`],
  ["event_loop", say`Screen events`],
  ["operations", say`gwtd operations`],
  ["routes", say`Measured actions`],
  ["sent", say`What was sent to the screen`],
];
const DURATIONS = [["60", say`1 minute`], ["300", say`${5} minutes`], ["600", say`${10} minutes`]];
const ENDINGS = {
  time: say`The time was up.`,
  stopped: say`You stopped it.`,
  full: say`It was full, so it ended early.`,
};

const selectState = state => state;
const number = count => count.toLocaleString("en-US");

// What is missing from the records. Missing is never shown as "none" when gwt
// cannot know it.
export function developerModeNotes({ kept_one_in: keptOneIn, cpu_percent_limit: limit, losses: { thinned, busy, log } }) {
  const notes = [];
  if (keptOneIn > 1) notes.push(say`Keeping 1 of ${keptOneIn} records: recording passed its limit of ${limit}% of one CPU core.`);
  if (thinned + busy > 0) {
    notes.push(thinned + busy === 1 ? say`1 record left out since gwt started (${number(thinned)} over the limit, ${number(busy)} while busy).`
      : say`${number(thinned + busy)} records left out since gwt started (${number(thinned)} over the limit, ${number(busy)} while busy).`);
  }
  if (!log) notes.push(say`gwt cannot tell whether its log lost records, because it has no log now.`);
  else if (log.overflowed + log.write_failed > 0) {
    const lost = log.overflowed + log.write_failed, fast = number(log.overflowed), unwritten = number(log.write_failed);
    notes.push(lost === 1 ? say`The log lost 1 line since gwt started (${fast} too fast, ${unwritten} not written to disk).`
      : say`The log lost ${number(lost)} lines since gwt started (${fast} too fast, ${unwritten} not written to disk).`);
  }
  return notes;
}

export function captureText(capture) {
  if (capture.ended) {
    const kept = capture.entries === 1 ? say`1 record kept in memory.` : say`${number(capture.entries)} records kept in memory.`;
    return `${kept} ${ENDINGS[capture.ended]} ${say`Quitting gwt discards them.`}`;
  }
  const end = new Date(Date.parse(capture.started_at) + capture.seconds * 1000);
  return capture.trigger === "startup" ? say`Recording this start until ${clockOf(end)}. Nothing is written to a file.`
    : say`Recording until ${clockOf(end)}. Nothing is written to a file.`;
}

function Switch({ label, checked, disabled, onChange }) {
  return <input type="checkbox" role="switch" className="settings-checkbox settings-switch" aria-label={label}
    checked={checked} disabled={disabled} onChange={() => onChange(!checked)} />;
}

function Choice({ label, choices, value, disabled, onChange }) {
  return <select className="settings-select" aria-label={label} value={value} disabled={disabled} onChange={event => onChange(event.currentTarget.value)}>
    {choices.map(([choice, name]) => <option key={choice} value={choice}>{name}</option>)}
  </select>;
}

const Press = ({ children, ...rest }) => <button type="button" className="wizard-button" {...rest}>{children}</button>;

function Capture({ capture, locked, actions }) {
  const [scope, setScope] = useState(SCOPES[0][0]);
  const [seconds, setSeconds] = useState(DURATIONS[0][0]);
  if (!capture) {
    return <>
      <Choice label={say`What to record`} choices={SCOPES} value={scope} disabled={locked} onChange={setScope} />
      <Choice label={say`How long to record`} choices={DURATIONS} value={seconds} disabled={locked} onChange={setSeconds} />
      <Press disabled={locked} onClick={() => actions.start(scope, Number(seconds))}>{say`Record`}</Press>
    </>;
  }
  if (!capture.ended) return <Press disabled={locked} onClick={actions.stop}>{say`Stop`}</Press>;
  return <>
    <Press disabled={locked} onClick={actions.review}>{say`Review##recording`}</Press>
    <Press disabled={locked} onClick={actions.discard}>{say`Discard`}</Press>
  </>;
}

// The browser saves exactly the text that is shown.
function Contents({ text, startedAt }) {
  const [href, setHref] = useState(null);
  useEffect(() => {
    const url = URL.createObjectURL(new Blob([text], { type: "application/x-ndjson" }));
    setHref(url);
    return () => URL.revokeObjectURL(url);
  }, [text]);
  const file = `gwt-developer-mode-${startedAt.slice(0, 19).replaceAll(":", "-")}.jsonl`;
  return <SettingsRow title={COPY.contents[0]} help={COPY.contents[1]} stacked
    details={<pre className="developer-mode-contents" tabIndex={0} aria-label={COPY.contents[0]}>{text}</pre>}>
    <a className="wizard-button" href={href} download={file}>{say`Save file`}</a>
  </SettingsRow>;
}

export function DeveloperMode({ store, actions }) {
  const { status, text, error, pending } = useStoreSelector(store, selectState);
  const locked = pending || !status;
  const capture = status?.capture ?? null;
  const notes = status ? developerModeNotes(status).join(" ") : error ? "" : COPY.loading;
  return <>
    <SettingsRow title={COPY.mode[0]} help={COPY.mode[1]} details={<>
      {notes ? <Help data-developer-mode="notes">{notes}</Help> : null}
      {error ? <Help className="settings-help settings-row-attention" role="alert">{said(error)}</Help> : null}
    </>}>
      <Switch label={COPY.mode[0]} checked={Boolean(status?.enabled)} disabled={locked} onChange={actions.setEnabled} />
    </SettingsRow>
    <SettingsRow title={COPY.capture[0]} help={COPY.capture[1]}
      details={capture ? <Help role="status">{captureText(capture)}</Help> : null}>
      <Capture capture={capture} locked={locked} actions={actions} />
    </SettingsRow>
    {text && capture ? <Contents text={text} startedAt={capture.started_at} /> : null}
    <SettingsRow title={COPY.next[0]} help={COPY.next[1]}>
      <Switch label={COPY.next[0]} checked={Boolean(status?.capture_next_start)} disabled={locked}
        onChange={checked => actions.reserveNextStart(checked ? "all" : null)} />
    </SettingsRow>
  </>;
}
