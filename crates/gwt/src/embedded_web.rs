//! Embedded web asset manifest (SPEC-3016).
//!
//! Every frontend file shipped inside the gwt binary is declared exactly once
//! in one of two tables:
//!
//! - [`ROOT_JS_MODULE_ASSETS`] — ES modules served at the URL root and
//!   imported by `app.js` (declared via the `root_js_modules!` macro; one
//!   line per asset).
//! - [`STATIC_ASSETS`] — everything else (`/`, `/app.js`, vendor JS/CSS,
//!   stylesheets, fonts) with explicit route, content type, and
//!   cache-control policy.
//!
//! Adding an asset = adding one manifest entry. `embedded_server.rs`
//! registers routes by iterating these tables, so a manifest entry is also
//! the routing source of truth. A missing file fails the build at
//! `include_str!` / `include_bytes!` time instead of 404ing in production.

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, OnceLock},
};

use axum::{
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};

const HTML_CONTENT_TYPE: &str = "text/html; charset=utf-8";
const JS_CONTENT_TYPE: &str = "text/javascript; charset=utf-8";
const CSS_CONTENT_TYPE: &str = "text/css; charset=utf-8";
const FONT_CONTENT_TYPE: &str = "font/woff2";
const PNG_CONTENT_TYPE: &str = "image/png";
const ICON_CONTENT_TYPE: &str = "image/x-icon";

/// First-party sources change on every build; never serve them stale. The
/// browser keeps them but revalidates on every use (see [`revalidated`]).
const MUTABLE_CACHE_CONTROL: &str = "no-cache";
/// Fonts are immutable binaries; let the browser cache them aggressively.
const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// One first-party ES module served at the URL root (`/<file>.js`) and
/// imported by `app.js` (directly or transitively).
#[derive(Clone, Copy)]
pub struct RootJsModuleAsset {
    /// Absolute route the module is served at (`/logs-surface.js`).
    pub path: &'static str,
    /// Embedded module source.
    pub source: &'static str,
    /// Export name that must appear in the source; guards against the
    /// manifest pointing at the wrong file.
    pub marker: &'static str,
}

/// Declares [`ROOT_JS_MODULE_ASSETS`]: each `"<file>.js" => "<marker>"` line
/// expands to a [`RootJsModuleAsset`] served at `/<file>.js` with the source
/// embedded from `crates/gwt/web/<file>.js`.
macro_rules! root_js_modules {
    ($($file:literal => $marker:literal,)+) => {
        pub const ROOT_JS_MODULE_ASSETS: &[RootJsModuleAsset] = &[
            $(RootJsModuleAsset {
                path: concat!("/", $file),
                source: include_str!(concat!("../web/", $file)),
                marker: $marker,
            },)+
        ];
    };
}

