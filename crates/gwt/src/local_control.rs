//! Authenticated requests to the resident GUI, without proxy or redirect forwarding.

use std::{net::IpAddr, time::Duration};

use crate::cli::tray::lock::TrayLockFile;

pub(crate) fn post(
    owner: &TrayLockFile,
    path: &'static str,
    body: &impl serde::Serialize,
) -> Result<reqwest::StatusCode, String> {
    post_response(owner, path, body).map(|response| response.status())
}

pub(crate) fn post_response(
    owner: &TrayLockFile,
    path: &'static str,
    body: &impl serde::Serialize,
) -> Result<reqwest::blocking::Response, String> {
    let token = owner
        .control_token
        .as_deref()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "the running GUI has no control token; restart it first".to_string())?;
    let base = reqwest::Url::parse(&owner.url)
        .map_err(|_| "the running GUI has not published a usable control URL".to_string())?;
    let loopback = base
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|address| address.is_loopback());
    if base.scheme() != "http"
        || !loopback
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err("the running GUI control URL must use a loopback HTTP address".to_string());
    }
    let mut endpoint = base;
    endpoint.set_path(path);
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| "could not prepare the local control request".to_string())?;
    client
        .post(endpoint)
        .bearer_auth(token)
        .json(body)
        .send()
        .map_err(|_| "the running GUI did not accept the local control request".to_string())
}
