//! Mobile connection controls and projections of the PC runtime (Issue #6476).
use super::{combined_window_id, AppRuntime, OutboundEvent, WorktreeFormProjection};
use gwt::mobile_host::{
    consent,
    github::{Endpoints, GitHubWaits},
    handshake::{PairingDesk, WaitingPhone},
    link::LinkSetup,
    panel::{configured_app, PanelAction, PanelContext, PanelView, APP_VARIABLE},
};
use gwt::mobile_transport::{MobileResync, MobileSessionLauncher};
use std::sync::{Arc, LazyLock};
use zeroize::Zeroizing;

/// `api,web,stun` origins of a local GitHub stand-in, for tests of a debug
/// build only.
const ENDPOINTS_VARIABLE: &str = "GWT_MOBILE_TEST_ENDPOINTS";

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Kept while gwt runs, whether or not phone connections are on.
static GITHUB_WAITS: LazyLock<GitHubWaits> = LazyLock::new(|| GitHubWaits::new(unix_now));

fn setup(app: gwt::mobile_host::github::MobileApp) -> LinkSetup {
    let stand_in = cfg!(debug_assertions)
        .then(|| gwt_core::env::var(ENDPOINTS_VARIABLE).ok())
        .flatten();
    let local = stand_in.is_some();
    let mut setup = LinkSetup::new(
        app,
        Arc::new(move || {
            if local {
                // Never hand the person's real token to a stand-in.
                return Some(Zeroizing::new("stand-in".to_owned()));
            }
            gwt_github::client::http::gh_auth_token()
                .ok()
                .map(Zeroizing::new)
        }),
        Arc::new(move || {
            if !local {
                gwt_core::github_budget::BudgetLedger::global().record_spawn_from(
                    gwt_core::github_quota::GitHubQuota::Rest,
                    "mobile",
                    gwt_core::timestamp::UtcTimestamp::now(),
                );
            }
        }),
        GITHUB_WAITS.clone(),
    );
    if let Some(value) = stand_in {
        let mut parts = value.split(',').map(str::to_owned);
        if let (Some(api), Some(web)) = (parts.next(), parts.next()) {
            setup.endpoints = Endpoints { api, web };
            setup.stun = parts.collect();
        }
    }
    setup
}

impl AppRuntime {
    pub(crate) fn mobile_panel(
        &mut self,
        action: PanelAction,
        launcher: &MobileSessionLauncher,
    ) -> Result<PanelView, String> {
        let (tasks, proxy) = (self.blocking_tasks.clone(), self.proxy.clone());
        let window = move |phone: WaitingPhone, desk: PairingDesk| {
            let proxy = proxy.clone();
            tasks.spawn(move || {
                let answer = consent::ask(&phone, &desk);
                proxy.send(crate::UserEvent::MobilePhoneAnswer(
                    phone.request_id,
                    answer,
                ));
            });
        };
        let (tasks, proxy) = (self.blocking_tasks.clone(), self.proxy.clone());
        let widen = move |phone: consent::Widen| {
            let proxy = proxy.clone();
            tasks.spawn(move || {
                let answer = consent::ask_to_widen(&phone);
                proxy.send(crate::UserEvent::MobileAllProjectsAnswer(
                    phone.device_id,
                    answer,
                ));
            });
        };
        let home = gwt_config::home::user_home().ok_or("The home folder is unknown.")?;
        let context = PanelContext {
            launcher,
            home: &home,
            app: configured_app(gwt_core::env::var(APP_VARIABLE).ok().as_deref()),
            setup: &setup,
            window: &window,
            widen: &widen,
        };
        self.mobile_host.panel(action, &context)
    }

    /// Phone connections that were on when gwt ended come back by themselves
    /// (mobile-remote-access FR-063). True when this has to be called again.
    pub(crate) fn resume_phone_connection(
        &mut self,
        launcher: &MobileSessionLauncher,
        is_start: bool,
    ) -> bool {
        let Some(home) = gwt_config::home::user_home() else {
            return false;
        };
        let app = configured_app(gwt_core::env::var(APP_VARIABLE).ok().as_deref());
        self.mobile_host
            .resume(launcher, &home, || app.map(setup), is_start)
    }

    pub(crate) fn mobile_phone_answer(&mut self, request_id: &str, answer: Result<bool, String>) {
        self.mobile_host
            .answer_phone(request_id, answer, unix_now());
    }

    pub(crate) fn mobile_all_projects_answer(
        &mut self,
        device_id: &str,
        answer: Result<bool, String>,
    ) {
        self.mobile_host
            .answer_widening(device_id, answer, unix_now());
    }

    /// Reply with the Project's tab and queue a snapshot of each of its panes
    /// to that client. The session filters both by what it may send.
    pub(crate) fn mobile_resync_events(&mut self, request: &MobileResync) -> Vec<OutboundEvent> {
        let Some(tab) = self.tabs.iter().find(|tab| {
            self.project_tab_incarnations
                .get(&tab.id)
                .is_some_and(|entry| entry.project_key == request.project)
        }) else {
            return Vec::new();
        };
        let _ = request
            .reply
            .try_send(self.project_tab_view(tab, WorktreeFormProjection::Resolve));
        let panes: Vec<_> = tab
            .workspace
            .persisted()
            .windows
            .iter()
            .filter(|window| !gwt::mobile_transport::is_over(window.status))
            .map(|window| combined_window_id(&tab.id, &window.id))
            .filter(|pane| request.screens.has(pane))
            .collect();
        self.client_pane_snapshot_repair_events(&request.client_id, &panes)
    }
}
