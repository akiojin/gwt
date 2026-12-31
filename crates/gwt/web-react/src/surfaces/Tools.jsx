import { useId, useState } from "react";
import { CheckRow } from "./InitialSetup.jsx";
import { locale, say } from "../../../web/say.js";

// The tools of this computer (tools-and-accounts FR-028 and FR-029): one list,
// the same rows as in the first setup. A row is the tool's name and what can
// be done with it; everything else comes with a press.

const names = tools => tools.map(tool => tool.name).join(", ");

// The choice for all tools, and which tools do not follow it (FR-039). The
// rows of the list hold no more than a name and buttons, so it is said here.
function AutoUpdate({ model, onAutoUpdate }) {
  const installed = model.tools.filter(tool => tool.installed);
  const kept = installed.filter(tool => tool.keep.kept);
  const chosen = installed.filter(tool => !tool.autoUpdate.refusal && !tool.keep.kept);
  const facts = [
    [say`Follow this`, names(chosen.filter(tool => tool.autoUpdate.own == null))],
    [say`Always on`, names(chosen.filter(tool => tool.autoUpdate.own === true))],
    [say`Always off`, names(chosen.filter(tool => tool.autoUpdate.own === false))],
    [say`Not updated by gwt`, names(installed.filter(tool => tool.autoUpdate.refusal && !tool.keep.kept))],
    [say`Installed more than once`, names(installed.filter(tool => tool.copies?.several))],
    [say`Not its maker's installer`, names(installed.filter(tool => tool.copies && !tool.copies.several))],
    [say`Version kept`, kept.map(tool => `${tool.name} ${tool.keep.kept}`).join(", ")],
  ].filter(([, tools]) => tools);
  return (
    <section className="exec-env__detail" aria-label={say`Updates`}>
      <label className="settings-toggle">
        <input type="checkbox" className="settings-checkbox settings-switch" checked={model.autoUpdate} onChange={event => onAutoUpdate(event.target.checked)} />
        <span>{say`Update the installed tools when gwt starts`}</span>
      </label>
      <p className="exec-env__hint">{say`A tool that is running then is left alone. gwt never installs one by itself. Open a tool to choose for it alone.`}</p>
      {facts.length ? (
        <dl className="exec-env__facts gwt-tools__updates">
          {facts.map(([label, tools]) => <div key={label}><dt>{label}</dt><dd>{tools}</dd></div>)}
        </dl>
      ) : null}
      {model.toolsError ? <p className="exec-env__error" role="alert">{model.toolsError}</p> : null}
    </section>
  );
}

// The same choice for one tool.
function ToolAutoUpdate({ model, tool, onAutoUpdate }) {
  const name = useId();
  const { own, refusal } = tool.autoUpdate;
  const ways = [
    { value: null, title: say`Same as all tools`, text: model.autoUpdate ? say`Now: updated when gwt starts.` : say`Now: not updated by itself.` },
    { value: true, title: say`Update when gwt starts`, text: say`If ${tool.name} is running then, it is left alone.` },
    { value: false, title: say`Do not update by itself`, text: say`You can still update it here.` },
  ];
  return (
    <section className="exec-env__detail" aria-labelledby={`${name}-title`}>
      <h2 id={`${name}-title`}>{say`Automatic updates`}</h2>
      {tool.keep.kept ? <p className="exec-env__hint">{say`${tool.name} is not updated while gwt keeps ${tool.keep.kept}.`}</p> : refusal ? <p className="exec-env__hint">{refusal}</p> : (
        <div className="account-choice">
          <div className="account-choice__modes" role="radiogroup" aria-labelledby={`${name}-title`}>
            {ways.map(way => (
              <label key={way.title} className="account-choice__mode">
                <input type="radio" name={name} checked={own === way.value} onChange={() => onAutoUpdate(way.value, tool.id)} />
                <span><b>{way.title}</b> <span>{way.text}</span></span>
              </label>
            ))}
          </div>
        </div>
      )}
      {model.toolsError ? <p className="exec-env__error" role="alert">{model.toolsError}</p> : null}
    </section>
  );
}

export function Tools({ model, headingRef, actions, children = null }) {
  const { onTool, onCopy, onAutoUpdate } = actions;
  return (
    <>
      <div className="exec-env__header">
        <h1 ref={headingRef} tabIndex={-1}>{say`Tools`}</h1>
        <p className="exec-env__lead">{say`The Project Manager and the tasks run in these. One with an account is enough.`}</p>
      </div>
      {model.toolsLoaded ? (
        <ul className="gwt-initial__list gwt-tools" aria-label={say`Tools`}>
          {model.tools.map(row => <CheckRow key={row.id} row={row} copyLabel={say`Copy`} actions={{ row: onTool, copy: onCopy }} />)}
        </ul>
      ) : <p className="exec-env__hint" role="status">{say`Loading tools…`}</p>}
      {model.toolsLoaded ? <AutoUpdate model={model} onAutoUpdate={onAutoUpdate} /> : null}
      {children}
    </>
  );
}

