import React from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";

const summaryCells = [["running", "Running"], ["block", "Blocked"], ["idle", "Idle"], ["error", "Agent errors"]];
const selectSummary = state => state;

// #5016 AC-HS1: share the server summary with the tab and strip, even
// when the local agent list is unavailable.
function Counts({ summary }) {
  return (
    <div className="works-counts" role="group" aria-label="Agent status">
      {summaryCells.map(([key, label]) => (
        <span className="work-count-card" key={key}>
          <span className="work-count-label">{label}</span>{" "}
          <b data-count={key}>{summary ? String(summary[key]) : "—"}</b>
        </span>
      ))}
    </div>
  );
}

function LiveCounts({ store }) {
  const summary = useStoreSelector(store, selectSummary, { frame: true });
  return <Counts summary={summary} />;
}

export function WorksHeading({ summaryModel }) {
  return (
    <>
      <h2>Works</h2>
      {summaryModel ? <LiveCounts store={summaryModel} /> : <Counts />}
    </>
  );
}
