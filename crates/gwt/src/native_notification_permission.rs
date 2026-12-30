//! Native notification authorization: reading it, and asking for it when the
//! user pressed the button for that (project-per-browser-tab FR-039).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacAuthorizationStatus {
    NotDetermined,
    Denied,
    Authorized,
    Provisional,
    Ephemeral,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsNotificationSetting {
    Enabled,
    DisabledForApplication,
    DisabledForUser,
    DisabledByGroupPolicy,
    DisabledByManifest,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeNotificationPermission {
    MacOs(MacAuthorizationStatus),
    Windows(WindowsNotificationSetting),
    /// The platform has no supported authorization query. In particular, Linux
    /// GetCapabilities describes delivery features, not a user's permission.
    UnsupportedAuthorization,
    QueryFailed(String),
}

impl NativeNotificationPermission {
    /// macOS grants authorization only after the user asked gwt to notify, so
    /// that grant is the consent. The Windows setting is on from installation
    /// and says nothing about consent (FR-041).
    pub fn can_notify(&self, consented: bool) -> bool {
        match self {
            Self::MacOs(MacAuthorizationStatus::Authorized) => true,
            Self::Windows(WindowsNotificationSetting::Enabled) => consented,
            _ => false,
        }
    }

    /// What a page shows about this computer. Windows enables an installed app
    /// by itself, so that setting says nothing about what the user chose.
    pub fn state(&self) -> NativePermissionState {
        match self {
            Self::MacOs(MacAuthorizationStatus::Authorized) => NativePermissionState::Granted,
            Self::MacOs(MacAuthorizationStatus::NotDetermined) => NativePermissionState::Undecided,
            Self::MacOs(MacAuthorizationStatus::Denied)
            | Self::Windows(
                WindowsNotificationSetting::DisabledForApplication
                | WindowsNotificationSetting::DisabledForUser
                | WindowsNotificationSetting::DisabledByGroupPolicy
                | WindowsNotificationSetting::DisabledByManifest,
            ) => NativePermissionState::Denied,
            _ => NativePermissionState::Unavailable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePermissionState {
    Granted,
    Denied,
    Undecided,
    /// This build or platform has no native notification to allow.
    Unavailable,
}

/// The state of this computer's permission. With `ask`, first requests it when
/// it was never decided; a decision the user made is never asked again.
/// Blocks until the user answers the system's question.
pub fn native_notification_permission(ask: bool) -> NativeNotificationPermission {
    resolve_permission(
        ask,
        query_native_notification_permission,
        request_native_notification_permission,
    )
}

fn resolve_permission(
    ask: bool,
    query: impl Fn() -> NativeNotificationPermission,
    request: impl FnOnce(),
) -> NativeNotificationPermission {
    let current = query();
    if !ask || current != NativeNotificationPermission::MacOs(MacAuthorizationStatus::NotDetermined)
    {
        return current;
    }
    request();
    query()
}

#[cfg(target_os = "macos")]
fn request_native_notification_permission() {
    if let Err(error) = mac_usernotifications::blocking::request_auth() {
        tracing::warn!(%error, "native notification authorization request failed");
    }
}

/// Only macOS has a per-application question.
#[cfg(not(target_os = "macos"))]
fn request_native_notification_permission() {}

/// Queries current settings without prompting. On macOS this blocks while the
/// system returns its settings; callers should keep it off the UI thread.
#[cfg(target_os = "macos")]
pub fn query_native_notification_permission() -> NativeNotificationPermission {
    use mac_usernotifications::AuthorizationStatus;

    // UNUserNotificationCenter can crash without a bundle identity. The library
    // checks it before touching the notification center, including in dev builds.
    match mac_usernotifications::blocking::get_notification_settings() {
        Ok(settings) => NativeNotificationPermission::MacOs(match settings.authorization_status {
            AuthorizationStatus::NotDetermined => MacAuthorizationStatus::NotDetermined,
            AuthorizationStatus::Denied => MacAuthorizationStatus::Denied,
            AuthorizationStatus::Authorized => MacAuthorizationStatus::Authorized,
            AuthorizationStatus::Provisional => MacAuthorizationStatus::Provisional,
            AuthorizationStatus::Ephemeral => MacAuthorizationStatus::Ephemeral,
            AuthorizationStatus::Unknown => MacAuthorizationStatus::Unknown,
        }),
        Err(error) => NativeNotificationPermission::QueryFailed(error.to_string()),
    }
}

#[cfg(target_os = "windows")]
pub fn query_native_notification_permission() -> NativeNotificationPermission {
    use windows::{
        core::HSTRING,
        UI::Notifications::{NotificationSetting, ToastNotificationManager},
    };

    // Query this application's identity, never a surrogate system application.
    let result = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
        "io.github.akiojin.gwt",
    ))
    .and_then(|notifier| notifier.Setting());
    match result {
        Ok(setting) => NativeNotificationPermission::Windows(match setting {
            NotificationSetting::Enabled => WindowsNotificationSetting::Enabled,
            NotificationSetting::DisabledForApplication => {
                WindowsNotificationSetting::DisabledForApplication
            }
            NotificationSetting::DisabledForUser => WindowsNotificationSetting::DisabledForUser,
            NotificationSetting::DisabledByGroupPolicy => {
                WindowsNotificationSetting::DisabledByGroupPolicy
            }
            NotificationSetting::DisabledByManifest => {
                WindowsNotificationSetting::DisabledByManifest
            }
            _ => WindowsNotificationSetting::Unknown,
        }),
        Err(error) => NativeNotificationPermission::QueryFailed(error.to_string()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn query_native_notification_permission() -> NativeNotificationPermission {
    NativeNotificationPermission::UnsupportedAuthorization
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_native_grants_allow_notifications() {
        let mac = NativeNotificationPermission::MacOs(MacAuthorizationStatus::Authorized);
        assert!(mac.can_notify(true) && mac.can_notify(false));
        // Issue #3287: installing gwt on Windows is not consent.
        let windows = NativeNotificationPermission::Windows(WindowsNotificationSetting::Enabled);
        assert!(windows.can_notify(true) && !windows.can_notify(false));
        assert_eq!(mac.state(), NativePermissionState::Granted);
        assert_eq!(windows.state(), NativePermissionState::Unavailable);
        for permission in [
            NativeNotificationPermission::MacOs(MacAuthorizationStatus::NotDetermined),
            NativeNotificationPermission::MacOs(MacAuthorizationStatus::Denied),
            NativeNotificationPermission::MacOs(MacAuthorizationStatus::Provisional),
            NativeNotificationPermission::MacOs(MacAuthorizationStatus::Ephemeral),
            NativeNotificationPermission::MacOs(MacAuthorizationStatus::Unknown),
            NativeNotificationPermission::Windows(
                WindowsNotificationSetting::DisabledForApplication,
            ),
            NativeNotificationPermission::Windows(WindowsNotificationSetting::DisabledForUser),
            NativeNotificationPermission::Windows(
                WindowsNotificationSetting::DisabledByGroupPolicy,
            ),
            NativeNotificationPermission::Windows(WindowsNotificationSetting::DisabledByManifest),
            NativeNotificationPermission::Windows(WindowsNotificationSetting::Unknown),
            NativeNotificationPermission::UnsupportedAuthorization,
            NativeNotificationPermission::QueryFailed("no application identity".into()),
        ] {
            assert!(!permission.can_notify(true), "{permission:?}");
            assert_ne!(permission.state(), NativePermissionState::Granted);
        }
    }

    #[test]
    fn only_an_undecided_permission_is_requested_and_only_when_asked() {
        use std::cell::Cell;
        use MacAuthorizationStatus::{Authorized, Denied, NotDetermined};
        for (ask, before, after, requests) in [
            (false, NotDetermined, NotDetermined, 0),
            (true, NotDetermined, Authorized, 1),
            (true, NotDetermined, Denied, 1),
            (true, Denied, Denied, 0),
            (true, Authorized, Authorized, 0),
        ] {
            let current = Cell::new(before);
            let asked = Cell::new(0);
            let result = resolve_permission(
                ask,
                || NativeNotificationPermission::MacOs(current.get()),
                || {
                    asked.set(asked.get() + 1);
                    current.set(after);
                },
            );
            assert_eq!(result, NativeNotificationPermission::MacOs(after));
            assert_eq!(asked.get(), requests);
        }
        assert_eq!(
            NativeNotificationPermission::MacOs(NotDetermined).state(),
            NativePermissionState::Undecided
        );
    }
}
