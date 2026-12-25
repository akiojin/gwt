import { useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { HomeConversation } from "./HomeConversation.jsx";
import { NeedsYou } from "./NeedsYou.jsx";

// Home's three places (SPEC pm-conversation-home FR-023): All is the chat with
// the overall Project Manager, Channels lists the projects and opens the chat
// with a project's PM, Sessions lists the work of every project. The places
// are only an entry: no summary or status panel sits beside the chat. Without
// an overall PM (`places` absent) Home is the one conversation, unchanged.
const selectView = state => state;
const PLACES = [["all", "All"], ["channels", "Channels"], ["sessions", "Sessions"]];

function Face({ avatar }) {
  return (
    <span className="gwt-home__face" aria-hidden="true">
      {avatar.imageUrl ? <img className="agent-avatar-image" src={avatar.imageUrl} alt="" /> : avatar.glyph}
    </span>
  );
}

const Waiting = () => <span className="gwt-home__chip gwt-home__chip--waiting">Needs you</span>;

function List({ id, title, children }) {
  return (
    <section className="gwt-home" data-home-list={id} aria-labelledby={`gwt-home-${id}`}>
      <header className="gwt-home__head"><h1 className="gwt-home__name" id={`gwt-home-${id}`}>{title}</h1></header>
      <div className="gwt-home__list">{children}</div>
    </section>
  );
}

function Channels({ channels, actions }) {
  return (
    <List id="channels" title="Channels">
      {channels.length ? <ul>
        {channels.map(channel => (
          <li key={channel.key}>
            <button type="button" className="gwt-home__row" data-home-channel={channel.key} onClick={() => actions.openChannel(channel.key)}>
              <Face avatar={channel.avatar} />
              <span className="gwt-home__row-main">
                <b>{channel.title}</b>
                <span className="gwt-home__row-text">{channel.preview}</span>
                {channel.note ? <span className="gwt-home__row-facts">{channel.note}</span> : null}
              </span>
              {channel.waiting ? <Waiting /> : null}
            </button>
          </li>
        ))}
      </ul> : <>
        <p className="gwt-home__note">No project is open.</p>
        <button type="button" className="wizard-button" onClick={actions.openProjects}>Open Projects</button>
      </>}
    </List>
  );
}

function Sessions({ sessions }) {
  return (
    <List id="sessions" title="Sessions">
      {sessions.unreadable.map(project => (
        <p className="gwt-home__note gwt-home__note--error" role="alert" key={project}>{`Sessions for ${project} could not be read. This list may be incomplete.`}</p>
      ))}
      {sessions.items.length ? <ul>
        {sessions.items.map(session => (
          <li key={session.id}>
            <a className="gwt-home__row" data-home-session={session.id} href={session.url}>
              <Face avatar={session.avatar} />
              <span className="gwt-home__row-main">
                <b>{session.number != null ? `#${session.number} ` : ""}{session.title}</b>
                <span className="gwt-home__row-facts">
                  <span>{session.theme ? `${session.project} · ${session.theme}` : session.project}</span>
                  {session.agent ? <span>{session.agent}</span> : null}
                  <span>{session.stateLabel}</span>
                  {relativeTimeLabel(session.updatedAt) ? <time dateTime={session.updatedAt} title={localTimeLabel(session.updatedAt) ?? undefined}>{relativeTimeLabel(session.updatedAt)}</time> : null}
                </span>
              </span>
              {session.waiting ? <Waiting /> : null}
            </a>
          </li>
        ))}
      </ul> : <p className="gwt-home__note" role="status">{sessions.loaded ? "No work is in progress." : "Loading sessions…"}</p>}
    </List>
  );
}

export function HomePlaces({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const [drafts] = useState(() => new Map());
  if (view.decisionsOnly) return <NeedsYou view={view} actions={actions} />;
  if (!view.places) return <HomeConversation store={store} actions={actions} drafts={drafts} />;
  const { place, channels, sessions } = view.places;
  return (
    <div className="gwt-places" data-home-place={view.channel ? "channel" : place}>
      <nav className="gwt-places__nav" aria-label="Home">
        {PLACES.map(([id, label]) => (
          <button type="button" key={id} data-home-open={id} aria-current={place === id ? "page" : undefined} onClick={() => actions.openPlace(id)}>{label}</button>
        ))}
      </nav>
      {place === "sessions" ? <Sessions sessions={sessions} />
        : place === "channels" && !view.channel ? <Channels channels={channels} actions={actions} />
          : <HomeConversation key={view.scope} store={store} actions={actions} drafts={drafts} />}
    </div>
  );
}
