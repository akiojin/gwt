import { useEffect, useRef, useState } from "react";
import { ToolNavigation } from "../components/ToolNavigation.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { ProviderUsage as ProviderUsageCard, UsageWindow } from "./ProviderUsage.jsx";
import { localTimeLabel } from "./time-labels.js";
import { AddEnvironment, EnvironmentName, EnvironmentRuntime, ToolSettings, WhereItRuns } from "./ExecutionEnvironmentForms.jsx";
import { ProjectPriorityList } from "./ProjectExecutionEnvironments.jsx";
import { AccountLogin, AccountSessions, CopilotSignIn, DeleteRow } from "./AccountPool.jsx";

// Execution environments (Issue #7648, SPEC #7007 T-030; Issue #7741). One row
// is one tool and what it connects to; its sign-in, what is left of its plan
// and its limits are on the row. The store carries rows the host derived from
// the definitions, the usage snapshot and the tool catalog — nothing is
// invented here.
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

// The windows of the plan, each with its own bar. A row whose usage cannot be
// read says so instead of looking unused.
function RowUsage({ row }) {
  const { usage, state } = row;
  const windows = usage?.windows || [];
  return (
    <div className="gwt-env__usage">
      {state.label ? <span className="gwt-env__state" data-state={state.kind}>{state.label}</span> : null}
      {windows.length ? (
        <div className="op-usage-wins">{windows.map((window, index) => <UsageWindow key={index} window={window} />)}</div>
      ) : null}
      {!windows.length && usage?.credits && !usage.usingCredits ? <span>{usage.credits}</span> : null}
    </div>
  );
}

function Row({ row, model, onNavigate, onSignIn, onMove }) {
  const needsSignIn = row.state.kind === "signed_out" && row.account?.canSignIn;
  return (
    <li className="gwt-env__row" data-environment={row.id} data-tool={row.tool} data-state={row.state.kind}>
      <span className="gwt-env__place">{row.place || ""}</span>
      <button type="button" className="gwt-env__open" aria-label={`Details for ${row.name}`} onClick={() => onNavigate("detail", row.id)}>
        <b>{row.name}</b>
        <span>{row.toolName}<span aria-hidden="true"> × </span>{row.connection}</span>
        {row.listed ? null : <span>The Project Manager does not use this one.</span>}
      </button>
      <RowUsage row={row} />
      <span className="gwt-env__controls">
        {needsSignIn ? (
          <button type="button" className="exec-env__primary" aria-label={`Sign in to ${row.name}`} disabled={model.saving} onClick={() => onSignIn(row)}>Sign in</button>
        ) : null}
        <button type="button" aria-label={`Move ${row.name} up`} title="Move up" disabled={!row.canMoveUp || model.saving} onClick={() => onMove(row.id, "up")}>↑</button>
        <button type="button" aria-label={`Move ${row.name} down`} title="Move down" disabled={!row.canMoveDown || model.saving} onClick={() => onMove(row.id, "down")}>↓</button>
      </span>
    </li>
  );
}

