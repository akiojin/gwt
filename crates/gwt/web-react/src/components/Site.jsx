import { useId, useState } from "react";
import { useInSight } from "../hosts/useInSight.js";
import { TaskMark } from "./TaskMark.jsx";

// The pictures of the building site (task-site). `site.css` holds every
// motion; here is only who is there and what is told. They repeat what the words
// beside them say, so a screen reader does not hear of them.
// `does` is one of walk, work, wait, rest and trouble. A figure has a cell for
// each pose (site.css): six where it stands, and sixteen where it `roams` the
// site, in a part that is moved and, inside it, one that is turned. What is only told once it draws itself (`cells` 0).
const cellsOf = count => Array.from({ length: count }, (_, pose) => <span className="site-pose" key={pose} />);
const Person = ({ trade, does = "wait", cells = 6, roams = false, ...told }) => <span className="site-person" data-trade={trade} data-does={does} {...told}>
  {roams ? <span className="site-act"><span className="site-turn">{cellsOf(16)}</span></span> : cellsOf(cells)}</span>;
// What the one who has the work does in a list. The foreman's work is to wave.
const doingOf = ({ trade, busy }) => (busy ? trade === "carrier" ? "walk" : "work" : "wait");

// The one who has the work of a task, among others: the face in a row, or `whole`.
export function Worker({ trade, busy, whole = false }) {
  const ref = useInSight();
  return <span className="site-window" data-whole={whole || undefined} aria-hidden="true" ref={ref}><Person trade={trade} does={doingOf({ trade, busy })} /></span>;
}

// The PM is the foreman. It waves while it asks or thinks, and once for something new.
export function PmFigure({ stance = "still", told }) {
  const ref = useInSight();
  return <span className="site-window" aria-hidden="true" ref={ref}><Person key={`${stance} ${told ?? ""}`} trade="foreman" does={stance === "still" ? "wait" : "work"} cells={told ? 0 : 6} data-told={told ? "waves" : undefined} /></span>;
}

// Every building is its last finished stage, and over it the rows of the next one
// that already stand: up to a beam or a sill, so that no part ends in the air. The
// numbers are rows of buildings.png, for a quarter, a half and three quarters.
// `scaffold` is where the carpenter stands: x, and the row of the plank.
const CELL = 96, at = (row, stage) => ({ "--row": row, "--stage": stage });
const HOUSE = { lines: { 2: [62, 44, 33], 3: [66, 53, 42], 4: [53, 31, 18] }, scaffold: { 2: [59, 58], 3: [59, 58], 4: [59, 58] } };
const PLANS = [HOUSE, HOUSE, HOUSE,
  // The walls of the shop came with another roof than the finished shop, so its
  // walls are those of the next stage, under the open roof.
  { lines: { 2: [74, 60, 48], 3: [74, 66, 60], 4: [44, 36, 28] }, scaffold: { 2: [60, 57], 3: [60, 57], 4: [62, 62] }, walls: { stage: 4, base: 2, line: 51 } },
  { lines: { 2: [72, 54, 38], 3: [68, 52, 38], 4: [60, 50, 38] }, scaffold: { 2: [60, 57], 4: [61, 54] } },
  { lines: { 2: [66, 48, 28], 3: [66, 48, 28], 4: [66, 48, 28] }, scaffold: { 2: [56, 52], 4: [56, 52] } },
  { lines: { 2: [74, 47, 36], 3: [66, 47, 36], 4: [54, 44, 36] }, scaffold: { 2: [60, 59], 4: [63, 60] } },
  { lines: { 2: [74, 60, 43], 3: [70, 60, 43], 4: [66, 52, 42] }, scaffold: { 2: [58, 61], 4: [60, 55] } }];
function Built({ house: { row, height, lit } }) {
  const stage = Math.min(5, Math.floor(height)), { lines, walls } = PLANS[row], line = lines[stage + 1]?.[(height - stage) * 4 - 1];
  const part = (shown, from) => <i className="house" style={{ ...at(row, shown), ...(from && { clipPath: `inset(${from / CELL * 100}% 0 0 0)` }) }} />;
  if (walls && stage === 3) return <>{part(walls.base)}{part(walls.stage, line ?? walls.line)}</>;
  return <>{part(stage === 5 && !lit ? 6 : stage)}{line ? part(walls && stage === 2 ? walls.stage : stage + 1, line) : null}</>;
}

const TOLD = {
  commit: { carries: true }, met: { mark: "check", dust: true }, finish: { dust: true, joy: true },
  blocked: { mark: "cross", shakes: true }, sent_back: { mark: "cross", waves: true }, swap: { arrives: true }, returned: { arrives: true },
};