// Root JS module manifest. Every module imported from "/<name>.js" by any
// shipped module MUST be listed here; otherwise the ES module load 404s at
// runtime and the splash hangs because no boot wiring runs (learned the hard
// way with /release-notes-window.js, see SPEC-2780 and PR #2797 memory).
root_js_modules! {
    // Issue #4538 — route bootstrap: `/` loads the Hub, `/p/<repo-hash>`
    // loads /app.js. index.html's only module script is the bootstrap.
    "frontend-bootstrap.js" => "bootFrontendRoute",
    // SPEC screen-languages: every module with words of its own imports it.
    "say.js" => "createWords",
    "frontend-route.js" => "parseFrontendRoute",
    "hub-app.js" => "createHubApp",
    "startup-metrics.js" => "createStartupMetrics",
    "branch-cleanup-modal.js" => "renderBranchCleanupModal",
    // SPEC-2009 Phase 7 (FR-064..FR-067) — Branches detail-check reconnect
    // self-heal / last-known retention / stale-load guard. app.js imports
    // this at module top level, so the asset MUST be registered or the ES
    // module load fails and the splash hangs.
    // SPEC-2013 FR-012: close project tab confirm modal renderer.
    "close-project-confirm-modal.js" => "createCloseProjectController",
    "project-execution-policy-model.js" => "createProjectExecutionPolicyModel",
    // Issue #8515: shared time and identifier formatting.
    "time-format.js" => "formatObservedTime",
    // Issue #7728: host of the one project stop/start (Hub list and Settings).
    "project-autonomy.js" => "createProjectAutonomyControl",
    // SPEC-2013 2026-06-16 amendment: project switcher popover and
    // Shift+Cmd+Up/Down project tab cycling helpers.
    // SPEC-2013 2026-06-16 amendment: quiet long-running Agent completion
    // notification controller.
    "agent-completion-notifications.js" => "createAgentCompletionNotifier",
    "project-page-metadata.js" => "createProjectPageMetadata",
    "migration-modal.js" => "renderMigrationModal",
    "folder-picker.js" => "createFolderPickerController",
    "agent-kanban-surface.js" => "createAgentKanbanSurface",
    "agent-activity-model.js" => "createAgentActivityModel",
    "issue-other-surface.js" => "createIssueOtherSurface",
    "update-cta.js" => "createUpdateCtaController",
    "terminal-context-menu.js" => "createTerminalContextMenuController",
    "terminal-copy-shortcut.js" => "classifyTerminalCopyKeyEvent",
    "terminal-wheel-scroll.js" => "createTerminalWheelScrollController",
    // SPEC-2356 Operator Design System — module assets.
    "theme-manager.js" => "createThemeManager",
    "theme-toggle.js" => "wireThemeToggle",
    "hotkey.js" => "createHotkeyManager",
    "shortcuts.js" => "installShortcuts",
    "operator-shell.js" => "initOperatorShell",
    "focus-trap.js" => "createFocusTrap",
    // SPEC-1939 Phase 12 / T-IDX-106 — Settings.Index tab renderer.
    "index-settings-panel.js" => "indexSettingsProps",
    "project-hooks.js" => "createProjectHooks",
    "project-memory.js" => "createProjectMemory",
    // SPEC-2008 Phase 24 — terminal viewport reflow primitives.
    "terminal-viewport-reflow.js" => "attachHostResizeReflow",
    // Issue #7702: IME composition commit gate. app.js imports it at module
    // top level, so a missing asset 404s and the splash never clears.
    "terminal-input-commit.js" => "createTerminalInputCommitGate",
    // Issue #2694 Phase C — kind-coalesced, rAF-flushed WebSocket inbound
    // dispatcher.
    "socket-receive-dispatcher.js" => "createSocketReceiveDispatcher",
    // SPEC-5016 — shared immutable model and selector subscriptions.
    "ui-state-store.js" => "createUiStateStore",
    // Issue #3365 — render-key lifecycle with per-window exception isolation
    // (a failed sync retries on the next workspace_state instead of freezing
    // the window list / telemetry behind a committed key).
    "issue-render-sync.js" => "createWorkspaceRenderSync",
    // Issue #3365 — user-visible degradation notice for swallowed
    // render/receive failures.
    "render-degradation-banner.js" => "createRenderDegradationBanner",
    "workspace-state-notice.js" => "createWorkspaceStateNotice",
    // SPEC #6943 — React rendering layer. Generated by
    // `node crates/gwt/web-react/build.mjs` and committed, one block per source
    // file so that branches merge in it; CI checks freshness.
    "react/islands.js" => "mountIsland",
    // SPEC-1939 Phase 24 — per-window terminal output batching before xterm
    // write.
    "terminal-output-buffer.js" => "createTerminalOutputBatcher",
    // Issue #2704 — terminal-focus guard that lets
    // `scheduleTerminalFocusActivation` skip its xterm `terminal.focus()`
    // step while a modal is open or a text input owns focus.
    "clone-modal-focus-guard.js" => "shouldSkipTerminalFocusActivation",
    // Issue #2698 follow-up — browser-side metadata trace profiler.
    "ui-trace-profiler.js" => "createUiTraceProfiler",
    "ui-trace-wiring.js" => "createUiTraceWiring",
    // SPEC-2780 — release notes window with version selector.
    "release-notes-window.js" => "createReleaseNotesWindow",
    "bug-report.js" => "createBugReport",
    "guide.js" => "createGuide",
    // SPEC developer-mode: Settings > Measurement. app.js imports it.
    "developer-mode.js" => "createDeveloperMode",
    // SPEC team-work-on-github: Project settings > Team. app.js imports it.
    "team-settings.js" => "createTeamSettings",
    // SPEC settings-and-profiles FR-039/FR-040: Settings > PM. app.js imports it.
    "pm-overview.js" => "createPmOverview",
    "home-path.js" => "shownPath",
    "project-cleanup.js" => "createProjectCleanup",
    "project-containers.js" => "createProjectContainers",
    // SPEC-2809 — Console window for external process stdout/stderr live
    // tail (5 fixed kind tabs: gh / git / docker / agent / runner).
    // SPEC-2014 2026-05-29 amendment — Launch Agent setting controls.
    "launch-controls.js" => "ultrafastUnavailableReason",
    // SPEC-2359 W-17 (FR-398) — shared pending state for Resume/Launch
    // requests (double-click guard + deterministic settle on backend ack).
    "launch-pending-controller.js" => "createLaunchPendingController",
    // SPEC-2359 W-17 (FR-399) — full-screen Reconnecting overlay while the
    // WebSocket bridge is down.
    "confirm-sheet.js" => "createConfirmSheet",
    "asked-twice.js" => "createAskedTwice",
    "start-by-hand.js" => "createStartByHand",
    "connection-overlay.js" => "createConnectionOverlay",
    // SPEC-3015 — generated protocol enum contract (wire values serde-derived
    // from the Rust enums; see crates/gwt/src/web_protocol_enums.rs).
    "protocol-enums.js" => "WINDOW_RUNTIME_STATES",
    // SPEC-3015 — window runtime state normalization extracted from app.js.
    "window-runtime-state.js" => "normalizeWindowRuntimeState",
    // SPEC-6943 — the name, state and controls above a workspace window.
    "workspace-window.js" => "createWorkspaceWindow",
    "footer-info.js" => "createFooterInfo",
    // SPEC-3245 — semantic worktree form presentation of the window header.
    "window-worktree-form.js" => "windowWorktreeForm",
    // SPEC-3064 Phase 3 (E1) — provider usage & rate limits surface
    // (SPEC-2970) extracted from app.js.
    "provider-usage-surface.js" => "createProviderUsageSurface",
    // SPEC-3064 Phase 3 (E2) — terminal attachments & clipboard surface
    // (image paste / file drop / upload progress) extracted from app.js.
    "terminal-attachments.js" => "createTerminalAttachments",
    "attachment-upload.js" => "uploadAttachmentFile",
    // Issue #6476 — Settings: connect a phone. app.js imports it.
    "phone-connection.js" => "createPhoneConnection",
    // gwt's GitHub App. app.js imports it.
    // gwt's settings, updates and bug report with no project open.
    "hub-machine-screens.js" => "createHubMachineScreens",
    "github-apps.js" => "createGithubApps",
    "github-sign-in.js" => "createGithubSignIn",
    "supported-agents.js" => "createSupportedAgents",
    // Custom Agents and Agent Backends. execution-environments.js imports it.
    "agent-tools.js" => "createAgentTools",
    "qr-code.js" => "qrPath",
    // SPEC-3064 Phase 3 (E3) — Project Index window surface (index status
    // map + search state/render + Index window mount) extracted from app.js.
    "project-index-search-surface.js" => "createProjectIndexSearchSurface",
    // SPEC-3064 Phase 3 (E4) — Settings windows surface (tabbed Settings
    // body, settings state stores, Teams channel converters, autostart
    // appliers, system-settings interaction guard) extracted from app.js.
    "settings-surface.js" => "createSettingsSurface",
    // SPEC-3064 Phase 3 (E5) — Launch Wizard surface (wizard state +
    // interaction guard, field builders, transitions, renderLaunchWizard,
    // chrome listeners) extracted from app.js.
    "launch-wizard-surface.js" => "createLaunchWizardSurface",
    // SPEC-3431 FR-026 — PM settings panel anchored to the rail launcher.
    // app.js imports this at module top level, so the asset MUST be registered
    // or the ES module load 404s and the splash hangs.
    "pm-settings-panel.js" => "createPmSettingsPanel",
    "control-explanations.js" => "bindControlExplanations",
    "pm-chat.js" => "createPmWindowModel",
    // Issue #7648 (SPEC #7007 T-030) — Execution environments island host.
    // app.js and provider-usage-surface.js import this at module top level,
    // so the asset MUST be registered or the ES module load 404s and the
    // splash hangs.
    "execution-environments.js" => "createExecutionEnvironments",
    "login-text.js" => "terminalText",
    // Issue #7740 — the header and footer every page shares. app.js,
    // hub-app.js and frontend-route.js import this at module top level, so
    // the asset MUST be registered or the ES module load 404s.
    "app-chrome.js" => "createAppChrome",
    // Issue #7639 — host of the Home conversation with the Project Manager.
    // hub-app.js imports this at module top level, so the asset MUST be
    // registered or the ES module load 404s.
    "home-conversation.js" => "createHomeConversation",
    "task-conversation.js" => "createTaskConversation",
    "task-screen.js" => "createTaskScreen",
    "task-sessions.js" => "taskOf",
    "task-answers.js" => "createTaskAnswers",
    "composer-files.js" => "createComposerFiles",
    "outbox.js" => "class Outbox",
    "project-chat.js" => "createProjectChat",
    "side-list.js" => "createSideList",
    "screen-history.js" => "createScreenHistory",
    "project-picture.js" => "drawPicture",
    // hub-app.js imports it at top level.
    "project-list-now.js" => "createProjectListNow",
    "needs-you.js" => "needsYou",
    "chat-notices.js" => "createChatNotices",
    "pm-notices.js" => "pmState",
    "pm-reply.js" => "withReplies",
    "tasks-view.js" => "tasksView",
    "recent.js" => "isPast",
    "site-work.js" => "siteOf",
    "finished-work.js" => "createFinishedWork",
    // The notices of every project; hub-app.js imports it at top level.
    "all-notices.js" => "createAllNotices",
    "notice-list.js" => "createNoticeList",
    // Issue #7731 — host of the first-run setup. hub-app.js and
    // settings-surface.js import this at module top level, so the asset
    // MUST be registered or the ES module load 404s.
    "first-run-setup.js" => "createFirstRunSetup",
    // The setup in two steps; hub-app.js imports it at top level.
    "initial-setup.js" => "createInitialSetup",
    "setup-python.js" => "pythonText",
    // What a person decides about an agent, shared by the setup and the page
    // that changes the crew later.
    // Opening a project for the first time; hub-app.js imports it at top level.
    "open-project.js" => "createOpenProject",
    // Issue #7741 — host of a project's available execution environments
    // list. app.js imports this at module top level, so the asset
    // MUST be registered or the ES module load 404s and the splash hangs.
    "project-execution-environments.js" => "renderProjectExecutionEnvironments",
    // The page across the projects it shows one after another
    // (project-per-browser-tab FR-047). app.js imports it at top level.
    "project-page.js" => "createPages",
    "project-specs.js" => "createProjectSpecs",
    "project-themes.js" => "createProjectThemes",
    "project-requests.js" => "createProjectRequests",
    // SPEC #7007 — host of the Branches screen. app.js and
    // branches-cleanup-surface.js import this at module top level.
    "repository-screen.js" => "createRepositoryScreen",
    // SPEC #7007 T-014 — typed window command error presentation.
    // app.js imports this at module top level, so the asset MUST be
    // registered or the ES module load 404s and the splash hangs.
    "window-command-error.js" => "windowCommandErrorPresentation",
    // SPEC #3206 — shared floating-toast primitive behind the bottom-right
    // alerts stack and the notification-center history list.
    "toast-host.js" => "createToastStack",
    // SPEC #3206 v2 — notification center (bell + unread badge + history
    // drawer). app.js imports this at module top level, so the asset MUST be
    // registered or the ES module load fails and the splash hangs.
    "notification-center.js" => "createNotificationCenter",
    "notification-settings.js" => "createNotificationSettings",
    "notification-storage.js" => "createNotificationStorage",
    // SPEC-3064 Phase 3 (E6b) — Branches window & branch cleanup surface
    // (branch list state, cleanup modal flow, window mount) extracted from
    // app.js.
    "branches-cleanup-surface.js" => "createBranchesCleanupSurface",
    // SPEC-3064 Phase 3 (E6c) — Board & Logs window surface (board/log
    // state, chat + logs rendering, window mounts) extracted from app.js.
    "logs-surface.js" => "createLogsSurface",
    "command-output.js" => "createCommandOutput",
    "message-storage.js" => "createMessageStorage",
    // SPEC-3064 Phase 3 (E6d) — Knowledge Bridge (Kanban) window surface
    // (knowledge state, Kanban rendering + drawer, window mount) extracted
    // from app.js.
    "knowledge-kanban-surface.js" => "createKnowledgeKanbanSurface",
    // SPEC-3064 Phase 3 (E6e) — Profile window surface (profile state +
    // draft editing, window mount) extracted from app.js.
    "profile-window-surface.js" => "createProfileWindowSurface",
    // SPEC-3064 Phase 3 (E7) — Project & workspace shell chrome surface
    // (project tabs + close-tab confirm, recent projects + open-project
    // menu, picker/onboarding, maximized viewport
    // sync, clone/migration modal glue) extracted from app.js.
    "registration-notice.js" => "createRegistrationNotice",
    "projects-folder.js" => "createProjectsFolder",
    "project-shell-surface.js" => "createProjectShellSurface",
    // Issue #4777 T-1 — the rail picks Issues / Agents / Board / Settings and
    // presses the surface of the focused window. app.js imports it at module
    // top level, so a missing entry would hang the splash.
    "surface-rail.js" => "surfaceForPreset",
    "split-surfaces.js" => "createSplitSurfaces",
    // Issue #7635 — the avatar part every Agent display shares. app-chrome.js
    // and agents-surface.js import it at module top level, so the asset MUST
    // be registered or the ES module load 404s and the splash hangs.
    "agent-avatar.js" => "agentAvatar",
    "agents-surface.js" => "createAgentsSurface",
    // Imported by task-sessions.js at module top level.
    "monitor-issues.js" => "issueRecord",
    // Imported by the Tasks screen and a task's own screen at module top level.
    "task-standing.js" => "standingView",
    // Imported by knowledge-kanban-surface.js at module top level.
    "start-notes.js" => "createStartNotes",
    "issue-talk.js" => "createIssueTalk",
    "terminal-links.js" => "createTerminalLinkProvider",
    "terminal-widths.js" => "installServerWidths",
}

