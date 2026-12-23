import React from "react";

export function MemberRemoval({ name, blocker, onCancel, onConfirm }) {
  return (
    <>
      <header className="modal-header">
        <h2 id="roster-delete-title">{blocker ? `${name} cannot be deleted` : `Delete ${name}?`}</h2>
      </header>
      <div className="modal-body">
        <p>{blocker || `${name} leaves the ledger on this machine for every project. Recorded history stays. This cannot be undone.`}</p>
      </div>
      <footer className="modal-footer">
        <button type="button" className="text-button" data-role="roster-delete-cancel" onClick={onCancel}>
          {blocker ? "Close" : "Cancel"}
        </button>
        {!blocker && (
          <button type="button" className="wizard-button destructive" data-role="roster-delete-confirm" onClick={onConfirm}>
            Delete
          </button>
        )}
      </footer>
    </>
  );
}
