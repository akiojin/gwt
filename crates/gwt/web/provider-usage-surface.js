// SPEC-3064 Phase 3 (E1) — provider usage & rate limits surface (SPEC-2970)
// extracted from app.js. Owns the latest provider usage snapshot, the
// per-account usage data, and the Settings link. Issue
// #7648: the card is shown only on the Execution environments screen's
// account detail; the status-strip cell and its hover popover are gone and
// the Settings "Usage & Limits" panel is a link to Accounts. The WS protocol
// remains owned by app.js.
//
// deps:
// - renderWorkspaceWindows(): re-render the Workspace Overview (Kanban)
//   Work surface after a usage snapshot lands. Late-bound: app.js
//   constructs that surface after this factory runs, so the dep closes
//   over the binding instead of receiving the surface object.
// - sessionLabel(sessionId) (optional): resolve a gwt session id to the
//   window title the user knows it by (Issue #3862). Returning a falsy
//   value falls back to a shortened session id.
import { mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { usagePoolAccountId } from "./execution-environments.js";

export function createProviderUsageSurface({
  renderWorkspaceWindows,
  sessionLabel = () => null,
}) {
  // ---- Provider usage & rate limits (SPEC-2970) ----
  const emptyUsage = { accounts: [], sessions: [], consumption: [], providers: [] };
  // Null means no snapshot has arrived; eager subscriptions must not call
  // late-bound Workspace dependencies while app.js constructs its surfaces.
  const usageModel = createUiStateStore(null);
  const latestProviderUsage = () => usageModel.read() || emptyUsage;
  let codexCreditObservation = null;
  let codexCreditRate = null;

  // SPEC #7347 FR-004: names, labels and default accounts come from the
  // backend's provider list, never from a table keyed by provider name.
  function providerDescriptor(provider, snapshot = latestProviderUsage()) {
    return (snapshot?.providers || []).find(item => item?.provider === provider) || null;
  }

  function isDefaultAccount(item, snapshot) {
    return !item.pool_account_id ||
      item.pool_account_id === providerDescriptor(item.provider, snapshot)?.default_account_id;
  }

  function applyProviderUsageUi(snapshot) {
    // The default account's credit balance (only Codex reports credits).
    const account = (snapshot?.accounts || []).find(item => item.credits && isDefaultAccount(item, snapshot));
    const balance = account?.credits?.balance;
    const timestamp = Date.parse(account?.fetched_at);
    if (!account?.account_id || !["ok", "stale"].includes(account.state?.kind) ||
        !Number.isFinite(timestamp) || !Number.isFinite(balance) || balance < 0 ||
        account.credits.unlimited) {
      codexCreditObservation = null;
      codexCreditRate = null;
    } else {
      const previous = codexCreditObservation;
      const sameAccount = previous?.accountId === account.account_id;
      if (!sameAccount || timestamp !== previous.timestamp || balance !== previous.balance) {
        codexCreditRate = sameAccount && timestamp > previous.timestamp && balance <= previous.balance
          ? (previous.balance - balance) * 3600000 / (timestamp - previous.timestamp) : null;
        codexCreditObservation = { accountId: account.account_id, timestamp, balance };
      }
    }
    usageModel.update(() => snapshot || emptyUsage);
  }

  function usageForSession(sessionId) {
    return (
      (latestProviderUsage().sessions || []).find(
        (s) => s.session_id === sessionId,
      ) || null
    );
  }

  function usageConsumptionFor(provider) {
    return (
      (latestProviderUsage().consumption || []).find((c) => c.provider === provider) || null
    );
  }

  // ---- Per-session tokens / context (Issue #3862) ----
  // The account card is the one usage surface, so per-session data must be
  // readable here too. The list is bounded: the earlier unbounded table
  // grew to hundreds of rows and was removed, so each provider shows at
  // most USAGE_SESSION_ROWS_MAX rows (context-hungriest first) plus a
  // "+N more" line.
  const USAGE_SESSION_ROWS_MAX = 5;

  function usageSessionsFor(provider) {
    return (latestProviderUsage().sessions || []).filter(
      (s) => s && s.provider === provider,
    );
  }

  function usageSessionContextLeft(s) {
    const pct = Number(s.context_left_pct);
    return s.context_left_pct != null && Number.isFinite(pct) ? pct : null;
  }

  // Rank: eligible sessions with a known context figure (lowest remaining
  // first — the ones closest to compaction), then eligible sessions
  // without one, then ineligible (API-key backend / other agent) sessions.
  function usageSessionRank(s) {
    if (s.eligible === false) return 2;
    return usageSessionContextLeft(s) == null ? 1 : 0;
  }

  function compareUsageSessions(a, b) {
    const ra = usageSessionRank(a);
    const rb = usageSessionRank(b);
    if (ra !== rb) return ra - rb;
    if (ra === 0) return usageSessionContextLeft(a) - usageSessionContextLeft(b);
    return 0;
  }

  function usageSessionName(s) {
    let label = null;
    try {
      label = sessionLabel(s.session_id);
    } catch {
      label = null;
    }
    const text = String(label || "").trim();
    if (text) return text;
    const id = String(s.session_id || "");
    return id.length > 8 ? `${id.slice(0, 8)}…` : id || "Session";
  }

  // Provider-wide consumption and sessions belong to the default account only.
  function getAccountUsage(provider, poolAccountId = null) {
    const snapshot = latestProviderUsage();
    const account = (snapshot.accounts || []).find(item => item.provider === provider &&
      (poolAccountId == null || usagePoolAccountId(item, snapshot.providers) === poolAccountId));
    const includeProviderRollups = !poolAccountId ||
      poolAccountId === providerDescriptor(provider, snapshot)?.default_account_id;
    if (!account) return null;
    const sessions = includeProviderRollups ? usageSessionsFor(provider).sort(compareUsageSessions) : [];
    return {
      account, descriptor: providerDescriptor(provider),
      consumption: includeProviderRollups ? usageConsumptionFor(provider) : null,
      creditRate: includeProviderRollups ? codexCreditRate : null,
      sessionCount: sessions.length,
      sessions: sessions.slice(0, USAGE_SESSION_ROWS_MAX).map(session => ({
        session, name: usageSessionName(session), left: usageSessionContextLeft(session),
      })),
    };
  }

  // Settings links to Accounts without duplicating the usage card.
  const panels = new WeakMap();
  function renderUsagePanel(panel) {
    if (panels.has(panel)) return;
    const openAccounts = () => {
      document.dispatchEvent(new CustomEvent("environments:open", { detail: { view: "accounts" } }));
    };
    panels.set(panel, mountIsland("usage-settings", panel, { openAccounts }));
  }

  // The receive API updates data without choosing which view renders.
  usageModel.subscribeFrame((snapshot) => snapshot, (snapshot) => {
    if (!snapshot) return;
    // Empty sessions must clear stale token/context values in Workspace.
    try {
      renderWorkspaceWindows();
    } catch {
      /* no-op */
    }
  });

  return {
    applyProviderUsageUi,
    getAccountUsage,
    renderUsagePanel,
    usageForSession,
    usageModel,
  };
}