/// Embedded payload of a [`StaticAsset`].
#[derive(Clone, Copy)]
pub enum AssetBody {
    /// UTF-8 text embedded via `include_str!`.
    Text(&'static str),
    /// Binary content embedded via `include_bytes!` (fonts).
    Bytes(&'static [u8]),
}

/// One embedded asset served at a fixed route with a fixed content type and
/// cache policy. Routes are registered by iterating [`static_assets`].
#[derive(Clone, Copy)]
pub struct StaticAsset {
    /// Absolute route the asset is served at.
    pub route: &'static str,
    /// Value of the `Content-Type` response header.
    pub content_type: &'static str,
    /// Value of the `Cache-Control` response header; `None` omits the header
    /// (axum default behavior, used for the pinned vendor assets).
    pub cache_control: Option<&'static str>,
    /// Embedded payload.
    pub body: AssetBody,
}

macro_rules! site_picture {
    ($name:literal) => {
        StaticAsset {
            route: concat!("/site/", $name, ".png"),
            content_type: PNG_CONTENT_TYPE,
            cache_control: Some(MUTABLE_CACHE_CONTROL),
            body: AssetBody::Bytes(include_bytes!(concat!("../web/site/", $name, ".png"))),
        }
    };
}

const WORDS_ROUTE: &str = "/words.js";
const ENGLISH_WORDS: &str = include_str!("../web/words.js");

/// The words of gwt's own screens in one language. The language is read with
/// each page: a new choice shows once the page is loaded again.
fn words_in(language: &str) -> &'static str {
    match language {
        "ja" => gwt::words::JAPANESE,
        _ => ENGLISH_WORDS,
    }
}

/// Non-root-module asset manifest: entrypoints, vendor JS/CSS, stylesheets,
/// and fonts. One entry per served route.
pub const STATIC_ASSETS: &[StaticAsset] = &[
    StaticAsset {
        route: "/",
        content_type: HTML_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/index.html")),
    },
    StaticAsset {
        route: "/app.js",
        content_type: JS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/app.js")),
    },
    // SPEC screen-languages: read before every module. What is served is
    // `words_in` the chosen one; this is the English page's, which needs no words.
    StaticAsset {
        route: WORDS_ROUTE,
        content_type: JS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(ENGLISH_WORDS),
    },
    StaticAsset {
        route: "/favicon.ico",
        content_type: ICON_CONTENT_TYPE,
        cache_control: Some(IMMUTABLE_CACHE_CONTROL),
        body: AssetBody::Bytes(include_bytes!("../../../assets/icons/icon.ico")),
    },
    // Vendored xterm.js — pinned versions bundled so the terminal works
    // offline without CDN reach.
    StaticAsset {
        route: "/assets/xterm/xterm.mjs",
        content_type: JS_CONTENT_TYPE,
        cache_control: None,
        body: AssetBody::Text(include_str!("../web/vendor/xterm/xterm.mjs")),
    },
    StaticAsset {
        route: "/assets/xterm/addon-fit.mjs",
        content_type: JS_CONTENT_TYPE,
        cache_control: None,
        body: AssetBody::Text(include_str!("../web/vendor/xterm/addon-fit.mjs")),
    },
    StaticAsset {
        route: "/assets/xterm/xterm.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: None,
        body: AssetBody::Text(include_str!("../web/vendor/xterm/xterm.css")),
    },
    // SPEC-2009 Phase 2b — highlight.js ES module + a dark GitHub-style
    // theme for the File Tree text viewer. Bundled into the gwt binary so
    // the viewer works offline without CDN reach.
    StaticAsset {
        route: "/assets/highlight/highlight.min.js",
        content_type: JS_CONTENT_TYPE,
        cache_control: None,
        body: AssetBody::Text(include_str!("../web/vendor/highlight/highlight.min.js")),
    },
    StaticAsset {
        route: "/assets/highlight/github-dark.min.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: None,
        body: AssetBody::Text(include_str!("../web/vendor/highlight/github-dark.min.css")),
    },
    // SPEC-2356 Operator Design System — stylesheets.
    StaticAsset {
        route: "/styles/tokens.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/tokens.css")),
    },
    StaticAsset {
        route: "/styles/typography.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/typography.css")),
    },
    StaticAsset {
        route: "/styles/components.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/components.css")),
    },
    StaticAsset {
        route: "/styles/works-agents.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/works-agents.css")),
    },
    StaticAsset {
        route: "/styles/task-conversation.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/task-conversation.css")),
    },
    StaticAsset {
        route: "/styles/site.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/site.css")),
    },
    StaticAsset {
        route: "/styles/site-motions.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/site-motions.css")),
    },
    // Issue #2694 Phase D — extracted from the formerly-inline index.html
    // <style> block (~91KB) so initial HTML parse stays fast.
    StaticAsset {
        route: "/styles/app.css",
        content_type: CSS_CONTENT_TYPE,
        cache_control: Some(MUTABLE_CACHE_CONTROL),
        body: AssetBody::Text(include_str!("../web/styles/app.css")),
    },
    // The pictures of the building site (task-site).
    site_picture!("backdrop"),
    site_picture!("backdrop-day"),
    site_picture!("bits"),
    site_picture!("buildings"),
    site_picture!("people"),
    // SPEC-2356 Operator Design System — fonts (binary, immutable).
    StaticAsset {
        route: "/assets/fonts/MonaSans.woff2",
        content_type: FONT_CONTENT_TYPE,
        cache_control: Some(IMMUTABLE_CACHE_CONTROL),
        body: AssetBody::Bytes(include_bytes!("../web/fonts/MonaSans.woff2")),
    },
    StaticAsset {
        route: "/assets/fonts/HubotSans-Regular.woff2",
        content_type: FONT_CONTENT_TYPE,
        cache_control: Some(IMMUTABLE_CACHE_CONTROL),
        body: AssetBody::Bytes(include_bytes!("../web/fonts/HubotSans-Regular.woff2")),
    },
    StaticAsset {
        route: "/assets/fonts/HubotSans-Bold.woff2",
        content_type: FONT_CONTENT_TYPE,
        cache_control: Some(IMMUTABLE_CACHE_CONTROL),
        body: AssetBody::Bytes(include_bytes!("../web/fonts/HubotSans-Bold.woff2")),
    },
    StaticAsset {
        route: "/assets/fonts/HubotSansCondensed-Bold.woff2",
        content_type: FONT_CONTENT_TYPE,
        cache_control: Some(IMMUTABLE_CACHE_CONTROL),
        body: AssetBody::Bytes(include_bytes!("../web/fonts/HubotSansCondensed-Bold.woff2")),
    },
    StaticAsset {
        route: "/assets/fonts/JetBrainsMono.woff2",
        content_type: FONT_CONTENT_TYPE,
        cache_control: Some(IMMUTABLE_CACHE_CONTROL),
        body: AssetBody::Bytes(include_bytes!("../web/fonts/JetBrainsMono.woff2")),
    },
];

