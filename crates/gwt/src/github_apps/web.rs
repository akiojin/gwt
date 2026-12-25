//! The three pages the browser visits during the setup (FR-033, FR-035).
//!
//! gwt's own page sends the filled-in registration to GitHub, because GitHub
//! takes it only as a form. GitHub then returns to this computer twice: with
//! the code of the new App, and after the installation. What the second
//! return says is not used; gwt asks GitHub itself.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
};

use super::{
    engine::{random_value, NextStep, RegistrationForm},
    worker::{unix_now, Answer, Request},
    REGISTRATION_LIFETIME_SECS,
};

pub const NEW_PATH: &str = "/github-app/new";
pub const CREATED_PATH: &str = "/github-app/created";
pub const INSTALLED_PATH: &str = "/github-app/installed";

const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; \
     script-src 'unsafe-inline'; form-action https://github.com; base-uri 'none'; \
     frame-ancestors 'none'";

/// What the browser gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Page {
        html: String,
        content_security_policy: &'static str,
    },
    Redirect(String),
}

struct Opened {
    form: RegistrationForm,
    opened_at: u64,
}

/// Forms waiting for the browser. They live only in this process.
fn forms() -> &'static Mutex<HashMap<String, Opened>> {
    static FORMS: OnceLock<Mutex<HashMap<String, Opened>>> = OnceLock::new();
    FORMS.get_or_init(Mutex::default)
}

/// Keep `form` for the browser and return the path that shows it.
pub fn open(form: RegistrationForm) -> Result<String, String> {
    let ticket = random_value()?;
    let now = unix_now();
    let mut forms = forms()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    forms.retain(|_, opened| {
        now.saturating_sub(opened.opened_at) < REGISTRATION_LIFETIME_SECS
            && opened.form.record_id != form.record_id
    });
    forms.insert(
        ticket.clone(),
        Opened {
            form,
            opened_at: now,
        },
    );
    Ok(format!("{NEW_PATH}?ticket={ticket}"))
}

/// The address GitHub returns to: the one this browser just reached gwt at,
/// and only on this computer.
fn return_base(peer: SocketAddr, host: Option<&str>) -> Option<String> {
    let host = host?;
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    let port = host.rsplit_once(':').map(|(_, port)| port);
    let known = matches!(name, "127.0.0.1" | "localhost" | "[::1]");
    let numeric = port.is_none_or(|port| port.parse::<u16>().is_ok());
    (peer.ip().to_canonical().is_loopback() && known && numeric).then(|| format!("http://{host}"))
}

const NOT_THIS_COMPUTER: &str =
    "Open gwt in a browser on the computer it runs on, and start the setup there.";

/// The page that sends the registration to GitHub.
pub fn new_app(peer: SocketAddr, host: Option<&str>, ticket: Option<&str>) -> Reply {
    let Some(base) = return_base(peer, host) else {
        return page("GitHub App setup", NOT_THIS_COMPUTER);
    };
    let forms = forms()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(opened) = ticket
        .and_then(|ticket| forms.get(ticket))
        .filter(|opened| unix_now().saturating_sub(opened.opened_at) < REGISTRATION_LIFETIME_SECS)
    else {
        return page(
            "GitHub App setup",
            "This page is no longer valid. Start the setup again from gwt.",
        );
    };
    let form = &opened.form;
    let mut manifest = form.manifest.clone();
    manifest["redirect_url"] = format!("{base}{CREATED_PATH}").into();
    manifest["setup_url"] = format!("{base}{INSTALLED_PATH}?app={}", form.record_id).into();
    Reply::Page {
        html: document(
            "GitHub App setup",
            &format!(
                "<p>gwt filled in the name and the permissions. On GitHub, press \
                 <b>Create GitHub App</b>, then choose the repository and press <b>Install</b>.</p>\
                 <form id=\"app\" method=\"post\" action=\"{action}?state={state}\">\
                 <input type=\"hidden\" name=\"manifest\" value=\"{manifest}\">\
                 <button type=\"submit\">Continue on GitHub</button></form>\
                 <script>document.getElementById('app').submit()</script>",
                action = escape(&form.action),
                state = escape(&form.state),
                manifest = escape(&manifest.to_string()),
            ),
        ),
        content_security_policy: CONTENT_SECURITY_POLICY,
    }
}

/// GitHub returned with the code of the new App.
pub fn created(
    peer: SocketAddr,
    host: Option<&str>,
    state: Option<String>,
    code: Option<String>,
    call: impl FnOnce(Request) -> Answer,
) -> Reply {
    if return_base(peer, host).is_none() {
        return page("GitHub App setup", NOT_THIS_COMPUTER);
    }
    let (Some(state), Some(code)) = (state, code) else {
        return page(
            "The App was not set up",
            "GitHub returned without the App. Start the setup again from gwt.",
        );
    };
    match call(Request::Complete { state, code }) {
        Answer {
            next: Some(NextStep::Open { url }),
            error: None,
        } => Reply::Redirect(url),
        Answer { error, .. } => page(
            "The App was not set up",
            error
                .as_deref()
                .unwrap_or("Start the setup again from gwt."),
        ),
    }
}

/// GitHub returned after the installation. `app` only says which App to ask
/// GitHub about.
pub fn installed(
    peer: SocketAddr,
    host: Option<&str>,
    app: Option<String>,
    call: impl FnOnce(Request) -> Answer,
) -> Reply {
    if return_base(peer, host).is_none() {
        return page("GitHub App setup", NOT_THIS_COMPUTER);
    }
    if let Some(record_id) = app {
        if let Some(error) = call(Request::Check {
            record_id,
            repository: None,
        })
        .error
        {
            return page("The installation could not be checked", &error);
        }
    }
    page(
        "Return to gwt",
        "gwt asked GitHub about the installation. The agent's settings show the result.",
    )
}

fn page(title: &str, message: &str) -> Reply {
    Reply::Page {
        html: document(title, &format!("<p>{}</p>", escape(message))),
        content_security_policy: CONTENT_SECURITY_POLICY,
    }
}

fn document(title: &str, body: &str) -> String {
    let title = escape(title);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;padding:2.5rem;max-width:34rem;margin:auto\">\
         <h2>{title}</h2>{body}</body></html>"
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
