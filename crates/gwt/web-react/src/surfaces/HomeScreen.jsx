import { useId, useRef, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { TaskMark } from "../components/TaskMark.jsx";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { HomeConversation } from "./HomeConversation.jsx";
import { NeedsYou } from "./NeedsYou.jsx";
import { PixelIcon } from "../components/Pixel.jsx";
import { say } from "../../../web/say.js";

// Home (SPEC pm-conversation-home FR-023, FR-036): the chat, and beside it what
// waits for the person in every project. The projects and the tasks are in the
// navigation on the left. A project's own page draws its two tabs with this too.
const selectView = state => state;
const COPY = { title: say`Needs you`, waiting: count => count === 1 ? say`1 needs you` : say`${count} need you` };

const Chevron = ({ open }) => <PixelIcon name={open ? "up" : "down"} />;

function Item({ item }) {
  const age = relativeTimeLabel(item.createdAt);
  return (
    <li>
      <a className="home-needs__item" href={item.url} data-home-needs-item={item.id}>
        <TaskMark state="waiting" />
        <span>
          <span className="home-needs__question">{item.question}</span>
          <small title={localTimeLabel(item.createdAt) ?? undefined}>{[item.issue ? `#${item.issue}` : null, age].filter(Boolean).join(" · ")}</small>
        </span>
      </a>
    </li>
  );
}

// A list beside the chat; where there is no room for it, one line above the
// chat that opens it.
function Waiting({ projects }) {
  const [open, setOpen] = useState(false);
  const list = useId();
  const count = projects.reduce((sum, project) => sum + project.items.length, 0);
  return (
    <aside className="home-needs" data-home-needs data-open={open || undefined} aria-label={COPY.title}>
      <h2 className="home-needs__title">{COPY.title} <span className="app-head__count">{count}</span></h2>
      <button type="button" className="home-needs__toggle" aria-expanded={open} aria-controls={list} onClick={() => setOpen(!open)}>
        <b>{COPY.title}</b>
        <span className="app-head__count">{count}</span>
        <span className="home-needs__where">{projects.map(project => `${project.title} ${project.items.length}`).join(" · ")}</span>
        <Chevron open={open} />
      </button>
      <div className="home-needs__list" id={list}>
        {projects.map(project => (
          <section key={project.key} aria-label={project.title}>
            <a className="home-needs__project" href={project.url} data-home-needs-project={project.key}>
              <b>{project.title}</b>
              <span className="app-head__count" aria-label={COPY.waiting(project.items.length)}>{project.items.length}</span>
            </a>
            <ul>{project.items.map(item => <Item key={item.id} item={item} />)}</ul>
          </section>
        ))}
      </div>
    </aside>
  );
}

export function HomeScreen({ store, actions, side }) {
  const view = useStoreSelector(store, selectView);
  const drafts = useRef(null);
  if (view.decisionsOnly) return <NeedsYou view={view} actions={actions} />;
  const chat = <HomeConversation store={store} actions={actions} drafts={drafts} side={side} />;
  if (view.inProject) return chat;
  return (
    <div className="home-screen" data-needs={view.waitingIn.length ? "" : undefined}>
      {chat}
      {view.waitingIn.length ? <Waiting projects={view.waitingIn} /> : null}
    </div>
  );
}