/// All non-root-module assets; `embedded_server` registers one route per
/// entry.
pub fn static_assets() -> &'static [StaticAsset] {
    STATIC_ASSETS
}

/// All root JS module assets; `embedded_server` registers one route per
/// entry.
pub fn root_js_module_assets() -> &'static [RootJsModuleAsset] {
    ROOT_JS_MODULE_ASSETS
}

#[cfg(test)]
fn find_static_asset(route: &str) -> &'static StaticAsset {
    STATIC_ASSETS
        .iter()
        .find(|asset| asset.route == route)
        .unwrap_or_else(|| panic!("embedded asset manifest has no entry for {route}"))
}

/// Text content of the manifest entry served at `route`. Panics when the
/// route is missing or binary; both indicate a manifest bug caught by tests.
#[cfg(test)]
pub(crate) fn static_asset_text(route: &str) -> &'static str {
    match find_static_asset(route).body {
        AssetBody::Text(text) => text,
        AssetBody::Bytes(_) => panic!("embedded asset {route} is binary, not text"),
    }
}

/// Embedded `index.html` (served at `/`). Test-only accessor; serving goes
/// through [`static_asset_response`].
#[cfg(test)]
pub fn index_html() -> &'static str {
    static_asset_text("/")
}

/// Embedded frontend entrypoint module (served at `/app.js`). Test-only
/// accessor; serving goes through [`static_asset_response`].
#[cfg(test)]
pub fn app_js() -> &'static str {
    static_asset_text("/app.js")
}

