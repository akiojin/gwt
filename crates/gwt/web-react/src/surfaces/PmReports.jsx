import { useCallback, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { PmContent } from "./PmContent.jsx";
import { PmStatus } from "./PmStatus.jsx";

const labels = { all: "All reports", qa: "Q&A", progress: "Progress", blocker: "Blocker" };

function Report({ report, expanded, copyText, onError }) {
  const [copied, setCopied] = useState(false);
  const qa = report.kind === "qa";
  const content = <PmContent content={report.content} />;
  async function copy() {
    try {
      await copyText(qa ? `Q: ${report.question || ""}\n\nA:\n${report.body}`
        : [report.content.body, report.detailsContent?.body].filter(Boolean).join("\n\n"));
      flushSync(() => setCopied(true));
    } catch {
      onError();
    }
  }
  // Toggle events are asynchronous. Read the disclosure before a filter
  // unmounts it, and let the browser own it while it stays in the list.
  const remember = useCallback(node => () => {
    if (node.hasAttribute("open")) expanded.add(report.id);
    else expanded.delete(report.id);
  }, [expanded, report.id]);
  return <article className="pm-chat__message" data-report-id={report.id}>
    <div className="pm-chat__author">
      <span>{labels[report.kind] || "Report"}</span>
      <time dateTime={report.created_at}>{new Date(report.created_at).toLocaleString()}</time>
      <button type="button" aria-label="Copy report" onClick={copy}>{copied ? "Copied" : "Copy"}</button>
    </div>
    {qa ? <>
      <section aria-label="Question"><h2 className="pm-chat__section-label">Q</h2><p className="pm-chat__question">{report.question}</p></section>
      <section className="pm-chat__answer" aria-label="Answer"><h2 className="pm-chat__section-label">A</h2>{content}</section>
    </> : <>
      {content}
      {report.detailsContent?.body.trim() && <details ref={remember} open={expanded.has(report.id)}>
        <summary>Details</summary><PmContent content={report.detailsContent} />
      </details>}
    </>}
  </article>;
}

function History({ state, kind, copyText }) {
  const expanded = useRef(new Set());
  const [failed, setFailed] = useState(null);
  const reports = state.reports.filter(report => report.kind !== "decision");
  const visible = kind === "all" ? reports : reports.filter(report => report.kind === kind);
  const notice = failed === state ? "Could not copy. Select the report text and copy."
    : state.error || (!state.loaded ? "Loading PM reports…"
    : !reports.length ? "No PM reports yet. Use the execution log to interact with PM."
    : visible.length ? "" : `No ${labels[kind]} reports yet.`);
  return <>
    <p className="pm-chat__notice" role="status" hidden={!notice}>{notice}</p>
    <div className="pm-chat__transcript" role="log" aria-label="PM reports">
      {visible.map(report => <Report key={report.id} report={report} expanded={expanded.current}
        copyText={copyText} onError={() => flushSync(() => setFailed(state))} />)}
    </div>
  </>;
}

export function PmReports({ state, hidden, attention, host, copyText }) {
  const [kind, setKind] = useState("all");
  function filter(event) {
    host.remember();
    flushSync(() => setKind(event.target.value));
    host.restore();
  }
  return <div className="pm-chat__body" hidden={hidden} ref={host.body} onScroll={host.remember}>
    <PmStatus state={state} attention={attention} />
    <div className="pm-chat__history-header">
      <h2>Reports</h2>
      <label className="pm-chat__filter">Report kind
        <select aria-label="Report kind" value={kind} onChange={filter}>
          {Object.entries(labels).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
        </select>
      </label>
    </div>
    <History key={state.sessionId} state={state} kind={kind} copyText={copyText} />
  </div>;
}
