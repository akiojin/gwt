//! The GitHub REST calls the App setup and its removal need.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::issue_monitor_review_check::{app_jwt, ReviewCheckCredentials};

pub const GITHUB_API: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const PAGE: usize = 100;
/// Bounds one listing. An agent's App is installed on one account.
const MAX_PAGES: usize = 10;

/// A failed call. The text never holds a token, a key or a code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubError {
    /// `None` when GitHub did not answer.
    pub status: Option<u16>,
    pub message: String,
}

impl GitHubError {
    fn new(status: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// Whether the same call may succeed later.
    pub fn is_temporary(&self) -> bool {
        match self.status {
            None => true,
            Some(status) => status == 403 || status == 429 || status >= 500,
        }
    }
}

impl std::fmt::Display for GitHubError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(status) => write!(formatter, "GitHub answered {status}: {}", self.message),
            None => write!(formatter, "GitHub could not be reached: {}", self.message),
        }
    }
}

type Result<T> = std::result::Result<T, GitHubError>;

/// The App as it signs in. It is not `Debug`, so it cannot reach a log.
pub struct AppCredentials {
    pub app_id: u64,
    pub private_key_pem: String,
}

/// A new App. The client secret and the webhook secret GitHub sends along are
/// not read, because gwt uses neither.
#[derive(Deserialize)]
pub struct NewApp {
    pub id: u64,
    pub slug: String,
    pub name: String,
    pub pem: String,
    pub owner: NewAppOwner,
}

#[derive(Deserialize)]
pub struct NewAppOwner {
    pub login: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    pub id: u64,
    pub permissions: std::collections::BTreeMap<String, String>,
    pub suspended: bool,
}

impl Installation {
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            id: value["id"].as_u64()?,
            permissions: value["permissions"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, level)| Some((name.clone(), level.as_str()?.to_string())))
                .collect(),
            suspended: value["suspended_at"].is_string(),
        })
    }
}

pub struct GitHubApps {
    api_base: String,
    client: reqwest::blocking::Client,
}

impl GitHubApps {
    pub fn new(api_base: &str) -> std::result::Result<Self, String> {
        Ok(Self {
            api_base: api_base.trim_end_matches('/').to_string(),
            client: reqwest::blocking::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("gwt-github-apps")
                .build()
                .map_err(|error| error.to_string())?,
        })
    }

    fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.api_base))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        // The URL can hold the one-time code, so it is kept out of the error.
        let response = request
            .send()
            .map_err(|error| GitHubError::new(None, error.without_url().to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .map_err(|error| GitHubError::new(None, error.without_url().to_string()))?;
        if !status.is_success() {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|body| body["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| "no reason given".to_string());
            return Err(GitHubError::new(Some(status.as_u16()), message));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text)
            .map_err(|_| GitHubError::new(Some(status.as_u16()), "the answer was not JSON"))
    }

    fn get(&self, path: &str, bearer: Option<&str>) -> Result<Value> {
        self.send(reqwest::Method::GET, path, bearer, None)
    }

    fn jwt(&self, credentials: &AppCredentials) -> Result<String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        app_jwt(
            &ReviewCheckCredentials {
                app_id: credentials.app_id.to_string(),
                private_key_pem: credentials.private_key_pem.clone(),
            },
            now,
        )
        // A key this computer cannot sign with is a key GitHub refuses.
        .map_err(|_| GitHubError::new(Some(401), "the App's key cannot be used"))
    }

    /// Whether `login` is an organization.
    pub fn is_organization(&self, login: &str) -> Result<bool> {
        Ok(self.get(&format!("/users/{login}"), None)?["type"] == "Organization")
    }

    /// Whether an App or an account already uses the name `slug`.
    pub fn name_is_taken(&self, slug: &str) -> Result<bool> {
        for login in [format!("{slug}%5Bbot%5D"), slug.to_string()] {
            match self.get(&format!("/users/{login}"), None) {
                Ok(_) => return Ok(true),
                Err(error) if error.status == Some(404) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    /// Exchange the one-time code of a new App for its ID and key.
    pub fn convert(&self, code: &str) -> Result<NewApp> {
        let answer = self.send(
            reqwest::Method::POST,
            &format!("/app-manifests/{code}/conversions"),
            None,
            None,
        )?;
        serde_json::from_value(answer)
            .map_err(|_| GitHubError::new(Some(201), "the new App's answer is incomplete"))
    }

    /// Whether GitHub still has the App's registration.
    pub fn app_exists(&self, credentials: &AppCredentials) -> Result<bool> {
        match self.get("/app", Some(&self.jwt(credentials)?)) {
            Ok(_) => Ok(true),
            Err(error) if error.status == Some(404) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn installations(&self, credentials: &AppCredentials) -> Result<Vec<Installation>> {
        let jwt = self.jwt(credentials)?;
        let mut found = Vec::new();
        for page in 1..=MAX_PAGES {
            let answer = self.get(
                &format!("/app/installations?per_page={PAGE}&page={page}"),
                Some(&jwt),
            )?;
            let rows = answer
                .as_array()
                .ok_or_else(|| GitHubError::new(Some(200), "the installation list is missing"))?;
            for row in rows {
                found.push(Installation::read(row).ok_or_else(|| {
                    GitHubError::new(Some(200), "an installation could not be read")
                })?);
            }
            if rows.len() < PAGE {
                return Ok(found);
            }
        }
        Err(GitHubError::new(Some(200), "too many installations"))
    }

    pub fn uninstall(&self, credentials: &AppCredentials, installation: u64) -> Result<()> {
        match self.send(
            reqwest::Method::DELETE,
            &format!("/app/installations/{installation}"),
            Some(&self.jwt(credentials)?),
            None,
        ) {
            Err(error) if error.status != Some(404) => Err(error),
            _ => Ok(()),
        }
    }

    pub fn repository_installation(
        &self,
        credentials: &AppCredentials,
        repository: &str,
    ) -> Result<Option<Installation>> {
        match self.get(
            &format!("/repos/{repository}/installation"),
            Some(&self.jwt(credentials)?),
        ) {
            Ok(answer) => Installation::read(&answer)
                .map(Some)
                .ok_or_else(|| GitHubError::new(Some(200), "the installation could not be read")),
            Err(error) if error.status == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// A one-hour token for the installation, limited to `permissions` and,
    /// when given, to one repository (FR-008).
    pub fn token(
        &self,
        credentials: &AppCredentials,
        installation: u64,
        repository: Option<&str>,
        permissions: &Value,
    ) -> Result<String> {
        let mut body = json!({ "permissions": permissions });
        if let Some(name) = repository.and_then(|repository| repository.split('/').nth(1)) {
            body["repositories"] = json!([name]);
        }
        let answer = self.send(
            reqwest::Method::POST,
            &format!("/app/installations/{installation}/access_tokens"),
            Some(&self.jwt(credentials)?),
            Some(&body),
        )?;
        answer["token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .ok_or_else(|| GitHubError::new(Some(201), "no token was issued"))
    }

    pub fn bot_user_id(&self, token: &str, slug: &str) -> Result<u64> {
        self.get(&format!("/users/{slug}%5Bbot%5D"), Some(token))?["id"]
            .as_u64()
            .ok_or_else(|| GitHubError::new(Some(200), "the App's account has no ID"))
    }

    pub fn installation_repositories(&self, token: &str) -> Result<Vec<String>> {
        let mut found = Vec::new();
        for page in 1..=MAX_PAGES {
            let answer = self.get(
                &format!("/installation/repositories?per_page={PAGE}&page={page}"),
                Some(token),
            )?;
            let rows = answer["repositories"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            found.extend(
                rows.iter()
                    .filter_map(|row| row["full_name"].as_str().map(str::to_string)),
            );
            if rows.len() < PAGE {
                break;
            }
        }
        Ok(found)
    }

    /// Whether a rule of the repository wants signed commits on its default
    /// branch or on a branch an agent pushes.
    pub fn requires_signed_commits(&self, token: &str, repository: &str) -> Result<bool> {
        let about = self.get(&format!("/repos/{repository}"), Some(token))?;
        let main = about["default_branch"].as_str().unwrap_or("main");
        for branch in [main, "work/agent"] {
            let rules = self.get(
                &format!("/repos/{repository}/rules/branches/{branch}?per_page={PAGE}"),
                Some(token),
            )?;
            if rules
                .as_array()
                .into_iter()
                .flatten()
                .any(|rule| rule["type"] == "required_signatures")
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Open Issues and pull requests of `repository` that `slug` wrote.
    pub fn open_items_by(&self, token: &str, repository: &str, slug: &str) -> Result<Vec<u64>> {
        let mut found = Vec::new();
        for page in 1..=MAX_PAGES {
            let answer = self.get(
                &format!(
                    "/repos/{repository}/issues?state=open&creator={slug}%5Bbot%5D&per_page={PAGE}&page={page}"
                ),
                Some(token),
            )?;
            let rows = answer.as_array().cloned().unwrap_or_default();
            let login = format!("{slug}[bot]");
            found.extend(
                rows.iter()
                    .filter(|row| row["user"]["login"] == login.as_str())
                    .filter_map(|row| row["number"].as_u64()),
            );
            if rows.len() < PAGE {
                break;
            }
        }
        Ok(found)
    }
}