export function Site({ site }) {
  const { state, trade, crew, house, height, from, turn } = site, now = `${site.key} ${turn}`, ref = useInSight(now);
  // What happened before this picture was there is not told again.
  const [before] = useState(now), event = before === now ? null : site.event, told = TOLD[event] ?? {};
  const rises = from && height > from.height && ["met", "finish", "commit"].includes(event);
  const running = ["running", "starting"].includes(state), scaffold = height >= 2 && height < 5 ? PLANS[house.row].scaffold[Math.floor(height)] : null;
  const deed = name => (told.joy ? "joy" : name === "foreman" && told.waves ? "waves" : from && !from.crew.includes(name) || told.arrives && name === trade ? "arrives" : undefined);
  // Everyone on the site works while the task goes on, and nobody once it stops.
  const does = name => (state === "limited" ? "rest" : state === "error" ? "trouble" : running || name === trade ? "work" : "wait");
  return (
    <section className="site" data-state={state} data-event={event ?? undefined} data-asks={state === "waiting" || undefined} data-size={site.size} aria-label="How the task stands">
      <div className="site__ground" aria-hidden="true" ref={ref} key={now}>
        {site.beside ? <span className="site__beside"><Built house={site.beside} /></span> : null}
        <div className="site__core" data-scaffold={scaffold ? "" : undefined} data-low={height < 2 || undefined} data-done={height === 5 || undefined} style={scaffold ? { "--sx": scaffold[0], "--sy": scaffold[1] } : undefined}>
          {running && height > 0 && trade !== "repairer" ? <Person trade="carrier" does="walk" roams {...(told.carries ? { "data-told": "carries" } : { "data-walks": "" })} /> : null}
          <span className="site__building" data-told={told.shakes ? "shakes" : undefined}>
            <span data-told={rises ? "rises" : undefined}><Built house={house} /></span>
            {rises ? <span data-told="goes"><Built house={from.house} /></span> : null}
          </span>
          {crew.filter(name => name !== "carrier").map(name => <Person key={name} trade={name} does={does(name)} roams data-slow={name !== trade || undefined} data-paces={running && ["architect", "inspector"].includes(name) || undefined} data-leads={running && name === "foreman" || undefined} data-told={deed(name)} />)}
          {state === "waiting" ? <b className="site-bit" data-bit="question" /> : null}
          {state === "error" ? <><b className="site-bit" data-bit="rubble" /><b className="site-bit" data-bit="barrier" /></> : null}
          {told.dust ? <><b className="site-bit" data-told="dust" data-side="left" /><b className="site-bit" data-told="dust" data-side="right" /></> : null}
          {told.mark ? <b className="site-bit" data-told={told.mark} /> : null}
        </div>
        {state === "limited" ? <div className="site__night"><b className="site-bit" data-bit="moon" /></div> : null}
      </div>
      <p className="site__words"><b>{site.says}</b>
        {site.conditions ? <span>{site.conditions.met} of {site.conditions.total} conditions met</span> : null}
        {site.sentBack ? <span>Sent back {site.sentBack === 1 ? "once" : `${site.sentBack} times`}</span> : null}</p>
    </section>
  );
}

// The street of a project (or of all of them, on Home): a building for each task at
// work, with the one who works on it, and beside them what was finished last. All
// that came before is the far town behind the street, by its size alone.
export function Town({ town: { count, members, built, total, today, size, url } }) {
  const ref = useInSight(), heading = useId();
  return (
    <section className="town" data-size={size} aria-labelledby={heading}>
      <h2 id={heading}>{count ? <>At work now{count > members.length ? <span>{members.length} of {count}</span> : null}</> : "Nobody is at work"}
        {total ? <span className="town__total">{url ? <a href={url}>{total.toLocaleString("en")} built</a> : `${total.toLocaleString("en")} built`}{today ? `, ${today} today` : ""}</span> : null}</h2>
      <div className="town__street" ref={ref}>
        {members.some(({ state }) => state === "running") ? <Person trade="carrier" does="walk" aria-hidden="true" /> : null}
        <ul>{members.map(({ id, url: to, issue, name, tool, worker, house, state, stateLabel, project }) => <li key={id} data-state={state}>
          <a href={to} title={`${issue == null ? "" : `#${issue} `}${name} · ${project}`}>
            <span className="town__plot" aria-hidden="true"><Built house={house} />{worker ? <Person trade={worker.trade} does={doingOf(worker)} /> : null}</span>
            <span className="town__words"><b>{issue == null ? null : <span>{`#${issue}`}</span>} <span className="town__title">{name}</span></b>
              <span className="town__state"><TaskMark state={state} />{stateLabel}<small>{tool}</small></span></span>
          </a></li>)}</ul>
        {built.length ? <ul className="town__built" aria-label="Finished last">{built.map(({ id, title, url: to, house }) => <li key={id}>
          <a href={to} title={title} aria-label={title}><span className="town__plot" aria-hidden="true"><Built house={house} /></span></a></li>)}</ul> : null}
      </div>
    </section>
  );
}
