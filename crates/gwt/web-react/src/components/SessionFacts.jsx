// The parts an agent's session is drawn with.

import { say, said } from "../../../web/say.js";

// What one session runs as. A fact nobody recorded is left out, not guessed.
// `openFact` opens the page of a fact that has one, by the fact's name.
export function SessionFacts({ facts = [], open = [], openFact = {} }) {
  // The page names a fact in English, and here it stands in the person's language.
  const pages = Object.fromEntries(Object.entries(openFact).map(([name, show]) => [said(name), show]));
  return (
    <>
    {open.length > 0 && (
      <section className="monitor-open" aria-label={say`Why it is not finished`}>
        <h3>{say`Why it is not finished`}</h3>
        <dl className="monitor-facts">{open.map(([label, value]) => (
          <div className="monitor-fact" key={label} data-fact={label}><dt>{label}</dt><dd>{value}</dd></div>))}</dl>
      </section>
    )}
    <dl className="monitor-facts">
      {facts.map(([label, value]) => value && value !== "—"
        ? <div className="monitor-fact" key={label} data-fact={label}><dt>{label}</dt><dd>{pages[label]
          ? <button type="button" className="text-button" data-action="open-fact" onClick={pages[label]}>{value}</button> : value}</dd></div> : null)}
    </dl>
    </>
  );
}
