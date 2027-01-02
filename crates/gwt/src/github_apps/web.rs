//! The pages the browser visits during the setup (FR-033, FR-035, FR-048).
//!
//! gwt's own page sends the filled-in registration to GitHub, because GitHub
//! takes it only as a form. GitHub then returns to this computer twice: with
//! the code of the new App, and after the installation. What the second
//! return says is not used; gwt asks GitHub itself.
//!
//! On another computer the person makes a key of the same App on GitHub and
//! hands the file to the key page.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, MutexGuard, OnceLock},
};

use super::{
    engine::{random_value, NextStep, RegistrationForm},
    worker::{unix_now, Answer, Request},
    REGISTRATION_LIFETIME_SECS,
};
use crate::words::said;

pub const NEW_PATH: &str = "/github-app/new";
pub const CREATED_PATH: &str = "/github-app/created";
pub const INSTALLED_PATH: &str = "/github-app/installed";
pub const KEY_PATH: &str = "/github-app/key";
/// A key file is under 4 KB; the form around it adds little.
pub const MAX_KEY_FORM_BYTES: usize = 64 * 1024;

const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; \
     script-src 'unsafe-inline'; form-action 'self' https://github.com; base-uri 'none'; \
     frame-ancestors 'none'";

/// What the browser gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Page {
        html: String,
        content_security_policy: &'static str,
    },
    Redirect(String),
    /// For gwt's own screen, which shows the outcome itself.
    Answer {
        error: Option<String>,
    },
}

/// What a one-time address stands for.
enum Purpose {
    Register(RegistrationForm),
    /// Take a key for the App of this repository's owner, or of this account.
    /// Empty stands for the person's own, before gwt knows its name.
    AddKey {
        repository: String,
        project_key: Option<String>,
        app: Option<KnownApp>,
    },
}

/// The App gwt already knows, so the person only makes the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownApp {
    pub app_id: u64,
    pub name: String,
    /// The App's page on GitHub.
    pub url: String,
}

impl Purpose {
    /// A new page for the same thing replaces the earlier one.
    fn subject(&self) -> (&str, bool) {
        match self {
            Self::Register(form) => (&form.record_id, false),
            Self::AddKey { repository, .. } => (repository, true),
        }
    }
}

struct Opened {
    purpose: Purpose,
    opened_at: u64,
}

impl Opened {
    fn expired(&self) -> bool {
        unix_now().saturating_sub(self.opened_at) >= REGISTRATION_LIFETIME_SECS
    }
}

/// Pages waiting for the browser. They live only in this process.
fn pages() -> MutexGuard<'static, HashMap<String, Opened>> {
    static PAGES: OnceLock<Mutex<HashMap<String, Opened>>> = OnceLock::new();
    PAGES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn ticket_for(purpose: Purpose) -> Result<String, String> {
    let ticket = random_value()?;
    let mut pages = pages();
    pages.retain(|_, opened| !opened.expired() && opened.purpose.subject() != purpose.subject());
    pages.insert(
        ticket.clone(),
        Opened {
            purpose,
            opened_at: unix_now(),
        },
    );
    Ok(ticket)
}

/// Keep `form` for the browser and return the path that shows it.
pub fn open(form: RegistrationForm) -> Result<String, String> {
    ticket_for(Purpose::Register(form)).map(|ticket| format!("{NEW_PATH}?ticket={ticket}"))
}

