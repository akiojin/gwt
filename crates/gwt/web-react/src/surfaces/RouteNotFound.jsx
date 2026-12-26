// What a project address that matches no project shows. The server's own
// response for `/p/<invalid>` says the same. A listed project that would not
// open says why, and lets the person try again.
const UNOPENED = {
  folder_missing: ["Project folder not found", "is not where gwt last saw it. It may have been moved, or its disk is not connected.",
    "Put the folder back or connect the disk, then try again. If it moved for good, open it from its new place in Projects."],
  superseded: ["This project did not open", "had to wait because another project was being opened.", "Try again."],
  failed: ["This project did not open", "could not be opened.", "Check that you can open its folder on this computer, then try again."],
};

function UnopenedProject({ title, reason, homeHref, retryHref }) {
  const [heading, what, next] = UNOPENED[reason] || UNOPENED.failed;
  return <main className="route-not-found" data-route-not-found="" data-unopened={reason}>
    <h1 className="route-not-found__title">{heading}</h1>
    <p className="route-not-found__copy">{title || "The project"} {what}</p>
    <p className="route-not-found__copy">{next}</p>
    <div className="route-not-found__actions">
      <a className="wizard-button primary route-not-found__home" href={retryHref}>Try again</a>
      <a className="wizard-button route-not-found__home" href={homeHref}>Go to Projects</a>
    </div>
  </main>;
}

export function RouteNotFound({ homeHref, projectsHref, retryHref, unopened }) {
  if (unopened) return <UnopenedProject {...unopened} homeHref={projectsHref} retryHref={retryHref} />;
  return <main className="route-not-found" data-route-not-found="">
    <h1 className="route-not-found__title">Project not found</h1>
    <p className="route-not-found__copy">This project URL does not match an open or recent gwt project.</p>
    <a className="wizard-button primary route-not-found__home" href={homeHref}>Go to Hub</a>
  </main>;
}
