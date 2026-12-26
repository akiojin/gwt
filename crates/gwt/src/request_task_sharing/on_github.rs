//! Whether the shared address leads to GitHub, and to which repository.
//!
//! What a person writes is not always where git goes: a git setting can
//! replace the start of an address, and an ssh setting can give a server
//! another name. Both programs say where they would go without going there.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use gwt_core::process_console::{self, ProcessKind, SpawnOptions};

/// The settings of git and ssh change rarely, and sharing looks every minute.
const KEEP: Duration = Duration::from_secs(60 * 60);

/// When an address was looked at, and the repository found.
type Known = HashMap<String, (Instant, Option<String>)>;

/// `owner/repository` when git would go to GitHub, `None` when it goes
/// elsewhere, and an error when that cannot be told.
pub(super) fn repository(address: &str) -> Result<Option<String>, String> {
    static KNOWN: OnceLock<Mutex<Known>> = OnceLock::new();
    let known = || {
        KNOWN
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if let Some((at, found)) = known().get(address) {
        if at.elapsed() < KEEP {
            return Ok(found.clone());
        }
    }
    let found = resolve(address, git_address, ssh_server)?;
    known().insert(address.into(), (Instant::now(), found.clone()));
    Ok(found)
}

fn resolve(
    address: &str,
    git_address: impl FnOnce(&str) -> Result<String, String>,
    ssh_server: impl FnOnce(&Server) -> Result<String, String>,
) -> Result<Option<String>, String> {
    let on_github = |path: &str| {
        let path = path.trim_matches('/');
        Ok(Some(
            path.strip_suffix(".git").unwrap_or(path).to_lowercase(),
        ))
    };
    // Reached through a copy of GitHub nearby, it is still GitHub.
    if let Some((_, path)) = server_and_path(address).filter(|(server, _)| server.is_github()) {
        return on_github(path);
    }
    let address = git_address(address)?;
    match server_and_path(&address) {
        Some((server, path))
            if server.is_github() || (server.over_ssh && is_github(&ssh_server(&server)?)) =>
        {
            on_github(path)
        }
        _ => Ok(None),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Server {
    host: String,
    user: Option<String>,
    port: Option<String>,
    over_ssh: bool,
}

impl Server {
    fn is_github(&self) -> bool {
        is_github(&self.host)
    }
}

fn is_github(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "github.com" || host.ends_with(".github.com")
}

/// The server of an address and the path on it; `None` for a folder.
fn server_and_path(address: &str) -> Option<(Server, &str)> {
    let server = |authority: &str, over_ssh, takes_port: bool| {
        // `[host]`, `[host:22]` and `[user@host:22]` are written too.
        let bracketed = authority.contains('[');
        let authority = authority.replace(['[', ']'], "");
        let (user, host) = match authority.rsplit_once('@') {
            Some((user, host)) => (Some(user.to_string()), host.to_string()),
            None => (None, authority),
        };
        let (host, port) = match host.rsplit_once(':') {
            Some((name, port)) if (takes_port || bracketed) && !name.contains(':') => {
                (name.to_string(), Some(port.to_string()))
            }
            _ => (host, None),
        };
        Server {
            host,
            user: user.filter(|user| !user.is_empty()),
            port: port.filter(|port| !port.is_empty()),
            over_ssh,
        }
    };
    if let Some((scheme, rest)) = address.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        if scheme == "file" {
            return None;
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        return Some((server(authority, scheme.contains("ssh"), true), path));
    }
    // `user@host:path` is ssh, unless a slash or a drive letter comes first.
    let end = match address.find(']') {
        Some(bracket) => bracket + address[bracket..].find(':')?,
        None => address.find(':')?,
    };
    let (authority, path) = (&address[..end], &address[end + 1..]);
    let is_drive = cfg!(windows) && authority.len() == 1;
    (!authority.contains(['/', '\\']) && !is_drive).then(|| (server(authority, true, false), path))
}

/// The address after git's own replacements (`url.<base>.insteadOf`).
fn git_address(address: &str) -> Result<String, String> {
    // Not where gwt happens to run: a project can have replacements of its own.
    let folder = Some(super::root())
        .filter(|root| root.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let options = SpawnOptions::new("git ls-remote --get-url").current_dir(folder);
    ask(
        ProcessKind::Git,
        "git",
        &["ls-remote", "--get-url", "--", address],
        options,
    )
}

/// The server ssh connects to for a name (`HostName` in its settings).
fn ssh_server(server: &Server) -> Result<String, String> {
    let unreadable = |reason: String| {
        format!(
            "where ssh goes for \"{}\" could not be read, so use the address that the server shows ({reason})",
            server.host
        )
    };
    if server.host.starts_with('-') || server.host.is_empty() {
        return Err(unreadable("not a server name".into()));
    }
    let mut args = vec!["-G"];
    if let Some(port) = &server.port {
        args.extend(["-p", port]);
    }
    if let Some(user) = &server.user {
        args.extend(["-l", user]);
    }
    args.push(&server.host);
    let settings =
        ask(ProcessKind::Git, "ssh", &args, SpawnOptions::new("ssh -G")).map_err(unreadable)?;
    settings
        .lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .map(|name| name.trim().to_string())
        .ok_or_else(|| unreadable("it names no server".into()))
}

fn ask(
    kind: ProcessKind,
    program: &str,
    args: &[&str],
    options: SpawnOptions,
) -> Result<String, String> {
    let output = process_console::spawn_logged_blocking(
        &process_console::global(),
        kind,
        program,
        args,
        options,
    )
    .map_err(|error| error.to_string())?;
    if !output.success() {
        return Err(output.stderr.trim().to_string());
    }
    Ok(output.stdout.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(address: &str) -> Result<String, String> {
        Ok(address.into())
    }

    fn goes_to(name: &'static str) -> impl Fn(&Server) -> Result<String, String> {
        move |_| Ok(name.into())
    }

    #[test]
    fn every_way_to_write_a_github_address_names_its_repository() {
        for address in [
            "git@github.com:Me/Shared.git",
            "github.com:Me/Shared.git",
            "org-12@github.com:Me/Shared",
            "https://github.com/Me/Shared.git",
            "https://www.github.com/Me/Shared/",
            "https://GitHub.com:443/Me/Shared",
            "https://github.com./Me/Shared",
            "ssh://git@github.com/Me/Shared.git",
            "ssh://git@ssh.github.com:443/Me/Shared.git",
            "git+ssh://git@github.com/Me/Shared.git",
            "[git@ssh.github.com:443]:Me/Shared.git",
            "git@[ssh.github.com:443]:Me/Shared.git",
        ] {
            let found = resolve(address, written, |_| panic!("the name says it: {address}"));
            assert_eq!(found, Ok(Some("me/shared".into())), "{address}");
        }
    }

    #[test]
    fn a_name_from_the_settings_of_git_or_ssh_is_followed() {
        let mine = || Ok(Some("me/shared".into()));
        assert_eq!(
            resolve("git@work:Me/Shared.git", written, goes_to("ssh.github.com")),
            mine()
        );
        assert_eq!(
            resolve(
                "gh:Me/Shared",
                |_| Ok("https://github.com/Me/Shared".into()),
                goes_to("unused"),
            ),
            mine()
        );
        assert_eq!(
            resolve("ssh://me@desk:2222/srv/a.git", written, |server| {
                assert_eq!(server.port.as_deref(), Some("2222"));
                assert_eq!(server.user.as_deref(), Some("me"));
                Ok("192.168.0.9".into())
            }),
            Ok(None)
        );
        let copied = resolve(
            "https://github.com/Me/Shared",
            |_| Ok("http://127.0.0.1:80/copy/Me/Shared".into()),
            goes_to("unused"),
        );
        assert_eq!(copied, mine());
        assert!(resolve("git@work:Me/Shared.git", written, |_| Err("no ssh".into())).is_err());
        assert!(resolve("gh:Me/Shared", |_| Err("no git".into()), goes_to("x")).is_err());
    }

    #[test]
    fn a_folder_and_another_web_server_are_not_github() {
        let unasked = |_: &Server| panic!("nothing to ask ssh");
        for address in [
            "/srv/shared.git",
            "./github.com:me/shared",
            "file:///srv/github.com/me/shared.git",
            "https://git.example.com/me/shared.git",
            "https://notgithub.com/me/shared.git",
            "https://github.com.example.net/me/shared.git",
        ] {
            assert_eq!(resolve(address, written, unasked), Ok(None), "{address}");
        }
    }
}
