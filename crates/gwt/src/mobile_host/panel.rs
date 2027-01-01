//! The person's controls for mobile connections on this PC (Issue #6476,
//! FR-009, FR-014 to FR-018, FR-024).
//!
//! Served only to the gwt screen on this PC. Enabling, pairing and approving
//! are deliberately not `gwtd` operations: an agent running in a pane must not
//! be able to let a phone in, and the pairing code must not reach its log.

use super::{
    consent::Widen,
    github::MobileApp,
    handshake::{PairingDesk, WaitingPhone},
    link::{Link, LinkSetup, LinkStatus, Pairing, Presence},
    DeviceSummary, MobileHost, Resuming, Stopped, UnsavedChange, Widening,
};
use crate::mobile_transport::MobileSessionLauncher;
use gwt_core::repo_hash::ProjectKey;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, sync::Arc};
use uuid::Uuid;

/// gwt's registered GitHub App: client ID, slug, and the origin of the page the
/// phone opens. All three are public. gwt holds no secret of the App.
const REGISTERED_APP: (&str, &str, &str) = (
    "Iv23liG8AqBIoID32C22",
    "gwt-mobile-link",
    "https://gwt-app.github.io",
);

/// `client_id,slug,page origin` of another App, to try one before a release.
pub const APP_VARIABLE: &str = "GWT_MOBILE_GITHUB_APP";