/// Builds the response for one [`StaticAsset`] manifest entry.
pub fn static_asset_response(asset: &'static StaticAsset, request: &HeaderMap) -> Response {
    let bytes = match asset.body {
        AssetBody::Text(_) if asset.route == WORDS_ROUTE => {
            words_in(gwt::words::language()).as_bytes()
        }
        AssetBody::Text(text) => text.as_bytes(),
        AssetBody::Bytes(bytes) => bytes,
    };
    revalidated(request, bytes, asset.content_type, asset.cache_control)
}

/// Issue #8106: a Project switch is a page navigation that requests every
/// asset again. Each response carries a content validator, and a request that
/// already holds that content gets `304` without the body, so the browser
/// reuses its copy (and its compiled code) and a new build is still picked up
/// on the next request.
fn revalidated(
    request: &HeaderMap,
    body: &'static [u8],
    content_type: &'static str,
    cache_control: Option<&'static str>,
) -> Response {
    let etag = content_etag(body);
    let current = request
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|candidate| candidate.trim().trim_start_matches("W/") == etag);
    let mut response = if current {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut response = body.into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        response
    };
    let headers = response.headers_mut();
    headers.insert(header::ETAG, etag);
    if let Some(cache_control) = cache_control {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        );
    }
    response
}

/// Validator of one embedded payload, hashed once per process.
fn content_etag(body: &'static [u8]) -> HeaderValue {
    static ETAGS: OnceLock<Mutex<HashMap<usize, HeaderValue>>> = OnceLock::new();
    let mut etags = ETAGS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    etags
        .entry(body.as_ptr() as usize)
        .or_insert_with(|| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            body.hash(&mut hasher);
            HeaderValue::from_str(&format!("\"{:x}-{:016x}\"", body.len(), hasher.finish()))
                .expect("a hexadecimal validator is a valid header value")
        })
        .clone()
}

