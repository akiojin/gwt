#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"

cleanup() {
  rm -rf "$TMPDIR"
}
trap cleanup EXIT

printf '{"private":true,"type":"module"}\n' > "$TMPDIR/package.json"
ln -s "$ROOT/crates" "$TMPDIR/crates"

cd "$TMPDIR"

# Every module of the page, so a new one is checked without being listed.
printf '%s\0' crates/gwt/web/*.js crates/gwt/web/react/islands.js |
  xargs -0 -n 1 -P 4 node --preserve-symlinks --preserve-symlinks-main --check
node_check() {
  node --preserve-symlinks --preserve-symlinks-main --check "$1"
}
node_check crates/gwt/web/app.js
node_check crates/gwt/web/frontend-bootstrap.js
node_check crates/gwt/web/frontend-route.js
node_check crates/gwt/web/hub-app.js
node_check crates/gwt/web/home-conversation.js
node_check crates/gwt/web/project-chat.js
node_check crates/gwt/web/task-conversation.js
node_check crates/gwt/web/task-screen.js
node_check crates/gwt/web/task-sessions.js
node_check crates/gwt/web/task-answers.js
node_check crates/gwt/web/composer-files.js
node_check crates/gwt/web/side-list.js
node_check crates/gwt/web/screen-history.js
node_check crates/gwt/web/project-list-now.js
node_check crates/gwt/web/all-notices.js
node_check crates/gwt/web/notice-list.js
node_check crates/gwt/web/tasks-view.js
node_check crates/gwt/web/finished-work.js
node_check crates/gwt/web/needs-you.js
node_check crates/gwt/web/chat-notices.js
node_check crates/gwt/web/pm-notices.js
node_check crates/gwt/web/pm-reply.js
node_check crates/gwt/web/first-run-setup.js
node_check crates/gwt/web/project-specs.js
node_check crates/gwt/web/project-themes.js
node_check crates/gwt/web/repository-screen.js
node_check crates/gwt/web/branch-cleanup-modal.js
node_check crates/gwt/web/migration-modal.js
node_check crates/gwt/web/project-clone-modal.js
node_check crates/gwt/web/agent-kanban-surface.js
node_check crates/gwt/web/agent-activity-model.js
node_check crates/gwt/web/issue-other-surface.js
node_check crates/gwt/web/theme-manager.js
node_check crates/gwt/web/theme-toggle.js
node_check crates/gwt/web/hotkey.js
node_check crates/gwt/web/shortcuts.js
node_check crates/gwt/web/operator-shell.js
node_check crates/gwt/web/focus-trap.js
node_check crates/gwt/web/update-cta.js
node_check crates/gwt/web/terminal-context-menu.js
node_check crates/gwt/web/terminal-wheel-scroll.js
node_check crates/gwt/web/terminal-output-buffer.js
node_check crates/gwt/web/socket-receive-dispatcher.js
node_check crates/gwt/web/issue-render-sync.js
node_check crates/gwt/web/render-degradation-banner.js
node_check crates/gwt/web/clone-modal-focus-guard.js
node_check crates/gwt/web/ui-trace-profiler.js
node_check crates/gwt/web/ui-trace-wiring.js
node_check crates/gwt/web/close-project-confirm-modal.js
node_check crates/gwt/web/release-notes-window.js
node_check crates/gwt/web/bug-report.js
node_check crates/gwt/web/guide.js
node_check crates/gwt/web/developer-mode.js
node_check crates/gwt/web/team-settings.js
node_check crates/gwt/web/pm-overview.js
node_check crates/gwt/web/project-containers.js
node_check crates/gwt/web/provider-usage-surface.js
node_check crates/gwt/web/terminal-attachments.js
node_check crates/gwt/web/project-index-search-surface.js
node_check crates/gwt/web/settings-surface.js
node_check crates/gwt/web/launch-wizard-surface.js
node_check crates/gwt/web/start-by-hand.js
node_check crates/gwt/web/branches-cleanup-surface.js
node_check crates/gwt/web/logs-surface.js
node_check crates/gwt/web/message-storage.js
node_check crates/gwt/web/knowledge-kanban-surface.js
node_check crates/gwt/web/profile-window-surface.js
node_check crates/gwt/web/project-shell-surface.js
node_check crates/gwt/web/react/islands.js
node_check crates/gwt/web/workspace-state-notice.js
