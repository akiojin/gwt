#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{mpsc as std_mpsc, Arc, Mutex, OnceLock, RwLock},
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::repo_browser::{
    preferred_issue_launch_branch, spawn_branch_load_async, spawn_remote_start_work_branches_async,
};
use base64::Engine;
use gwt::project_transport::PreparedActiveWorkKind;
use gwt::{
    cleanup_selected_branches_with_progress, collapse_duplicate_session_tabs,
    list_branch_entries_with_active_sessions, load_knowledge_bridge, load_restored_workspace_state,
    migrate_legacy_workspace_state, AttachmentProgressPhase, BackendEvent, BranchCleanupOptions,
    BranchEntriesPhase, BranchListEntry, ContentLimits, FrontendEvent, KnowledgeKind,
    LaunchWizardState, LiveSessionEntry, ShellLaunchConfig, UiTracePayload, WindowPreset,
    WindowProcessStatus, WindowRegistry, APP_NAME,
};
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
};
use tokio::runtime::Runtime;
use tray_icon::{
    menu::{Menu, MenuItem, PredefinedMenuItem, Submenu},
    TrayIconBuilder,
};
use uuid::Uuid;

mod app_runtime;
mod attachment_upload;
mod dispatch_watchdog;
use gwt::docker_launch;
mod embedded_server;
mod embedded_web;
use gwt::launch_runtime;
mod pm_audit_watch;
mod project_index_bootstrap;
mod project_lane_watch;
mod repo_browser;
mod roster_watch;
mod runtime_health_poller;
mod runtime_support;
mod session_ledger_cache;
mod session_retention;
mod shutdown_signals;
mod update_front_door;
mod usage_poller;
mod work_events_ingest;
mod workspace_session_registry;

#[cfg(test)]
pub(crate) fn env_test_lock() -> &'static gwt_core::test_support::EnvLock {
    gwt_core::test_support::env_lock()
}

// Issue #3675: unit tests must never reach the real GitHub API. Armed before
// any test runs; unsandboxed ProcessKind::Gh spawns then fail explicitly.
// SAFETY(pre-main): only stores a relaxed AtomicBool.
#[cfg(test)]
#[ctor::ctor(unsafe)]
fn forbid_real_gh_in_tests() {
    gwt_core::process_console::forbid_unsandboxed_gh_spawns_for_tests();
}

#[cfg(test)]
pub(crate) use app_runtime::LaunchWizardMemoryCache;
#[cfg(test)]
pub(crate) use app_runtime::{
    build_frontend_sync_events, KnowledgeLoadRequest, LaunchWizardSession,
};
#[cfg(test)]
pub(crate) use app_runtime::{ActiveAgentSession, AgentLaunchResult};
pub(crate) use app_runtime::{
    ActiveWorkProjectionPrepared, AgentFrontendDispatchOutcome, AppEventProxy, AppRuntime,
    BlockingTaskSpawner, DispatchTarget, IssueLaunchWizardPrepared, OutboundEvent,
    ProjectNavigationPayload, ProjectNavigationPrepared, ProjectOpenTarget, ProjectTabRuntime,
    ScheduledSchedulerScanOutcome, WindowAddress, WindowCloseMonitorResult,
};
pub(crate) use attachment_upload::{AttachmentUploadStore, UploadedAttachment};
pub(crate) use docker_launch::detect_wizard_docker_context_and_status;
#[cfg(test)]
pub(crate) use docker_launch::{
    compose_workspace_mount_target, docker_binary_for_launch, docker_bundle_mounts_for_home,
    docker_bundle_override_content, docker_compose_exec_env_args, docker_compose_file_for_launch,
    docker_devcontainer_defaults, finalize_docker_agent_launch_config_with_binding,
    is_valid_docker_env_key, mount_source_matches_project_root, normalize_docker_launch_action,
    resolve_docker_launch_plan, resolved_test_docker_runtime, DockerLaunchBinding,
    DockerLaunchServiceAction,
};
#[cfg(test)]
pub(crate) use embedded_server::AgentSelfCloseResponder;
#[cfg(test)]
use embedded_server::{broadcast_runtime_hook_event, health_handler, hook_forward_authorized};
pub(crate) use embedded_server::{
    AgentCapabilityGrant, AgentCapabilityIssuer, AgentFrontendRequest,
    AgentSelfCloseCapabilityTicket,
};
use embedded_server::{ClientHub, EmbeddedServer};
#[cfg(test)]
pub(crate) use launch_runtime::{
    apply_windows_host_shell_wrapper, command_matches_runner,
    install_launch_gwt_bin_env_with_lookup, prune_orphan_intake_worktrees,
    resolve_ephemeral_launch_worktree, resolve_launch_worktree, resolve_launch_worktree_request,
};
#[cfg(test)]
pub(crate) use launch_runtime::{build_shell_process_launch, resolve_shell_launch_worktree};
pub(crate) use launch_runtime::{
    execute_orphan_intake_worktree_prune, plan_orphan_intake_worktree_prune,
    plan_orphan_intake_worktree_prune_from_inventory, OrphanIntakePrunePlan,
};
#[cfg(test)]
pub(crate) use runtime_support::should_auto_close_agent_window;
#[cfg(test)]
pub(crate) use runtime_support::{
    app_state_view_from_parts, first_available_worktree_path, normalize_active_tab_id,
    parse_github_remote_url, spawn_env, suffixed_worktree_path, worktree_path_is_occupied,
};
pub(crate) use runtime_support::{
    attach_parent_console_for_cli, close_window_from_workspace, combined_window_id,
    current_git_branch, dedupe_recent_projects, fallback_project_target, front_door_route,
    knowledge_kind_for_preset, local_branch_exists, normalize_branch_name,
    normalize_recent_project_path, normalize_recent_projects, origin_remote_ref,
    prune_missing_recent_projects, resolve_project_target, run_cli, same_worktree_path,
    set_aside_projects_without_folder, should_auto_start_restored_window, synthetic_branch_entry,
    usable_worktree_path_for_branch,
};
pub(crate) use update_front_door::spawn_startup_update_check;
#[cfg(test)]
pub(crate) use update_front_door::{classify_startup_update_state, StartupUpdateAction};

type ClientId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GuiFrontDoorLaunchSurface<'a> {
    browser_url: &'a str,
}

/// Environment variable used by the Playwright CI workflow to receive the
/// embedded server URL from a launching `gwt` instance. SPEC-1939
/// T-IDX-109/110 / Issue #2584.
pub(crate) const BROWSER_URL_FILE_ENV: &str = "GWT_BROWSER_URL_FILE";

/// Result of [`write_browser_url_handoff_file`]; surfaced to keep the unit
/// test free of tracing setup.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BrowserUrlHandoffOutcome {
    Disabled,
    Wrote(std::path::PathBuf),
    Failed(std::path::PathBuf, String),
}

/// Persist `url` to `path` when the env-controlled handoff is enabled.
///
/// `path_env_value` mirrors `std::env::var(BROWSER_URL_FILE_ENV).ok()`; an
/// empty / whitespace value is treated as disabled so production runs
/// (no env) and explicit unset stay no-op.
pub(crate) fn write_browser_url_handoff_file(
    path_env_value: Option<&str>,
    url: &str,
) -> BrowserUrlHandoffOutcome {
    let raw = match path_env_value {
        Some(raw) => raw,
        None => return BrowserUrlHandoffOutcome::Disabled,
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return BrowserUrlHandoffOutcome::Disabled;
    }
    let path = std::path::PathBuf::from(trimmed);
    match std::fs::write(&path, url) {
        Ok(()) => {
            tracing::info!(
                target: "gwt::startup",
                path = %path.display(),
                url = %url,
                "embedded server URL written for CI handoff"
            );
            BrowserUrlHandoffOutcome::Wrote(path)
        }
        Err(error) => {
            tracing::warn!(
                target: "gwt::startup",
                path = %path.display(),
                error = %error,
                "failed to write embedded server URL to GWT_BROWSER_URL_FILE"
            );
            BrowserUrlHandoffOutcome::Failed(path, error.to_string())
        }
    }
}

fn gui_front_door_launch_surface(server_url: &str) -> GuiFrontDoorLaunchSurface<'_> {
    GuiFrontDoorLaunchSurface {
        browser_url: server_url,
    }
}

/// SPEC #2920 Phase 4: decode the embedded GWT app icon into RGBA bytes
/// so the cross-platform `tray-icon` crate can render it. Returns
/// `None` if the icon resource cannot be decoded — the tray-resident
/// process still starts in that case (the OS may fall back to a
/// default placeholder, or `gwt open` provides a CLI fallback when the
/// tray itself fails to surface).
#[cfg(any(not(target_os = "macos"), test))]
fn load_tray_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    decode_tray_png(include_bytes!("../../../assets/tray/tray.png"))
}

fn decode_tray_png(png: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    use std::io::Cursor;
    let reader = image::ImageReader::new(Cursor::new(png))
        .with_guessed_format()
        .ok()?;
    let img = reader.decode().ok()?.to_rgba8();
    let (w, h) = (img.width(), img.height());
    Some((img.into_raw(), w, h))
}

/// Derive the error badge from the existing icon; recovery uses its original
/// pixels. Decode once at startup rather than inside the dispatch hot path.
#[cfg(any(not(target_os = "macos"), test))]
fn load_tray_icon_rgba_for_state(has_error: bool) -> Option<(Vec<u8>, u32, u32)> {
    let (mut rgba, width, height) = load_tray_icon_rgba()?;
    if has_error {
        let radius = (width.min(height) / 4).max(1) as i64;
        let cx = i64::from(width) - radius;
        let cy = i64::from(height) - radius;
        for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let dx = index as i64 % i64::from(width) - cx;
            let dy = index as i64 / i64::from(width) - cy;
            if dx * dx + dy * dy <= radius * radius {
                let mark = dx.abs() <= (radius / 6).max(1)
                    && ((dy >= -radius / 2 && dy <= radius / 6)
                        || (dy >= radius / 3 && dy <= radius / 2));
                pixel.copy_from_slice(if mark {
                    &[255, 255, 255, 255]
                } else {
                    &[208, 32, 40, 255]
                });
            }
        }
    }
    Some((rgba, width, height))
}

/// Digits and `+` for the count on the icon, 3 x 5, one row per number.
#[cfg(any(not(target_os = "macos"), test))]
fn tray_glyph(character: char) -> [u8; 5] {
    match character {
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        _ => [0b000, 0b010, 0b111, 0b010, 0b000],
    }
}

/// Put `mark` (one or two characters) in the upper right corner; the error mark
/// keeps the lower one. Everything stands on a 16 x 16 grid, so that it stays
/// readable at the smallest size of a system tray. The macOS menu bar shows
/// the count as text beside the icon instead.
#[cfg(any(not(target_os = "macos"), test))]
fn draw_tray_waiting_mark(rgba: &mut [u8], width: u32, mark: &str) {
    let glyphs: Vec<_> = mark.chars().map(tray_glyph).collect();
    // Three cells a character and one between two.
    let columns = glyphs.len() as u32 * 4 - 1;
    let (wide, corner) = if columns == 3 { (7, 3.0) } else { (9, 3.0) };
    let high = 7;
    let cell = (width / 16).max(1);
    let left = width - wide * cell;
    let at_cell = |at: u32| (at as f32 + 0.5) / cell as f32;
    // How far a point is past the straight part of an edge.
    let past = |at: f32, length: u32| (corner - at).max(at - (length as f32 - corner)).max(0.0);
    for y in 0..high * cell {
        for x in 0..wide * cell {
            let from_corner = past(at_cell(x), wide).hypot(past(at_cell(y), high));
            if from_corner > corner {
                continue;
            }
            let column = (x / cell).checked_sub((wide - columns) / 2);
            let row = (y / cell).checked_sub(1);
            let written = column.zip(row).is_some_and(|(column, row)| {
                row < 5
                    && column < columns
                    && column % 4 < 3
                    && glyphs[(column / 4) as usize][row as usize] >> (2 - column % 4) & 1 == 1
            });
            let at = ((y * width + left + x) * 4) as usize;
            rgba[at..at + 4].copy_from_slice(if written {
                &[255, 255, 255, 255]
            } else {
                &[146, 78, 0, 255]
            });
        }
    }
}

/// Pixels per point of the macOS menu bar images: 36 px drawn at 18 pt.
#[cfg(any(target_os = "macos", test))]
const TRAY_TEMPLATE_SCALE: f64 = 2.0;

/// Issue #8132: the macOS menu bar draws a template image from its alpha alone
/// and picks the color itself. The images are drawn for that size, with the
/// margin the neighboring menu bar icons have, because the app icon's strokes
/// are far too heavy there.
#[cfg(any(target_os = "macos", test))]
fn load_tray_template_rgba_for_state(has_error: bool) -> Option<(Vec<u8>, u32, u32)> {
    decode_tray_png(if has_error {
        include_bytes!("../../../assets/tray/menubar-template-error.png")
    } else {
        include_bytes!("../../../assets/tray/menubar-template.png")
    })
}

/// The icon as it looks with and without a failed agent, decoded once.
struct TrayIcons {
    normal: Option<(Vec<u8>, u32, u32)>,
    error: Option<(Vec<u8>, u32, u32)>,
}

impl TrayIcons {
    #[cfg(target_os = "macos")]
    fn load() -> Self {
        Self {
            normal: load_tray_template_rgba_for_state(false),
            error: load_tray_template_rgba_for_state(true),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn load() -> Self {
        Self {
            normal: load_tray_icon_rgba_for_state(false),
            error: load_tray_icon_rgba_for_state(true),
        }
    }

    #[cfg(target_os = "macos")]
    fn icon(&self, look: &TrayLook) -> Option<tray_icon::Icon> {
        let (rgba, width, height) = self.of(look).clone()?;
        tray_icon::Icon::from_rgba_with_scale(rgba, width, height, TRAY_TEMPLATE_SCALE).ok()
    }

    #[cfg(not(target_os = "macos"))]
    fn icon(&self, look: &TrayLook) -> Option<tray_icon::Icon> {
        let (mut rgba, width, height) = self.of(look).clone()?;
        if let Some(mark) = look.waiting.mark() {
            draw_tray_waiting_mark(&mut rgba, width, &mark);
        }
        tray_icon::Icon::from_rgba(rgba, width, height).ok()
    }

    fn of(&self, look: &TrayLook) -> &Option<(Vec<u8>, u32, u32)> {
        if look.has_error {
            &self.error
        } else {
            &self.normal
        }
    }
}

/// What the icon says at a glance: a failed agent, and how many decisions wait.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TrayLook {
    has_error: bool,
    waiting: gwt::cli::tray::menu::WaitingDecisions,
}

impl TrayLook {
    fn tooltip(self) -> String {
        gwt::words::said(&match self.waiting.label() {
            Some(count) if count == "1" => format!("{APP_NAME} — 1 needs you"),
            Some(count) => format!("{APP_NAME} — {count} need you"),
            None => format!("{APP_NAME} — open the browser UI"),
        })
    }

    fn show(self, tray: &tray_icon::TrayIcon, icons: &TrayIcons) -> tray_icon::Result<()> {
        if let Some(icon) = icons.icon(&self) {
            set_tray_icon(tray, icon)?;
        }
        #[cfg(target_os = "macos")]
        tray.set_title(self.waiting.label());
        tray.set_tooltip(Some(self.tooltip()))
    }
}

/// Every icon change goes through these two, so that the macOS template flag
/// survives the switch to the error icon and back.
#[cfg(target_os = "macos")]
fn with_tray_icon(builder: TrayIconBuilder, icon: tray_icon::Icon) -> TrayIconBuilder {
    builder.with_icon_templated(icon)
}

#[cfg(not(target_os = "macos"))]
fn with_tray_icon(builder: TrayIconBuilder, icon: tray_icon::Icon) -> TrayIconBuilder {
    builder.with_icon(icon)
}

/// Linux finds the tray's library only while gwt runs, and the tray code ends
/// the process when there is none. gwt then goes on without its icon.
#[cfg(target_os = "linux")]
fn tray_library_is_installed() -> bool {
    [
        c"libayatana-appindicator3.so.1",
        c"libappindicator3.so.1",
        c"libayatana-appindicator3.so",
        c"libappindicator3.so",
    ]
    .iter()
    // SAFETY: the names are C strings, and the library stays loaded for the tray.
    .any(|name| unsafe { !libc::dlopen(name.as_ptr(), libc::RTLD_LAZY).is_null() })
}

#[cfg(not(target_os = "linux"))]
fn tray_library_is_installed() -> bool {
    true
}

#[cfg(target_os = "macos")]
fn set_tray_icon(tray: &tray_icon::TrayIcon, icon: tray_icon::Icon) -> tray_icon::Result<()> {
    tray.set_icon_templated(Some(icon))
}

#[cfg(not(target_os = "macos"))]
fn set_tray_icon(tray: &tray_icon::TrayIcon, icon: tray_icon::Icon) -> tray_icon::Result<()> {
    tray.set_icon(Some(icon))
}

/// Called only from tao's MainEventsCleared handler. Retain the submenu handle
/// installed in the root menu; publish ids only after every mutation succeeds.
fn apply_tray_projects(
    submenu: &Submenu,
    generation: &gwt::cli::tray::menu::TrayMenuGeneration,
) -> Result<(), tray_icon::menu::Error> {
    while submenu.remove_at(0).is_some() {}
    for item in &generation.items {
        let label = gwt::words::said(&item.label);
        submenu.append(&MenuItem::with_id(&item.id, label, true, None))?;
    }
    submenu.set_enabled(!generation.items.is_empty());
    Ok(())
}

fn logging_dir_for_startup_path(_startup_path: &Path) -> PathBuf {
    gwt_core::paths::gwt_logs_dir()
}

fn spawn_project_index_status_check(
    _runtime: &Runtime,
    service: crate::project_index_bootstrap::ProjectIndexBootstrapService,
    proxy: AppEventProxy,
    project_root: Option<PathBuf>,
    startup_inventory: Option<std::sync::Arc<Vec<gwt::worktree_inventory::WorktreeEntry>>>,
) {
    dispatch_project_index_status_check_with(proxy, project_root, |proxy, root| {
        match startup_inventory {
            Some(inventory) => service.spawn_with_startup_inventory(proxy, root, inventory),
            None => service.spawn(proxy, root),
        }
    });
}

fn dispatch_project_index_status_check_with(
    proxy: AppEventProxy,
    project_root: Option<PathBuf>,
    spawn_bootstrap: impl FnOnce(
        AppEventProxy,
        PathBuf,
    ) -> crate::project_index_bootstrap::ProjectIndexBootstrapRequest,
) -> Option<crate::project_index_bootstrap::ProjectIndexBootstrapRequest> {
    let Some(project_root) = project_root else {
        proxy.send(UserEvent::ProjectIndexStatus {
            project_root: String::new(),
            status: Box::new(gwt::ProjectIndexStatusView::new(
                gwt::ProjectIndexStatusState::Skipped,
                "No current directory",
            )),
        });
        return None;
    };

    Some(spawn_bootstrap(proxy, project_root))
}

fn record_update_available(
    app: &mut AppRuntime,
    state: gwt_core::update::UpdateState,
) -> Vec<OutboundEvent> {
    if gwt_core::update::update_awaiting_os_restart().is_some() {
        // Nothing can be applied before Windows restarts, so nothing is
        // offered or downloaded either (installer-and-update FR-108).
        return Vec::new();
    }
    if app.update_download_in_flight.is_some() {
        let known = app
            .deferred_update_discovery
            .as_ref()
            .or(app.pending_update.as_ref());
        if app.update_download_in_flight.as_deref()
            == Some(app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID)
            && matches!(
                (known, &state),
                (Some(gwt_core::update::UpdateState::Available { latest: active, .. }),
                 gwt_core::update::UpdateState::Available { latest, .. })
                    if gwt_core::update::pending_version_is_newer(latest, active)
            )
        {
            app.deferred_update_discovery = Some(state);
        }
        return Vec::new();
    }
    let mut events = Vec::new();
    if let gwt_core::update::UpdateState::Available { latest, .. } = &state {
        match update_front_door::discard_superseded_pending_update(latest) {
            Ok(Some(version)) => events.extend(app.release_update_auto_apply_events(
                &version,
                app_runtime::UpdateAutoApplyRelease::Superseded,
            )),
            Ok(None) => {}
            Err(error) => {
                return vec![update_download_failure(
                    "Replace staged update",
                    error,
                    gwt_core::update::update_log_path()
                        .to_string_lossy()
                        .into_owned(),
                )]
            }
        }
    }
    app.pending_update = Some(state.clone());
    app.start_automatic_update_download();
    events.push(OutboundEvent::broadcast(BackendEvent::UpdateState(state)));
    events
}

/// Every download producer enters here, including Release Notes selections.
fn admit_update_download(
    app: &mut AppRuntime,
    state: &gwt_core::update::UpdateState,
    client_id: &str,
) -> (bool, Vec<OutboundEvent>) {
    if client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID && !app.automatic_updates_enabled() {
        app.automatic_update_watch.switched_on(false);
        return (false, Vec::new());
    }
    if let Some(waiting) = gwt_core::update::update_awaiting_os_restart() {
        return (
            false,
            vec![OutboundEvent::reply(
                client_id,
                BackendEvent::UpdateApplyError {
                    message: Some(gwt_core::update::os_restart_notice(&waiting.to_version)),
                    stage: None,
                    reason: None,
                    log_path: None,
                },
            )],
        );
    }
    if app.update_download_in_flight.is_some() {
        if app
            .update_download_cancel
            .as_ref()
            .is_some_and(|cancel| *cancel.borrow())
        {
            app.update_download_retry = Some((state.clone(), client_id.to_string()));
            return (false, Vec::new());
        }
        let same_version = matches!(
            (app.pending_update.as_ref(), state),
            (Some(gwt_core::update::UpdateState::Available { latest: active, .. }),
             gwt_core::update::UpdateState::Available { latest: requested, .. })
                if active == requested
        );
        let events = if same_version {
            Vec::new()
        } else {
            vec![OutboundEvent::reply(client_id, BackendEvent::UpdateApplyError {
                message: Some("Another update is downloading; wait for it to finish before selecting a different release.".into()),
                stage: Some("Download asset".into()),
                reason: None,
                log_path: None,
            })]
        };
        return (false, events);
    }
    app.update_download_in_flight = Some(client_id.to_string());
    app.pending_update = Some(state.clone());
    (
        true,
        vec![OutboundEvent::broadcast(BackendEvent::UpdateState(
            state.clone(),
        ))],
    )
}

fn start_update_download(
    app: &mut AppRuntime,
    state: gwt_core::update::UpdateState,
    client_id: ClientId,
) -> Vec<OutboundEvent> {
    let (admitted, mut events) = admit_update_download(app, &state, &client_id);
    if !admitted {
        return events;
    }
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    app.update_download_cancel = Some(cancel);
    let apply_proxy = app.proxy.clone();
    let version_for_progress = match &state {
        gwt_core::update::UpdateState::Available { latest, .. } => Some(latest.clone()),
        _ => None,
    };
    if let Some(version) = version_for_progress.clone() {
        events.push(OutboundEvent::broadcast(
            BackendEvent::UpdateDownloadStatus {
                version,
                cancelled: false,
            },
        ));
    }
    let asset_for_progress = match &state {
        gwt_core::update::UpdateState::Available {
            asset_url: Some(url),
            ..
        } => gwt_core::update::asset_name_from_url(url),
        _ => None,
    };
    gwt_core::named_thread::spawn("gwt-update-load", move || {
        // SPEC-2041 Phase 19 FR-065: log stage transitions so the
        // failure modal's [Open log] action has something to show
        // even when the silent path of the apply succeeds.
        let log_version = version_for_progress.clone().unwrap_or_default();
        let log_asset = asset_for_progress.clone().unwrap_or_default();
        gwt_core::update::log_update_event(
            "download_start",
            &[("version", &log_version), ("asset", &log_asset)],
        );
        // SPEC-2041 Phase 19 FR-054: stream chunk-level progress
        // back to the modal. Throttle to ~200 ms or the
        // completion tick (`downloaded >= total`) so the
        // WebSocket does not see one event per chunk.
        let throttle_interval = std::time::Duration::from_millis(200);
        let progress_proxy = apply_proxy.clone();
        let version_for_closure = version_for_progress.clone();
        let asset_for_closure = asset_for_progress.clone();
        let mut last_emit = std::time::Instant::now();
        let mut emitted_first = false;
        let mut progress = move |downloaded: u64, total: Option<u64>| {
            let is_complete = total.map(|t| downloaded >= t).unwrap_or(false);
            let now = std::time::Instant::now();
            let should_emit =
                !emitted_first || is_complete || now.duration_since(last_emit) >= throttle_interval;
            if should_emit {
                emitted_first = true;
                last_emit = now;
                let _ = progress_proxy.send_event(UserEvent::UpdateDownloadProgress(
                    OutboundEvent::broadcast(BackendEvent::UpdateProgress {
                        downloaded,
                        total,
                        asset: asset_for_closure.clone(),
                        version: version_for_closure.clone(),
                    }),
                ));
            }
        };
        let result = update_front_door::prepare_update_payload_cancellable(
            state,
            &mut progress,
            Some(cancelled),
        );
        let _ = apply_proxy.send_event(UserEvent::UpdateDownloadFinished(result));
    });
    events
}

fn finish_update_download(
    app: &mut AppRuntime,
    failure: Option<OutboundEvent>,
) -> Vec<OutboundEvent> {
    app.update_download_cancel = None;
    app.update_download_in_flight = None;
    let deferred = app.deferred_update_discovery.take();
    let mut events: Vec<_> = failure.into_iter().collect();
    // PollState already recorded this discovery, so replay it after either
    // outcome instead of losing the newer release until the next launch.
    if let Some(state) = deferred {
        events.extend(record_update_available(app, state));
    }
    events
}

fn publish_update_download(
    app: &mut AppRuntime,
    result: Result<update_front_door::PreparedUpdate, String>,
) -> Vec<OutboundEvent> {
    let mut events = Vec::new();
    if app
        .update_download_cancel
        .as_ref()
        .is_some_and(|cancel| !*cancel.borrow())
    {
        let failure = match result {
            Ok(prepared) => {
                let asset_path = prepared.payload_path().to_string_lossy().into_owned();
                let manifest = gwt_core::update::PendingUpdateManifest {
                    version: prepared.latest,
                    asset_url: prepared.asset_url,
                    payload: prepared.payload,
                    downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    origin: if app.update_download_in_flight.as_deref()
                        == Some(app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID)
                    {
                        gwt_core::update::PendingUpdateOrigin::Automatic
                    } else {
                        gwt_core::update::PendingUpdateOrigin::ManualLater
                    },
                    auto_apply_deferred: false,
                    target_exe: std::env::current_exe().ok(),
                };
                gwt_core::update::log_update_event(
                    "download_complete",
                    &[("version", &manifest.version)],
                );
                match gwt_core::update::persist_pending_update_manifest(&manifest) {
                    Ok(()) => {
                        gwt_core::update::log_update_event(
                            "persist_pending",
                            &[("version", &manifest.version)],
                        );
                        events.push(OutboundEvent::broadcast(BackendEvent::UpdateReady {
                            version: manifest.version.clone(),
                            asset_path,
                        }));
                        events.extend(app.update_staged_events(&manifest.version));
                        app.last_download_manifest = Some(manifest);
                        app.automatic_update_retry = None;
                        None
                    }
                    Err(error) => Some(("Persist pending", "persist_pending", error)),
                }
            }
            Err(error) => Some(("Download asset", "download_asset", error)),
        };
        if let Some((label, stage, error)) = failure {
            gwt_core::update::log_update_event("fail", &[("stage", stage), ("reason", &error)]);
            if let Some(gwt_core::update::UpdateState::Available { latest, .. }) =
                &app.pending_update
            {
                gwt_core::update::record_update_download_failure(latest, &error);
            }
            events.push(update_download_failure(
                label,
                error,
                gwt_core::update::update_log_path()
                    .to_string_lossy()
                    .into_owned(),
            ));
            if app.update_download_in_flight.as_deref()
                == Some(app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID)
            {
                schedule_automatic_update_retry(app);
            }
        }
    }
    events.extend(finish_update_download(app, None));
    if let Some((state, client_id)) = app.update_download_retry.take() {
        events.extend(start_update_download(app, state, client_id));
    }
    events
}

fn schedule_automatic_update_retry(app: &mut AppRuntime) {
    let Some(gwt_core::update::UpdateState::Available { latest, .. }) = &app.pending_update else {
        return;
    };
    let retry = update_front_door::AutomaticDownloadRetry::after_failure(
        app.automatic_update_retry.as_ref(),
        latest,
    );
    let wait = retry.wait();
    gwt_core::update::log_update_event(
        "download_retry_scheduled",
        &[
            ("version", retry.version()),
            ("wait_secs", &wait.as_secs().to_string()),
        ],
    );
    app.automatic_update_retry = Some(retry.clone());
    app.proxy
        .send(UserEvent::RetryAutomaticUpdate { retry, wait });
}

fn update_download_failure(stage: &str, reason: String, log_path: String) -> OutboundEvent {
    OutboundEvent::broadcast(BackendEvent::UpdateApplyError {
        message: Some(reason.clone()),
        stage: Some(stage.to_string()),
        reason: Some(reason),
        log_path: Some(log_path),
    })
}

fn failed_update_reset_events(app: &mut AppRuntime, version: &str) -> Vec<OutboundEvent> {
    let mut events = app.release_update_auto_apply_events(
        version,
        app_runtime::UpdateAutoApplyRelease::PreviousFailure,
    );
    let current = gwt_core::update::effective_current_version();
    let replacement = gwt_core::update::load_pending_update_manifest().filter(|manifest| {
        manifest.version != version
            && gwt_core::update::pending_version_is_newer(&manifest.version, &current)
    });
    let state = match &replacement {
        Some(manifest) => gwt_core::update::UpdateState::Available {
            current,
            latest: manifest.version.clone(),
            release_url: manifest.asset_url.clone(),
            asset_url: Some(manifest.asset_url.clone()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        },
        None => gwt_core::update::UpdateState::UpToDate {
            checked_at: Some(gwt_core::timestamp::UtcTimestamp::now()),
        },
    };
    app.pending_update = Some(state.clone());
    events.push(OutboundEvent::broadcast(BackendEvent::UpdateState(state)));
    if let Some(manifest) = replacement {
        events.push(OutboundEvent::broadcast(
            BackendEvent::UpdateApplyPendingPersisted {
                version: manifest.version,
            },
        ));
    }
    events
}

fn board_projection_watch_key(project_root: &Path) -> PathBuf {
    dunce::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf())
}

fn frontend_event_may_change_project_tabs(event: &FrontendEvent) -> bool {
    matches!(event, FrontendEvent::ConfirmCloseProject { .. })
}

/// Phase 0 perf instrumentation (measure-first; see plan
/// `launch-agent-ultrathink-shimmering-lake.md`). `handle_frontend_event` runs
/// on the tao main event-loop thread, so any handler doing synchronous
/// repository-size-scaling work freezes the whole GUI (the reported "Launch
/// Agent wizard freezes on large repos" symptom). A handler that blocks longer
/// than this many milliseconds is logged at `warn` so the offending event is
/// identifiable from `~/.gwt/logs/`. Inter-event timestamps on the `debug`
/// line additionally expose CPU starvation (handler fast, but the event loop
/// thread is not getting scheduled because a background indexer saturates all
/// cores).
const GUI_EVENT_LOOP_SLOW_DISPATCH_MS: u64 = 30;

/// Upper bound for a dispatch label. The longest `UserEvent` /
/// `FrontendEvent` variant name is comfortably inside this; anything longer is
/// truncated rather than allocated.
const DISPATCH_LABEL_CAPACITY: usize = 64;

/// Fixed-capacity variant-name buffer for the dispatch-timing instrumentation.
///
/// Issue #3611: the timer wraps *every* event-loop iteration — including the
/// high-frequency PTY output events — so labelling must not allocate. It must
/// also never carry payload fields, which may contain env vars or tokens.
#[derive(Clone, Copy)]
struct DispatchLabel {
    bytes: [u8; DISPATCH_LABEL_CAPACITY],
    len: usize,
}

impl DispatchLabel {
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len])
            .ok()
            .filter(|label| !label.is_empty())
            .unwrap_or("Unknown")
    }
}

impl std::fmt::Display for DispatchLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::fmt::Write for DispatchLabel {
    /// Accumulates the leading identifier only. `#[derive(Debug)]` writes the
    /// variant name before any field, so returning `Err` at the first
    /// non-identifier byte aborts formatting right after the name — the whole
    /// payload is never rendered.
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        for byte in text.bytes() {
            if !(byte.is_ascii_alphanumeric() || byte == b'_') || self.len == self.bytes.len() {
                return Err(std::fmt::Error);
            }
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

/// Cheap variant-name label derived from `Debug`, used by the dispatch-timing
/// instrumentation so a slow handler is identifiable from `~/.gwt/logs/`
/// without emitting payload fields.
fn debug_variant_label<T: std::fmt::Debug + ?Sized>(value: &T) -> DispatchLabel {
    use std::fmt::Write as _;
    let mut label = DispatchLabel {
        bytes: [0; DISPATCH_LABEL_CAPACITY],
        len: 0,
    };
    // The `Err` return above is the intended stop signal, not a failure.
    let _ = write!(&mut label, "{value:?}");
    label
}

fn frontend_event_kind_label(event: &FrontendEvent) -> DispatchLabel {
    debug_variant_label(event)
}

fn log_frontend_timing(
    event: DispatchLabel,
    received_at: std::time::Instant,
    handler_started: std::time::Instant,
    completed_at: std::time::Instant,
    window_count: usize,
) {
    let queue_wait_ms = handler_started.duration_since(received_at).as_millis() as u64;
    let handler_ms = completed_at.duration_since(handler_started).as_millis() as u64;
    let receive_to_complete_ms = completed_at.duration_since(received_at).as_millis() as u64;
    if receive_to_complete_ms >= GUI_EVENT_LOOP_SLOW_DISPATCH_MS {
        tracing::warn!(
            target: "gwt.frontend.timing",
            event = %event,
            elapsed_ms = handler_ms,
            queue_wait_ms,
            handler_ms,
            receive_to_complete_ms,
            window_count,
            "frontend event receive-to-completion latency exceeded budget"
        );
    } else {
        tracing::debug!(
            target: "gwt.frontend.timing",
            event = %event,
            elapsed_ms = handler_ms,
            queue_wait_ms,
            handler_ms,
            receive_to_complete_ms,
            window_count,
            "frontend event handled"
        );
    }
}

/// Issue #3611 AC-4: name the event-loop dispatch that is about to be timed.
/// `UserEvent` carries the interesting handlers (Work/branch scan results,
/// projection refreshes), so it is labelled by its own variant rather than the
/// outer `Event::UserEvent` wrapper.
fn event_loop_dispatch_label(event: &Event<'_, UserEvent>) -> DispatchLabel {
    match event {
        Event::UserEvent(user_event) => debug_variant_label(user_event),
        other => debug_variant_label(other),
    }
}

/// Issue #3611 AC-4: the warning text for an event-loop dispatch that held the
/// GUI thread past [`GUI_EVENT_LOOP_SLOW_DISPATCH_MS`], or `None` when the
/// dispatch was within budget. Split out from the timer so the threshold is
/// directly testable.
fn gui_event_loop_stall_warning(label: &str, elapsed_ms: u64) -> Option<String> {
    (elapsed_ms >= GUI_EVENT_LOOP_SLOW_DISPATCH_MS)
        .then(|| format!("{label} blocked the GUI event loop for {elapsed_ms}ms"))
}

/// Process creation can block even when the browser launcher detaches its wait.
/// Keep that work off the native dispatch thread for every tray browser action.
fn request_tray_browser_launch(runtime: &Runtime, url: &str, action: &'static str) {
    let url = url.to_owned();
    runtime.spawn_blocking(move || {
        if let Err(error) = gwt::cli::tray::open_browser_for_url(&url) {
            tracing::warn!(
                target: "gwt_tray",
                %error,
                action,
                %url,
                "tray menu failed to launch the default browser"
            );
        }
    });
}

/// Times one event-loop dispatch and warns when it stalls the GUI thread.
///
/// Issue #3611: a `Drop` guard rather than a trailing measurement because
/// several dispatch arms `return` early; a stall in one of those is exactly the
/// case worth recording.
struct EventLoopDispatchTimer<'a> {
    label: DispatchLabel,
    /// The owner's terminal output shares one label with everything else it
    /// sends. Short handlers are counted apart, to show which of them it is.
    owner_output: bool,
    started: std::time::Instant,
    startup_queued: bool,
    runtime_hook_stages: Option<(u64, u64, usize)>,
    perf: &'a mut gwt::perf::dispatch::DispatchCollector,
    proxy: &'a AppEventProxy,
}

impl<'a> EventLoopDispatchTimer<'a> {
    fn start(
        event: &Event<'_, UserEvent>,
        perf: &'a mut gwt::perf::dispatch::DispatchCollector,
        proxy: &'a AppEventProxy,
    ) -> Self {
        Self {
            label: event_loop_dispatch_label(event),
            owner_output: matches!(
                event,
                Event::UserEvent(UserEvent::ProjectOwnerEvent {
                    event: gwt::project_runtime::events::OwnerEvent::Output { .. },
                    ..
                })
            ),
            started: std::time::Instant::now(),
            startup_queued: false,
            runtime_hook_stages: None,
            perf,
            proxy,
        }
    }
}

impl Drop for EventLoopDispatchTimer<'_> {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        // Parking during bootstrap has not executed this event's handler yet.
        let label = if self.startup_queued {
            "StartupQueued"
        } else {
            self.label.as_str()
        };
        let pending = if elapsed > gwt::perf::dispatch::SLOW_HANDLER {
            self.proxy.pending_count()
        } else {
            None
        };
        let short_kind = if self.owner_output && !self.startup_queued {
            "ProjectOwnerOutput"
        } else {
            label
        };
        self.perf
            .record_as(label, short_kind, elapsed, pending, self.started + elapsed);
        // Issue #4520 AC-2: a startup dispatch past 100 ms reaches perf.startup.
        gwt::perf::startup::event_loop_stall(label, elapsed.as_secs_f64() * 1_000.0);
        let elapsed_ms = elapsed.as_millis() as u64;
        if let Some((handler_return_ms, fanout_ms, outbound_count)) =
            self.runtime_hook_stages.filter(|_| elapsed_ms >= 100)
        {
            // The outer timer also includes the watchdog guard's teardown.
            // Profile after capturing elapsed, leaving the budget unchanged.
            tracing::debug!(
                target: "gwt.frontend.timing",
                marker = "issue_4411_runtime_hook_envelope_profile",
                dispatch_ms = elapsed_ms,
                handler_return_ms,
                fanout_ms,
                outbound_count,
                unattributed_ms = elapsed_ms.saturating_sub(handler_return_ms + fanout_ms),
                "RuntimeHook handler and client fan-out profile"
            );
        }
        if let Some(message) = gui_event_loop_stall_warning(label, elapsed_ms) {
            tracing::warn!(
                target: "gwt.frontend.timing",
                event = label,
                elapsed_ms,
                "{message}"
            );
        } else {
            // #5015: retain successful samples as well as stalls, so a low
            // percentile or an empty warning log is backed by actual dispatches.
            tracing::debug!(
                target: "gwt.frontend.timing",
                event = label,
                elapsed_ms,
                "GUI event loop dispatch handled"
            );
        }
    }
}

const GUI_SHUTDOWN_BACKSTOP_GRACE: Duration = Duration::from_secs(5);

/// How long the exit waits for work that may still write what a person asked
/// for just before. [`GUI_SHUTDOWN_BACKSTOP_GRACE`] still ends it all.
const GUI_OPEN_WORK_GRACE: Duration = Duration::from_secs(4);

/// How long the exit waits for all other background work that already runs.
const GUI_BACKGROUND_WORK_GRACE: Duration = Duration::from_millis(500);

/// The runtime of the front door. A plain `Runtime` waits in its drop, without
/// a limit, for every blocking task that has started: a slow `git` held a gwt
/// that a person quit until the backstop ended it. Work that may write gets
/// time to end; the rest is left behind.
struct FrontDoorRuntime(Option<Runtime>, Arc<app_runtime::OpenWork>);

impl std::ops::Deref for FrontDoorRuntime {
    type Target = Runtime;

    fn deref(&self) -> &Runtime {
        self.0.as_ref().expect("the runtime lives until its drop")
    }
}

impl Drop for FrontDoorRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            let started = std::time::Instant::now();
            let left = self.1.wait(GUI_OPEN_WORK_GRACE);
            if !left.is_empty() {
                tracing::warn!(target: "gwt::shutdown", ?left, "work did not end before the exit");
            }
            runtime.shutdown_timeout(GUI_BACKGROUND_WORK_GRACE);
            tracing::info!(
                target: "gwt::shutdown",
                waited_ms = started.elapsed().as_millis() as u64,
                "background work ended or left behind"
            );
        }
    }
}
/// How long a gwt that is opened during a Quit waits for the old one. The old
/// one ends itself after [`GUI_SHUTDOWN_BACKSTOP_GRACE`] at the latest.
const CLOSING_INSTANCE_WAIT: Duration = Duration::from_secs(10);
/// The locks of a process that just ended may be free only a moment later.
const CLOSED_INSTANCE_LOCK_WAIT: Duration = Duration::from_secs(2);
const UPDATE_CONTROL_CLIENT_ID: &str = "update-control";

/// Issue #3633: how often the GUI re-checks that a runtime daemon is serving
/// each enabled project, and therefore the worst-case gap after one dies.
///
/// Deliberately independent of the user-tunable
/// `SchedulerConfig::poll_interval_secs`. Inheriting a long scan cadence
/// would mean a crashed daemon leaves `scan_now` and `daemon.subscribe` unavailable for
/// minutes, which is the state Issue #3633 was filed about.
const RUNTIME_DAEMON_ENSURE_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuiShutdownReason {
    /// SPEC #2920: retained for the unit tests that still exercise
    /// `request_gui_shutdown` against the legacy native-close path. The
    /// runtime tray-resident process never constructs this variant
    /// because the wry/tao `Window` was removed.
    #[allow(dead_code)]
    NativeClose,
    QuitApp,
    LoopDestroyed,
    /// Issue #4038 (AC-1): the update helper has been spawned and the GUI
    /// quits so the helper can swap the binary. Runs the same cleanup as
    /// `QuitApp` (PTY stop, daemon shutdown, self-close grace).
    ApplyUpdate {
        version: String,
    },
}

impl GuiShutdownReason {
    fn arms_backstop(&self) -> bool {
        !matches!(self, Self::LoopDestroyed)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::NativeClose => "native close",
            Self::QuitApp => "quit app",
            Self::LoopDestroyed => "loop destroyed",
            Self::ApplyUpdate { .. } => "apply update",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuiShutdownOutcome {
    Started,
    AlreadyStarted,
}

#[derive(Debug, Default)]
struct GuiShutdownCoordinator {
    started: bool,
}

fn request_gui_shutdown(
    coordinator: &mut GuiShutdownCoordinator,
    reason: GuiShutdownReason,
    arm_backstop: impl FnOnce(GuiShutdownReason, Duration),
    cleanup: impl FnOnce(),
) -> GuiShutdownOutcome {
    if coordinator.started {
        tracing::debug!(
            target: "gwt::shutdown",
            reason = reason.label(),
            "gui shutdown already started; skipping duplicate cleanup"
        );
        return GuiShutdownOutcome::AlreadyStarted;
    }

    coordinator.started = true;
    tracing::info!(
        target: "gwt::shutdown",
        reason = reason.label(),
        backstop = reason.arms_backstop(),
        grace_ms = GUI_SHUTDOWN_BACKSTOP_GRACE.as_millis() as u64,
        "gui shutdown requested"
    );
    if reason.arms_backstop() {
        arm_backstop(reason.clone(), GUI_SHUTDOWN_BACKSTOP_GRACE);
    }
    cleanup();
    tracing::info!(
        target: "gwt::shutdown",
        reason = reason.label(),
        "gui shutdown cleanup completed"
    );
    GuiShutdownOutcome::Started
}

/// Preserve evidence when the GUI loop closes before an update handoff arrives.
fn record_update_dispatch_result(
    result: Result<(), Box<tao::event_loop::EventLoopClosed<UserEvent>>>,
    stage: &str,
) -> bool {
    if let Err(error) = result {
        gwt_core::update::log_update_event(
            "fail",
            &[("stage", stage), ("reason", &error.to_string())],
        );
        return false;
    }
    true
}

/// Transfer startup parking once, including the event received when bootstrap
/// completed. All later dispatch and early-hook replay share the proxy queue.
fn flush_startup_events(
    proxy: &AppEventProxy,
    parked: &mut Vec<UserEvent>,
    current: Option<UserEvent>,
) {
    if let Some(event) = current {
        parked.push(event);
    }
    proxy.prepend_events(std::mem::take(parked));
}

/// Issue #4038 (AC-1 / AC-2): resolve the payload to commit for an update
/// apply on a worker thread — the persisted manifest when there is one,
/// otherwise a download that is then persisted — and hand the manifest back
/// to the event loop as `ApplyUpdateGraceful`. Failures reply with
/// `UpdateApplyError` for `stage`.
fn spawn_update_apply_resolution(
    proxy: AppEventProxy,
    state: gwt_core::update::UpdateState,
    client_id: ClientId,
    stage: &'static str,
    log_stage: &'static str,
) {
    let pending_dir = gwt_core::update::pending_update_dir();
    gwt_core::named_thread::spawn("gwt-update-apply", move || {
        let log_path = gwt_core::update::update_log_path()
            .to_string_lossy()
            .to_string();
        let resolved = match gwt_core::update::load_pending_update_manifest_in(&pending_dir) {
            Some(manifest)
                if matches!(
                    &state, gwt_core::update::UpdateState::Available { latest, .. }
                        if latest == &manifest.version
                ) =>
            {
                Ok(manifest)
            }
            _ if client_id == UPDATE_CONTROL_CLIENT_ID => Err(
                "The staged update changed; use the update button or retry the CLI update."
                    .to_string(),
            ),
            _ => update_front_door::prepare_and_persist_pending_update(state),
        };
        match resolved {
            Ok(manifest) => {
                record_update_dispatch_result(
                    proxy.send_event(UserEvent::ApplyUpdateGraceful {
                        manifest,
                        client_id,
                    }),
                    "dispatch_apply_update_graceful",
                );
            }
            Err(message) => {
                gwt_core::update::log_update_event(
                    "fail",
                    &[("stage", log_stage), ("reason", &message)],
                );
                let failure = BackendEvent::UpdateApplyError {
                    message: Some(message.clone()),
                    stage: Some(stage.to_string()),
                    reason: Some(message),
                    log_path: Some(log_path),
                };
                let failure = if client_id == UPDATE_CONTROL_CLIENT_ID {
                    OutboundEvent::broadcast(failure)
                } else {
                    OutboundEvent::reply(client_id, failure)
                };
                let _ = proxy.send_event(UserEvent::UpdateApplyResolutionFailed(failure));
            }
        }
    });
}

fn admit_prepared_update(
    app: &mut AppRuntime,
    manifest: &gwt_core::update::PendingUpdateManifest,
    admission: &mut update_front_door::UpdateApplyAdmission,
    client_id: &str,
) -> (bool, Vec<OutboundEvent>) {
    if !admission.begin_commit() {
        return (false, Vec::new());
    }
    if client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID && !app.automatic_updates_enabled() {
        admission.failed();
        return (
            false,
            app.release_update_auto_apply_events(
                &manifest.version,
                app_runtime::UpdateAutoApplyRelease::Deferred,
            ),
        );
    }
    if client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
        && std::env::current_exe().map_or(true, |exe| {
            gwt_core::update::prepared_payload_requires_elevation(&manifest.payload, &exe)
        })
    {
        admission.failed();
        return (
            false,
            app.release_update_auto_apply_events(
                &manifest.version,
                app_runtime::UpdateAutoApplyRelease::RequiresElevation,
            ),
        );
    }
    if client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
        && gwt_core::update::load_own_update_apply_result().is_some_and(|result| {
            result.outcome == gwt_core::update::UpdateApplyOutcome::Failure
                && result.to_version == manifest.version
        })
    {
        admission.failed();
        return (
            false,
            app.release_update_auto_apply_events(
                &manifest.version,
                app_runtime::UpdateAutoApplyRelease::PreviousFailure,
            ),
        );
    }
    if client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
        || client_id == app_runtime::UPDATE_MANUAL_DRAIN_CLIENT_ID
    {
        let release = match gwt_core::update::load_pending_update_manifest() {
            Some(current) if current.version == manifest.version => current
                .auto_apply_deferred
                .then_some(app_runtime::UpdateAutoApplyRelease::Deferred),
            _ => Some(app_runtime::UpdateAutoApplyRelease::PayloadMissing),
        };
        if let Some(release) = release {
            admission.failed();
            return (
                false,
                app.release_update_auto_apply_events(&manifest.version, release),
            );
        }
    }
    if app.agent_maintenance.busy {
        admission.failed();
        let message = "gwt update is waiting for agent maintenance to finish. Retry after maintenance completes.";
        app.record_update_apply_observation(&manifest.version, "pending_waiting", message);
        // installer-and-update AC-124: the page that asked shows "Restarting"
        // until it hears that nothing restarts.
        let asked_by_a_page = client_id != app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
            && client_id != app_runtime::UPDATE_MANUAL_DRAIN_CLIENT_ID;
        let event = if asked_by_a_page {
            OutboundEvent::reply(
                client_id,
                BackendEvent::UpdateApplyError {
                    message: Some(message.to_string()),
                    stage: Some("Restart now".into()),
                    reason: Some(message.to_string()),
                    log_path: None,
                },
            )
        } else {
            OutboundEvent::global_update_notice("info", message)
        };
        return (false, vec![event]);
    }
    if let Some(gwt_core::update::UpdateState::Available { latest, .. }) = &app.pending_update {
        if gwt_core::update::pending_version_is_newer(latest, &manifest.version) {
            admission.failed();
            let message = match update_front_door::discard_superseded_pending_update(latest) {
                Ok(_) => format!("Update v{latest} replaced v{}; use the update button to apply the newer release.", manifest.version),
                Err(error) => error,
            };
            return (
                false,
                vec![update_download_failure(
                    "Replace staged update",
                    message,
                    gwt_core::update::update_log_path()
                        .to_string_lossy()
                        .into_owned(),
                )],
            );
        }
    }
    app.agent_maintenance.app_update_committing = true;
    (true, Vec::new())
}

fn spawn_gui_exit_backstop(reason: GuiShutdownReason, grace: Duration) {
    // Native Quit may arm this before delivery; the eventual shutdown handler
    // and startup cleanup share the same process-wide deadline.
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        // An update ends this process too, but its helper starts the next one.
        if reason == GuiShutdownReason::QuitApp {
            gwt::cli::tray::lock::mark_closing(&gwt_core::paths::gwt_home());
        }
        thread::Builder::new()
            .name("gwt-gui-exit-backstop".to_string())
            .spawn(move || {
                thread::sleep(grace);
                eprintln!(
                    "gwt gui: {} shutdown timed out after {grace:?}; exiting now",
                    reason.label()
                );
                tracing::error!(
                    target: "gwt::shutdown",
                    reason = reason.label(),
                    grace_ms = grace.as_millis() as u64,
                    "gui shutdown timed out; forcing process exit"
                );
                std::process::exit(0);
            })
            .expect("spawn gui exit backstop thread");
    });
}

/// Take a lock that a gwt which just quit may still hold for a moment.
fn acquire_after_closing<T, E>(
    took_over: bool,
    mut acquire: impl FnMut() -> Result<T, E>,
    is_running: impl Fn(&E) -> bool,
) -> Result<T, E> {
    let started = std::time::Instant::now();
    loop {
        match acquire() {
            Err(error)
                if took_over
                    && is_running(&error)
                    && started.elapsed() < CLOSED_INSTANCE_LOCK_WAIT =>
            {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// Report a fatal front-door startup failure on every surface that can still
/// be read afterwards, then terminate.
///
/// Issue #1764: on Windows the tray front door runs under
/// `windows_subsystem = "windows"` and never attaches a console, so `eprintln!`
/// alone leaves a user whose gwt "just disappeared" with nothing to inspect.
/// The message therefore also goes to the machine diagnostics log used before
/// a project has been resolved.
///
/// The log writer is non-blocking and only flushes when its `WorkerGuard`
/// drops, while `std::process::exit` skips destructors — so the handles are
/// dropped here explicitly. Without that the freshly emitted event would be
/// discarded along with the buffer, which is precisely the silence this
/// function exists to end.
fn fatal_startup_exit(
    log_handles: &mut Option<gwt_core::logging::LoggingHandles>,
    message: &str,
    code: i32,
) -> ! {
    tracing::error!(
        target: "gwt::startup",
        exit_code = code,
        "{message}"
    );
    eprintln!("{message}");
    drop(log_handles.take());
    std::process::exit(code);
}

enum BoardProjectionWatcherMessage {
    Changed(Vec<PathBuf>),
    Stop,
}

struct BoardProjectionWatcher {
    tx: std_mpsc::Sender<BoardProjectionWatcherMessage>,
    join_handle: Option<JoinHandle<()>>,
}

impl Drop for BoardProjectionWatcher {
    fn drop(&mut self) {
        let _ = self.tx.send(BoardProjectionWatcherMessage::Stop);
        if let Some(join_handle) = self.join_handle.take() {
            if let Err(error) = join_handle.join() {
                tracing::warn!(?error, "board projection watcher thread join failed");
            }
        }
    }
}

#[derive(Default)]
struct BoardProjectionWatcherRegistry {
    watchers: HashMap<PathBuf, BoardProjectionWatcher>,
}

impl BoardProjectionWatcherRegistry {
    fn sync(&mut self, app: &AppRuntime, proxy: AppEventProxy) {
        let mut active_roots = HashSet::new();
        for tab in app.listed_tabs() {
            let project_root = tab.project_root.clone();
            let key = board_projection_watch_key(&project_root);
            active_roots.insert(key.clone());
            if let std::collections::hash_map::Entry::Vacant(entry) = self.watchers.entry(key) {
                if let Some(watcher) = spawn_board_projection_watcher(project_root, proxy.clone()) {
                    entry.insert(watcher);
                }
            }
        }

        self.watchers
            .retain(|project_root, _| active_roots.contains(project_root));
    }

    fn shutdown(&mut self) {
        self.watchers.clear();
    }
}

fn spawn_board_projection_watcher(
    project_root: PathBuf,
    proxy: AppEventProxy,
) -> Option<BoardProjectionWatcher> {
    let name = format!(
        "gwt-board-watch-{}",
        project_root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("project")
    );
    let (tx, rx) = std_mpsc::channel::<BoardProjectionWatcherMessage>();
    let stop_tx = tx.clone();
    let join_handle = match thread::Builder::new().name(name).spawn(move || {
        if let Err(error) = gwt_core::coordination::ensure_repo_local_files(&project_root) {
            tracing::warn!(
                project_root = %project_root.display(),
                error = %error,
                "board projection watcher skipped"
            );
            return;
        }

        let projection_path =
            gwt_core::coordination::coordination_board_projection_path(&project_root);
        let Some(watch_dir) = projection_path.parent().map(Path::to_path_buf) else {
            return;
        };
        let Some(projection_file_name) = projection_path
            .file_name()
            .map(std::borrow::ToOwned::to_owned)
        else {
            return;
        };

        let watch_targets = [projection_path];
        let mut debouncer = match notify_debouncer_mini::new_debouncer(
            Duration::from_millis(250),
            move |res: notify_debouncer_mini::DebounceEventResult| {
                let paths = debounced_change_paths(res, &watch_targets);
                if !paths.is_empty() {
                    let _ = tx.send(BoardProjectionWatcherMessage::Changed(paths));
                }
            },
        ) {
            Ok(debouncer) => debouncer,
            Err(error) => {
                tracing::warn!(
                    project_root = %project_root.display(),
                    error = %error,
                    "board projection watcher init failed"
                );
                return;
            }
        };

        if let Err(error) = debouncer
            .watcher()
            .watch(&watch_dir, notify::RecursiveMode::NonRecursive)
        {
            tracing::warn!(
                project_root = %project_root.display(),
                watch_dir = %watch_dir.display(),
                error = %error,
                "board projection watcher path failed"
            );
            return;
        }

        while let Ok(message) = rx.recv() {
            match message {
                BoardProjectionWatcherMessage::Changed(paths) => {
                    if paths
                        .iter()
                        .any(|path| path.file_name() == Some(projection_file_name.as_os_str()))
                    {
                        let _ = proxy.send_event(UserEvent::BoardProjectionChanged {
                            project_root: project_root.clone(),
                        });
                    }
                }
                BoardProjectionWatcherMessage::Stop => break,
            }
        }
    }) {
        Ok(join_handle) => join_handle,
        Err(error) => {
            tracing::warn!(error = %error, "board projection watcher thread failed to spawn");
            return None;
        }
    };
    Some(BoardProjectionWatcher {
        tx: stop_tx,
        join_handle: Some(join_handle),
    })
}

/// Workspace projection file watcher (SPEC-2359 Phase U-5).
///
/// Mirrors [`BoardProjectionWatcherRegistry`] but watches
/// `~/.gwt/projects/<repo_hash>/workspace/current.json` instead of the
/// Board projection. Required because `workspace.update` with `params.purpose`
/// is invoked from out-of-band CLI processes (e.g. from
/// inside a Claude Code agent's hook) whose `publish_workspace_change`
/// daemon path silently no-ops when no daemon endpoint is registered for
/// the agent's worktree scope (the installed `/Applications/GWT.app`
/// only registers a daemon for its startup `/` scope, not for each
/// project tab it opens). Without a file watcher, those updates never
/// reach the GUI so the agent pane heading stays on the `agent_id`
/// fallback ("CLAUDE CODE") even when the projection on disk reflects
/// the new `title_summary`.
enum WorkspaceProjectionWatcherMessage {
    Changed(Vec<PathBuf>),
    Stop,
}

struct WorkspaceProjectionWatcher {
    context: app_runtime::ProjectContext,
    tx: std_mpsc::Sender<WorkspaceProjectionWatcherMessage>,
    join_handle: Option<JoinHandle<()>>,
}

impl Drop for WorkspaceProjectionWatcher {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkspaceProjectionWatcherMessage::Stop);
        if let Some(join_handle) = self.join_handle.take() {
            if let Err(error) = join_handle.join() {
                tracing::warn!(?error, "workspace projection watcher thread join failed");
            }
        }
    }
}

#[derive(Default)]
struct WorkspaceProjectionWatcherRegistry {
    watchers: HashMap<PathBuf, WorkspaceProjectionWatcher>,
    /// The records that all rosters share, watched once for every project.
    rosters: Option<roster_watch::RosterWatch>,
}

impl WorkspaceProjectionWatcherRegistry {
    fn sync(&mut self, app: &AppRuntime, proxy: AppEventProxy) {
        let mut active_roots = HashSet::new();
        for tab in app.listed_tabs() {
            let Some(context) = app.project_context(&tab.id) else {
                continue;
            };
            let project_root = tab.project_root.clone();
            let key = board_projection_watch_key(&project_root);
            active_roots.insert(key.clone());
            if self
                .watchers
                .get(&key)
                .is_some_and(|watcher| watcher.context != context)
            {
                self.watchers.remove(&key);
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = self.watchers.entry(key) {
                if let Some(watcher) = spawn_workspace_projection_watcher(
                    context.clone(),
                    proxy.clone().for_project(context),
                ) {
                    entry.insert(watcher);
                }
            }
        }

        self.watchers
            .retain(|project_root, _| active_roots.contains(project_root));
        if active_roots.is_empty() {
            self.rosters = None;
        } else if self.rosters.is_none() {
            self.rosters = roster_watch::RosterWatch::start(
                &gwt_core::paths::gwt_sessions_dir(),
                &gwt::agent_registry::path(),
                move || {
                    let _ = proxy.send_event(UserEvent::AgentRostersChanged);
                },
            )
            .map_err(|error| tracing::warn!(%error, "the roster records are not watched"))
            .ok();
        }
    }

    fn shutdown(&mut self) {
        self.watchers.clear();
        self.rosters = None;
    }
}

fn spawn_workspace_projection_reload(
    spawner: &app_runtime::BlockingTaskSpawner,
    proxy: app_runtime::AppEventProxy,
    context: app_runtime::ProjectContext,
) {
    let proxy = proxy.for_project(context.clone());
    spawner.spawn(move || {
        if let Some(event) = load_workspace_projection_user_event(&context.project_root) {
            proxy.send(event);
        }
    });
}

/// The person goes back to gwt's copy of the record, which is then read as
/// after any other change.
fn spawn_workspace_projection_restore(
    spawner: &app_runtime::BlockingTaskSpawner,
    proxy: app_runtime::AppEventProxy,
    context: app_runtime::ProjectContext,
    copy_from: u64,
) {
    let proxy = proxy.for_project(context.clone());
    spawner.spawn(move || {
        let project_root = context.project_root.clone();
        match gwt_core::workspace_projection::readable_copy::restore_readable_copy(
            &project_root,
            copy_from,
        ) {
            Ok(kept) => {
                tracing::info!(?kept, "went back to the copy of the workspace state");
                if let Some(event) = load_workspace_projection_user_event(&project_root) {
                    proxy.send(event);
                }
            }
            Err(error) => proxy.send(UserEvent::WorkspaceStateRestoreFailed {
                project_root,
                cause: error.to_string(),
            }),
        }
    });
}

fn load_workspace_projection_user_event(project_root: &Path) -> Option<UserEvent> {
    let loaded = (|| {
        // Both canonical files belong to the same writer admission boundary.
        gwt_core::workspace_projection::validate_watcher_work_items(project_root)?;
        let projection = gwt_core::workspace_projection::load_workspace_projection(project_root)?;
        Ok::<_, gwt_core::error::GwtError>(projection)
    })();
    match loaded {
        Ok(mut projection) => {
            if let Err(error) =
                gwt_core::workspace_projection::readable_copy::keep_readable_copy(project_root)
            {
                tracing::warn!(%error, "could not copy the workspace state");
            }
            // This helper runs on the watcher thread or a blocking runtime
            // worker. Materialize the linked-Issue fallback here so the Tao
            // handler never reopens issue-cache files while applying the
            // already-loaded Workspace snapshot.
            if let Some(issue) = projection
                .as_mut()
                .and_then(|value| value.linked_issues.first_mut())
            {
                let has_title = issue
                    .title
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|title| !title.is_empty());
                if !has_title {
                    let cache_root =
                        gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
                    issue.title =
                        gwt::issue_cache::load_issue_title_from_cache(&cache_root, issue.number);
                }
            }
            Some(UserEvent::WorkspaceProjectionLoaded {
                project_root: project_root.to_path_buf(),
                projection: projection.map(Box::new),
            })
        }
        Err(error) => Some(UserEvent::WorkspaceStateLoadFailed {
            project_root: project_root.to_path_buf(),
            error: workspace_state_load_error(project_root, error),
        }),
    }
}

fn workspace_state_load_error(
    project_root: &Path,
    error: gwt_core::error::GwtError,
) -> gwt_core::WorkspaceStateLoadError {
    match error {
        gwt_core::error::GwtError::WorkspaceStateLoad(error) => error,
        error => gwt_core::WorkspaceStateLoadError {
            path: gwt_core::paths::gwt_workspace_projection_path_for_repo_path(project_root),
            kind: gwt_core::WorkspaceStateLoadErrorKind::Io,
            message: error.to_string(),
        },
    }
}

fn spawn_workspace_projection_watcher(
    context: app_runtime::ProjectContext,
    proxy: AppEventProxy,
) -> Option<WorkspaceProjectionWatcher> {
    let project_root = context.project_root.clone();
    let name = format!(
        "gwt-workspace-watch-{}",
        project_root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("project")
    );
    let (tx, rx) = std_mpsc::channel::<WorkspaceProjectionWatcherMessage>();
    let stop_tx = tx.clone();
    let join_handle = match thread::Builder::new().name(name).spawn(move || {
        let projection_path =
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root);
        let Some(watch_dir) = projection_path.parent().map(Path::to_path_buf) else {
            return;
        };
        let mut watch_dirs = vec![watch_dir];
        let pm_status_path = gwt::pm_current::status_path(&project_root);
        if let Some(status_dir) = pm_status_path
            .parent()
            .filter(|status_dir| !same_worktree_path(status_dir, &watch_dirs[0]))
        {
            watch_dirs.push(status_dir.to_path_buf());
        }
        // The workspace dir is created lazily by `save_workspace_projection`;
        // the watcher needs the directory to exist before `notify` can attach.
        // Best-effort create — if it fails, the watcher just won't fire until
        // the dir appears on its own.
        for watch_dir in &watch_dirs {
            if let Err(error) = std::fs::create_dir_all(watch_dir) {
                tracing::debug!(
                    project_root = %project_root.display(),
                    watch_dir = %watch_dir.display(),
                    error = %error,
                    "workspace projection watcher could not ensure watch dir (will retry on first write)"
                );
            }
        }
        let watch_targets = workspace_projection_watch_targets(&project_root);
        let mut debouncer = match notify_debouncer_mini::new_debouncer_opt::<_, notify::RecommendedWatcher>(
            workspace_projection_debounce_config(),
            move |res: notify_debouncer_mini::DebounceEventResult| {
                let paths = debounced_change_paths(res, &watch_targets);
                if !paths.is_empty() {
                    let _ = tx.send(WorkspaceProjectionWatcherMessage::Changed(paths));
                }
            },
        ) {
            Ok(debouncer) => debouncer,
            Err(error) => {
                tracing::warn!(
                    project_root = %project_root.display(),
                    error = %error,
                    "workspace projection watcher init failed"
                );
                return;
            }
        };

        if watch_workspace_projection_dirs(&project_root, &watch_dirs, debouncer.watcher()).is_err() {
            return;
        }

        while let Ok(message) = rx.recv() {
            match message {
                WorkspaceProjectionWatcherMessage::Changed(paths) => {
                    for event in workspace_projection_watch_events(&project_root, &paths) {
                        proxy.send(event);
                    }
                }
                WorkspaceProjectionWatcherMessage::Stop => break,
            }
        }
    }) {
        Ok(join_handle) => join_handle,
        Err(error) => {
            tracing::warn!(error = %error, "workspace projection watcher thread failed to spawn");
            return None;
        }
    };
    Some(WorkspaceProjectionWatcher {
        context,
        tx: stop_tx,
        join_handle: Some(join_handle),
    })
}

fn watch_workspace_projection_dirs(
    project_root: &Path,
    watch_dirs: &[PathBuf],
    watcher: &mut dyn notify::Watcher,
) -> notify::Result<()> {
    for (index, watch_dir) in watch_dirs.iter().enumerate() {
        if let Err(error) = watcher.watch(watch_dir, notify::RecursiveMode::NonRecursive) {
            tracing::warn!(
                project_root = %project_root.display(),
                watch_dir = %watch_dir.display(),
                error = %error,
                "workspace projection watcher path failed"
            );
            if index == 0 {
                return Err(error);
            }
        }
    }
    Ok(())
}

/// The paths a debounced notification asks the projection watchers to re-read.
/// A rescan means the OS dropped events, so every target may have changed.
fn debounced_change_paths(
    result: notify_debouncer_mini::DebounceEventResult,
    watch_targets: &[PathBuf],
) -> Vec<PathBuf> {
    use notify_debouncer_mini::DebouncedEventBatch;
    match result {
        Ok(DebouncedEventBatch::Events(events)) => {
            events.into_iter().map(|event| event.path).collect()
        }
        // An unknown future batch kind gets the safe answer too.
        Ok(_) => watch_targets.to_vec(),
        Err(_) => Vec::new(),
    }
}

/// One path per refresh in [`workspace_projection_watch_events`].
fn workspace_projection_watch_targets(project_root: &Path) -> Vec<PathBuf> {
    vec![
        gwt_core::paths::gwt_workspace_projection_path_for_repo_path(project_root),
        gwt::pm_current::status_path(project_root),
    ]
}

fn workspace_projection_debounce_config() -> notify_debouncer_mini::Config {
    notify_debouncer_mini::Config::default().with_timeout(Duration::from_millis(250))
}

fn workspace_projection_watch_events(project_root: &Path, paths: &[PathBuf]) -> Vec<UserEvent> {
    // Finding a project's own files reads its Git configuration, and comparing
    // two paths asks the file system about each of their folders. Do neither
    // unless a changed path carries the name in question.
    let changed = |name: &str, wanted: &dyn Fn() -> PathBuf| {
        let mut named = paths
            .iter()
            .filter(|path| path.file_name().is_some_and(|file| file == name))
            .peekable();
        named.peek().is_some() && {
            let wanted = wanted();
            named.any(|path| same_worktree_path(path, &wanted))
        }
    };
    let mut events = Vec::new();
    if changed("current.json", &|| {
        gwt_core::paths::gwt_workspace_projection_path_for_repo_path(project_root)
    }) {
        tracing::info!(project_root = %project_root.display(), "workspace projection watcher detected current.json change");
        events.extend(load_workspace_projection_user_event(project_root));
    }
    if changed("pm-status.jsonl", &|| {
        gwt::pm_current::status_path(project_root)
    }) {
        events.push(UserEvent::PmStatusFileChanged {
            project_root: project_root.to_path_buf(),
        });
    }
    events
}

/// Issue #4406: Board refreshes run off the GUI event loop, one per project at
/// a time. Changes that land while one runs collapse into a single rerun, and
/// the scoped views travel with the refresh so each post applies incrementally.
#[derive(Default)]
struct BoardRefreshQueue {
    owners: HashMap<PathBuf, app_runtime::ProjectContext>,
    in_flight: HashSet<PathBuf>,
    rerun: HashSet<PathBuf>,
    views: HashMap<PathBuf, app_runtime::BoardScopedViews>,
}

impl BoardRefreshQueue {
    /// The views to start a refresh with, or `None` while one is already
    /// running for the project (it reruns once that finishes).
    fn begin(
        &mut self,
        context: &app_runtime::ProjectContext,
    ) -> Option<app_runtime::BoardScopedViews> {
        let project_root = &context.project_root;
        if self.owners.get(project_root) != Some(context) {
            self.in_flight.remove(project_root);
            self.rerun.remove(project_root);
            self.views.remove(project_root);
            self.owners.insert(project_root.clone(), context.clone());
        }
        if !self.in_flight.insert(project_root.to_path_buf()) {
            self.rerun.insert(project_root.to_path_buf());
            return None;
        }
        Some(self.views.remove(project_root).unwrap_or_default())
    }

    /// Record a finished refresh; `true` when a change arrived meanwhile.
    fn finish(
        &mut self,
        context: &app_runtime::ProjectContext,
        views: app_runtime::BoardScopedViews,
    ) -> bool {
        let project_root = &context.project_root;
        if self.owners.get(project_root) != Some(context) || !self.in_flight.remove(project_root) {
            return false;
        }
        self.views.insert(project_root.to_path_buf(), views);
        self.rerun.remove(project_root)
    }
}

/// Issue #8121: every agent hook rewrites a session file, and each rewrite asks
/// for a roster rebuild that scans the host's processes and runs git for every
/// live session. Unpaced, the rebuilds ran back to back for as long as any
/// agent was working. A first change still refreshes at once; later ones
/// collapse into a single refresh when the interval ends.
///
/// Any session file asks every open project. The later refreshes therefore run
/// at instants that all projects share, so that one read of the session records
/// and one look at the processes serve all of them.
const AGENT_ROSTER_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// The most intervals from one refresh to the next.
const AGENT_ROSTER_REFRESH_MAX_INTERVALS: u32 = 6;

#[derive(Debug, PartialEq, Eq)]
enum AgentRosterRefreshAdmission {
    Now,
    /// Ask again after this long; that request is admitted.
    Defer(std::time::Duration),
    /// A deferred request already covers this change.
    Covered,
}

#[derive(Default)]
struct AgentRosterRefreshPacer {
    /// The first refresh of any project: the intervals are counted from it.
    epoch: Option<std::time::Instant>,
    projects: HashMap<PathBuf, AgentRosterPace>,
}

#[derive(Default)]
struct AgentRosterPace {
    /// The interval of the last refresh, and the seats that were open then.
    refreshed: Option<(u128, std::collections::BTreeSet<String>)>,
    /// The interval that a deferred request waits for.
    deferred: Option<u128>,
    /// Intervals to leave between two refreshes, from what the last one cost.
    /// A project with tens of thousands of past Sessions takes a large part of
    /// a second each time, and only the open seats change meanwhile.
    pace: Option<std::num::NonZeroU32>,
}

impl AgentRosterRefreshPacer {
    fn admit(
        &mut self,
        project_root: &Path,
        seats: std::collections::BTreeSet<String>,
        now: std::time::Instant,
    ) -> AgentRosterRefreshAdmission {
        let since_epoch = now.saturating_duration_since(*self.epoch.get_or_insert(now));
        let interval = AGENT_ROSTER_REFRESH_INTERVAL.as_nanos();
        let current = since_epoch.as_nanos() / interval;
        let project = self.projects.entry(project_root.to_path_buf()).or_default();
        let due = project.refreshed.as_ref().map_or(current, |(last, open)| {
            // A seat that opened or closed is shown without the longer wait.
            let same_seats = *open == seats;
            let pace = project.pace.filter(|_| same_seats);
            last + u128::from(pace.map_or(1, std::num::NonZeroU32::get))
        });
        if current < due {
            if project.deferred.is_some_and(|deferred| deferred <= due) {
                return AgentRosterRefreshAdmission::Covered;
            }
            project.deferred = Some(due);
            let wait = due * interval - since_epoch.as_nanos();
            return AgentRosterRefreshAdmission::Defer(std::time::Duration::from_nanos(
                u64::try_from(wait).unwrap_or(u64::MAX),
            ));
        }
        project.deferred = None;
        project.refreshed = Some((current, seats));
        AgentRosterRefreshAdmission::Now
    }

    /// Let a refresh that took this long run for a three-hundredth of the time:
    /// a host with tens of thousands of past Sessions spent a third of its idle
    /// load on this one view. A seat that opens or closes doesn't wait for it.
    fn measured(&mut self, project_root: &Path, took: std::time::Duration) {
        if let Some(project) = self.projects.get_mut(project_root) {
            let share = (AGENT_ROSTER_REFRESH_INTERVAL / 300).as_nanos();
            let pace = took.as_nanos().div_ceil(share);
            project.pace = u32::try_from(pace)
                .unwrap_or(u32::MAX)
                .min(AGENT_ROSTER_REFRESH_MAX_INTERVALS)
                .try_into()
                .ok();
        }
    }
}

/// Issue #8121: only a project's own page shows its roster, but every open
/// project rebuilt one each interval. A project that no page shows is noted
/// here instead, and refreshes as soon as a page opens.
#[derive(Default)]
struct UnwatchedRosters(HashSet<PathBuf>);

impl UnwatchedRosters {
    /// Whether the refresh waits because no page shows the project.
    fn hold(&mut self, project_root: &Path, watched: bool) -> bool {
        !watched && {
            self.0.insert(project_root.to_path_buf());
            true
        }
    }

    /// The projects whose refresh is due now. `watched` answers `None` for a
    /// project that was closed.
    fn resume(&mut self, watched: impl Fn(&Path) -> Option<bool>) -> Vec<PathBuf> {
        let mut due = Vec::new();
        self.0.retain(|root| match watched(root) {
            Some(false) => true,
            Some(true) => {
                due.push(root.clone());
                false
            }
            None => false,
        });
        due
    }
}

/// Issue #8121: the event loop recomputed every project's agent aggregate,
/// tray snapshot and worker membership after each batch of events. That walks
/// every stored window, so a working agent's terminal output alone kept the
/// main thread busy. The first batch still refreshes at once; batches that
/// land inside the interval share one refresh when it ends.
const PROJECT_AGGREGATE_REFRESH_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(50);

/// The interval while agents only write to their terminals. What such output
/// changes in these views (a pane that turned out to wait for a limit) can wait
/// this long; an agent at work writes all the time, and the walk it caused
/// twenty times a second found nothing new.
const PROJECT_AGGREGATE_OUTPUT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Default)]
struct ProjectAggregateRefreshPacer {
    refreshed: Option<std::time::Instant>,
    deferred: Option<std::time::Instant>,
    /// Something came since the last refresh that is neither terminal output
    /// nor one more tool of an agent that runs anyway.
    moved: bool,
}

impl ProjectAggregateRefreshPacer {
    /// Take note of one event the loop is about to handle.
    fn observe(&mut self, event: &Event<'_, UserEvent>, app: Option<&AppRuntime>) {
        if let Event::UserEvent(event) = event {
            self.moved = self.moved
                || !(app_runtime::only_writes_to_a_terminal(event)
                    // Starts a look at the rosters, which answers with an event.
                    || matches!(event, UserEvent::AgentRostersChanged)
                    || app.is_some_and(|app| app.already_shown_as_running(event)));
        }
    }

    /// `true` when the caller refreshes now. `false` defers the refresh to the
    /// end of the interval; [`Self::bound_wait`] makes the loop wake up for it.
    fn admit(&mut self, now: std::time::Instant) -> bool {
        let interval = if self.moved {
            PROJECT_AGGREGATE_REFRESH_INTERVAL
        } else {
            PROJECT_AGGREGATE_OUTPUT_INTERVAL
        };
        match self.refreshed {
            Some(refreshed) if now.saturating_duration_since(refreshed) < interval => {
                self.deferred = Some(refreshed + interval);
                false
            }
            _ => {
                self.refreshed = Some(now);
                self.deferred = None;
                self.moved = false;
                true
            }
        }
    }

    /// Keep the loop from sleeping past an owed refresh.
    fn bound_wait(&self, control_flow: &mut ControlFlow) {
        let Some(deadline) = self.deferred else {
            return;
        };
        match *control_flow {
            ControlFlow::Wait => *control_flow = ControlFlow::WaitUntil(deadline),
            ControlFlow::WaitUntil(existing) if deadline < existing => {
                *control_flow = ControlFlow::WaitUntil(deadline)
            }
            _ => {}
        }
    }
}

/// Issue #4406: Active Work rebuilds run off the GUI event loop, one per
/// project at a time. Requests that land while one runs collapse into a single
/// rerun, so a burst of background scan completions costs one rebuild.
#[derive(Default)]
struct ActiveWorkRefreshQueue {
    in_flight: HashSet<PathBuf>,
    rerun: HashSet<PathBuf>,
}

impl ActiveWorkRefreshQueue {
    /// `true` when the caller owns the refresh; `false` while one is already
    /// running for the project (it reruns once that finishes).
    fn begin(&mut self, project_root: &Path) -> bool {
        if !self.in_flight.insert(project_root.to_path_buf()) {
            self.rerun.insert(project_root.to_path_buf());
            return false;
        }
        true
    }

    /// Record a finished refresh; `true` when a request arrived meanwhile.
    fn finish(&mut self, project_root: &Path) -> bool {
        self.in_flight.remove(project_root);
        self.rerun.remove(project_root)
    }
}

fn spawn_active_work_projection_refresh(
    handle: &tokio::runtime::Handle,
    proxy: &AppEventProxy,
    job: app_runtime::ActiveWorkProjectionJob,
) {
    let proxy = proxy.clone();
    let project_root = job.project_root.clone();
    let tab_id = job.tab_id.clone();
    let context = job.context.clone();
    drop(handle.spawn_blocking(move || {
        // A panic must still report back, or the project stays in flight and
        // its Workspace rail never refreshes again.
        let refreshed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app_runtime::run_active_work_projection_refresh(job)
        }))
        .unwrap_or(app_runtime::ActiveWorkProjectionRefreshed {
            context,
            tab_id,
            view: None,
            completed: false,
            load_error: None,
        });
        let _ = proxy.send_event(UserEvent::ActiveWorkProjectionRefreshed {
            project_root,
            refreshed: Box::new(refreshed),
        });
    }));
}

fn spawn_board_projection_refresh(
    handle: &tokio::runtime::Handle,
    proxy: &AppEventProxy,
    job: app_runtime::BoardProjectionRefreshJob,
    views: app_runtime::BoardScopedViews,
) {
    let proxy = proxy.clone();
    drop(handle.spawn_blocking(move || {
        let project_root = job.project_root.clone();
        let context = job.context.clone();
        // A panic must still report back, or the project stays in flight and
        // its Board never refreshes again.
        let (refreshed, views) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app_runtime::run_board_projection_refresh(job, views)
        }))
        .unwrap_or_else(|_| {
            (
                app_runtime::BoardProjectionRefreshed {
                    context,
                    ..Default::default()
                },
                Default::default(),
            )
        });
        let _ = proxy.send_event(UserEvent::BoardProjectionRefreshed {
            project_root,
            refreshed: Box::new(refreshed),
            views,
        });
    }));
}

/// Daemon broadcast subscriber registry — one [`DaemonSubscriber`]
/// per active project. Mirrors [`BoardProjectionWatcherRegistry`] but
/// listens for `DaemonFrame::Event { channel: "board" }` from a running
/// `gwtd` daemon instead of file system events. SPEC-2077 Phase H1
/// GREEN subscribe path: pushes `UserEvent::BoardProjectionChanged`
/// when another gwt instance posts a Board entry through the same
/// daemon scope.
///
/// When the daemon is not running, [`spawn_board_daemon_subscriber`]
/// returns `None` and the entry stays unfilled. The next time
/// [`Self::sync`] runs (after a project tab change) we retry the
/// resolve, so a daemon that comes up later is picked up automatically.
#[derive(Default)]
struct BoardDaemonSubscriberRegistry {
    owner_subscribers: HashMap<
        gwt_core::repo_hash::ProjectKey,
        (
            app_runtime::ProjectContext,
            gwt::daemon_subscriber::DaemonSubscriber,
        ),
    >,
    subscribers: HashMap<
        PathBuf,
        (
            app_runtime::ProjectContext,
            bool,
            gwt::daemon_subscriber::DaemonSubscriber,
        ),
    >,
}

impl BoardDaemonSubscriberRegistry {
    fn sync(&mut self, app: &AppRuntime, proxy: AppEventProxy) {
        let materializer_ready = app.scheduler_materializer_ready();
        let mut active_roots = HashSet::new();
        for tab in &app.tabs {
            let Some(context) = app.project_context(&tab.id) else {
                continue;
            };
            let project_root = tab.project_root.clone();
            let key = board_projection_watch_key(&project_root);
            active_roots.insert(key.clone());
            if self
                .subscribers
                .get(&key)
                .is_some_and(|(owner, ready, _)| owner != &context || *ready != materializer_ready)
            {
                self.subscribers.remove(&key);
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = self.subscribers.entry(key) {
                if let Some(subscriber) = spawn_board_daemon_subscriber(
                    context.clone(),
                    proxy.clone(),
                    materializer_ready,
                ) {
                    tracing::info!(project_root = %context.project_root.display(), materializer_ready,
                        "Issues subscriber role changed");
                    entry.insert((context, materializer_ready, subscriber));
                }
            }
        }
        self.subscribers
            .retain(|project_root, _| active_roots.contains(project_root));
        if app.daemon_supervisor.update_in_progress() {
            return;
        }
        let owner_contexts: HashMap<_, _> = app
            .project_states
            .values()
            .map(|state| state.context.clone())
            .filter(|context| app.project_context_is_current(context))
            .filter(|context| {
                app.tabs
                    .iter()
                    .any(|tab| tab.id == context.tab_id && !tab.migration_pending)
            })
            .map(|context| (context.project_key.clone(), context))
            .collect();
        self.owner_subscribers
            .retain(|key, (context, _)| owner_contexts.get(key) == Some(context));
        for (key, context) in owner_contexts {
            self.owner_subscribers.entry(key).or_insert_with(|| {
                app.ensure_runtime_daemon_for(&context.project_root);
                let subscriber = spawn_project_owner_subscriber(context.clone(), proxy.clone());
                (context, subscriber)
            });
        }
    }

    fn leave_quit_notes(&self) {
        for (_, subscriber) in self.owner_subscribers.values() {
            subscriber.leave_quit_note();
        }
    }

    fn request_quit(&self) {
        // Notify every project before joining any subscriber or synchronous
        // cleanup. One stalled project must not hide Quit from the others.
        for (_, subscriber) in self.owner_subscribers.values() {
            subscriber.request_quit();
        }
    }

    fn shutdown(&mut self) {
        self.owner_subscribers.clear();
        self.subscribers.clear();
    }
}

fn dispatch_startup_auto_resume_admission_prepared(
    app: &mut AppRuntime,
    prepared: app_runtime::StartupAutoResumeAdmissionPrepared,
    board_daemon_subscribers: &mut BoardDaemonSubscriberRegistry,
    proxy: AppEventProxy,
    dispatch: impl FnOnce(Vec<OutboundEvent>),
) {
    // Admission flips readiness; dispatch its events before promoting the subscriber.
    dispatch(app.startup_auto_resume_admission_prepared_events(prepared));
    board_daemon_subscribers.sync(app, proxy);
}

fn spawn_project_owner_subscriber(
    context: app_runtime::ProjectContext,
    proxy: AppEventProxy,
) -> gwt::daemon_subscriber::DaemonSubscriber {
    let project_key = context.project_key.to_string();
    let project_root = context.project_root.clone();
    let health_context = context.clone();
    let health_proxy = proxy.clone();
    gwt::daemon_subscriber::DaemonSubscriber::spawn_project_owner_with_resolver(
        project_key,
        move || {
            gwt::daemon_publisher::resolve_project_daemon_endpoint(&project_root)?
                .ok_or_else(|| "Project execution owner is not running".into())
        },
        move |connection_id, identity, health| {
            health_proxy.send(UserEvent::ProjectOwnerHealth {
                context: health_context.clone(),
                connection_id,
                identity,
                health,
            })
        },
        move |connection_id, identity, event| {
            proxy.send(UserEvent::ProjectOwnerEvent {
                context: context.clone(),
                connection_id,
                identity,
                event,
            })
        },
    )
}

fn spawn_board_daemon_subscriber(
    context: app_runtime::ProjectContext,
    proxy: AppEventProxy,
    materializer_ready: bool,
) -> Option<gwt::daemon_subscriber::DaemonSubscriber> {
    use gwt_core::daemon::{RuntimeScope, RuntimeTarget};

    let project_root = context.project_root.clone();

    // Validate that we *can* construct a `RuntimeScope` for this
    // project before spawning the thread. Failures here are
    // permanent (invalid path, etc) so there's no point retrying on
    // every reconnect attempt.
    if let Err(err) = RuntimeScope::from_project_root(&project_root, RuntimeTarget::Host) {
        tracing::debug!(
            project_root = %project_root.display(),
            error = %err,
            "daemon subscriber: scope resolution failed (subscriber not spawned)"
        );
        return None;
    }

    // Re-resolve the daemon endpoint on every connect attempt. This
    // is essential because (a) a daemon that wasn't running when the
    // tab opened may come up later, and (b) `gwtd daemon start` mints
    // a fresh `auth_token` on every restart — caching the original
    // endpoint would loop forever on handshake rejection.
    let resolver_project_root = project_root.clone();
    let resolver = move || -> Result<gwt_core::daemon::DaemonEndpoint, String> {
        gwt::daemon_publisher::resolve_project_daemon_endpoint(&resolver_project_root)?
            .ok_or_else(|| "daemon not running".to_string())
    };

    let proxy_for_callback = proxy;
    let on_event = move |channel: String, payload| {
        dispatch_daemon_project_event(
            &proxy_for_callback,
            &context,
            &channel,
            payload,
            std::process::id(),
        );
    };
    Some(if materializer_ready {
        gwt::daemon_subscriber::DaemonSubscriber::spawn_materializer_with_resolver(
            resolver,
            daemon_subscriber_channels(),
            on_event,
        )
    } else {
        gwt::daemon_subscriber::DaemonSubscriber::spawn_with_resolver(
            resolver,
            daemon_subscriber_channels(),
            on_event,
        )
    })
}

fn dispatch_daemon_project_event(
    proxy: &AppEventProxy,
    context: &app_runtime::ProjectContext,
    channel: &str,
    payload: serde_json::Value,
    current_pid: u32,
) {
    if let Some(event) =
        daemon_broadcast_user_event(channel, payload, &context.project_root, current_pid)
    {
        proxy.for_project(context.clone()).send(event);
    }
}

fn daemon_subscriber_channels() -> Vec<String> {
    vec![
        "board".to_string(),
        "workspace".to_string(),
        gwt::runtime_daemon_events::RUNTIME_OUTPUT_CHANNEL.to_string(),
        gwt::runtime_daemon_events::RUNTIME_STATUS_CHANNEL.to_string(),
        gwt::runtime_daemon_events::RUNTIME_HOOK_CHANNEL.to_string(),
        gwt::runtime_daemon_events::RUNTIME_APPROVAL_OVERLAY_CHANNEL.to_string(),
        gwt::runtime_daemon_events::SCHEDULER_CHANNEL.to_string(),
    ]
}

fn daemon_broadcast_user_event(
    channel: &str,
    payload: serde_json::Value,
    project_root: &Path,
    current_pid: u32,
) -> Option<UserEvent> {
    if channel == "board" {
        return Some(UserEvent::BoardProjectionChanged {
            project_root: project_root.to_path_buf(),
        });
    }
    if channel == "workspace" {
        return load_workspace_projection_user_event(project_root);
    }

    match gwt::runtime_daemon_events::decode_runtime_daemon_event(channel, payload, current_pid)? {
        gwt::runtime_daemon_events::RuntimeDaemonEvent::Output {
            id,
            data,
            preview_text,
        } => Some(UserEvent::DaemonRuntimeOutput {
            id,
            data,
            preview_text,
        }),
        gwt::runtime_daemon_events::RuntimeDaemonEvent::Status { id, status, detail } => {
            Some(UserEvent::DaemonRuntimeStatus { id, status, detail })
        }
        gwt::runtime_daemon_events::RuntimeDaemonEvent::Hook { event } => {
            Some(UserEvent::DaemonRuntimeHook(*event))
        }
        gwt::runtime_daemon_events::RuntimeDaemonEvent::ApprovalOverlay { id, waiting } => {
            Some(UserEvent::DaemonRuntimeApprovalOverlay { id, waiting })
        }
        gwt::runtime_daemon_events::RuntimeDaemonEvent::Scheduler { event } => {
            scheduler_daemon_user_event(event, project_root)
        }
    }
}

fn scheduler_daemon_user_event(
    mut event: serde_json::Value,
    project_root: &Path,
) -> Option<UserEvent> {
    let payload = event
        .as_object_mut()?
        .remove("payload")
        .unwrap_or(serde_json::Value::Null);
    match event.get("event")?.as_str()? {
        "status" => {
            let status: gwt::SchedulerStatusView = serde_json::from_value(payload).ok()?;
            Some(UserEvent::SchedulerDaemonStatus {
                project_root: project_root.to_path_buf(),
                status: Box::new(status),
            })
        }
        "status_unchanged" => Some(UserEvent::SchedulerDaemonUnchanged {
            project_root: project_root.to_path_buf(),
        }),
        "inbox" => {
            let items: Vec<gwt::SchedulerInboxItem> = serde_json::from_value(payload).ok()?;
            // SPEC-3431 T-093: routed through the runtime (not straight to a
            // broadcast) so the PM wake path observes daemon-driven activity.
            Some(UserEvent::SchedulerDaemonInbox {
                project_root: project_root.to_path_buf(),
                items,
            })
        }
        "toast" => {
            let toast = BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition_id: payload
                    .get("notification_transition_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                notification_transition: payload
                    .get("notification_transition")
                    .and_then(|value| serde_json::from_value(value.clone()).ok()),
                level: payload
                    .get("level")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("info")
                    .to_string(),
                message: payload
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                issue_number: payload
                    .get("issue_number")
                    .and_then(serde_json::Value::as_u64),
            };
            Some(UserEvent::Dispatch(vec![OutboundEvent::project(
                gwt_core::paths::resolve_project_scope(project_root).hash,
                toast,
            )
            .with_error_project_root(project_root)]))
        }
        "launch_request" => {
            let issue_number = payload.get("issue_number")?.as_u64()?;
            let linked_issue_kind = payload
                .get("linked_issue_kind")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or(gwt::LinkedIssueKind::Issue);
            let delivery_id = payload
                .get("delivery_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let launch_session_strategy = match payload.get("launch_session_strategy") {
                Some(value) => serde_json::from_value(value.clone()).ok()?,
                None => gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
            };
            Some(UserEvent::SchedulerLaunchRequest {
                project_root: project_root.to_path_buf(),
                issue_number,
                linked_issue_kind,
                delivery_id,
                launch_session_strategy,
                reservation_id: payload
                    .get("reservation_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            })
        }
        // Issue #4084 AC-2/AC-3: the daemon released an idle launch and asks
        // the GUI to close the pane it just unbound.
        "idle_pane_close" => {
            let window_id = payload.get("window_id")?.as_str()?.to_string();
            if window_id.is_empty() {
                return None;
            }
            Some(UserEvent::SchedulerIdlePaneClose {
                window_id,
                issue_number: payload
                    .get("issue_number")
                    .and_then(serde_json::Value::as_u64),
                idle_kind: payload
                    .get("idle_kind")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        }
        "review_dispatch" => {
            // SPEC #3200 Option A: the daemon asks the GUI to spawn an independent
            // review agent for a PR-ready autonomous issue.
            let dispatch: gwt::AutonomousReviewDispatch = serde_json::from_value(payload).ok()?;
            Some(UserEvent::SchedulerReviewDispatch {
                project_root: project_root.to_path_buf(),
                dispatch,
            })
        }
        _ => None,
    }
}

fn hub_frontend_event_allowed(event: &FrontendEvent) -> bool {
    matches!(
        event,
        FrontendEvent::RefreshOrphanDaemons
            | FrontendEvent::ReapOrphanDaemon { .. }
            | FrontendEvent::SetClosedProjectListed { .. }
            | FrontendEvent::LoadHomeConversation { .. }
            | FrontendEvent::HomePmSend { .. }
            | FrontendEvent::HomeMessageMove { .. }
            | FrontendEvent::HomeMessageCancel { .. }
            | FrontendEvent::LoadToday { .. }
            | FrontendEvent::StartOverallPm { .. }
            // gwt's settings, its updates and a report about gwt need no project.
            | FrontendEvent::LoadPmOverview { .. }
            | FrontendEvent::PmReview { .. }
            | FrontendEvent::StandingInstructions { .. }
            | FrontendEvent::NativeNotificationPermission { .. }
            | FrontendEvent::GetUpdateSettings
            | FrontendEvent::SetAutoApplyUpdates { .. }
            | FrontendEvent::SetUpdateHours { .. }
            | FrontendEvent::GetUpdateRestartImpact { .. }
            | FrontendEvent::ApplyUpdateWhenIdle
            | FrontendEvent::OpenReleaseNotes { .. }
            | FrontendEvent::BugReport { .. }
            | FrontendEvent::HomeAnswerDecision { .. }
            | FrontendEvent::HomeDeferDecision { .. }
            | FrontendEvent::HomeReopenDecision { .. }
            | FrontendEvent::GetFirstRunSetup { .. }
            | FrontendEvent::SaveFirstRunSetup { .. }
            | FrontendEvent::GetSetupChecks
            | FrontendEvent::SaveGitIdentity { .. }
            | FrontendEvent::InspectProject { .. }
            | FrontendEvent::PutUnderGit { .. }
            | FrontendEvent::StartFirstRunSetup { .. }
            | FrontendEvent::StartToolSignIn { .. }
            | FrontendEvent::StartGithubSignIn { .. }
            | FrontendEvent::GithubApps { .. }
            | FrontendEvent::FrontendReady
            | FrontendEvent::StartupFirstFrame { .. }
            | FrontendEvent::RefreshUsage
            | FrontendEvent::SetClaudeAccountUsageEnabled { .. }
            | FrontendEvent::OpenProjectDialog
            | FrontendEvent::SelectCloneProjectParent
            | FrontendEvent::GithubRepositorySearch { .. }
            | FrontendEvent::CloneProjectStart { .. }
            | FrontendEvent::ReopenRecentProject { .. }
            | FrontendEvent::GetProjectExecutionStatus { .. }
            | FrontendEvent::SetProjectAutonomy {
                project_key: Some(_),
                ..
            }
            | FrontendEvent::PreviewCloseProject { .. }
            | FrontendEvent::ConfirmCloseProject { .. }
            | FrontendEvent::CancelCloseProject { .. }
            | FrontendEvent::SaveUiTrace { .. }
            | FrontendEvent::GetSystemSettings
            | FrontendEvent::UpdateSystemSettings { .. }
            | FrontendEvent::GetMachineSettings
            | FrontendEvent::LookAtProjectsFolder { .. }
            | FrontendEvent::FindProjectFolders
            | FrontendEvent::DeveloperMode { .. }
            | FrontendEvent::UpdateMachineSettings { .. }
            | FrontendEvent::GetNotificationSettings
            | FrontendEvent::MarkNotices { .. }
            | FrontendEvent::UpdateNotificationSettings { .. }
            | FrontendEvent::GetAutostartStatus
            | FrontendEvent::UpdateAutostart { .. }
            | FrontendEvent::GetBoardAuthStatus
            | FrontendEvent::BoardProviderSignIn { .. }
            | FrontendEvent::BoardProviderSignOut { .. }
            | FrontendEvent::UpdateBoardProviderConfig { .. }
            | FrontendEvent::UpdateBoardOauthPort { .. }
            | FrontendEvent::UpdateBoardDiscussions { .. }
            | FrontendEvent::ListCustomAgents
            | FrontendEvent::ListSupportedAgents
            | FrontendEvent::MaintainSupportedAgent { .. }
            | FrontendEvent::ListAgentVersions { .. }
            | FrontendEvent::KeepAgentVersion { .. }
            | FrontendEvent::UseOfficialAgent { .. }
            | FrontendEvent::SetAgentAutoUpdate { .. }
            | FrontendEvent::ListCustomAgentPresets
            | FrontendEvent::AddCustomAgentFromPreset { .. }
            | FrontendEvent::UpdateCustomAgent { .. }
            | FrontendEvent::DeleteCustomAgent { .. }
            | FrontendEvent::TestBackendConnection { .. }
            // The execution environments belong to this machine, not a project.
            | FrontendEvent::GetExecutionEnvironments
            | FrontendEvent::AddPoolAccount { .. }
            | FrontendEvent::SignInPoolAccount { .. }
            | FrontendEvent::SaveCopilotAccount { .. }
            | FrontendEvent::SaveApiKeyAccount { .. }
            | FrontendEvent::ModelServer { .. }
            | FrontendEvent::MovePoolAccount { .. }
            | FrontendEvent::UsePoolAccount { .. }
            | FrontendEvent::SetAccountOrder { .. }
            | FrontendEvent::SetAccountUsed { .. }
            | FrontendEvent::RenamePoolAccount { .. }
            | FrontendEvent::DeletePoolAccount { .. }
            | FrontendEvent::ResumeNextPoolAccount { .. }
            | FrontendEvent::PoolAccountLoginInput { .. }
            | FrontendEvent::ClosePoolAccountLogin { .. }
            | FrontendEvent::AddExecutionEnvironment { .. }
            | FrontendEvent::UpdateExecutionEnvironment { .. }
            | FrontendEvent::DeleteExecutionEnvironment { .. }
            | FrontendEvent::SetPmExecutionEnvironments { .. }
            | FrontendEvent::ListAgentBackends { .. }
            | FrontendEvent::AddAgentBackend { .. }
            | FrontendEvent::UpdateAgentBackend { .. }
            | FrontendEvent::DeleteAgentBackend { .. }
            | FrontendEvent::TestAgentBackendConnection { .. }
            | FrontendEvent::ApplyUpdate
            | FrontendEvent::CheckForUpdates
            | FrontendEvent::ApplyUpdateStart
            | FrontendEvent::CancelUpdateDownload { .. }
            | FrontendEvent::ApplyUpdateLater
            | FrontendEvent::ApplyUpdateRestartNow
            | FrontendEvent::CancelUpdateAutoApply
            | FrontendEvent::OpenUpdateLog { .. }
            // gwt's own log, where an update that failed is recorded. The log of
            // a project is read on its page only.
            | FrontendEvent::LoadLogs { scope: gwt::LogScopeSelection::Global, .. }
            | FrontendEvent::ExportLogs { scope: gwt::LogScopeSelection::Global, .. }
            | FrontendEvent::ApplyUpdateToVersion { .. }
            | FrontendEvent::OpenServerUrl { .. }
    )
}

/// A task that was added while its page went away still goes into the line the
/// person asked for. Only gwt itself sends such a request for a project, after
/// it took the page's own; a page that left can ask for nothing more.
fn accepted_request_scope(
    event: &FrontendEvent,
    project: Option<&app_runtime::ProjectContext>,
) -> Option<app_runtime::ClientScope> {
    matches!(event, FrontendEvent::SchedulerQueuePush { .. })
        .then(|| project.map(|it| app_runtime::ClientScope::Project(it.project_key.clone())))
        .flatten()
}

fn browser_project_input_allowed(
    scope: Option<&app_runtime::ClientScope>,
    owner: Option<&gwt_core::repo_hash::ProjectKey>,
) -> bool {
    matches!((scope, owner), (Some(app_runtime::ClientScope::Project(project)), Some(owner)) if project == owner)
}

#[cfg_attr(
    windows,
    allow(
        dead_code,
        reason = "daemon-fed events are constructed by Unix subscribers"
    )
)]
#[derive(Debug, Clone)]
enum UserEvent {
    MobileControl(
        embedded_server::MobileControl,
        tokio::sync::mpsc::Sender<embedded_server::MobileControlReply>,
    ),
    MobileInput(Arc<gwt::mobile_connection::MobileInputRequest>),
    MobileResync(gwt::mobile_transport::MobileResync),
    MobileProject(gwt::mobile_project::MobileProjectRequest),
    /// The person answered this PC's own window for one waiting phone.
    MobilePhoneAnswer(String, Result<bool, String>),
    /// Turn phone connections on again that were on when gwt ended.
    MobileResume {
        is_start: bool,
    },
    MobilePanel(
        gwt::mobile_host::panel::PanelAction,
        tokio::sync::mpsc::Sender<Result<gwt::mobile_host::panel::PanelView, String>>,
    ),
    RemoteOwnerLaunchComplete(Box<app_runtime::RemoteOwnerLaunchComplete>),
    LaunchPermissionChecked(Box<app_runtime::LaunchPermissionChecked>),
    RemoteOwnerInventoryComplete(Box<app_runtime::RemoteOwnerInventoryComplete>),
    RemoteRuntimeCommandComplete(Box<app_runtime::RemoteRuntimeCommandCompletion>),
    ProjectOwnerSnapshot(Box<app_runtime::RemoteOwnerSnapshotCompletion>),
    OrphanDaemonsObserved {
        client_id: ClientId,
        generation: String,
        result: Result<(), String>,
    },
    ProjectOwnerHealth {
        context: app_runtime::ProjectContext,
        connection_id: u64,
        identity: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
        health: gwt::protocol::ProjectOwnerHealthView,
    },
    ProjectOwnerEvent {
        context: app_runtime::ProjectContext,
        connection_id: u64,
        identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
        event: gwt::project_runtime::events::OwnerEvent,
    },
    SupportedAgentCatalogReady {
        client_id: ClientId,
        generation: u64,
        event: BackendEvent,
    },
    /// The tools that the startup update replaces.
    AgentUpdateTargets(Vec<String>),
    SupportedAgentMaintenanceComplete(
        Box<app_runtime::agent_maintenance::AgentMaintenanceCompletion>,
    ),
    SchedulerLaunchDeliveryAcknowledged(Box<app_runtime::SchedulerLaunchDeliveryAcknowledged>),
    DrainAppEvents,
    TransientBrowserEnded {
        generation: u64,
    },
    StartupReady,
    StartupStopped,
    ProjectIndexRefreshRequested {
        project_key: gwt_core::repo_hash::ProjectKey,
        project_root: PathBuf,
    },
    ProjectCompletion {
        context: app_runtime::ProjectContext,
        event: Box<UserEvent>,
    },
    Frontend {
        client_id: ClientId,
        // Snapshot the immutable registration for queue coalescing only.
        // Dispatch still rechecks the live connection and window ownership.
        client_scope: Option<app_runtime::ClientScope>,
        event: FrontendEvent,
        received_at: std::time::Instant,
    },
    /// Internal request from the capability-authenticated pane bridge. The
    /// server-side principal is the only project/Session routing authority.
    AgentFrontend {
        client_id: ClientId,
        grant: AgentCapabilityGrant,
        request: AgentFrontendRequest,
    },
    LogEntry {
        entry: gwt_core::logging::LogEvent,
    },
    /// Issue #3616: one account-level usage snapshot from the provider-usage
    /// poller, delivered into the event loop rather than only to clients.
    ///
    /// It carries two things the quota classifier needs: corroboration that an
    /// account really is exhausted, and a periodic tick. The tick matters
    /// because a quota-blocked pane emits no further output, so the output path
    /// alone would never reach a pending candidate's settle deadline.
    ProviderUsageSnapshot {
        accounts: Vec<gwt_core::usage::ProviderUsage>,
    },
    #[cfg(test)]
    RuntimeOutput {
        id: String,
        incarnation: u64,
        data: Vec<u8>,
        /// Pane stream position after this chunk was parsed (Issue #4095).
        seq: u64,
        screen: Option<String>,
    },
    /// Issue #3932: deliver or retry retained Agent idle edges without a tick.
    PmAgentIdleWake {
        context: app_runtime::ProjectContext,
    },
    RuntimeApprovalSettle {
        id: String,
        token: u64,
    },
    DaemonRuntimeOutput {
        id: String,
        data: Vec<u8>,
        preview_text: Option<String>,
    },
    #[cfg(test)]
    RuntimeStatus {
        id: String,
        incarnation: u64,
        status: WindowProcessStatus,
        detail: Option<String>,
        exit_confirmed: bool,
    },
    DaemonRuntimeStatus {
        id: String,
        status: WindowProcessStatus,
        detail: Option<String>,
    },
    BoardProjectionChanged {
        project_root: PathBuf,
    },
    /// Issue #4406: a Board refresh finished off the GUI event loop.
    BoardProjectionRefreshed {
        project_root: PathBuf,
        refreshed: Box<app_runtime::BoardProjectionRefreshed>,
        views: app_runtime::BoardScopedViews,
    },
    /// Issue #4406 AC-3/AC-4: something a Workspace row shows changed, so the
    /// project's Active Work projection needs rebuilding. The rebuild reads the
    /// home works.json, every session ledger TOML and one execution diagnosis
    /// per row, so it runs off the GUI event loop.
    ActiveWorkProjectionChanged {
        project_root: PathBuf,
    },
    /// Issue #8121: the PM status file changed. The PM's own notification
    /// reports the same write, so only the first of the two rebuilds.
    PmStatusFileChanged {
        project_root: PathBuf,
    },
    AgentRosterChanged {
        project_root: PathBuf,
    },
    /// The records that every project's roster is made from changed.
    AgentRostersChanged,
    AgentRosterRefreshed {
        context: app_runtime::ProjectContext,
        foreground: Arc<()>,
        event: Box<BackendEvent>,
        /// How long building it took.
        took: std::time::Duration,
    },
    /// Issue #4406: an Active Work rebuild finished off the GUI event loop.
    ActiveWorkProjectionRefreshed {
        project_root: PathBuf,
        refreshed: Box<app_runtime::ActiveWorkProjectionRefreshed>,
    },
    /// SPEC-2359 W-15 (FR-386): result of the background merged-branch scan.
    /// The runtime caches the set and rebroadcasts the Workspace projection
    /// so rows can show the "safe to delete" badge.
    WorkMergeStatus {
        project_root: PathBuf,
        merged_branches: std::collections::HashMap<String, gwt_core::timestamp::UtcTimestamp>,
        cleanup_ready_branches: std::collections::HashMap<String, String>,
        dirty_branches: std::collections::HashSet<String>,
        live_process_branches: std::collections::HashSet<String>,
        /// Issue #3611: every short branch name the scan's single
        /// `for-each-ref` found. The Workspace projection answers Session
        /// resumability from this set instead of spawning Git per Session on
        /// the event loop. `None` when the snapshot failed — the previous
        /// answer then stands instead of "every branch is gone".
        known_branch_refs: Option<std::collections::HashSet<String>>,
    },
    /// SPEC-3075: result of the background tip-commit-subject scan. The runtime
    /// caches the `branch -> subject` map and rebroadcasts the Workspace
    /// projection so historical rows show "what work was running".
    WorkTipSubjects {
        project_root: PathBuf,
        tip_subjects: std::collections::HashMap<String, String>,
    },
    /// SPEC-3075: result of the background `gh pr list` scan. The runtime caches
    /// the `branch -> PR title` map and rebroadcasts the Workspace projection so
    /// rows show the PR title (the human-written purpose) as the top-priority
    /// "what work was running" summary.
    WorkPrTitles {
        project_root: PathBuf,
        pr_titles: std::collections::HashMap<String, String>,
    },
    /// SPEC-3075 FR-006: result of the background AI summary polish. The runtime
    /// caches the `branch -> AI summary` map and rebroadcasts the Workspace
    /// projection so noisy commit-subject rows show a clean human purpose.
    WorkAiSummaries {
        project_root: PathBuf,
        ai_summaries: std::collections::HashMap<String, String>,
    },
    /// SPEC-2359 W-16 (FR-387): a background work-events ingest finished.
    /// The ingest worker runs worktree reconcile AFTER intake (so branches
    /// already recorded elsewhere are not redundantly backfilled), then the
    /// handler commits only prepared branch state and schedules a projection
    /// refresh when anything was applied.
    WorkEventsIngested {
        project_root: PathBuf,
        changed: bool,
        /// Issue #3777 AC-3: the branch set the ingest worker already
        /// reconciled (Issue #4378 AC-1's listing is consumed there), so the
        /// tao callback only commits it.
        local_branches: Option<std::collections::HashSet<String>>,
    },
    /// Issue #4378 AC-2: the startup generation reaper finished on the
    /// blocking worker; Issues launch deliveries held meanwhile replay.
    StartupGenerationReaperCompleted,
    WorkspaceProjectionChanged {
        project_root: PathBuf,
    },
    ActiveWorkProjectionPrepared(Box<ActiveWorkProjectionPrepared>),
    ProjectDispatch {
        context: app_runtime::ProjectContext,
        events: Vec<OutboundEvent>,
    },
    PmRepairPrepared {
        context: app_runtime::ProjectContext,
        client_id: ClientId,
        event: BackendEvent,
    },
    AgentRosterDispatchPrepared {
        context: app_runtime::ProjectContext,
        pm_status_epoch: Option<(app_runtime::ProjectContext, u64)>,
        events: Vec<OutboundEvent>,
    },
    PreparedActiveWorkDispatch {
        context: app_runtime::ProjectContext,
        tab_id: String,
        target: DispatchTarget,
        payload: Arc<str>,
    },
    WorkspaceProjectionLoaded {
        project_root: PathBuf,
        projection: Option<Box<gwt_core::workspace_projection::WorkspaceProjection>>,
    },
    WorkspaceProjectionPatchPrepared(Box<app_runtime::WorkspaceProjectionPatchPrepared>),
    WorkspaceProjectionPatchFailed {
        context: app_runtime::ProjectContext,
        revision: u64,
    },
    WorkspaceStateRestoreFailed {
        project_root: PathBuf,
        cause: String,
    },
    WorkspaceStateLoadFailed {
        project_root: PathBuf,
        error: gwt_core::WorkspaceStateLoadError,
    },
    WindowCloseFinalized {
        window_id: String,
        project_root: Option<PathBuf>,
        closing_session_id: Option<String>,
        pm_close: bool,
        pm_deregistered: bool,
        pm_status: Option<BackendEvent>,
        monitor_result: WindowCloseMonitorResult,
    },
    RuntimeHook(gwt::RuntimeHookEvent),
    AuthenticatedRuntimeHook {
        grant: gwt::agent_capability::AgentCapabilityGrant,
        event: gwt::RuntimeHookEvent,
    },
    DaemonRuntimeHook(gwt::RuntimeHookEvent),
    DaemonRuntimeApprovalOverlay {
        id: String,
        waiting: bool,
    },
    SchedulerLaunchPrepared(Box<app_runtime::SchedulerLaunchPrepared>),
    /// Issue #5379: startup restore admission verdicts from the blocking worker.
    StartupAutoResumeAdmissionPrepared(Box<app_runtime::StartupAutoResumeAdmissionPrepared>),
    /// Issue #7702: continue GUI work that yielded so queued terminal input
    /// can run on the next turn.
    GuiSliceContinue,
    SchedulerPreflightRejected(Box<app_runtime::SchedulerPreflightRejected>),
    SchedulerLaunchFactsPrefetched(Box<app_runtime::SchedulerLaunchFactsPrefetched>),
    SchedulerLaunchRequest {
        project_root: PathBuf,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
        delivery_id: Option<String>,
        launch_session_strategy: gwt::SchedulerLaunchSessionStrategy,
        reservation_id: Option<String>,
    },
    SchedulerCapacityChanged {
        context: app_runtime::ProjectContext,
        revision: (u64, u64),
        update: gwt::agent_capacity::CapacityUpdate,
    },
    /// The daemon's periodic observation when its status says nothing new.
    SchedulerDaemonUnchanged {
        project_root: PathBuf,
    },
    SchedulerDaemonStatus {
        project_root: PathBuf,
        status: Box<gwt::SchedulerStatusView>,
    },
    SchedulerListPrepared(Box<app_runtime::PreparedSchedulerList>),
    SchedulerLaneControlPrepared(Box<app_runtime::PreparedSchedulerLaneControl>),
    ProjectForceStopComplete {
        project_root: PathBuf,
        client_id: ClientId,
        revision: app_runtime::ProjectForceStopRevision,
        error: Option<String>,
        status: Option<Box<gwt::SchedulerStatusView>>,
    },
    TaskStopComplete(Box<app_runtime::TaskStopCompletion>),
    SchedulerProfilesSaved(Box<app_runtime::SchedulerProfilesSaveCompletion>),
    /// SPEC-3431 T-093 (FR-012): a daemon inbox frame routed through the
    /// runtime so the PM wake path sees it before the broadcast.
    SchedulerDaemonInbox {
        project_root: PathBuf,
        items: Vec<gwt::SchedulerInboxItem>,
    },
    /// Issue #3505 / SPEC-3431 FR-108(b): the GUI-owned scheduled monitor
    /// tick — drives local scans and the PM periodic wake.
    SchedulerScheduledTick,
    /// Existing claims have deadlines independent of candidate scans.
    SchedulerClaimRenewalTick,
    /// Issue #3633: keep a runtime daemon alive for every enabled project.
    ///
    /// Separate from the scan tick because the two cadences answer different
    /// questions. The scan cadence is a user-tunable poll interval (300s by
    /// default); daemon supervision is a liveness check that must not inherit
    /// it, or a crashed daemon would leave the control lane dead for minutes.
    RuntimeDaemonEnsureTick,
    /// Issue #3927 (SPEC #3340 FR-045): observer tick for runtime-owned
    /// terminal convergence of Issue-linked Agent windows. Its own short
    /// cadence: the scan poll interval (minutes) is far coarser than the
    /// 60-second close grace it has to honour.
    TerminalConvergenceTick,
    /// Typed observations from the terminal convergence worker. Grace is
    /// read from Agent settings off-thread and carried with them.
    TerminalConvergenceObserved {
        grace: std::time::Duration,
        observations: Vec<app_runtime::terminal_convergence::TerminalWindowObservation>,
    },
    UpdateDrainObserved {
        now: gwt_core::timestamp::UtcTimestamp,
        observations: Vec<app_runtime::UpdateDrainObservation>,
    },
    SchedulerScheduledScanComplete {
        project_root: PathBuf,
        prefs_path: PathBuf,
        now: String,
        outcome: Result<ScheduledSchedulerScanOutcome, String>,
        /// Materialized worker failures from vanished-window exact release.
        /// Tao turns these strings into toasts without entering prefs or
        /// daemon I/O.
        vanished_window_failures: Vec<String>,
    },
    /// Completion of an off-event-loop physical answer submit to an exact
    /// live pane. Durable delivery acknowledgment begins only on this event.
    SchedulerAnswerDeliveryComplete(app_runtime::SchedulerAnswerDelivery),
    PmWakeDeliveryComplete(app_runtime::pm::PmWakeDelivery),
    SchedulerScheduledScanPrepared(Box<app_runtime::PreparedScheduledSchedulerScan>),
    /// Issue #4084 AC-2/AC-3: close the pane of an idle agent window whose
    /// Issues launch the daemon already released (daemon → GUI).
    SchedulerIdlePaneClose {
        window_id: String,
        issue_number: Option<u64>,
        idle_kind: String,
    },
    /// SPEC #3200 Option A: spawn an independent review agent for a PR-ready
    /// autonomous issue (daemon → GUI).
    SchedulerReviewDispatch {
        project_root: PathBuf,
        dispatch: gwt::AutonomousReviewDispatch,
    },
    #[cfg(test)]
    LaunchProgress {
        window_id: String,
        message: String,
    },
    /// SPEC-2359 W-17 (FR-396): a client's queue dropped streamed output for
    /// these panes under pressure; re-send fresh snapshots to that client so
    /// its terminal display self-heals.
    ClientPaneSnapshotRepair {
        client_id: ClientId,
        pane_ids: Vec<String>,
    },
    /// SPEC-2014 FR-139 — raw docker launch preparation output bytes that
    /// should be appended to the launching agent window's terminal.
    #[cfg(test)]
    LaunchTerminalOutput {
        window_id: String,
        data: Vec<u8>,
    },
    HomeAttachmentsReady {
        operation: Box<app_runtime::AttachmentOperation>,
        request_id: u64,
        prompt: String,
    },
    AttachmentPromptReady {
        operation: Box<app_runtime::AttachmentOperation>,
        prompt: String,
    },
    LaunchWizardRuntimeResolved {
        wizard_id: String,
        result: Box<Result<gwt::LaunchWizardHydration, String>>,
    },
    LaunchWizardAgentUpdated {
        wizard_id: String,
        result: Box<Result<gwt::AgentOption, String>>,
    },
    LaunchWizardLaunchMaterializationRequested {
        wizard_id: String,
        client_id: Option<ClientId>,
        config: Box<gwt::LaunchWizardLaunchRequest>,
    },
    ProjectIndexStatus {
        project_root: String,
        status: Box<gwt::ProjectIndexStatusView>,
    },
    #[cfg(test)]
    LaunchComplete {
        window_id: String,
        window_generation: Option<u64>,
        result: Box<AgentLaunchResult>,
    },
    /// Issue #4375: one PM worktree preparation finished on a blocking worker.
    /// The Git work it covers (`git worktree add`, `git fetch`) used to run
    /// inside the canvas-ready restore drain and held the GUI event loop for
    /// seconds on a repository with many worktrees; the spawn it gates resumes
    /// from this event instead.
    PmWorktreePrepared {
        continuation: Box<crate::app_runtime::pm::PmWorktreeContinuation>,
        result: Result<PathBuf, String>,
    },
    IssueLaunchWizardPrepared(IssueLaunchWizardPrepared),
    ProjectNavigationPrepared(Box<ProjectNavigationPrepared>),
    ProjectPickerFinished {
        client_id: String,
        request_id: u64,
        worker_finished: bool,
        result: Result<Option<PathBuf>, String>,
    },
    /// Issue #4538: Recent path → ProjectKey resolution for `/p/<hash>`.
    RecentProjectKeysResolved(app_runtime::RecentProjectKeysResolved),
    /// Issue #4538 AC-4: authenticated `gwt open <path>` control request.
    ControlProjectOpen {
        path: PathBuf,
        reply: app_runtime::ProjectOpenReply,
    },
    ControlPaneLayoutPlace {
        request: gwt::project_open_control::PaneLayoutPlaceRequest,
        reply: tokio::sync::mpsc::Sender<bool>,
    },
    ProjectObservationInvalidationCompleted(
        Box<app_runtime::project_execution_policy::ProjectObservationInvalidationCompleted>,
    ),
    BrowserDisconnected {
        client_id: String,
    },
    PoolAccountLoginPrepared {
        client_id: String,
        login_id: String,
        project_root: Option<PathBuf>,
        result: Result<gwt::execution_environments::Account, String>,
    },
    PoolAccountLoginEnded {
        client_id: String,
        login_id: String,
    },
    ProjectExecutionChoiceCompleted(
        Box<app_runtime::project_execution_policy::ProjectExecutionChoiceCompleted>,
    ),
    Dispatch(Vec<OutboundEvent>),
    PmConversationLoaded {
        client_id: ClientId,
        window_id: String,
        session_id: String,
        snapshot: gwt::pm_conversation::PmConversationSnapshot,
    },
    PmReportsLoaded {
        client_id: ClientId,
        window_id: String,
        session_id: String,
        request_id: u64,
        version: Option<gwt::protocol::PmReportsVersion>,
        snapshot: bool,
        current: Option<Box<gwt::pm_current::PmCurrentSnapshot>>,
        error: Option<String>,
        current_error: Option<String>,
        decisions: Option<gwt_core::decision_queue::QueueSnapshot>,
    },
    /// The person answered Claude Code's notice for an account.
    BypassNoticeAnswered,
    /// The overall PM's switch and what waits for any PM (#8152).
    OverallPmObserved(app_runtime::overall_pm::OverallPmObservation),
    /// The decisions that wait for the person, for the menu bar.
    WaitingDecisionsCounted {
        scan: u64,
        waiting: gwt::cli::tray::menu::WaitingDecisions,
        tasks: std::collections::BTreeMap<PathBuf, gwt::task_state::TaskNotes>,
    },
    /// When agents at rest worked last: the Session and the time, by their
    /// combined window ids.
    AgentRestsRead(HashMap<String, (String, u64)>),
    /// What the projects built so far, where that changed.
    TownsRead(gwt::work_results::town::Towns),
    /// A worker took one delivery out of the queue for its PM's pane.
    PmDeliveryClaimed(Box<app_runtime::overall_pm::ClaimedPmDelivery>),
    /// Issue #7742: answers recorded in the decision queue that still have to
    /// reach their waiting sessions.
    DecisionAnswersPending {
        project_root: PathBuf,
        deliveries: Vec<gwt_core::decision_queue::PendingDelivery>,
    },
    /// The user agreed to the first order of a project, in a question that
    /// said that the work starts with the answer (first-run-setup FR-051).
    FirstOrderAgreed {
        project_root: PathBuf,
        /// Why the project does not start after all.
        not_started: Option<String>,
    },
    AgentBackendConnectionProbeComplete {
        client_id: ClientId,
        agent: gwt_agent::BuiltinAgentId,
        generation: u64,
        event: BackendEvent,
    },
    /// #2995: a disk-fresh session set loaded off-thread by the branch load.
    /// Applied to the Launch Wizard cache on the main thread so branch Resume
    /// availability/resolution stay fresh without main-thread disk I/O.
    RefreshLaunchWizardSessions(Vec<gwt_agent::Session>),
    /// SPEC-2359 US-83 / FR-444: deliver the "open existing branch" picker
    /// candidates computed off the UI thread (after `fetch_origin`) into the
    /// live Launch Wizard identified by `wizard_id`.
    RefreshLaunchWizardBranchCandidates {
        wizard_id: String,
        candidates: Vec<String>,
    },
    UpdateAvailable(gwt_core::update::UpdateState),
    /// The release that was announced is still the newest. It is not announced
    /// again, but automatic updates may be able to begin only now.
    UpdateFoundAgain,
    ManualUpdateChecked {
        result: gwt_core::update::UpdateState,
        previous_failure: Option<gwt_core::update::UpdateApplyResult>,
    },
    ApplyUpdate {
        state: gwt_core::update::UpdateState,
        client_id: ClientId,
    },
    /// SPEC-2041 Phase 19 (FR-052/056): begin downloading the prepared payload
    /// without exiting the parent process. The dispatcher publishes the
    /// completed download only while its request is still active.
    ApplyUpdateStart {
        state: gwt_core::update::UpdateState,
        client_id: ClientId,
    },
    UpdateVersionResolved {
        client_id: ClientId,
        version: String,
        request: Arc<()>,
        result: Result<gwt_core::update::UpdateState, String>,
    },
    CancelUpdateDownload {
        version: Option<String>,
    },
    /// Download again after a failed automatic download, once `wait` is over.
    RetryAutomaticUpdate {
        retry: update_front_door::AutomaticDownloadRetry,
        wait: std::time::Duration,
    },
    UpdateDownloadProgress(OutboundEvent),
    UpdateDownloadFinished(Result<update_front_door::PreparedUpdate, String>),
    /// SPEC-2041 Phase 19 (FR-058): user pressed Restart now. Resolve the
    /// prepared payload (persisted manifest, or download + persist) on a
    /// worker thread, then route through `ApplyUpdateGraceful`.
    ApplyUpdateRestartNow {
        state: gwt_core::update::UpdateState,
        client_id: ClientId,
    },
    /// Payload resolution failed; release apply admission before reporting it.
    UpdateApplyResolutionFailed(OutboundEvent),
    /// Admit a staged update, then prepare daemon retirement and commit on a worker.
    ApplyUpdateGraceful {
        manifest: gwt_core::update::PendingUpdateManifest,
        client_id: ClientId,
    },
    UpdateApplyFinished {
        version: String,
        client_id: ClientId,
        result: Result<String, String>,
    },
    /// Issue #3906 AC-2 / #4076 AC-2: the update drain tick found the host
    /// quiescent for two ticks and the cancel grace elapsed. The persisted
    /// manifest for `version` is committed through `ApplyUpdateGraceful`;
    /// the automatic path never touches `ApplyUpdateRestartNow`.
    ApplyUpdateDrained {
        version: String,
        automatic: bool,
    },
    /// SPEC-1934 FR-029: progress tick from
    /// `gwt::migration::execute_migration`. Re-broadcast as
    /// [`gwt::BackendEvent::MigrationProgress`].
    MigrationProgress {
        context: app_runtime::ProjectContext,
        phase: gwt_core::migration::MigrationPhase,
        percent: u8,
    },
    /// SPEC-1934 US-6.9: migration finished successfully. Triggers a model
    /// reset on the project tab and a [`gwt::BackendEvent::MigrationDone`]
    /// broadcast.
    MigrationDone {
        context: app_runtime::ProjectContext,
        branch_worktree_path: PathBuf,
    },
    /// The project's record is usable again. `folder` holds the repository the
    /// person chose, when the record names one.
    ProjectRecordRepaired {
        context: app_runtime::ProjectContext,
        folder: Option<PathBuf>,
    },
    /// SPEC-1934 US-6.6: migration failed; recovery state mirrors the
    /// rollback verdict the executor produced.
    MigrationError {
        context: app_runtime::ProjectContext,
        phase: gwt_core::migration::MigrationPhase,
        message: String,
        recovery: gwt_core::migration::RecoveryState,
    },
    CloneProjectProgress {
        client_id: String,
        message: String,
    },
    CloneProjectDone {
        client_id: String,
        workspace_home: PathBuf,
    },
    CloneProjectError {
        client_id: String,
        message: String,
        existing_project_key: Option<String>,
    },
    /// Graceful GUI shutdown (tray Quit, SIGINT/SIGTERM, the migration
    /// modal's Quit, or an update apply). `reason` names who asked for logs
    /// and the exit backstop; every variant runs the same cleanup path.
    QuitApp {
        reason: GuiShutdownReason,
    },
    /// SPEC #2920 Phase 4: cross-platform muda/tray-icon menu event.
    /// Was macOS-only when the legacy native menubar produced it, but
    /// the new tray menu fires it on every host OS, so the cfg gate is
    /// gone too.
    MenuEvent(tray_icon::menu::MenuEvent),
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    // A detached completion has no pending owner operation or physical resource.
    fn discard_late_owner_completion(
        runtime: &mut AppRuntime,
        window_id: String,
    ) -> Vec<OutboundEvent> {
        runtime.handle_remote_owner_launch_complete(crate::app_runtime::RemoteOwnerLaunchComplete {
            context: runtime.project_context("tab-1").unwrap(),
            window_id,
            generation: 0,
            owner_pane_id: "unbound-completion".into(),
            operation_id: "stale-operation".into(),
            client_cell: Arc::new(Mutex::new(None)),
            cancel_ack: Arc::new(tokio::sync::Mutex::new(
                crate::app_runtime::RemoteLaunchCancellation::acknowledged_for_test(),
            )),
            restore_refusal: None,
            restore_feedback: None,
            result: Err("launch failed before owner admission".into()),
        })
    }

    include!("project_refresh_generation_tests.rs");

    #[test]
    fn startup_delivery_uses_one_pending_queue_after_bootstrap() {
        let source = include_str!("main.rs");
        let ready_dispatch = source
            .rsplit_once("// Park work until bootstrap finishes")
            .expect("startup parking boundary")
            .1
            .split_once("let app = app.as_mut().expect(\"startup complete\");")
            .expect("ready dispatch boundary")
            .0;
        assert!(
            !ready_dispatch.contains("startup_events.pop_front()"),
            "ready dispatch must use the common proxy queue so replayed hooks can precede later hooks"
        );
        assert!(
            ready_dispatch.contains("flush_startup_events"),
            "the parked batch and current event must transfer through the production flush helper"
        );
    }

    #[test]
    fn startup_delivery_flush_keeps_current_behind_parking_and_allows_replay() {
        fn progress(message: &str) -> super::UserEvent {
            super::UserEvent::LaunchProgress {
                window_id: "window".into(),
                message: message.into(),
            }
        }
        let (proxy, _) = super::AppEventProxy::stub();
        proxy.send(progress("later"));
        let mut parked = vec![progress("first"), progress("second")];
        super::flush_startup_events(&proxy, &mut parked, Some(progress("current")));
        assert!(parked.is_empty());
        assert!(
            matches!(proxy.take_next(), Some(super::UserEvent::LaunchProgress { message, .. }) if message == "first")
        );
        // Applying the first prepared completion replays its early hook through
        // the same queue, ahead of a later hook already parked at bootstrap.
        proxy.prepend_events(vec![progress("replayed")]);
        super::flush_startup_events(&proxy, &mut parked, None);
        for expected in ["replayed", "second", "current", "later"] {
            assert!(
                matches!(proxy.take_next(), Some(super::UserEvent::LaunchProgress { message, .. }) if message == expected)
            );
        }
        assert!(proxy.take_next().is_none());
    }

    #[test]
    fn pending_bootstrap_apply_requires_both_singleton_locks() {
        let source = include_str!("main.rs");
        let startup = source
            .rsplit_once("fn main() -> std::io::Result<()> {")
            .unwrap()
            .1;
        let apply = startup
            .find("if update_front_door::try_apply_pending_update_at_bootstrap(&startup_dir)")
            .unwrap();
        assert!(
            startup
                .find("gwt::gui_single_instance::acquire_instance_lock(")
                .unwrap()
                < apply
        );
        assert!(startup.find("let mut tray_lock_handle = match").unwrap() < apply,
            "a second launch must not apply a pending update while the resident owns its tray guard");
    }

    #[test]
    fn app_delivery_closes_at_actual_exit_before_runtime_shutdown() {
        let source = include_str!("main.rs");
        let event_loop = source
            .rsplit_once("event_loop.run(move |event, _, control_flow| {")
            .expect("GUI event loop")
            .1;
        let installed = event_loop
            .split_once("Ok(Ok(pending)) => {")
            .unwrap()
            .1
            .split_once("Ok(Err(error)) => {")
            .unwrap()
            .0;
        let subscribed = installed.find("board_daemon_subscribers.sync(").unwrap();
        let owned = installed.find("app = Some(ready);").unwrap();
        let resume = installed
            .find("resume_bootstrapped_runtimes()")
            .expect("Continue resumes without browser readiness");
        assert!(
            subscribed < owned && owned < resume,
            "physical startup restores require installed GUI ownership and its subscriber registry"
        );
        let startup_stopped = event_loop
            .split_once("Event::UserEvent(UserEvent::StartupStopped) => {")
            .expect("startup cleanup exit")
            .1
            .split_once("return;")
            .unwrap()
            .0;
        assert!(
            startup_stopped.contains("proxy.close()"),
            "completed startup cleanup must close delivery before Exit"
        );
        let accepted_quit = event_loop
            .split_once("let app = app.as_mut().expect(\"startup complete\");")
            .unwrap()
            .1
            .split_once("Event::UserEvent(UserEvent::QuitApp { reason }) => {")
            .expect("ready quit handler")
            .1
            .split_once("*control_flow = ControlFlow::Exit;")
            .unwrap()
            .0;
        let close = accepted_quit
            .find("proxy.close()")
            .expect("accepted quit closes delivery");
        let startup_quit = event_loop
            .split_once("if app.is_none() {")
            .unwrap()
            .1
            .split_once("Event::UserEvent(UserEvent::QuitApp { reason }) => {")
            .unwrap()
            .1
            .split_once("Event::LoopDestroyed => {")
            .unwrap()
            .0;
        assert!(
            startup_quit.contains("return;") && !startup_quit.contains("proxy.close()"),
            "deferred startup quit keeps delivery open until ownership returns for cleanup"
        );
        assert!(
            close < accepted_quit.find("app.stop_all_runtimes()").unwrap(),
            "pending handoff cleanup must enqueue before runtime shutdown"
        );
        let destroyed = event_loop
            .rsplit_once("Event::LoopDestroyed => {")
            .unwrap()
            .1;
        assert!(
            destroyed.find("proxy.close()").unwrap()
                < destroyed.find("app.stop_all_runtimes()").unwrap()
        );
        for close in [accepted_quit, destroyed] {
            assert!(
                close.find("app.keep_last_notices(&clients)").unwrap()
                    < close.find("app.stop_all_runtimes()").unwrap(),
                "what gwt was told last is in the file however slow the agents stop"
            );
        }
    }

    /// Issue #7087 AC-1: restore admission flips materializer readiness on the
    /// worker callback. The subscriber registry must sync after that drain, or
    /// the GUI stays on the observer role and `gui_disconnected` never clears.
    #[test]
    fn startup_admission_promotes_materializer_subscriber_after_drain() {
        let source = include_str!("main.rs");
        let handler = source
            .rsplit_once("StartupAutoResumeAdmissionPrepared(prepared)) => {")
            .expect("admission handler")
            .1
            .split_once("SchedulerPreflightRejected")
            .expect("next handler")
            .0;
        assert!(handler.contains("dispatch_startup_auto_resume_admission_prepared("));
        let admission = source
            .split_once("fn dispatch_startup_auto_resume_admission_prepared(")
            .expect("shared admission dispatch")
            .1
            .split_once("fn spawn_project_owner_subscriber(")
            .expect("next helper")
            .0;
        let drain = admission
            .find("startup_auto_resume_admission_prepared_events")
            .expect("admission drain");
        let sync = admission
            .find("board_daemon_subscribers.sync(")
            .expect("admission must resync the Issues subscriber");
        assert!(
            drain < sync,
            "admission must promote the materializer after the drain flips readiness"
        );
    }

    #[test]
    fn update_dispatch_closed_loop_records_stage_and_reason_without_restart() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        assert!(!super::record_update_dispatch_result(
            Err(Box::new(tao::event_loop::EventLoopClosed(
                super::UserEvent::Dispatch(vec![])
            ))),
            "dispatch_update_prepared",
        ));
        let log = std::fs::read_to_string(gwt_core::update::update_log_path()).unwrap();
        let entry: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
        assert_eq!(entry["stage"], "dispatch_update_prepared");
        assert_eq!(entry["reason"], "Tried to wake up a closed `EventLoop`");
        assert!(super::record_update_dispatch_result(
            Ok(()),
            "dispatch_quit_update"
        ));
    }

    #[test]
    fn tray_error_icon_changes_and_recovers_original_pixels() {
        let normal = super::load_tray_icon_rgba().expect("embedded icon");
        let error = super::load_tray_icon_rgba_for_state(true).expect("error icon");
        assert_eq!((normal.1, normal.2), (error.1, error.2));
        assert_ne!(normal.0, error.0);
        assert_eq!(super::load_tray_icon_rgba_for_state(false).unwrap(), normal);
    }

    /// Issue #7007: the count is on the icon, clear of the error mark.
    #[test]
    fn tray_waiting_mark_draws_each_count_in_the_upper_right_corner() {
        let (error, width, height) = super::load_tray_icon_rgba_for_state(true).unwrap();
        let mut looks = std::collections::HashSet::new();
        for mark in ["1", "2", "3", "4", "5", "6", "7", "8", "9", "9+", "3+"] {
            let mut marked = error.clone();
            super::draw_tray_waiting_mark(&mut marked, width, mark);
            for (index, (now, before)) in marked
                .as_chunks::<4>()
                .0
                .iter()
                .zip(error.as_chunks::<4>().0)
                .enumerate()
            {
                let (x, y) = (index as u32 % width, index as u32 / width);
                assert!(
                    now == before || (x >= width * 7 / 16 && y < height / 2),
                    "{mark} at {x},{y}"
                );
            }
            assert!(marked.as_chunks::<4>().0.contains(&[146, 78, 0, 255]));
            assert!(looks.insert(marked), "{mark} looks like another count");
        }
        // The smallest size a system tray uses.
        let mut small = vec![0; 16 * 16 * 4];
        super::draw_tray_waiting_mark(&mut small, 16, "9+");
        assert!(small.as_chunks::<4>().0.contains(&[255; 4]));
    }

    #[test]
    fn macos_tray_template_is_a_small_mask_whose_error_state_differs_by_shape() {
        let (normal, width, height) =
            super::load_tray_template_rgba_for_state(false).expect("template icon");
        let (error, error_width, error_height) =
            super::load_tray_template_rgba_for_state(true).expect("template error icon");
        assert_eq!((width, height), (error_width, error_height));
        // tray-icon shrinks anything above 22 pt to fill the whole menu bar.
        assert_eq!(f64::from(width) / super::TRAY_TEMPLATE_SCALE, 18.0);
        assert_eq!(width, height);
        let alpha = |rgba: &[u8], x: u32, y: u32| rgba[((y * width + x) * 4 + 3) as usize];
        for rgba in [&normal, &error] {
            assert!(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| pixel[..3] == [0, 0, 0]),
                "a template image carries no color"
            );
        }
        // 14 pt wide with a 2 pt margin, like a round system icon, and 12 high.
        let drawn_row = |line: u32| (0..width).any(|i| alpha(&normal, i, line) > 0);
        let drawn_column = |line: u32| (0..height).any(|i| alpha(&normal, line, i) > 0);
        for line in 0..width {
            assert_eq!(drawn_row(line), (6..30).contains(&line), "row {line}");
            assert_eq!(drawn_column(line), (4..32).contains(&line), "column {line}");
        }
        // Only the error badge may stand in the right margin, by up to 1.5 pt.
        for line in (0..4).chain(35..width) {
            let drawn = (0..height).any(|i| alpha(&error, line, i) > 0);
            assert!(!drawn, "error column {line}");
        }
        assert_eq!(
            alpha(&normal, 12, 10),
            0,
            "the app-icon plate is not filled"
        );
        // The badge is a disc with the mark and a surrounding gap cut out.
        assert_eq!(alpha(&error, 27, 25), 0, "exclamation mark");
        assert_eq!(alpha(&error, 23, 27), 255, "disc");
        assert!(alpha(&error, 20, 26) < 16, "gap in the branch");
        assert_eq!(alpha(&normal, 20, 26), 255, "branch");
    }

    #[test]
    fn quit_backstop_precedes_queue_delivery_and_dispatch_maintenance() {
        let source = include_str!("main.rs");
        let menu_callback = source
            .rsplit_once("MenuEvent::set_event_handler(Some(")
            .unwrap()
            .1
            .split_once("let clients = ClientHub::default();")
            .unwrap()
            .0;
        assert!(
            menu_callback
                .find("spawn_gui_exit_backstop(")
                .is_some_and(|arm| { arm < menu_callback.find("menu_proxy.send_event(").unwrap() }),
            "tray Quit must arm its backstop before queue delivery can block"
        );
        let dispatch = source
            .rsplit_once("event_loop.run(move |event, _, control_flow| {")
            .unwrap()
            .1;
        assert!(
            dispatch.find("app.daemon_supervisor.shutdown()").unwrap()
                < dispatch
                    .find("board_daemon_subscribers.request_quit()")
                    .unwrap(),
            "Quit must stop daemon creation before its bounded existing-owner notification"
        );
        assert!(
            dispatch
                .find("board_daemon_subscribers.request_quit()")
                .unwrap()
                < dispatch
                    .find("app.reconcile_project_view_connections(")
                    .unwrap()
        );
        let arm = dispatch.find("spawn_gui_exit_backstop(").unwrap();
        assert!(
            arm < dispatch.find("app.flush_runtime_output_batches(").unwrap(),
            "Quit must arm its backstop before dispatch maintenance"
        );
        let backstop = source
            .split_once("fn spawn_gui_exit_backstop(")
            .unwrap()
            .1
            .split_once("/// Report a fatal")
            .unwrap()
            .0;
        assert!(backstop.contains("static STARTED: std::sync::Once"));
        assert!(backstop.contains("STARTED.call_once("));
    }

    #[test]
    fn tray_projects_are_one_retained_submenu_in_the_tao_loop() {
        let source = include_str!("main.rs");
        let menu = source
            .rsplit_once("let tray_menu = Menu::new();")
            .unwrap()
            .1;
        let menu = menu.split("// Phase 4 Q7:").next().unwrap();
        assert_eq!(menu.matches("Submenu::new(").count(), 1);
        let ordered = [
            "&tray_open,",
            "&tray_needs_you,",
            "&tray_copy_url,",
            "&tray_projects,",
            "&tray_open_project,",
            "&tray_clone,",
            "&tray_quit,",
        ];
        let positions: Vec<_> = ordered
            .iter()
            .map(|needle| menu.find(needle).unwrap())
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(source.contains("Event::MainEventsCleared => {"));
    }

    // Handler unit tests inspect the payload; ingress-generation rejection is covered
    // separately through accept_project_completion in async_project_tests.rs.
    fn recorded_project_payload(event: &UserEvent) -> &UserEvent {
        match event {
            UserEvent::ProjectCompletion { event, .. } => recorded_project_payload(event),
            event => event,
        }
    }

    fn transport_all(event: gwt::BackendEvent) -> crate::OutboundEvent {
        crate::OutboundEvent {
            target: crate::DispatchTarget::All,
            event,
            knowledge_wire_metadata: None,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    use std::{
        collections::HashMap,
        fs,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    /// Issue #3633 AC-1/AC-2/AC-7: the GUI must drive daemon supervision on a
    /// timer of its own.
    ///
    /// The supervisor is idempotent by design, which means the whole
    /// supervision contract is "somebody keeps calling it". #3505 shipped a
    /// working scan path that nothing drove; this asserts the timer, the
    /// immediate first tick (so the control lane is up at launch rather than
    /// an interval later), and that the cadence is not the user-tunable scan
    /// poll interval.
    #[test]
    fn the_gui_drives_daemon_supervision_on_its_own_timer() {
        let source = include_str!("main.rs").replace("\r\n", "\n");
        let supervision = source
            .split_once("runtime-daemon-ensure-tick")
            .expect("the GUI must own a daemon supervision thread")
            .1
            .split_once("}\n    }")
            .expect("supervision thread body must be delimited")
            .0;

        assert!(
            supervision.contains("UserEvent::RuntimeDaemonEnsureTick"),
            "the supervision thread must emit the ensure tick"
        );
        assert!(
            supervision.contains("RUNTIME_DAEMON_ENSURE_INTERVAL"),
            "supervision must not inherit the scan poll interval"
        );
        let send_at = supervision
            .find("send_event")
            .expect("the supervision thread must send its tick");
        let sleep_at = supervision
            .find("thread::sleep")
            .expect("the supervision thread must have a cadence");
        assert!(
            send_at < sleep_at,
            "the first ensure must run at launch, not one interval later"
        );

        assert!(
            source.contains("app.ensure_runtime_daemons_for_open_projects()"),
            "the ensure tick must reach the supervisor"
        );
        // Fast scan polling may match or beat supervision. Daemon recovery
        // keeps its own bound regardless of the scan configuration.
        assert!(
            crate::RUNTIME_DAEMON_ENSURE_INTERVAL <= Duration::from_secs(30),
            "daemon supervision must run at least every thirty seconds"
        );
    }

    use axum::http::{header::AUTHORIZATION, HeaderMap, HeaderValue};
    use base64::Engine;

    use tempfile::tempdir;

    use gwt::{
        empty_workspace_state, AgentOption, BackendEvent, BranchCleanupInfo, BranchListEntry,
        BranchScope, FocusCycleDirection, KnowledgeKind, LaunchWizardAction, LaunchWizardContext,
        LaunchWizardState, PersistedWindowState, ProjectKind, QuickStartEntry,
        QuickStartLaunchMode, RuntimeHookEvent, RuntimeHookEventKind, ShellLaunchConfig,
        WindowPreset, WindowProcessStatus, WindowRegistry,
    };
    use gwt_agent::{AgentId, AgentLaunchBuilder, DockerLifecycleIntent, LaunchRuntimeTarget};
    use gwt_config::{Profile, Settings};
    use gwt_core::logging::{LogEvent, LogLevel};
    use gwt_core::test_support::ScopedGwtHome;
    use gwt_core::update::UpdateState;
    use gwt_terminal::PaneStatus;

    use super::{
        app_state_view_from_parts, apply_agent_frontend_dispatch_outcome,
        apply_windows_host_shell_wrapper, broadcast_runtime_hook_event, build_frontend_sync_events,
        build_shell_process_launch, close_window_from_workspace, combined_window_id,
        current_git_branch, docker_bundle_mounts_for_home, docker_bundle_override_content,
        event_loop_dispatch_label, frontend_event_kind_label, gui_event_loop_stall_warning,
        gui_front_door_launch_surface, hook_forward_authorized,
        install_launch_gwt_bin_env_with_lookup, knowledge_kind_for_preset,
        logging_dir_for_startup_path, resolve_project_target, should_auto_close_agent_window,
        should_auto_start_restored_window, ActiveAgentSession, AgentFrontendDispatchOutcome,
        AppEventProxy, AppRuntime, AttachmentUploadStore, BlockingTaskSpawner, ClientHub,
        DispatchTarget, KnowledgeLoadRequest, LaunchWizardMemoryCache, LaunchWizardSession,
        OutboundEvent, ProjectNavigationPrepared, ProjectTabRuntime, UserEvent, WindowAddress,
    };

    fn expected_launch_remove_env(additional: &[&str]) -> Vec<String> {
        let mut env = HashMap::new();
        let mut remove_env = additional
            .iter()
            .map(|key| (*key).to_string())
            .collect::<Vec<_>>();
        gwt_agent::LaunchEnvironment::from_base_env(std::iter::empty::<(String, String)>())
            .apply_to_parts(&mut env, &mut remove_env);
        remove_env
    }

    /// Issue #3611 AC-4: a Work/branch scan result that stalls the GUI thread
    /// must be identifiable after the fact. The dispatch label names the
    /// `UserEvent` variant — not the `Event::UserEvent` wrapper — and never
    /// leaks payload fields such as filesystem paths.
    #[test]
    fn event_loop_dispatch_label_names_the_user_event_variant_without_payload() {
        let event = UserEvent::WorkMergeStatus {
            project_root: PathBuf::from("/tmp/secret-project-root"),
            merged_branches: HashMap::new(),
            cleanup_ready_branches: HashMap::new(),
            dirty_branches: std::collections::HashSet::new(),
            live_process_branches: std::collections::HashSet::new(),
            known_branch_refs: None,
        };

        let label = event_loop_dispatch_label(&tao::event::Event::UserEvent(event));

        assert_eq!(label.as_str(), "WorkMergeStatus");
        assert!(
            !label.as_str().contains("secret-project-root"),
            "dispatch labels must never carry payload fields"
        );
    }

    #[test]
    fn hub_keeps_global_settings_and_updates_without_project_mutation_authority() {
        use crate::hub_frontend_event_allowed;
        use gwt::FrontendEvent;
        assert!(hub_frontend_event_allowed(
            &FrontendEvent::GetSystemSettings
        ));
        let supported_agents: FrontendEvent =
            serde_json::from_str(r#"{"kind":"list_supported_agents"}"#)
                .expect("Supported Agents is a global read-only Settings request");
        assert!(hub_frontend_event_allowed(&supported_agents));
        assert!(hub_frontend_event_allowed(&FrontendEvent::ApplyUpdateStart));
        // gwt's settings, its updates and a report about gwt need no project.
        for message in [
            r#"{"kind":"get_update_settings"}"#,
            r#"{"kind":"set_auto_apply_updates","enabled":true}"#,
            r#"{"kind":"open_release_notes","id":"notes-1"}"#,
            r#"{"kind":"load_pm_overview","request_id":1}"#,
            r#"{"kind":"pm_review","request_id":1,"action":"status"}"#,
            r#"{"kind":"standing_instructions","request_id":1,"action":"status"}"#,
            r#"{"kind":"native_notification_permission","ask":false}"#,
            r#"{"kind":"bug_report","request_id":1,"action":"open"}"#,
            r#"{"kind":"start_overall_pm","request_id":1}"#,
        ] {
            let event: FrontendEvent = serde_json::from_str(message).expect(message);
            assert!(hub_frontend_event_allowed(&event), "{message}");
        }
        assert!(hub_frontend_event_allowed(
            &FrontendEvent::OpenProjectDialog
        ));
        // Issue #7639: Home reads decisions and sends to a PM by project.
        assert!(hub_frontend_event_allowed(
            &FrontendEvent::LoadHomeConversation {
                request_id: 1,
                history: Default::default(),
                all_before: None,
                project_key: None,
                answers: Default::default(),
            }
        ));
        assert!(hub_frontend_event_allowed(&FrontendEvent::HomePmSend {
            project_key: "0123456789abcdef".to_string(),
            text: "Approve it".to_string(),
            request_id: 2,
            attachments: Vec::new(),
            name: None,
        }));
        // Issue #7731: the first-run setup is read and saved from the Hub.
        assert!(hub_frontend_event_allowed(
            &FrontendEvent::GetFirstRunSetup { refresh: true }
        ));
        assert!(hub_frontend_event_allowed(
            &FrontendEvent::SaveFirstRunSetup {
                pm_member_id: None,
                pm_name: Some("Aoi".to_string()),
            }
        ));
        assert!(hub_frontend_event_allowed(&FrontendEvent::GetSetupChecks));
        // The Hub shows this machine's execution environments and their
        // sign-in terminal; a project's own list stays with the project.
        for request in [
            r#"{"kind":"get_execution_environments"}"#,
            r#"{"kind":"add_pool_account","tool":"claude"}"#,
            r#"{"kind":"pool_account_login_input","login_id":"l","data":"x"}"#,
            r#"{"kind":"close_pool_account_login","login_id":"l"}"#,
            r#"{"kind":"set_pm_execution_environments","environment_ids":["claude"]}"#,
            r#"{"kind":"set_account_order","account_ids":["claude"]}"#,
            r#"{"kind":"set_account_used","account_id":"claude","on":false}"#,
        ] {
            let request: FrontendEvent = serde_json::from_str(request).unwrap();
            assert!(hub_frontend_event_allowed(&request), "{request:?}");
        }
        assert!(!hub_frontend_event_allowed(
            &FrontendEvent::SetProjectAccounts {
                account_ids: Some(vec!["claude".to_string()])
            }
        ));
        assert!(hub_frontend_event_allowed(&FrontendEvent::GithubApps {
            action: gwt::github_apps::GithubAppsAction::Read,
            project_key: None,
            person: true,
        }));
        assert!(!hub_frontend_event_allowed(
            &FrontendEvent::RestartPmAgent {
                new_conversation: false
            }
        ));
        assert!(!hub_frontend_event_allowed(&FrontendEvent::TerminalInput {
            id: "pane".to_string(),
            data: "input".to_string(),
        }));
        // logs-window FR-028: gwt's own log, and never the log of a project.
        for (request, allowed) in [
            (
                r#"{"kind":"load_logs","id":"machine-logs","scope":"global"}"#,
                true,
            ),
            (
                r#"{"kind":"export_logs","id":"machine-logs","request_id":1,"scope":"global"}"#,
                true,
            ),
            (r#"{"kind":"load_logs","id":"machine-logs"}"#, false),
            (
                r#"{"kind":"load_logs","id":"machine-logs","scope":"project","project_key":"k"}"#,
                false,
            ),
            (
                r#"{"kind":"export_logs","id":"machine-logs","request_id":1,"scope":"project"}"#,
                false,
            ),
        ] {
            let event: FrontendEvent = serde_json::from_str(request).unwrap();
            assert_eq!(hub_frontend_event_allowed(&event), allowed, "{request}");
        }
    }

    #[test]
    fn only_a_task_that_gwt_queues_for_a_project_outlives_its_page() {
        use crate::{accepted_request_scope, app_runtime::ClientScope};
        let project = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let context = crate::app_runtime::ProjectContext {
            tab_id: "a".into(),
            project_key: project.clone(),
            project_root: "project".into(),
            generation: 1,
        };
        let queue = gwt::FrontendEvent::SchedulerQueuePush {
            issue_numbers: vec![2],
            force: false,
        };
        assert_eq!(
            accepted_request_scope(&queue, Some(&context)),
            Some(ClientScope::Project(project))
        );
        assert_eq!(accepted_request_scope(&queue, None), None, "from a page");
        let other = gwt::FrontendEvent::ListScheduler;
        assert_eq!(accepted_request_scope(&other, Some(&context)), None);
    }

    #[test]
    fn browser_input_fallback_requires_a_matching_project_scope() {
        use crate::{app_runtime::ClientScope, browser_project_input_allowed};
        let a = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let b = gwt_core::repo_hash::ProjectKey::parse("fedcba9876543210").unwrap();
        assert!(browser_project_input_allowed(
            Some(&ClientScope::Project(a.clone())),
            Some(&a)
        ));
        assert!(!browser_project_input_allowed(
            Some(&ClientScope::Project(b)),
            Some(&a)
        ));
        assert!(!browser_project_input_allowed(
            Some(&ClientScope::Hub),
            Some(&a)
        ));
        assert!(!browser_project_input_allowed(None, Some(&a)));
        assert!(!browser_project_input_allowed(
            Some(&ClientScope::Project(a)),
            None
        ));
    }

    #[test]
    fn frontend_event_dispatch_label_keeps_naming_its_own_variant() {
        assert_eq!(
            frontend_event_kind_label(&gwt::FrontendEvent::FrontendReady).as_str(),
            "FrontendReady"
        );
    }

    pub(crate) fn capture_timing_warnings(run: impl FnOnce()) -> String {
        let output = tempfile::NamedTempFile::new().expect("timing log");
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::WARN)
            .with_writer(output.reopen().expect("timing log writer"))
            .finish();
        tracing::subscriber::with_default(subscriber, run);
        std::fs::read_to_string(output.path()).expect("read timing log")
    }

    #[test]
    fn frontend_timing_warns_for_receive_latency_without_logging_input() {
        use std::time::{Duration, Instant};
        let received = Instant::now();
        // test-hygiene: allow-short-duration Scripted timestamps passed as data; nothing waits on them.
        let started = received + Duration::from_millis(50);
        // test-hygiene: allow-short-duration Scripted timestamps passed as data; nothing waits on them.
        let completed = started + Duration::from_millis(5);
        let label = frontend_event_kind_label(&gwt::FrontendEvent::TerminalInput {
            id: "secret-window".to_string(),
            data: "secret-input".to_string(),
        });
        let output = capture_timing_warnings(|| {
            super::log_frontend_timing(label, received, started, completed, 9);
            super::log_frontend_timing(
                label,
                // test-hygiene: allow-short-duration Scripted timestamps passed as data; nothing waits on them.
                received + Duration::from_millis(26),
                started,
                completed,
                9,
            );
            super::log_frontend_timing(
                label,
                // test-hygiene: allow-short-duration Scripted timestamps passed as data; nothing waits on them.
                received + Duration::from_millis(25),
                started,
                completed,
                9,
            );
        });
        let logs: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).expect("timing JSON"))
            .collect();
        assert_eq!(logs.len(), 2, "29ms must not warn; 30ms must warn");
        let fields = &logs[0]["fields"];
        assert_eq!(fields["event"], "TerminalInput");
        assert_eq!(fields["queue_wait_ms"], 50);
        assert_eq!(fields["handler_ms"], 5);
        assert_eq!(fields["elapsed_ms"], 5);
        assert_eq!(fields["receive_to_complete_ms"], 55);
        assert_eq!(fields["window_count"], 9);
        assert_eq!(logs[1]["fields"]["receive_to_complete_ms"], 30);
        assert!(
            !output.contains("secret"),
            "timing must exclude input payload"
        );
    }

    /// Issue #3611 AC-4: the warn fires once the dispatch crosses the budget,
    /// so a multi-second projection stall leaves a durable log record.
    #[test]
    fn gui_event_loop_stall_warning_fires_only_past_the_budget() {
        assert_eq!(
            gui_event_loop_stall_warning(
                "WorkMergeStatus",
                super::GUI_EVENT_LOOP_SLOW_DISPATCH_MS - 1
            ),
            None
        );
        let warning = gui_event_loop_stall_warning("WorkMergeStatus", 4_000)
            .expect("a 4s dispatch must be reported");
        assert!(warning.contains("WorkMergeStatus"), "{warning}");
        assert!(warning.contains("4000ms"), "{warning}");
    }

    #[test]
    fn stale_agent_frontend_outcome_unregisters_and_closes_pane_client() {
        let clients = ClientHub::default();
        let queue = clients.register("stale-pane-client".to_string());

        apply_agent_frontend_dispatch_outcome(
            &clients,
            "stale-pane-client",
            AgentFrontendDispatchOutcome::StaleCapability,
        );

        assert!(
            matches!(
                queue.try_next(),
                Some(crate::embedded_server::DrainStep::Closed(Some(frame)))
                    if frame.code == 1008
                        && frame.reason == "execution binding is no longer current"
            ),
            "a capability rotated while queued must close the agent socket with a stable policy frame"
        );
    }

    #[test]
    fn unavailable_agent_frontend_authority_closes_pane_client_without_raw_error() {
        let clients = ClientHub::default();
        let queue = clients.register("unknown-pane-client".to_string());

        apply_agent_frontend_dispatch_outcome(
            &clients,
            "unknown-pane-client",
            AgentFrontendDispatchOutcome::ExecutionAuthorityUnavailable,
        );

        assert!(matches!(
            queue.try_next(),
            Some(crate::embedded_server::DrainStep::Closed(Some(frame)))
                if frame.code == 1011 && frame.reason == "execution authority is unavailable"
        ));
    }

    #[test]
    fn daemon_subscriber_channels_include_runtime_h2_channels() {
        let channels = super::daemon_subscriber_channels();

        assert!(channels.iter().any(|channel| channel == "board"));
        assert!(channels.iter().any(|channel| channel == "workspace"));
        assert!(channels
            .iter()
            .any(|channel| channel == gwt::runtime_daemon_events::SCHEDULER_CHANNEL));
        assert!(channels
            .iter()
            .any(|channel| channel == gwt::runtime_daemon_events::RUNTIME_OUTPUT_CHANNEL));
        assert!(channels
            .iter()
            .any(|channel| channel == gwt::runtime_daemon_events::RUNTIME_STATUS_CHANNEL));
        assert!(channels
            .iter()
            .any(|channel| channel == gwt::runtime_daemon_events::RUNTIME_HOOK_CHANNEL));
        assert!(channels.iter().any(|channel| {
            channel == gwt::runtime_daemon_events::RUNTIME_APPROVAL_OVERLAY_CHANNEL
        }));
    }

    #[test]
    fn daemon_project_snapshot_rejects_closed_and_reopened_generation() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&root);
        gwt_core::workspace_projection::save_workspace_projection(&root, &projection).unwrap();
        let mut app = sample_runtime(
            temp.path(),
            vec![sample_project_tab(
                "tab-a",
                "A",
                root.clone(),
                ProjectKind::NonRepo,
                &[],
            )],
            Some("tab-a"),
        );
        let context = app.project_context("tab-a").unwrap();
        let (proxy, recorded) = AppEventProxy::stub();
        super::dispatch_daemon_project_event(
            &proxy,
            &context,
            "workspace",
            serde_json::json!({}),
            std::process::id(),
        );
        let old_snapshot = recorded.lock().unwrap().pop().unwrap();
        app.project_tab_incarnations
            .get_mut("tab-a")
            .unwrap()
            .generation += 1;
        app.refresh_project_state("tab-a");
        assert!(
            app.accept_project_completion(old_snapshot).is_none(),
            "daemon snapshots from the old project must not enter its reopened generation"
        );
        let current = app.project_context("tab-a").unwrap();
        super::dispatch_daemon_project_event(
            &proxy,
            &current,
            "workspace",
            serde_json::json!({}),
            std::process::id(),
        );
        assert!(matches!(
            app.accept_project_completion(recorded.lock().unwrap().pop().unwrap()),
            Some(UserEvent::WorkspaceProjectionLoaded { .. })
        ));
    }

    #[test]
    fn workspace_state_load_failure_is_delivered_without_replacing_the_file() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project_root = temp.path().join("repo");
        fs::create_dir_all(&project_root).unwrap();
        let path = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = b"{broken workspace";
        fs::write(&path, broken).unwrap();

        match super::load_workspace_projection_user_event(&project_root) {
            Some(UserEvent::WorkspaceStateLoadFailed { error, .. }) => {
                assert_eq!(error.path, path);
                assert_eq!(error.kind, gwt_core::WorkspaceStateLoadErrorKind::Malformed);
            }
            other => panic!("expected a load failure notice, got {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), broken);
    }

    #[test]
    fn workspace_state_legacy_layout_is_refused_without_mutation() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project_root = temp.path().join("repo");
        fs::create_dir_all(&project_root).unwrap();
        let legacy = gwt_core::paths::gwt_project_dir_for_repo_path(&project_root)
            .join("workspace/current.json");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        let projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&project_root);
        let bytes = serde_json::to_vec(&projection).unwrap();
        fs::write(&legacy, &bytes).unwrap();

        match super::load_workspace_projection_user_event(&project_root) {
            Some(UserEvent::WorkspaceStateLoadFailed { error, .. }) => {
                assert_eq!(error.path, legacy);
                assert!(error.message.contains("v9.106.0"));
            }
            other => panic!("expected a legacy layout error, got {other:?}"),
        }
        assert_eq!(fs::read(&legacy).unwrap(), bytes);
        let canonical = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root);
        assert!(!canonical.exists());
        assert!(!canonical.with_file_name("works.json").exists());
    }

    #[test]
    fn workspace_state_healthy_empty_load_delivers_recovery() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project_root = temp.path().join("repo");
        fs::create_dir_all(&project_root).unwrap();
        assert!(matches!(
            super::load_workspace_projection_user_event(&project_root),
            Some(UserEvent::WorkspaceProjectionLoaded {
                projection: None,
                ..
            })
        ));
    }

    #[test]
    fn workspace_projection_event_carries_the_snapshot_loaded_off_the_event_loop() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project_root = temp.path().join("repo");
        fs::create_dir_all(&project_root).expect("create repo");
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&project_root);
        projection.title = "snapshot from watcher thread".to_string();
        projection
            .linked_issues
            .push(gwt_core::workspace_projection::WorkspaceIssueLink {
                number: 3783,
                title: None,
                url: None,
            });
        let issue_cache_root =
            gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(&project_root);
        fs::create_dir_all(issue_cache_root.join("3783")).expect("create issue cache entry");
        fs::write(
            issue_cache_root.join("3783/meta.json"),
            serde_json::json!({ "title": "Materialized outside Tao" }).to_string(),
        )
        .expect("write issue cache title");
        gwt_core::workspace_projection::save_workspace_projection(&project_root, &projection)
            .expect("save projection");

        match super::load_workspace_projection_user_event(&project_root) {
            Some(UserEvent::WorkspaceProjectionLoaded {
                project_root: actual_root,
                projection: Some(actual_projection),
                ..
            }) => {
                assert_eq!(actual_root, project_root);
                assert_eq!(actual_projection.title, "snapshot from watcher thread");
                assert_eq!(
                    actual_projection.linked_issues[0].title.as_deref(),
                    Some("Materialized outside Tao")
                );
            }
            other => panic!("unexpected workspace projection event: {other:?}"),
        }
    }

    #[test]
    fn daemon_broadcast_runtime_payloads_map_to_non_republishing_user_events() {
        let project_root = Path::new("/tmp/gwt-project");
        let output_payload = gwt::runtime_daemon_events::runtime_output_payload(
            "tab-1::shell-1",
            b"hello",
            42,
            Some("  live\n\nlast"),
        );
        let status_payload = gwt::runtime_daemon_events::runtime_status_payload(
            "tab-1::shell-1",
            WindowProcessStatus::Error,
            Some("boom".to_string()),
            42,
        );
        let hook_event = RuntimeHookEvent {
            kind: RuntimeHookEventKind::RuntimeState,
            source_event: Some("Stop".to_string()),
            gwt_session_id: Some("session-1".to_string()),
            continuation_readiness_nonce: None,
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: Some("agent-1".to_string()),
            project_root: Some(project_root.display().to_string()),
            branch: Some("work/runtime".to_string()),
            status: Some("waiting".to_string()),
            tool_name: None,
            message: None,
            occurred_at: "2026-05-10T00:00:00Z".to_string(),
        };
        let hook_payload = gwt::runtime_daemon_events::runtime_hook_payload(&hook_event, 42);
        let approval_payload = gwt::runtime_daemon_events::runtime_approval_overlay_payload(
            "tab-1::agent-1",
            true,
            42,
        );

        match super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_OUTPUT_CHANNEL,
            output_payload.clone(),
            project_root,
            99,
        ) {
            Some(UserEvent::DaemonRuntimeOutput {
                id,
                data,
                preview_text,
            }) => {
                assert_eq!(id, "tab-1::shell-1");
                assert_eq!(data, b"hello");
                assert_eq!(preview_text.as_deref(), Some("  live\n\nlast"));
            }
            other => panic!("unexpected runtime output event: {other:?}"),
        }
        match super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_STATUS_CHANNEL,
            status_payload.clone(),
            project_root,
            99,
        ) {
            Some(UserEvent::DaemonRuntimeStatus { id, status, detail }) => {
                assert_eq!(id, "tab-1::shell-1");
                assert_eq!(status, WindowProcessStatus::Error);
                assert_eq!(detail.as_deref(), Some("boom"));
            }
            other => panic!("unexpected runtime status event: {other:?}"),
        }
        match super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_HOOK_CHANNEL,
            hook_payload.clone(),
            project_root,
            99,
        ) {
            Some(UserEvent::DaemonRuntimeHook(event)) => {
                assert_eq!(event, hook_event);
            }
            other => panic!("unexpected runtime hook event: {other:?}"),
        }
        match super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_APPROVAL_OVERLAY_CHANNEL,
            approval_payload.clone(),
            project_root,
            99,
        ) {
            Some(UserEvent::DaemonRuntimeApprovalOverlay { id, waiting }) => {
                assert_eq!(id, "tab-1::agent-1");
                assert!(waiting);
            }
            other => panic!("unexpected runtime approval overlay event: {other:?}"),
        }

        assert!(super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_OUTPUT_CHANNEL,
            output_payload,
            project_root,
            42,
        )
        .is_none());
        assert!(super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_APPROVAL_OVERLAY_CHANNEL,
            approval_payload,
            project_root,
            42,
        )
        .is_none());
        assert!(super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_STATUS_CHANNEL,
            status_payload,
            project_root,
            42,
        )
        .is_none());
        assert!(super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::RUNTIME_HOOK_CHANNEL,
            hook_payload,
            project_root,
            42,
        )
        .is_none());
    }

    #[test]
    fn daemon_broadcast_scheduler_payloads_map_to_frontend_dispatch_and_launch_request() {
        let project_root = Path::new("/tmp/gwt-project");
        let toast = super::scheduler_daemon_user_event(
            serde_json::json!({"event": "toast", "payload": {"message": "project notice", "issue_number": 42}}),
            project_root,
        ).expect("toast event");
        assert!(matches!(toast, UserEvent::Dispatch(events) if matches!(
            &events[..],
            [OutboundEvent { target: crate::app_runtime::DispatchTarget::Project(key), event: BackendEvent::SchedulerToast { .. }, .. }]
                if key == &gwt_core::paths::resolve_project_scope(project_root).hash
        )));
        let typed = super::scheduler_daemon_user_event(
            serde_json::json!({"event": "toast", "payload": {
                "message": "decision required", "issue_number": 42,
                "notification_transition": "needs_human",
                "notification_transition_id": "source-transition"
            }}),
            project_root,
        )
        .expect("typed toast event");
        let UserEvent::Dispatch(events) = typed else {
            panic!("toast dispatch")
        };
        let wire = serde_json::to_value(&events[0].event).expect("toast wire");
        assert_eq!(wire["notification_transition"], "needs_human");
        assert_eq!(wire["notification_transition_id"], "source-transition");
        let status = gwt::SchedulerStatusView {
            verification_capacity: None,
            event_history: Vec::new(),
            max_active_agents_scope: "machine".to_string(),
            agent_roster_capacity: None,
            agent_roster_revision: None,
            agent_capacity: Default::default(),
            max_active_agents_override: Some(1),
            max_active_last_change: None,
            enabled: true,
            state: "idle".to_string(),
            queue_len: 1,
            terminal_queue_len: 0,
            terminal_queue: Vec::new(),
            unqueued_open_count: 0,
            other_terminal_queue_count: 0,
            queued_under_other_names: Vec::new(),
            delivery_limits: None,
            queued_elsewhere: Vec::new(),
            active_count: 0,
            drain: None,
            task_stops: Vec::new(),
            person_stops: Default::default(),
            incident: None,
            needs_human_count: Some(0),
            decision_waits: None,
            max_active_agents: 1,
            total_candidates: 1,
            active_issue_number: None,
            last_scan_at: Some("2026-06-23T10:00:00Z".to_string()),
            last_error: None,
            launch_profile_source: gwt::SchedulerLaunchProfileSource::Default,
            launch_profile_summary: "configure before auto start".to_string(),
            autonomous_mode: false,
            automatic_start_notice: false,
            autonomous_issues: Vec::new(),
            agent_blackout: None,
            quota_hold: None,
            github_budget: None,
            update_drain: None,
            update_drain_release: None,
            launch_profile_candidates: Vec::new(),
            effective_launch_profile: None,
            provider_quota_holds: Vec::new(),
            usage_threshold_percent: 80,
        };
        let status_payload = gwt::runtime_daemon_events::scheduler_payload(
            "status",
            serde_json::to_value(status.clone()).expect("status serializes"),
            42,
        );
        let status_event = super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::SCHEDULER_CHANNEL,
            status_payload,
            project_root,
            99,
        );
        match status_event {
            Some(UserEvent::SchedulerDaemonStatus {
                project_root: actual_project_root,
                status: actual,
            }) => {
                assert_eq!(actual_project_root, project_root);
                assert_eq!(*actual, status);
            }
            other => panic!("unexpected Issues status event: {other:?}"),
        }

        let unchanged_event = super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::SCHEDULER_CHANNEL,
            gwt::runtime_daemon_events::scheduler_payload(
                "status_unchanged",
                serde_json::json!({}),
                42,
            ),
            project_root,
            99,
        );
        assert!(matches!(
            unchanged_event,
            Some(UserEvent::SchedulerDaemonUnchanged { project_root: actual })
                if actual == project_root
        ));

        let launch_payload = gwt::runtime_daemon_events::scheduler_payload(
            "launch_request",
            serde_json::json!({
                "issue_number": 42,
                "linked_issue_kind": "spec",
                "delivery_id": "launch:effect-42",
                "launch_session_strategy": "fresh_required",
                "reservation_id": "reservation-42",
            }),
            42,
        );
        match super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::SCHEDULER_CHANNEL,
            launch_payload,
            project_root,
            99,
        ) {
            Some(UserEvent::SchedulerLaunchRequest {
                project_root: actual_project_root,
                issue_number,
                linked_issue_kind,
                delivery_id,
                launch_session_strategy,
                reservation_id,
            }) => {
                assert_eq!(reservation_id.as_deref(), Some("reservation-42"));
                assert_eq!(actual_project_root, project_root);
                assert_eq!(issue_number, 42);
                assert_eq!(linked_issue_kind, gwt::LinkedIssueKind::Spec);
                assert_eq!(delivery_id.as_deref(), Some("launch:effect-42"));
                assert_eq!(
                    launch_session_strategy,
                    gwt::SchedulerLaunchSessionStrategy::FreshRequired
                );
            }
            other => panic!("unexpected Issues launch event: {other:?}"),
        }

        let legacy_launch_payload = gwt::runtime_daemon_events::scheduler_payload(
            "launch_request",
            serde_json::json!({
                "issue_number": 43,
                "linked_issue_kind": "issue",
            }),
            43,
        );
        assert!(matches!(
            super::daemon_broadcast_user_event(
                gwt::runtime_daemon_events::SCHEDULER_CHANNEL,
                legacy_launch_payload,
                project_root,
                99,
            ),
            Some(UserEvent::SchedulerLaunchRequest {
                launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
                reservation_id: None,
                ..
            })
        ));

        let dispatch = gwt::AutonomousReviewDispatch {
            issue_number: 42,
            pr_number: 84,
            reviewed_sha: "abc123".to_string(),
            required_criteria: vec!["tests pass".to_string()],
            criterion_texts: Vec::new(),
            diff: "diff --git a/a b/a".to_string(),
            merged_evidence: None,
            linked_issue_kind: gwt::LinkedIssueKind::Issue,
            slice: None,
            design: None,
            bundle: Vec::new(),
        };
        let review_payload = gwt::runtime_daemon_events::scheduler_payload(
            "review_dispatch",
            serde_json::to_value(&dispatch).expect("dispatch serializes"),
            42,
        );
        match super::daemon_broadcast_user_event(
            gwt::runtime_daemon_events::SCHEDULER_CHANNEL,
            review_payload,
            project_root,
            99,
        ) {
            Some(UserEvent::SchedulerReviewDispatch {
                project_root: actual_project_root,
                dispatch: actual_dispatch,
            }) => {
                assert_eq!(actual_project_root, project_root);
                assert_eq!(actual_dispatch, dispatch);
            }
            other => panic!("unexpected Issues review event: {other:?}"),
        }
    }

    #[test]
    fn gui_shutdown_arms_backstop_before_cleanup_and_only_once() {
        let mut coordinator = super::GuiShutdownCoordinator::default();
        let calls = std::cell::RefCell::new(Vec::new());

        let outcome = super::request_gui_shutdown(
            &mut coordinator,
            super::GuiShutdownReason::NativeClose,
            |reason, grace| {
                calls
                    .borrow_mut()
                    .push(format!("backstop:{reason:?}:{grace:?}"))
            },
            || calls.borrow_mut().push("cleanup".to_string()),
        );

        assert_eq!(outcome, super::GuiShutdownOutcome::Started);
        assert_eq!(
            calls.borrow().as_slice(),
            vec!["backstop:NativeClose:5s".to_string(), "cleanup".to_string()].as_slice()
        );

        let duplicate = super::request_gui_shutdown(
            &mut coordinator,
            super::GuiShutdownReason::QuitApp,
            |reason, grace| {
                calls
                    .borrow_mut()
                    .push(format!("duplicate-backstop:{reason:?}:{grace:?}"))
            },
            || calls.borrow_mut().push("duplicate-cleanup".to_string()),
        );

        assert_eq!(duplicate, super::GuiShutdownOutcome::AlreadyStarted);
        assert_eq!(
            calls.borrow().len(),
            2,
            "duplicate shutdown must not rerun cleanup"
        );
    }

    // Issue #4038 (AC-1): the update apply quits through the same coordinator
    // as a user Quit, with its own reason so logs and the backstop name it.
    #[test]
    fn apply_update_shutdown_reason_arms_backstop_and_runs_cleanup() {
        let reason = super::GuiShutdownReason::ApplyUpdate {
            version: "9.31.0".to_string(),
        };
        assert!(reason.arms_backstop());
        assert_eq!(reason.label(), "apply update");

        let mut coordinator = super::GuiShutdownCoordinator::default();
        let calls = std::cell::RefCell::new(Vec::new());
        let outcome = super::request_gui_shutdown(
            &mut coordinator,
            reason,
            |reason, grace| {
                calls
                    .borrow_mut()
                    .push(format!("backstop:{reason:?}:{grace:?}"))
            },
            || calls.borrow_mut().push("cleanup".to_string()),
        );

        assert_eq!(outcome, super::GuiShutdownOutcome::Started);
        assert_eq!(
            calls.borrow().as_slice(),
            vec![
                "backstop:ApplyUpdate { version: \"9.31.0\" }:5s".to_string(),
                "cleanup".to_string()
            ]
            .as_slice()
        );
    }

    fn front_door_runtime() -> super::FrontDoorRuntime {
        super::FrontDoorRuntime(
            Some(tokio::runtime::Runtime::new().unwrap()),
            Default::default(),
        )
    }

    /// A task that was added just before the Quit was lost, because GitHub had
    /// not answered yet.
    #[test]
    fn the_exit_waits_for_what_a_person_asked_for_and_not_for_what_only_reads() {
        let runtime = front_door_runtime();
        let tasks = crate::app_runtime::BlockingTaskSpawner::tokio(
            runtime.handle().clone(),
            std::sync::Arc::clone(&runtime.1),
        );
        let (began, started) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let reading = began.clone();
        tasks.spawn_reading(move || {
            reading.send(()).unwrap();
            let _ = held.recv();
        });
        let (answer, answered) = std::sync::mpsc::channel::<()>();
        let (written, done) = std::sync::mpsc::channel();
        tasks.spawn(move || {
            began.send(()).unwrap();
            answered.recv().unwrap();
            written.send(()).unwrap();
        });
        for _ in 0..2 {
            gwt_core::test_support::recv_event(&started, "the background work");
        }
        let left = runtime.1.wait(std::time::Duration::ZERO);
        assert_eq!(left.len(), 1, "only the work that may write: {left:?}");
        assert!(
            left[0].contains("main.rs"),
            "names who started it: {left:?}"
        );

        let exit = std::thread::spawn(move || drop(runtime));
        answer.send(()).unwrap();
        exit.join().unwrap();

        assert!(done.try_recv().is_ok(), "written before the exit");
        drop(release);
    }

    /// A gwt that a person quit stayed until its backstop, five seconds later,
    /// because its runtime waited for a command that still ran.
    #[test]
    fn the_exit_does_not_wait_for_background_work_that_still_runs() {
        let runtime = front_door_runtime();
        let (began, started) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (ended, over) = std::sync::mpsc::channel();
        runtime.spawn_blocking(move || {
            began.send(()).unwrap();
            let _ = held.recv();
            let _ = ended.send(());
        });
        gwt_core::test_support::recv_event(&started, "the background work");
        // Returns while the work is held, or this test never ends.
        drop(runtime);
        assert!(over.try_recv().is_err());
        release.send(()).unwrap();
        gwt_core::test_support::recv_event(&over, "the end of the background work");
    }

    #[test]
    fn loop_destroyed_cleanup_runs_without_backstop_when_no_prior_shutdown() {
        let mut coordinator = super::GuiShutdownCoordinator::default();
        let calls = std::cell::RefCell::new(Vec::new());

        let outcome = super::request_gui_shutdown(
            &mut coordinator,
            super::GuiShutdownReason::LoopDestroyed,
            |reason, grace| {
                calls
                    .borrow_mut()
                    .push(format!("backstop:{reason:?}:{grace:?}"))
            },
            || calls.borrow_mut().push("cleanup".to_string()),
        );

        assert_eq!(outcome, super::GuiShutdownOutcome::Started);
        assert_eq!(
            calls.borrow().as_slice(),
            vec!["cleanup".to_string()].as_slice()
        );
    }

    #[test]
    fn board_projection_watcher_sync_only_for_project_tab_changes() {
        assert!(super::frontend_event_may_change_project_tabs(
            &gwt::FrontendEvent::ConfirmCloseProject {
                token: gwt::protocol::CloseProjectToken {
                    project_key: "project".into(),
                    generation: 1,
                    nonce: "nonce".into(),
                },
                choice: None,
                operation_id: None,
                expected_policy_revision: None,
                expected_view_set_revision: None,
            }
        ));

        // SPEC #3170: opening a project no longer mutates the tab set inside
        // the frontend dispatch — the tab appears when the prepared navigation
        // commits, and the `ProjectNavigationPrepared` arm syncs the watchers
        // there instead. Syncing on dispatch would only walk the unchanged tab
        // set.
        assert!(!super::frontend_event_may_change_project_tabs(
            &gwt::FrontendEvent::OpenProjectDialog
        ));
        assert!(!super::frontend_event_may_change_project_tabs(
            &gwt::FrontendEvent::ReopenRecentProject {
                path: "/tmp/repo".to_string(),
                request_id: None,
                accounts: None,
                base_branch: None,
                stopped: false,
                trusts_files: None,
            }
        ));

        assert!(!super::frontend_event_may_change_project_tabs(
            &gwt::FrontendEvent::TerminalInput {
                id: "tab-1::shell-1".to_string(),
                data: "x".to_string(),
            }
        ));
        assert!(!super::frontend_event_may_change_project_tabs(
            &gwt::FrontendEvent::PostBoardEntry {
                id: "tab-1::board-1".to_string(),
                entry_kind: gwt_core::coordination::BoardEntryKind::Status,
                body: "done".to_string(),
                title: None,
                parent_id: None,
                topics: Vec::new(),
                owners: Vec::new(),
                targets: Vec::new(),
                mentions: Vec::new(),
                target_workspace: None,
                discussion: None,
                broadcast: false,
            }
        ));
    }

    #[test]
    fn board_projection_watcher_drop_sends_stop_to_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        let stopped = Arc::new(Mutex::new(false));
        let stopped_in_thread = stopped.clone();
        let join_handle = std::thread::spawn(move || {
            if matches!(rx.recv(), Ok(super::BoardProjectionWatcherMessage::Stop)) {
                *stopped_in_thread.lock().expect("stopped flag") = true;
            }
        });

        let watcher = super::BoardProjectionWatcher {
            tx,
            join_handle: Some(join_handle),
        };

        drop(watcher);

        assert!(
            *stopped.lock().expect("stopped flag"),
            "dropping a watcher must wake and join its thread"
        );
    }

    #[test]
    fn workspace_projection_pm_status_write_refreshes_local_activity() {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let status_path = gwt::pm_current::status_path(&root);
        let input = serde_json::from_value(serde_json::json!({
            "items": [{"kind": "working", "text": "Review the next Issue", "started_at": "2026-10-25T00:00:00Z"}],
            "next_trigger": "Next scan"
        })).unwrap();
        gwt_core::pm_status::set_status_from_path(&status_path, input, None).unwrap();
        let pm_worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&root);
        fs::create_dir_all(&pm_worktree).unwrap();

        for watched_root in [&root, &pm_worktree] {
            let events = super::workspace_projection_watch_events(
                watched_root,
                std::slice::from_ref(&status_path),
            );
            assert!(
                matches!(
                    events.as_slice(),
                    [UserEvent::PmStatusFileChanged { project_root }] if project_root == watched_root
                ),
                "a canonical PM status write must remeasure local activity"
            );
            assert!(super::workspace_projection_watch_events(
                watched_root,
                &[temp.path().join("other/pm-status.jsonl")]
            )
            .is_empty());
        }
        let current = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&root);
        let projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&root);
        gwt_core::workspace_projection::save_workspace_projection(&root, &projection).unwrap();
        let paths = [current.clone(), status_path.clone()];
        let events = super::workspace_projection_watch_events(&root, &paths);
        assert!(
            matches!(
                events.as_slice(),
                [UserEvent::WorkspaceProjectionLoaded { projection: Some(actual), .. },
                 UserEvent::PmStatusFileChanged { project_root }]
                 if actual.as_ref() == &projection && project_root == &root
            ),
            "a mixed batch must retain both the current snapshot and PM refresh"
        );
        fs::write(&current, b"{broken").unwrap();
        let events = super::workspace_projection_watch_events(&root, &paths);
        assert!(
            matches!(
                events.as_slice(),
                [UserEvent::WorkspaceStateLoadFailed { .. },
                 UserEvent::PmStatusFileChanged { project_root }]
                 if project_root == &root
            ),
            "a current snapshot load failure must not discard the PM refresh"
        );
    }

    #[test]
    fn workspace_projection_ten_notifications_trigger_one_reload() {
        struct BurstWatcher(Box<dyn notify::EventHandler>);
        impl notify::Watcher for BurstWatcher {
            fn new<F: notify::EventHandler>(
                handler: F,
                _config: notify::Config,
            ) -> notify::Result<Self> {
                Ok(Self(Box::new(handler)))
            }
            fn watch(&mut self, path: &Path, _mode: notify::RecursiveMode) -> notify::Result<()> {
                if path
                    .file_name()
                    .is_some_and(|name| name == "unavailable-pm-status")
                {
                    return Err(notify::Error::generic("secondary watch unavailable"));
                }
                // The error callback gates the worker until all ten raw
                // notifications are queued, regardless of thread scheduling.
                self.0
                    .handle_event(Err(notify::Error::generic("burst barrier")));
                for _ in 0..10 {
                    self.0
                        .handle_event(Ok(notify::Event::new(notify::EventKind::Modify(
                            notify::event::ModifyKind::Any,
                        ))
                        .add_path(path.join("current.json"))));
                }
                Ok(())
            }
            fn unwatch(&mut self, _path: &Path) -> notify::Result<()> {
                Ok(())
            }
            fn kind() -> notify::WatcherKind {
                notify::WatcherKind::NullWatcher
            }
        }
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&root);
        gwt_core::workspace_projection::save_workspace_projection(&root, &projection).unwrap();
        let path = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&root);
        let (tx, rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let watched_root = root.clone();
        let watched_home = temp.path().to_path_buf();
        let mut debouncer = notify_debouncer_mini::new_debouncer_opt::<_, BurstWatcher>(
            // recv_timeout consumes queued events before checking its timeout.
            // Zero makes every path expire on the first tick after that queue
            // drains, so AnyContinuous cannot split this burst into callbacks.
            // The production watcher's 250ms configuration stays unchanged.
            super::workspace_projection_debounce_config().with_timeout(Duration::ZERO),
            move |result: notify_debouncer_mini::DebounceEventResult| {
                if result.is_err() {
                    release_rx.recv().expect("release the queued burst");
                    return;
                }
                let _home = ScopedGwtHome::set(&watched_home);
                let paths = super::debounced_change_paths(result, &[]);
                for event in super::workspace_projection_watch_events(&watched_root, &paths) {
                    tx.send(event).unwrap();
                }
            },
        )
        .unwrap();
        let unavailable = temp.path().join("unavailable-pm-status");
        let registration = super::watch_workspace_projection_dirs(
            &root,
            &[path.parent().unwrap().to_path_buf(), unavailable.clone()],
            debouncer.watcher(),
        );
        let primary_failure = super::watch_workspace_projection_dirs(
            &root,
            std::slice::from_ref(&unavailable),
            debouncer.watcher(),
        );
        projection.title = "final state after ten notifications".to_string();
        gwt_core::workspace_projection::save_workspace_projection(&root, &projection).unwrap();
        release_tx.send(()).unwrap();

        let mut reloads = vec![rx.recv().expect("reload the queued burst")];
        drop(debouncer);
        // Shutdown drops the callback's sender. Drain until disconnect to
        // count every reload instead of assuming a second of silence is final.
        reloads.extend(rx);
        registration.expect("a secondary failure must preserve the primary watch");
        assert!(
            primary_failure.is_err(),
            "a primary failure must still fail registration"
        );
        assert_eq!(reloads.len(), 1);
        match &reloads[0] {
            UserEvent::WorkspaceProjectionLoaded {
                project_root,
                projection: Some(actual),
            } => {
                assert_eq!(project_root, &root);
                assert_eq!(actual.as_ref(), &projection);
            }
            other => panic!("expected the final workspace snapshot, got {other:?}"),
        }
    }

    #[test]
    fn dropped_os_events_refresh_every_projection_target() {
        struct DroppedEventsWatcher(Box<dyn notify::EventHandler>);
        impl notify::Watcher for DroppedEventsWatcher {
            fn new<F: notify::EventHandler>(
                handler: F,
                _config: notify::Config,
            ) -> notify::Result<Self> {
                Ok(Self(Box::new(handler)))
            }
            fn watch(&mut self, _path: &Path, _mode: notify::RecursiveMode) -> notify::Result<()> {
                self.0
                    .handle_event(Ok(notify::Event::new(notify::EventKind::Other)
                        .set_flag(notify::event::Flag::Rescan)));
                Ok(())
            }
            fn unwatch(&mut self, _path: &Path) -> notify::Result<()> {
                Ok(())
            }
            fn kind() -> notify::WatcherKind {
                notify::WatcherKind::NullWatcher
            }
        }
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&root);
        gwt_core::workspace_projection::save_workspace_projection(&root, &projection).unwrap();
        let targets = super::workspace_projection_watch_targets(&root);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut debouncer = notify_debouncer_mini::new_debouncer_opt::<_, DroppedEventsWatcher>(
            super::workspace_projection_debounce_config(),
            move |result: notify_debouncer_mini::DebounceEventResult| {
                tx.send(super::debounced_change_paths(result, &targets))
                    .unwrap();
            },
        )
        .unwrap();
        debouncer
            .watcher()
            .watch(temp.path(), notify::RecursiveMode::NonRecursive)
            .unwrap();
        drop(debouncer);
        // Shutdown is queued behind the rescan, so disconnect ends the drain.
        let paths: Vec<_> = rx.into_iter().flatten().collect();
        let events = super::workspace_projection_watch_events(&root, &paths);
        assert!(
            matches!(
                events.as_slice(),
                [
                    UserEvent::WorkspaceProjectionLoaded { .. },
                    UserEvent::PmStatusFileChanged { .. }
                ]
            ),
            "a rescan must refresh every watched target, got {events:?}"
        );
    }

    #[test]
    fn workspace_projection_watcher_drop_sends_stop_to_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        let stopped = Arc::new(Mutex::new(false));
        let stopped_in_thread = stopped.clone();
        let join_handle = std::thread::spawn(move || {
            if matches!(
                rx.recv(),
                Ok(super::WorkspaceProjectionWatcherMessage::Stop)
            ) {
                *stopped_in_thread.lock().expect("stopped flag") = true;
            }
        });

        let watcher = super::WorkspaceProjectionWatcher {
            context: crate::app_runtime::ProjectContext {
                tab_id: "tab-fixture".to_string(),
                project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
                generation: 1,
                project_root: PathBuf::from("fixture"),
            },
            tx,
            join_handle: Some(join_handle),
        };

        drop(watcher);

        assert!(
            *stopped.lock().expect("stopped flag"),
            "dropping a workspace watcher must wake and join its thread"
        );
    }

    fn init_git_repo(path: &Path) {
        fs::create_dir_all(path).expect("create repo dir");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .arg(path)
            .status()
            .expect("git init");
        assert!(init.success(), "git init failed");

        for args in [
            vec!["config", "user.name", "Codex Test"],
            vec!["config", "user.email", "codex@example.com"],
            vec!["commit", "--allow-empty", "-qm", "init"],
            vec!["branch", "feature/demo"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(path)
                .status()
                .expect("git command");
            assert!(status.success(), "git {:?} failed", args);
        }
    }

    fn init_git_clone_with_origin(path: &Path) -> PathBuf {
        let root = path.parent().expect("repo parent");
        let seed = root.join("seed");
        let origin = root.join("origin.git");

        fs::create_dir_all(&seed).expect("create seed dir");
        let status = gwt_core::process::hidden_command("git")
            .args(["init", "-q", "-b", "develop"])
            .arg(&seed)
            .status()
            .expect("git init seed");
        assert!(status.success(), "git init seed failed");

        for args in [
            vec!["config", "user.name", "Codex Test"],
            vec!["config", "user.email", "codex@example.com"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(&seed)
                .status()
                .expect("git seed config");
            assert!(status.success(), "git {:?} failed", args);
        }

        fs::write(seed.join("README.md"), "seed\n").expect("write seed readme");
        for args in [vec!["add", "README.md"], vec!["commit", "-qm", "init"]] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(&seed)
                .status()
                .expect("git seed commit");
            assert!(status.success(), "git {:?} failed", args);
        }

        let status = gwt_core::process::hidden_command("git")
            .args(["clone", "--bare"])
            .arg(&seed)
            .arg(&origin)
            .status()
            .expect("git clone --bare");
        assert!(status.success(), "git clone --bare failed");

        let status = gwt_core::process::hidden_command("git")
            .args(["clone"])
            .arg(&origin)
            .arg(path)
            .status()
            .expect("git clone repo");
        assert!(status.success(), "git clone repo failed");

        for args in [
            vec!["config", "user.name", "Codex Test"],
            vec!["config", "user.email", "codex@example.com"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(path)
                .status()
                .expect("git repo config");
            assert!(status.success(), "git {:?} failed", args);
        }

        origin
    }

    fn sample_window(preset: WindowPreset, status: WindowProcessStatus) -> PersistedWindowState {
        PersistedWindowState {
            id: "sample-1".to_string(),
            title: "Sample".to_string(),
            preset,
            z_index: 1,
            status,
            placement: gwt::WindowPlacement::Surface,
            persist: true,
            purpose_title: None,
            dynamic_title: None,
            dynamic_title_detail: None,
            agent_id: None,
            agent_name: None,
            agent_color: None,
            worktree_form: gwt::WindowWorktreeForm::Unknown,
            session_id: None,
            linked_issue_number: None,
            runtime_started_at_ms: None,
            released: false,
            at_limit: false,
            surface_owner: None,
            is_pm: false,
            pm_activity: None,
        }
    }

    #[test]
    fn pane_send_input_replies_explicit_result_for_session_binding() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut window = sample_window(WindowPreset::Claude, WindowProcessStatus::Running);
        window.id = "claude-1".to_string();
        window.agent_id = Some("claude".to_string());
        window.session_id = Some("session-a".to_string());

        let mut persisted = empty_workspace_state();
        persisted.next_z_index = 2;
        persisted.windows = vec![window];
        let tab = ProjectTabRuntime {
            id: "tab-1".to_string(),
            title: "Repo".to_string(),
            project_root: PathBuf::from("E:/gwt/test-repo"),
            kind: gwt::ProjectKind::Git,
            workspace: WindowRegistry::from_persisted(persisted),
            migration_pending: false,
            main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
        };
        let (mut runtime, _recorded_events) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

        // SPEC-3050 FR-002: 他 session を名乗る注入は拒否され、明示的な
        // 失敗 reply が返る (silent drop 禁止: FR-005)。
        let rejected = runtime.handle_frontend_event(
            "client-1".to_string(),
            gwt::FrontendEvent::PaneSendInput {
                session_id: "session-b".to_string(),
                text: "/goal all tests pass\r".to_string(),
                request_id: None,
            },
        );
        assert_eq!(rejected.len(), 1);
        assert!(matches!(rejected[0].target, DispatchTarget::Client(_)));
        match &rejected[0].event {
            gwt::BackendEvent::PaneSendResult {
                ok,
                window_id,
                error,
                ..
            } => {
                assert!(!ok);
                assert!(window_id.is_none());
                assert!(error.as_deref().unwrap_or_default().contains("session-b"));
            }
            other => panic!("expected pane_send_result, got {other:?}"),
        }

        // SPEC-3050 FR-005: 自 session 宛でも live runtime が無ければ
        // 明示失敗として返す (terminal_input の silent drop と差別化)。
        let no_runtime = runtime.handle_frontend_event(
            "client-1".to_string(),
            gwt::FrontendEvent::PaneSendInput {
                session_id: "session-a".to_string(),
                text: "/goal all tests pass\r".to_string(),
                request_id: None,
            },
        );
        assert_eq!(no_runtime.len(), 1);
        match &no_runtime[0].event {
            gwt::BackendEvent::PaneSendResult {
                ok,
                window_id,
                error,
                ..
            } => {
                assert!(!ok);
                assert_eq!(window_id.as_deref(), Some("tab-1::claude-1"));
                assert!(error
                    .as_deref()
                    .unwrap_or_default()
                    .contains("no live runtime"));
            }
            other => panic!("expected pane_send_result, got {other:?}"),
        }
    }

    #[test]
    fn runtime_hook_event_broadcast_reaches_all_registered_clients() {
        let clients = ClientHub::default();
        let native = clients.register("native".to_string());
        let browser = clients.register("browser".to_string());

        broadcast_runtime_hook_event(
            &clients,
            RuntimeHookEvent {
                kind: RuntimeHookEventKind::RuntimeState,
                source_event: Some("PreToolUse".to_string()),
                gwt_session_id: Some("session-1".to_string()),
                continuation_readiness_nonce: None,
                native_prompt_id: None,
                turn_failure: None,
                agent_session_id: Some("agent-1".to_string()),
                project_root: Some("E:/gwt/test-repo".to_string()),
                branch: Some("feature/runtime".to_string()),
                status: Some("Running".to_string()),
                tool_name: Some("Bash".to_string()),
                message: None,
                occurred_at: "2026-04-20T00:00:00Z".to_string(),
            },
        );

        let native_payload = native.try_recv().expect("native payload");
        let browser_payload = browser.try_recv().expect("browser payload");
        assert_eq!(native_payload, browser_payload);
        assert!(native_payload.contains("\"kind\":\"runtime_hook_event\""));
        assert!(native_payload.contains("\"source_event\":\"PreToolUse\""));
    }

    // Issue #3366 — delivery gating lives in `AppRuntime::log_entry_events`
    // (see app_runtime tests); this guards the hub fan-out and payload
    // shape once an entry passes the gate.
    #[test]
    fn log_entry_broadcast_reaches_all_registered_clients() {
        let clients = ClientHub::default();
        let native = clients.register("native".to_string());
        let browser = clients.register("browser".to_string());

        clients.dispatch(vec![transport_all(BackendEvent::LogEntryAppended {
            entry: LogEvent::new(LogLevel::Warn, "pty", "reader stalled").with_detail("retrying"),
        })]);

        let native_payload = native.try_recv().expect("native payload");
        let browser_payload = browser.try_recv().expect("browser payload");
        assert_eq!(native_payload, browser_payload);
        assert!(native_payload.contains("\"kind\":\"log_entry_appended\""));
        assert!(native_payload.contains("\"severity\":\"Warn\""));
        assert!(native_payload.contains("\"message\":\"reader stalled\""));
    }

    #[test]
    fn logging_dir_for_startup_path_uses_machine_diagnostics_sink() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        for startup_path in [temp.path(), Path::new("/")] {
            let log_dir = logging_dir_for_startup_path(startup_path);
            assert_eq!(log_dir, gwt_core::paths::gwt_logs_dir());
            assert_ne!(
                log_dir,
                gwt_core::paths::gwt_project_logs_dir_for_project_path(startup_path)
            );
        }
    }

    #[test]
    fn runtime_event_handlers_are_owned_by_runtime_events_module() {
        let runtime_mod_source = include_str!("app_runtime/mod.rs");
        let runtime_events_source = include_str!("app_runtime/runtime_events.rs");

        assert!(
            runtime_events_source.contains("fn handle_runtime_output"),
            "runtime output handling should live in app_runtime/runtime_events.rs"
        );
        assert!(
            runtime_events_source.contains("fn handle_runtime_status"),
            "runtime status handling should live in app_runtime/runtime_events.rs"
        );
        assert!(
            runtime_events_source.contains("fn handle_runtime_hook_event"),
            "runtime hook handling should live in app_runtime/runtime_events.rs"
        );
        assert!(
            runtime_events_source.contains("RuntimeDaemonPublish"),
            "daemon publish queue should live beside runtime event handlers"
        );
        assert!(
            !runtime_mod_source.contains("fn handle_runtime_output"),
            "app_runtime/mod.rs should not regain runtime output handling"
        );
        assert!(
            !runtime_mod_source.contains("fn handle_runtime_status"),
            "app_runtime/mod.rs should not regain runtime status handling"
        );
        assert!(
            !runtime_mod_source.contains("fn handle_runtime_hook_event"),
            "app_runtime/mod.rs should not regain runtime hook handling"
        );
        assert!(
            !runtime_mod_source.contains("fn handle_daemon_runtime_"),
            "app_runtime/mod.rs should not regain daemon runtime event handlers"
        );
        assert!(
            !runtime_mod_source.contains("enum RuntimeDaemonPublish"),
            "app_runtime/mod.rs should not regain the daemon publish queue"
        );
        assert!(
            !runtime_mod_source.contains("RuntimeDaemonPublish"),
            "app_runtime/mod.rs should not regain daemon publish queue ownership"
        );
    }

    // SPEC-1942 US-14 / 2026-05-20 Amendment Bug A: the GUI bootstrap must keep
    // SPEC #2920 Phase 4 + 5: the `webview_surface_pairs_*` and
    // `native_webview_file_drop_*` regression tests previously pinned
    // the wry/tao WebView lifetime contract. Both are obsolete now
    // that the tray-resident process owns the front door and the
    // WebView is gone; deleting them is part of the legacy GUI
    // removal.

    #[test]
    fn gui_front_door_launch_surface_exposes_server_url() {
        let surface = gui_front_door_launch_surface("http://127.0.0.1:44557/");
        assert_eq!(surface.browser_url, "http://127.0.0.1:44557/");
    }

    #[test]
    fn project_index_status_check_without_project_root_emits_skipped_status() {
        let (proxy, events) = AppEventProxy::stub();

        let request =
            super::dispatch_project_index_status_check_with(proxy, None, |_proxy, _root| {
                panic!("bootstrap must not run without an active project root");
            });

        assert_eq!(request, None);
        let recorded = events.lock().expect("events");
        assert!(
            matches!(
                recorded.as_slice(),
                [UserEvent::ProjectIndexStatus {
                    project_root,
                    status,
                }] if project_root.is_empty()
                    && status.state == gwt::ProjectIndexStatusState::Skipped
                    && status.detail == "No current directory"
            ),
            "startup without a project should emit a single skipped index status: {recorded:?}",
        );
    }

    #[test]
    fn project_index_status_check_delegates_project_root_to_bootstrap_path() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (proxy, events) = AppEventProxy::stub();
        let captured_root = Arc::new(Mutex::new(None));
        let captured_root_for_closure = captured_root.clone();

        let request = super::dispatch_project_index_status_check_with(
            proxy,
            Some(temp.path().to_path_buf()),
            move |proxy, project_root| {
                *captured_root_for_closure.lock().expect("captured root") =
                    Some(project_root.clone());
                proxy.send(UserEvent::ProjectIndexStatus {
                    project_root: project_root.display().to_string(),
                    status: Box::new(gwt::ProjectIndexStatusView::new(
                        gwt::ProjectIndexStatusState::Ready,
                        "bootstrap status",
                    )),
                });
                crate::project_index_bootstrap::ProjectIndexBootstrapRequest::Spawned
            },
        );

        assert_eq!(
            request,
            Some(crate::project_index_bootstrap::ProjectIndexBootstrapRequest::Spawned)
        );
        assert_eq!(
            captured_root.lock().expect("captured root").as_deref(),
            Some(temp.path())
        );
        let recorded = events.lock().expect("events");
        assert!(
            matches!(
                recorded.as_slice(),
                [UserEvent::ProjectIndexStatus {
                    project_root,
                    status,
                }] if project_root == &temp.path().display().to_string()
                    && status.state == gwt::ProjectIndexStatusState::Ready
                    && status.detail == "bootstrap status"
            ),
            "startup with a project must receive the bootstrap status event: {recorded:?}",
        );
    }

    #[test]
    fn write_browser_url_handoff_file_is_disabled_when_env_is_unset_or_blank() {
        // SPEC-1939 T-IDX-109/110: production paths must stay no-op when
        // the CI handoff env var is missing, otherwise startup races
        // could truncate user files.
        assert_eq!(
            super::write_browser_url_handoff_file(None, "http://127.0.0.1:1/"),
            super::BrowserUrlHandoffOutcome::Disabled,
        );
        assert_eq!(
            super::write_browser_url_handoff_file(Some(""), "http://127.0.0.1:1/"),
            super::BrowserUrlHandoffOutcome::Disabled,
        );
        assert_eq!(
            super::write_browser_url_handoff_file(Some("   "), "http://127.0.0.1:1/"),
            super::BrowserUrlHandoffOutcome::Disabled,
        );
    }

    #[test]
    fn write_browser_url_handoff_file_persists_url_to_target_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(tmp.path());
        let target = tmp.path().join("gwt-browser-url");
        let url = "http://127.0.0.1:44557/";

        let outcome = super::write_browser_url_handoff_file(Some(target.to_str().unwrap()), url);

        assert_eq!(
            outcome,
            super::BrowserUrlHandoffOutcome::Wrote(target.clone()),
        );
        let written = std::fs::read_to_string(&target).expect("read back");
        assert_eq!(
            written, url,
            "Playwright workflow reads this file; trailing newline / whitespace would break the URL"
        );
    }

    #[test]
    fn write_browser_url_handoff_file_reports_failure_when_target_directory_is_missing() {
        // Pointing at a path whose parent does not exist must not panic;
        // it should be reported as Failed so callers can log without
        // aborting startup.
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(tmp.path());
        let missing = tmp.path().join("does/not/exist/gwt-browser-url");

        let outcome =
            super::write_browser_url_handoff_file(Some(missing.to_str().unwrap()), "http://x/");

        match outcome {
            super::BrowserUrlHandoffOutcome::Failed(path, _reason) => {
                assert_eq!(path, missing);
            }
            other => panic!("expected Failed outcome, got {other:?}"),
        }
        assert!(
            !missing.exists(),
            "failure path must not leave a partial file behind",
        );
    }

    #[test]
    fn gui_front_door_launch_surface_shares_one_embedded_bundle_contract() {
        let surface = gui_front_door_launch_surface("http://127.0.0.1:44557/");
        let html = crate::embedded_web::index_html();
        let app_js = crate::embedded_web::app_js();

        // SPEC #2920 Phase 4: the launch surface now exposes only one
        // URL (the browser URL); the previous `webview_url` mirror was
        // removed alongside the wry WebView path.
        assert_eq!(surface.browser_url, "http://127.0.0.1:44557/");
        // Issue #4538: the single entrypoint is the route bootstrap, which
        // loads /app.js for Project routes.
        assert!(
            html.contains("<script type=\"module\" src=\"/frontend-bootstrap.js\"></script>")
                && include_str!("../web/frontend-bootstrap.js").contains("\"/app.js\""),
            "expected browser and native front door modes to point at the same embedded frontend bundle entrypoint",
        );
        assert!(
            !app_js.contains("window.__POC__"),
            "expected browser and native front door modes to avoid the retired PoC debug export",
        );
        assert!(
            app_js.contains("frontendUnits.socketTransport.connect();"),
            "expected the shared embedded bundle to bootstrap socket transport once for both front door modes",
        );
    }

    #[test]
    fn agent_roster_refresh_pacer_collapses_a_burst_into_one_deferred_refresh() {
        use crate::AgentRosterRefreshAdmission::{Covered, Defer, Now};
        let interval = crate::AGENT_ROSTER_REFRESH_INTERVAL;
        let root = PathBuf::from("/repo");
        let start = std::time::Instant::now();
        let mut paced = crate::AgentRosterRefreshPacer::default();
        let mut admit = |root: &Path, now| paced.admit(root, Default::default(), now);
        assert_eq!(admit(&root, start), Now);
        let later = start + std::time::Duration::from_secs(3);
        assert_eq!(
            admit(&root, later),
            Defer(interval - std::time::Duration::from_secs(3))
        );
        assert_eq!(admit(&root, later), Covered);
        assert_eq!(
            admit(Path::new("/other"), later),
            Now,
            "another project's first change refreshes at once"
        );
        let later = start + std::time::Duration::from_secs(4);
        assert_eq!(
            admit(Path::new("/other"), later),
            Defer(interval - std::time::Duration::from_secs(4)),
            "the projects' later refreshes run together and share one read"
        );
        // The deferred request arrives when the interval ends and runs.
        assert_eq!(admit(&root, start + interval), Now);
        assert_eq!(admit(&root, start + interval), Defer(interval));
    }

    /// Issue #8121: a project with a long past takes longer for each refresh.
    #[test]
    fn a_costly_roster_refreshes_less_often_until_a_seat_opens() {
        use crate::AgentRosterRefreshAdmission::{Covered, Defer, Now};
        let interval = crate::AGENT_ROSTER_REFRESH_INTERVAL;
        let seats = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let root = Path::new("/repo");
        let start = std::time::Instant::now();
        let mut pacer = crate::AgentRosterRefreshPacer::default();
        assert_eq!(pacer.admit(root, seats(&["a"]), start), Now);
        pacer.measured(root, interval / 300);
        assert_eq!(pacer.admit(root, seats(&["a"]), start), Defer(interval));
        assert_eq!(pacer.admit(root, seats(&["a"]), start + interval), Now);

        // Three times that share: every third interval.
        pacer.measured(root, interval / 300 * 3);
        let at = start + interval + interval / 2;
        assert_eq!(
            pacer.admit(root, seats(&["a"]), at),
            Defer(interval * 5 / 2)
        );
        assert_eq!(pacer.admit(root, seats(&["a"]), at), Covered);
        // A new seat doesn't wait for that, and its request is the sooner one.
        assert_eq!(
            pacer.admit(root, seats(&["a", "b"]), at),
            Defer(interval / 2)
        );
        assert_eq!(pacer.admit(root, seats(&["a", "b"]), at), Covered);
        let at = start + interval * 2;
        assert_eq!(pacer.admit(root, seats(&["a", "b"]), at), Now);
        assert_eq!(
            pacer.admit(root, seats(&["a", "b"]), at),
            Defer(interval * 3)
        );

        // However long one takes, the next one comes.
        let at = at + interval * 3;
        assert_eq!(pacer.admit(root, seats(&["a", "b"]), at), Now);
        pacer.measured(root, interval * 10);
        let longest = interval * crate::AGENT_ROSTER_REFRESH_MAX_INTERVALS;
        assert_eq!(pacer.admit(root, seats(&["a", "b"]), at), Defer(longest));
    }

    /// Issue #8121: a roster nobody looks at waits for the first page.
    #[test]
    fn an_unwatched_roster_refreshes_once_a_page_opens() {
        let [shown, hidden, closed] = ["/shown", "/hidden", "/closed"].map(Path::new);
        let mut rosters = crate::UnwatchedRosters::default();
        assert!(!rosters.hold(shown, true), "a page shows it");
        assert!(rosters.hold(hidden, false));
        assert!(rosters.hold(hidden, false));
        assert!(rosters.hold(closed, false));
        let nobody = |root: &Path| (root != closed).then_some(false);
        assert!(rosters.resume(nobody).is_empty(), "still no page");
        let opened = |_: &Path| Some(true);
        assert_eq!(
            rosters.resume(opened),
            [hidden],
            "a closed project is forgotten"
        );
        assert!(rosters.resume(opened).is_empty(), "one refresh is enough");
    }

    #[test]
    fn project_aggregate_refresh_pacer_shares_one_refresh_within_the_interval() {
        use tao::event_loop::ControlFlow;
        let interval = crate::PROJECT_AGGREGATE_REFRESH_INTERVAL;
        let start = std::time::Instant::now();
        let mut pacer = crate::ProjectAggregateRefreshPacer::default();
        assert!(pacer.admit(start), "the first batch refreshes at once");
        let mut settled = ControlFlow::Wait;
        pacer.bound_wait(&mut settled);
        assert_eq!(settled, ControlFlow::Wait, "nothing is owed yet");

        // A burst inside the interval is deferred to one wake-up at its end.
        pacer.observe(&tao::event::Event::UserEvent(UserEvent::StartupReady), None);
        assert!(!pacer.admit(start + interval / 4));
        assert!(!pacer.admit(start + interval / 2));

        // The loop may not sleep past the owed refresh, and keeps an earlier wake-up.
        let mut control_flow = ControlFlow::Wait;
        pacer.bound_wait(&mut control_flow);
        assert_eq!(control_flow, ControlFlow::WaitUntil(start + interval));
        let mut later = ControlFlow::WaitUntil(start + interval * 2);
        pacer.bound_wait(&mut later);
        assert_eq!(later, ControlFlow::WaitUntil(start + interval));
        let mut earlier = ControlFlow::WaitUntil(start + interval / 2);
        pacer.bound_wait(&mut earlier);
        assert_eq!(earlier, ControlFlow::WaitUntil(start + interval / 2));
        let mut exit = ControlFlow::Exit;
        pacer.bound_wait(&mut exit);
        assert_eq!(exit, ControlFlow::Exit);

        // The wake-up refreshes and clears the debt.
        assert!(pacer.admit(start + interval));
        let mut idle = ControlFlow::Wait;
        pacer.bound_wait(&mut idle);
        assert_eq!(idle, ControlFlow::Wait);
    }

    /// Issue #8121: an agent at work writes to its terminal all the time. That
    /// alone does not walk every stored window twenty times a second.
    #[test]
    fn terminal_output_alone_refreshes_the_aggregates_once_a_second() {
        use tao::event::Event;
        use tao::event_loop::ControlFlow;
        let output = Event::UserEvent(UserEvent::ProjectCompletion {
            context: refresh_test_context(PathBuf::from("repo"), 1),
            event: Box::new(UserEvent::DaemonRuntimeOutput {
                id: "p::agent".into(),
                data: b"thinking".to_vec(),
                preview_text: None,
            }),
        });
        let start = std::time::Instant::now();
        let step = crate::PROJECT_AGGREGATE_REFRESH_INTERVAL;
        let mut pacer = crate::ProjectAggregateRefreshPacer::default();
        let mut refreshes = 0;
        for turn in 0..100 {
            pacer.observe(&output, None);
            refreshes += u32::from(pacer.admit(start + step * turn));
        }
        assert_eq!(refreshes, 5, "five seconds of output");

        // What the output changed is still shown without another event.
        let last = start + crate::PROJECT_AGGREGATE_OUTPUT_INTERVAL * 5;
        assert!(pacer.admit(last));
        pacer.observe(&output, None);
        assert!(!pacer.admit(last + step));
        let mut wake = ControlFlow::Wait;
        pacer.bound_wait(&mut wake);
        assert_eq!(
            wake,
            ControlFlow::WaitUntil(last + crate::PROJECT_AGGREGATE_OUTPUT_INTERVAL)
        );

        // Anything else is shown as fast as before, also after output.
        pacer.observe(&Event::UserEvent(UserEvent::StartupReady), None);
        pacer.observe(&output, None);
        assert!(pacer.admit(last + step));
    }

    #[test]
    fn board_refresh_queue_runs_one_refresh_per_project_and_collapses_changes() {
        // Issue #4406: a burst of Board changes (file watcher + daemon) must
        // not stack refreshes; the ones during a refresh collapse into one.
        let mut queue = crate::BoardRefreshQueue::default();
        let root = refresh_test_context(std::path::PathBuf::from("repo"), 1);
        let views = queue.begin(&root).expect("first change starts a refresh");
        assert!(queue.begin(&root).is_none(), "a refresh is already running");
        assert!(queue.begin(&root).is_none());
        assert!(
            queue
                .begin(&refresh_test_context(
                    std::path::PathBuf::from("other-repo"),
                    1
                ))
                .is_some(),
            "projects refresh independently"
        );
        assert!(
            queue.finish(&root, views),
            "changes meanwhile rerun it once"
        );
        let views = queue.begin(&root).expect("the rerun starts");
        assert!(!queue.finish(&root, views), "no change, no rerun");
        queue.begin(&root).expect("old generation starts");
        let reopened = refresh_test_context(std::path::PathBuf::from("repo"), 2);
        let views = queue
            .begin(&reopened)
            .expect("new generation starts independently");
        assert!(
            !queue.finish(&root, Default::default()),
            "old completion cannot clear a new generation"
        );
        assert!(queue.begin(&reopened).is_none());
        assert!(queue.finish(&reopened, views));
    }

    fn drain_client_payloads(queue: &crate::embedded_server::ClientQueue) -> Vec<String> {
        let mut payloads = Vec::new();
        while let Some(payload) = queue.try_recv() {
            payloads.push(payload);
        }
        payloads
    }

    #[test]
    fn frontend_sync_events_reply_only_to_connecting_client() {
        let tabs = vec![sample_project_tab_with_window(
            "tab-1",
            "shell-1",
            WindowPreset::Shell,
            WindowProcessStatus::Ready,
        )];
        let workspace = app_state_view_from_parts(&tabs, Some("tab-1"), &[]);
        let snapshot = b"hello from terminal".to_vec();
        let expected_snapshot =
            base64::engine::general_purpose::STANDARD.encode(snapshot.as_slice());

        let events = build_frontend_sync_events(
            "browser-1",
            workspace,
            vec![(
                "tab-1::shell-1".to_string(),
                WindowProcessStatus::Ready,
                "Shell ready".to_string(),
            )],
            vec![("tab-1::shell-1".to_string(), snapshot, None)],
            None,
            Some(UpdateState::UpToDate { checked_at: None }),
        );

        assert_eq!(events.len(), 5);
        assert!(events.iter().all(|event| {
            matches!(&event.target, DispatchTarget::Client(client_id) if client_id == "browser-1")
        }));
        assert!(matches!(
            &events[0].event,
            gwt::BackendEvent::WorkspaceState { .. }
        ));
        assert!(events.iter().any(|event| matches!(
            &event.event,
            gwt::BackendEvent::TerminalStatus { id, status, detail, .. }
                if id == "tab-1::shell-1"
                    && *status == WindowProcessStatus::Ready
                    && detail.as_deref() == Some("Shell ready")
        )));
        assert!(events.iter().any(|event| matches!(
            &event.event,
            gwt::BackendEvent::TerminalSnapshot { id, data_base64 }
                if id == "tab-1::shell-1" && data_base64 == &expected_snapshot
        )));
        assert!(events.iter().any(|event| matches!(
            &event.event,
            gwt::BackendEvent::LaunchWizardState { wizard: None }
        )));
        assert!(events.iter().any(|event| matches!(
            &event.event,
            gwt::BackendEvent::UpdateState(UpdateState::UpToDate { checked_at: None })
        )));
    }

    #[test]
    fn client_hub_dispatch_keeps_frontend_sync_events_client_scoped() {
        let clients = ClientHub::default();
        let primary = clients.register("primary".to_string());
        let secondary = clients.register("secondary".to_string());
        let tabs = vec![sample_project_tab_with_window(
            "tab-1",
            "shell-1",
            WindowPreset::Shell,
            WindowProcessStatus::Ready,
        )];
        let workspace = app_state_view_from_parts(&tabs, Some("tab-1"), &[]);
        let mut events =
            build_frontend_sync_events("primary", workspace, Vec::new(), Vec::new(), None, None);
        events.push(transport_all(gwt::BackendEvent::ProjectOpenError {
            message: "shared".to_string(),
            request_id: None,
        }));

        clients.dispatch(events);

        let primary_payloads = drain_client_payloads(&primary);
        let secondary_payloads = drain_client_payloads(&secondary);

        assert_eq!(primary_payloads.len(), 3);
        assert_eq!(secondary_payloads.len(), 1);
        assert!(primary_payloads
            .iter()
            .any(|payload| payload.contains("\"kind\":\"workspace_state\"")));
        assert!(primary_payloads
            .iter()
            .any(|payload| payload.contains("\"kind\":\"launch_wizard_state\"")));
        assert!(primary_payloads
            .iter()
            .any(|payload| payload.contains("\"kind\":\"project_open_error\"")));
        assert!(secondary_payloads
            .iter()
            .all(|payload| payload.contains("\"kind\":\"project_open_error\"")));
        assert!(!secondary_payloads
            .iter()
            .any(|payload| payload.contains("\"kind\":\"workspace_state\"")));
    }

    #[test]
    fn hook_forward_authorized_accepts_matching_bearer_token() {
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer secret-token"),
        );

        assert!(hook_forward_authorized(&headers, "secret-token"));
        assert!(!hook_forward_authorized(&headers, "other-token"));
    }

    // SPEC-2013 FR-011: `ProjectTabView` の `running_agent_count` /
    // `running_agents` は agent preset (Agent / Claude / Codex もしくは
    // `agent_id` 設定済み) かつ `WindowState::Running` の window のみを
    // 集計し、shell preset の Running 窓や agent の Stopped 窓を含めない。
    #[test]
    fn project_tab_view_running_agents_counts_only_agent_preset_running_windows() {
        fn tab_with_windows(tab_id: &str, windows: Vec<PersistedWindowState>) -> ProjectTabRuntime {
            let mut persisted = empty_workspace_state();
            persisted.next_z_index = (windows.len() as u32).saturating_add(1);
            persisted.windows = windows;
            ProjectTabRuntime {
                id: tab_id.to_string(),
                title: "Repo".to_string(),
                project_root: PathBuf::from("E:/gwt/test-repo"),
                kind: gwt::ProjectKind::Git,
                workspace: WindowRegistry::from_persisted(persisted),
                migration_pending: false,
                main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
            }
        }

        let mut shell_running = sample_window(WindowPreset::Shell, WindowProcessStatus::Running);
        shell_running.id = "shell-1".to_string();
        let mut agent_running = sample_window(WindowPreset::Claude, WindowProcessStatus::Running);
        agent_running.id = "claude-1".to_string();
        agent_running.dynamic_title = Some("claude (live)".to_string());
        agent_running.dynamic_title_detail = Some("feature/foo".to_string());
        let mut agent_stopped = sample_window(WindowPreset::Codex, WindowProcessStatus::Stopped);
        agent_stopped.id = "codex-1".to_string();
        let mut tagged_window = sample_window(WindowPreset::Shell, WindowProcessStatus::Running);
        tagged_window.id = "shell-with-agent-id".to_string();
        tagged_window.agent_id = Some("custom-agent".to_string());
        tagged_window.purpose_title = Some("Custom Pane".to_string());

        let tab_with_agents = tab_with_windows(
            "tab-with-agents",
            vec![shell_running, agent_running, agent_stopped, tagged_window],
        );
        let mut tab_no_agents_windows =
            sample_window(WindowPreset::Shell, WindowProcessStatus::Running);
        tab_no_agents_windows.id = "shell-only".to_string();
        let tab_no_agents = tab_with_windows("tab-no-agents", vec![tab_no_agents_windows]);

        let view = app_state_view_from_parts(
            &[tab_with_agents, tab_no_agents],
            Some("tab-with-agents"),
            &[],
        );

        let agent_tab = view
            .tabs
            .iter()
            .find(|tab| tab.id == "tab-with-agents")
            .expect("agent tab present");
        assert_eq!(
            agent_tab.running_agent_count, 2,
            "agent preset Running + agent_id-tagged Running が 2 件 (shell Running と agent Stopped は除外) であること"
        );
        assert_eq!(agent_tab.running_agents.len(), 2);
        let claude_summary = agent_tab
            .running_agents
            .iter()
            .find(|summary| summary.display_name == "claude (live)")
            .expect("claude summary uses dynamic_title");
        assert_eq!(claude_summary.branch.as_deref(), Some("feature/foo"));
        let custom_summary = agent_tab
            .running_agents
            .iter()
            .find(|summary| summary.display_name == "Custom Pane")
            .expect("agent_id-tagged summary falls back to purpose_title");
        assert_eq!(custom_summary.branch, None);

        let bare_tab = view
            .tabs
            .iter()
            .find(|tab| tab.id == "tab-no-agents")
            .expect("non-agent tab present");
        assert_eq!(bare_tab.running_agent_count, 0);
        assert!(bare_tab.running_agents.is_empty());
    }

    // SPEC-2013 FR-011 wire contract: `ProjectTabView` の serialize 結果は
    // `running_agent_count` と `running_agents` の 2 フィールドを必ず含む。
    // frontend は両フィールドの存在を前提に modal 表示判定を行うため、
    // shape を test で固定する。
    #[test]
    fn project_tab_view_serializes_running_agents_and_log_scope_fields() {
        let view = gwt::ProjectTabView {
            id: "tab-1".to_string(),
            project_key: "0123456789abcdef".to_string(),
            title: "Repo".to_string(),
            project_root: "/tmp/repo".to_string(),
            place_names: Vec::new(),
            project_scope: "0123456789abcdef".to_string(),
            kind: gwt::ProjectKind::Git,
            workspace: gwt::WorkspaceView {
                windows: Vec::new(),
                work_items: Vec::new(),
                launches: Vec::new(),
                not_resumed: Vec::new(),
            },
            execution: None,
            running_agent_count: 1,
            running_agents: vec![gwt::RunningAgentSummary {
                display_name: "claude".to_string(),
                branch: Some("feature/x".to_string()),
            }],
        };
        let serialized = serde_json::to_value(&view).expect("serialize");
        assert_eq!(
            serialized["project_scope"],
            serde_json::json!("0123456789abcdef")
        );
        assert_eq!(serialized["project_key"], "0123456789abcdef");
        assert_eq!(serialized["running_agent_count"], serde_json::json!(1));
        assert_eq!(
            serialized["running_agents"],
            serde_json::json!([{ "display_name": "claude", "branch": "feature/x" }])
        );
    }

    #[test]
    fn restored_agent_window_is_not_fresh_started_by_non_agent_path() {
        // Issue #2942: agent panes are restored by the resume path, not the
        // fresh-start path, so they are excluded regardless of status.
        assert!(!should_auto_start_restored_window(&sample_window(
            WindowPreset::Claude,
            WindowProcessStatus::Exited,
        )));
        assert!(!should_auto_start_restored_window(&sample_window(
            WindowPreset::Agent,
            WindowProcessStatus::Stopped,
        )));
    }

    #[test]
    fn restored_non_agent_process_window_is_auto_started_regardless_of_status() {
        // Issue #2942: a persisted process window was not explicitly closed
        // (closing removes it), so it must restart even after being paused to
        // `Stopped` on restore — status no longer gates the decision.
        assert!(should_auto_start_restored_window(&sample_window(
            WindowPreset::Shell,
            WindowProcessStatus::Running,
        )));
        assert!(should_auto_start_restored_window(&sample_window(
            WindowPreset::Shell,
            WindowProcessStatus::Stopped,
        )));
        assert!(should_auto_start_restored_window(&sample_window(
            WindowPreset::Shell,
            WindowProcessStatus::Starting,
        )));
        // Non-process surfaces never auto-start.
        assert!(!should_auto_start_restored_window(&sample_window(
            WindowPreset::Branches,
            WindowProcessStatus::Ready,
        )));
    }

    fn sample_project_tab_with_window(
        tab_id: &str,
        raw_window_id: &str,
        preset: WindowPreset,
        status: WindowProcessStatus,
    ) -> ProjectTabRuntime {
        let mut persisted = empty_workspace_state();
        let mut window = sample_window(preset, status);
        window.id = raw_window_id.to_string();
        persisted.windows.push(window);
        persisted.next_z_index = 2;
        ProjectTabRuntime {
            id: tab_id.to_string(),
            title: "Repo".to_string(),
            project_root: PathBuf::from("E:/gwt/test-repo"),
            kind: gwt::ProjectKind::Git,
            workspace: WindowRegistry::from_persisted(persisted),
            migration_pending: false,
            main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
        }
    }

    fn sample_active_agent_session(tab_id: &str, window_id: &str) -> ActiveAgentSession {
        ActiveAgentSession {
            window_id: window_id.to_string(),
            session_id: "session-1".to_string(),
            agent_id: "codex".to_string(),
            branch_name: "feature/test".to_string(),
            display_name: "Codex".to_string(),
            worktree_path: PathBuf::from("E:/gwt/test-repo"),
            agent_project_root: "E:/gwt/test-repo".to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: tab_id.to_string(),
        }
    }

    fn sample_project_tab(
        tab_id: &str,
        title: &str,
        project_root: PathBuf,
        kind: ProjectKind,
        presets: &[WindowPreset],
    ) -> ProjectTabRuntime {
        let mut workspace = WindowRegistry::from_persisted(empty_workspace_state());
        for preset in presets {
            let _ = workspace.add_window(*preset);
        }
        ProjectTabRuntime {
            id: tab_id.to_string(),
            title: title.to_string(),
            project_root,
            kind,
            workspace,
            migration_pending: false,
            main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
        }
    }

    fn sample_runtime(
        temp_root: &Path,
        tabs: Vec<ProjectTabRuntime>,
        active_tab_id: Option<&str>,
    ) -> AppRuntime {
        sample_runtime_with_events(temp_root, tabs, active_tab_id).0
    }

    fn wait_for_active_work_projection(runtime: &mut AppRuntime) -> gwt::ActiveWorkProjectionView {
        let tab_id = runtime
            .active_tab_id
            .clone()
            .expect("active tab for projection completion");
        let recorded_events = match &runtime.proxy {
            AppEventProxy::Stub(events) => events.clone(),
            AppEventProxy::Real(_)
            | AppEventProxy::Project { .. }
            | AppEventProxy::Notifying { .. } => {
                panic!("test runtime must use a stub event proxy")
            }
        };
        loop {
            let completion = {
                let mut events = recorded_events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                events
                    .iter()
                    .position(|event| {
                        matches!(
                            recorded_project_payload(event),
                            UserEvent::ActiveWorkProjectionPrepared(_)
                        )
                    })
                    .map(|index| events.remove(index))
            };
            if let Some(UserEvent::ActiveWorkProjectionPrepared(completion)) =
                completion.and_then(|event| runtime.accept_project_completion(event))
            {
                let commit = runtime.handle_active_work_projection_prepared(*completion);
                if commit.prepared_dispatch.is_some() {
                    return runtime
                        .project_state_for_tab(&tab_id)
                        .unwrap()
                        .active_work_projection_cache
                        .borrow()
                        .get(&tab_id)
                        .cloned()
                        .expect("committed active Work projection");
                }
            }
            // test-hygiene: allow-short-duration Polling interval; the observed condition decides.
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn sample_runtime_with_events(
        temp_root: &Path,
        tabs: Vec<ProjectTabRuntime>,
        active_tab_id: Option<&str>,
    ) -> (AppRuntime, Arc<Mutex<Vec<UserEvent>>>) {
        let (proxy, events) = AppEventProxy::stub();
        let sessions_dir = temp_root.join("sessions");
        let log_dir = temp_root.join("logs");
        fs::create_dir_all(&sessions_dir).expect("create sessions dir");
        fs::create_dir_all(&log_dir).expect("create log dir");
        let launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
            &sessions_dir,
            sample_wizard_agent_options(),
        );
        let blocking_tasks = BlockingTaskSpawner::thread();
        let persist_dispatcher = Arc::new(
            crate::app_runtime::persist_dispatcher::PersistDispatcher::new(&blocking_tasks),
        );
        let (mut project_tab_incarnations, _) =
            crate::app_runtime::initial_project_tab_incarnations(&tabs);
        // Historical wizard fixtures use generations 1..; production boot
        // uniqueness is verified directly by the project navigation tests.
        let mut next_project_incarnation = 1;
        for tab in &tabs {
            project_tab_incarnations
                .get_mut(&tab.id)
                .unwrap()
                .generation = next_project_incarnation;
            next_project_incarnation += 1;
        }
        let mut runtime = AppRuntime {
            mobile_host: Default::default(),
            test_project_owners: HashMap::new(),
            _runtime_namespace_gc: None,
            scheduler_review_dispatch_windows: std::collections::HashSet::new(),
            tabs,
            active_tab_id: active_tab_id.map(str::to_owned),
            project_states: crate::app_runtime::initial_project_states(&project_tab_incarnations),
            project_tab_incarnations,
            next_project_incarnation,
            project_navigation_request: 0,
            pending_project_navigation: None,
            project_picker: Default::default(),
            project_route: Default::default(),
            project_aggregates: Default::default(),
            sent_side_list: None,
            sent_standings: HashMap::new(),
            agent_rests: HashMap::new(),
            task_sites: Default::default(),
            notices: Default::default(),
            board_copies_looked_at: Default::default(),
            next_project_aggregate_revision: 0,
            notification_coordinator: Default::default(),
            recent_projects: Vec::new(),
            profile_selections: HashMap::new(),
            profile_config_path: Some(temp_root.join("profile-config.toml")),
            runtimes: HashMap::new(),
            window_details: HashMap::new(),
            launch_error_terminal_details: HashMap::new(),
            window_lookup: HashMap::new(),
            window_lifecycle_generations: Arc::new(Mutex::new(HashMap::new())),
            board_all_view_windows: std::collections::HashSet::new(),

            session_state_path: temp_root.join("session-state.json"),
            log_dir,
            project_log_router: None,
            project_log_scopes: HashMap::new(),
            proxy,
            blocking_tasks,
            hook_doctor_in_flight: Default::default(),
            coalesced_reads: Default::default(),
            agent_maintenance: Default::default(),
            sessions_dir,
            launch_wizard_cache,

            pending_launch_feedback_contexts: HashMap::new(),
            pending_launch_delivery_acks: HashMap::new(),
            pending_launch_completions: HashMap::new(),
            scheduler_launch_deliveries: HashMap::new(),
            scheduler_launch_failure_causes: HashMap::new(),
            scheduler_launch_preparations: std::collections::HashSet::new(),
            scheduler_launch_attempts: std::collections::HashMap::new(),
            scheduler_stale_retry_at: HashMap::new(),
            scheduler_cleanup_retries: HashMap::new(),
            scheduler_launch_queue: Vec::new(),
            scheduler_materializer_id: "main-test-materializer".to_string(),
            scheduler_fallback_commit_timeout:
                crate::app_runtime::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
            scheduler_profile_saves: HashMap::new(),
            scheduler_control_lanes: HashMap::new(),
            runtime_hook_agent_failures_in_flight: HashMap::new(),
            // Issue #3676 AC-2: fail-open in tests so ambient credential
            // state never decides a launch.
            scheduler_provider_auth_probe: |_| gwt::scheduler::ProviderAuthState::Unknown,
            daemon_supervisor: Arc::new(gwt::daemon_supervisor::DaemonSupervisor::disabled()),
            pending_workspace_resume_contexts: HashMap::new(),
            pending_continue_work: HashMap::new(),
            pending_fresh_execution_launches: HashMap::new(),

            inflight_launches: HashMap::new(),
            permission_check_wizards: HashMap::new(),
            window_launches: HashMap::new(),
            not_resumed: HashMap::new(),
            initial_launch_workers: HashMap::new(),
            project_open_started: None,
            pending_startup_pm_tabs: Vec::new(),
            pending_pm_launch_retry_tabs: Vec::new(),
            pm_tabs_without_a_tool: Vec::new(),
            pms_without_an_answer: Default::default(),
            pending_frontend_ready_snapshots: Vec::new(),
            gui_slice_continue_queued: false,
            deferred_scheduler_launches: None,
            startup_generation_reaper_pending: false,
            startup_worktree_inventories: HashMap::new(),
            pending_auto_resume_sources: HashMap::new(),
            pending_startup_restore_log: None,
            pending_restore_summaries: Vec::new(),
            restore_launch_windows: HashMap::new(),
            launch_first_message: Default::default(),
            pending_startup_auto_resume_sessions: Vec::new(),
            startup_admission_session_ids: Default::default(),
            startup_auto_resume_ready_pending: false,
            home_start: Default::default(),
            startup_restore_drain_phase: None,
            update_resume_tab_ids: std::collections::HashSet::new(),
            update_drain_released_projects: Vec::new(),
            pending_update_resume_notice: None,
            active_agent_sessions: HashMap::new(),
            pool_account_logins: HashMap::new(),
            phone_pages: Default::default(),
            decision_answers_sent: Default::default(),
            decision_answers_in_flight: Default::default(),
            decision_answers_held: Default::default(),
            overall_pm: Default::default(),
            decision_answer_sequence: 0,
            waiting_decisions: Default::default(),
            terminal_close_candidates: HashMap::new(),
            windows_seen_before_a_stop: HashMap::new(),
            terminal_convergence_scan_in_flight: false,
            idle_seats_checked_at: None,
            update_drain_scan_in_flight: false,
            quiet_executions: Default::default(),
            update_hours: Default::default(),
            automatic_update_watch: Default::default(),
            project_marks: Default::default(),
            update_drain_host_blockers: None,
            github_limit: Default::default(),
            github_sign_in: Default::default(),
            github_app_stop: Default::default(),
            terminal_close_grace: std::time::Duration::from_secs(60),
            work_known_branch_refs: HashMap::new(),
            work_dirty_branches: HashMap::new(),
            work_live_process_branches: HashMap::new(),
            work_merge_status_cache: Default::default(),
            work_merge_scan_queue: Default::default(),
            work_cleanup_ready_branches: HashMap::new(),
            work_tip_subjects: HashMap::new(),
            work_pr_titles: HashMap::new(),
            work_ai_summaries: HashMap::new(),
            session_ledger_cache: Arc::new(Mutex::new(
                crate::session_ledger_cache::SessionLedgerCache::new(),
            )),
            active_work_projection_refresh: std::cell::RefCell::new(
                super::app_runtime::ActiveWorkProjectionRefreshBroker::default(),
            ),
            roster_ledger_reads: Arc::default(),
            active_work_session_ledger_cache: Arc::new(Mutex::new(
                crate::session_ledger_cache::SessionLedgerCache::new(),
            )),
            last_work_events_ingest: std::cell::RefCell::new(HashMap::new()),
            work_events_ingest_queue: Arc::new(
                crate::work_events_ingest::WorkEventsIngestQueue::default(),
            ),
            deferred_work_events_ingests: Default::default(),
            work_ai_summaries_due: Default::default(),
            last_work_pr_titles_scan: std::cell::RefCell::new(HashMap::new()),
            local_worktree_branches: std::cell::RefCell::new(HashMap::new()),
            window_pty_statuses: HashMap::new(),
            window_output_bytes: HashMap::new(),
            pending_runtime_outputs: HashMap::new(),
            remote_terminal_previews: HashMap::new(),
            window_last_output_at: HashMap::new(),
            window_hook_states: HashMap::new(),
            window_approval_waiting: std::collections::HashMap::new(),
            approval_settle_epoch: 0,
            recoverable_agent_error_windows: std::collections::HashSet::new(),
            provider_quota_holds: std::collections::HashMap::new(),
            provider_quota_candidates: std::collections::HashMap::new(),
            provider_api_error_holds: std::collections::HashMap::new(),
            window_early_stops: std::collections::HashMap::new(),
            released_provider_quota_notices: std::collections::HashMap::new(),
            provider_usage_accounts: Vec::new(),
            last_agent_activity: std::collections::HashMap::new(),
            last_scheduler_heartbeat: std::collections::HashMap::new(),
            agent_capability_issuer: None,
            agent_capability_tokens: HashMap::new(),
            issue_link_cache_dir: gwt_core::paths::gwt_cache_dir(),
            knowledge_related_snapshot: Default::default(),
            knowledge_monitor_snapshot: Default::default(),
            issue_client_factory: crate::app_runtime::default_issue_client_factory(),
            pending_update: None,
            update_check_in_flight: false,
            update_download_in_flight: None,
            update_download_cancel: None,
            update_download_retry: None,
            automatic_update_retry: None,
            pending_update_version_resolutions: Default::default(),
            last_download_manifest: None,
            deferred_update_discovery: None,
            attachment_uploads: AttachmentUploadStore::new(temp_root.join("attachment-uploads")),
            persist_dispatcher,

            server_url: None,
            usage_refresh: None,
            image_paste_sequence: std::sync::atomic::AtomicU64::new(0),
            agent_backend_probe_generation: 0,
            migrations_running: HashMap::new(),
            agent_backend_latest_probe_generations: HashMap::new(),
        };
        runtime.rebuild_window_lookup();
        runtime.seed_window_pty_statuses();
        runtime.seed_fixture_project_views();
        (runtime, events)
    }

    fn sample_launch_wizard_session(tab_id: &str, project_root: &Path) -> LaunchWizardSession {
        LaunchWizardSession {
            project_context: crate::app_runtime::ProjectContext {
                tab_id: tab_id.to_string(),
                project_key: gwt_core::paths::resolve_project_scope(project_root).hash,
                generation: 1,
                project_root: project_root.to_path_buf(),
            },
            tab_id: tab_id.to_string(),
            wizard_id: "wizard-1".to_string(),
            wizard: LaunchWizardState::open_loading(
                LaunchWizardContext {
                    selected_branch: BranchListEntry {
                        name: "feature/demo".to_string(),
                        scope: BranchScope::Local,
                        is_head: false,
                        upstream: None,
                        ahead: 0,
                        behind: 0,
                        last_commit_date: None,
                        cleanup_ready: true,
                        cleanup: BranchCleanupInfo::default(),
                        resume: gwt::BranchResumeInfo::unavailable(),
                        start_work_eligibility: None,
                    },
                    normalized_branch_name: "feature/demo".to_string(),
                    worktree_path: None,
                    quick_start_root: project_root.to_path_buf(),
                    live_sessions: Vec::new(),
                    docker_context: None,
                    docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
                    linked_issue_number: Some(42),
                    linked_issue_kind: None,
                    ultracode_supported: false,
                    claude_workflows_enabled: false,
                },
                Vec::new(),
            ),
            workspace_resume_context: None,
            agent_kanban_target: None,
            auto_submit_after_runtime_resolution: None,
            scheduler_profile_save: None,
            scheduler_launch_issue_number: None,
            origin: super::app_runtime::LaunchWizardOrigin::ManualLaunchAgent,
            manual_holder_intent: None,
        }
    }

    fn sample_branch_entry(name: &str) -> BranchListEntry {
        BranchListEntry {
            name: name.to_string(),
            scope: BranchScope::Local,
            is_head: false,
            upstream: None,
            ahead: 0,
            behind: 0,
            last_commit_date: None,
            cleanup_ready: true,
            cleanup: BranchCleanupInfo::default(),
            resume: gwt::BranchResumeInfo::unavailable(),
            start_work_eligibility: None,
        }
    }

    fn sample_wizard_agent_options() -> Vec<AgentOption> {
        vec![AgentOption {
            id: "codex".to_string(),
            name: "Codex".to_string(),
            available: true,
            installed_version: Some("0.110.0".to_string()),
            custom_agent: None,
        }]
    }

    fn sample_wizard_stale_agent_options() -> Vec<AgentOption> {
        let (command, default_args) = if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "echo".to_string(), "ok".to_string()],
            )
        } else {
            ("/bin/echo".to_string(), vec!["ok".to_string()])
        };
        vec![
            AgentOption {
                id: "claude".to_string(),
                name: "Claude Code".to_string(),
                available: false,
                installed_version: None,
                custom_agent: None,
            },
            AgentOption {
                id: "echo-agent".to_string(),
                name: "Echo Agent".to_string(),
                available: true,
                installed_version: Some("test".to_string()),
                custom_agent: Some(gwt_agent::CustomCodingAgent {
                    id: "echo-agent".to_string(),
                    display_name: "Echo Agent".to_string(),
                    agent_type: gwt_agent::custom::CustomAgentType::Command,
                    command,
                    default_args,
                    mode_args: None,
                    skip_permissions_args: Vec::new(),
                    env: HashMap::new(),
                    supports_resume_picker: false,
                }),
            },
        ]
    }

    fn sample_wizard_quick_start_entry(live_window_id: Option<&str>) -> QuickStartEntry {
        QuickStartEntry {
            session_id: "gwt-session-1".to_string(),
            agent_id: "codex".to_string(),
            tool_label: "Codex".to_string(),
            model: Some("gpt-5.5".to_string()),
            reasoning: Some("high".to_string()),
            resume_session_id: Some("resume-1".to_string()),
            live_window_id: live_window_id.map(str::to_string),
            skip_permissions: true,
            codex_fast_mode: true,
            codex_speed: Default::default(),
            runtime_target: LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: DockerLifecycleIntent::Connect,
            linked_issue_number: None,
        }
    }

    fn sample_focus_launch_wizard_session(
        tab_id: &str,
        project_root: &Path,
        live_window_id: Option<&str>,
    ) -> LaunchWizardSession {
        LaunchWizardSession {
            project_context: crate::app_runtime::ProjectContext {
                tab_id: tab_id.to_string(),
                project_key: gwt_core::paths::resolve_project_scope(project_root).hash,
                generation: 1,
                project_root: project_root.to_path_buf(),
            },
            tab_id: tab_id.to_string(),
            wizard_id: "wizard-focus".to_string(),
            wizard: LaunchWizardState::open_with(
                LaunchWizardContext {
                    selected_branch: sample_branch_entry("feature/demo"),
                    normalized_branch_name: "feature/demo".to_string(),
                    worktree_path: Some(project_root.to_path_buf()),
                    quick_start_root: project_root.to_path_buf(),
                    live_sessions: Vec::new(),
                    docker_context: None,
                    docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
                    linked_issue_number: Some(42),
                    linked_issue_kind: None,
                    ultracode_supported: false,
                    claude_workflows_enabled: false,
                },
                sample_wizard_agent_options(),
                vec![sample_wizard_quick_start_entry(live_window_id)],
            ),
            workspace_resume_context: None,
            agent_kanban_target: None,
            auto_submit_after_runtime_resolution: None,
            scheduler_profile_save: None,
            scheduler_launch_issue_number: None,
            origin: super::app_runtime::LaunchWizardOrigin::ManualLaunchAgent,
            manual_holder_intent: None,
        }
    }

    fn window_id_for_preset(
        runtime: &AppRuntime,
        tab_id: &str,
        preset: WindowPreset,
        ordinal: usize,
    ) -> String {
        let tab = runtime.tab(tab_id).expect("tab");
        let raw_id = tab
            .workspace
            .persisted()
            .windows
            .iter()
            .filter(|window| window.preset == preset)
            .nth(ordinal)
            .map(|window| window.id.clone())
            .expect("window");
        combined_window_id(tab_id, &raw_id)
    }

    fn wait_for_recorded_event(
        label: &str,
        events: &Arc<Mutex<Vec<UserEvent>>>,
        predicate: impl Fn(&[UserEvent]) -> bool,
    ) {
        // SPEC #4740: the recorded event decides the verdict. A runtime that
        // never records it is stopped by the shared hang guard.
        let started = std::time::Instant::now();
        loop {
            {
                let events = events.lock().expect("event log");
                if predicate(&events) {
                    return;
                }
            }
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the recorded event decides the verdict.
            if started.elapsed() >= gwt_core::deadline_budget::HANG_GUARD {
                break;
            }
            // test-hygiene: allow-short-duration Polling interval inside bounded loops; the observed condition decides.
            std::thread::sleep(Duration::from_millis(25));
        }
        let snapshot = events.lock().expect("event log").clone();
        panic!("timed out waiting for {label}: {snapshot:?}");
    }

    fn take_project_navigation_completion(
        events: &Arc<Mutex<Vec<UserEvent>>>,
    ) -> ProjectNavigationPrepared {
        wait_for_recorded_event("project navigation completion", events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ProjectNavigationPrepared(_)
                )
            })
        });
        let mut events = events.lock().expect("event log");
        let index = events
            .iter()
            .position(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ProjectNavigationPrepared(_)
                )
            })
            .expect("project navigation completion");
        match events.remove(index) {
            UserEvent::ProjectNavigationPrepared(prepared) => *prepared,
            _ => unreachable!("matched project navigation completion"),
        }
    }

    #[test]
    fn frontend_sync_events_replay_status_wizard_and_pending_update() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::NonRepo,
            &[WindowPreset::Board],
        );
        let (mut runtime, _recorded_events) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        let window_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Board, 0);
        runtime
            .window_details
            .insert(window_id.clone(), "Paused".to_string());
        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-1", &repo));
        runtime.pending_update = Some(gwt_core::update::UpdateState::UpToDate { checked_at: None });

        let events = runtime.frontend_project_sync_events("client-1", &runtime.test_context());

        assert!(matches!(
            events.get(1),
            Some(event)
                if matches!(&event.target, DispatchTarget::Client(client_id) if client_id == "client-1")
                    && matches!(event.event, BackendEvent::WorkspaceState { .. })
        ));
        assert!(events.iter().any(|event| {
            matches!(
                &event.event,
                BackendEvent::TerminalStatus { id, status, detail, .. }
                    if id == &window_id
                        && *status == WindowProcessStatus::Ready
                        && detail.as_deref() == Some("Paused")
            )
        }));
        assert!(events.iter().any(|event| matches!(
            event.event,
            BackendEvent::LaunchWizardState { wizard: Some(_) }
        )));
        assert!(events.iter().any(|event| matches!(
            event.event,
            BackendEvent::UpdateState(gwt_core::update::UpdateState::UpToDate { .. })
        )));
    }

    #[test]
    fn cli_update_resolution_refuses_changed_staging_without_download() {
        let home = tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (proxy, events) = AppEventProxy::stub();
        super::spawn_update_apply_resolution(
            proxy,
            gwt_core::update::UpdateState::Available {
                current: "1.0.0".into(),
                latest: "2.0.0".into(),
                release_url: String::new(),
                asset_url: None,
                checked_at: gwt_core::timestamp::UtcTimestamp::now(),
            },
            super::UPDATE_CONTROL_CLIENT_ID.into(),
            "Restart now",
            "restart_now",
        );
        wait_for_recorded_event("CLI staging refusal", &events, |events| !events.is_empty());
        let mut events = events.lock().unwrap();
        assert!(
            matches!(events.pop(), Some(UserEvent::UpdateApplyResolutionFailed(
            OutboundEvent {target: DispatchTarget::All,
                event: BackendEvent::UpdateApplyError {reason: Some(reason), ..}, ..}
        )) if reason.contains("staged update changed")),
            "an accepted CLI request must fail visibly when its staged payload changes"
        );
    }

    #[test]
    fn automatic_update_global_off_blocks_queued_download_and_commit() {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(&repo),
            &gwt::SchedulerPrefs {
                autonomous_mode: true,
                ..Default::default()
            },
        )
        .unwrap();
        let legacy_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&fs::read(&legacy_path).unwrap()).unwrap();
        legacy["auto_apply_updates"] = serde_json::json!(true);
        fs::write(&legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let config = gwt_core::paths::gwt_config_path();
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(config, "auto_apply_updates = false\n").unwrap();
        let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let state = gwt_core::update::UpdateState::Available {
            current: "9.0.0".into(),
            latest: "99.0.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/gwt.tar.gz".into()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        assert!(
            !super::admit_update_download(
                &mut runtime,
                &state,
                crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
            )
            .0
        );
        let payload = temp.path().join("prepared");
        fs::write(&payload, "payload").unwrap();
        let manifest = gwt_core::update::PendingUpdateManifest {
            version: "99.0.0".into(),
            asset_url: "https://example.invalid/gwt.tar.gz".into(),
            payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
            downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let mut admission = crate::update_front_door::UpdateApplyAdmission::default();
        assert!(admission.begin_resolution());
        let (admitted, events) = super::admit_prepared_update(
            &mut runtime,
            &manifest,
            &mut admission,
            crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID,
        );
        assert!(!admitted);
        assert!(
            events.is_empty(),
            "no automatic hold needs another cancellation"
        );
        assert!(!runtime.agent_maintenance.app_update_committing);

        gwt::update_settings::set(Some(true)).unwrap();
        gwt_core::update::persist_update_apply_result(&gwt_core::update::UpdateApplyResult {
            outcome: gwt_core::update::UpdateApplyOutcome::Failure,
            from_version: "9.0.0".into(),
            to_version: manifest.version.clone(),
            observed_version: "9.0.0".into(),
            attempt: 1,
            recorded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            message: Some("previous helper failed".into()),
            notify_on_gui_startup: false,
            target_exe: None,
        })
        .unwrap();
        assert!(admission.begin_resolution());
        assert!(
            !super::admit_prepared_update(
                &mut runtime,
                &manifest,
                &mut admission,
                crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID,
            )
            .0,
            "a restored drain must not auto-apply the known failed version"
        );
        // An agent tool is being updated: gwt does not restart, and the page
        // that pressed "Restart now" hears so (installer-and-update AC-124).
        runtime.agent_maintenance.busy = true;
        assert!(admission.begin_resolution());
        let (admitted, events) =
            super::admit_prepared_update(&mut runtime, &manifest, &mut admission, "manual");
        assert!(!admitted);
        assert!(matches!(
            events.as_slice(),
            [OutboundEvent {
                target: DispatchTarget::Client(client),
                event: BackendEvent::UpdateApplyError { stage: Some(stage), reason: Some(reason), .. },
                ..
            }] if client == "manual" && stage == "Restart now" && reason.contains("maintenance")
        ));
        runtime.agent_maintenance.busy = false;
        assert!(admission.begin_resolution());
        assert!(
            super::admit_prepared_update(&mut runtime, &manifest, &mut admission, "manual").0,
            "an explicit manual retry remains available"
        );
    }

    #[test]
    fn cancel_update_prevents_bootstrap_before_and_after_download_completion() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![], None);
        let state = gwt_core::update::UpdateState::Available {
            current: "9.0.0".into(),
            latest: "99.0.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/update.bin".into()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        let payload = temp.path().join("update.bin");
        fs::write(&payload, b"update").unwrap();
        for cancel_before_completion in [true, false] {
            assert!(super::admit_update_download(&mut runtime, &state, "manual").0);
            let (cancel, _cancelled) = tokio::sync::watch::channel(false);
            runtime.update_download_cancel = Some(cancel);
            if cancel_before_completion {
                runtime.cancel_update_download(None);
            }
            let events = super::publish_update_download(
                &mut runtime,
                Ok(crate::update_front_door::PreparedUpdate {
                    latest: "99.0.0".into(),
                    asset_url: "https://example.invalid/update.bin".into(),
                    payload: gwt_core::update::PreparedPayload::PortableBinary {
                        path: payload.clone(),
                    },
                }),
            );
            let ready = events
                .iter()
                .any(|event| matches!(event.event, BackendEvent::UpdateReady { .. }));
            assert_eq!(ready, !cancel_before_completion);
            if !cancel_before_completion {
                assert!(gwt_core::update::load_pending_update_manifest().is_some());
                runtime.cancel_update_download(None);
            }
            assert!(gwt_core::update::load_pending_update_manifest().is_none());
            assert!(!crate::update_front_door::try_apply_pending_update_at_bootstrap(temp.path()));
        }
    }

    #[test]
    fn cancel_update_discards_late_release_selection_resolution() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![], None);
        let key = ("manual".to_string(), "99.0.0".to_string());
        let cancelled = Arc::new(());
        runtime
            .pending_update_version_resolutions
            .insert(key.clone(), cancelled.clone());
        runtime.cancel_update_download(Some(key.1.clone()));

        // A new request for the same version can arrive before the old
        // lookup returns. The old result may neither publish nor consume it.
        let retry = Arc::new(());
        runtime
            .pending_update_version_resolutions
            .insert(key.clone(), retry.clone());
        assert!(runtime
            .finish_update_version_resolution(
                key.0.clone(),
                key.1.clone(),
                &cancelled,
                Err("late result".into()),
            )
            .is_empty());
        assert!(Arc::ptr_eq(
            &runtime.pending_update_version_resolutions[&key],
            &retry
        ));
        assert!(runtime.update_download_in_flight.is_none());
    }

    #[test]
    fn update_available_autonomous_download_requires_opt_in_and_starts_once() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[WindowPreset::Shell],
        );
        let (mut runtime, user_events) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        let state = gwt_core::update::UpdateState::Available {
            current: "9.105.0".into(),
            latest: "9.106.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/gwt-windows-x86_64.zip".into()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        for (autonomous_mode, auto_apply_updates) in
            [(false, Some(true)), (true, Some(false)), (true, None)]
        {
            gwt::update_settings::set(Some(auto_apply_updates.unwrap_or(true))).unwrap();
            gwt::save_scheduler_prefs(
                &prefs_path,
                &gwt::SchedulerPrefs {
                    autonomous_mode,
                    ..Default::default()
                },
            )
            .unwrap();
            super::record_update_available(&mut runtime, state.clone());
            if !autonomous_mode || auto_apply_updates == Some(false) {
                let log = fs::read_to_string(gwt_core::update::update_log_path())
                    .expect("automatic download refusal must be observable");
                let last: serde_json::Value =
                    serde_json::from_str(log.lines().last().unwrap()).unwrap();
                assert_eq!(last["stage"], "auto_apply_skipped");
                assert_eq!(last["version"], "9.106.0");
                assert_eq!(
                    last["reason"],
                    if !autonomous_mode {
                        "no_autonomous_project"
                    } else {
                        "automatic_updates_disabled"
                    }
                );
            }
            assert!(
                runtime.update_download_in_flight.is_none(),
                "queuing discovery must leave admission to the shared event-loop worker gate"
            );
            super::record_update_available(&mut runtime, state.clone());
            let requests = std::mem::take(&mut *user_events.lock().unwrap());
            let mut admitted = 0;
            for event in requests {
                if let UserEvent::ApplyUpdateStart { state, client_id } = event {
                    admitted += usize::from(
                        super::admit_update_download(&mut runtime, &state, &client_id).0,
                    );
                }
            }
            assert_eq!(
                admitted,
                usize::from(autonomous_mode && auto_apply_updates != Some(false)),
                "automatic staging requires opt-in and must not duplicate a download"
            );
        }
        let mut selected = state.clone();
        if let gwt_core::update::UpdateState::Available { latest, .. } = &mut selected {
            *latest = "9.104.0".into();
        }
        let (admitted, errors) = super::admit_update_download(&mut runtime, &selected, "manual");
        assert!(!admitted);
        assert!(matches!(errors[0].target, DispatchTarget::Client(_)));
        assert_eq!(runtime.pending_update.as_ref(), Some(&state));
        super::record_update_available(&mut runtime, selected.clone());
        assert_eq!(runtime.pending_update.as_ref(), Some(&state));
        assert!(super::finish_update_download(&mut runtime, None).is_empty());
        assert!(runtime.update_download_in_flight.is_none());
        assert!(super::admit_update_download(&mut runtime, &selected, "manual").0);
        assert_eq!(runtime.pending_update.as_ref(), Some(&selected));
        assert!(
            user_events.lock().unwrap().is_empty(),
            "manual selection must not enqueue an automatic download"
        );

        // A failed manual selection keeps its version for Retry.
        assert!(super::record_update_available(&mut runtime, state.clone()).is_empty());
        assert_eq!(runtime.pending_update.as_ref(), Some(&selected));
        let failure =
            super::update_download_failure("Download asset", "failed".into(), "log".into());
        super::finish_update_download(&mut runtime, Some(failure));
        assert_eq!(runtime.pending_update.as_ref(), Some(&selected));
        assert!(user_events.lock().unwrap().is_empty());

        // Automatic discovery must survive an automatic worker's failure:
        // PollState suppresses later repeats of this new version.
        let mut newer = state.clone();
        if let gwt_core::update::UpdateState::Available { latest, .. } = &mut newer {
            *latest = "9.107.0".into();
        }
        assert!(
            super::admit_update_download(
                &mut runtime,
                &state,
                crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID,
            )
            .0
        );
        assert!(super::record_update_available(&mut runtime, newer.clone()).is_empty());
        let failure =
            super::update_download_failure("Download asset", "failed".into(), "log".into());
        let events = super::finish_update_download(&mut runtime, Some(failure));
        assert_eq!(runtime.pending_update.as_ref(), Some(&newer));
        assert!(events.iter().any(|event| matches!(
            &event.event, BackendEvent::UpdateState(discovered) if discovered == &newer
        )));
        let requests = std::mem::take(&mut *user_events.lock().unwrap());
        assert!(requests.iter().any(|event| matches!(
            event, UserEvent::ApplyUpdateStart { state: discovered, .. } if discovered == &newer
        )));

        fs::write(gwt_core::paths::gwt_config_path(), "[invalid").unwrap();
        super::record_update_available(&mut runtime, newer);
        assert!(user_events.lock().unwrap().is_empty());
        let log = fs::read_to_string(gwt_core::update::update_log_path()).unwrap();
        let last: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        assert_eq!(last["reason"], "settings_unavailable");
    }

    #[test]
    fn a_failed_automatic_download_is_tried_again_after_a_wait() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        gwt::update_settings::set(Some(true)).unwrap();
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(&repo),
            &gwt::SchedulerPrefs {
                autonomous_mode: true,
                ..Default::default()
            },
        )
        .unwrap();
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo,
            ProjectKind::Git,
            &[WindowPreset::Shell],
        );
        let (mut runtime, user_events) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        let state = gwt_core::update::UpdateState::Available {
            current: "9.105.0".into(),
            latest: "9.106.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/gwt.tar.gz".into()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        let fail = |runtime: &mut AppRuntime, client_id: &str, cancelled: bool| {
            assert!(super::admit_update_download(runtime, &state, client_id).0);
            let (cancel, _cancelled) = tokio::sync::watch::channel(false);
            runtime.update_download_cancel = Some(cancel);
            if cancelled {
                runtime.cancel_update_download(None);
            }
            super::publish_update_download(runtime, Err("fixture failure".into()));
            assert!(runtime.update_download_in_flight.is_none());
            std::mem::take(&mut *user_events.lock().unwrap())
                .into_iter()
                .filter_map(|event| match event {
                    UserEvent::RetryAutomaticUpdate { retry, wait } => Some((retry, wait)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let restarts =
            |runtime: &mut AppRuntime, retry: &crate::update_front_door::AutomaticDownloadRetry| {
                runtime.retry_automatic_update_download(retry);
                std::mem::take(&mut *user_events.lock().unwrap())
                    .iter()
                    .filter(|event| matches!(event, UserEvent::ApplyUpdateStart { .. }))
                    .count()
            };
        let automatic = crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID;

        assert!(
            fail(&mut runtime, "manual", false).is_empty(),
            "a person decides whether to retry their own download"
        );
        let first = fail(&mut runtime, automatic, false);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].1.as_secs(), 5 * 60);
        assert_eq!(restarts(&mut runtime, &first[0].0), 1);

        let second = fail(&mut runtime, automatic, false);
        assert_eq!(second[0].1.as_secs(), 10 * 60);
        assert_eq!(
            restarts(&mut runtime, &first[0].0),
            0,
            "a wait that a later failure replaced starts nothing"
        );
        runtime.cancel_update_download(None);
        assert_eq!(restarts(&mut runtime, &second[0].0), 0);
        assert!(fail(&mut runtime, automatic, true).is_empty());
    }

    #[test]
    fn update_download_failure_reaches_clients_joining_the_shared_worker() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        for stage in ["Download asset", "Persist pending"] {
            runtime.update_download_in_flight = Some("manual".to_string());
            let event = super::update_download_failure(
                stage,
                "fixture failure".to_string(),
                "update.log".to_string(),
            );
            let events = super::finish_update_download(&mut runtime, Some(event));
            assert!(runtime.update_download_in_flight.is_none());
            assert!(
                matches!(events[0].target, DispatchTarget::All),
                "both the automatic request and manual clients need the shared worker's failure"
            );
        }
    }

    #[test]
    fn update_download_success_replays_newer_discovery() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let state = gwt_core::update::UpdateState::Available {
            current: "9.106.0".into(),
            latest: "9.108.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/gwt.tar.gz".into()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        runtime.update_download_in_flight =
            Some(crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID.into());
        runtime.deferred_update_discovery = Some(state.clone());
        let events = super::finish_update_download(&mut runtime, None);
        assert_eq!(runtime.pending_update.as_ref(), Some(&state));
        assert!(events.iter().any(|event| matches!(
            &event.event, BackendEvent::UpdateState(discovered) if discovered == &state
        )));
    }

    #[test]
    fn update_available_replaces_staged_payload_before_broadcast() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                update_drain: Some(gwt::SchedulerUpdateDrain {
                    version: "9.107.0".into(),
                    since: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    reason: gwt::SchedulerUpdateDrainReason::Auto,
                    automatic: None,
                    blocking: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo,
            ProjectKind::Git,
            &[WindowPreset::Shell],
        );
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let old_dir = gwt_core::paths::gwt_updates_dir().join("v9.107.0");
        fs::create_dir_all(&old_dir).unwrap();
        let payload = old_dir.join("gwt");
        fs::write(&payload, "old payload").unwrap();
        let manifest = gwt_core::update::PendingUpdateManifest {
            version: "9.107.0".into(),
            asset_url: "https://example.invalid/gwt.tar.gz".into(),
            payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
            downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let mut state = gwt_core::update::UpdateState::Available {
            current: "9.106.0".into(),
            latest: "9.107.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some(manifest.asset_url.clone()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        super::record_update_available(&mut runtime, state.clone());
        assert!(gwt_core::update::load_pending_update_manifest().is_some());
        if let gwt_core::update::UpdateState::Available { latest, .. } = &mut state {
            *latest = "9.108.0".into();
        }
        let events = super::record_update_available(&mut runtime, state.clone());
        assert_eq!(runtime.pending_update.as_ref(), Some(&state));
        assert!(events.iter().any(|event| matches!(
            &event.event, BackendEvent::UpdateState(discovered) if discovered == &state
        )));
        assert!(
            gwt_core::update::load_pending_update_manifest().is_none(),
            "new discovery must invalidate the old restart target"
        );
        assert!(!old_dir.exists(), "the superseded download must be removed");
        assert!(
            gwt::load_scheduler_prefs(&prefs_path)
                .unwrap()
                .update_drain
                .is_none(),
            "old automatic drain must not republish or apply the obsolete version"
        );

        // A resolver which started before discovery may persist the old
        // release afterwards. Recheck the authoritative target at commit.
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("gwt"), "late old payload").unwrap();
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let mut admission = crate::update_front_door::UpdateApplyAdmission::default();
        assert!(admission.begin_resolution());
        assert!(!super::admit_prepared_update(&mut runtime, &manifest, &mut admission, "manual").0);
        assert!(gwt_core::update::load_pending_update_manifest().is_none());
        assert!(!old_dir.exists());
        assert!(
            admission.begin_resolution(),
            "the current release can be retried"
        );
        let mut current_manifest = manifest.clone();
        current_manifest.version = "9.108.0".into();
        assert!(
            super::admit_prepared_update(&mut runtime, &current_manifest, &mut admission, "manual")
                .0
        );
        // Duplicate results after commitment must not reopen admission or
        // delete files which an already-started helper may still be using.
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("gwt"), "helper-owned payload").unwrap();
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let (admitted, events) =
            super::admit_prepared_update(&mut runtime, &manifest, &mut admission, "manual");
        assert!(!admitted && events.is_empty());
        assert!(gwt_core::update::load_pending_update_manifest().is_some());
        assert!(old_dir.exists());
        assert!(!admission.begin_resolution());
    }

    #[test]
    fn issue_5062_deferred_update_blocks_queued_automatic_commit_but_allows_manual() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let payload_path = temp.path().join("prepared-binary");
        fs::write(&payload_path, "prepared payload").unwrap();
        let mut saved = serde_json::json!({
            "version": "99.0.0",
            "asset_url": "https://example.invalid/update",
            "payload": {"PortableBinary": {"path": payload_path}},
            "downloaded_at": "2026-10-01T00:00:00Z",
            "auto_apply_deferred": false,
        });
        let queued_manifest = serde_json::from_value(saved.clone()).unwrap();
        // An automatic event already in the queue must re-read a defer that
        // arrived after its manifest snapshot was captured.
        saved["auto_apply_deferred"] = serde_json::json!(true);
        fs::create_dir_all(gwt_core::update::pending_update_dir()).unwrap();
        let bytes = serde_json::to_vec(&saved).unwrap();
        fs::write(gwt_core::update::pending_update_manifest_path(), &bytes).unwrap();
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let mut admission = crate::update_front_door::UpdateApplyAdmission::default();
        assert!(admission.begin_resolution());
        let (admitted, events) = super::admit_prepared_update(
            &mut runtime,
            &queued_manifest,
            &mut admission,
            crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID,
        );
        assert!(!admitted);
        assert!(
            events.is_empty(),
            "no drain or planner needs another cancellation"
        );
        assert!(!runtime.agent_maintenance.app_update_committing);
        assert_eq!(
            fs::read(gwt_core::update::pending_update_manifest_path()).unwrap(),
            bytes
        );
        assert!(admission.begin_resolution());
        assert!(
            !super::admit_prepared_update(
                &mut runtime,
                &queued_manifest,
                &mut admission,
                "update-manual-drain",
            )
            .0,
            "operator defer also cancels a manually requested drain"
        );
        assert!(
            admission.begin_resolution(),
            "manual apply remains retryable"
        );
        assert!(
            super::admit_prepared_update(&mut runtime, &queued_manifest, &mut admission, "manual",)
                .0
        );
    }

    #[test]
    fn autostart_status_queues_os_probe_without_blocking_frontend() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), Vec::new(), None);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;

        let dispatch_started = Instant::now();
        let events = runtime
            .handle_frontend_event("settings".into(), gwt::FrontendEvent::GetAutostartStatus);
        let dispatch_elapsed = dispatch_started.elapsed();

        assert!(events.is_empty(), "OS status must arrive from a worker");
        assert_eq!(tasks.lock().unwrap().len(), 1, "queue the OS probe");
        let settings =
            runtime.handle_frontend_event("settings".into(), gwt::FrontendEvent::GetSystemSettings);
        assert!(matches!(
            settings[0].event,
            gwt::BackendEvent::SystemSettings { .. }
        ));
        assert!(
            recorded.lock().unwrap().is_empty(),
            "status remains pending"
        );

        // Model the old synchronous path and the new worker with the same
        // 200ms probe latency. Assert ordering/routing rather than a flaky
        // sub-30ms wall-clock deadline on a saturated CI host.
        let synchronous_started = Instant::now();
        std::thread::sleep(Duration::from_millis(200));
        let _ = gwt::cli::tray::autostart::AutostartManager::status();
        let synchronous_elapsed = synchronous_started.elapsed();
        let task = tasks.lock().unwrap().pop().unwrap();
        let worker_elapsed = std::thread::spawn(move || {
            let started = Instant::now();
            std::thread::sleep(Duration::from_millis(200));
            task();
            started.elapsed()
        })
        .join()
        .unwrap();
        let recorded = recorded.lock().unwrap();
        let UserEvent::Dispatch(replies) = &recorded[0] else {
            panic!("expected worker dispatch");
        };
        assert_eq!(replies[0].target, DispatchTarget::Client("settings".into()));
        assert!(matches!(
            replies[0].event,
            gwt::BackendEvent::AutostartStatus { .. } | gwt::BackendEvent::AutostartError { .. }
        ));
        eprintln!(
            "autostart_dispatch_ms synchronous_model={:.3} worker_dispatch={:.3} worker_probe={:.3} gui_event_loop_stall_before={} gui_event_loop_stall_after={}",
            synchronous_elapsed.as_secs_f64() * 1000.0,
            dispatch_elapsed.as_secs_f64() * 1000.0,
            worker_elapsed.as_secs_f64() * 1000.0,
            gui_event_loop_stall_warning("GetAutostartStatus", synchronous_elapsed.as_millis() as u64).is_some(),
            gui_event_loop_stall_warning("GetAutostartStatus", dispatch_elapsed.as_millis() as u64).is_some(),
        );
    }

    #[test]
    fn autostart_update_queues_os_mutation_without_running_it_on_frontend() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;

        let events = runtime.handle_frontend_event(
            "settings".into(),
            gwt::FrontendEvent::UpdateAutostart { enabled: true },
        );

        assert!(events.is_empty());
        assert_eq!(tasks.lock().unwrap().len(), 1);
        // Deliberately drop the queued task: tests must not change OS login settings.
    }

    #[test]
    fn agent_maintenance_interlock_refuses_prepared_app_update_and_keeps_it_retryable() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let (spawner, _tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let request = serde_json::from_str(
            r#"{"kind":"maintain_supported_agent","agent_id":"codex","action":"update"}"#,
        )
        .unwrap();
        runtime.handle_frontend_event("settings".into(), request);
        let manifest = gwt_core::update::PendingUpdateManifest {
            version: "99.0.0".into(),
            asset_url: "https://example.invalid/update".into(),
            payload: gwt_core::update::PreparedPayload::PortableBinary {
                path: temp.path().join("prepared"),
            },
            downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        let mut admission = crate::update_front_door::UpdateApplyAdmission::default();
        assert!(admission.begin_resolution());
        let (admitted, _) =
            super::admit_prepared_update(&mut runtime, &manifest, &mut admission, "manual");
        assert!(
            !admitted,
            "self-update must not interrupt the agent installer"
        );
        assert!(
            admission.begin_resolution(),
            "the staged update remains retryable"
        );
    }

    #[test]
    fn agent_maintenance_interlock_refuses_installer_after_app_update_commit() {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let manifest = gwt_core::update::PendingUpdateManifest {
            version: "99.0.0".into(),
            asset_url: "https://example.invalid/update".into(),
            payload: gwt_core::update::PreparedPayload::PortableBinary {
                path: temp.path().join("prepared"),
            },
            downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        let mut admission = crate::update_front_door::UpdateApplyAdmission::default();
        assert!(admission.begin_resolution());
        assert!(super::admit_prepared_update(&mut runtime, &manifest, &mut admission, "manual").0);
        let request = serde_json::from_str(
            r#"{"kind":"maintain_supported_agent","agent_id":"codex","action":"install"}"#,
        )
        .unwrap();
        let events = runtime.handle_frontend_event("settings".into(), request);
        assert!(events
            .iter()
            .any(|event| serde_json::to_value(&event.event).unwrap()["success"] == false));
        assert!(
            tasks.lock().unwrap().is_empty(),
            "no installer can start before QuitApp is dispatched"
        );
    }

    #[test]
    fn update_available_event_records_pending_update_before_broadcast() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            temp.path().join("repo"),
            ProjectKind::Git,
            &[WindowPreset::Shell],
        );
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let state = gwt_core::update::UpdateState::Available {
            current: "9.20.1".to_string(),
            latest: "9.20.2".to_string(),
            release_url: "https://example.invalid/releases/v9.20.2".to_string(),
            asset_url: Some("https://example.invalid/gwt-macos-arm64.dmg".to_string()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };

        let events = super::record_update_available(&mut runtime, state);

        assert!(matches!(
            runtime.pending_update,
            Some(gwt_core::update::UpdateState::Available {
                ref latest,
                asset_url: Some(_),
                ..
            }) if latest == "9.20.2"
        ));
        assert!(matches!(
            events.as_slice(),
            [OutboundEvent {
                target: DispatchTarget::All,
                event: BackendEvent::UpdateState(gwt_core::update::UpdateState::Available {
                    latest,
                    asset_url: Some(_),
                    ..
                }),
                ..
            }] if latest == "9.20.2"
        ));
    }

    #[test]
    fn issue_6757_failed_update_reset_preserves_a_replacement_staged_release() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let events = super::failed_update_reset_events(&mut runtime, "999.0.0");
        assert!(events.iter().any(|event| matches!(
            event.event,
            BackendEvent::UpdateState(gwt_core::update::UpdateState::UpToDate { .. })
        )));

        let payload = gwt_core::paths::gwt_updates_dir()
            .join("v999.0.1")
            .join("gwt");
        fs::create_dir_all(payload.parent().unwrap()).unwrap();
        fs::write(&payload, "replacement").unwrap();
        let replacement = gwt_core::update::PendingUpdateManifest {
            version: "999.0.1".into(),
            asset_url: "https://example.invalid/update.zip".into(),
            payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
            downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        gwt_core::update::persist_pending_update_manifest(&replacement).unwrap();
        let events = super::failed_update_reset_events(&mut runtime, "999.0.0");
        assert!(matches!(&runtime.pending_update,
            Some(gwt_core::update::UpdateState::Available { latest, .. }) if latest == "999.0.1"));
        assert!(events.iter().any(|event| matches!(&event.event,
            BackendEvent::UpdateApplyPendingPersisted { version } if version == "999.0.1")));
        assert_eq!(
            gwt_core::update::load_pending_update_manifest(),
            Some(replacement)
        );
    }

    #[test]
    fn startup_update_state_classification_covers_publish_stop_and_retry() {
        let checked_at = gwt_core::timestamp::UtcTimestamp::now();

        assert!(matches!(
            super::classify_startup_update_state(&UpdateState::Available {
                current: "9.7.0".to_string(),
                latest: "9.7.1".to_string(),
                release_url: "https://example.invalid/releases/9.7.1".to_string(),
                asset_url: Some("https://example.invalid/gwt.zip".to_string()),
                checked_at,
            }),
            super::StartupUpdateAction::Publish
        ));
        assert!(matches!(
            super::classify_startup_update_state(&UpdateState::Available {
                current: "9.7.0".to_string(),
                latest: "9.7.1".to_string(),
                release_url: "https://example.invalid/releases/9.7.1".to_string(),
                asset_url: None,
                checked_at,
            }),
            super::StartupUpdateAction::Stop
        ));
        assert!(matches!(
            super::classify_startup_update_state(&UpdateState::UpToDate { checked_at: None }),
            super::StartupUpdateAction::Stop
        ));
        assert!(matches!(
            super::classify_startup_update_state(&UpdateState::Failed {
                message: "network".to_string(),
                failed_at: checked_at,
                retry_at: None,
            }),
            super::StartupUpdateAction::Retry
        ));
    }

    #[test]
    fn open_project_path_reuses_existing_tab_and_adds_new_tab() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let other = temp.path().join("other");
        let scratch = temp.path().join("scratch");
        init_git_repo(&repo);
        fs::create_dir_all(&other).expect("create other");
        fs::create_dir_all(&scratch).expect("create scratch");
        let tabs = vec![
            sample_project_tab(
                "tab-1",
                "Repo",
                repo.clone(),
                ProjectKind::Git,
                &[WindowPreset::Branches],
            ),
            sample_project_tab("tab-2", "Other", other.clone(), ProjectKind::NonRepo, &[]),
        ];
        let (mut runtime, recorded_events) =
            sample_runtime_with_events(temp.path(), tabs, Some("tab-2"));
        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-2", &other));

        // project-tab-management FR-007: a closed project is found only here.
        runtime.recent_projects = (1..=20)
            .map(|number| gwt::RecentProjectEntry {
                path: temp.path().join(format!("closed-{number}")),
                title: format!("Closed {number}"),
                kind: ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            })
            .collect();
        assert!(runtime.open_project_path_events(repo.clone()).is_empty());
        let existing_events = runtime.handle_project_navigation_prepared(
            take_project_navigation_completion(&recorded_events),
        );
        assert_eq!(runtime.recent_projects.len(), 21);
        assert!(existing_events.iter().any(|event| matches!(&event.event,
            BackendEvent::WorkspaceState { workspace } if workspace.active_tab_id.as_deref() == Some("tab-1"))));
        assert!(
            runtime
                .project_state(&runtime.project_context("tab-2").unwrap())
                .unwrap()
                .launch_wizard
                .is_some(),
            "opening another project must preserve this project's wizard"
        );
        assert!(super::same_worktree_path(
            &runtime.recent_projects[0].path,
            &repo
        ));

        assert!(runtime.open_project_path_events(scratch.clone()).is_empty());
        let added_events = runtime.handle_project_navigation_prepared(
            take_project_navigation_completion(&recorded_events),
        );

        assert!(added_events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
        assert_eq!(runtime.tabs.len(), 3);
        assert!(super::same_worktree_path(
            &runtime.recent_projects[0].path,
            &scratch
        ));
        assert!(runtime
            .tabs
            .iter()
            .any(|tab| super::same_worktree_path(&tab.project_root, &scratch)));
    }

    #[test]
    fn select_and_close_project_tabs_preserve_other_project_wizards() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let other = temp.path().join("other");
        fs::create_dir_all(&repo).expect("create repo");
        fs::create_dir_all(&other).expect("create other");
        let tabs = vec![
            sample_project_tab(
                "tab-1",
                "Repo",
                repo.clone(),
                ProjectKind::NonRepo,
                &[WindowPreset::Branches],
            ),
            sample_project_tab(
                "tab-2",
                "Other",
                other.clone(),
                ProjectKind::NonRepo,
                &[WindowPreset::Board],
            ),
        ];
        let mut runtime = sample_runtime(temp.path(), tabs, Some("tab-1"));
        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-1", &repo));

        let a = runtime.project_context("tab-1").unwrap();
        let b = runtime.project_context("tab-2").unwrap();
        let select_events = runtime.select_project_tab_events("tab-2");
        assert!(select_events.iter().all(|event| matches!(&event.target,
            super::DispatchTarget::Project(key) if key == &b.project_key)));
        assert!(select_events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::ActiveWorkProjection { .. })));
        assert!(
            runtime.project_state(&a).unwrap().launch_wizard.is_some(),
            "selecting B must not close A's wizard"
        );

        runtime.project_state_mut(&b).unwrap().launch_wizard =
            Some(sample_launch_wizard_session("tab-2", &other));
        let close_events = runtime.close_project_tab_events("tab-2");
        assert_eq!(runtime.tabs.len(), 1);
        assert!(
            runtime.project_state(&b).is_none(),
            "closing B drops B's state"
        );
        assert!(
            runtime.project_state(&a).unwrap().launch_wizard.is_some(),
            "closing B preserves A's wizard"
        );
        assert!(close_events
            .iter()
            .any(|event| matches!((&event.target, &event.event),
            (super::DispatchTarget::Project(key), BackendEvent::ProjectClosed { project_key })
            if key == &b.project_key && project_key == b.project_key.as_str())));
        assert!(runtime
            .window_lookup
            .keys()
            .all(|id| id.starts_with("tab-1::")));
    }

    #[test]
    fn window_management_events_preserve_lifecycle_without_layout_state() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::NonRepo, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        for preset in [WindowPreset::Branches, WindowPreset::Logs] {
            assert_eq!(
                runtime
                    .create_window_events(&runtime.test_context(), preset, None)
                    .len(),
                3
            );
        }
        let issue_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Issue, 0);
        let logs_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Logs, 0);
        assert_eq!(
            runtime.window_status(&issue_id),
            Some(WindowProcessStatus::Running)
        );
        assert_eq!(runtime.focus_window_events(&issue_id).len(), 1);
        assert_eq!(
            runtime
                .cycle_focus_events(&runtime.test_context(), FocusCycleDirection::Forward)
                .len(),
            1
        );
        match runtime.list_windows_event() {
            BackendEvent::WindowList { windows } => assert_eq!(windows.len(), 2),
            other => panic!("expected window list, got {other:?}"),
        }
        assert_eq!(runtime.close_window_events(&logs_id).len(), 1);
        assert!(!runtime.window_lookup.contains_key(&logs_id));
    }

    #[test]
    fn non_agent_window_presets_preserve_identity_and_activation() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo,
            ProjectKind::NonRepo,
            &[WindowPreset::Board, WindowPreset::Shell],
        );
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        for preset in [WindowPreset::Board, WindowPreset::Shell] {
            let id = window_id_for_preset(&runtime, "tab-1", preset, 0);
            assert_eq!(runtime.focus_window_events(&id).len(), 1);
            assert!(runtime.window_lookup.contains_key(&id));
        }
        for preset in [
            WindowPreset::Settings,
            WindowPreset::Profile,
            WindowPreset::Logs,
            WindowPreset::Issue,
        ] {
            assert_eq!(
                runtime
                    .create_window_events(&runtime.test_context(), preset, None)
                    .len(),
                3
            );
        }
        let id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Issue, 0);
        assert_ne!(
            id,
            window_id_for_preset(&runtime, "tab-1", WindowPreset::Settings, 0)
        );
        let raw = runtime.window_lookup[&id].raw_id.clone();
        let before = runtime
            .tab("tab-1")
            .unwrap()
            .workspace
            .window(&raw)
            .unwrap()
            .z_index;
        assert_eq!(
            runtime
                .create_window_events(&runtime.test_context(), WindowPreset::Work, None)
                .len(),
            1
        );
        let reused = runtime
            .tab("tab-1")
            .unwrap()
            .workspace
            .window(&raw)
            .unwrap();
        assert_eq!(combined_window_id("tab-1", &reused.id), id);
        assert!(reused.z_index > before);
    }

    #[test]
    fn loaders_and_wizard_entrypoints_cover_success_and_error_paths() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_repo(&repo);
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo,
            ProjectKind::Git,
            &[
                WindowPreset::Branches,
                WindowPreset::Board,
                WindowPreset::Issue,
            ],
        );
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let branches_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Branches, 0);
        let board_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Board, 0);

        let missing_branches = runtime.load_branches_events("client-1", "missing");
        assert_eq!(missing_branches.len(), 1);
        assert!(matches!(
            missing_branches[0].event,
            BackendEvent::BranchError { ref message, .. } if message == "Window not found"
        ));
        let wrong_window_branches = runtime.load_branches_events("client-1", &board_id);
        assert_eq!(wrong_window_branches.len(), 1);
        assert!(matches!(
            wrong_window_branches[0].event,
            BackendEvent::BranchError { ref message, .. } if message.contains("is not a Work surface")
        ));
        assert!(runtime
            .load_branches_events("client-1", &branches_id)
            .is_empty());

        let knowledge_missing = runtime.load_knowledge_bridge_events(
            "client-1",
            KnowledgeLoadRequest {
                id: "missing",
                kind: KnowledgeKind::Issue,
                request_id: None,
                selected_number: None,
                refresh: false,
            },
        );
        assert_eq!(knowledge_missing.len(), 1);
        assert!(matches!(
            knowledge_missing[0].event,
            BackendEvent::KnowledgeError { ref message, .. } if message == "Window not found"
        ));

        let knowledge_wrong = runtime.load_knowledge_bridge_events(
            "client-1",
            KnowledgeLoadRequest {
                id: &branches_id,
                kind: KnowledgeKind::Issue,
                request_id: None,
                selected_number: None,
                refresh: false,
            },
        );
        assert_eq!(knowledge_wrong.len(), 1);
        assert!(matches!(
            knowledge_wrong[0].event,
            BackendEvent::KnowledgeError { ref message, .. }
                if message == "Window is not a knowledge bridge"
        ));

        let cleanup_missing = runtime.run_branch_cleanup_events(
            "client-1",
            "missing",
            &[],
            false,
            false,
            "cleanup-op-1",
        );
        assert_eq!(cleanup_missing.len(), 1);
        assert!(matches!(
            cleanup_missing[0].event,
            BackendEvent::BranchError { ref message, .. } if message == "Window not found"
        ));

        let cleanup_wrong = runtime.run_branch_cleanup_events(
            "client-1",
            &board_id,
            &[],
            false,
            false,
            "cleanup-op-1",
        );
        assert_eq!(cleanup_wrong.len(), 1);
        assert!(matches!(
            cleanup_wrong[0].event,
            BackendEvent::BranchError { ref message, .. }
                if message.contains("is not a Work surface")
        ));

        let wizard_missing =
            runtime.open_launch_wizard("client-1", "missing", "feature/demo", None);
        assert_eq!(wizard_missing.len(), 1);
        assert!(matches!(
            wizard_missing[0].event,
            BackendEvent::LaunchWizardOpenError { ref title, ref message }
                if title == "Launch Agent" && message == "Window not found"
        ));

        let wizard_wrong = runtime.open_launch_wizard("client-1", &board_id, "feature/demo", None);
        assert_eq!(wizard_wrong.len(), 1);
        assert!(matches!(
            wizard_wrong[0].event,
            BackendEvent::LaunchWizardOpenError { ref title, ref message }
                if title == "Launch Agent" && message.contains("is not a Work surface")
        ));

        let issue_missing = runtime.open_issue_launch_wizard_events("client-1", "missing", 7);
        assert_eq!(issue_missing.len(), 1);
        assert!(matches!(
            issue_missing[0].event,
            BackendEvent::KnowledgeError { ref message, .. } if message == "Window not found"
        ));

        let issue_wrong = runtime.open_issue_launch_wizard_events("client-1", &board_id, 7);
        assert_eq!(issue_wrong.len(), 1);
        assert!(matches!(
            issue_wrong[0].event,
            BackendEvent::KnowledgeError { ref message, .. }
                if message == "Window is not a knowledge bridge"
        ));
    }

    #[test]
    fn runtime_status_helpers_cover_sessions_auto_close_and_launch_errors() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::NonRepo,
            &[
                WindowPreset::Claude,
                WindowPreset::Claude,
                WindowPreset::Shell,
            ],
        );
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let claude_one_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Claude, 0);
        let claude_two_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Claude, 1);
        let shell_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Shell, 0);
        runtime.active_agent_sessions.insert(
            claude_one_id.clone(),
            ActiveAgentSession {
                display_name: "Beta".to_string(),
                branch_name: "feature/demo".to_string(),
                ..sample_active_agent_session("tab-1", &claude_one_id)
            },
        );
        runtime.active_agent_sessions.insert(
            claude_two_id.clone(),
            ActiveAgentSession {
                display_name: "Alpha".to_string(),
                branch_name: "feature/demo".to_string(),
                session_id: "session-2".to_string(),
                ..sample_active_agent_session("tab-1", &claude_two_id)
            },
        );

        let live_sessions = runtime.live_sessions_for_branch("tab-1", "feature/demo");
        assert_eq!(live_sessions.len(), 2);
        assert_eq!(live_sessions[0].name, "Alpha");
        assert_eq!(live_sessions[1].name, "Beta");
        assert!(runtime
            .active_session_branches_for_tab("tab-1")
            .contains("feature/demo"));

        assert!(runtime
            .handle_runtime_output("missing".to_string(), b"noop".to_vec())
            .is_empty());
        let output_events = runtime.handle_runtime_output(shell_id.clone(), b"hello".to_vec());
        assert!(matches!(
            output_events[0].event,
            BackendEvent::TerminalOutput { ref id, ref data_base64 }
                if id == &shell_id && data_base64 == "aGVsbG8="
        ));

        let _ = runtime.handle_runtime_hook_event(RuntimeHookEvent {
            kind: RuntimeHookEventKind::RuntimeState,
            source_event: Some("PreToolUse".to_string()),
            gwt_session_id: Some("session-1".to_string()),
            continuation_readiness_nonce: None,
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: None,
            project_root: Some("E:/gwt/test-repo".to_string()),
            branch: Some("feature/test".to_string()),
            status: Some("Running".to_string()),
            tool_name: None,
            message: None,
            occurred_at: "2026-04-25T00:00:00Z".to_string(),
        });
        let error_events = runtime.handle_runtime_status(
            claude_one_id.clone(),
            WindowProcessStatus::Error,
            Some("boom".to_string()),
        );
        assert_eq!(error_events.len(), 3);
        assert!(matches!(
            error_events[2].event,
            BackendEvent::ActiveWorkProjectionPatch { ref projection }
                if projection.active_agents == 2
        ));
        assert!(
            runtime.active_agent_sessions.contains_key(&claude_one_id),
            "PTY Error with a live hook state keeps Agent session ownership for recovery"
        );
        assert_eq!(
            runtime
                .window_details
                .get(&claude_one_id)
                .map(String::as_str),
            Some("boom")
        );
        assert!(matches!(
            error_events[0].event,
            BackendEvent::WindowState { ref window_id, state, .. }
                if window_id == &claude_one_id && state == WindowProcessStatus::Error
        ));
        assert!(matches!(
            error_events[1].event,
            BackendEvent::TerminalStatus { ref status, ref detail, .. }
                if *status == WindowProcessStatus::Error
                    && detail.as_deref() == Some("boom")
        ));

        let close_events = runtime.handle_runtime_status_with_exit_confirmation(
            claude_two_id.clone(),
            WindowProcessStatus::Exited,
            Some("Process exited".to_string()),
            true,
        );
        // PTY exit alone keeps the window open so launch diagnostics remain
        // visible; explicit hook stop owns structural auto-close.
        assert_eq!(close_events.len(), 3);
        assert!(matches!(
            close_events[2].event,
            BackendEvent::ActiveWorkProjectionPatch { ref projection }
                if projection.active_agents == 1
        ));
        assert!(matches!(
            close_events[0].event,
            BackendEvent::WindowState { ref window_id, state, .. }
                if window_id == &claude_two_id && state == WindowProcessStatus::Stopped
        ));
        assert!(matches!(
            close_events[1].event,
            BackendEvent::TerminalStatus { ref status, ref detail, .. }
                if *status == WindowProcessStatus::Stopped
                    && detail.as_deref() == Some("Process exited")
        ));
        let active_work = wait_for_active_work_projection(&mut runtime);
        assert_eq!(active_work.active_agents, 1);
        assert!(!runtime.active_agent_sessions.contains_key(&claude_two_id));
        assert!(runtime.window_lookup.contains_key(&claude_two_id));

        let failed_launch = discard_late_owner_completion(&mut runtime, "tab-1::missing".into());
        assert!(
            failed_launch.is_empty(),
            "late completion without a live project owner must be discarded"
        );

        let missing_window_launch =
            discard_late_owner_completion(&mut runtime, "tab-1::missing".into());
        assert!(
            missing_window_launch.is_empty(),
            "late completion without a live project owner must be discarded"
        );

        let shell_launch = discard_late_owner_completion(&mut runtime, "tab-1::missing".into());
        assert!(
            shell_launch.is_empty(),
            "late completion without a live project owner must be discarded"
        );
    }

    #[test]
    fn runtime_status_missing_window_cleans_active_agent_session() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let tab = sample_project_tab(
            "tab-1",
            "Repo",
            repo,
            ProjectKind::NonRepo,
            &[WindowPreset::Claude],
        );
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let stale_id = "tab-1::stale-agent".to_string();
        runtime.active_agent_sessions.insert(
            stale_id.clone(),
            sample_active_agent_session("tab-1", &stale_id),
        );
        runtime
            .window_details
            .insert(stale_id.clone(), "stale detail".to_string());

        let events = runtime.handle_runtime_status_with_exit_confirmation(
            stale_id.clone(),
            WindowProcessStatus::Exited,
            None,
            true,
        );

        assert!(events.is_empty());
        assert!(!runtime.active_agent_sessions.contains_key(&stale_id));
        assert!(!runtime.window_details.contains_key(&stale_id));
    }

    #[test]
    fn app_runtime_window_helpers_cover_lookup_status_and_seeded_details() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let (mut runtime, _recorded_events) = sample_runtime_with_events(
            temp.path(),
            vec![sample_project_tab(
                "tab-1",
                "Repo",
                repo.clone(),
                ProjectKind::NonRepo,
                &[WindowPreset::Claude],
            )],
            Some("tab-1"),
        );
        let window_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Claude, 0);
        let raw_id = runtime
            .window_lookup
            .get(&window_id)
            .expect("window lookup")
            .raw_id
            .clone();
        runtime.set_window_status("tab-1", &raw_id, WindowProcessStatus::Exited);
        runtime.seed_restored_window_details();

        assert_eq!(
            runtime.window_status(&window_id),
            Some(WindowProcessStatus::Exited)
        );
        // SPEC-1921 Phase 65: an Agent-family placeholder without an exact
        // provider session id is seeded with the exact-restore diagnostic
        // instead of the generic paused message.
        assert!(runtime
            .window_details
            .get(&window_id)
            .is_some_and(|detail| detail.contains("Exact session restore is unavailable")));

        runtime.window_lookup.clear();
        runtime.register_window("tab-1", &raw_id);
        assert!(runtime.window_lookup.contains_key(&window_id));
        runtime.window_lookup.clear();
        runtime.rebuild_window_lookup();
        assert!(runtime.window_lookup.contains_key(&window_id));

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-1", &repo));
        assert!(runtime
            .clear_launch_wizard(&runtime.test_context())
            .is_some());
        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-1", &repo));
        assert!(!runtime.set_active_tab("tab-1".to_string()));
    }

    #[test]
    fn async_main_helpers_emit_proxy_events_without_gui_runtime() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_repo(&repo);
        let default_branch = current_git_branch(&repo).expect("current branch");
        let status = gwt_core::process::hidden_command("git")
            .args(["checkout", "-qb", "feature/prune-me"])
            .current_dir(&repo)
            .status()
            .expect("create branch");
        assert!(status.success(), "create branch failed");
        let status = gwt_core::process::hidden_command("git")
            .args(["checkout", default_branch.as_str()])
            .current_dir(&repo)
            .status()
            .expect("checkout default branch");
        assert!(status.success(), "checkout default branch failed");

        let (mut runtime, events) = sample_runtime_with_events(
            temp.path(),
            vec![sample_project_tab(
                "tab-1",
                "Repo",
                repo,
                ProjectKind::Git,
                &[WindowPreset::Branches, WindowPreset::Issue],
            )],
            Some("tab-1"),
        );
        let branches_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Branches, 0);
        let issue_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Issue, 0);

        // Issue #4433 AC-1: progress and result are broadcast (not replied to
        // the originating client) and carry the frontend operation id.
        let cleanup_operation_id = "branches-1-1758000000000-1";
        let cleanup_events = runtime.run_branch_cleanup_events(
            "client-1",
            &branches_id,
            &[String::from("feature/prune-me")],
            false,
            false,
            cleanup_operation_id,
        );
        assert!(cleanup_events.is_empty());
        wait_for_recorded_event("branch cleanup progress dispatch", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ProjectDispatch { events: dispatched, .. }
                        if dispatched.iter().any(|outbound| matches!(
                            (&outbound.target, &outbound.event),
                            (
                                DispatchTarget::Project(_),
                                BackendEvent::BranchCleanupProgress {
                                    operation_id,
                                    ..
                                },
                            ) if operation_id == cleanup_operation_id
                        ))
                )
            })
        });
        wait_for_recorded_event("branch cleanup dispatch", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ProjectDispatch { events: dispatched, .. }
                        if dispatched.iter().any(|outbound| matches!(
                            (&outbound.target, &outbound.event),
                            (
                                DispatchTarget::Project(_),
                                BackendEvent::BranchCleanupResult {
                                    operation_id,
                                    ..
                                },
                            ) if operation_id == cleanup_operation_id
                        ))
                )
            })
        });

        // Issue #4433 AC-2: a client that reconnected mid-cleanup has a new
        // client id and can still pull the operation's current state.
        let sync_events = runtime.sync_branch_cleanup_events(
            &runtime.test_context(),
            "client-2",
            &branches_id,
            cleanup_operation_id,
        );
        assert_eq!(sync_events.len(), 1);
        assert!(matches!(
            (&sync_events[0].target, &sync_events[0].event),
            (
                DispatchTarget::Client(client_id),
                BackendEvent::BranchCleanupResult {
                    operation_id,
                    ..
                },
            ) if client_id == "client-2" && operation_id == cleanup_operation_id
        ));

        // Issue #4433 AC-3: once consumed, the operation state is discarded and
        // silence must not be synthesized into a stale cleanup result.
        assert!(runtime
            .clear_branch_cleanup_status_events(
                &runtime.test_context(),
                &branches_id,
                cleanup_operation_id
            )
            .is_empty());
        assert!(runtime
            .sync_branch_cleanup_events(
                &runtime.test_context(),
                "client-2",
                &branches_id,
                cleanup_operation_id
            )
            .is_empty());

        let wizard_events =
            runtime.open_launch_wizard("client-1", &branches_id, "feature/demo", Some(42));
        assert_eq!(wizard_events.len(), 1);
        assert!(matches!(
            wizard_events[0].event,
            BackendEvent::LaunchWizardState { wizard: Some(_) }
        ));
        assert!(
            !runtime
                .project_state(&runtime.test_context())
                .expect("test project state")
                .launch_wizard
                .as_ref()
                .expect("launch wizard")
                .wizard
                .is_hydrating
        );

        let issue_events = runtime.open_issue_launch_wizard_events("client-1", &issue_id, 42);
        assert!(issue_events.is_empty());
        wait_for_recorded_event("issue launch preparation", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::IssueLaunchWizardPrepared(prepared)
                        if prepared.id == issue_id
                            && prepared.client_id == "client-1"
                            && prepared.issue_number == 42
                            && prepared.result.is_ok()
                )
            })
        });
    }

    #[test]
    // Retain this legacy test identifier for the recorded timing-debt inventory.
    // The exercised window protocol no longer includes canvas layout operations.
    fn frontend_event_dispatch_routes_canvas_knowledge_and_async_paths() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let scratch = temp.path().join("scratch");
        init_git_repo(&repo);
        fs::create_dir_all(&scratch).expect("create scratch");

        let (mut runtime, events) = sample_runtime_with_events(
            temp.path(),
            vec![sample_project_tab(
                "tab-1",
                "Repo",
                repo,
                ProjectKind::Git,
                &[
                    WindowPreset::Branches,
                    WindowPreset::Board,
                    WindowPreset::Issue,
                ],
            )],
            Some("tab-1"),
        );
        let context = runtime.test_context();

        let branches_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Branches, 0);
        let issue_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Issue, 0);

        assert!(!runtime
            .handle_frontend_event_for_project(
                &context,
                "client-1".to_string(),
                gwt::FrontendEvent::FrontendReady
            )
            .is_empty());
        // SPEC #3170: the reopen dispatch returns nothing because the open is
        // prepared off-thread; the tab and its broadcast arrive with the commit.
        assert!(runtime
            .handle_frontend_event_for_project(
                &context,
                "client-1".to_string(),
                gwt::FrontendEvent::ReopenRecentProject {
                    path: scratch.display().to_string(),
                    request_id: None,
                    accounts: None,
                    base_branch: None,
                    stopped: false,
                    trusts_files: None,
                },
            )
            .is_empty());
        let prepared = take_project_navigation_completion(&events);
        assert!(!runtime
            .handle_project_navigation_prepared(prepared)
            .is_empty());
        assert!(runtime
            .tabs
            .iter()
            .any(|tab| crate::same_worktree_path(&tab.project_root, &scratch)));

        assert_eq!(
            runtime
                .handle_frontend_event_for_project(
                    &context,
                    "client-1".to_string(),
                    gwt::FrontendEvent::CreateWindow {
                        preset: WindowPreset::Settings,
                        surface_owner: None,
                    },
                )
                .len(),
            3
        );
        let settings_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Settings, 0);

        assert_eq!(
            runtime
                .handle_frontend_event_for_project(
                    &context,
                    "client-1".to_string(),
                    gwt::FrontendEvent::FocusWindow {
                        id: branches_id.clone(),
                    },
                )
                .len(),
            1
        );
        assert_eq!(
            runtime
                .handle_frontend_event_for_project(
                    &context,
                    "client-1".to_string(),
                    gwt::FrontendEvent::CycleFocus {
                        direction: FocusCycleDirection::Forward,
                    },
                )
                .len(),
            1
        );

        assert_eq!(
            runtime
                .handle_frontend_event_for_project(
                    &context,
                    "client-1".to_string(),
                    gwt::FrontendEvent::ListWindows,
                )
                .len(),
            1
        );

        assert_eq!(
            runtime
                .handle_frontend_event_for_project(
                    &context,
                    "client-1".to_string(),
                    gwt::FrontendEvent::CloseWindow {
                        id: settings_id,
                        request_id: None,
                    },
                )
                .len(),
            1
        );
        assert!(runtime
            .handle_frontend_event_for_project(
                &context,
                "client-1".to_string(),
                gwt::FrontendEvent::TerminalInput {
                    id: "missing".to_string(),
                    data: "noop".to_string(),
                },
            )
            .is_empty());
        assert_eq!(
            runtime
                .handle_frontend_event_for_project(
                    &context,
                    "client-1".to_string(),
                    gwt::FrontendEvent::LoadBranches {
                        id: branches_id.clone(),
                    },
                )
                .len(),
            0
        );
        // Issue #3297: the cache-backed knowledge load replies off the GUI
        // event loop through the blocking-task proxy.
        assert!(runtime
            .handle_frontend_event_for_project(
                &context,
                "client-1".to_string(),
                gwt::FrontendEvent::LoadKnowledgeBridge {
                    id: issue_id.clone(),
                    knowledge_kind: KnowledgeKind::Issue,
                    request_id: None,
                    selected_number: None,
                    refresh: false,
                },
            )
            .is_empty());
        wait_for_recorded_event("knowledge bridge dispatch", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::Dispatch(dispatched)
                        if dispatched.iter().any(|outbound| matches!(
                            outbound.event,
                            BackendEvent::KnowledgeEntries { .. }
                        ))
                )
            })
        });
        let events_before_selection = events.lock().expect("event log").len();
        assert!(runtime
            .handle_frontend_event_for_project(
                &context,
                "client-1".to_string(),
                gwt::FrontendEvent::SelectKnowledgeBridgeEntry {
                    id: issue_id.clone(),
                    knowledge_kind: KnowledgeKind::Issue,
                    request_id: None,
                    number: 42,
                },
            )
            .is_empty());
        // SPEC #3170 FR-102 (T-947): selection is a cache-backed detail-only
        // path — it never rebuilds the list. With no resolvable cache entry
        // the completion is the correlated selection error.
        wait_for_recorded_event("knowledge bridge selection dispatch", &events, |events| {
            events[events_before_selection..].iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::Dispatch(dispatched)
                        if dispatched.iter().any(|outbound| matches!(
                            &outbound.event,
                            BackendEvent::KnowledgeError { .. }
                        ))
                )
            })
        });

        let cleanup_events = runtime.handle_frontend_event_for_project(
            &context,
            "client-1".to_string(),
            gwt::FrontendEvent::RunBranchCleanup {
                id: branches_id.clone(),
                branches: vec!["feature/missing".to_string()],
                delete_remote: false,
                force_filesystem_delete: false,
                operation_id: "cleanup-op-1".to_string(),
            },
        );
        assert!(cleanup_events.is_empty());
        wait_for_recorded_event("branch cleanup dispatch", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ProjectDispatch { events: dispatched, .. }
                        if dispatched.iter().any(|outbound| matches!(
                            outbound.event,
                            BackendEvent::BranchCleanupResult { .. }
                        ))
                )
            })
        });

        assert!(runtime
            .handle_frontend_event_for_project(
                &context,
                "client-1".to_string(),
                gwt::FrontendEvent::LaunchWizardAction {
                    action: LaunchWizardAction::Cancel,
                },
            )
            .is_empty());

        let wizard_events = runtime.handle_frontend_event_for_project(
            &context,
            "client-1".to_string(),
            gwt::FrontendEvent::OpenLaunchWizard {
                id: branches_id,
                branch_name: "feature/demo".to_string(),
                linked_issue_number: Some(42),
            },
        );
        assert_eq!(wizard_events.len(), 1);
        assert!(
            !runtime
                .project_state(&context)
                .expect("test project state")
                .launch_wizard
                .as_ref()
                .expect("launch wizard")
                .wizard
                .is_hydrating
        );

        let issue_events = runtime.handle_frontend_event_for_project(
            &context,
            "client-1".to_string(),
            gwt::FrontendEvent::OpenIssueLaunchWizard {
                id: issue_id.clone(),
                issue_number: 42,
            },
        );
        assert!(issue_events.is_empty());
        wait_for_recorded_event("issue launch preparation", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::IssueLaunchWizardPrepared(prepared)
                        if prepared.id == issue_id
                            && prepared.client_id == "client-1"
                            && prepared.issue_number == 42
                )
            })
        });
    }

    #[test]
    fn test_backend_connection_replies_through_async_dispatch() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, events) = sample_runtime_with_events(temp.path(), Vec::new(), None);

        let immediate_events = runtime.handle_frontend_event(
            "client-1".to_string(),
            gwt::FrontendEvent::TestBackendConnection {
                base_url: "ws://not-http".to_string(),
                api_key: "secret".to_string(),
            },
        );

        assert!(
            immediate_events.is_empty(),
            "blocking probe must not reply on the frontend event loop"
        );
        wait_for_recorded_event("backend connection dispatch", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::Dispatch(dispatched)
                        if dispatched.iter().any(|outbound| {
                            matches!(
                                &outbound.target,
                                DispatchTarget::Client(client_id) if client_id == "client-1"
                            ) && matches!(
                                &outbound.event,
                                BackendEvent::CustomAgentError {
                                    code: gwt::CustomAgentErrorCode::Probe,
                                    ..
                                }
                            )
                        })
                )
            })
        });
    }

    #[test]
    fn test_agent_backend_connection_replies_through_async_dispatch() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, events) = sample_runtime_with_events(temp.path(), Vec::new(), None);

        let immediate_events = runtime.handle_frontend_event(
            "client-1".to_string(),
            gwt::FrontendEvent::TestAgentBackendConnection {
                agent: gwt_agent::BuiltinAgentId::Codex,
                base_url: "ws://not-http".to_string(),
                api_key: "secret".to_string(),
            },
        );

        assert!(
            immediate_events.is_empty(),
            "blocking agent backend probe must not reply on the frontend event loop"
        );
        wait_for_recorded_event("agent backend connection completion", &events, |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::AgentBackendConnectionProbeComplete {
                        client_id,
                        agent: gwt_agent::BuiltinAgentId::Codex,
                        ..
                    } if client_id == "client-1"
                )
            })
        });
        let (client_id, agent, generation, event) = events
            .lock()
            .expect("event log")
            .iter()
            .find_map(|recorded| match recorded {
                UserEvent::AgentBackendConnectionProbeComplete {
                    client_id,
                    agent,
                    generation,
                    event,
                } => Some((client_id.clone(), *agent, *generation, event.clone())),
                _ => None,
            })
            .expect("agent backend completion");
        let dispatched = runtime
            .handle_agent_backend_connection_probe_complete(client_id, agent, generation, event);
        assert!(dispatched.iter().any(|outbound| {
            matches!(
                &outbound.target,
                DispatchTarget::Client(client_id) if client_id == "client-1"
            ) && matches!(
                &outbound.event,
                BackendEvent::AgentBackendError {
                    agent: gwt_agent::BuiltinAgentId::Codex,
                    code: gwt::CustomAgentErrorCode::Probe,
                    ..
                }
            )
        }));
    }

    #[test]
    fn agent_backend_connection_probe_drops_older_reverse_completion_per_client_and_agent() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
        let codex = gwt_agent::BuiltinAgentId::Codex;
        let claude = gwt_agent::BuiltinAgentId::ClaudeCode;

        let older_generation = runtime.register_agent_backend_connection_probe("client-1", codex);
        let newer_generation = runtime.register_agent_backend_connection_probe("client-1", codex);
        let other_agent_generation =
            runtime.register_agent_backend_connection_probe("client-1", claude);
        let other_client_generation =
            runtime.register_agent_backend_connection_probe("client-2", codex);

        let newer = runtime.handle_agent_backend_connection_probe_complete(
            "client-1".to_string(),
            codex,
            newer_generation,
            BackendEvent::BackendConnectionResult {
                models: vec!["newer".to_string()],
            },
        );
        assert_eq!(newer.len(), 1, "the newest completion is dispatched");
        assert!(matches!(
            &newer[0].target,
            DispatchTarget::Client(client_id) if client_id == "client-1"
        ));
        assert!(matches!(
            &newer[0].event,
            BackendEvent::BackendConnectionResult { models }
                if models.as_slice() == ["newer"]
        ));

        let older = runtime.handle_agent_backend_connection_probe_complete(
            "client-1".to_string(),
            codex,
            older_generation,
            BackendEvent::BackendConnectionResult {
                models: vec!["older".to_string()],
            },
        );
        assert!(
            older.is_empty(),
            "an older completion arriving after the newest result must not be dispatched"
        );

        assert_eq!(
            runtime
                .handle_agent_backend_connection_probe_complete(
                    "client-1".to_string(),
                    claude,
                    other_agent_generation,
                    BackendEvent::BackendConnectionResult {
                        models: vec!["other-agent".to_string()],
                    },
                )
                .len(),
            1,
            "a different agent has an independent generation"
        );
        assert_eq!(
            runtime
                .handle_agent_backend_connection_probe_complete(
                    "client-2".to_string(),
                    codex,
                    other_client_generation,
                    BackendEvent::BackendConnectionResult {
                        models: vec!["other-client".to_string()],
                    },
                )
                .len(),
            1,
            "a different client has an independent generation"
        );
    }

    #[test]
    fn wizard_handler_helpers_cover_preparation_focus_and_error_paths() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let (mut runtime, recorded_events) = sample_runtime_with_events(
            temp.path(),
            vec![sample_project_tab(
                "tab-1",
                "Repo",
                repo.clone(),
                ProjectKind::NonRepo,
                &[WindowPreset::Issue, WindowPreset::Claude],
            )],
            Some("tab-1"),
        );
        let claude_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Claude, 0);

        let mut missing_context = runtime.test_context();
        missing_context.tab_id = "missing".to_string();
        let missing_tab =
            runtime.handle_issue_launch_wizard_prepared(super::IssueLaunchWizardPrepared {
                project_context: missing_context,
                client_id: "client-1".to_string(),
                id: "issue-1".to_string(),
                knowledge_kind: KnowledgeKind::Issue,
                tab_id: "missing".to_string(),
                project_root: repo.clone(),
                issue_number: 7,
                result: Ok("feature/demo".to_string()),
            });
        assert!(
            missing_tab.is_empty(),
            "a stale project completion must be discarded"
        );

        let prepared_error =
            runtime.handle_issue_launch_wizard_prepared(super::IssueLaunchWizardPrepared {
                project_context: runtime.test_context(),
                client_id: "client-1".to_string(),
                id: "issue-1".to_string(),
                knowledge_kind: KnowledgeKind::Issue,
                tab_id: "tab-1".to_string(),
                project_root: repo.clone(),
                issue_number: 7,
                result: Err("No local branch is available for launch".to_string()),
            });
        assert!(matches!(
            prepared_error[0].event,
            BackendEvent::KnowledgeError { ref message, .. }
                if message == "No local branch is available for launch"
        ));

        let prepared_ok =
            runtime.handle_issue_launch_wizard_prepared(super::IssueLaunchWizardPrepared {
                project_context: runtime.test_context(),
                client_id: "client-1".to_string(),
                id: "issue-1".to_string(),
                knowledge_kind: KnowledgeKind::Issue,
                tab_id: "tab-1".to_string(),
                project_root: repo.clone(),
                issue_number: 7,
                result: Ok("feature/demo".to_string()),
            });
        assert_eq!(prepared_ok.len(), 1);
        assert!(matches!(
            prepared_ok[0].event,
            BackendEvent::LaunchWizardState { wizard: Some(_) }
        ));
        let issue_session = runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .as_ref()
            .expect("launch wizard");
        assert!(!issue_session.wizard.is_hydrating);
        let issue_view = issue_session.wizard.view();
        assert_eq!(issue_view.mode, gwt::LaunchWizardMode::Knowledge);
        assert_eq!(issue_view.branch_name, "work/issue-7");
        assert_eq!(issue_view.branch_mode, "create_new");
        assert!(!issue_view.show_branch_controls);
        let issue_config = issue_session
            .wizard
            .build_launch_config()
            .expect("issue launch config");
        assert_eq!(issue_config.branch.as_deref(), Some("work/issue-7"));
        assert_eq!(issue_config.base_branch.as_deref(), Some("feature/demo"));
        assert!(issue_config.working_dir.is_none());
        assert_eq!(
            issue_session.wizard.context.linked_issue_kind,
            Some(gwt::LinkedIssueKind::Issue)
        );
        assert_eq!(issue_session.wizard.context.linked_issue_number, Some(7));

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = None;
        let prepared_spec =
            runtime.handle_issue_launch_wizard_prepared(super::IssueLaunchWizardPrepared {
                project_context: runtime.test_context(),
                client_id: "client-1".to_string(),
                id: "spec-1".to_string(),
                knowledge_kind: KnowledgeKind::Spec,
                tab_id: "tab-1".to_string(),
                project_root: repo.clone(),
                issue_number: 2014,
                result: Ok("feature/demo".to_string()),
            });
        assert_eq!(prepared_spec.len(), 1);
        let spec_session = runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .as_ref()
            .expect("launch wizard");
        let spec_view = spec_session.wizard.view();
        assert_eq!(spec_view.mode, gwt::LaunchWizardMode::Knowledge);
        assert_eq!(spec_view.branch_name, "work/issue-2014");
        assert_eq!(spec_view.branch_mode, "create_new");
        assert!(!spec_view.show_branch_controls);
        let spec_config = spec_session
            .wizard
            .build_launch_config()
            .expect("spec launch config");
        assert_eq!(spec_config.branch.as_deref(), Some("work/issue-2014"));
        assert_eq!(spec_config.base_branch.as_deref(), Some("feature/demo"));
        assert!(spec_config.working_dir.is_none());
        assert_eq!(
            spec_session.wizard.context.linked_issue_kind,
            Some(gwt::LinkedIssueKind::Spec)
        );
        assert_eq!(spec_session.wizard.context.linked_issue_number, Some(2014));

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = None;
        assert!(runtime
            .handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Cancel)
            .is_empty());

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_focus_launch_wizard_session(
            "tab-1",
            &repo,
            Some("missing"),
        ));
        let missing_focus = runtime.handle_launch_wizard_action(
            &runtime.test_context(),
            LaunchWizardAction::ApplyQuickStart {
                index: 0,
                mode: QuickStartLaunchMode::Resume,
            },
        );
        assert!(!missing_focus.is_empty());

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_focus_launch_wizard_session(
            "tab-1",
            &repo,
            Some(&claude_id),
        ));
        let focus_events = runtime.handle_launch_wizard_action(
            &runtime.test_context(),
            LaunchWizardAction::ApplyQuickStart {
                index: 0,
                mode: QuickStartLaunchMode::Resume,
            },
        );
        assert!(focus_events.iter().any(|event| {
            matches!(
                &event.event,
                BackendEvent::LaunchWizardState {
                    wizard: Some(wizard)
                } if wizard.launch_materialization_pending
            )
        }));
        let request = {
            let mut recorded_events = recorded_events.lock().expect("event log");
            recorded_events
                .iter()
                .position(|event| {
                    matches!(
                        recorded_project_payload(event),
                        UserEvent::LaunchWizardLaunchMaterializationRequested { .. }
                    )
                })
                .map(|index| recorded_events.remove(index))
                .expect("launch materialization event")
        };
        let UserEvent::LaunchWizardLaunchMaterializationRequested {
            wizard_id,
            client_id,
            config,
        } = request
        else {
            unreachable!("matched above")
        };
        let focus_events = runtime
            .handle_launch_wizard_launch_materialization_requested(wizard_id, client_id, *config);
        assert!(focus_events.len() >= 2);
        assert!(runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none());

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-1", &repo));
        let cancel_events = runtime
            .handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Cancel);
        assert_eq!(cancel_events.len(), 1);
        assert!(matches!(
            cancel_events[0].event,
            BackendEvent::LaunchWizardState { wizard: None }
        ));

        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(sample_launch_wizard_session("tab-1", &repo));
        let update_events = runtime.handle_launch_wizard_action(
            &runtime.test_context(),
            LaunchWizardAction::SetLinkedIssue { issue_number: 99 },
        );
        assert_eq!(update_events.len(), 1);
        assert_eq!(
            runtime
                .project_state(&runtime.test_context())
                .expect("test project state")
                .launch_wizard
                .as_ref()
                .unwrap()
                .wizard
                .linked_issue_number,
            Some(99)
        );
    }

    #[test]
    fn launch_wizard_action_flow_launches_agent_when_selected_index_is_stale() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let (mut runtime, recorded_events) = sample_runtime_with_events(
            temp.path(),
            vec![sample_project_tab(
                "tab-1",
                "Repo",
                repo.clone(),
                ProjectKind::NonRepo,
                &[WindowPreset::Issue],
            )],
            Some("tab-1"),
        );
        runtime
            .project_state_mut(&runtime.test_context())
            .expect("test project state")
            .launch_wizard = Some(LaunchWizardSession {
            project_context: runtime.project_context("tab-1").unwrap(),
            tab_id: "tab-1".to_string(),
            wizard_id: "wizard-stale-agent".to_string(),
            wizard: LaunchWizardState::open_with(
                LaunchWizardContext {
                    selected_branch: sample_branch_entry("feature/demo"),
                    normalized_branch_name: "feature/demo".to_string(),
                    worktree_path: Some(repo.clone()),
                    quick_start_root: repo,
                    live_sessions: Vec::new(),
                    docker_context: None,
                    docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
                    // This NonRepo/Echo selection fixture is a non-producing launch.
                    linked_issue_number: None,
                    linked_issue_kind: None,
                    ultracode_supported: false,
                    claude_workflows_enabled: false,
                },
                sample_wizard_stale_agent_options(),
                Vec::new(),
            ),
            workspace_resume_context: None,
            agent_kanban_target: None,
            auto_submit_after_runtime_resolution: None,
            scheduler_profile_save: None,
            scheduler_launch_issue_number: None,
            origin: super::app_runtime::LaunchWizardOrigin::ManualLaunchAgent,
            manual_holder_intent: None,
        });
        {
            let wizard = &mut runtime
                .project_state_mut(&runtime.test_context())
                .expect("test project state")
                .launch_wizard
                .as_mut()
                .unwrap()
                .wizard;
            wizard.step = gwt::LaunchWizardStep::AgentSelect;
            wizard.selected = 0;
        }

        let set_agent_events = runtime.handle_launch_wizard_action(
            &runtime.test_context(),
            LaunchWizardAction::SetAgent {
                agent_id: "echo-agent".to_string(),
            },
        );
        assert_eq!(set_agent_events.len(), 1);
        assert_eq!(
            runtime
                .project_state(&runtime.test_context())
                .expect("test project state")
                .launch_wizard
                .as_ref()
                .unwrap()
                .wizard
                .error
                .as_deref(),
            None
        );

        let launch_events = runtime
            .handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Submit);

        assert!(launch_events.iter().any(|event| {
            matches!(
                event.event,
                BackendEvent::LaunchWizardState {
                    wizard: Some(ref wizard)
                } if wizard.launch_materialization_pending
            )
        }));
        let request = {
            let mut recorded_events = recorded_events.lock().expect("event log");
            recorded_events
                .iter()
                .position(|event| {
                    matches!(
                        recorded_project_payload(event),
                        UserEvent::LaunchWizardLaunchMaterializationRequested { .. }
                    )
                })
                .map(|index| recorded_events.remove(index))
                .expect("launch materialization event")
        };
        let UserEvent::LaunchWizardLaunchMaterializationRequested {
            wizard_id,
            client_id,
            config,
        } = request
        else {
            unreachable!("matched above")
        };
        let launch_events = runtime
            .handle_launch_wizard_launch_materialization_requested(wizard_id, client_id, *config);
        assert!(runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none());
        assert!(launch_events.iter().any(|event| {
            matches!(
                event.event,
                BackendEvent::LaunchWizardState { wizard: None }
            )
        }));
        let tab = runtime.tab("tab-1").expect("tab");
        assert!(tab
            .workspace
            .persisted()
            .windows
            .iter()
            .any(|window| window.preset == WindowPreset::Agent));
    }

    #[test]
    fn launch_completion_and_project_target_error_paths_are_reported() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let mut runtime = sample_runtime(
            temp.path(),
            vec![sample_project_tab(
                "tab-1",
                "Repo",
                repo.clone(),
                ProjectKind::NonRepo,
                &[WindowPreset::Claude, WindowPreset::Shell],
            )],
            Some("tab-1"),
        );
        let shell_id = window_id_for_preset(&runtime, "tab-1", WindowPreset::Shell, 0);
        runtime
            .window_details
            .insert(shell_id.clone(), "old detail".to_string());

        let status_events =
            runtime.handle_runtime_status(shell_id.clone(), WindowProcessStatus::Error, None);
        assert_eq!(status_events.len(), 2);
        assert!(!runtime.window_details.contains_key(&shell_id));
        assert!(matches!(
            status_events[0].event,
            BackendEvent::WindowState { ref window_id, state, .. }
                if window_id == &shell_id && state == WindowProcessStatus::Error
        ));
        assert!(matches!(
            status_events[1].event,
            BackendEvent::TerminalStatus { ref detail, .. } if detail.is_none()
        ));

        let project_missing_id = "tab-1::ghost-project".to_string();
        runtime.window_lookup.insert(
            project_missing_id.clone(),
            WindowAddress {
                tab_id: "missing".to_string(),
                raw_id: "ghost".to_string(),
            },
        );
        let project_missing =
            discard_late_owner_completion(&mut runtime, project_missing_id.clone());
        assert!(
            project_missing.is_empty(),
            "late completion without a live project owner must be discarded"
        );

        let raw_missing_id = "tab-1::ghost".to_string();
        runtime.window_lookup.insert(
            raw_missing_id.clone(),
            WindowAddress {
                tab_id: "tab-1".to_string(),
                raw_id: "ghost".to_string(),
            },
        );
        let raw_missing = runtime.start_window("tab-1", "ghost", WindowPreset::Agent);
        assert!(matches!(
            raw_missing[0].event,
            BackendEvent::WindowState { ref window_id, state, .. }
                if window_id == &raw_missing_id && state == WindowProcessStatus::Error
        ));
        assert!(matches!(
            raw_missing[1].event,
            BackendEvent::TerminalStatus { ref detail, .. }
                if detail.as_deref() == Some("Window not found")
        ));

        let shell_project_missing =
            discard_late_owner_completion(&mut runtime, project_missing_id.clone());
        assert!(
            shell_project_missing.is_empty(),
            "late completion without a live project owner must be discarded"
        );

        let shell_raw_missing = runtime.start_window("tab-1", "ghost", WindowPreset::Shell);
        assert!(matches!(
            shell_raw_missing[0].event,
            BackendEvent::WindowState { ref window_id, state, .. }
                if window_id == &raw_missing_id && state == WindowProcessStatus::Error
        ));
        assert!(matches!(
            shell_raw_missing[1].event,
            BackendEvent::TerminalStatus { ref detail, .. }
                if detail.as_deref() == Some("Window not found")
        ));

        let file = temp.path().join("not-a-dir.txt");
        fs::write(&file, "hello").expect("write file");
        let file_err = resolve_project_target(&file).expect_err("file target must fail");
        assert!(file_err.contains("selected project is not a directory"));

        let missing_dir = temp.path().join("missing");
        let missing_err = resolve_project_target(&missing_dir).expect_err("missing path must fail");
        assert!(missing_err.contains("failed to open project"));

        let bare = temp.path().join("bare.git");
        let status = gwt_core::process::hidden_command("git")
            .args(["init", "--bare"])
            .arg(&bare)
            .status()
            .expect("git init --bare");
        assert!(status.success(), "git init --bare failed");
        let target = resolve_project_target(&bare).expect("bare repo target");
        assert_eq!(target.kind, ProjectKind::Git);
        assert_eq!(target.project_root, dunce::canonicalize(&bare).unwrap());
    }

    #[test]
    fn exited_active_agent_window_is_marked_for_auto_close() {
        let window_id = "tab-1::claude-1";
        let sessions = HashMap::from([(
            window_id.to_string(),
            sample_active_agent_session("tab-1", window_id),
        )]);

        assert!(should_auto_close_agent_window(
            &sessions,
            window_id,
            &WindowProcessStatus::Exited,
        ));
        assert!(!should_auto_close_agent_window(
            &sessions,
            window_id,
            &WindowProcessStatus::Error,
        ));
    }

    #[test]
    fn non_agent_window_is_not_marked_for_auto_close() {
        assert!(!should_auto_close_agent_window(
            &HashMap::new(),
            "tab-1::shell-1",
            &WindowProcessStatus::Exited,
        ));
    }

    #[test]
    fn failed_completed_pane_status_is_not_auto_close_eligible() {
        let status = match PaneStatus::Completed(1) {
            PaneStatus::Completed(0) => WindowProcessStatus::Exited,
            PaneStatus::Completed(_) | PaneStatus::Error(_) => WindowProcessStatus::Error,
            PaneStatus::Running => WindowProcessStatus::Exited,
        };

        let window_id = "tab-1::claude-1";
        let sessions = HashMap::from([(
            window_id.to_string(),
            sample_active_agent_session("tab-1", window_id),
        )]);

        assert_eq!(status, WindowProcessStatus::Error);
        assert!(!should_auto_close_agent_window(
            &sessions, window_id, &status
        ));
    }

    #[test]
    fn close_window_from_workspace_removes_window_lookup_and_details() {
        let tab_id = "tab-1";
        let raw_window_id = "claude-1";
        let window_id = combined_window_id(tab_id, raw_window_id);
        let mut tabs = vec![sample_project_tab_with_window(
            tab_id,
            raw_window_id,
            WindowPreset::Claude,
            WindowProcessStatus::Exited,
        )];
        let mut window_lookup = HashMap::from([(
            window_id.clone(),
            WindowAddress {
                tab_id: tab_id.to_string(),
                raw_id: raw_window_id.to_string(),
            },
        )]);
        let mut window_details = HashMap::from([(window_id.clone(), "Process exited".to_string())]);

        assert!(close_window_from_workspace(
            &mut tabs,
            &mut window_lookup,
            &mut window_details,
            &window_id,
        ));
        assert!(tabs[0].workspace.window(raw_window_id).is_none());
        assert!(!window_lookup.contains_key(&window_id));
        assert!(!window_details.contains_key(&window_id));
    }

    /// Issue #3629 AC-9: a window restored from an older app generation can
    /// survive in a tab's workspace without a `window_lookup` entry (a
    /// "husk"). Close must still remove the workspace record instead of
    /// silently reporting failure forever.
    #[test]
    fn close_window_from_workspace_falls_back_to_tab_scan_without_lookup_entry() {
        let tab_id = "tab-1";
        let raw_window_id = "claude-1";
        let window_id = combined_window_id(tab_id, raw_window_id);
        let mut tabs = vec![sample_project_tab_with_window(
            tab_id,
            raw_window_id,
            WindowPreset::Claude,
            WindowProcessStatus::Exited,
        )];
        let mut window_lookup = HashMap::new();
        let mut window_details = HashMap::from([(window_id.clone(), "husk".to_string())]);

        assert!(
            close_window_from_workspace(
                &mut tabs,
                &mut window_lookup,
                &mut window_details,
                &window_id,
            ),
            "close must land via the tab scan fallback when the lookup entry is gone"
        );
        assert!(tabs[0].workspace.window(raw_window_id).is_none());
        assert!(!window_details.contains_key(&window_id));
    }

    #[test]
    fn app_state_view_includes_current_app_version() {
        let tabs = vec![sample_project_tab_with_window(
            "tab-1",
            "shell-1",
            WindowPreset::Shell,
            WindowProcessStatus::Ready,
        )];
        let view = app_state_view_from_parts(&tabs, Some("tab-1"), &[]);

        assert_eq!(view.app_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn resolve_project_target_uses_selected_directory_name_for_git_subdir_title() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("demo-repo");
        fs::create_dir_all(repo.join("apps/frontend")).expect("create repo dirs");
        let status = gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .current_dir(temp.path())
            .arg(&repo)
            .status()
            .expect("git init");
        assert!(status.success(), "git init failed");

        let selected = repo.join("apps/frontend");
        let target = resolve_project_target(&selected).expect("project target");

        assert_eq!(target.title, "frontend");
        assert_eq!(target.kind, gwt::ProjectKind::Git);
        assert_eq!(
            target.project_root,
            dunce::canonicalize(&repo).expect("canonical repo root"),
        );
    }

    #[test]
    fn local_branch_exists_surfaces_git_errors_for_invalid_repo() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let err = super::local_branch_exists(temp.path(), "feature/missing")
            .expect_err("non-repo path should surface git failure");

        assert!(err.contains("git show-ref --verify refs/heads/feature/missing"));
        assert!(err.contains(&temp.path().display().to_string()));
    }
    fn sample_windows_shell_launch_config() -> gwt_agent::LaunchConfig {
        let mut config = AgentLaunchBuilder::new(AgentId::ClaudeCode)
            .working_dir("E:/gwt/develop")
            .build();
        config.command = "bunx".to_string();
        config.args = vec![
            "@anthropic-ai/claude-code@latest".to_string(),
            "--print".to_string(),
        ];
        config.env_vars = HashMap::from([("TERM".to_string(), "xterm-256color".to_string())]);
        config.working_dir = Some(PathBuf::from("E:/gwt/develop"));
        config.runtime_target = LaunchRuntimeTarget::Host;
        config.docker_lifecycle_intent = DockerLifecycleIntent::Connect;
        config
    }

    #[test]
    fn build_shell_process_launch_for_host_uses_worktree_env() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let worktree = temp.path().join("repo-feature");
        fs::create_dir_all(&worktree).expect("create worktree");
        let mut config = ShellLaunchConfig {
            working_dir: Some(worktree.clone()),
            branch: Some("feature/gui".to_string()),
            base_branch: None,
            display_name: "Shell".to_string(),
            runtime_target: LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: DockerLifecycleIntent::Connect,
            env_vars: HashMap::from([("EXTRA_FLAG".to_string(), "1".to_string())]),
            remove_env: vec!["SECRET".to_string()],
            windows_shell: None,
            command_override: None,
            command_args_override: None,
        };

        let launch = build_shell_process_launch(&worktree, &mut config).expect("shell launch");

        assert!(!launch.command.is_empty());
        assert_eq!(launch.cwd.as_deref(), Some(worktree.as_path()));
        assert_eq!(launch.env.get("EXTRA_FLAG").map(String::as_str), Some("1"));
        assert_eq!(
            launch.env.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some(worktree.display().to_string().as_str())
        );
        assert_eq!(
            config.env_vars.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some(worktree.display().to_string().as_str())
        );
        assert_eq!(launch.remove_env, expected_launch_remove_env(&["SECRET"]));
    }

    #[test]
    fn build_shell_process_launch_for_host_uses_selected_windows_shell() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let worktree = temp.path().join("repo-feature");
        fs::create_dir_all(&worktree).expect("create worktree");
        let mut config = ShellLaunchConfig {
            working_dir: Some(worktree.clone()),
            branch: Some("feature/gui".to_string()),
            base_branch: None,
            display_name: "Shell".to_string(),
            runtime_target: LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: DockerLifecycleIntent::Connect,
            env_vars: HashMap::new(),
            remove_env: Vec::new(),
            windows_shell: Some(gwt_agent::WindowsShellKind::WindowsPowerShell),
            command_override: None,
            command_args_override: None,
        };

        let launch = build_shell_process_launch(&worktree, &mut config).expect("shell launch");

        if cfg!(windows) {
            assert_eq!(launch.command, "powershell");
            assert_eq!(launch.args, vec!["-NoLogo".to_string()]);
        } else {
            // On non-Windows, the defensive platform guard ignores windows_shell
            // and falls back to detect_shell_program().
            assert_ne!(launch.command, "powershell");
            assert_ne!(launch.command, "cmd.exe");
        }
    }

    #[test]
    fn build_shell_process_launch_for_host_uses_command_override() {
        // SPEC-3151 FR-010: a command override (the OpenCode setup launcher)
        // replaces the detected interactive shell while keeping the worktree
        // env and GWT_PROJECT_ROOT.
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let worktree = temp.path().join("repo-feature");
        fs::create_dir_all(&worktree).expect("create worktree");
        let mut config = ShellLaunchConfig {
            working_dir: Some(worktree.clone()),
            branch: Some("feature/gui".to_string()),
            base_branch: None,
            display_name: "OpenCode Setup".to_string(),
            runtime_target: LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: DockerLifecycleIntent::Connect,
            env_vars: HashMap::new(),
            remove_env: Vec::new(),
            windows_shell: None,
            command_override: Some("bunx".to_string()),
            command_args_override: Some(vec![
                "opencode-ai@latest".to_string(),
                "auth".to_string(),
                "login".to_string(),
            ]),
        };

        let launch = build_shell_process_launch(&worktree, &mut config).expect("shell launch");

        assert_eq!(launch.command, "bunx");
        assert_eq!(
            launch.args,
            vec![
                "opencode-ai@latest".to_string(),
                "auth".to_string(),
                "login".to_string()
            ]
        );
        assert_eq!(launch.cwd.as_deref(), Some(worktree.as_path()));
        assert_eq!(
            launch.env.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some(worktree.display().to_string().as_str())
        );
    }

    #[test]
    fn windows_shell_process_command_mapping_is_owned_by_launch_runtime() {
        assert_eq!(
            super::launch_runtime::windows_shell_process_command(
                gwt_agent::WindowsShellKind::CommandPrompt
            ),
            "cmd.exe"
        );
        assert_eq!(
            super::launch_runtime::windows_shell_process_command(
                gwt_agent::WindowsShellKind::WindowsPowerShell
            ),
            "powershell"
        );
        assert_eq!(
            super::launch_runtime::windows_shell_process_command(
                gwt_agent::WindowsShellKind::PowerShell7
            ),
            "pwsh"
        );
    }

    #[test]
    fn command_prompt_agent_wrapper_preserves_spaced_cmd_path() {
        let mut config = sample_windows_shell_launch_config();
        config.command = r"C:\Program Files\nodejs\npx.cmd".to_string();
        config.args = vec![
            "--yes".to_string(),
            "@anthropic-ai/claude-code@latest".to_string(),
            "value with space".to_string(),
        ];
        config.windows_shell = Some(gwt_agent::WindowsShellKind::CommandPrompt);

        apply_windows_host_shell_wrapper(&mut config).expect("wrap command prompt");

        assert_eq!(config.command, "cmd.exe");
        assert_eq!(
            config.args,
            vec![
                "/d".to_string(),
                "/v:on".to_string(),
                "/k".to_string(),
                "%GWT_WINDOWS_HOST_SHELL_EXPRESSION%".to_string()
            ]
        );
        let expression = config
            .env_vars
            .get("GWT_WINDOWS_HOST_SHELL_EXPRESSION")
            .expect("cmd wrapper expression");
        #[cfg(not(windows))]
        assert!(expression.contains(
            r#"call "C:\Program Files\nodejs\npx.cmd" --yes @anthropic-ai/claude-code@latest "value with space""#
        ));
        #[cfg(windows)]
        {
            let inner = config
                .env_vars
                .get(gwt_core::process::WINDOWS_CMD_WRAPPER_EXPRESSION_ENV)
                .expect("resolver-owned inner cmd expression");
            assert_eq!(
                inner,
                r#""C:\Program Files\nodejs\npx.cmd" "--yes" "@anthropic-ai/claude-code@latest" "value with space""#
            );
            assert!(
                expression.contains(gwt_core::process::WINDOWS_CMD_WRAPPER_EXPRESSION_ENV),
                "{expression}"
            );
        }
        assert!(expression.contains("[gwt] launching agent"));
        assert!(expression.contains("[gwt] command:"));
        assert!(expression.contains("[gwt] process exited with status !GWT_AGENT_EXIT!"));
        assert!(expression.contains("exit !GWT_AGENT_EXIT!"));
    }

    #[test]
    fn powershell_agent_wrapper_quotes_spaced_path_and_single_quotes() {
        let mut config = sample_windows_shell_launch_config();
        config.command = r"C:\Program Files\nodejs\npx.cmd".to_string();
        config.args = vec!["value's".to_string()];
        config.windows_shell = Some(gwt_agent::WindowsShellKind::PowerShell7);

        apply_windows_host_shell_wrapper(&mut config).expect("wrap powershell");

        assert_eq!(config.command, "pwsh");
        assert_eq!(config.args[0], "-NoLogo");
        assert_eq!(config.args[1], "-NoProfile");
        assert_eq!(config.args[2], "-Command");
        let script = config.args[3].as_str();
        #[cfg(not(windows))]
        {
            assert!(
                script.contains(r"& 'C:\Program Files\nodejs\npx.cmd'"),
                "{script}"
            );
            assert!(script.contains("'value''s'"));
        }
        #[cfg(windows)]
        {
            let inner = config
                .env_vars
                .get(gwt_core::process::WINDOWS_CMD_WRAPPER_EXPRESSION_ENV)
                .expect("resolver-owned inner cmd expression");
            assert_eq!(inner, r#""C:\Program Files\nodejs\npx.cmd" "value's""#);
            assert!(
                script.contains(gwt_core::process::WINDOWS_CMD_WRAPPER_EXPRESSION_ENV),
                "{script}"
            );
        }
        assert!(script.contains("[gwt] launching agent"));
        assert!(script.contains("[gwt] process exited with status"));
        assert!(script.contains("exit $gwtExitCode"));
    }

    #[test]
    fn install_launch_gwt_bin_env_prefers_public_gwt_binary_for_host_sessions() {
        let current_exe = PathBuf::from(
            r"C:\Users\Example\AppData\Local\Temp\bunx-1234567890-@akiojin\gwt@latest\node_modules\@akiojin\gwt\bin\gwt.exe",
        );
        let stable = PathBuf::from(r"C:\Users\Example\.bun\bin\gwt.exe");
        let mut env = HashMap::new();

        install_launch_gwt_bin_env_with_lookup(
            &mut env,
            LaunchRuntimeTarget::Host,
            &current_exe,
            |command| {
                assert_eq!(command, "gwtd");
                Some(stable.clone())
            },
        )
        .expect("install GWT_BIN_PATH");

        assert_eq!(
            env.get(gwt_agent::GWT_BIN_PATH_ENV).map(String::as_str),
            Some(stable.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn docker_bundle_override_content_mounts_gwtd_only_for_agents() {
        let home = PathBuf::from("/home/example");
        let bundle = docker_bundle_mounts_for_home(&home);
        let content = docker_bundle_override_content("app", &bundle, "docker")
            .expect("Docker managed override");

        assert!(content.contains("/home/example/.gwt/bin/gwtd-linux:/usr/local/bin/gwtd:ro"));
        assert!(!content.contains("/usr/local/bin/gwt:ro"));
        assert!(!content.contains("gwtd-linux:/usr/local/bin/gwt:ro"));
        assert!(content.contains("host.docker.internal:host-gateway"));

        let parsed: serde_yaml::Value =
            serde_yaml::from_str(&content).expect("override must parse as YAML");
        let services = parsed
            .get("services")
            .and_then(|v| v.as_mapping())
            .expect("services key must be a YAML mapping");
        let service_def = services
            .get(serde_yaml::Value::String("app".to_string()))
            .and_then(|v| v.as_mapping())
            .expect("service entry must be a mapping");
        let volumes = service_def
            .get(serde_yaml::Value::String("volumes".to_string()))
            .and_then(|v| v.as_sequence())
            .expect("volumes must be a sequence");
        assert_eq!(volumes.len(), 1);
    }

    #[test]
    fn issue_and_spec_presets_route_to_knowledge_bridge_kind() {
        assert_eq!(
            knowledge_kind_for_preset(WindowPreset::Issue),
            Some(KnowledgeKind::Issue)
        );
        assert_eq!(
            knowledge_kind_for_preset(WindowPreset::Spec),
            Some(KnowledgeKind::Issue)
        );
        assert_eq!(knowledge_kind_for_preset(WindowPreset::Branches), None);
    }

    #[test]
    fn normalize_active_tab_id_prefers_existing_selection_or_first_tab() {
        let tabs = vec![
            sample_project_tab_with_window(
                "tab-1",
                "shell-1",
                WindowPreset::Shell,
                WindowProcessStatus::Ready,
            ),
            sample_project_tab_with_window(
                "tab-2",
                "claude-1",
                WindowPreset::Claude,
                WindowProcessStatus::Running,
            ),
        ];

        assert_eq!(
            super::normalize_active_tab_id(&tabs, None),
            Some("tab-1".to_string())
        );
        assert_eq!(
            super::normalize_active_tab_id(&tabs, Some("tab-2".to_string())),
            Some("tab-2".to_string())
        );
        assert_eq!(
            super::normalize_active_tab_id(&tabs, Some("missing".to_string())),
            Some("tab-1".to_string())
        );
        assert_eq!(super::normalize_active_tab_id(&[], None), None);
    }

    #[test]
    fn recent_project_and_path_helpers_dedupe_and_fallback() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let project_dot = project.join(".");
        let entries = vec![
            gwt::RecentProjectEntry {
                path: project.clone(),
                title: "repo".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
            gwt::RecentProjectEntry {
                path: project_dot.clone(),
                title: "repo-dot".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
        ];

        let deduped = super::dedupe_recent_projects(entries);
        assert_eq!(deduped.len(), 1);
        assert!(super::same_worktree_path(&project, &project_dot));

        let fallback = super::fallback_project_target(project.clone());
        assert_eq!(fallback.project_root, project);
        assert_eq!(fallback.kind, gwt::ProjectKind::NonRepo);
        assert_eq!(fallback.title, "repo");
    }

    #[test]
    fn client_hub_dispatches_broadcast_and_targeted_messages() {
        let hub = super::ClientHub::default();
        let client_one = hub.register("client-1".to_string());
        let client_two = hub.register("client-2".to_string());

        hub.dispatch(vec![
            transport_all(gwt::BackendEvent::ProjectOpenError {
                message: "broadcast".to_string(),
                request_id: None,
            }),
            super::OutboundEvent::reply(
                "client-2",
                gwt::BackendEvent::ProjectOpenError {
                    message: "targeted".to_string(),
                    request_id: None,
                },
            ),
        ]);

        let first = client_one.try_recv().expect("broadcast for client one");
        assert!(first.contains("broadcast"));
        assert!(client_one.try_recv().is_none());

        let second = client_two.try_recv().expect("broadcast for client two");
        let third = client_two.try_recv().expect("targeted for client two");
        assert!(second.contains("broadcast"));
        assert!(third.contains("targeted"));

        hub.unregister("client-1");
        hub.dispatch(vec![transport_all(gwt::BackendEvent::ProjectOpenError {
            message: "after-unregister".to_string(),
            request_id: None,
        })]);
        assert!(
            client_one.try_recv().is_none(),
            "unregistered client receives nothing further"
        );
        assert!(client_two
            .try_recv()
            .expect("client two should still receive messages")
            .contains("after-unregister"));
    }

    #[test]
    fn branch_package_runner_and_env_helpers_cover_common_cases() {
        assert_eq!(
            super::normalize_branch_name("refs/remotes/origin/feature/gui"),
            "feature/gui"
        );
        assert_eq!(super::normalize_branch_name("origin/develop"), "develop");
        assert_eq!(super::origin_remote_ref("develop"), "origin/develop");
        assert_eq!(
            super::origin_remote_ref("refs/remotes/origin/feature/gui"),
            "origin/feature/gui"
        );

        let branch = super::synthetic_branch_entry("feature/gui");
        assert_eq!(branch.name, "feature/gui");
        assert_eq!(branch.scope, BranchScope::Local);
        assert!(!branch.is_head);

        assert!(super::command_matches_runner(
            "C:/Users/test/bunx.cmd",
            "bunx"
        ));
        assert!(!super::command_matches_runner(
            "C:/Users/test/node.exe",
            "bunx"
        ));
        assert!(super::is_valid_docker_env_key("GOOD_NAME"));
        assert!(!super::is_valid_docker_env_key("9BAD"));
        assert_eq!(
            super::docker_compose_exec_env_args(&HashMap::from([
                ("Z_VAR".to_string(), "last".to_string()),
                ("BAD-NAME".to_string(), "ignored".to_string()),
                ("A_VAR".to_string(), "first".to_string()),
            ])),
            vec![
                "-e".to_string(),
                "A_VAR=first".to_string(),
                "-e".to_string(),
                "Z_VAR=last".to_string(),
            ]
        );
        assert_eq!(
            super::normalize_docker_launch_action(
                DockerLifecycleIntent::Restart,
                gwt_docker::ComposeServiceStatus::Running,
            ),
            super::DockerLaunchServiceAction::Restart
        );
        assert_eq!(
            super::normalize_docker_launch_action(
                DockerLifecycleIntent::Connect,
                gwt_docker::ComposeServiceStatus::Stopped,
            ),
            super::DockerLaunchServiceAction::Start
        );
    }

    #[test]
    fn docker_defaults_and_mount_helpers_prefer_devcontainer_settings() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project_root = temp.path().join("repo");
        let devcontainer_dir = project_root.join(".devcontainer");
        fs::create_dir_all(&devcontainer_dir).expect("devcontainer dir");
        let compose_file = project_root.join("docker-compose.yml");
        fs::write(&compose_file, "services:\n  app:\n    image: alpine:3.20\n").expect("compose");
        fs::write(
            devcontainer_dir.join("devcontainer.json"),
            r#"{
  "dockerComposeFile": ["missing.yml", "../docker-compose.yml"],
  "service": "app",
  "workspaceFolder": "/workspaces/repo"
}"#,
        )
        .expect("devcontainer config");

        let files = gwt_docker::DockerFiles {
            dockerfile: None,
            compose_file: Some(compose_file.clone()),
            devcontainer_dir: Some(devcontainer_dir),
        };

        let defaults =
            super::docker_devcontainer_defaults(&project_root, &files).expect("defaults");
        assert_eq!(defaults.service.as_deref(), Some("app"));
        assert_eq!(
            defaults.workspace_folder.as_deref(),
            Some("/workspaces/repo")
        );
        assert_eq!(defaults.compose_files.len(), 1);
        assert!(super::same_worktree_path(
            &defaults.compose_files[0],
            &compose_file
        ));
        assert!(super::same_worktree_path(
            super::docker_compose_file_for_launch(&project_root, &files)
                .unwrap()
                .as_deref()
                .expect("compose file for launch"),
            &compose_file,
        ));

        let service = gwt_docker::ComposeService {
            name: "app".to_string(),
            image: Some("alpine:3.20".to_string()),
            platform: None,
            ports: Vec::new(),
            depends_on: Vec::new(),
            working_dir: None,
            volumes: vec![gwt_docker::compose::ComposeVolumeMount {
                source: project_root.display().to_string(),
                target: "/workspaces/repo".to_string(),
                mode: None,
            }],
        };
        assert_eq!(
            super::compose_workspace_mount_target(&project_root, &service),
            Some("/workspaces/repo".to_string())
        );
        assert!(super::mount_source_matches_project_root(".", &project_root));
        assert!(super::mount_source_matches_project_root(
            &project_root.display().to_string(),
            &project_root,
        ));
    }

    #[test]
    fn docker_launch_plan_merges_devcontainer_compose_files_and_rebases_relative_mounts() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        let devcontainer_dir = project.join(".devcontainer");
        fs::create_dir_all(&devcontainer_dir).expect("create devcontainer dir");
        let base = devcontainer_dir.join("base.yml");
        let override_file = devcontainer_dir.join("override.yml");
        fs::write(
            &base,
            "services:\n  app:\n    image: alpine:3.19\n    volumes:\n      - ../:/workspace/base\n",
        )
        .expect("write base compose");
        fs::write(
            &override_file,
            "services:\n  app:\n    volumes:\n      - ../:/workspace/override\n",
        )
        .expect("write override compose");
        fs::write(
            devcontainer_dir.join("devcontainer.json"),
            r#"{
  "dockerComposeFile": ["base.yml", "override.yml"],
  "service": "app"
}"#,
        )
        .expect("write devcontainer");

        let plan = super::resolve_docker_launch_plan(&project, None).expect("launch plan");
        assert_eq!(plan.compose_files.len(), 2);
        assert!(super::same_worktree_path(&plan.compose_files[0], &base));
        assert!(super::same_worktree_path(
            &plan.compose_files[1],
            &override_file
        ));
        assert!(super::same_worktree_path(&plan.compose_file, &base));
        assert_eq!(plan.container_cwd, "/workspace/override");
    }

    #[test]
    fn worktree_git_and_misc_helpers_cover_repo_paths_and_defaults() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-q", "-b", "develop"])
            .current_dir(&repo)
            .status()
            .expect("git init");
        assert!(init.success(), "git init failed");
        let config_name = gwt_core::process::hidden_command("git")
            .args(["config", "user.name", "Codex"])
            .current_dir(&repo)
            .status()
            .expect("git config user.name");
        assert!(config_name.success(), "git config user.name failed");
        let config_email = gwt_core::process::hidden_command("git")
            .args(["config", "user.email", "codex@example.com"])
            .current_dir(&repo)
            .status()
            .expect("git config user.email");
        assert!(config_email.success(), "git config user.email failed");
        fs::write(repo.join("README.md"), "repo\n").expect("write readme");
        let add = gwt_core::process::hidden_command("git")
            .args(["add", "README.md"])
            .current_dir(&repo)
            .status()
            .expect("git add");
        assert!(add.success(), "git add failed");
        let commit = gwt_core::process::hidden_command("git")
            .args(["commit", "-qm", "init"])
            .current_dir(&repo)
            .status()
            .expect("git commit");
        assert!(commit.success(), "git commit failed");
        let branch = gwt_core::process::hidden_command("git")
            .args(["branch", "feature/demo"])
            .current_dir(&repo)
            .status()
            .expect("git branch");
        assert!(branch.success(), "git branch failed");

        assert!(super::local_branch_exists(&repo, "feature/demo").unwrap());
        assert!(!super::local_branch_exists(&repo, "feature/missing").unwrap());

        let preferred = temp.path().join("feature-demo");
        let worktrees = vec![gwt_git::WorktreeInfo {
            path: preferred.clone(),
            branch: Some("feature/demo".to_string()),
            locked: false,
            prunable: false,
        }];
        assert_eq!(
            super::suffixed_worktree_path(&preferred, 2),
            Some(temp.path().join("feature-demo-2"))
        );
        assert_eq!(
            super::first_available_worktree_path(&preferred, &worktrees),
            Some(temp.path().join("feature-demo-2"))
        );
        assert!(super::worktree_path_is_occupied(&preferred, &worktrees));
        assert!(super::same_worktree_path(&repo, &repo.join(".")));

        let env = super::spawn_env();
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert!(
            env.contains_key("PATH"),
            "PTY spawn env must inherit the process PATH"
        );

        assert_eq!(
            super::parse_github_remote_url("git@github.com:akiojin/gwt.git"),
            Some(("akiojin".to_string(), "gwt".to_string()))
        );
        assert_eq!(
            super::parse_github_remote_url("https://github.com/akiojin/gwt/"),
            Some(("akiojin".to_string(), "gwt".to_string()))
        );
        assert_eq!(
            super::parse_github_remote_url("ssh://example.com/akiojin/gwt"),
            None
        );

        let health = tokio::runtime::Runtime::new()
            .expect("tokio runtime")
            .block_on(super::health_handler());
        assert_eq!(health, "ok");
    }

    #[test]
    fn prune_orphan_intake_worktrees_removes_clean_keeps_dirty_and_is_bounded() {
        // SPEC-3214 T-006: on startup, `.intake-*` worktrees left by a crash
        // are reaped — clean ones removed, dirty ones kept, capped per run.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let manager = gwt_git::WorktreeManager::new(&repo);

        let clean_a = temp.path().join(".intake-a");
        let clean_b = temp.path().join(".intake-b");
        let dirty = temp.path().join(".intake-dirty");
        for path in [&clean_a, &clean_b, &dirty] {
            manager
                .create_detached("HEAD", path)
                .expect("intake worktree");
        }
        fs::write(dirty.join("wip.txt"), "unsaved").expect("dirty file");

        // A real BRANCH worktree that happens to be named `.intake-*` must be
        // left alone by the reaper (codex #3236 P2).
        let branch_named = temp.path().join(".intake-branch");
        manager
            .create_from_base("HEAD", "feature/keep", &branch_named)
            .expect("branch worktree");

        // A clean intake whose ONLY content is a gwt-generated hook config must
        // still reap (codex #3237): launched intakes materialize managed hooks.
        let generated_hook = temp.path().join(".intake-hook");
        manager
            .create_detached("HEAD", &generated_hook)
            .expect("intake worktree");
        gwt_skills::generate_settings_local(&generated_hook).expect("generate hook config");

        let codex_config_path = temp.path().join(".codex/config.toml");
        let trusted_projects = [&clean_a, &clean_b, &dirty, &branch_named, &generated_hook]
            .into_iter()
            .map(|path| {
                gwt_skills::register_codex_managed_project_trust(path, &codex_config_path)
                    .expect("seed Codex project trust")
                    .project_path
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();

        let removed = super::prune_orphan_intake_worktrees(&repo, 10);
        assert_eq!(
            removed, 3,
            "clean detached intakes reap, including one with only a generated hook config"
        );
        assert!(
            !generated_hook.exists(),
            "an intake with only a gwt-generated hook config is reaped (codex #3237)"
        );
        assert!(
            !clean_a.exists() && !clean_b.exists(),
            "clean intake pruned"
        );
        assert!(
            dirty.exists() && dirty.join("wip.txt").exists(),
            "dirty intake kept — never destroy uncommitted work"
        );
        assert!(
            branch_named.exists(),
            "a real branch worktree named .intake-* is never reaped"
        );
        let config: toml::Value = toml::from_str(
            &fs::read_to_string(&codex_config_path).expect("read Codex config after prune"),
        )
        .expect("parse Codex config after prune");
        let projects = config
            .get("projects")
            .and_then(toml::Value::as_table)
            .expect("remaining project table");
        for removed_project in [
            &trusted_projects[0],
            &trusted_projects[1],
            &trusted_projects[4],
        ] {
            assert!(
                !projects.contains_key(removed_project),
                "pruned worktree trust must be revoked: {removed_project}"
            );
        }
        for retained_project in [&trusted_projects[2], &trusted_projects[3]] {
            assert_eq!(
                projects
                    .get(retained_project)
                    .and_then(toml::Value::as_table)
                    .and_then(|project| project.get("trust_level"))
                    .and_then(toml::Value::as_str),
                Some("trusted"),
                "retained worktree trust must remain: {retained_project}"
            );
        }

        // Bounded: a second batch of clean intakes is capped at the limit.
        let clean_c = temp.path().join(".intake-c");
        let clean_d = temp.path().join(".intake-d");
        for path in [&clean_c, &clean_d] {
            manager
                .create_detached("HEAD", path)
                .expect("intake worktree");
        }
        let removed_bounded = super::prune_orphan_intake_worktrees(&repo, 1);
        assert_eq!(removed_bounded, 1, "prune is bounded per run");
    }

    #[test]
    fn orphan_intake_kept_for_a_file_is_not_looked_at_again_until_that_changes() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let manager = gwt_git::WorktreeManager::new(&repo);
        let orphans = ["untracked", "ignored", "changed"]
            .map(|name| temp.path().join(format!(".intake-{name}")));
        for path in &orphans {
            manager
                .create_detached("HEAD", path)
                .expect("intake worktree");
        }
        let [untracked, ignored, changed] = &orphans;
        fs::write(untracked.join("wip.txt"), "unsaved").expect("untracked file");
        fs::write(repo.join(".git/info/exclude"), "*.secret\n").expect("exclude");
        fs::write(ignored.join("my.secret"), "unsaved").expect("ignored file");
        fs::write(changed.join("README.md"), "changed").expect("tracked change");
        // What one start asks Git about these worktrees.
        let start = || {
            let plan = super::plan_orphan_intake_worktree_prune(&repo).expect("plan");
            let before = gwt_core::process::thread_git_spawn_count();
            let removed = super::execute_orphan_intake_worktree_prune(plan, 10);
            (
                removed,
                gwt_core::process::thread_git_spawn_count() - before,
            )
        };

        assert_eq!(start(), (0, 3));
        // The tracked change names no file that would tell without Git.
        assert_eq!(start(), (0, 1));

        // Another file takes over, and the last one gone lets the worktree go.
        fs::write(untracked.join("more.txt"), "unsaved").expect("second file");
        fs::remove_file(untracked.join("wip.txt")).expect("first file gone");
        assert_eq!(start(), (0, 2));
        assert_eq!(start(), (0, 1));
        fs::remove_file(untracked.join("more.txt")).expect("second file gone");
        assert_eq!(start().0, 1);
        assert!(!untracked.exists());
        assert!(ignored.join("my.secret").exists() && changed.exists());
    }

    #[test]
    fn orphan_intake_prune_keeps_worktree_when_codex_trust_revocation_fails() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let orphan = temp.path().join(".intake-invalid-codex-config");
        gwt_git::WorktreeManager::new(&repo)
            .create_detached("HEAD", &orphan)
            .expect("create orphan intake worktree");
        let config_path = temp.path().join(".codex/config.toml");
        fs::create_dir_all(config_path.parent().expect("Codex config parent"))
            .expect("create Codex config parent");
        fs::write(&config_path, "projects = [\n").expect("write malformed Codex config");

        let removed = super::prune_orphan_intake_worktrees(&repo, 10);

        assert_eq!(removed, 0, "failed trust revocation is not a removal");
        assert!(
            orphan.exists(),
            "trust revocation failure must keep the orphan worktree"
        );
        assert_eq!(
            fs::read_to_string(config_path).expect("malformed config remains"),
            "projects = [\n"
        );
    }

    #[test]
    fn orphan_intake_prune_plan_never_reaps_worktree_created_after_startup_snapshot() {
        // Executing the plan revokes Codex project trust, which resolves its
        // config from the process-global `CODEX_HOME` (falling back to the real
        // user home). Pin it to this test's tempdir under the env lock, the same
        // way the sibling prune tests do: without it this test reads whichever
        // `CODEX_HOME` a concurrently running test happens to have installed —
        // including the deliberately malformed config written by
        // `orphan_intake_prune_keeps_worktree_when_codex_trust_revocation_fails`
        // — and then keeps the snapshotted orphan because trust cleanup failed,
        // so `removed` is 0 instead of 1 (Issue #4299).
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let manager = gwt_git::WorktreeManager::new(&repo);
        let startup_orphan = temp.path().join(".intake-startup-orphan");
        manager
            .create_detached("HEAD", &startup_orphan)
            .expect("startup orphan");

        let plan = super::plan_orphan_intake_worktree_prune(&repo).expect("startup prune plan");

        let launched_after_snapshot = temp.path().join(".intake-live-after-snapshot");
        manager
            .create_detached("HEAD", &launched_after_snapshot)
            .expect("later intake");
        let removed = super::execute_orphan_intake_worktree_prune(plan, 10);

        assert_eq!(removed, 1);
        assert!(!startup_orphan.exists(), "snapshotted orphan is reaped");
        assert!(
            launched_after_snapshot.exists(),
            "an intake materialized after startup snapshot is never treated as orphaned"
        );
    }

    #[test]
    fn resolve_ephemeral_launch_worktree_creates_detached_intake_worktree() {
        // SPEC-3214 T-003: an ephemeral intake launch materializes a detached
        // `.intake-*` worktree (no branch) and sets working_dir; the existing
        // branch-based launch path is untouched.
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);

        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        super::resolve_ephemeral_launch_worktree(
            &repo,
            Some("develop"),
            &mut working_dir,
            &mut env_vars,
        )
        .expect("ephemeral intake worktree resolves");

        let intake_dir = working_dir.expect("intake working_dir set");
        assert!(intake_dir.exists(), "intake worktree materialized");
        assert!(
            intake_dir
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".intake")),
            "intake worktree uses the .intake-* layout: {}",
            intake_dir.display()
        );
        assert!(env_vars
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &intake_dir)));

        // Detached HEAD: no current branch.
        let current =
            gwt_core::process::run_git_logged(&["branch", "--show-current"], Some(&intake_dir))
                .expect("git branch --show-current");
        assert!(
            String::from_utf8_lossy(&current.stdout).trim().is_empty(),
            "intake worktree is detached (branchless)"
        );

        // A second concurrent intake launch avoids the occupied path.
        let mut second_dir = None;
        let mut second_env = HashMap::new();
        super::resolve_ephemeral_launch_worktree(
            &repo,
            Some("develop"),
            &mut second_dir,
            &mut second_env,
        )
        .expect("second ephemeral intake worktree resolves");
        let second_dir = second_dir.expect("second intake working_dir");
        assert_ne!(
            second_dir, intake_dir,
            "collision avoided for concurrent intake"
        );
    }

    #[test]
    fn resolve_ephemeral_launch_worktree_fetches_origin_for_remote_base_ref() {
        // #3374: an intake worktree must be based on the FRESH origin state,
        // not the remote-tracking ref as of the last fetch. Advance origin
        // develop after the clone; the resolved intake worktree must contain
        // the new commit.
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let origin = init_git_clone_with_origin(&repo);

        // Advance origin: new commit in the seed repo, pushed to the bare
        // origin. The clone's remote-tracking origin/develop stays stale.
        let seed = temp.path().join("seed");
        fs::write(seed.join("fresh.txt"), "fresh\n").expect("write fresh file");
        for args in [
            vec!["add", "fresh.txt"],
            vec!["commit", "-qm", "advance develop"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(&seed)
                .status()
                .expect("git seed advance");
            assert!(status.success(), "git {:?} failed", args);
        }
        let status = gwt_core::process::hidden_command("git")
            .arg("push")
            .arg("-q")
            .arg(&origin)
            .arg("develop:develop")
            .current_dir(&seed)
            .status()
            .expect("git push origin");
        assert!(status.success(), "git push to origin failed");

        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        super::resolve_ephemeral_launch_worktree(
            &repo,
            Some("origin/develop"),
            &mut working_dir,
            &mut env_vars,
        )
        .expect("ephemeral intake worktree resolves");

        let intake_dir = working_dir.expect("intake working_dir set");
        assert!(
            intake_dir.join("fresh.txt").exists(),
            "intake worktree is based on the fetched origin tip, not the stale remote-tracking ref"
        );
    }

    #[test]
    fn resolve_ephemeral_launch_worktree_falls_back_to_head_without_origin_remote() {
        // #3374: a repo with no origin remote cannot fetch; an `origin/*` base
        // must fall back to HEAD instead of failing the intake launch.
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        for args in [
            vec!["init", "-q", "-b", "develop"],
            vec!["config", "user.name", "Codex Test"],
            vec!["config", "user.email", "codex@example.com"],
            vec!["commit", "-qm", "init", "--allow-empty"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(&repo)
                .status()
                .expect("git local repo setup");
            assert!(status.success(), "git {:?} failed", args);
        }

        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        super::resolve_ephemeral_launch_worktree(
            &repo,
            Some("origin/develop"),
            &mut working_dir,
            &mut env_vars,
        )
        .expect("intake in a remote-less repo falls back to HEAD");

        let intake_dir = working_dir.expect("intake working_dir set");
        assert!(
            intake_dir.exists(),
            "intake worktree materialized from HEAD"
        );
    }

    #[test]
    fn resolve_launch_worktree_helpers_cover_short_circuits_existing_and_remote_creation() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);

        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        let mut base_branch = None;
        super::resolve_launch_worktree_request(
            temp.path(),
            None,
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("branchless launch");
        assert!(working_dir.is_none());
        assert!(env_vars.is_empty());

        let scratch = temp.path().join("scratch");
        fs::create_dir_all(&scratch).expect("create scratch");
        let mut base_branch = None;
        super::resolve_launch_worktree_request(
            &scratch,
            Some("feature/demo"),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("non repo short circuit");
        assert!(working_dir.is_none());

        let detach = gwt_core::process::hidden_command("git")
            .args(["checkout", "--detach", "HEAD"])
            .current_dir(&repo)
            .status()
            .expect("detach head");
        assert!(detach.success(), "git checkout --detach failed");

        let mut base_branch = None;
        let mut detached_dir = None;
        let mut detached_env = HashMap::new();
        super::resolve_launch_worktree_request(
            &repo,
            Some("feature/detached"),
            &mut base_branch,
            &mut detached_dir,
            &mut detached_env,
        )
        .expect("detached repo still resolves branch worktree through worktree metadata");
        let detached_dir = detached_dir.expect("detached branch worktree dir");
        assert!(detached_dir.exists());
        assert!(detached_env
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &detached_dir)));

        let attach = gwt_core::process::hidden_command("git")
            .args(["checkout", "develop"])
            .current_dir(&repo)
            .status()
            .expect("reattach head");
        assert!(attach.success(), "git checkout develop failed");

        let mut current_dir = None;
        let mut current_env = HashMap::new();
        let mut base_branch = None;
        super::resolve_launch_worktree_request(
            &repo,
            Some("develop"),
            &mut base_branch,
            &mut current_dir,
            &mut current_env,
        )
        .expect("current branch worktree");
        assert!(current_dir
            .as_deref()
            .is_some_and(|value| super::same_worktree_path(value, &repo)));
        assert!(current_env
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &repo)));

        let mut knowledge_dir = None;
        let mut knowledge_env = HashMap::new();
        let mut base_branch = Some("develop".to_string());
        super::resolve_launch_worktree_request(
            &repo,
            Some("work/issue-7"),
            &mut base_branch,
            &mut knowledge_dir,
            &mut knowledge_env,
        )
        .expect("knowledge launch worktree");
        let knowledge_dir = knowledge_dir.expect("knowledge launch worktree dir");
        assert!(
            !super::same_worktree_path(&knowledge_dir, &repo),
            "Knowledge Launch must not reuse the current develop project root"
        );
        assert!(knowledge_env
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| { super::same_worktree_path(Path::new(value), &knowledge_dir) }));
        let output = gwt_core::process::hidden_command("git")
            .args(["branch", "--show-current"])
            .current_dir(&knowledge_dir)
            .output()
            .expect("current branch in knowledge worktree");
        assert!(
            output.status.success(),
            "git branch --show-current failed for knowledge worktree"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "work/issue-7"
        );

        let preset = temp.path().join("preset");
        let mut preset_dir = Some(preset.clone());
        let mut preset_env = HashMap::new();
        let mut base_branch = Some("develop".to_string());
        super::resolve_launch_worktree_request(
            &repo,
            Some("feature/ignored"),
            &mut base_branch,
            &mut preset_dir,
            &mut preset_env,
        )
        .expect("preselected working dir");
        assert_eq!(preset_dir.as_deref(), Some(preset.as_path()));
        assert!(preset_env.is_empty());

        let status = gwt_core::process::hidden_command("git")
            .args(["branch", "feature/existing"])
            .current_dir(&repo)
            .status()
            .expect("create feature branch");
        assert!(status.success(), "create feature branch failed");
        let existing_worktree = temp.path().join("feature-existing");
        let status = gwt_core::process::hidden_command("git")
            .args(["worktree", "add"])
            .arg(&existing_worktree)
            .arg("feature/existing")
            .current_dir(&repo)
            .status()
            .expect("git worktree add");
        assert!(status.success(), "git worktree add failed");

        let mut existing_dir = None;
        let mut existing_env = HashMap::new();
        let mut base_branch = Some("develop".to_string());
        super::resolve_launch_worktree_request(
            &repo,
            Some("feature/existing"),
            &mut base_branch,
            &mut existing_dir,
            &mut existing_env,
        )
        .expect("existing worktree");
        assert!(existing_dir
            .as_deref()
            .is_some_and(|value| super::same_worktree_path(value, &existing_worktree)));
        assert!(existing_env
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &existing_worktree)));

        let mut base_branch = Some("release".to_string());
        let mut missing_base_dir = None;
        let mut missing_base_env = HashMap::new();
        let err = super::resolve_launch_worktree_request(
            &repo,
            Some("feature/missing-base"),
            &mut base_branch,
            &mut missing_base_dir,
            &mut missing_base_env,
        )
        .expect_err("missing base branch");
        assert!(err.contains("remote base branch does not exist"));

        let mut created_dir = None;
        let mut created_env = HashMap::new();
        let mut base_branch = Some("develop".to_string());
        super::resolve_launch_worktree_request(
            &repo,
            Some("feature/created"),
            &mut base_branch,
            &mut created_dir,
            &mut created_env,
        )
        .expect("remote-backed worktree");
        let created_dir = created_dir.expect("created worktree dir");
        assert!(created_dir.exists());
        assert!(created_env
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &created_dir)));

        let output = gwt_core::process::hidden_command("git")
            .args(["branch", "--show-current"])
            .current_dir(&created_dir)
            .output()
            .expect("current branch in created worktree");
        assert!(output.status.success(), "git branch --show-current failed");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "feature/created"
        );

        let local_only_branch = gwt_core::process::hidden_command("git")
            .args(["branch", "feature/local-only"])
            .current_dir(&repo)
            .status()
            .expect("create local-only branch");
        assert!(
            local_only_branch.success(),
            "create local-only branch failed"
        );

        let mut local_only_dir = None;
        let mut local_only_env = HashMap::new();
        let mut base_branch = Some("develop".to_string());
        super::resolve_launch_worktree_request(
            &repo,
            Some("feature/local-only"),
            &mut base_branch,
            &mut local_only_dir,
            &mut local_only_env,
        )
        .expect("local-only worktree");
        let local_only_dir = local_only_dir.expect("local-only worktree dir");
        let local_remote = gwt_core::process::hidden_command("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                "refs/remotes/origin/feature/local-only",
            ])
            .current_dir(&repo)
            .status()
            .expect("check local-only remote ref");
        assert_eq!(
            local_remote.code(),
            Some(1),
            "local-only branch should not publish origin/feature/local-only from base branch"
        );
        assert!(local_only_env
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &local_only_dir)));

        let mut launch_config = AgentLaunchBuilder::new(AgentId::ClaudeCode)
            .branch("feature/existing")
            .base_branch("develop")
            .build();
        launch_config.working_dir = None;
        launch_config.env_vars = HashMap::new();
        super::resolve_launch_worktree(&repo, &mut launch_config).expect("agent launch wrapper");
        assert!(launch_config
            .working_dir
            .as_deref()
            .is_some_and(|value| super::same_worktree_path(value, &existing_worktree)));

        let mut shell_config = ShellLaunchConfig {
            working_dir: None,
            branch: Some("feature/existing".to_string()),
            base_branch: Some("develop".to_string()),
            display_name: "Shell".to_string(),
            runtime_target: LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: DockerLifecycleIntent::Connect,
            env_vars: HashMap::new(),
            remove_env: Vec::new(),
            windows_shell: None,
            command_override: None,
            command_args_override: None,
        };
        super::resolve_shell_launch_worktree(&repo, &mut shell_config)
            .expect("shell launch wrapper");
        assert!(shell_config
            .working_dir
            .as_deref()
            .is_some_and(|value| super::same_worktree_path(value, &existing_worktree)));
    }

    #[test]
    fn resolve_launch_worktree_continues_existing_remote_branch_without_new_work_branch() {
        // SPEC-2359 US-83 / FR-440 / FR-441 / SC-300: starting work from an
        // existing origin branch must materialize a worktree on a local branch
        // that tracks origin/<X> ("continue on the branch itself"), and must NOT
        // mint a new work/* branch. This locks the routing contract that both
        // entry points (Branches row + Launch Wizard picker) reuse.
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);

        // Publish an existing remote branch, then drop the local copy so only
        // origin/feature-foo remains (the "colleague pushed a branch" case).
        for args in [
            vec!["checkout", "-q", "-b", "feature-foo"],
            vec!["commit", "-q", "--allow-empty", "-m", "remote work"],
            vec!["push", "-q", "origin", "feature-foo"],
            vec!["checkout", "-q", "develop"],
            vec!["branch", "-D", "feature-foo"],
            vec!["fetch", "-q", "origin", "--prune"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(&repo)
                .status()
                .expect("git fixture step");
            assert!(status.success(), "git {:?} failed", args);
        }

        // Pre-conditions: no local feature-foo, origin/feature-foo present.
        let local = gwt_core::process::hidden_command("git")
            .args(["show-ref", "--verify", "--quiet", "refs/heads/feature-foo"])
            .current_dir(&repo)
            .status()
            .expect("probe local branch");
        assert_eq!(local.code(), Some(1), "local feature-foo must be absent");
        let remote = gwt_core::process::hidden_command("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                "refs/remotes/origin/feature-foo",
            ])
            .current_dir(&repo)
            .status()
            .expect("probe remote branch");
        assert!(remote.success(), "origin/feature-foo must exist");

        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        let mut base_branch = None;
        super::resolve_launch_worktree_request(
            &repo,
            Some("feature-foo"),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("continue existing remote branch");
        let worktree_dir = working_dir.expect("worktree dir for existing remote branch");
        assert!(worktree_dir.exists(), "worktree must be materialized");

        // The worktree HEAD is the remote branch itself, not a new work/* branch.
        let current = gwt_core::process::hidden_command("git")
            .args(["branch", "--show-current"])
            .current_dir(&worktree_dir)
            .output()
            .expect("current branch in worktree");
        assert!(current.status.success(), "git branch --show-current failed");
        assert_eq!(
            String::from_utf8_lossy(&current.stdout).trim(),
            "feature-foo"
        );

        // Local feature-foo tracks origin/feature-foo.
        let upstream = gwt_core::process::hidden_command("git")
            .args([
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "feature-foo@{upstream}",
            ])
            .current_dir(&worktree_dir)
            .output()
            .expect("upstream of feature-foo");
        assert!(upstream.status.success(), "no upstream configured");
        assert_eq!(
            String::from_utf8_lossy(&upstream.stdout).trim(),
            "origin/feature-foo"
        );

        // No work/* branch was created anywhere.
        let work_branches = gwt_core::process::hidden_command("git")
            .args(["branch", "--list", "work/*"])
            .current_dir(&repo)
            .output()
            .expect("list work branches");
        assert!(work_branches.status.success(), "git branch --list failed");
        assert!(
            String::from_utf8_lossy(&work_branches.stdout)
                .trim()
                .is_empty(),
            "Start Work from an existing remote branch must not mint a work/* branch"
        );
    }

    #[test]
    fn resolve_launch_worktree_uses_worktree_list_when_branch_probe_would_fail() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let branch = "feature/existing";
        let create_branch = gwt_core::process::hidden_command("git")
            .args(["branch", branch])
            .current_dir(&repo)
            .status()
            .expect("create branch");
        assert!(create_branch.success(), "create branch failed");
        let existing_worktree = temp.path().join("feature-existing");
        let add_worktree = gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-q"])
            .arg(&existing_worktree)
            .arg(branch)
            .current_dir(&repo)
            .status()
            .expect("add worktree");
        assert!(add_worktree.success(), "git worktree add failed");
        let detach = gwt_core::process::hidden_command("git")
            .args(["checkout", "--detach", "HEAD"])
            .current_dir(&repo)
            .status()
            .expect("detach head");
        assert!(detach.success(), "git checkout --detach failed");

        let mut base_branch = None;
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        let result = super::resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        );
        assert!(
            result.is_ok(),
            "selected branch should resolve through git worktree list before current-branch probe: {result:?}"
        );
        assert!(working_dir
            .as_deref()
            .is_some_and(|value| super::same_worktree_path(value, &existing_worktree)));
        assert!(env_vars
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &existing_worktree)));
    }

    #[test]
    fn resolve_launch_worktree_starts_from_the_default_branch_when_remote_develop_is_gone() {
        // Issue #5782: Git readers must serialize with process-wide PATH fixtures.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let origin = init_git_clone_with_origin(&repo);

        let main = gwt_core::process::hidden_command("git")
            .args(["checkout", "-qb", "main"])
            .current_dir(&repo)
            .status()
            .expect("git checkout main");
        assert!(main.success(), "git checkout main failed");
        let push_main = gwt_core::process::hidden_command("git")
            .args(["push", "origin", "main"])
            .current_dir(&repo)
            .status()
            .expect("git push main");
        assert!(push_main.success(), "git push main failed");
        let set_head = gwt_core::process::hidden_command("git")
            .args(["symbolic-ref", "HEAD", "refs/heads/main"])
            .current_dir(&origin)
            .status()
            .expect("set origin head");
        assert!(set_head.success(), "set origin head failed");
        let checkout_develop = gwt_core::process::hidden_command("git")
            .args(["checkout", "develop"])
            .current_dir(&repo)
            .status()
            .expect("git checkout develop");
        assert!(checkout_develop.success(), "git checkout develop failed");
        let refresh_head = gwt_core::process::hidden_command("git")
            .args(["remote", "set-head", "origin", "-a"])
            .current_dir(&repo)
            .status()
            .expect("refresh origin head");
        assert!(refresh_head.success(), "refresh origin head failed");
        let delete_develop = gwt_core::process::hidden_command("git")
            .args(["branch", "-D", "develop"])
            .current_dir(&origin)
            .status()
            .expect("delete origin develop");
        assert!(delete_develop.success(), "delete origin develop failed");

        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        let mut base_branch = Some("origin/develop".to_string());
        super::resolve_launch_worktree_request(
            &repo,
            Some("work/stale-develop"),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("a Start Work base that left the remote falls back to the default branch");

        let worktree = working_dir.expect("materialized worktree");
        assert_eq!(base_branch.as_deref(), Some("origin/main"));
        assert!(worktree.exists());
        // workspace-initialization FR-061: a launch writes nothing to the remote.
        let remote_develop = gwt_core::process::hidden_command("git")
            .args(["show-ref", "--verify", "--quiet", "refs/heads/develop"])
            .current_dir(&origin)
            .status()
            .expect("check the remote's develop");
        assert!(
            !remote_develop.success(),
            "develop must not come back on the remote"
        );
        assert!(env_vars
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &worktree)));
    }

    #[test]
    fn resolve_launch_worktree_prunes_missing_existing_worktree_before_recreating() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let branch = "feature/stale-worktree";
        let create_branch = gwt_core::process::hidden_command("git")
            .args(["branch", branch])
            .current_dir(&repo)
            .status()
            .expect("create branch");
        assert!(create_branch.success(), "create branch failed");
        let stale_worktree = temp.path().join("stale-worktree");
        let add = gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-q"])
            .arg(&stale_worktree)
            .arg(branch)
            .current_dir(&repo)
            .status()
            .expect("add worktree");
        assert!(add.success(), "git worktree add failed");
        fs::remove_dir_all(&stale_worktree).expect("remove stale worktree dir");

        let mut base_branch = Some("develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        super::resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("stale worktree should be pruned and recreated");

        let recreated = working_dir.expect("working dir");
        assert!(recreated.exists(), "recreated worktree path must exist");
        assert!(env_vars
            .get("GWT_PROJECT_ROOT")
            .is_some_and(|value| super::same_worktree_path(Path::new(value), &recreated)));
        let output = gwt_core::process::hidden_command("git")
            .args(["branch", "--show-current"])
            .current_dir(&recreated)
            .output()
            .expect("read recreated branch");
        assert!(output.status.success(), "branch --show-current failed");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), branch);
    }

    #[test]
    fn docker_launch_plan_and_helper_logic_cover_defaults_and_errors() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let project = temp.path().join("project");
        let devcontainer_dir = project.join(".devcontainer");
        fs::create_dir_all(&devcontainer_dir).expect("create devcontainer dir");
        fs::write(
            project.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine:3.19\n    volumes:\n      - .:/workspace/app\n  worker:\n    image: alpine:3.19\n    working_dir: /srv/worker\n",
        )
        .expect("write compose file");
        fs::write(
            devcontainer_dir.join("devcontainer.json"),
            r#"{
  "dockerComposeFile": "docker-compose.yml",
  "service": "app",
  "workspaceFolder": "/workspace/dev"
}"#,
        )
        .expect("write devcontainer");

        let plan = super::resolve_docker_launch_plan(&project, None).expect("launch plan");
        assert_eq!(plan.service, "app");
        assert_eq!(plan.container_cwd, "/workspace/dev");
        assert_eq!(plan.compose_file, project.join("docker-compose.yml"));

        let (context, status) = super::detect_wizard_docker_context_and_status(&project);
        let context = context.expect("docker context");
        assert!(context.services.contains(&"app".to_string()));
        assert_eq!(context.suggested_service.as_deref(), Some("app"));
        assert_eq!(status, gwt_docker::ComposeServiceStatus::Unknown);

        let multi = temp.path().join("multi");
        fs::create_dir_all(&multi).expect("create multi project");
        fs::write(
            multi.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine:3.19\n  worker:\n    image: alpine:3.19\n",
        )
        .expect("write multi compose");
        let multi_err = super::resolve_docker_launch_plan(&multi, None).expect_err("multi service");
        assert!(multi_err.contains("Multiple Docker services detected"));

        let invalid_service = super::resolve_docker_launch_plan(&project, Some("missing"))
            .expect_err("missing docker service");
        assert!(invalid_service.contains("Selected Docker service was not found"));

        let no_cwd = temp.path().join("no-cwd");
        fs::create_dir_all(&no_cwd).expect("create no-cwd project");
        fs::write(
            no_cwd.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine:3.19\n",
        )
        .expect("write no-cwd compose");
        let no_cwd_err =
            super::resolve_docker_launch_plan(&no_cwd, Some("app")).expect_err("no cwd");
        assert!(no_cwd_err.contains("missing working_dir/workspaceFolder"));

        let missing_compose =
            super::resolve_docker_launch_plan(temp.path(), None).expect_err("missing compose");
        assert!(missing_compose.contains("docker-compose.yml"));

        assert_eq!(
            super::normalize_docker_launch_action(
                DockerLifecycleIntent::Restart,
                gwt_docker::ComposeServiceStatus::Running,
            ),
            super::DockerLaunchServiceAction::Restart
        );
        assert_eq!(
            super::normalize_docker_launch_action(
                DockerLifecycleIntent::CreateAndStart,
                gwt_docker::ComposeServiceStatus::Exited,
            ),
            super::DockerLaunchServiceAction::Start
        );
        assert_eq!(
            super::normalize_docker_launch_action(
                DockerLifecycleIntent::Recreate,
                gwt_docker::ComposeServiceStatus::Stopped,
            ),
            super::DockerLaunchServiceAction::Recreate
        );

        assert_eq!(super::origin_remote_ref("develop"), "origin/develop");
        assert_eq!(
            super::origin_remote_ref("refs/remotes/origin/main"),
            "origin/main"
        );
        assert!(super::command_matches_runner("C:/tools/bunx.cmd", "bunx"));
        assert!(!super::command_matches_runner("C:/tools/node.exe", "bunx"));

        {
            let _docker_bin =
                gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", "podman");
            assert_eq!(super::docker_binary_for_launch(), "podman");
        }
    }

    #[cfg(unix)]
    #[test]
    fn wizard_docker_context_detection_does_not_spawn_docker_cli() {
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(
            project.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine:3.19\n",
        )
        .expect("write compose");

        let marker = temp.path().join("docker-called");
        let fake_docker = temp.path().join("docker");
        fs::write(
            &fake_docker,
            format!(
                "#!/bin/sh\nprintf called > '{}'\nexit 0\n",
                marker.display()
            ),
        )
        .expect("write fake docker");
        let mut perms = fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_docker, perms).expect("chmod fake docker");

        let (context, status) = {
            let _docker_bin =
                gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &fake_docker);
            super::detect_wizard_docker_context_and_status(&project)
        };

        let context = context.expect("docker context");
        assert_eq!(context.services, vec!["app".to_string()]);
        assert_eq!(context.suggested_service.as_deref(), Some("app"));
        assert_eq!(status, gwt_docker::ComposeServiceStatus::Unknown);
        assert!(
            !marker.exists(),
            "wizard context detection must not block on docker CLI status probes"
        );
    }

    #[test]
    fn finalize_docker_agent_launch_config_wraps_runtime_command_in_compose_exec() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).expect("create project");
        fs::write(
            project.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine:3.19\n    working_dir: /workspace/app\n",
        )
        .expect("write compose file");

        let mut config = sample_windows_shell_launch_config();
        config.runtime_target = LaunchRuntimeTarget::Docker;
        config.working_dir = Some(project.clone());
        config.docker_service = Some("app".to_string());
        config
            .env_vars
            .insert("EXTRA_FLAG".to_string(), "1".to_string());
        let runtime = super::resolved_test_docker_runtime(temp.path());
        let plan = super::resolve_docker_launch_plan(&project, Some("app"))
            .expect("resolve Docker launch plan");
        let binding = super::DockerLaunchBinding::capture_for_test(runtime.clone(), plan);

        let runtime_worktree =
            super::finalize_docker_agent_launch_config_with_binding(&mut config, Some(&binding))
                .expect("finalize docker launch")
                .expect("Docker runtime worktree");

        assert_eq!(config.command, runtime.binary());
        assert_eq!(runtime_worktree, "/workspace/app");
        assert_eq!(
            config.args,
            vec![
                "compose".to_string(),
                "-f".to_string(),
                project.join("docker-compose.yml").display().to_string(),
                "exec".to_string(),
                "-w".to_string(),
                "/workspace/app".to_string(),
                "-e".to_string(),
                "EXTRA_FLAG=1".to_string(),
                "-e".to_string(),
                "TERM=xterm-256color".to_string(),
                "app".to_string(),
                "bunx".to_string(),
                "@anthropic-ai/claude-code@latest".to_string(),
                "--print".to_string(),
            ]
        );
    }

    #[test]
    fn finalize_docker_agent_launch_config_includes_override_file_when_present() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).expect("create project");
        fs::write(
            project.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine:3.19\n    working_dir: /workspace/app\n",
        )
        .expect("write compose file");
        fs::write(
            project.join("docker-compose.override.yml"),
            "services:\n  app:\n    environment:\n      EXTRA: 1\n",
        )
        .expect("write override file");

        let mut config = sample_windows_shell_launch_config();
        config.runtime_target = LaunchRuntimeTarget::Docker;
        config.working_dir = Some(project.clone());
        config.docker_service = Some("app".to_string());
        let runtime = super::resolved_test_docker_runtime(temp.path());
        let plan = super::resolve_docker_launch_plan(&project, Some("app"))
            .expect("resolve Docker launch plan");
        let binding = super::DockerLaunchBinding::capture_for_test(runtime.clone(), plan);

        let _runtime_worktree =
            super::finalize_docker_agent_launch_config_with_binding(&mut config, Some(&binding))
                .expect("finalize docker launch");

        assert_eq!(config.command, runtime.binary());
        assert_eq!(
            config.args[..6],
            [
                "compose".to_string(),
                "-f".to_string(),
                project.join("docker-compose.yml").display().to_string(),
                "-f".to_string(),
                project
                    .join("docker-compose.override.yml")
                    .display()
                    .to_string(),
                "exec".to_string(),
            ]
        );
    }

    #[test]
    fn branch_selection_and_mount_helpers_cover_preferred_paths() {
        assert_eq!(
            super::normalize_branch_name("refs/remotes/origin/feature/coverage"),
            "feature/coverage"
        );
        assert_eq!(super::normalize_branch_name("origin/main"), "main");
        assert_eq!(
            super::normalize_branch_name("feature/coverage"),
            "feature/coverage"
        );

        let mut head = sample_branch_entry("feature/current");
        head.is_head = true;
        let entries = vec![sample_branch_entry("main"), head.clone()];
        assert_eq!(
            super::preferred_issue_launch_branch(&entries).as_deref(),
            Some("main")
        );
        assert_eq!(
            super::preferred_issue_launch_branch(&[head]).as_deref(),
            Some("feature/current")
        );
        assert!(super::preferred_issue_launch_branch(&[]).is_none());

        assert_eq!(
            super::knowledge_kind_for_preset(WindowPreset::Issue),
            Some(KnowledgeKind::Issue)
        );
        assert_eq!(
            super::knowledge_kind_for_preset(WindowPreset::Spec),
            Some(KnowledgeKind::Issue)
        );
        assert_eq!(super::knowledge_kind_for_preset(WindowPreset::Shell), None);

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let project_root = temp.path().join("repo");
        fs::create_dir_all(&project_root).expect("create project root");
        assert!(super::mount_source_matches_project_root(".", &project_root));
        assert!(super::mount_source_matches_project_root(
            "$PWD",
            &project_root
        ));
        assert!(super::mount_source_matches_project_root(
            &project_root.display().to_string(),
            &project_root,
        ));
        assert!(!super::mount_source_matches_project_root(
            "/tmp/somewhere-else",
            &project_root,
        ));

        let service = gwt_docker::ComposeService {
            name: "app".to_string(),
            image: Some("alpine:3.19".to_string()),
            platform: None,
            ports: Vec::new(),
            depends_on: Vec::new(),
            working_dir: Some("/workspace".to_string()),
            volumes: vec![gwt_docker::compose::ComposeVolumeMount {
                source: ".".to_string(),
                target: "/workspace".to_string(),
                mode: None,
            }],
        };
        assert_eq!(
            super::compose_workspace_mount_target(&project_root, &service).as_deref(),
            Some("/workspace")
        );

        let preferred = temp.path().join("feature");
        fs::create_dir_all(&preferred).expect("create preferred worktree path");
        let occupied = vec![gwt_git::WorktreeInfo {
            path: temp.path().join("feature-2"),
            branch: Some("feature/other".to_string()),
            locked: false,
            prunable: false,
        }];
        assert_eq!(
            super::suffixed_worktree_path(&preferred, 3).unwrap(),
            temp.path().join("feature-3")
        );
        assert_eq!(
            super::first_available_worktree_path(&preferred, &occupied).unwrap(),
            temp.path().join("feature-3")
        );
        assert!(super::worktree_path_is_occupied(
            &temp.path().join("feature-2"),
            &occupied,
        ));
        assert!(super::same_worktree_path(&project_root, &project_root));
    }

    #[test]
    fn git_and_cli_metadata_helpers_cover_parsing_and_repo_state() {
        let env = super::spawn_env();
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));

        assert_eq!(
            super::parse_github_remote_url("git@github.com:akiojin/gwt.git"),
            Some(("akiojin".to_string(), "gwt".to_string()))
        );
        assert_eq!(
            super::parse_github_remote_url("https://github.com/akiojin/gwt/"),
            Some(("akiojin".to_string(), "gwt".to_string()))
        );
        assert_eq!(
            super::parse_github_remote_url("https://example.com/repo"),
            None
        );

        let profile_temp = tempdir().expect("profile tempdir");
        let _gwt_home = ScopedGwtHome::set(profile_temp.path());
        let config_path = profile_temp.path().join("profile-config.toml");
        let mut settings = Settings::default();
        settings
            .profiles
            .add(Profile::new("dev"))
            .expect("add profile");
        settings.profiles.switch("dev").expect("switch active");
        settings
            .profiles
            .set_env_var("dev", "PATH", "/profile/bin:/usr/bin")
            .expect("set PATH");
        settings
            .profiles
            .set_env_var("dev", "PROFILE_ONLY", "enabled")
            .expect("set env");
        settings
            .profiles
            .add_disabled_env("dev", "SECRET")
            .expect("disable env");
        settings.save(&config_path).expect("save settings");

        let (effective_env, remove_env) =
            gwt_agent::LaunchEnvironment::from_active_profile_with_base(
                &config_path,
                [
                    ("PATH".to_string(), "/os/bin".to_string()),
                    ("SECRET".to_string(), "hidden".to_string()),
                ],
            )
            .expect("effective env")
            .into_parts();

        assert_eq!(
            effective_env.get("PATH").map(String::as_str),
            Some("/profile/bin:/usr/bin")
        );
        assert_eq!(
            effective_env.get("PROFILE_ONLY").map(String::as_str),
            Some("enabled")
        );
        assert!(!effective_env.contains_key("SECRET"));
        assert_eq!(remove_env, expected_launch_remove_env(&["SECRET"]));

        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .output()
            .expect("git init");
        assert!(init.status.success(), "git init failed");
        let remote = gwt_core::process::hidden_command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/akiojin/gwt.git",
            ])
            .current_dir(&repo)
            .output()
            .expect("git remote");
        assert!(remote.status.success(), "git remote add failed");
        let branch = gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "feature/coverage"])
            .current_dir(&repo)
            .output()
            .expect("git checkout");
        assert!(branch.status.success(), "git checkout failed");
        let config_name = gwt_core::process::hidden_command("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(&repo)
            .output()
            .expect("git config user.name");
        assert!(config_name.status.success(), "git config user.name failed");
        let config_email = gwt_core::process::hidden_command("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&repo)
            .output()
            .expect("git config user.email");
        assert!(
            config_email.status.success(),
            "git config user.email failed"
        );
        fs::write(repo.join("README.md"), "hello\n").expect("write README");
        let add = gwt_core::process::hidden_command("git")
            .args(["add", "README.md"])
            .current_dir(&repo)
            .output()
            .expect("git add");
        assert!(add.status.success(), "git add failed");
        let commit = gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "init"])
            .current_dir(&repo)
            .output()
            .expect("git commit");
        assert!(commit.status.success(), "git commit failed");

        assert_eq!(super::origin_remote_ref("main"), "origin/main");
        assert_eq!(
            super::current_git_branch(&repo).as_deref(),
            Ok("feature/coverage")
        );
        assert_eq!(
            super::local_branch_exists(&repo, "feature/coverage"),
            Ok(true)
        );
        assert_eq!(super::local_branch_exists(&repo, "missing"), Ok(false));
    }
}

fn apply_agent_frontend_dispatch_outcome(
    clients: &ClientHub,
    client_id: &str,
    outcome: AgentFrontendDispatchOutcome,
) {
    gwt::project_runtime::agent_dispatch::apply_dispatch_outcome(clients, client_id, outcome);
}

/// Issue #4145 AC-1: the startup route is measured from the first statement of
/// `main` to the moment the frontend reports its initial surfaces ready, so the sample covers
/// everything a person waits through — logging init, session restore, worktree
/// enumeration, the embedded server bind and the first render.
static PROCESS_STARTED_AT: OnceLock<std::time::Instant> = OnceLock::new();

/// Issue #8105: the moment the tray (or, without one, the published URL) lets a
/// person open the browser UI. gwt opens no browser itself, so from here until
/// a page is navigated the process is waiting for the person, not the reverse.
static STARTUP_OPENABLE_AT: OnceLock<std::time::Instant> = OnceLock::new();

/// Record the startup route exactly once per process.
///
/// The frontend can report readiness again after a reconnect; only the first report
/// is the startup a user experienced. `navigation_ms` is that page's time since
/// its navigation started; see [`gwt::perf::route::startup_route_wait`].
fn record_startup_perf_route_once(navigation_ms: Option<f64>) {
    static RECORDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RECORDED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some(started) = PROCESS_STARTED_AT.get() {
        let openable = STARTUP_OPENABLE_AT
            .get()
            .map(|openable| openable.saturating_duration_since(*started));
        gwt::perf::record_route(
            gwt::perf::PerfRoute::Startup,
            gwt::perf::route::startup_route_wait(started.elapsed(), openable, navigation_ms),
        );
    }
}

/// Record the descriptor ceiling the process runs under (Issue #4142 AC-3).
/// A raise that fell short of [`gwt_core::fd_limit::MIN_SOFT_FD_LIMIT`] is a
/// warning rather than a fatal error: gwt still runs, it just cannot host many
/// panes, and the log line is what makes that explicable afterwards.
fn log_startup_fd_limit(raise: gwt_core::fd_limit::FdLimitRaise) {
    let Some(after) = raise.after else {
        return;
    };
    let hard = if after.hard == u64::MAX {
        "unlimited".to_string()
    } else {
        after.hard.to_string()
    };
    let before_soft = raise.before.map(|limit| limit.soft).unwrap_or(after.soft);
    if raise.meets_minimum() {
        tracing::info!(
            target: "gwt::startup::fd_limit",
            soft_before = before_soft,
            soft_after = after.soft,
            hard = %hard,
            requested = raise.requested.unwrap_or(after.soft),
            "raised soft RLIMIT_NOFILE"
        );
    } else {
        tracing::warn!(
            target: "gwt::startup::fd_limit",
            soft_before = before_soft,
            soft_after = after.soft,
            hard = %hard,
            minimum = gwt_core::fd_limit::MIN_SOFT_FD_LIMIT,
            error = raise.error.as_deref().unwrap_or("none"),
            "soft RLIMIT_NOFILE stayed below the minimum gwt needs for concurrent PTY panes"
        );
    }
}

/// A completed initializer may race Quit before the event loop takes ownership.
/// Keep cleanup attached to the value even while it sits in the delivery channel.
struct PendingApp(Option<AppRuntime>);

impl PendingApp {
    fn take(mut self) -> AppRuntime {
        self.0.take().expect("initialized app")
    }
}

impl Drop for PendingApp {
    fn drop(&mut self) {
        if let Some(mut app) = self.0.take() {
            app.stop_all_runtimes();
            app.daemon_supervisor.shutdown();
        }
    }
}

fn bootstrap_app(
    proxy: AppEventProxy,
    attachment_uploads: AttachmentUploadStore,
    blocking_tasks: BlockingTaskSpawner,
    log_router: Option<gwt_core::logging::ProjectLogRouter>,
) -> std::io::Result<PendingApp> {
    // Run shared config maintenance on this bootstrap worker, outside the
    // native event loop and under the same lock used by agent launches.
    match gwt::managed_assets::garbage_collect_shared_codex_hook_trust() {
        Ok(removed) if removed > 0 => tracing::info!(removed, "collected missing Codex hook trust"),
        Ok(_) => {}
        Err(error) => eprintln!("gwt Codex hook trust collection: {error}"),
    }
    let mut pending = PendingApp(Some(AppRuntime::new(
        proxy,
        attachment_uploads,
        blocking_tasks,
    )?));
    let app = pending.0.as_mut().expect("created app");
    app.notices = gwt::notices::NoticeList::open(gwt_core::paths::gwt_home().join("notices.json"));
    if let Some(router) = log_router {
        app.set_project_log_router(router);
    }
    app.bootstrap();
    Ok(pending)
}

fn main() -> std::io::Result<()> {
    gwt::end_on_panic();
    let _ = PROCESS_STARTED_AT.set(std::time::Instant::now());
    let argv: Vec<String> = std::env::args().collect();
    // POSIX bound launches still host the gate here (the gate `exec`s the target
    // so the gated PID survives). Windows routes it to the console-subsystem
    // `gwtd` companion instead — see `gwt::pty_start_gate` and issue #3631.
    if argv.get(1).map(String::as_str) == Some(gwt::pty_start_gate::PTY_START_GATE_ARG) {
        let exit_code = match gwt_terminal::pty::run_start_gate_from_env() {
            Ok(exit_code) => exit_code,
            Err(error) => {
                eprintln!("PTY start gate failed: {error}");
                1
            }
        };
        std::process::exit(exit_code.clamp(0, 255));
    }
    // Issue #6476: the window that lets a phone in, started by the running gwt.
    if argv.get(1).map(String::as_str) == Some(gwt::mobile_host::consent::WINDOW_ARG) {
        std::process::exit(gwt::mobile_host::consent::run_window());
    }

    // Issue #8121: the app re-reads the Works on every update and writes some
    // itself, so it shares one decoded history and appends its updates.
    gwt_core::workspace_projection::enable_work_items_overlay_writes();

    // Hydrate process PATH before any subprocess can spawn. macOS GUI launches
    // via launchd inherit a minimal PATH that omits /usr/local/bin and
    // /opt/homebrew/bin, breaking docker / gh / claude / codex / bunx / npx
    // resolution. This call MUST run before any thread starts and before CLI
    // dispatch so spawned children inherit the augmented PATH.
    gwt_agent::environment::apply_host_path_hydration_to_std_env();

    let route = front_door_route(&argv);
    if !matches!(route, runtime_support::FrontDoorRoute::Gui) {
        // SPEC-1942 US-14 follow-up: Windows builds use
        // `windows_subsystem = "windows"` so stdout/stderr are detached by
        // default. CLI verbs need terminal IO and the
        // `LegacyServeUsageHint` route also needs stderr so users see
        // the migration hint, so attach to the parent console for any
        // non-GUI route.
        attach_parent_console_for_cli();
    }

    // Issue #2791: help / version print to stdout and exit 0 before any GUI
    // bootstrap.
    match route {
        runtime_support::FrontDoorRoute::Help => {
            print!("{}", gwt::cli::tray::TRAY_HELP_TEXT);
            std::process::exit(0);
        }
        runtime_support::FrontDoorRoute::Version => {
            println!("gwt {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        _ => {}
    }

    // SPEC #2920 Q9: `gwt serve` / `gwt --headless` have been removed.
    // Emit the canonical usage hint and exit before any GUI bootstrap so
    // legacy callers fail fast and visibly instead of silently bringing
    // up the WebView.
    if matches!(route, runtime_support::FrontDoorRoute::LegacyServeUsageHint) {
        eprintln!("{}", runtime_support::LEGACY_SERVE_USAGE_HINT);
        std::process::exit(2);
    }

    if !matches!(route, runtime_support::FrontDoorRoute::Gui) {
        if let Err(error) = run_cli(&argv) {
            eprintln!("CLI dispatch failed: {error}");
            std::process::exit(1);
        }
    }

    let startup_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let log_dir = logging_dir_for_startup_path(&startup_dir);

    // Install the tracing subscriber so that `tracing::debug!/info!` lands in
    // the startup project's canonical `gwt.log.YYYY-MM-DD`. The returned guard
    // must outlive the event loop; we bind it to `log_handles` and keep it
    // until `main` returns.
    //
    // Issue #1764: this MUST stay ahead of every startup step that can
    // terminate the front door. Windows builds use
    // `windows_subsystem = "windows"` and the tray route deliberately never
    // attaches a console, so the `eprintln!` diagnostics below reach nobody
    // there — the machine diagnostics log is the only post-mortem surface left
    // before a project has been resolved. Initialising after the
    // single-instance lock (as this used to) meant a stale Windows lock killed
    // gwt with no trace anywhere, and even the `GWT_FORCE_NEW_INSTANCE`
    // recovery hint was discarded for want of a subscriber.
    //
    // Diagnostic trace for intermittent key-input drop (bugfix/input-key) is
    // emitted at `debug` level under `target: "gwt_input_trace"`. Enable with
    // `RUST_LOG=gwt_input_trace=debug`.
    let mut log_handles = gwt_core::logging::init(gwt_core::logging::LoggingConfig::new(log_dir))
        .map_err(|error| {
            eprintln!("gwt logging init failed: {error}");
        })
        .ok();

    // SPEC #3700 / Issue #4145 AC-1: install the always-on performance
    // collector next to the logging subscriber, before any startup step that
    // can be measured. Fail-open — a disabled kill switch or an unwritable log
    // directory leaves every later `record_*` call a no-op.
    gwt::perf::install_from_settings();
    gwt::perf::startup::begin(*PROCESS_STARTED_AT.get().expect("process start instant"));

    // Issue #4142: a launchd-started GUI inherits soft `RLIMIT_NOFILE` = 256,
    // and every live PTY pane costs three descriptors, so the process runs out
    // of file descriptors at roughly 80 concurrent agents — after which PTY
    // creation, daemon connect, Issues prefs reads and tokio runtime
    // builds all fail with `Too many open files`. Raise the ceiling before any
    // pane can spawn, and record the value the process actually ended up with.
    log_startup_fd_limit(gwt_core::fd_limit::raise_soft_fd_limit());

    // Parse the tray/transient route before bootstrap and capture the launch
    // owner now: a parent lost during bootstrap must not become a resident.
    let tray_args = match gwt::cli::tray::parse_tray_argv(&argv) {
        Ok(parsed) => parsed,
        Err(err) => fatal_startup_exit(&mut log_handles, &err.to_string(), 2),
    };
    let transient_parent = tray_args
        .no_tray
        .then(gwt::cli::tray::lifetime::ParentProcess::capture);

    if let Err(error) = gwt::update_settings::migrate() {
        tracing::warn!(%error, "automatic-update preference migration failed; runtime auto-apply remains disabled");
    }
    // SPEC #2920: `gwt serve` is removed, so `main()` only ever reaches
    // this point on the GUI route. Phase 3 will rework the kind taxonomy
    // entirely to `(gwt_home, "tray", user_id)`; until then keep the
    // existing `Gui` kind so single-instance behaviour is unchanged.
    let lock_kind = gwt::gui_single_instance::LockKind::Gui;
    let lock_role_label = "GUI";
    let took_over = !gwt::gui_single_instance::force_new_instance_requested()
        && gwt::cli::tray::lock::wait_for_closing_instance(
            &gwt_core::paths::gwt_home(),
            CLOSING_INSTANCE_WAIT,
        );
    let _instance_lock_outcome = match acquire_after_closing(
        took_over,
        || {
            gwt::gui_single_instance::acquire_instance_lock(
                &gwt_core::paths::gwt_home(),
                &startup_dir,
                lock_kind,
            )
        },
        |error| {
            matches!(
                error,
                gwt::gui_single_instance::GuiInstanceLockError::AlreadyRunning { .. }
            )
        },
    ) {
        Ok(outcome) => outcome,
        Err(error @ gwt::gui_single_instance::GuiInstanceLockError::AlreadyRunning { .. }) => {
            fatal_startup_exit(
                &mut log_handles,
                &format!("gwt {lock_role_label} startup failed: {error}"),
                2,
            )
        }
        Err(error) => fatal_startup_exit(
            &mut log_handles,
            &format!("gwt {lock_role_label} startup failed: {error}"),
            1,
        ),
    };

    if let Err(error) = gwt::agent_registry::prepare_agent_storage() {
        fatal_startup_exit(
            &mut log_handles,
            &format!("Agent storage migration failed: {error}"),
            1,
        );
    }

    // SPEC #2920 Phase 4 / FR-011: acquire the per-user tray
    // single-instance lock. A second `gwt` launched by the same user
    // simply prints the running URL on stderr and exits 0 — the
    // tray-resident process is one per OS-login user.
    let mut tray_lock_handle = match acquire_after_closing(
        took_over,
        || gwt::cli::tray::lock::acquire(&gwt_core::paths::gwt_home()),
        |error| {
            matches!(
                error,
                gwt::cli::tray::lock::TrayLockError::AlreadyRunning { .. }
            )
        },
    ) {
        Ok(handle) => handle,
        Err(gwt::cli::tray::lock::TrayLockError::AlreadyRunning { url, .. }) => {
            // Issue #1764: not a failure, but from a console-less Windows
            // launch it looks identical to one — the user double-clicks gwt
            // and nothing appears. Record why so the log distinguishes
            // "declined to start a duplicate" from "crashed on startup".
            if url.trim().is_empty() {
                let message = "gwt: another tray-resident gwt instance is already running for this user (server still starting)";
                tracing::info!(target: "gwt::startup", "{message}");
                eprintln!("{message}");
            } else {
                let message = "gwt: another tray-resident gwt instance is already running for this user (set GWT_FORCE_NEW_INSTANCE=1 to start a second, coexisting instance)";
                tracing::info!(target: "gwt::startup", running_url = %url, "{message}");
                eprintln!("gwt browser URL: {url}");
                eprintln!("{message}");
            }
            return Ok(());
        }
        Err(error) => fatal_startup_exit(
            &mut log_handles,
            &format!("gwt tray lock acquire failed: {error}"),
            1,
        ),
    };

    // Only the singleton owner may bootstrap a staged update. A duplicate
    // launch must never install while another GUI still owns running panes.
    if update_front_door::try_apply_pending_update_at_bootstrap(&startup_dir) {
        return Ok(());
    }

    let runtime = {
        let _phase =
            gwt::perf::startup::PhaseTimer::start(gwt::perf::startup::StartupPhase::RuntimeInit);
        FrontDoorRuntime(Some(Runtime::new().expect("tokio runtime")), Arc::default())
    };

    // SPEC-3287 FR-028..FR-030: commit the embedded-server port before any
    // server task or browser URL can be published. Explicit `--port` values
    // and forced secondary instances remain transient; an implicit launch
    // reuses (or atomically replaces) the persisted port.
    let prepared_listener = match gwt::cli::tray::port::prepare_stable_listener(
        runtime.handle(),
        &gwt_core::paths::gwt_config_path(),
        tray_args.bind,
        gwt::cli::tray::port::StablePortRequest::new(
            tray_args.port,
            gwt::gui_single_instance::force_new_instance_requested(),
        ),
    ) {
        Ok(prepared) => prepared,
        Err(error) => fatal_startup_exit(
            &mut log_handles,
            &format!("gwt embedded server startup failed: {error}"),
            1,
        ),
    };
    let prepared_port = prepared_listener.port();
    let stable_port_outcome = prepared_listener.outcome();
    // SPEC #2920 Phase 4: the tray-resident process owns the event loop
    // but never opens a native Window. The `tao::EventLoop` integrates
    // with the OS runloop uniformly across macOS / Windows / Linux.
    //
    // Hide the macOS Dock icon at runtime via the activation-policy
    // API. `LSUIElement=true` in the .app bundle (Phase 9) covers the
    // Finder/Dock launch path, but `cargo run` / `target/debug/gwt`
    // launches bypass the bundle Info.plist and would otherwise show
    // the binary in the Dock and Cmd-Tab. Flipping the policy at
    // runtime keeps both launch surfaces consistent.
    //
    // Windows and Linux do not need a runtime equivalent: without a
    // visible `tao::Window` neither OS shows a taskbar entry for the
    // process, so the tray-only invariant holds without extra calls.
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Prohibited);
    }
    let proxy = AppEventProxy::new(event_loop.create_proxy());
    // SPEC #2920 Phase 4: the tray menu uses `tray_icon::menu::Menu`
    // (re-exported from `muda`), and `MenuEvent::set_event_handler` is
    // the single cross-platform callback. The legacy macOS native
    // menubar was removed alongside the wry WebView.
    let menu_proxy = proxy.clone();
    tray_icon::menu::MenuEvent::set_event_handler(Some(std::sync::Arc::new(
        move |event: tray_icon::menu::MenuEvent| {
            if gwt::cli::tray::menu::MenuAction::from_id(event.id.as_ref())
                == Some(gwt::cli::tray::menu::MenuAction::Quit)
            {
                spawn_gui_exit_backstop(GuiShutdownReason::QuitApp, GUI_SHUTDOWN_BACKSTOP_GRACE);
            }
            let _ = menu_proxy.send_event(UserEvent::MenuEvent(event));
        },
    )));
    let clients = ClientHub::default();
    let clients = clients.collecting_notice_signals();
    let attachment_uploads = AttachmentUploadStore::in_system_temp();
    drop(
        runtime
            .handle()
            .spawn_blocking(AttachmentUploadStore::remove_abandoned_in_system_temp),
    );
    let bootstrap_proxy = proxy.clone();
    let bootstrap_uploads = attachment_uploads.clone();
    let bootstrap_tasks =
        BlockingTaskSpawner::tokio(runtime.handle().clone(), Arc::clone(&runtime.1));
    let bootstrap_router = log_handles.as_ref().map(|handles| handles.router());
    let mut bootstrap_job = Some(move || {
        bootstrap_app(
            bootstrap_proxy,
            bootstrap_uploads,
            bootstrap_tasks,
            bootstrap_router,
        )
    });
    let (startup_tx, startup_rx) = std_mpsc::channel();
    let mut app: Option<AppRuntime> = None;
    let mut startup_events = Vec::new();
    let mut startup_quit_requested = false;
    let mut board_projection_watchers = BoardProjectionWatcherRegistry::default();
    let mut workspace_projection_watchers = WorkspaceProjectionWatcherRegistry::default();
    // Include unopened projects without blocking startup on a store-wide scan.
    if let Err(error) = std::thread::Builder::new()
        .name("project-write-cleanup".into())
        .spawn(|| {
            gwt_core::workspace_projection::prune_interrupted_project_writes(
                &gwt_core::paths::gwt_projects_dir(),
                gwt::process::host_process_liveness,
            );
        })
    {
        tracing::warn!(%error, "Could not start interrupted project write cleanup");
    }
    // Issue #3505: GUI-owned scheduled scan cadence. Without this tick no
    // component in the production topology ever runs scheduled scans, so
    // autonomous launches silently never happen.
    {
        let tick_proxy = proxy.clone();
        let interval = std::time::Duration::from_secs(
            gwt::SchedulerConfig::default().poll_interval_secs.max(60),
        );
        if let Err(error) = std::thread::Builder::new()
            .name("issue-monitor-scheduled-tick".to_string())
            .spawn(move || loop {
                std::thread::sleep(interval);
                if tick_proxy
                    .send_event(UserEvent::SchedulerScheduledTick)
                    .is_err()
                {
                    break;
                }
            })
        {
            tracing::error!(%error, "failed to start Issues scheduled tick thread");
        }
    }
    {
        let tick_proxy = proxy.clone();
        let interval = std::time::Duration::from_secs(
            gwt::SchedulerConfig::default().claim_heartbeat_interval_secs(),
        );
        if let Err(error) = std::thread::Builder::new()
            .name("issue-monitor-claim-renewal-tick".to_string())
            .spawn(move || loop {
                if tick_proxy
                    .send_event(UserEvent::SchedulerClaimRenewalTick)
                    .is_err()
                {
                    break;
                }
                std::thread::sleep(interval);
            })
        {
            tracing::error!(%error, "failed to start Issues claim renewal tick thread");
        }
    }
    // Issue #3633: the GUI is the subject that keeps a runtime daemon alive.
    // Nothing in production used to start one, so the daemon-only control
    // lane (`scan_now`, `daemon.subscribe`) was permanently unavailable.
    //
    // This fires immediately and then on its own short cadence, deliberately
    // not the scan poll interval: the first tick is what makes the control
    // lane available at launch instead of minutes later, and the cadence is
    // the worst-case gap after a daemon crash.
    {
        let tick_proxy = proxy.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("runtime-daemon-ensure-tick".to_string())
            .spawn(move || loop {
                if tick_proxy
                    .send_event(UserEvent::RuntimeDaemonEnsureTick)
                    .is_err()
                {
                    break;
                }
                std::thread::sleep(RUNTIME_DAEMON_ENSURE_INTERVAL);
            })
        {
            tracing::error!(%error, "failed to start the runtime daemon supervision thread");
        }
    }
    // Issue #3927 (SPEC #3340 FR-045): runtime-owned terminal convergence.
    // The observer needs a cadence finer than the scan poll so a settled
    // window closes within one tick after its 60-second grace.
    {
        let tick_proxy = proxy.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("terminal-convergence-tick".to_string())
            .spawn(move || loop {
                std::thread::sleep(app_runtime::terminal_convergence::TERMINAL_CONVERGENCE_TICK);
                if tick_proxy
                    .send_event(UserEvent::TerminalConvergenceTick)
                    .is_err()
                {
                    break;
                }
            })
        {
            tracing::error!(%error, "failed to start the terminal convergence tick thread");
        }
    }
    let mut board_daemon_subscribers = BoardDaemonSubscriberRegistry::default();
    if let Some(log_handles) = log_handles.as_mut() {
        if let Some(mut ui_rx) = log_handles.take_ui_rx() {
            let log_proxy = proxy.clone();
            drop(runtime.handle().spawn(async move {
                while let Some(entry) = ui_rx.recv().await {
                    let _ = log_proxy.send_event(UserEvent::LogEntry { entry });
                }
            }));
        }
    }

    // SPEC-2963 FR-005: bind a dedicated fixed loopback port for the OAuth
    // callback so remote Board sign-in works regardless of the (ephemeral or
    // operator-chosen) main port. Read fresh from config so a Settings change
    // takes effect on the next launch.
    let oauth_redirect_port = gwt_config::Settings::load()
        .map(|settings| settings.board.oauth_redirect_port)
        .unwrap_or(gwt_config::DEFAULT_OAUTH_REDIRECT_PORT);
    let mut server = EmbeddedServer::start_with_listener(
        &runtime,
        prepared_listener.into_listener(),
        oauth_redirect_port,
        proxy.clone(),
        clients.clone(),
        attachment_uploads,
        Some(tray_lock_handle.control_token().to_string()),
    )
    .expect("embedded server");
    debug_assert_eq!(server.bound_port(), prepared_port);
    let _ = proxy.send_event(UserEvent::MobileResume { is_start: true });
    if let gwt::cli::tray::port::StablePortOutcome::Replaced { previous } = stable_port_outcome {
        tracing::warn!(
            saved_port = previous.get(),
            bound_port = server.bound_port().get(),
            "Saved embedded server port was unavailable; using replacement and updating config"
        );
        eprintln!(
            "gwt: saved embedded server port {previous} was unavailable; using {} and updating config",
            server.bound_port()
        );
    }
    // SPEC #2920 Phase 4: own the browser URL so it can survive the
    // tao event_loop closure's 'static requirement (the closure moves
    // `server`, which the previous `&str` borrow blocked).
    let browser_url: String = server.url().to_string();
    let front_door = gui_front_door_launch_surface(&browser_url);
    // SPEC-2785 FR-E: hand the bound URL to AppRuntime so
    // `open_server_url_events` can gate `OpenServerUrl` requests against it.
    // SPEC-2970: background provider-usage poller. The shared handle lets the
    // Claude opt-in toggle request an immediate refresh.
    let usage_refresh = std::sync::Arc::new(usage_poller::UsageRefresh::default());
    let capacity_projects = Arc::new(RwLock::new(Vec::<(
        app_runtime::ProjectContext,
        (u64, u64),
        Option<gwt::agent_capacity::CapacityUpdate>,
    )>::new()));
    let usage_projects = Arc::new(RwLock::new(Vec::<PathBuf>::new()));
    // Issue #3616: the poller's account rows also reach AppRuntime, which owns
    // the provider-quota classifier. A dropped send just means this tick did
    // not corroborate; the screen notice remains the trigger.
    let usage_proxy = proxy.clone();
    usage_poller::spawn_usage_poller(
        &runtime,
        clients.clone(),
        usage_refresh.clone(),
        usage_projects.clone(),
        std::sync::Arc::new(move |accounts| {
            let _ = usage_proxy.send_event(UserEvent::ProviderUsageSnapshot { accounts });
        }),
    );
    drop(
        runtime
            .handle()
            .spawn(pm_audit_watch::run(clients.clone(), usage_projects.clone())),
    );
    let monitor_projects = Arc::new(RwLock::new(BTreeMap::new()));
    // Capacity observation belongs to the host, independently of browser clients.
    // Only open projects supply target candidates; registered projects consume
    // nothing unless the machine census finds a live PTY.
    let capacity_roots = capacity_projects.clone();
    let capacity_proxy = proxy.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("gwt-agent-capacity".into())
        .spawn(move || {
            let mut previous = BTreeMap::new();
            let mut memory_guard = gwt::machine_memory_guard::MachineMemoryGuard::default();
            let (mut places, mut settle_at) = (0, std::time::Instant::now());
            let mut speed_is_settled = false;
            // Before this version can add a project here (work-slots FR-025).
            if let Err(error) = gwt::earlier_agents::settle_notice() {
                tracing::warn!(%error, "whether agents were registered here is not known yet");
            }
            loop {
                gwt::agent_capacity::wait_for_next_look();
                // The number of this computer and its places (work-slots FR-007).
                // While a project cannot be read it is tried again each minute.
                if settle_at <= std::time::Instant::now() {
                    settle_at = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    gwt_core::freed_memory::release();
                    // The one speed (work-slots FR-017), taken over once.
                    if !speed_is_settled {
                        match gwt::earlier_agents::settle_speed() {
                            Ok(()) => speed_is_settled = true,
                            Err(error) => {
                                tracing::warn!(%error, "the speed of this computer is not taken over yet");
                            }
                        }
                    }
                    let settled =
                        gwt::machine_agent_settings::settle_worker_count().and_then(|policy| {
                            let count = policy.worker_count.filter(|count| *count != places);
                            if let Some(count) = count {
                                // Before the first project there is no list to
                                // hold them.
                                if gwt::agent_names::ensure_places(count)? {
                                    places = count;
                                }
                            }
                            Ok(())
                        });
                    if let Err(error) = settled {
                        tracing::warn!(%error, "the number of agents could not be settled");
                    }
                }
                let projects = capacity_roots
                    .read()
                    .map(|projects| projects.clone())
                    .unwrap_or_default();
                let roots = projects
                    .iter()
                    .map(|(context, _, _)| context.project_root.clone())
                    .collect::<Vec<_>>();
                // Each step names the same few folders many times over.
                use gwt_core::repo_hash::with_repo_identity_memo;
                with_repo_identity_memo(|_| {
                    if let Err(error) =
                        gwt::agent_capacity::refresh_machine_capacity_for_projects(&roots)
                    {
                        tracing::warn!(%error, "agent capacity observation failed");
                    }
                    memory_guard.tick(&roots);
                    // Told to the person once gwt can ask for a boost at all.
                    for news in gwt::boost_round::round(&roots) {
                        tracing::info!(?news, "boost");
                    }
                });
                previous.retain(|root, _| roots.contains(root));
                let census = gwt::agent_capacity::CapacityCensus::read();
                for (context, revision, accepted) in projects {
                    let root = context.project_root.clone();
                    // Never consume a notification before the initial full
                    // projection exists: a later ready tick must send it again.
                    let Some(accepted) = accepted else {
                        previous.remove(&root);
                        continue;
                    };
                    // Failed observations must also publish expiry instead of leaving
                    // an old positive Auto limit on a stopped Monitor.
                    let prior = previous
                        .get(&root)
                        .filter(|(old_context, _, _)| old_context == &context);
                    let update = with_repo_identity_memo(|_| {
                        gwt::agent_capacity::CapacityUpdate::read_from(
                            &census,
                            &root,
                            Some(&accepted),
                        )
                    });
                    let changed = prior
                        .is_none_or(|(_, (control_revision, _), _)| *control_revision != revision.0)
                        || update.changed_from(prior.map(|(_, _, update)| update))
                        // A newer status may have rejected the preceding send.
                        // Retry against that status, but not after our own
                        // successful application already accepted this value.
                        || prior.is_some_and(|(_, (_, status_revision), _)| {
                            *status_revision != revision.1 && update.changed_from(Some(&accepted))
                        });
                    if changed
                        && capacity_proxy
                            .send_event(UserEvent::SchedulerCapacityChanged {
                                context: context.clone(),
                                revision,
                                update: update.clone(),
                            })
                            .is_err()
                    {
                        return;
                    }
                    previous.insert(root, (context, revision, update));
                }
            }
        })
    {
        tracing::warn!(%error, "agent capacity sampler unavailable; Auto admission remains closed");
    }
    runtime_health_poller::spawn_runtime_health_poller(&runtime, clients.clone());
    eprintln!("gwt browser URL: {browser_url}");
    // SPEC-1939 T-IDX-109/110 / Issue #2584 — Playwright e2e seam.
    // When `GWT_BROWSER_URL_FILE` is set, the embedded server URL is also
    // written to that path so the CI workflow can read it back into
    // `GWT_PLAYWRIGHT_BASE_URL` without parsing stderr.
    write_browser_url_handoff_file(
        std::env::var(BROWSER_URL_FILE_ENV).ok().as_deref(),
        front_door.browser_url,
    );

    // Startup update check (T-031): keep only the wiring here.
    spawn_startup_update_check(&runtime, clients.clone(), proxy.clone());
    if !gwt::index_worker::automatic_background_index_disabled() {
        crate::project_index_bootstrap::ensure_refresh_broker_drain(proxy.clone());
    }
    let mut startup_index_projects = HashSet::new();

    // SPEC #2920 Phase 4 + 5: tray-resident front door. The wry/tao
    // native WebView path is removed; instead we build a tray-icon menu
    // with Hub / project intake / Projects / Copy URL / Quit and rely on the existing
    // `EmbeddedServer` + browser UI for the actual GUI surface. The tao
    // event_loop is still used to keep the OS runloop alive (NSApp on
    // macOS, MS message pump on Windows, GTK main loop on Linux). The
    // tray-icon's NSStatusItem / NotifyIcon / StatusNotifierItem keeps
    // the event source alive without needing a visible window.
    let tray_menu = Menu::new();
    let tray_open = MenuItem::with_id(
        gwt::cli::tray::menu::ids::OPEN,
        gwt::words::said("Starting… — Open in browser"),
        true,
        None,
    );
    let tray_copy_url_label = gwt::words::said(
        &gwt::cli::tray::menu::copy_url_label_for_browser_url(&browser_url),
    );
    let tray_copy_url = MenuItem::with_id(
        gwt::cli::tray::menu::ids::COPY_URL,
        tray_copy_url_label,
        true,
        None,
    );
    let tray_open_project = MenuItem::with_id(
        gwt::cli::tray::menu::ids::OPEN_PROJECT,
        gwt::words::said("Open Project…"),
        true,
        None,
    );
    let tray_clone = MenuItem::with_id(
        gwt::cli::tray::menu::ids::CLONE,
        gwt::words::said("Clone from GitHub…"),
        true,
        None,
    );
    let tray_needs_you = MenuItem::with_id(
        gwt::cli::tray::menu::ids::NEEDS_YOU,
        gwt::words::said(&gwt::cli::tray::menu::WaitingDecisions::default().menu_label()),
        true,
        None,
    );
    let tray_quit = MenuItem::with_id(
        gwt::cli::tray::menu::ids::QUIT,
        gwt::words::said("Quit"),
        true,
        None,
    );
    let tray_projects = Submenu::new(gwt::words::said("Projects"), false);
    let mut tray_generation = gwt::cli::tray::menu::TrayMenuGeneration::new(
        0,
        gwt::cli::tray::menu::TraySnapshot::default(),
        &browser_url,
    );
    tray_menu
        .append_items(&[
            &tray_open,
            &tray_needs_you,
            &tray_copy_url,
            &tray_projects,
            &PredefinedMenuItem::separator(),
            &tray_open_project,
            &tray_clone,
            &PredefinedMenuItem::separator(),
            &tray_quit,
        ])
        .expect("tray menu items");

    // Phase 4 Q7: tray-icon initialisation can fail on Linux when no
    // StatusNotifierItem host is running (GNOME 3.26+ without the
    // AppIndicator extension). Treat that as best-effort — the
    // embedded server still runs and `gwt open` (Phase 6) can still
    // surface the URL.
    let tray_icons = TrayIcons::load();
    let mut tray_look = TrayLook::default();
    let tray_icon_handle = if tray_args.no_tray {
        None
    } else {
        tray_icons.icon(&tray_look)
        .filter(|_| tray_library_is_installed())
        .and_then(|icon| {
            with_tray_icon(TrayIconBuilder::new(), icon)
                .with_tooltip(tray_look.tooltip())
                .with_menu(Box::new(tray_menu))
                .build()
                .ok()
        })
        .or_else(|| {
            tracing::warn!(
                target: "gwt_tray",
                "tray icon initialisation failed; running in fallback mode (use `gwt open` to launch the browser)"
            );
            None
        })
    };

    if tray_icon_handle.is_some() {
        gwt::perf::startup::mark(gwt::perf::startup::StartupPhase::TrayReady);
    }
    let _ = STARTUP_OPENABLE_AT.set(std::time::Instant::now());

    // Mark the URL on the tray lock file so a concurrent `gwt`
    // launch and `gwt open` invocation can read it back. Best effort —
    // failure to update the lock is logged and the server keeps
    // running.
    if let Err(error) = tray_lock_handle.set_url(&browser_url) {
        tracing::warn!(
            target: "gwt_tray",
            error = %error,
            "failed to write embedded server URL to tray lock file"
        );
    }

    // SPEC #2920 Phase 4 / FR-097: a stop signal goes through
    // `UserEvent::QuitApp`, so the event loop closure runs the same cleanup as
    // the tray Quit click.
    {
        let proxy = proxy.clone();
        shutdown_signals::watch(runtime.handle(), move || {
            let _ = proxy.send_event(UserEvent::QuitApp {
                reason: GuiShutdownReason::QuitApp,
            });
        });
    }

    if let Some(parent) = transient_parent {
        let transient_clients = clients.clone();
        let transient_proxy = proxy.clone();
        drop(runtime.handle().spawn(async move {
            let mut browser = gwt::cli::tray::lifetime::BrowserLifetime::default();
            loop {
                if !parent.is_alive() {
                    tracing::info!(target: "gwt_tray", "transient parent ended; shutting down");
                    let _ = transient_proxy.send_event(UserEvent::QuitApp {
                        reason: GuiShutdownReason::QuitApp,
                    });
                    break;
                }
                let (generation, connected) = transient_clients.browser_session_state();
                if browser.ended(generation, connected, std::time::Instant::now())
                    && transient_proxy
                        .send_event(UserEvent::TransientBrowserEnded { generation })
                        .is_err()
                {
                    break;
                }
                tokio::time::sleep(gwt::cli::tray::lifetime::POLL_INTERVAL).await;
            }
        }));
    }

    let mut gui_shutdown = GuiShutdownCoordinator::default();
    let mut update_apply_admission = update_front_door::UpdateApplyAdmission::default();
    let mut quit_after_update_attempt = None;
    let cancel_update_for_quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut board_refresh_queue = BoardRefreshQueue::default();
    let mut active_work_refresh_queue = ActiveWorkRefreshQueue::default();
    // Reuse the context-aware queue; roster refreshes do not retain Board views.
    let mut agent_roster_refresh_queue = BoardRefreshQueue::default();
    let mut agent_roster_refresh_pacer = AgentRosterRefreshPacer::default();
    let mut unwatched_rosters = UnwatchedRosters::default();
    let mut project_aggregate_refresh_pacer = ProjectAggregateRefreshPacer::default();

    let mut dispatch_watchdog = dispatch_watchdog::DispatchWatchdog::start();
    let mut dispatch_perf = gwt::perf::dispatch::DispatchCollector::start();
    let transient_dispatch_clients = clients.clone();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        // Early returns below must not sleep past a deferred aggregate refresh.
        project_aggregate_refresh_pacer.bound_wait(control_flow);
        let mut dispatch_timer = EventLoopDispatchTimer::start(&event, &mut dispatch_perf, &proxy);
        let mut watchdog_guard = dispatch_watchdog.enter(event_loop_dispatch_label(&event).as_str());
        let event = match event {
            Event::UserEvent(UserEvent::DrainAppEvents) => {
                let Some(event) = proxy.take_next() else { return; };
                Event::UserEvent(event)
            }
            event => event,
        };
        project_aggregate_refresh_pacer.observe(&event, app.as_ref());
        dispatch_timer.label = event_loop_dispatch_label(&event);
        watchdog_guard.set_event(dispatch_timer.label.as_str());
        let event = match event {
            Event::UserEvent(UserEvent::TransientBrowserEnded { generation }) => {
                let (current, connected) = transient_dispatch_clients.browser_session_state();
                if connected || current != generation || app.as_ref().is_some_and(|app| app.has_unfinished_continue_work()) { return; }
                Event::UserEvent(UserEvent::QuitApp { reason: GuiShutdownReason::QuitApp })
            }
            Event::UserEvent(UserEvent::MenuEvent(ref menu))
                if gwt::cli::tray::menu::MenuAction::from_id(menu.id.as_ref())
                    == Some(gwt::cli::tray::menu::MenuAction::Quit) =>
                Event::UserEvent(UserEvent::QuitApp { reason: GuiShutdownReason::QuitApp }),
            event => event,
        };
        if let Event::UserEvent(UserEvent::QuitApp { reason }) = &event {
            spawn_gui_exit_backstop(reason.clone(), GUI_SHUTDOWN_BACKSTOP_GRACE);
        } else if let Some(app) = app.as_mut() {
            clients.dispatch(app.flush_runtime_output_batches(std::time::Instant::now()));
            *control_flow = app.next_runtime_output_deadline()
                .map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        }
        // Quit wins even when the completed initializer and queued work race it.
        if app.is_none() {
            match &event {
                Event::UserEvent(UserEvent::QuitApp { reason }) => {
                    if !startup_quit_requested {
                        spawn_gui_exit_backstop(reason.clone(), GUI_SHUTDOWN_BACKSTOP_GRACE);
                        startup_quit_requested = true;
                    }
                    tray_open.set_text(gwt::words::said("Stopping…"));
                    server.shutdown();
                    // Keep dispatching until the worker returns ownership for cleanup.
                    // Tao exits the process without dropping the closure on Exit.
                    return;
                }
                Event::LoopDestroyed => {
                    proxy.close();
                    drop(std::mem::take(&mut startup_events));
                    server.shutdown();
                    return;
                }
                Event::UserEvent(UserEvent::StartupStopped) => {
                    proxy.close();
                    drop(std::mem::take(&mut startup_events));
                    *control_flow = ControlFlow::Exit;
                    return;
                }
                _ => {}
            }
        }
        if let Some(job) = bootstrap_job.take() {
            let sender = startup_tx.clone();
            let wake = proxy.clone();
            std::thread::Builder::new().name("app-bootstrap".into()).spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                    .unwrap_or_else(|_| Err(std::io::Error::other("app bootstrap panicked")));
                let _ = sender.send(result);
                let _ = wake.send_event(UserEvent::StartupReady);
            }).expect("spawn app bootstrap");
        }
        if app.is_none() {
            match startup_rx.try_recv() {
                Ok(Ok(pending)) => {
                    if startup_quit_requested {
                        let wake = proxy.clone();
                        std::thread::Builder::new().name("startup-cleanup".into()).spawn(move || {
                            drop(pending);
                            let _ = wake.send_event(UserEvent::StartupStopped);
                        }).expect("spawn startup cleanup");
                        return;
                    }
                    let mut ready = pending.take();
                    ready.set_agent_capability_issuer(server.agent_capability_issuer());
                    ready.set_server_url(browser_url.clone());
                    ready.set_usage_refresh(usage_refresh.clone());
                    gwt::github_apps::identity::install_for_window();
                    // A removal that the last run did not finish goes on.
                    gwt::github_apps::worker::continue_removals();
                    if let Ok(mut roots) = capacity_projects.write() {
                        *roots = ready.capacity_observation_contexts();
                    }
                    if let Ok(mut roots) = usage_projects.write() {
                        *roots = ready.provider_usage_project_roots();
                    }
                    if let Ok(mut projects) = monitor_projects.write() {
                        for context in ready.project_contexts() {
                            projects.insert(context.project_root, ready.sessions_dir.clone());
                        }
                    }
                    board_projection_watchers.sync(&ready, proxy.clone());
                    workspace_projection_watchers.sync(&ready, proxy.clone());
                    board_daemon_subscribers.sync(&ready, proxy.clone());
                    startup_index_projects = ready
                        .project_contexts()
                        .into_iter()
                        .map(|context| context.project_root.display().to_string())
                        .collect();
                    for context in ready.project_contexts() {
                        let log_scope = ready.project_log_scope_for_tab(&context.tab_id).cloned();
                        let _log_scope = log_scope.as_ref().map(|scope| scope.enter());
                        let inventory = ready.take_startup_worktree_inventory(&context);
                        if let Some(state) = ready.project_state(&context) {
                            spawn_project_index_status_check(
                                &runtime,
                                state.project_index_bootstrap.clone(),
                                proxy.clone().for_project(context.clone()),
                                Some(context.project_root),
                                inventory,
                            );
                        }
                    }

                    tray_open.set_text(gwt::words::said("Open in browser"));
                    app = Some(ready);
                    app.as_mut().expect("installed startup app").resume_bootstrapped_runtimes();
                }
                Ok(Err(error)) => {
                    proxy.close();
                    drop(std::mem::take(&mut startup_events));
                    server.shutdown();
                    fatal_startup_exit(&mut log_handles, &format!("app bootstrap failed: {error}"), 1);
                }
                Err(_) => {}
            }
        }
        // Park work until bootstrap finishes, then prioritize controls over completions.
        let event = if app.is_none() {
            dispatch_timer.startup_queued = true;
            watchdog_guard.set_event("StartupQueued");
            match event {
                Event::UserEvent(UserEvent::StartupReady) => {}
                Event::UserEvent(UserEvent::MenuEvent(menu)) => {
                    tray_open.set_text(gwt::words::said("Starting… — request received"));
                    tracing::info!(target: "gwt_tray", "tray request accepted during startup");
                    startup_events.push(UserEvent::MenuEvent(menu));
                }
                Event::UserEvent(event) => startup_events.push(event),
                _ => {}
            }
            return;
        } else {
            match event {
                Event::UserEvent(event @ UserEvent::QuitApp { .. }) => Event::UserEvent(event),
                Event::UserEvent(event) => {
                    if startup_events.is_empty() {
                        if matches!(event, UserEvent::StartupReady) { return; }
                        Event::UserEvent(event)
                    } else {
                        let current = if matches!(event, UserEvent::StartupReady) { None } else { Some(event) };
                        flush_startup_events(&proxy, &mut startup_events, current);
                        let Some(next) = proxy.take_next() else { return; };
                        Event::UserEvent(next)
                    }
                }
                event => {
                    flush_startup_events(&proxy, &mut startup_events, None);
                    event
                }
            }
        };
        let app = app.as_mut().expect("startup complete");
        if let Event::UserEvent(UserEvent::QuitApp { reason }) = &event {
            if app.agent_maintenance.app_update_committing
                && !matches!(reason, GuiShutdownReason::ApplyUpdate { .. })
            {
                cancel_update_for_quit.store(true, std::sync::atomic::Ordering::Release);
                quit_after_update_attempt = Some(reason.clone());
                return;
            }
        }
        if matches!(&event, Event::UserEvent(UserEvent::QuitApp { .. })) {
            app.daemon_supervisor.shutdown();
            if !matches!(
                &event,
                Event::UserEvent(UserEvent::QuitApp {
                    reason: GuiShutdownReason::ApplyUpdate { .. }
                })
            ) {
                board_daemon_subscribers.leave_quit_notes();
            }
            board_daemon_subscribers.request_quit();
        } else {
            clients.dispatch(app.reconcile_project_view_connections(&clients));
        }
        dispatch_timer.label = event_loop_dispatch_label(&event);
        watchdog_guard.set_event(dispatch_timer.label.as_str());
        // Issue #3611 AC-4: every dispatch on this thread is timed, not just
        // the frontend ones. The Work/branch scan results land as `UserEvent`s,
        // so a projection stall was previously invisible in the logs.
        let completion_context = match &event {
            Event::UserEvent(UserEvent::ProjectCompletion { context, .. }) => Some(context.clone()),
            _ => None,
        };
        let event = match event {
            Event::UserEvent(UserEvent::AuthenticatedRuntimeHook { grant, event }) => {
                if !app
                    .agent_capability_issuer
                    .as_ref()
                    .is_some_and(|issuer| issuer.hook_grant_is_current(&grant))
                {
                    return;
                }
                Event::UserEvent(UserEvent::RuntimeHook(event))
            }
            Event::UserEvent(UserEvent::MobileProject(
                gwt::mobile_project::MobileProjectRequest::Screen(request),
            )) => {
                let Some(event) = app.mobile_screen_event(*request) else {
                    return;
                };
                Event::UserEvent(event)
            }
            event => event,
        };
        let event = match event {
            Event::UserEvent(event) => {
                let Some(event) = app.accept_project_completion(event) else { return; };
                Event::UserEvent(event)
            }
            event => event,
        };
        project_aggregate_refresh_pacer.observe(&event, Some(app));
        dispatch_timer.label = event_loop_dispatch_label(&event);
        watchdog_guard.set_event(dispatch_timer.label.as_str());
        // Keep the tray icon handle alive for the lifetime of the
        // event loop closure; dropping it would unregister the tray
        // icon from the OS. `tray_lock_handle` lives in the outer
        // function so the lock file is released only at process exit.
        let _ = &tray_icon_handle;
        let _ = &tray_lock_handle;
        let _ = &runtime;

        match event {
            // SPEC #2920: the wry/tao native Window is gone, so
            // `WindowEvent::CloseRequested` cannot fire on the
            // tray-resident process. Quit goes through the tray menu
            // (`UserEvent::QuitApp`), SIGINT/SIGTERM, or
            // `Event::LoopDestroyed` instead.
            Event::UserEvent(UserEvent::QuitApp { reason }) => {
                // Accepted origin replies and exact self-close draining belong
                // to each project owner; GUI shutdown only detaches presence.
                proxy.close();
                drop(std::mem::take(&mut startup_events));
                request_gui_shutdown(
                    &mut gui_shutdown,
                    reason,
                    spawn_gui_exit_backstop,
                    || {
                        app.keep_last_notices(&clients);
                        app.stop_all_runtimes();
                        board_projection_watchers.shutdown();
                        workspace_projection_watchers.shutdown();
                        board_daemon_subscribers.shutdown();
                        // Shared owner lifetime follows Rust GUI presence, not parent Child ownership.
                        server.shutdown();
                    },
                );
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Frontend {
                client_id,
                event,
                received_at,
                ..
            }) => {
                let dispatch_kind = frontend_event_kind_label(&event);
                dispatch_timer.label = dispatch_kind;
                watchdog_guard.set_event(dispatch_kind.as_str());
                // Resolve the immutable registration again after queueing: a disconnected
                // client cannot retain input authority through the fallback queue.
                let Some(scope) = clients.scope(&client_id).or_else(|| {
                    accepted_request_scope(&event, completion_context.as_ref())
                }) else {
                    return;
                };
                if let FrontendEvent::PaneSendInput { request_id, .. }
                | FrontendEvent::AnswerAgentQuestion { request_id, .. } = &event {
                    let events = match (&scope, &event) {
                        (app_runtime::ClientScope::Project(key), FrontendEvent::PaneSendInput { session_id, text, .. }) =>
                            app.pane_send_input_for_project_events(client_id.clone(), key, session_id, text, *request_id),
                        (app_runtime::ClientScope::Project(key), FrontendEvent::AnswerAgentQuestion { session_id, asking, answers, .. }) =>
                            app.answer_agent_question_events(client_id.clone(), key, session_id, asking.clone(), answers.clone(), *request_id),
                        _ => vec![OutboundEvent::reply(
                            client_id.clone(), BackendEvent::PaneSendResult {
                                ok: false,
                                window_id: None,
                                error: Some("a project-scoped connection is required".to_string()),
                                request_id: *request_id,
                                message_id: None,
                            },
                        )],
                    };
                    clients.dispatch(events);
                    return;
                }
                let input_window = match &event {
                    FrontendEvent::TerminalInput { id, .. }
                    | FrontendEvent::PasteImage { id, .. }
                    | FrontendEvent::PasteImageUploaded { id, .. }
                    | FrontendEvent::AttachFiles { id, .. } => Some(id),
                    _ => None,
                };
                if let Some(id) = input_window {
                    let owner = app.project_key_for_window(id);
                    if !browser_project_input_allowed(Some(&scope), owner) {
                        if let Some(events) = app.rejected_attachment_request(&client_id, &event) {
                            clients.dispatch(events);
                        }
                        return;
                    }
                } else if matches!(scope, app_runtime::ClientScope::Hub)
                    && !hub_frontend_event_allowed(&event)
                {
                    // Hub navigation is explicit. It never borrows the active
                    // project's implicit mutation authority.
                    return;
                }
                let refresh_index_status = matches!(event, FrontendEvent::FrontendReady);
                let sync_board_projection_watchers = frontend_event_may_change_project_tabs(&event);
                // Issue #4145 AC-1: the frontend mounting its initial surfaces is the
                // app's own definition of "ready", and the gate agent panes
                // wait on, so it closes the startup route.
                let surface_ready = match &event {
                    FrontendEvent::StartupAutoResumeReady { navigation_ms } => Some(*navigation_ms),
                    _ => None,
                };
                // Phase 0 perf instrumentation (measure-first): time the handler
                // on the main event-loop thread so a synchronous repo-scaling
                // handler that freezes the GUI is diagnosable, and inter-event
                // timestamps reveal CPU starvation by background indexers.
                let dispatch_started = std::time::Instant::now();
                let events = app.handle_frontend_event_in_scope(client_id, event, &scope);
                let completed_at = std::time::Instant::now();
                if let Some(navigation_ms) = surface_ready {
                    record_startup_perf_route_once(navigation_ms);
                    board_daemon_subscribers.sync(app, proxy.clone());
                }
                log_frontend_timing(
                    dispatch_kind,
                    received_at,
                    dispatch_started,
                    completed_at,
                    app.window_lookup.len(),
                );
                if sync_board_projection_watchers {
                    board_projection_watchers.sync(app, proxy.clone());
                    workspace_projection_watchers.sync(app, proxy.clone());
                    board_daemon_subscribers.sync(app, proxy.clone());
                }
                clients.dispatch(events);
                if refresh_index_status {
                    if let app_runtime::ClientScope::Project(key) = &scope {
                        if let Some(state) = app.project_states.get(key) {
                            let context = state.context.clone();
                            let log_scope = app.project_log_scope_for_tab(&context.tab_id).cloned();
                            let _log_scope = log_scope.as_ref().map(|scope| scope.enter());
                            spawn_project_index_status_check(&runtime, state.project_index_bootstrap.clone(), proxy.clone().for_project(context.clone()), Some(context.project_root), None);
                        }
                    }

                }
            }
            Event::UserEvent(UserEvent::MobileControl(command, reply)) => {
                command.apply(&mut app.mobile_host, reply);
            }
            Event::UserEvent(UserEvent::MobilePanel(action, reply)) => {
                let _ = reply.try_send(app.mobile_panel(action, &server.mobile_sessions()));
            }
            Event::UserEvent(UserEvent::MobileResume { is_start }) => {
                if app.resume_phone_connection(&server.mobile_sessions(), is_start) {
                    let proxy = proxy.clone();
                    drop(runtime.handle().spawn(async move {
                        tokio::time::sleep(gwt::mobile_host::RESUME_WAIT).await;
                        let _ = proxy.send_event(UserEvent::MobileResume { is_start: false });
                    }));
                }
            }
            Event::UserEvent(UserEvent::MobilePhoneAnswer(request_id, answer)) => {
                app.mobile_phone_answer(&request_id, answer);
            }
            Event::UserEvent(UserEvent::MobileResync(request)) => {
                let events = app.mobile_resync_events(&request);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::MobileProject(request)) => {
                let events = app.mobile_project_events(request);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::MobileInput(request)) => {
                match app.handle_mobile_input(request, &clients, || {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_secs())
                        .unwrap_or(0)
                }) {
                    Ok(()) => {}
                    Err(error) => tracing::warn!(%error, "mobile terminal input rejected"),
                }
            }
            Event::UserEvent(UserEvent::AgentFrontend { client_id, grant, request }) => {
                // This host listener has no producing capability issuer. A
                // stale GUI grant must never reach the project owner's writers.
                apply_agent_frontend_dispatch_outcome(&clients, &client_id, AgentFrontendDispatchOutcome::StaleCapability);
                drop((grant, request));
            }
            Event::UserEvent(UserEvent::LogEntry { entry }) => {
                // Issue #3366 — gated on an open Logs window; see
                // `AppRuntime::log_entry_events`.
                clients.dispatch(app.log_entry_events(entry));
            }
            Event::UserEvent(UserEvent::ProviderUsageSnapshot { accounts }) => {
                // Issue #3616: corroborate and re-check pending quota
                // candidates. See `AppRuntime::handle_provider_usage_snapshot`.
                let events = app.handle_provider_usage_snapshot(accounts, gwt_core::timestamp::UtcTimestamp::now());
                clients.dispatch(events);
            }
            #[cfg(test)]
            Event::UserEvent(UserEvent::RuntimeOutput {
                id,
                incarnation,
                data,
                seq,
                screen,
            }) => {
                let events = app.handle_runtime_output_event(id, incarnation, data, seq, screen);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::PmAgentIdleWake { context }) => {
                app.pm_agent_idle_wake_events(&context);
            }
            Event::UserEvent(UserEvent::RuntimeApprovalSettle { id, token }) => {
                clients.dispatch(app.handle_runtime_approval_settle(&id, token));
            }
            Event::UserEvent(UserEvent::OrphanDaemonsObserved { client_id, generation, result }) => {
                clients.dispatch(app.handle_orphan_daemons_observed(client_id, generation, result));
            }
            Event::UserEvent(UserEvent::RemoteOwnerLaunchComplete(completion)) => {
                clients.dispatch(app.handle_remote_owner_launch_complete(*completion));
            }
            Event::UserEvent(UserEvent::LaunchPermissionChecked(completion)) => {
                clients.dispatch(app.handle_launch_permission_checked(*completion));
            }
            Event::UserEvent(UserEvent::RemoteOwnerInventoryComplete(completion)) => {
                let events = app.handle_remote_owner_inventory_complete(*completion);
                if !events.is_empty() {
                    clients.dispatch(events);
                }
            }
            Event::UserEvent(UserEvent::RemoteRuntimeCommandComplete(completion)) => {
                clients.dispatch(app.handle_remote_runtime_command_complete(*completion));
            }
            Event::UserEvent(UserEvent::ProjectOwnerSnapshot(completion)) => {
                if let Some((cols, rows)) = completion.result.as_ref().ok().and_then(|snapshot| snapshot.grid) {
                    clients.learn_pane_grid(&completion.context.project_key, &completion.id, cols, rows);
                }
                clients.dispatch(app.handle_project_owner_snapshot(*completion));
            }
            Event::UserEvent(UserEvent::ProjectOwnerHealth { context, connection_id, identity, health }) => {
                clients.dispatch(app.handle_project_owner_health(&context, connection_id, identity, health));
            }
            Event::UserEvent(UserEvent::ProjectOwnerEvent { context, connection_id, identity, event }) => {
                clients.dispatch(app.handle_project_owner_event(&context, connection_id, &identity, event));
            }
            Event::UserEvent(UserEvent::DaemonRuntimeOutput { id, data, preview_text }) => {
                let events = app.handle_daemon_runtime_output(id, data, preview_text);
                clients.dispatch(events);
            }
            #[cfg(test)]
            Event::UserEvent(UserEvent::RuntimeStatus {
                id,
                incarnation,
                status,
                detail,
                exit_confirmed,
            }) => {
                let events = app.handle_runtime_status_event(
                    id,
                    incarnation,
                    status,
                    detail,
                    exit_confirmed,
                );
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::DaemonRuntimeStatus { id, status, detail }) => {
                let events = app.handle_daemon_runtime_status(id, status, detail);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::DaemonRuntimeApprovalOverlay { id, waiting }) => {
                clients.dispatch(app.handle_daemon_runtime_approval_wait_state(&id, waiting));
            }
            Event::UserEvent(UserEvent::ActiveWorkProjectionChanged { project_root }) => {
                // RuntimeHook already schedules the same project. Use its
                // memoized latest-wins broker instead of a second worker/GUI
                // clone pipeline for this notification (Issue #5404).
                clients.dispatch(app.refresh_active_work_projection_for_project_root(&project_root));
            }
            Event::UserEvent(UserEvent::PmStatusFileChanged { project_root }) => {
                app.refresh_active_work_projection_for_pm_status_file(&project_root);
            }
            Event::UserEvent(
                event @ (UserEvent::AgentRosterChanged { .. } | UserEvent::AgentRostersChanged),
            ) => {
                let project_roots = match event {
                    UserEvent::AgentRosterChanged { project_root } => vec![project_root],
                    _ => app.listed_tabs().map(|tab| tab.project_root.clone()).collect(),
                };
                for project_root in project_roots {
                    let watched = app
                        .project_context_for_root(&project_root)
                        .is_none_or(|context| clients.has_project_browser_clients(&context.project_key));
                    let admission = if unwatched_rosters.hold(&project_root, watched) {
                        app.forget_commits(&project_root);
                        AgentRosterRefreshAdmission::Covered
                    } else {
                        let seats = app.open_seat_session_ids();
                        agent_roster_refresh_pacer.admit(&project_root, seats, std::time::Instant::now())
                    };
                    match admission {
                        AgentRosterRefreshAdmission::Now => {
                            if let Some(context) = app.project_context_for_root(&project_root)
                                .filter(|context| app.project_state(context).is_some()) {
                                if agent_roster_refresh_queue.begin(&context).is_some() {
                                    app.refresh_agent_roster_for_project(&context);
                                }
                            }
                        }
                        AgentRosterRefreshAdmission::Defer(wait) => {
                            let proxy = proxy.clone();
                            drop(runtime.handle().spawn(async move {
                                tokio::time::sleep(wait).await;
                                let _ = proxy.send_event(UserEvent::AgentRosterChanged { project_root });
                            }));
                        }
                        AgentRosterRefreshAdmission::Covered => {}
                    }
                }
            }
            Event::UserEvent(UserEvent::AgentRosterRefreshed { context, foreground, event, took }) => {
                let received = std::time::Instant::now();
                let rerun = agent_roster_refresh_queue.finish(&context, Default::default());
                if app.project_context_is_current(&context) && app.project_state(&context).is_some() {
                    if rerun || !app.agent_roster_refresh_is_current(&context, &foreground) {
                        // The rerun is paced like any other change.
                        let _ = proxy.send_event(UserEvent::AgentRosterChanged {
                            project_root: context.project_root.clone(),
                        });
                    } else {
                        clients.dispatch(app.agent_roster_refreshed_events(&context, &foreground, *event));
                    }
                }
                agent_roster_refresh_pacer.measured(&context.project_root, took + received.elapsed());
            }
            Event::UserEvent(UserEvent::ActiveWorkProjectionRefreshed {
                project_root,
                refreshed,
            }) => {
                clients.dispatch(app.apply_active_work_projection_refresh(*refreshed));
                if active_work_refresh_queue.finish(&project_root)
                    && active_work_refresh_queue.begin(&project_root)
                {
                    match app.active_work_projection_refresh_job(&project_root) {
                        Some(job) => spawn_active_work_projection_refresh(
                            runtime.handle(),
                            &proxy,
                            job,
                        ),
                        None => drop(active_work_refresh_queue.finish(&project_root)),
                    }
                }
            }
            Event::UserEvent(UserEvent::BoardProjectionChanged { project_root }) => {
                if let Some(context) = app.project_context_for_root(&project_root) {
                    if let Some(views) = board_refresh_queue.begin(&context) {
                        let job = app.board_projection_refresh_job(&project_root);
                        spawn_board_projection_refresh(runtime.handle(), &proxy, job, views);
                    }
                }
            }
            Event::UserEvent(UserEvent::BoardProjectionRefreshed { project_root, refreshed, views }) => {
                let context = refreshed.context.clone();
                clients.dispatch(app.apply_board_projection_refresh(*refreshed));
                if let Some(context) = context.filter(|context| app.project_context_is_current(context)) {
                    if board_refresh_queue.finish(&context, views) {
                        if let Some(views) = board_refresh_queue.begin(&context) {
                            let job = app.board_projection_refresh_job(&project_root);
                            spawn_board_projection_refresh(runtime.handle(), &proxy, job, views);
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::WorkEventsIngested {
                project_root,
                changed,
                local_branches,
            }) => {
                let events =
                    app.handle_work_events_ingested(project_root, changed, local_branches);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::StartupGenerationReaperCompleted) => {
                let events = app.handle_startup_generation_reaper_completed();
                board_daemon_subscribers.sync(app, proxy.clone());
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkMergeStatus {
                project_root,
                merged_branches,
                cleanup_ready_branches,
                dirty_branches,
                live_process_branches,
                known_branch_refs,
            }) => {
                let events = app.apply_work_merge_status(
                    &project_root,
                    merged_branches,
                    cleanup_ready_branches,
                    dirty_branches,
                    live_process_branches,
                    known_branch_refs,
                );
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkTipSubjects {
                project_root,
                tip_subjects,
            }) => {
                let events = app.apply_work_tip_subjects(&project_root, tip_subjects);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkPrTitles {
                project_root,
                pr_titles,
            }) => {
                let events = app.apply_work_pr_titles(&project_root, pr_titles);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkAiSummaries {
                project_root,
                ai_summaries,
            }) => {
                let events = app.apply_work_ai_summaries(&project_root, ai_summaries);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkspaceProjectionChanged { project_root }) => {
                if let Some(context) = app.project_context_for_root(&project_root) {
                    spawn_workspace_projection_reload(&app.blocking_tasks, app.proxy.clone(), context);
                }
            }
            Event::UserEvent(UserEvent::WorkspaceProjectionLoaded {
                project_root,
                projection,
            }) => {
                let events = app.handle_workspace_state_loaded(&project_root);
                if let Some(projection) = projection {
                    app.queue_workspace_projection_patch(&project_root, projection);
                }
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkspaceStateRestoreFailed {
                project_root,
                cause,
            }) => {
                let events = app.handle_workspace_state_restore_failed(&project_root, cause);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::WorkspaceStateLoadFailed { project_root, error }) => {
                clients.dispatch(app.handle_workspace_state_load_failed(&project_root, error));
            }
            Event::UserEvent(UserEvent::WorkspaceProjectionPatchFailed { context, revision }) => {
                app.finish_workspace_projection_patch(&context, revision);
            }
            Event::UserEvent(UserEvent::WorkspaceProjectionPatchPrepared(prepared)) => {
                if let Some(dispatch) = app.apply_workspace_projection_patch(*prepared) {
                    clients.dispatch_prepared_active_work(
                        PreparedActiveWorkKind::Patch,
                        dispatch.payload,
                        DispatchTarget::Project(dispatch.context.project_key),
                    );
                }
            }
            Event::UserEvent(UserEvent::ActiveWorkProjectionPrepared(prepared)) => {
                let commit = app.handle_active_work_projection_prepared(*prepared);
                clients.dispatch(commit.local_activity.into_iter().collect());
                let mut dispatch_ms = 0;
                if let Some(prepared_dispatch) = commit.prepared_dispatch {
                    let dispatch_started = std::time::Instant::now();
                    clients.dispatch_prepared_active_work(
                        PreparedActiveWorkKind::Full,
                        prepared_dispatch.payload,
                        DispatchTarget::Project(prepared_dispatch.context.project_key),
                    );
                    dispatch_ms = dispatch_started.elapsed().as_millis() as u64;
                }
                if let Some(profile) = commit.profile {
                    tracing::debug!(
                        target: "gwt.frontend.timing",
                        marker = "issue_3777_runtime_hook_profile",
                        source_event = profile.source_event,
                        composed_state = profile.composed_state,
                        cache_hit = profile.cache_hit,
                        lock_wait_ms = profile.lock_wait_ms,
                        parse_ms = profile.parse_ms,
                        clone_ms = profile.clone_ms,
                        serialization_ms = profile.serialization_ms,
                        projection_ms = profile.projection_ms,
                        dispatch_ms,
                        "RuntimeHook Active Work projection profile"
                    );
                }
            }
            Event::UserEvent(UserEvent::PmRepairPrepared { context, client_id, event }) => {
                clients.dispatch(app.pm_repair_prepared_events(&context, &client_id, event));
            }
            Event::UserEvent(UserEvent::AgentRosterDispatchPrepared { context, pm_status_epoch, events }) => {
                clients.dispatch(app.agent_roster_dispatch_prepared_events(&context, pm_status_epoch, events));
            }
            Event::UserEvent(UserEvent::ProjectDispatch { context, events }) if app.project_context_is_current(&context) => {
                app.note_agent_roster_response(&context, &events);
                clients.dispatch(events.into_iter().filter(|event| match &event.event {
                    BackendEvent::LocalAgentActivity { activity } => app
                        .retain_current_local_agent_activity(&context.tab_id, Some(activity.clone()))
                        .as_ref() == Some(activity),
                    _ => true,
                }).collect());
            }
            Event::UserEvent(UserEvent::PreparedActiveWorkDispatch {
                context,
                tab_id,
                target,
                payload,
            }) if tab_id == context.tab_id
                && app.project_context_is_current(&context)
                && app.prepared_active_work_dispatch_is_current(&tab_id, &payload) => {
                clients.dispatch_prepared_active_work(PreparedActiveWorkKind::Full, payload, target);
            }
            // A background projection from a closed or replaced owner generation
            // cannot publish into the successor Project runtime.
            Event::UserEvent(UserEvent::PreparedActiveWorkDispatch { .. }) => {}
            Event::UserEvent(UserEvent::WindowCloseFinalized {
                window_id,
                project_root,
                closing_session_id,
                pm_close,
                pm_deregistered,
                pm_status,
                monitor_result,
            }) => {
                clients.dispatch(app.handle_window_close_finalized(
                    &window_id,
                    project_root.as_deref(),
                    closing_session_id.as_deref(),
                    pm_close,
                    pm_deregistered,
                    pm_status,
                    monitor_result,
                ));
            }
            Event::UserEvent(UserEvent::RuntimeHook(event)) => {
                let handler_started = std::time::Instant::now();
                let events = app.handle_runtime_hook_event(event);
                let handler_return_ms = handler_started.elapsed().as_millis() as u64;
                let outbound_count = events.len();
                let fanout_started = std::time::Instant::now();
                clients.dispatch(events);
                dispatch_timer.runtime_hook_stages = Some((
                    handler_return_ms,
                    fanout_started.elapsed().as_millis() as u64,
                    outbound_count,
                ));
            }
            Event::UserEvent(UserEvent::DaemonRuntimeHook(event)) => {
                let events = app.handle_daemon_runtime_hook_event(event);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerLaunchPrepared(prepared)) => {
                clients.dispatch(app.handle_scheduler_launch_prepared(*prepared));
            }
            Event::UserEvent(UserEvent::StartupAutoResumeAdmissionPrepared(prepared)) => {
                dispatch_startup_auto_resume_admission_prepared(
                    app,
                    *prepared,
                    &mut board_daemon_subscribers,
                    proxy.clone(),
                    |events| clients.dispatch(events),
                );
            }
            Event::UserEvent(UserEvent::GuiSliceContinue) => {
                clients.dispatch(app.continue_gui_slice());
            }
            Event::UserEvent(UserEvent::SchedulerPreflightRejected(completion)) => {
                clients.dispatch(app.handle_monitor_preflight_rejected(*completion));
            }
            Event::UserEvent(UserEvent::SchedulerLaunchFactsPrefetched(prefetched)) => {
                clients.dispatch(app.handle_scheduler_launch_facts_prefetched(*prefetched));
            }
            Event::UserEvent(UserEvent::SchedulerLaunchRequest {
                project_root,
                issue_number,
                linked_issue_kind,
                delivery_id,
                launch_session_strategy,
                reservation_id,
            }) => {
                let events = app.scheduler_launch_request_events(
                    app_runtime::DeferredSchedulerLaunch {
                        project_root,
                        issue_number,
                        linked_issue_kind,
                        delivery_id,
                        launch_session_strategy,
                        reservation_id,
                    },
                );
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerScheduledTick) => {
                let events = app.scheduler_scheduled_tick_events();
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerClaimRenewalTick) => {
                let events = app.scheduler_claim_renewal_tick_events();
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::RuntimeDaemonEnsureTick) => {
                app.retry_project_observation_invalidations();
                app.ensure_runtime_daemons_for_open_projects();
                app.start_deferred_work_events_ingests();
                app.share_boards_of_open_projects();
            }
            Event::UserEvent(UserEvent::TerminalConvergenceTick) => {
                app.retry_project_observation_invalidations();
                // Issue #7742: answers recorded outside this process (the PM
                // closing a decision through gwtd) are delivered on this tick.
                app.scan_decision_answers();
                app.scan_overall_pm();
                app.scan_waiting_decisions();
                let mut events = app.terminal_convergence_tick_events();
                // Issue #3906 AC-8: the 15 s convergence tick is also the
                // update drain's clock (two clear ticks = quiescent).
                events.extend(app.update_drain_tick_events());
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::TerminalConvergenceObserved {
                grace,
                observations,
            }) => {
                let events = app.terminal_convergence_observed_events(grace, observations);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::UpdateDrainObserved { now, observations }) => {
                clients.dispatch(app.update_drain_observed_events(now, observations));
            }
            Event::UserEvent(UserEvent::SchedulerScheduledScanComplete {
                project_root,
                prefs_path,
                now,
                outcome,
                vanished_window_failures,
            }) => {
                let mut events = vanished_window_failures
                    .into_iter()
                    .filter_map(|message| {
                        let Some(context) = app.project_context_for_root(&project_root) else {
                            tracing::warn!(?project_root, %message, "dropping scan failure without an open project owner");
                            return None;
                        };
                        Some(OutboundEvent::project(context.project_key, BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "error".to_string(),
                            message,
                            issue_number: None,
                        }).with_error_project_root(&project_root))
                    })
                    .collect::<Vec<_>>();
                events.extend(app.scheduler_scheduled_scan_complete_events(
                    &project_root,
                    &prefs_path,
                    &now,
                    outcome,
                ));
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerScheduledScanPrepared(prepared)) => {
                clients.dispatch(app.scheduler_scheduled_scan_prepared_events(*prepared));
            }
            Event::UserEvent(UserEvent::SchedulerProfilesSaved(completion)) => {
                let events = app.handle_scheduler_profiles_saved(*completion);
                app.observe_notification_toasts(&events);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerListPrepared(prepared)) => {
                clients.dispatch(app.scheduler_list_prepared_events(*prepared));
            }
            Event::UserEvent(UserEvent::ProjectForceStopComplete { project_root, client_id, revision, error, status }) => {
                clients.dispatch(app.project_force_stop_complete_events(&project_root, client_id, revision, error, status));
            }
            Event::UserEvent(UserEvent::TaskStopComplete(completion)) => {
                clients.dispatch(app.task_stop_complete_events(*completion));
            }
            Event::UserEvent(UserEvent::SchedulerLaneControlPrepared(prepared)) => {
                clients.dispatch(app.scheduler_lane_control_prepared_events(*prepared));
            }
            Event::UserEvent(UserEvent::PmWakeDeliveryComplete(delivery)) => {
                clients.dispatch(app.pm_wake_delivery_complete(delivery));
            }
            Event::UserEvent(UserEvent::SchedulerCapacityChanged { context, revision, update }) => {
                clients.dispatch(app.scheduler_capacity_changed_events(&context, revision, update));
            }
            Event::UserEvent(UserEvent::SchedulerDaemonStatus {
                project_root,
                status,
            }) => {
                clients.dispatch(app.scheduler_daemon_status_events(&project_root, status));
            }
            Event::UserEvent(UserEvent::SchedulerDaemonUnchanged { project_root }) => {
                clients.dispatch(app.retry_pm_wake_for_cached_inbox_events(&project_root));
            }
            Event::UserEvent(UserEvent::SchedulerDaemonInbox {
                project_root,
                items,
            }) => {
                clients.dispatch(app.scheduler_daemon_inbox_events(&project_root, items));
            }
            Event::UserEvent(UserEvent::SchedulerIdlePaneClose {
                window_id,
                issue_number,
                idle_kind,
            }) => {
                let events =
                    app.scheduler_idle_pane_close_events(&window_id, issue_number, &idle_kind);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerReviewDispatch {
                project_root,
                dispatch,
            }) => {
                let events =
                    app.auto_dispatch_scheduler_review_events_for_project(
                        &project_root,
                        dispatch,
                    );
                clients.dispatch(events);
            }
            #[cfg(test)]
            Event::UserEvent(UserEvent::LaunchProgress { window_id, message }) => {
                if let Some(project_key) = app.project_key_for_window(&window_id).cloned() {
                    clients.dispatch(vec![OutboundEvent::project(
                        project_key,
                        BackendEvent::LaunchProgress {
                            id: window_id,
                            message,
                            stage: None,
                            stage_started_at_ms: None,
                        },
                    )]);
                }
            }
            Event::UserEvent(UserEvent::ClientPaneSnapshotRepair {
                client_id,
                pane_ids,
            }) => {
                let events = app.client_pane_snapshot_repair_events(&client_id, &pane_ids);
                clients.dispatch(events);
            }
            #[cfg(test)]
            Event::UserEvent(UserEvent::LaunchTerminalOutput { window_id, data }) => {
                if let Some(project_key) = app.project_key_for_window(&window_id).cloned() {
                    clients.dispatch(vec![OutboundEvent::project(
                        project_key,
                        BackendEvent::TerminalOutput {
                            id: window_id,
                            data_base64: base64::engine::general_purpose::STANDARD.encode(data),
                        },
                    )]);
                }
            }
            Event::UserEvent(UserEvent::HomeAttachmentsReady { operation, request_id, prompt }) => {
                clients.dispatch(app.deliver_home_message(*operation, &prompt, request_id));
            }
            Event::UserEvent(UserEvent::AttachmentPromptReady { operation, prompt }) => {
                let events = app.inject_attachment_prompt_events(*operation, prompt);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::LaunchWizardRuntimeResolved { wizard_id, result }) => {
                let events = app.handle_launch_wizard_runtime_resolved(wizard_id, *result);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::LaunchWizardAgentUpdated { wizard_id, result }) => {
                let events = app.handle_launch_wizard_agent_updated(wizard_id, *result);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::LaunchWizardLaunchMaterializationRequested {
                wizard_id,
                client_id,
                config,
            }) => {
                let events = app.handle_launch_wizard_launch_materialization_requested(
                    wizard_id, client_id, *config,
                );
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::ProjectIndexRefreshRequested { project_key, project_root }) => {
                if let Some(state) = app.project_states.get(&project_key) {
                    state.project_index_bootstrap.invalidate_full_status(&project_root);
                    state.project_index_bootstrap.refresh_after_completion(proxy.clone().for_project(state.context.clone()), project_root);
                }
            }
            Event::UserEvent(UserEvent::ProjectIndexStatus {
                project_root,
                status,
            }) => {
                if startup_index_projects.contains(project_root.as_str()) {
                    if status.state == gwt::ProjectIndexStatusState::Ready {
                        gwt::perf::startup::mark(gwt::perf::startup::StartupPhase::IndexRuntimeReady);
                        startup_index_projects.remove(project_root.as_str());
                    } else if matches!(status.state, gwt::ProjectIndexStatusState::Error | gwt::ProjectIndexStatusState::Skipped) {
                        // A later manual repair/open is not startup readiness.
                        startup_index_projects.remove(project_root.as_str());
                    }
                }
                let Some(context) = completion_context else { return; };
                clients.dispatch(vec![OutboundEvent::project(
                    context.project_key,
                    BackendEvent::ProjectIndexStatus {
                        project_root,
                        status,
                        missing_tools: gwt_core::runtime::missing_search_tools(),
                    },
                )]);
            }
            #[cfg(test)]
            Event::UserEvent(UserEvent::LaunchComplete { window_id, window_generation, .. }) => {
                drop((window_id, window_generation));
                unreachable!("pure launch preparation fixture has no native GUI event loop")
            }
            Event::UserEvent(UserEvent::SchedulerLaunchDeliveryAcknowledged(acknowledged)) => {
                clients.dispatch(app.handle_scheduler_launch_delivery_ack(*acknowledged));
            }
            Event::UserEvent(UserEvent::PmWorktreePrepared {
                continuation,
                result,
            }) => {
                let events = app.handle_pm_worktree_prepared(*continuation, result);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SchedulerAnswerDeliveryComplete(delivery)) => {
                clients.dispatch(app.handle_scheduler_answer_delivery_complete(delivery));
            }
            Event::UserEvent(UserEvent::IssueLaunchWizardPrepared(prepared)) => {
                let events = app.handle_issue_launch_wizard_prepared(prepared);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::ProjectPickerFinished { client_id, request_id, worker_finished, result }) => {
                clients.dispatch(app.handle_project_picker_finished(&client_id, request_id, worker_finished, result));
            }
            Event::UserEvent(UserEvent::ProjectNavigationPrepared(prepared)) => {
                let may_open_project = matches!(
                    &prepared.result,
                    Ok(ProjectNavigationPayload::Open(_))
                );
                let events = app.handle_project_navigation_prepared(*prepared);
                if may_open_project && !events.is_empty() {
                    board_projection_watchers.sync(app, proxy.clone());
                    workspace_projection_watchers.sync(app, proxy.clone());
                    board_daemon_subscribers.sync(app, proxy.clone());
                }
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::RecentProjectKeysResolved(resolved)) => {
                let events = app.handle_recent_project_keys_resolved(resolved);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::ControlProjectOpen { path, reply }) => {
                let events = app.control_project_open_events(path, reply);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::ControlPaneLayoutPlace { request, reply }) => {
                if !reply.is_closed() {
                    let events = app.control_pane_layout_place_events(request);
                    let placed = !events.is_empty();
                    clients.dispatch(events);
                    let _ = reply.try_send(placed);
                }
            }
            Event::UserEvent(UserEvent::PmConversationLoaded { client_id, window_id, session_id, snapshot }) => {
                clients.dispatch(app.pm_conversation_loaded_events(client_id, &window_id, &session_id, snapshot));
            }
            Event::UserEvent(UserEvent::PmReportsLoaded { client_id, window_id, session_id, request_id, version, snapshot, current, error, current_error, decisions }) => {
                clients.dispatch(app.pm_reports_loaded_events(client_id, BackendEvent::PmReports {
                    id: window_id,
                    session_id: Some(session_id),
                    request_id,
                    version,
                    snapshot,
                    current,
                    error,
                    current_error,
                    decisions,
                }));
            }
            Event::UserEvent(UserEvent::BypassNoticeAnswered) => clients.dispatch(app.bypass_notice_answered()),
            Event::UserEvent(UserEvent::OverallPmObserved(observed)) => {
                clients.dispatch(app.overall_pm_observed(observed));
            }
            Event::UserEvent(UserEvent::PmDeliveryClaimed(claimed)) => {
                clients.dispatch(app.pm_delivery_claimed(*claimed));
            }
            Event::UserEvent(UserEvent::DecisionAnswersPending { project_root, deliveries }) => {
                clients.dispatch(app.deliver_decision_answers(&project_root, deliveries));
                // An answer given on a page shows in the menu bar and the
                // navigation at once.
                app.scan_waiting_decisions();
            }
            Event::UserEvent(UserEvent::FirstOrderAgreed {
                project_root,
                not_started,
            }) => {
                clients.dispatch(app.start_with_the_first_order(
                    &project_root,
                    not_started,
                ));
            }
            Event::UserEvent(UserEvent::WaitingDecisionsCounted { scan, waiting, tasks }) => {
                clients.dispatch(app.waiting_decisions_counted(scan, waiting, tasks));
            }
            Event::UserEvent(UserEvent::AgentRestsRead(since)) => {
                clients.dispatch(app.agent_rests_read(since));
            }
            Event::UserEvent(UserEvent::TownsRead(towns)) => {
                clients.dispatch(app.towns_read(towns));
            }
            Event::UserEvent(UserEvent::ProjectObservationInvalidationCompleted(completed)) => {
                app.project_observation_invalidation_completed(*completed);
            }
            Event::UserEvent(UserEvent::BrowserDisconnected { client_id }) => {
                app.close_pool_account_login(&client_id);
                clients.dispatch(app.reconcile_project_view_connections(&clients));
            }
            Event::UserEvent(UserEvent::PoolAccountLoginPrepared { client_id, login_id, project_root, result }) => {
                clients.dispatch(app.pool_account_login_prepared(client_id, login_id, project_root, result));
            }
            Event::UserEvent(UserEvent::PoolAccountLoginEnded { client_id, login_id }) => {
                clients.dispatch(app.pool_account_login_ended(client_id, login_id));
            }
            Event::UserEvent(UserEvent::ProjectExecutionChoiceCompleted(completed)) => {
                clients.dispatch(app.project_execution_choice_completed(*completed));
            }
            Event::UserEvent(UserEvent::Dispatch(events)) => {
                app.observe_notification_toasts(&events);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::SupportedAgentCatalogReady {
                client_id,
                generation,
                event,
            }) => {
                clients.dispatch(app.handle_supported_agent_catalog_ready(client_id, generation, event));
            }
            Event::UserEvent(UserEvent::AgentUpdateTargets(targets)) => {
                clients.dispatch(app.handle_agent_update_targets(targets));
                board_daemon_subscribers.sync(app, proxy.clone());
            }
            Event::UserEvent(UserEvent::SupportedAgentMaintenanceComplete(completion)) => {
                clients.dispatch(app.handle_supported_agent_maintenance_complete(*completion));
                board_daemon_subscribers.sync(app, proxy.clone());
            }
            Event::UserEvent(UserEvent::AgentBackendConnectionProbeComplete {
                client_id,
                agent,
                generation,
                event,
            }) => {
                clients.dispatch(app.handle_agent_backend_connection_probe_complete(
                    client_id, agent, generation, event,
                ));
            }
            Event::UserEvent(UserEvent::RefreshLaunchWizardSessions(sessions)) => {
                app.apply_refreshed_launch_wizard_sessions(sessions);
            }
            Event::UserEvent(UserEvent::RefreshLaunchWizardBranchCandidates {
                wizard_id,
                candidates,
            }) => {
                clients.dispatch(app.apply_launch_wizard_branch_candidates(wizard_id, candidates));
            }
            Event::UserEvent(UserEvent::ManualUpdateChecked { result, previous_failure }) => {
                clients.dispatch(app.complete_manual_update_check(result, previous_failure));
            }
            Event::UserEvent(UserEvent::UpdateAvailable(state))
                if update_apply_admission.accepts_discovery() =>
            {
                clients.dispatch(record_update_available(app, state));
            }
            Event::UserEvent(UserEvent::UpdateFoundAgain)
                if update_apply_admission.accepts_discovery() =>
            {
                clients.dispatch(app.automatic_updates_switched_on_events(
                    gwt_core::timestamp::UtcTimestamp::now(),
                ));
            }
            Event::UserEvent(UserEvent::ApplyUpdate { state, client_id }) => {
                if !update_apply_admission.begin_resolution() {
                    return;
                }
                // Issue #4038 (AC-1): the legacy toast click no longer exits
                // from a worker thread. Resolve the payload off-thread, then
                // commit through the graceful route.
                spawn_update_apply_resolution(
                    proxy.clone(),
                    state,
                    client_id,
                    "Apply update",
                    "apply_update_legacy",
                );
            }
            Event::UserEvent(UserEvent::ApplyUpdateStart { state, client_id }) => {
                clients.dispatch(start_update_download(app, state, client_id));
            }
            Event::UserEvent(UserEvent::UpdateVersionResolved { client_id, version, request, result }) => {
                clients.dispatch(app.finish_update_version_resolution(client_id, version, &request, result));
            }
            Event::UserEvent(UserEvent::CancelUpdateDownload { version }) => {
                clients.dispatch(app.cancel_update_download(version));
            }
            Event::UserEvent(UserEvent::RetryAutomaticUpdate { retry, wait }) => {
                if !wait.is_zero() {
                    let proxy = proxy.clone();
                    drop(runtime.handle().spawn(async move {
                        tokio::time::sleep(wait).await;
                        let _ = proxy.send_event(UserEvent::RetryAutomaticUpdate {
                            retry,
                            wait: std::time::Duration::ZERO,
                        });
                    }));
                } else if update_apply_admission.accepts_discovery() {
                    app.retry_automatic_update_download(&retry);
                }
            }
            Event::UserEvent(UserEvent::UpdateDownloadProgress(progress)) => {
                if app.update_download_cancel.as_ref().is_some_and(|cancel| !*cancel.borrow()) {
                    clients.dispatch(vec![progress]);
                }
            }
            Event::UserEvent(UserEvent::UpdateDownloadFinished(result)) => {
                clients.dispatch(publish_update_download(app, result));
            }
            Event::UserEvent(UserEvent::ApplyUpdateDrained { version, automatic }) => {
                if !update_apply_admission.begin_resolution() {
                    return;
                }
                // Issue #3906 AC-2 / AC-10: the drained apply commits the
                // manifest the staging persisted, through the same graceful
                // route as Restart now. A manifest that vanished (cleared by
                // hand, payload deleted) releases the drain instead of
                // re-downloading unattended.
                gwt_core::update::log_update_event(
                    "auto_apply_drained",
                    &[("version", &version)],
                );
                match gwt_core::update::load_pending_update_manifest() {
                    Some(manifest) if manifest.version == version && manifest.auto_apply_deferred => {
                        update_apply_admission.failed();
                        clients.dispatch(app.release_update_auto_apply_events(
                            &version,
                            app_runtime::UpdateAutoApplyRelease::Deferred,
                        ));
                    }
                    Some(manifest) if manifest.version == version => {
                        if !record_update_dispatch_result(
                            proxy.send_event(UserEvent::ApplyUpdateGraceful {
                                manifest,
                                client_id: if automatic { app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID } else { app_runtime::UPDATE_MANUAL_DRAIN_CLIENT_ID }.to_string(),
                            }),
                            "dispatch_auto_apply_graceful",
                        ) {
                            update_apply_admission.failed();
                        }
                    }
                    _ => {
                        update_apply_admission.failed();
                        let events = app.release_update_auto_apply_events(
                            &version,
                            app_runtime::UpdateAutoApplyRelease::PayloadMissing,
                        );
                        clients.dispatch(events);
                    }
                }
            }
            Event::UserEvent(UserEvent::ApplyUpdateRestartNow { state, client_id }) => {
                if !update_apply_admission.begin_resolution() {
                    return;
                }
                if client_id == UPDATE_CONTROL_CLIENT_ID {
                    if let gwt_core::update::UpdateState::Available { latest, .. } = &state {
                        clients.dispatch(vec![
                            OutboundEvent::global_update_notice("info", format!(
                                "Update v{latest} requested. Restarting gwt; open panes will be restored."
                            )),
                            OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
                                version: latest.clone(),
                                phase: gwt::protocol::UpdateAutoApplyPhase::Applying,
                                grace_secs: None,
                            }),
                        ]);
                    }
                }
                gwt_core::update::log_update_event("restart_now_requested", &[]);
                // SPEC-2041 Phase 19 (T-130/T-133) + Issue #4038 (AC-2):
                // consume the persisted manifest if it exists so we don't
                // re-download the same payload; otherwise download + persist
                // on a worker thread. Either way the GUI admits the same
                // `ApplyUpdateGraceful` event and eventually quits via QuitApp.
                spawn_update_apply_resolution(
                    proxy.clone(),
                    state,
                    client_id,
                    "Restart now",
                    "restart_now",
                );
            }
            Event::UserEvent(UserEvent::UpdateApplyResolutionFailed(failure)) => {
                update_apply_admission.failed();
                clients.dispatch(vec![failure]);
            }
            Event::UserEvent(UserEvent::ApplyUpdateGraceful {
                manifest,
                client_id,
            }) => {
                let (admitted, events) = admit_prepared_update(app, &manifest, &mut update_apply_admission, &client_id);
                clients.dispatch(events);
                if !admitted {
                    return;
                }
                app.record_update_apply_observation(
                    &manifest.version,
                    "pending_applying",
                    "graceful apply commit started",
                );
                clients.set_updating(true);
                let marker = gwt_core::update::UpdateResumeMarker {
                    from_version: env!("CARGO_PKG_VERSION").to_string(),
                    to_version: manifest.version.clone(),
                    started_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    restart_args: update_front_door::current_restart_args(),
                    projects: app.update_resume_projects(),
                    attempt: 1,
                    helper_pid: None,
                    target_exe: gwt_core::update::update_resume_target(),
                    os_restart_required: false,
                };
                let roots = app.tabs.iter()
                    .filter(|tab| tab.kind == gwt::ProjectKind::Git)
                    .map(|tab| tab.project_root.clone())
                    .collect::<Vec<_>>();
                let supervisor = app.daemon_supervisor.clone();
                supervisor.set_update_in_progress(true);
                let presence = std::mem::take(&mut board_daemon_subscribers.owner_subscribers);
                let proxy = proxy.clone();
                let cancelled = cancel_update_for_quit.clone();
                app.blocking_tasks.spawn(move || {
                    let scheduled = client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
                        || client_id == app_runtime::UPDATE_MANUAL_DRAIN_CLIENT_ID;
                    let result = gwt::daemon_supervisor::UpdateDaemonRetirement::capture(
                        &roots, Some(&supervisor),
                    ).and_then(|retirement| {
                        update_front_door::stage_graceful_update_apply(manifest, &marker, scheduled, || {
                            retirement.retire(|| drop(presence), || cancelled.load(std::sync::atomic::Ordering::Acquire))
                        })
                    });
                    record_update_dispatch_result(
                        proxy.send_event(UserEvent::UpdateApplyFinished {
                            version: marker.to_version, client_id, result,
                        }),
                        "dispatch_update_apply_finished",
                    );
                });
            }
            Event::UserEvent(UserEvent::UpdateApplyFinished { version, client_id, result }) => {
                match result {
                    Ok(version) => {
                        gwt_core::update::log_update_event(
                            "graceful_apply_committed",
                            &[("version", &version)],
                        );
                        record_update_dispatch_result(
                            proxy.send_event(UserEvent::QuitApp {
                                reason: GuiShutdownReason::ApplyUpdate { version },
                            }),
                            "dispatch_quit_update",
                        );
                    }
                    Err(message) => {
                        update_apply_admission.failed();
                        app.agent_maintenance.app_update_committing = false;
                        clients.set_updating(false);
                        app.daemon_supervisor.set_update_in_progress(false);
                        board_daemon_subscribers.sync(app, proxy.clone());
                        app.record_update_apply_observation(
                            &version,
                            "pending_failed",
                            &message,
                        );
                        gwt_core::update::log_update_event(
                            "fail",
                            &[("stage", "graceful_apply"), ("reason", &message)],
                        );
                        // Issue #3906 AC-12: the failure is recorded in the
                        // notification center for every client, not only the
                        // one that clicked (the automatic path has none).
                        let failure = BackendEvent::UpdateApplyError {
                            message: Some(message.clone()),
                            stage: Some("Restart now".to_string()),
                            reason: Some(message.clone()),
                            log_path: Some(gwt_core::update::update_log_path().to_string_lossy().into_owned()),
                        };
                        let scheduled = client_id == app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID
                            || client_id == app_runtime::UPDATE_MANUAL_DRAIN_CLIENT_ID;
                        let failure = if scheduled || client_id == UPDATE_CONTROL_CLIENT_ID {
                            OutboundEvent::broadcast(failure)
                        } else {
                            OutboundEvent::reply(client_id, failure)
                        };
                        let mut events = Vec::new();
                        if gwt_core::update::load_own_update_apply_result().is_some_and(|result| {
                            result.outcome == gwt_core::update::UpdateApplyOutcome::Failure
                                && result.to_version == version
                                && result.message.as_deref() == Some(message.as_str())
                        }) {
                            events.extend(failed_update_reset_events(app, &version));
                        } else if scheduled {
                            events.extend(app.release_update_auto_apply_events(
                                &version, app_runtime::UpdateAutoApplyRelease::PreviousFailure,
                            ));
                        }
                        events.extend([
                            OutboundEvent::global_update_notice(
                                "error",
                                format!("Update v{version} could not be applied: {message}"),
                            ),
                            failure,
                        ]);
                        clients.dispatch(events);
                        if let Some(reason) = quit_after_update_attempt.take() {
                            let _ = proxy.send_event(UserEvent::QuitApp { reason });
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::MigrationProgress {
                context,
                phase,
                percent,
            }) => {
                clients.dispatch(app.handle_migration_progress(&context, phase, percent));
            }
            Event::UserEvent(UserEvent::MigrationDone {
                context,
                branch_worktree_path,
            }) => {
                let events = app.handle_migration_done(&context, &branch_worktree_path);
                board_projection_watchers.sync(app, proxy.clone());
                workspace_projection_watchers.sync(app, proxy.clone());
                board_daemon_subscribers.sync(app, proxy.clone());
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::ProjectRecordRepaired { context, folder }) => {
                let events = app.handle_project_record_repaired(&context, folder);
                board_projection_watchers.sync(app, proxy.clone());
                workspace_projection_watchers.sync(app, proxy.clone());
                board_daemon_subscribers.sync(app, proxy.clone());
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::MigrationError {
                context,
                phase,
                message,
                recovery,
            }) => {
                let events = app.handle_migration_error(&context, phase, message, recovery);
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::CloneProjectProgress { client_id, message }) => {
                clients.dispatch(vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::CloneProjectProgress { message },
                )]);
            }
            Event::UserEvent(UserEvent::CloneProjectDone {
                client_id,
                workspace_home,
            }) => {
                let events = app.handle_clone_project_done(&client_id, &workspace_home);
                board_projection_watchers.sync(app, proxy.clone());
                workspace_projection_watchers.sync(app, proxy.clone());
                board_daemon_subscribers.sync(app, proxy.clone());
                clients.dispatch(events);
            }
            Event::UserEvent(UserEvent::CloneProjectError {
                client_id,
                message,
                existing_project_key,
            }) => {
                clients.dispatch(vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::CloneProjectError {
                        message,
                        existing_project_key,
                    },
                )]);
            }
            // SPEC #2920 Phase 4: the tray menu event handler is now
            // cross-platform. The tray icon menu is the
            // only producer; the legacy macOS native menubar
            // (NativeMenuCommand) was removed alongside the wry
            // WebView.
            Event::UserEvent(UserEvent::MenuEvent(event)) => {
                use gwt::cli::tray::menu::MenuAction;
                match MenuAction::from_id(event.id.as_ref()) {
                    Some(action @ (MenuAction::Open | MenuAction::NeedsYou | MenuAction::OpenProject | MenuAction::Clone)) => {
                        let target_url = if action == MenuAction::Open {
                            gwt::machine_settings::open_url(&gwt_core::paths::gwt_config_path(), &browser_url)
                        } else {
                            action.browser_url(&browser_url).expect("browser-opening menu action")
                        };
                        // Best-effort browser open. Failure is logged
                        // but does not interrupt the tray loop —
                        // `gwt open` from the CLI is a fallback.
                        request_tray_browser_launch(&runtime, &target_url, "Open");
                        tracing::info!(target: "gwt_tray", "tray Open browser launch requested");
                    }
                    Some(MenuAction::CopyUrl) => {
                        if let Err(error) = gwt_clipboard::ClipboardText::set_text(&browser_url) {
                            tracing::warn!(
                                target: "gwt_tray",
                                error = %error,
                                url = browser_url.as_str(),
                                "tray Copy URL menu failed to copy browser URL to clipboard"
                            );
                        }
                    }
                    Some(MenuAction::Quit) => {
                        // Route through the same graceful shutdown
                        // path as SIGINT / SIGTERM so PTY children
                        // and watchers are torn down once.
                        let _ = proxy.send_event(UserEvent::QuitApp {
                            reason: GuiShutdownReason::QuitApp,
                        });
                    }
                    None => {
                        if let Some(action) = tray_generation.resolve(event.id.as_ref()) {
                            request_tray_browser_launch(&runtime, &action.url, "Project");
                        }
                    }
                }
            }
            Event::MainEventsCleared => {
                clients.dispatch(app.reconcile_project_view_connections(&clients));
                for project_root in unwatched_rosters.resume(|root| {
                    app.project_context_for_root(root)
                        .map(|context| clients.has_project_browser_clients(&context.project_key))
                }) {
                    let _ = proxy.send_event(UserEvent::AgentRosterChanged { project_root });
                }
                if project_aggregate_refresh_pacer.admit(std::time::Instant::now()) {
                if let Ok(mut roots) = capacity_projects.write() {
                    *roots = app.capacity_observation_contexts();
                }
                if let Ok(mut roots) = usage_projects.write() {
                    *roots = app.provider_usage_project_roots();
                }
                // Publish project membership even before a Monitor PTY exists.
                // The worker retains it and needs no GUI round trip per census.
                if let Ok(mut projects) = monitor_projects.write() {
                    for context in app.project_contexts() {
                        projects.insert(context.project_root, app.sessions_dir.clone());
                    }
                }
                let (notification_events, native_notifications) = app.collect_project_notifications(&clients);
                clients.dispatch(notification_events);
                for pending in native_notifications {
                    let key = pending.intent.project_key.clone();
                    let target_url = format!("{}/p/{key}", browser_url.trim_end_matches('/'));
                    let browser_handle = runtime.handle().clone();
                    let on_activate = Arc::new(move || {
                        let url = target_url.clone();
                        browser_handle.spawn_blocking(move || {
                            if let Err(error) = gwt::cli::tray::open_browser_for_url(&url) {
                                tracing::warn!(%error, "native notification browser launch failed");
                            }
                        });
                    });
                    let can_deliver = Arc::new(move || pending.validity.load(std::sync::atomic::Ordering::Acquire));
                    runtime.spawn(async move {
                        if let Err(error) = gwt::native_notifications::deliver_native_notification(
                            pending.intent.transition_id, gwt::words::said(&pending.intent.title), gwt::words::said(&pending.intent.body),
                            on_activate, can_deliver, pending.consented, pending.silent,
                        ).await {
                            tracing::warn!(%error, "native notification delivery failed; no fallback retry");
                        }
                    });
                }
                if let Some(tray_icon) = &tray_icon_handle {
                    let snapshot = app.tray_snapshot_after_aggregate_refresh();
                    let look = TrayLook { has_error: snapshot.has_error(), waiting: snapshot.waiting };
                    if let Err(error) = tray_generation.rebuild(snapshot, &browser_url, |next| {
                        apply_tray_projects(&tray_projects, next)
                    }) {
                        tracing::warn!(target: "gwt_tray", %error, "tray Projects rebuild failed");
                    }
                    if look != tray_look {
                        tray_needs_you.set_text(gwt::words::said(&look.waiting.menu_label()));
                        match look.show(tray_icon, &tray_icons) {
                            Ok(()) => tray_look = look,
                            Err(error) => tracing::warn!(target: "gwt_tray", %error, "tray icon update failed"),
                        }
                    }
                }
                }
            }
            Event::LoopDestroyed => {
                proxy.close();
                drop(std::mem::take(&mut startup_events));
                request_gui_shutdown(
                    &mut gui_shutdown,
                    GuiShutdownReason::LoopDestroyed,
                    |_, _| {},
                    || {
                        app.keep_last_notices(&clients);
                        // Belt-and-suspenders: if the event loop is torn down via a
                        // path other than CloseRequested, still release PTY children.
                        app.stop_all_runtimes();
                        board_projection_watchers.shutdown();
                        workspace_projection_watchers.shutdown();
                        app.daemon_supervisor.shutdown();
                        board_daemon_subscribers.shutdown();
                        server.shutdown();
                    },
                );
            }
            _ => {}
        }
        if matches!(*control_flow, ControlFlow::Wait) {
            if let Some(deadline) = app.next_runtime_output_deadline() {
                *control_flow = ControlFlow::WaitUntil(deadline);
            }
        }
        project_aggregate_refresh_pacer.bound_wait(control_flow);
    });
}