function Environments({ model, headingRef, onNavigate, onSignIn, onMove, onOpenToolManagement, onResumeNextPoolAccount, onSetProjectEnvironments, onSetProjectSignIn, onSetProjectLater, onUseComputerEnvironments, onSetProjectDocker }) {
  const rows = model.rows || [];
  const shared = rows.some((row, index) => rows[index + 1]?.tool === row.tool && row.account);
  return (
    <>
      <div className="gwt-env__top">
        <div className="exec-env__header">
          <h1 ref={headingRef} tabIndex={-1}>Execution environments</h1>
          <p className="exec-env__lead">
            A tool and what it connects to. The Project Manager uses them from the top and moves to the next when one runs out.
          </p>
        </div>
        <button type="button" className="exec-env__primary" onClick={() => onNavigate("add")}>Add an execution environment</button>
      </div>
      {model.error ? <p className="exec-env__error" role="alert">{model.error}</p> : null}
      {rows.length === 0 ? (
        <div className="exec-env__empty">
          <h2>{model.loaded ? "No execution environments yet" : "Loading execution environments…"}</h2>
          {model.loaded ? <p>The Project Manager and your agents need at least one to work.</p> : null}
        </div>
      ) : (
        <ol className="gwt-env__list" aria-label="Execution environments">
          {rows.map(row => <Row key={row.id} row={row} model={model} onNavigate={onNavigate} onSignIn={onSignIn} onMove={onMove} />)}
        </ol>
      )}
      {shared ? <p className="exec-env__hint">Sign-ins of the same tool stay next to each other. When one reaches its limit, gwt tries the next one of that tool first.</p> : null}
      <AccountSessions sessions={model.activeSessions || []} rows={rows} saving={model.saving} onResume={onResumeNextPoolAccount} />
      {/* Issue #7648 AC-6: the open project's priority list. A page without a project (the Hub) has none. */}
      {model.definitions?.project ? (
        <section className="exec-env__priority" aria-label="This project's priority">
          <ProjectPriorityList view={model.definitions} onSave={onSetProjectEnvironments} onSaveDocker={onSetProjectDocker} onSignIn={onSetProjectSignIn} onLater={onSetProjectLater} onSameAsComputer={onUseComputerEnvironments} />
        </section>
      ) : null}
      <ProviderUsage rows={model.providerUsage} />
      <section className="exec-env__manage" aria-label="Manage">
        <div className="exec-env__manage-row">
          <button type="button" onClick={onOpenToolManagement}>Tool management</button>
          <p>Install and update the tools themselves in Settings.</p>
        </div>
      </section>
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

function Detail({ model, row, headingRef, actions }) {
  const { onNavigate, onCheckAgain, onRename, onUpdate, onSignIn, onDelete, onUsePoolAccount, onUseForPm, onOpenToolManagement, getAccountUsage, onSetUsageCollection } = actions;
  const back = <button type="button" className="exec-env__back" onClick={() => onNavigate("environments")}>← Execution environments</button>;
  if (!row) {
    return (
      <div className="exec-env__header">
        {back}
        <h1 ref={headingRef} tabIndex={-1}>Execution environment</h1>
        <p className="exec-env__lead">{model.loaded ? "This execution environment no longer exists." : "Loading execution environment…"}</p>
      </div>
    );
  }
  const { environment, account, usage } = row;
  const onlyForPm = row.listed && new Set((model.rows || []).filter(item => item.listed).map(item => item.environment.id)).size === 1;
  const planOf = item => item.account?.id || item.environment.accountId;
  const sharing = (model.rows || []).filter(item => item !== row && planOf(item) === planOf(row));
  const usageKnown = usage && usage.status.kind !== "unknown";
  const save = change => {
    const runtime = environment.runtime || {};
    onUpdate(environment.id, { runtime: { ...runtime, model: runtime.model || null, skip_permissions: Boolean(runtime.skip_permissions), fast_mode: Boolean(runtime.fast_mode), ...change } });
  };
  return (
    <>
      <div className="exec-env__header">
        {back}
        <h1 ref={headingRef} tabIndex={-1}>{row.name}</h1>
        {row.state.label ? <p className="exec-env__lead" data-state={row.state.kind}>{row.state.label}</p> : null}
      </div>
      {environment.settingsProblem ? (
        <SettingsProblem tool={row.toolName} problem={environment.settingsProblem} saving={model.saving} onCheckAgain={onCheckAgain} />
      ) : null}
      <EnvironmentName key={`${row.id}:${row.name}`} name={row.name} onSave={name => onRename(row.id, name)} />
      <section className="exec-env__detail" aria-label="Tool and connection">
        <dl className="exec-env__facts">
          <div>
            <dt>Tool</dt>
            <dd>
              {[row.toolName, environment.toolVersion].filter(Boolean).join(" ")}
              {environment.updateAvailable || row.state.kind === "not_installed" ? (
                <> <button type="button" onClick={onOpenToolManagement}>{environment.updateAvailable ? "Tool update available" : "Install the tool"}</button></>
              ) : null}
            </dd>
          </div>
          {row.hookNote ? <div data-without-hooks><dt>Safety checks</dt><dd>{row.hookNote}</dd></div> : null}
          <div><dt>Connects to</dt><dd>{row.connection}</dd></div>
          {account ? <div><dt>Sign-in</dt><dd>{[account.signIn.label, account.signInIdentity || usage?.accountLabel, usage?.plan].filter(Boolean).join(" · ")}</dd></div> : null}
          <div>
            <dt>Used by</dt>
            <dd data-used-by>
              {environment.projects.length ? environment.projects.map(project => `${project.title} (number ${project.priority})`).join(", ") : "No project's list"}
            </dd>
          </div>
        </dl>
        {sharing.length ? <p className="exec-env__hint">{`${sharing.map(item => item.name).join(", ")} uses the same plan. What is left goes down together.`}</p> : null}
        {account ? (
          <div className="exec-env__actions">
            {account.canSignIn ? <button type="button" disabled={model.saving} onClick={() => onSignIn(row)}>{account.signedIn ? "Sign in again" : "Sign in"}</button> : null}
            {account.canUse ? <button type="button" disabled={model.saving} onClick={() => onUsePoolAccount(account.id)}>Use this sign-in first</button> : null}
          </div>
        ) : null}
        <label className="settings-toggle">
          <input type="checkbox" checked={row.listed} disabled={onlyForPm || model.saving} onChange={() => onUseForPm(row.id, !row.listed)} />
          <span>The Project Manager uses {account && row.name !== environment.name ? `every ${row.toolName} sign-in` : "this"}</span>
        </label>
        {onlyForPm ? <p className="exec-env__hint">The Project Manager needs at least one execution environment.</p> : null}
      </section>
      {account ? (
        <section className="exec-env__detail" aria-label="Usage and limits">
          <h2>Usage and limits</h2>
          {usageKnown ? (
            <div className="exec-env__usage-slot" data-usage-slot={`${usage.provider}:${usage.poolAccountId}`}>
              <ProviderUsageCard {...getAccountUsage(usage.provider, usage.poolAccountId)} />
            </div>
          ) : <p className="exec-env__hint">{`${usage?.status.label || "Usage unknown"}. gwt notices a limit only when a session reaches it.`}</p>}
          <LastLimit usage={usage} />
          {usage?.provider === "claude_code" ? (
            <>
              <label className="settings-toggle">
                <input type="checkbox" checked={usage.collectionEnabled} onChange={() => onSetUsageCollection(usage.provider, !usage.collectionEnabled)} />
                <span>Read how much of the Claude plan is left</span>
              </label>
              <p className="exec-env__hint">
                Applies to every Claude sign-in. gwt reads the saved sign-in and asks Anthropic, at most once every 3 minutes.
                While this is off, gwt neither reads the sign-in nor connects, and learns of a limit only when a session reaches it.
              </p>
            </>
          ) : usage?.provider === "codex" ? (
            <p className="exec-env__hint">Read from the session files Codex keeps on this computer.</p>
          ) : null}
        </section>
      ) : null}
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

const nothing = () => {};

export function ExecutionEnvironments({
  store, toolActions, getAccountUsage = nothing, onNavigate = nothing, onOpenToolManagement = nothing, onSetUsageCollection = nothing,
  onAdd = nothing, onCheckAgain = nothing, onUpdate = nothing, onDelete = nothing, onMove = nothing, onRename = nothing, onUseForPm = nothing,
  onSetProjectEnvironments = nothing, onSetProjectDocker = nothing, onSetProjectSignIn = nothing, onSetProjectLater = nothing, onUseComputerEnvironments = nothing,
  onAddPoolAccount = nothing, onSignInPoolAccount = nothing, onSaveCopilotAccount = nothing, onUsePoolAccount = nothing,
  onDeletePoolAccount = nothing, onResumeNextPoolAccount = nothing, onMountLoginTerminal = nothing, onCloseLogin = nothing,
}) {
  const model = useStoreSelector(store, selectModel, { frame: true }) || {};
  const view = model.view || { name: "environments", key: null };
  const [dialog, setDialog] = useState(null);
  const headingRef = useRef(null);
  const shownRef = useRef(null);
  const viewKey = `${view.name}:${view.key || ""}`;
  // Moving between views replaces the whole body, so keyboard focus follows
  // to the new heading. The first render leaves focus where the user had it.
  useEffect(() => {
    if (shownRef.current !== null && shownRef.current !== viewKey) focusElement(headingRef.current);
    shownRef.current = viewKey;
  }, [viewKey]);
  const { login } = model;
  useEffect(() => { if (login) setDialog(null); }, [login]);
  const rows = model.rows || [];
  const row = rows.find(item => item.id === view.key) || rows.find(item => item.environment.id === view.key) || null;
  const target = rows.find(item => item.id === dialog?.id);
  const closeDialog = () => setDialog(null);
  // Copilot has no sign-in command to run here; it takes a token instead.
  const signIn = item => item.tool === "gh" ? setDialog({ kind: "copilot", id: item.id }) : onSignInPoolAccount(item.id);
  return (
    <section className="exec-env" aria-label="Execution environments" data-view={view.name}>
      <ToolNavigation current="envs" detail={view.name !== "environments"}
        actions={{ ...toolActions, tools: onOpenToolManagement, envs: () => onNavigate("environments") }} />
      {view.name === "add" ? (
        <AddEnvironment model={model} headingRef={headingRef} onNavigate={onNavigate} onAdd={onAdd} onSignIn={onAddPoolAccount} onSaveCopilot={onSaveCopilotAccount} />
      ) : view.name === "detail" ? (
        <Detail model={model} row={row} headingRef={headingRef} actions={{
          onNavigate, onCheckAgain, onRename, onUpdate, onUsePoolAccount, onUseForPm, onOpenToolManagement, getAccountUsage, onSetUsageCollection,
          onSignIn: signIn, onDelete: item => setDialog({ kind: "delete", id: item.id }),
        }} />
      ) : (
        <Environments model={model} headingRef={headingRef} onNavigate={onNavigate} onSignIn={signIn} onMove={onMove}
          onOpenToolManagement={onOpenToolManagement} onResumeNextPoolAccount={onResumeNextPoolAccount}
          onSetProjectEnvironments={onSetProjectEnvironments} onSetProjectDocker={onSetProjectDocker} onSetProjectSignIn={onSetProjectSignIn} onSetProjectLater={onSetProjectLater} onUseComputerEnvironments={onUseComputerEnvironments} />
      )}
      {login ? (
        <AccountLogin login={login} row={rows.find(item => item.id === login.accountId)} error={model.error} onMount={onMountLoginTerminal} onClose={onCloseLogin} />
      ) : target && dialog.kind === "copilot" ? (
        <CopilotSignIn row={target} saving={model.saving} onDismiss={closeDialog}
          onSave={(id, user, token) => { closeDialog(); onSaveCopilotAccount(id, user, token); }} />
      ) : target ? (
        <DeleteRow row={target} onDismiss={closeDialog} onDelete={() => {
          closeDialog();
          if (target.account) onDeletePoolAccount(target.id);
          else onDelete(target.id);
        }} />
      ) : null}
    </section>
  );
}