/// Issue #4538 AC-1: deterministic, path-free answer for a per-project URL
/// whose hash is not a canonical ProjectKey. A syntactically valid hash is
/// resolved by the Project app over its scoped WebSocket instead.
const PROJECT_NOT_FOUND_HTML: &str = include_str!("../web/project-not-found.html");

/// `GET /p/<repo_hash>`: the shared entrypoint for a canonical ProjectKey,
/// otherwise the not-found page. Never touches the filesystem.
pub fn project_route_response(repo_hash: &str, request: &HeaderMap) -> Response {
    if gwt_core::repo_hash::ProjectKey::parse(repo_hash).is_ok() {
        static_asset_response(&STATIC_ASSETS[0], request)
    } else {
        project_not_found_response()
    }
}

/// `404` for every unroutable per-project URL.
pub fn project_not_found_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (header::CONTENT_TYPE, HTML_CONTENT_TYPE),
            (header::CACHE_CONTROL, MUTABLE_CACHE_CONTROL),
        ],
        PROJECT_NOT_FOUND_HTML,
    )
        .into_response()
}

/// A style sheet with the pictures of the building site inside it: the frame on
/// a phone has no network, and takes a picture only from the page itself.
fn with_pictures(style: &str) -> String {
    use base64::Engine as _;

    let mut style = style.to_string();
    for asset in STATIC_ASSETS {
        let AssetBody::Bytes(bytes) = asset.body else {
            continue;
        };
        if asset.content_type == PNG_CONTENT_TYPE && style.contains(asset.route) {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            style = style.replace(asset.route, &format!("data:image/png;base64,{data}"));
        }
    }
    style
}

