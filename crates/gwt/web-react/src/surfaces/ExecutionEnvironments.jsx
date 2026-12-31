import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ToolNavigation } from "../components/ToolNavigation.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { Consumption, ProviderUsage as ProviderUsageCard } from "./ProviderUsage.jsx";
import { localTimeLabel } from "./time-labels.js";
import { AddAccount } from "./AddAccount.jsx";
import { AccountColumn } from "./AccountColumn.jsx";
import { Tool, Tools, needsAttention } from "./Tools.jsx";
import { LocalModel } from "./LocalModel.jsx";
import { AGENT_TOOLS, AgentTool, MoreTools } from "./AgentTools.jsx";
import { EnvironmentName, EnvironmentRuntime, ToolSettings, WhereItRuns } from "./ExecutionEnvironmentForms.jsx";
import { AccountLogin, AccountSessions, CopilotSignIn, DeleteRow, ReplaceSignIn } from "./AccountPool.jsx";

// The accounts of this computer (tools-and-accounts FR-004 and FR-020). One
// column in the order of use, one row each; what is left of its plan and its
// limits are on the row. The store carries rows the host derived from the
// definitions, the usage snapshot and the tool catalog — nothing is invented
// here.
const selectModel = state => state;

// SPEC #7347 AC-1 / AC-2: every provider the backend lists, with its label and
// its default sign-in's usage. Unreadable usage says n/a; the reason and the
// unknown limits are the row's tooltip.
function ProviderUsage({ rows }) {
  if (!rows?.length) return null;
  return (
    <details className="exec-env__providers">
      <summary>Usage of every tool</summary>
      <ul className="exec-env__provider-list">
        {rows.map(row => {
          const reset = row.na ? null : localTimeLabel(row.resetsAt);
          return (
            <li key={row.provider} className="exec-env__provider" data-provider={row.provider}
              data-na={row.na ? "true" : undefined} data-severity={row.severity || undefined}
              title={row.naReason || undefined} aria-description={row.naReason || undefined}>
              <span className="exec-env__provider-label" aria-hidden="true">{row.shortLabel}</span>
              <span className="exec-env__provider-name">{row.name}</span>
              <span className="exec-env__provider-usage">
                {row.usage}
                {reset ? <>{" · resets "}<time dateTime={row.resetsAt}>{reset}</time></> : null}
              </span>
            </li>
          );
        })}
      </ul>
    </details>
  );
}

// Issue #7841 AC-2: the latest limit gwt saw the sign-in hit, shown even when
// the provider reports no usage.
function LastLimit({ usage }) {
  const limit = usage?.lastLimit;
  if (!limit) return null;
  const detected = localTimeLabel(limit.detectedAt);
  const reset = localTimeLabel(limit.resetsAt);
  return (
    <p className="exec-env__meta" data-last-limit="">
      {"Last limit hit "}
      <time dateTime={limit.detectedAt}>{detected}</time>
      {reset ? (
        <>
          {" · resets "}
          <time dateTime={limit.resetsAt}>{reset}</time>
        </>
      ) : " · reset time not given"}
    </p>
  );
}

