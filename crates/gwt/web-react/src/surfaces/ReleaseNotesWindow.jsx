import { flushSync } from "react-dom";
import { useState } from "react";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";

const CHANGELOG_URL = "https://github.com/akiojin/gwt/blob/main/CHANGELOG.md";
// SPEC #2780 v2 Amendment (FR-015): minimal `major.minor.patch` comparison.
// Returns -1 / 0 / 1; returns null when either value is unparseable so the
// caller can fall back to a safe "disabled" state.
function compareVersions(a, b) {
  if (typeof a !== "string" || typeof b !== "string") {
    return null;
  }
  const parse = (v) => {
    const parts = v.trim().replace(/^v/, "").split(".");
    if (parts.length < 3) {
      return null;
    }
    const nums = parts.slice(0, 3).map((p) => Number.parseInt(p, 10));
    return nums.some((n) => Number.isNaN(n)) ? null : nums;
  };
  const pa = parse(a);
  const pb = parse(b);
  if (!pa || !pb) {
    return null;
  }
  for (let i = 0; i < 3; i++) {
    if (pa[i] < pb[i]) {
      return -1;
    }
    if (pa[i] > pb[i]) {
      return 1;
    }
  }
  return 0;
}

function normalizeVersion(value) {
  return typeof value === "string" ? value.trim().replace(/^v/, "") : "";
}

function isCurrentVersion(version, currentVersion) {
  return (
    currentVersion &&
    normalizeVersion(version) === normalizeVersion(currentVersion)
  );
}

function UpdateAction({ version, currentVersion, apply, confirm }) {
  if (!currentVersion) return null;
  const comparison = compareVersions(version, currentVersion);
  const downgrade = comparison === -1;
  const disabled = comparison === null || comparison === 0;
  const action = downgrade ? "Downgrade" : "Update";
  return (
    <button
      type="button"
      className={`release-notes-update-action is-${disabled ? "current" : action.toLowerCase()}`}
      disabled={disabled}
      aria-disabled={disabled || undefined}
      onClick={() => (downgrade ? confirm(version) : apply(version))}
    >
      {disabled
        ? comparison === 0
          ? "Current version"
          : "Unavailable"
        : `${action} to v${version}`}
    </button>
  );
}

function DowngradeConfirm({ version, cancel, apply }) {
  const ref = useFocusTrap(true);
  return (
    <div
      ref={ref}
      className="release-notes-downgrade-confirm"
      role="dialog"
      aria-modal="true"
      aria-label={`Confirm downgrade to v${version}`}
    >
      <div className="release-notes-downgrade-confirm__dialog">
        <h2 className="release-notes-downgrade-confirm__title">
          Downgrade to v{version}?
        </h2>
        <p className="release-notes-downgrade-confirm__body">
          Downgrading installs an older build. Data formats are not guaranteed
          to be backward-compatible across versions.
        </p>
        <div className="release-notes-downgrade-confirm__actions">
          <button
            type="button"
            className="release-notes-downgrade-confirm__cancel"
            onClick={cancel}
          >
            Cancel
          </button>
          <button
            type="button"
            className="release-notes-downgrade-confirm__confirm"
            onClick={() => apply(version)}
          >
            Confirm downgrade
          </button>
        </div>
      </div>
    </div>
  );
}

function Entry({ snapshot, apply, confirm }) {
  const entry =
    snapshot.entries.find(
      (item) => item.version === snapshot.selectedVersion,
    ) || snapshot.entries[0];
  if (!entry)
    return (
      <div className="release-notes-empty" role="alert">
        <p>{snapshot.error || "Release notes could not be loaded."}</p>
        <p>
          See the full changelog at{" "}
          <a href={CHANGELOG_URL} target="_blank" rel="noreferrer noopener">
            {CHANGELOG_URL}
          </a>
          .
        </p>
      </div>
    );
  return (
    <>
      <header className="release-notes-version-header">
        <div className="release-notes-version-title">
          <h2>v{entry.version}</h2>
          {entry.date && (
            <span className="release-notes-date">{entry.date}</span>
          )}
        </div>
        <UpdateAction
          version={entry.version}
          currentVersion={snapshot.currentVersion}
          apply={apply}
          confirm={confirm}
        />
      </header>
      <div className="release-notes-sections">
        {entry.sections.map((section, index) => (
          <section key={index} className="release-notes-section">
            {section.heading && <h3>{section.heading}</h3>}
            {section.content ? (
              <MarkdownTree nodes={section.content.nodes} />
            ) : (
              section.items?.length > 0 && (
                <ul>
                  {section.items.map((item, i) => (
                    <li key={i}>{item}</li>
                  ))}
                </ul>
              )
            )}
          </section>
        ))}
      </div>
    </>
  );
}

export function ReleaseNotesWindow({ snapshot, title, select, close, apply }) {
  const [pending, setPending] = useState(null);
  // Confirmation must be visible before another action can be dispatched.
  const confirm = (version) => flushSync(() => setPending(version));
  return (
    <div
      className="op-global-window release-notes-window"
      id="release-notes-window"
      data-surface="release-notes"
      role="dialog"
      aria-modal="false"
      aria-label={title}
      tabIndex={-1}
    >
      <header className="op-global-window__titlebar release-notes-window-header">
        <h1 className="op-global-window__title">{title}</h1>
        <div className="op-global-window__actions">
          <button
            type="button"
            className="icon-button release-notes-close"
            aria-label={`Close ${title}`}
            onClick={close}
          >
            ×
          </button>
        </div>
      </header>
      <div className="op-global-window__body release-notes-body">
        <aside
          className="release-notes-sidebar"
          role="listbox"
          aria-label="Versions"
        >
          {snapshot?.entries.map(({ version, date }) => {
            const selected = version === snapshot.selectedVersion;
            const current = isCurrentVersion(version, snapshot.currentVersion);
            return (
              <button
                type="button"
                key={version}
                role="option"
                data-version={version}
                className={`release-notes-sidebar-item${selected ? " is-selected" : ""}${current ? " is-current-version" : ""}`}
                aria-selected={selected}
                aria-current={current || undefined}
                onClick={() => select(version)}
              >
                <span className="release-notes-sidebar-version">
                  v{version}
                </span>
                {current && (
                  <span className="release-notes-sidebar-current">Current</span>
                )}
                {date && (
                  <span className="release-notes-sidebar-date">{date}</span>
                )}
              </button>
            );
          })}
        </aside>
        <main className="release-notes-content" tabIndex={-1}>
          {snapshot && (
            <Entry
              key={snapshot.selectedVersion}
              snapshot={snapshot}
              apply={apply}
              confirm={confirm}
            />
          )}
        </main>
      </div>
      {pending && (
        <DowngradeConfirm
          version={pending}
          cancel={() => confirm(null)}
          apply={apply}
        />
      )}
    </div>
  );
}