// Which copies are here, and leaving only the one its maker's own way installs
// (FR-041). What goes is named before anything is pressed.
function Copies({ tool, disabled, onUseOfficial }) {
  const title = useId();
  const { several, items, command, source, editsShell, updates } = tool.copies;
  const goes = items.filter(item => item.removal && !item.byHand);
  const stays = items.filter(item => !item.official && (item.byHand || !item.removal));
  const installer = source ? say`its maker's installer from ${source}` : say`its maker's installer`;
  return (
    <section className="exec-env__detail gwt-tools__copies" aria-labelledby={title}>
      <h2 id={title}>{say`How it is installed`}</h2>
      <p>{!several ? [say`This ${tool.name} did not come from its maker's own installer.`, updates && say`gwt goes on updating it as it is.`].filter(Boolean).join(" ")
        : tool.keep.kept ? say`This computer has ${items.length} copies of ${tool.name}. gwt uses the ${tool.keep.kept} it keeps, and updates none of them until one is left.`
          : say`This computer has ${items.length} copies of ${tool.name}. gwt uses the first, and updates none of them until one is left.`}</p>
      <ul className="exec-env__places">
        {items.map(item => <li key={item.path}><b>{item.version}</b>{` · ${item.way} · `}<code>{item.path}</code></li>)}
      </ul>
      <p className="exec-env__hint">{!goes.length ? say`To leave only the official one, gwt runs ${installer}, checks that it runs, and removes nothing.`
        : several ? say`To leave only the official one, gwt runs ${installer}, checks that it runs, and then removes this:`
          : say`To leave only the official one, gwt runs ${installer}, checks that it runs, and then removes this one.`}</p>
      {several && goes.length ? <ul className="exec-env__places">{goes.map(item => <li key={item.path}><code>{item.path}</code></li>)}</ul> : null}
      {stays.map(item => (
        <p key={item.path} className="exec-env__hint">{item.byHand ? say`An administrator has to remove this one. Run it in a terminal afterwards: ${<code key="run">{item.removal}</code>}`
          : say`gwt cannot tell how this one was installed, so remove it yourself afterwards: ${<code key="path">{item.path}</code>}`}</p>
      ))}
      <details className="exec-env__more"><summary>{say`Commands`}</summary><ul className="exec-env__places">{[command, ...goes.map(item => item.removal)].filter(Boolean).map(line => <li key={line}><code>{line}</code></li>)}</ul></details>
      <p className="exec-env__hint">{say`Your sign-ins, settings and conversations stay. If something fails on the way, the one you have now stays too.`}{editsShell ? ` ${say`A line may be added to your shell's startup file, so that new terminals find it.`}` : ""}</p>
      <div className="exec-env__actions"><button type="button" disabled={disabled} onClick={() => onUseOfficial(tool.id)}>{say`Switch to the official one`}</button></div>
    </section>
  );
}

const published = time => {
  const date = new Date(time);
  return Number.isNaN(date.getTime()) ? "" : ` · ${date.toLocaleDateString(locale, { year: "numeric", month: "short", day: "numeric" })}`;
};

// Going back to an earlier version and staying on it (FR-040).
function KeepVersion({ tool, onVersions, onKeep }) {
  const title = useId();
  const [picked, setPicked] = useState("");
  const { kept, lost, refusal, reading, choices, error } = tool.keep;
  const busy = Boolean(tool.busy);
  const others = (choices || []).filter(choice => choice.version !== kept || lost);
  return (
    <section className="exec-env__detail gwt-tools__keep" aria-labelledby={title}>
      <h2 id={title}>{say`Keep one version`}</h2>
      {refusal ? <p className="exec-env__hint">{refusal}</p> : (
        <>
          <p>{lost ? say`gwt's copy of ${kept} is gone. Choose a version again, or stop keeping one.`
            : kept ? say`Agents that gwt starts use ${kept} until you stop keeping it.`
            : say`If a new version causes trouble, go back to an earlier one and stay on it.`}</p>
          <p className="exec-env__hint">{say`gwt uses a copy of its own. The ${tool.name} you installed, its settings and what you start outside gwt stay as they are, and running agents finish on the version they started with. gwt has not been tried with every earlier version.`}</p>
          {others.length ? (
            <label className="gwt-tools__versions">
              <span>{say`Version`}</span>
              <select className="settings-select" value={picked} disabled={busy} onChange={event => setPicked(event.target.value)}>
                <option value="">{say`Choose…`}</option>
                {others.map(choice => <option key={choice.version} value={choice.version}>{choice.version}{published(choice.published)}</option>)}
              </select>
            </label>
          ) : null}
          {error ? <p className="exec-env__error" role="alert">{error}</p> : null}
          {reading ? <p className="exec-env__hint" role="status">{say`Reading the versions…`}</p> : null}
          <div className="exec-env__actions">
            {others.length ? <button type="button" disabled={busy || !picked} onClick={() => { onKeep(tool.id, picked); setPicked(""); }}>{say`Use this version`}</button>
              : reading ? null : <button type="button" disabled={busy} onClick={() => onVersions(tool.id)}>{kept ? say`Choose another version` : say`Choose a version`}</button>}
            {kept ? <button type="button" disabled={busy} onClick={() => onKeep(tool.id, null)}>{say`Stop keeping it`}</button> : null}
          </div>
        </>
      )}
    </section>
  );
}

// What a person has to put right: it failed, or none of its accounts is signed in.
export const needsAttention = tool => Boolean(tool.installed && (tool.error
  || (tool.items.length && tool.items.every(item => item.state.kind === "signed_out"))));

function versionNote({ copies, version, latest, latestError, upToDate, updateAvailable, keep }) {
  if (updateAvailable && keep.kept) return say`New version ${latest}. Not installed while you keep this one.`;
  if (updateAvailable && copies?.several) return say`New version ${latest}. Not installed while there is more than one copy.`;
  if (updateAvailable) return say`New version ${latest}`;
  if (version && upToDate) return say`Up to date`;
  return latestError || say`Whether a newer one exists is not known.`;
}

// The file says PreToolUse where Codex says pre_tool_use.
const eventName = event => event.replace(/(?:^|_)([a-z])/g, (_, letter) => letter.toUpperCase());

const Places = ({ items }) => (
  <ul className="exec-env__places">
    {items.map(({ path, event, group, hook }) => (
      <li key={`${path}:${event}:${group}:${hook}`}><b>{eventName(event)}</b>{` · ${say`entry ${group}, hook ${hook}`} · `}<code>{path}</code></li>
    ))}
  </ul>
);

// Hooks in the open project that gwt found and does not touch.
function LeftAlone({ name, left: { unverified, disabled } }) {
  return (
    <section className="exec-env__detail" aria-label={say`Hooks gwt leaves alone`} data-hooks-left="">
      <h2>{say`Hooks gwt leaves alone in this project`}</h2>
      {unverified.length ? (
        <>
          <p className="exec-env__hint">{say`These mention gwt but are not in a form gwt writes, so gwt does not change or remove them. If you do not use one, remove it in the file.`}</p>
          <Places items={unverified} />
        </>
      ) : null}
      {disabled.length ? (
        <>
          <p className="exec-env__hint">{say`You turned these gwt hooks off in ${name}. They stay off, so gwt may miss part of what ${name} does.`}</p>
          <Places items={disabled} />
        </>
      ) : null}
    </section>
  );
}

export function Tool({ model, tool, headingRef, actions }) {
  const { onNavigate, onTool, onAutoUpdate, onVersions, onKeep, onUseOfficial } = actions;
  const update = tool?.actions.find(action => action.kind === "update");
  return (
    <>
      <div className="exec-env__header">
        <button type="button" className="exec-env__back" onClick={() => onNavigate("tools")}>{say`← Tools`}</button>
        <h1 ref={headingRef} tabIndex={-1}>{tool?.name || say`Tool`}</h1>
        {tool?.installed ? null : <p className="exec-env__lead">{model.toolsLoaded ? say`This tool is not installed.` : say`Loading tools…`}</p>}
      </div>
      {tool?.installed ? (
        <>
          <section className="exec-env__detail" aria-label={say`Version`}>
            <dl className="exec-env__facts">
              <div><dt>{say`Version`}</dt><dd>{tool.keep.kept && !tool.keep.lost ? say`${tool.version || say`Not known`} (kept)` : tool.version || say`Not known`}</dd></div>
              <div><dt>{say`Updates`}</dt><dd>{versionNote(tool)}</dd></div>
            </dl>
            {tool.busy ? <p className="exec-env__hint" role="status">{`${tool.busy}…`}</p> : update ? (
              <div className="exec-env__actions"><button type="button" disabled={update.disabled} onClick={() => onTool("update", tool.id)}>{say`Update`}</button></div>
            ) : null}
            {tool.error ? <p className="exec-env__error" role="alert">{tool.error}</p> : null}
          </section>
          {tool.copies ? <Copies tool={tool} disabled={Boolean(tool.busy)} onUseOfficial={onUseOfficial} /> : null}
          <section className="exec-env__detail" aria-label={say`Accounts it uses`}>
            <h2>{say`Accounts it uses`}</h2>
            {tool.items.length ? (
              <ul className="gwt-env__choices gwt-account__tools">
                {tool.items.map(item => (
                  <li key={item.id}>
                    <span><b>{item.title}</b>{item.state.label ? <span>{item.state.label}</span> : null}</span>
                    <button type="button" aria-label={say`Open ${item.title}`} onClick={() => onNavigate("detail", item.id)}>{say`Open`}</button>
                  </li>
                ))}
              </ul>
            ) : <p className="exec-env__hint">{say`None yet.`}</p>}
            {tool.canAdd ? <div className="exec-env__actions"><button type="button" onClick={() => onTool("addAccount", tool.id)}>{say`Add account`}</button></div> : null}
          </section>
          {tool.left ? <LeftAlone name={tool.name} left={tool.left} /> : null}
          <KeepVersion key={tool.id} tool={tool} onVersions={onVersions} onKeep={onKeep} />
          <ToolAutoUpdate model={model} tool={tool} onAutoUpdate={onAutoUpdate} />
        </>
      ) : null}
    </>
  );
}