function Accounts({ model, headingRef, actions }) {
  const { onNavigate, onSignIn, onMove, onUse, onResumeNextPoolAccount } = actions;
  const column = model.column || [];
  return (
    <>
      <div className="gwt-env__top">
        <div className="exec-env__header">
          <h1 ref={headingRef} tabIndex={-1}>Accounts</h1>
          <p className="exec-env__lead">
            The numbers are the order in which the Project Manager uses them.
          </p>
          <p className="exec-env__hint" data-same-chance="">{SAME_CHANCE}</p>
          <details className="gwt-env__moves">
            <summary>When the Project Manager moves to another account</summary>
            <p className="exec-env__hint">{PM_MOVES}</p>
          </details>
          <details className="gwt-env__moves">
            <summary>When a task reaches a limit</summary>
            <p className="exec-env__hint">{TASK_MOVES}</p>
          </details>
          {(model.projectAccounts || []).some(project => project.url) ? <p className="exec-env__hint" data-account-projects>
            {"A project can use only some of them. Choose in the settings of "}
            {model.projectAccounts.filter(project => project.url).map((project, index) => <span key={project.id}>{index ? ", " : ""}<a href={project.url}>{project.title}</a></span>)}.
          </p> : null}
        </div>
        <button type="button" className="exec-env__primary" onClick={() => onNavigate("add")}>Add account</button>
      </div>
      {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
      {column.length === 0 ? (
        <div className="exec-env__empty">
          <h2>{model.loaded ? "No accounts yet" : "Loading accounts…"}</h2>
          {model.loaded ? <p>The Project Manager and the tasks need at least one to work.</p> : null}
        </div>
      ) : (
        <AccountColumn column={column} saving={model.saving} onOpen={id => onNavigate("detail", id)} onSignIn={onSignIn} onMove={onMove} onUse={onUse} />
      )}
      <AccountSessions sessions={model.activeSessions || []} rows={actions.rows} saving={model.saving} onResume={onResumeNextPoolAccount} />
      <ProviderUsage rows={model.providerUsage} />
    </>
  );
}

// launch-profile-candidate-pool FR-4153: which file, where, and what to do.
function SettingsProblem({ tool, problem, saving, onCheckAgain }) {
  return (
    <section className="exec-env__detail" aria-label="Settings file" data-settings-problem>
      <h2>{`${tool} cannot read its settings file`}</h2>
      <dl className="exec-env__facts">
        <div><dt>File</dt><dd><code>{problem.path}</code></dd></div>
        <div><dt>What is wrong</dt><dd>{problem.line ? `${problem.reason} Look at line ${problem.line}.` : problem.reason}</dd></div>
      </dl>
      <p className="exec-env__hint">Open the file, correct it and save it. gwt does not change it.</p>
      <div className="exec-env__actions"><button type="button" disabled={saving} onClick={onCheckAgain}>Check again</button></div>
    </section>
  );
}

// What is left of an account, and how gwt knows it.
function UsageAndLimits({ usage, toolName, getAccountUsage, onSetUsageCollection }) {
  const usageKnown = usage && usage.status.kind !== "unknown";
  // What is left is told by nobody, but this computer may know what was used.
  const used = usage && !usageKnown ? getAccountUsage(usage.provider, usage.poolAccountId)?.consumption : null;
  return (
    <section className="exec-env__detail" aria-label="Usage and limits">
      <h2>Usage and limits</h2>
      {usageKnown ? (
        <div className="exec-env__usage-slot" data-usage-slot={`${usage.provider}:${usage.poolAccountId}`}>
          <ProviderUsageCard {...getAccountUsage(usage.provider, usage.poolAccountId)} />
        </div>
      ) : (
        <>
          <p className="exec-env__hint">{`${used ? `${toolName} does not say how much is left` : usage?.status.label || "Usage unknown"}. gwt notices a limit only when a session reaches it.`}</p>
          {used ? <div className="exec-env__usage-slot" data-tokens-used=""><Consumption data={used} /></div> : null}
        </>
      )}
      {usage?.windows.some(window => window.forecast) ? (
        <p className="exec-env__hint">
          The estimates follow how fast each limit was used lately: over the last hour for a 5-hour limit, and over the last day for a weekly one.
        </p>
      ) : null}
      <LastLimit usage={usage} />
      {usage?.provider === "claude_code" ? (
        <>
          <label className="settings-toggle">
            <input type="checkbox" className="settings-checkbox settings-switch" checked={usage.collectionEnabled} onChange={() => onSetUsageCollection(usage.provider, !usage.collectionEnabled)} />
            <span>Read how much of the Claude plan is left</span>
          </label>
          <p className="exec-env__hint">
            Applies to every Claude sign-in. gwt asks Claude Code on this computer, at most once every 3 minutes. No model runs and nothing is taken from the plan.
            While this is off, gwt does not ask, and learns of a limit only when a session reaches it.
          </p>
        </>
      ) : usage?.provider === "codex" ? (
        <p className="exec-env__hint">Read from the session files Codex keeps on this computer. When they are old, gwt asks Codex, at most once every 3 minutes. No model runs and nothing is taken from the plan.</p>
      ) : null}
    </section>
  );
}

// agent-management FR-262: what the person answered when gwt asked, once, and
// the way back to the question.
function WithoutAsking({ state, on, saving, onTakeBack }) {
  const answered = typeof state.accepted === "boolean", at = answered && localTimeLabel(state.answeredAt);
  const when = at ? <>{" ("}<time dateTime={state.answeredAt}>{at}</time>{")"}</> : null;
  return (
    <section className="exec-env__detail" aria-label="Running without asking first" data-without-asking={answered ? (state.accepted ? "yes" : "no") : state.inClaudeCode ? "claude-code" : "open"}>
      <h2>Running without asking first</h2>
      {answered ? (
        <>
          <p>{state.accepted ? <>You said yes{when}. What gwt starts on this account changes files and runs commands without asking about each one.</>
            : <>You said no{when}. Claude Code asks in its terminal, and the Project Manager and tasks wait there.</>}</p>
          <p className="exec-env__hint">{state.inClaudeCode ? "You also accepted this in Claude Code itself. gwt does not change that, so Claude Code does not ask."
            : !on ? "Take your answer back and gwt asks again once this account is turned on."
              : "Take your answer back and gwt asks again on Home. Until you answer, it starts nothing by itself on this account. What runs now goes on."}</p>
          <div className="exec-env__actions"><button type="button" disabled={saving} onClick={onTakeBack}>Take my answer back</button></div>
        </>
      ) : <p>{state.inClaudeCode ? "You accepted this in Claude Code itself, so it does not ask. gwt does not change that."
        : !on ? "Not answered yet. gwt asks once this account is turned on."
          : "Not answered yet. gwt asks on Home, and starts nothing by itself on this account until you answer."}</p>}
    </section>
  );
}

function Detail({ model, row, headingRef, actions }) {
  const { onTakeBackAnswer, onNavigate, onCheckAgain, onRename, onUpdate, onSignIn, onDelete, onUse, onUseForPm, getAccountUsage, onSetUsageCollection } = actions;
  const back = <button type="button" className="exec-env__back" onClick={() => onNavigate("environments")}>← Accounts</button>;
  if (!row) {
    return (
      <div className="exec-env__header">
        {back}
        <h1 ref={headingRef} tabIndex={-1}>Account</h1>
        <p className="exec-env__lead">{model.loaded ? "This account no longer exists." : "Loading account…"}</p>
      </div>
    );
  }
  const { environment, account, usage } = row;
  // An account is used or not as a whole; another tool on its plan is left to
  // the Project Manager's own list.
  const place = (model.column || []).find(item => item.id === row.id);
  const onlyForPm = row.listed && new Set((model.rows || []).filter(item => item.listed).map(item => item.environment.id)).size === 1;
  const save = change => {
    const runtime = environment.runtime || {};
    onUpdate(environment.id, { runtime: { ...runtime, model: runtime.model || null, skip_permissions: Boolean(runtime.skip_permissions), fast_mode: Boolean(runtime.fast_mode), ...change } });
  };
  return (
    <>
      <div className="exec-env__header">
        {back}
        <h1 ref={headingRef} tabIndex={-1}>{place ? [place.maker, place.product].filter(Boolean).join(" ") : row.name}</h1>
        {place || row.state.label ? <p className="exec-env__lead" data-state={row.state.kind}>{[place?.who, row.state.label].filter(Boolean).join(" · ")}</p> : null}
      </div>
      {environment.settingsProblem ? (
        <SettingsProblem tool={row.toolName} problem={environment.settingsProblem} saving={model.saving} onCheckAgain={onCheckAgain} />
      ) : null}
      <EnvironmentName key={`${row.id}:${place ? place.named : row.name}`} name={place ? place.named || "" : row.name} automatic={place?.who} onSave={name => onRename(row.id, name)} />
      <section className="exec-env__detail" aria-label="Tool and connection">
        <dl className="exec-env__facts">
          <div>
            <dt>Tool</dt>
            <dd>
              {[row.toolName, environment.toolVersion].filter(Boolean).join(" ")}
              {environment.updateAvailable || row.state.kind === "not_installed" ? (
                <> <button type="button" onClick={() => onNavigate(row.state.kind === "not_installed" ? "tools" : "tool", row.tool)}>{environment.updateAvailable ? "Tool update available" : "Install the tool"}</button></>
              ) : null}
            </dd>
          </div>
          {row.hookNote ? <div data-without-hooks><dt>Safety checks</dt><dd>{row.hookNote}</dd></div> : null}
          <div><dt>Connects to</dt><dd>{row.connection}</dd></div>
          {account ? <div><dt>Sign-in</dt><dd>{[account.signIn.label, account.signInIdentity || usage?.accountLabel, usage?.plan].filter(Boolean).join(" · ")}</dd></div> : null}
          {!place && environment.projects.length ? (
            <div><dt>Used by</dt><dd data-used-by>{environment.projects.map(project => project.title).join(", ")}</dd></div>
          ) : null}
        </dl>
        {account ? (
          <div className="exec-env__actions">
            {account.canSignIn ? <button type="button" disabled={model.saving} onClick={() => onSignIn(row)}>{account.replacesSignIn ? "Sign in with another account" : account.signedIn ? "Sign in again" : "Sign in"}</button> : null}
            {place?.planPage ? <a className="wizard-button" href={place.planPage} target="_blank" rel="noopener noreferrer" data-plan-page>{place.kind === "api_key" ? "See its cost" : "Open the plan's page"}</a> : null}
          </div>
        ) : null}
        {place ? (
          <>
            <label className="settings-toggle">
              <input type="checkbox" className="settings-checkbox settings-switch" checked={place.on} disabled={place.onlyOne || model.saving} onChange={() => onUse(place.id, !place.on)} />
              <span>Use this account on this computer</span>
            </label>
            {place.note ? <p className="exec-env__hint" data-only-new-work>{place.note}.</p> : null}
            {place.onlyOne ? <p className="exec-env__hint">Keep at least one account on. Nothing could start without it.</p> : null}
          </>
        ) : (
          <>
            <label className="settings-toggle">
              <input type="checkbox" className="settings-checkbox settings-switch" checked={row.listed} disabled={onlyForPm || model.saving} onChange={() => onUseForPm(row.id, !row.listed)} />
              <span>The Project Manager uses this</span>
            </label>
            {onlyForPm ? <p className="exec-env__hint">The Project Manager needs at least one tool.</p> : null}
          </>
        )}
      </section>
      {account?.withoutAsking ? <WithoutAsking state={account.withoutAsking} on={place ? place.on : true} saving={model.saving} onTakeBack={() => onTakeBackAnswer(account.id)} /> : null}
      {account ? (
        <UsageAndLimits usage={usage} toolName={row.toolName} getAccountUsage={getAccountUsage} onSetUsageCollection={onSetUsageCollection} />
      ) : null}
      <AccountSessions sessions={model.activeSessions || []} rows={actions.rows} account={account?.id ?? row.id} saving={model.saving} onResume={actions.onResumeNextPoolAccount} />
      {place ? <AccountProjects id={place.id} on={place.on} projects={model.projectAccounts || []} /> : null}
      {environment.readOnlyReason ? <ToolSettings environment={environment} /> : null}
      <details className="exec-env__detail">
        <summary>Advanced</summary>
        {environment.readOnlyReason ? null : (
          <EnvironmentRuntime environment={environment} model={model} onSave={save} />
        )}
        <WhereItRuns runtime={environment.runtime || {}} shellSupported={Boolean(model.definitions?.windows_shell_supported)} onSave={save} />
      </details>
      <p className="exec-env__status" role="status">{model.saving ? "Saving…" : model.saved ? "Saved" : ""}</p>
      {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
      <div className="exec-env__actions">
        <button type="button" className="exec-env__danger" disabled={Boolean(row.deleteBlockedReason) || model.saving}
          aria-describedby={row.deleteBlockedReason ? "exec-env-delete-reason" : undefined} onClick={() => onDelete(row)}>Delete</button>
        {row.deleteBlockedReason ? <p className="exec-env__reason" id="exec-env-delete-reason">{row.deleteBlockedReason}</p> : null}
      </div>
    </>
  );
}

// What turning an account on means for tasks (monitor/launch-resolver FR-030 and FR-038).
const SAME_CHANCE = "For each new task, gwt picks one of the tools at random. At first all are equally likely, also one that is billed for each use. Later, good and fast work makes a tool more likely.";

// monitor/launch-resolver FR-026, in the words of the list.
const PM_MOVES = "It moves after a reply once less than 20% of its plan is left and another account has at least half of its plan. If none has that much, it stays until 5% is left and then takes the account with the most. It does not move back by itself. When every account is used up, it waits for the one that comes back first.";

// monitor/launch-resolver FR-024 and FR-030, and tools-and-accounts FR-043, in the words
// of the list.
const TASK_MOVES = "It goes on in the same conversation with another account of the same tool. When none is left, gwt picks another tool at random that has a model of the task's level. That one starts a new conversation and receives what was done so far. GLM, DeepSeek and Kimi count as tools of their own. Of two keys of the same one, the second does not take over. When every tool of that level is at its limit, the task waits. The task stays where it went. Once the limit is over, the tool is drawn again.";

// Projects that chose this account and no other.
const onlyIn = (projects = [], id) => projects.filter(project => !project.same && project.accounts.length === 1 && project.accounts[0] === id);

// Which open projects use the account, and why (tools-and-accounts FR-032).
function AccountProjects({ id, on, projects }) {
  if (!projects.length) return null;
  const used = on ? "so it is used" : "but the account is turned off on this computer";
  return (
    <section className="exec-env__detail" aria-label="Projects">
      <h2>Projects</h2>
      <ul className="gwt-env__choices gwt-account__tools">
        {projects.map(project => (
          <li key={project.id} data-project={project.id}>
            <span><b>{project.title}</b><span>{project.same ? `Same as this computer, ${used}` : project.accounts.includes(id) ? `Chosen, ${used}` : "Not chosen, so it is not used"}</span></span>
            {project.url ? <a className="wizard-button" href={project.url} aria-label={`Change the accounts of ${project.title}`}>Change</a> : null}
          </li>
        ))}
      </ul>
    </section>
  );
}

const nothing = () => {};

export function ExecutionEnvironments({
  store, toolActions, agentTools = null, getAccountUsage = nothing, onNavigate = nothing, onSetUsageCollection = nothing,
  onTool = nothing, onCopy = nothing, onAutoUpdate = nothing, onVersions = nothing, onKeep = nothing, onUseOfficial = nothing,
  onCheckAgain = nothing, onUpdate = nothing, onDelete = nothing, onMove = nothing, onRename = nothing, onUseForPm = nothing,
  onAddPoolAccount = nothing, onSignInPoolAccount = nothing, onSaveCopilotAccount = nothing, onSaveApiKey = nothing, onUse = nothing,
  onLook = nothing, onForgetLook = nothing, onAddServer = nothing, onChangeServer = nothing,
  onDeletePoolAccount = nothing, onTakeBackAnswer = nothing, onResumeNextPoolAccount = nothing, onMountLoginTerminal = nothing, onCloseLogin = nothing,
}) {
  const model = useStoreSelector(store, selectModel, { frame: true }) || {};
  const view = model.view || { name: "environments", key: null };
  const [dialog, setDialog] = useState(null);
  const headingRef = useRef(null);
  const shownRef = useRef(null);
  const agentTool = agentTools && AGENT_TOOLS.find(([id]) => id === view.name);
  const inTools = view.name === "tools" || view.name === "tool" || Boolean(agentTool);
  const viewKey = `${view.name}:${view.key || ""}`;
  // Moving between views replaces the whole body, so keyboard focus follows
  // to the new heading. The first render leaves focus where the user had it.
  // Before the dialogs' effects: a sign-in opens with the view it returns to,
  // and its terminal is what the user types into.
  useLayoutEffect(() => {
    if (shownRef.current !== null && shownRef.current !== viewKey) focusElement(headingRef.current);
    shownRef.current = viewKey;
  }, [viewKey]);
  const { login } = model;
  useEffect(() => { if (login) setDialog(null); }, [login]);
  // A dialog or a session names an account as the list does.
  const titles = new Map((model.column || []).map(item => [item.id, item.title]));
  const rows = (model.rows || []).map(item => ({ ...item, title: titles.get(item.id) || item.name, who: (model.column || []).find(place => place.id === item.id)?.who }));
  const row = rows.find(item => item.id === view.key) || rows.find(item => item.environment.id === view.key) || null;
  const server = view.name === "detail" ? (model.column || []).find(item => item.id === view.key && item.server) : null;
  const target = rows.find(item => item.id === dialog?.id);
  const closeDialog = () => setDialog(null);
  // Copilot has no sign-in command to run here; it takes a token instead.
  const signIn = item => item.tool === "gh" ? setDialog({ kind: "copilot", id: item.id })
    : item.account?.replacesSignIn ? setDialog({ kind: "replace", id: item.id }) : onSignInPoolAccount(item.id);
  return (
    <section className="exec-env" aria-label={inTools ? "Tools" : "Accounts"} data-view={view.name}>
      <ToolNavigation current={inTools ? "tools" : "envs"} attention={(model.tools || []).filter(needsAttention).length} detail={!["environments", "tools"].includes(view.name)}
        actions={{ ...toolActions, tools: () => onNavigate("tools"), envs: () => onNavigate("environments") }} />
      {view.name === "add" ? (
        <AddAccount key={view.key || ""} tool={view.key} model={model} headingRef={headingRef} actions={{ onNavigate, onSignIn: onAddPoolAccount, onSaveApiKey, onSaveCopilot: onSaveCopilotAccount, onLook, onForgetLook, onAddServer }} />
      ) : view.name === "tools" ? (
        <Tools model={model} headingRef={headingRef} actions={{ onTool, onCopy, onAutoUpdate }}>
          {agentTools ? <MoreTools onNavigate={onNavigate} /> : null}
        </Tools>
      ) : agentTool ? (
        <AgentTool tool={agentTool} parts={agentTools} headingRef={headingRef} onNavigate={onNavigate} />
      ) : view.name === "tool" ? (
        <Tool model={model} tool={(model.tools || []).find(item => item.id === view.key)} headingRef={headingRef} actions={{ onNavigate, onTool, onAutoUpdate, onVersions, onKeep, onUseOfficial }} />
      ) : server ? (
        <LocalModel key={server.id} row={server} model={model} headingRef={headingRef} onNavigate={onNavigate} onUse={onUse} onChange={onChangeServer}>
          {server.kind === "company" ? (
            <>
              <UsageAndLimits usage={server.usage} toolName={server.server.company.name} getAccountUsage={getAccountUsage} onSetUsageCollection={onSetUsageCollection} />
              <AccountProjects id={server.id} on={server.on} projects={model.projectAccounts || []} />
            </>
          ) : null}
        </LocalModel>
      ) : view.name === "detail" ? (
        <Detail model={model} row={row} headingRef={headingRef} actions={{
          onNavigate, onCheckAgain, onRename, onUpdate, onUse, onUseForPm, onTakeBackAnswer, getAccountUsage, onSetUsageCollection, onResumeNextPoolAccount, rows,
          onSignIn: signIn, onDelete: item => setDialog({ kind: "delete", id: item.id }),
        }} />
      ) : (
        <Accounts model={model} headingRef={headingRef} actions={{
          onNavigate, onMove, onUse, onResumeNextPoolAccount,
          onSignIn: id => signIn(rows.find(item => item.id === id)),
          rows,
        }} />
      )}
      {login ? (
        <AccountLogin login={login} row={rows.find(item => item.id === login.accountId)} already={rows.find(item => item.id === login.alreadyAdded)} error={model.error} onMount={onMountLoginTerminal} onClose={onCloseLogin} />
      ) : target && dialog.kind === "copilot" ? (
        <CopilotSignIn row={target} saving={model.saving} onDismiss={closeDialog}
          onSave={(id, user, token) => { closeDialog(); onSaveCopilotAccount(id, user, token); }} />
      ) : target && dialog.kind === "replace" ? (
        <ReplaceSignIn row={target} sessions={(model.activeSessions || []).filter(item => item.execution_account?.account_id === target.id).map(item => item.title)}
          onDismiss={closeDialog} onSignIn={() => { closeDialog(); onSignInPoolAccount(target.id); }} />
      ) : target ? (
        <DeleteRow row={target} onlyIn={onlyIn(model.projectAccounts, target.id)} onDismiss={closeDialog} onDelete={() => {
          closeDialog();
          if (target.account) onDeletePoolAccount(target.id);
          else onDelete(target.id);
        }} />
      ) : null}
    </section>
  );
}