pub fn configured_app(overridden: Option<&str>) -> Option<MobileApp> {
    let (client_id, slug, page_origin) = match overridden {
        Some(value) => {
            let mut parts = value.split(',').map(str::trim);
            let app = (parts.next()?, parts.next()?, parts.next()?);
            if parts.next().is_some() {
                return None;
            }
            app
        }
        None => REGISTERED_APP,
    };
    let word = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
    };
    (word(client_id) && word(slug)).then(|| MobileApp {
        client_id: client_id.to_owned(),
        slug: slug.to_owned(),
        page_origin: page_origin.to_owned(),
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PanelAction {
    Status {},
    Enable {},
    Disable {},
    /// `create_repository` is the person's agreement to the private
    /// repository, asked for by [`Pairing::AskRepository`].
    Pair {
        project: String,
        #[serde(default)]
        create_repository: bool,
    },
    CancelPairing {},
    /// Ask for the phone in this PC's own window; its answer decides
    /// ([`MobileHost::answer_phone`]).
    Approve {
        request_id: String,
    },
    Refuse {
        request_id: String,
    },
    Revoke {
        device_id: Uuid,
    },
    /// Ask in this PC's own window whether this phone may open every project;
    /// its answer decides ([`MobileHost::answer_widening`]).
    AllowAllProjects {
        device_id: Uuid,
    },
    /// End every phone's access here, and take the keys of all the person's
    /// phones back at GitHub, whichever computer they are for.
    RemoveKeys {},
    /// Look at GitHub again now, after a problem there.
    LookAgain {},
    /// The person looked at GitHub for keys it refused to withdraw.
    KeysChecked {},
    /// Use one UDP port, for a router that the person lets it through.
    FixedPort {
        on: bool,
    },
}

#[derive(Debug, Serialize)]
pub struct PanelView {
    /// False while this gwt has no registered GitHub App.
    pub available: bool,
    pub enabled: bool,
    /// Why gwt itself cut every phone off.
    pub stopped: Option<Stopped>,
    /// They were on when gwt ended, and are not on again.
    pub resuming: Option<Resuming>,
    /// Why gwt could not save whether they are on after a restart.
    pub unsaved_choice: Option<String>,
    /// The address to open on the phone.
    pub page: Option<String>,
    pub pairing: Pairing,
    pub link: LinkStatus,
    pub devices: Vec<DeviceSummary>,
    /// By device ID; a phone that never connected is not in it.
    pub presence: BTreeMap<String, Presence>,
    /// The window for a phone that may get every project, or what became of it.
    pub widening: Option<Widening>,
}

pub struct PanelContext<'a> {
    pub launcher: &'a MobileSessionLauncher,
    pub home: &'a Path,
    pub app: Option<MobileApp>,
    pub setup: &'a dyn Fn(MobileApp) -> LinkSetup,
    /// Opens the PC's own window for one phone, without waiting for it.
    pub window: &'a dyn Fn(WaitingPhone, PairingDesk),
    /// The same for a phone that may get every project.
    pub widen: &'a dyn Fn(Widen),
}

impl MobileHost {
    /// Carry out one action and return what to show. Errors are in words and
    /// carry no secret.
    pub fn panel(
        &mut self,
        action: PanelAction,
        context: &PanelContext<'_>,
    ) -> Result<PanelView, String> {
        let words = |error: super::link::LinkError| error.to_string();
        match action {
            PanelAction::Status {} => {}
            PanelAction::Enable {} => {
                let app = context
                    .app
                    .clone()
                    .ok_or("Phone connections are not available in this version of gwt yet.")?;
                self.enable_link(context.launcher, context.home, (context.setup)(app))
                    .map_err(words)?;
            }
            PanelAction::Disable {} => self.turn_off(context.home),
            PanelAction::Pair {
                project,
                create_repository,
            } => {
                let project = ProjectKey::parse(&project).map_err(|_| "Unknown project.")?;
                self.link()
                    .ok_or("Turn on phone connections first.")?
                    .pair(project, create_repository, (context.launcher.clock())())
                    .map_err(words)?;
            }
            PanelAction::CancelPairing {} => {
                if let Some(link) = self.link() {
                    link.cancel_pairing();
                }
            }
            PanelAction::Approve { request_id } => {
                let desk = self
                    .link()
                    .ok_or_else(|| words(super::link::LinkError::NotEnabled))?
                    .desk();
                if let Some(phone) = desk.ask(&request_id) {
                    (context.window)(phone, desk.clone());
                } else if !desk.is_waiting(&request_id) {
                    return Err(words(super::link::LinkError::NoWaitingPhone));
                }
            }
            PanelAction::Refuse { request_id } => {
                self.refuse_phone(&request_id).map_err(words)?;
            }
            PanelAction::RemoveKeys {} => self.remove_keys(context)?,
            PanelAction::LookAgain {} => {
                if let Some(link) = self.link() {
                    link.look_again((context.launcher.clock())());
                }
            }
            PanelAction::KeysChecked {} => {
                let off = self.while_off(context);
                if let Some(link) = self.link().or(off.as_ref()) {
                    link.keys_checked().map_err(words)?;
                }
            }
            PanelAction::FixedPort { on } => self
                .link()
                .ok_or("Turn on phone connections first.")?
                .use_fixed_port(on)
                .map_err(words)?,
            PanelAction::AllowAllProjects { device_id } => {
                if let Some(phone) = self.ask_to_widen(device_id)? {
                    (context.widen)(phone);
                }
            }
            PanelAction::Revoke { device_id } => {
                self.end_access(&device_id.to_string(), context)?;
            }
        }
        // Off, the phones stay listed, so that their access can be ended.
        self.save_off(context.home);
        let off = self.while_off(context);
        // That would hold the storage that gwt waits for to turn on again.
        if let Some(link) = off
            .as_ref()
            .filter(|_| !self.resuming().is_some_and(|one| one.again))
        {
            link.tidy_while_off(context.launcher);
        }
        let link = self.link().or(off.as_ref());
        Ok(PanelView {
            available: context.app.is_some(),
            enabled: self.link().is_some(),
            stopped: self.stopped().cloned(),
            resuming: self.resuming().cloned(),
            unsaved_choice: self.unsaved_choice().map(str::to_owned),
            page: context.app.as_ref().map(|app| app.page_origin.clone()),
            pairing: self.link().map(|link| link.pairing()).unwrap_or_default(),
            link: link.map(|link| link.status()).unwrap_or_default(),
            devices: match link {
                Some(link) => link.device_summaries().map_err(words)?,
                None => Vec::new(),
            },
            presence: link.map(|link| link.presence()).unwrap_or_default(),
            widening: self.widening().cloned(),
        })
    }

    fn remove_keys(&mut self, context: &PanelContext<'_>) -> Result<(), String> {
        let off = self.while_off(context);
        let Some(link) = off.or_else(|| self.link().cloned()) else {
            if self.resuming().is_none() {
                return Ok(());
            }
            self.turn_off(context.home);
            return Err("gwt could not open its list of allowed phones. No key was removed, and phone connections stay off.".to_owned());
        };
        link.cancel_pairing();
        for device in link.device_summaries().map_err(|error| error.to_string())? {
            if device.revoked {
                continue;
            }
            self.end_access(&device.device_id, context)?;
            // It says that the keys are still there, and to ask again.
            if let Some(stopped) = &mut self.stopped {
                stopped.unsaved = UnsavedChange::RemovedKeys;
                return Ok(());
            }
        }
        link.remove_all_keys().map_err(|error| error.to_string())
    }

    fn end_access(&mut self, device_id: &str, context: &PanelContext<'_>) -> Result<(), String> {
        if let Some(link) = self.while_off(context) {
            let revoked = link.revoke_while_off(device_id);
            if revoked.is_err() {
                // The list on disk still lets that phone in.
                self.turn_off(context.home);
            }
            return revoked.map_err(|error| error.to_string());
        }
        let device_id = Uuid::parse_str(device_id).map_err(|_| "Unknown phone.")?;
        if self.resuming().is_some() {
            self.turn_off(context.home);
            return Err("gwt could not open its list of allowed phones. This phone is still on it, and phone connections stay off.".to_owned());
        }
        let revoked = self.revoke_device(device_id);
        if self.stopped().is_none() {
            revoked.map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn while_off(&mut self, context: &PanelContext<'_>) -> Option<Arc<Link>> {
        self.link_while_off(context.home, || {
            context.app.clone().map(|app| (context.setup)(app))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registered_app_is_used_unless_another_is_named() {
        let app = configured_app(None).expect("the registered App");
        assert_eq!(
            app.install_url(),
            "https://github.com/apps/gwt-mobile-link/installations/new"
        );
        assert_eq!(app.page_origin, "https://gwt-app.github.io");

        let other = configured_app(Some("Iv1.other, other-app, https://page.example")).unwrap();
        assert_eq!(
            (other.client_id.as_str(), other.slug.as_str()),
            ("Iv1.other", "other-app")
        );
        for wrong in [
            "",
            "id,slug",
            "id,slug,https://page.example,more",
            "id/x,slug,https://page.example",
        ] {
            assert!(configured_app(Some(wrong)).is_none(), "{wrong}");
        }
    }
}
