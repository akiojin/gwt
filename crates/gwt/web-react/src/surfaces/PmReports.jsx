import { PmStatus } from "./PmStatus.jsx";

// The PM status card. Saved reports stay in the ledger (`pm.report.list`);
// they never expire, so no window receives or holds them (SPEC #5016 AC-016).
export function PmReports({ state, hidden, attention }) {
  const notice = state.error || (!state.loaded ? "Loading PM status…" : "");
  return <div className="pm-chat__body" hidden={hidden}>
    <PmStatus state={state} attention={attention} />
    <p className="pm-chat__notice" role="status" hidden={!notice}>{notice}</p>
  </div>;
}