/// The text files of both tables as one download for a paired phone, packed
/// once for each language, the pictures inside the style sheets that show them.
/// Fonts stay here: a phone has its own.
pub fn screen_files() -> std::io::Result<Arc<gwt::mobile_screen::ScreenFiles>> {
    type Packed = HashMap<&'static str, Arc<gwt::mobile_screen::ScreenFiles>>;
    static FILES: OnceLock<Mutex<Packed>> = OnceLock::new();
    let language = gwt::words::language();
    let mut packed = FILES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(files) = packed.get(&language) {
        return Ok(files.clone());
    }
    let modules = ROOT_JS_MODULE_ASSETS
        .iter()
        .map(|asset| (asset.path, Cow::Borrowed(asset.source)));
    let texts = STATIC_ASSETS.iter().filter_map(|asset| match asset.body {
        AssetBody::Text(_) if asset.route == WORDS_ROUTE => {
            Some((asset.route, Cow::Borrowed(words_in(language))))
        }
        AssetBody::Text(text) if asset.content_type == CSS_CONTENT_TYPE => {
            Some((asset.route, Cow::Owned(with_pictures(text))))
        }
        AssetBody::Text(text) => Some((asset.route, Cow::Borrowed(text))),
        AssetBody::Bytes(_) => None,
    });
    let files: Vec<_> = modules.chain(texts).collect();
    let files = Arc::new(gwt::mobile_screen::ScreenFiles::new(
        files.iter().map(|(path, text)| (*path, text.as_ref())),
    )?);
    packed.insert(language, files.clone());
    Ok(files)
}

/// Builds the response for one [`RootJsModuleAsset`] manifest entry
/// (JavaScript content type + mutable cache policy).
pub fn root_js_module_response(asset: RootJsModuleAsset, request: &HeaderMap) -> Response {
    debug_assert!(asset.source.contains(asset.marker));
    revalidated(
        request,
        asset.source.as_bytes(),
        JS_CONTENT_TYPE,
        Some(MUTABLE_CACHE_CONTROL),
    )
}

#[cfg(test)]
#[path = "embedded_web_tests.rs"]
mod tests;
