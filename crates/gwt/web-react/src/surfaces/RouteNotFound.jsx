// What a project address that matches no project shows. The server's own
// response for `/p/<invalid>` says the same.
export function RouteNotFound({ homeHref }) {
  return <main className="route-not-found" data-route-not-found="">
    <h1 className="route-not-found__title">Project not found</h1>
    <p className="route-not-found__copy">This project URL does not match an open or recent gwt project.</p>
    <a className="wizard-button primary route-not-found__home" href={homeHref}>Go to Hub</a>
  </main>;
}