/// The path of the page that takes a key for `repository`'s App.
pub fn open_key(
    repository: &str,
    project_key: Option<&str>,
    app: Option<KnownApp>,
) -> Result<String, String> {
    ticket_for(Purpose::AddKey {
        repository: repository.to_string(),
        project_key: project_key.map(str::to_string),
        app,
    })
    .map(|ticket| format!("{KEY_PATH}?ticket={ticket}"))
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

const NO_LONGER_VALID: &str = "This page is no longer valid. Start the setup again from gwt.";

/// The page that sends the registration to GitHub.
pub fn new_app(peer: SocketAddr, host: Option<&str>, ticket: Option<&str>) -> Reply {
    let Some(base) = return_base(peer, host) else {
        return page("GitHub App setup", NOT_THIS_COMPUTER);
    };
    let pages = pages();
    let Some(Purpose::Register(form)) = ticket
        .and_then(|ticket| pages.get(ticket))
        .filter(|opened| !opened.expired())
        .map(|opened| &opened.purpose)
    else {
        return page("GitHub App setup", NO_LONGER_VALID);
    };
    let next = if form.repository.is_some() {
        ", then choose the repository and press <b>Install</b>"
    } else {
        ""
    };
    let mut manifest = form.manifest.clone();
    manifest["redirect_url"] = format!("{base}{CREATED_PATH}").into();
    manifest["setup_url"] = format!("{base}{INSTALLED_PATH}?app={}", form.record_id).into();
    Reply::Page {
        html: document(
            "GitHub App setup",
            &format!(
                "<p>{told}</p>\
                 <form id=\"app\" method=\"post\" action=\"{action}?state={state}\">\
                 <input type=\"hidden\" name=\"manifest\" value=\"{manifest}\">\
                 <button type=\"submit\">{go}</button></form>\
                 <script>document.getElementById('app').submit()</script>",
                told = said(&format!(
                    "gwt filled in the name and the permissions. On GitHub, press \
                     <b>Create GitHub App</b>{next}."
                )),
                go = said("Continue on GitHub"),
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
        Answer {
            next: Some(NextStep::Ready),
            error: None,
        } => page(
            "The App was created",
            "Return to gwt. You install the App on a repository from its project's settings.",
        ),
        Answer { error, .. } => page(
            "The App was not set up",
            error
                .as_deref()
                .unwrap_or("Start the setup again from gwt."),
        ),
    }
}

const KEY_TITLE: &str = "Add a key for this computer";

/// The page that takes a key the person made on GitHub.
pub fn key_form(peer: SocketAddr, host: Option<&str>, ticket: Option<&str>) -> Reply {
    if return_base(peer, host).is_none() {
        return page(KEY_TITLE, NOT_THIS_COMPUTER);
    }
    let pages = pages();
    let Some((ticket, repository, app)) = ticket.and_then(|ticket| {
        let opened = pages.get(ticket).filter(|opened| !opened.expired())?;
        match &opened.purpose {
            Purpose::AddKey {
                repository, app, ..
            } => Some((ticket, repository, app)),
            Purpose::Register(_) => None,
        }
    }) else {
        return page(KEY_TITLE, NO_LONGER_VALID);
    };
    const MAKE: &str = "make a new private key there. GitHub saves a file.";
    let (steps, number) = match app {
        Some(app) => (
            steps_of([
                format!(
                    "Open <a href=\"{url}\" target=\"_blank\" rel=\"noreferrer\">{name}</a> \
                     on GitHub and {MAKE}",
                    url = escape(&app.url),
                    name = escape(&app.name),
                ),
                "Choose that file here.".to_string(),
            ]),
            String::new(),
        ),
        None => (
            steps_of([
                format!(
                    "On GitHub, open <a href=\"https://github.com/settings/apps\" \
                     target=\"_blank\" rel=\"noreferrer\">your GitHub Apps</a> (for an organization, \
                     its settings), choose the App and {MAKE}"
                ),
                "Enter the App ID from the same page and choose that file.".to_string(),
            ]),
            "<p><label>App ID<br><input name=\"app_id\" inputmode=\"numeric\" required \
             pattern=\"[0-9]+\" autocomplete=\"off\"></label></p>"
                .to_string(),
        ),
    };
    let whose = match repository.as_str() {
        "" => String::new(),
        repository => format!(" for <b>{}</b>", escape(repository)),
    };
    Reply::Page {
        html: document(
            KEY_TITLE,
            &format!(
                "<p>{told}</p><ol>{steps}</ol>\
                 <form method=\"post\" enctype=\"multipart/form-data\" action=\"{KEY_PATH}\">\
                 <input type=\"hidden\" name=\"ticket\" value=\"{ticket}\">{number}\
                 <p><label>{file}<br><input type=\"file\" name=\"key\" \
                 accept=\".pem\" required></label></p>\
                 <button type=\"submit\">{add}</button></form>",
                told = said(&format!(
                    "Use the GitHub App you already have{whose}. Every computer \
                     has its own key, so a lost computer costs you only that key."
                )),
                file = said("Private key file (.pem)"),
                add = said("Add the key"),
                ticket = escape(ticket),
            ),
        ),
        content_security_policy: CONTENT_SECURITY_POLICY,
    }
}

/// The person sent a key, from the key page or from gwt's own screen
/// (`answer=json`). The one-time value is used up only by a key GitHub
/// accepted, so a wrong file can be corrected on the same page.
pub fn key_sent(
    peer: SocketAddr,
    host: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
    call: impl FnOnce(Request) -> Answer,
) -> Reply {
    if return_base(peer, host).is_none() {
        return page(KEY_TITLE, NOT_THIS_COMPUTER);
    }
    let fields = content_type.map_or_else(HashMap::new, |kind| form_fields(kind, body));
    let outcome = take_key(&fields, call);
    if fields.get("answer").is_some_and(|kind| kind == "json") {
        return Reply::Answer {
            error: outcome.err().map(|(_, message)| message),
        };
    }
    match outcome {
        Err((title, message)) => page(title, &message),
        Ok(Some(NextStep::Open { url })) => Reply::Page {
            html: document(
                "The key was added",
                &format!(
                    "<p>{}</p><p><a href=\"{}\">{}</a></p>",
                    said(
                        "Delete the file GitHub saved; gwt keeps the key in this computer's \
                         credential store."
                    ),
                    escape(&url),
                    said("Continue on GitHub"),
                ),
            ),
            content_security_policy: CONTENT_SECURITY_POLICY,
        },
        Ok(_) => page(
            "The key was added",
            "Delete the file GitHub saved; gwt keeps the key in this computer's credential \
             store. Then return to gwt.",
        ),
    }
}

/// What follows once GitHub accepted the key, or a title and the reason.
fn take_key(
    fields: &HashMap<String, String>,
    call: impl FnOnce(Request) -> Answer,
) -> Result<Option<NextStep>, (&'static str, String)> {
    let field = |name: &str| fields.get(name).map(|value| value.trim());
    let (ticket, repository, project_key, known) = field("ticket")
        .and_then(|ticket| {
            let pages = pages();
            let opened = pages.get(ticket).filter(|opened| !opened.expired())?;
            match &opened.purpose {
                Purpose::AddKey {
                    repository,
                    project_key,
                    app,
                } => Some((
                    ticket.to_string(),
                    repository.clone(),
                    project_key.clone(),
                    app.as_ref().map(|app| app.app_id),
                )),
                Purpose::Register(_) => None,
            }
        })
        .ok_or((KEY_TITLE, NO_LONGER_VALID.to_string()))?;
    let (Some(app_id), Some(key)) = (
        known.or_else(|| field("app_id")?.parse().ok()),
        field("key").filter(|key| is_private_key(key)),
    ) else {
        let message = if known.is_some() {
            "This is not a private key. Choose the .pem file GitHub saved."
        } else {
            "The App ID or the file is not right. Go back, enter the number shown as App ID \
             and choose the .pem file GitHub saved."
        };
        return Err((KEY_TITLE, message.to_string()));
    };
    let answer = call(Request::AddKey {
        repository,
        project_key,
        app_id,
        key: format!("{key}\n"),
    });
    if let Some(error) = answer.error {
        return Err(("The key was not added", error));
    }
    // GitHub took the key and refused it a moment later.
    if answer.next == Some(NextStep::AddKey) {
        return Err((
            "The key was not added",
            "GitHub no longer accepts this key. Generate a new one and choose its file."
                .to_string(),
        ));
    }
    pages().remove(&ticket);
    Ok(answer.next)
}

fn is_private_key(text: &str) -> bool {
    text.starts_with("-----BEGIN RSA PRIVATE KEY-----")
        && text.ends_with("-----END RSA PRIVATE KEY-----")
        && text.is_ascii()
}

/// The text fields and files of a small `multipart/form-data` body, by name.
/// Anything that is not text is left out.
fn form_fields(content_type: &str, body: &[u8]) -> HashMap<String, String> {
    let boundary = content_type
        .strip_prefix("multipart/form-data")
        .and_then(|rest| rest.split_once("boundary="))
        .map(|(_, value)| value.split(';').next().unwrap_or(value).trim_matches('"'))
        .filter(|boundary| !boundary.is_empty());
    let (Some(boundary), Ok(body)) = (boundary, std::str::from_utf8(body)) else {
        return HashMap::new();
    };
    body.split(&format!("--{boundary}"))
        .filter_map(|part| {
            let (head, value) = part.split_once("\r\n\r\n")?;
            let name = head.split("name=\"").nth(1)?.split('"').next()?;
            Some((
                name.to_string(),
                value.strip_suffix("\r\n").unwrap_or(value).to_string(),
            ))
        })
        .collect()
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
        "gwt asked GitHub about the installation. gwt's settings show the result.",
    )
}

fn steps_of(steps: [String; 2]) -> String {
    steps
        .map(|step| format!("<li>{}</li>", said(&step)))
        .concat()
}

fn page(title: &str, message: &str) -> Reply {
    Reply::Page {
        html: document(title, &format!("<p>{}</p>", escape(&said(message)))),
        content_security_policy: CONTENT_SECURITY_POLICY,
    }
}

fn document(title: &str, body: &str) -> String {
    let (title, language) = (escape(&said(title)), crate::words::language());
    format!(
        "<!doctype html><html lang=\"{language}\"><head><meta charset=\"utf-8\"><title>{title}</title></head>\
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
