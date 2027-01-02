//! Issue #8041 AC-3 — the independent review verdict as a GitHub check.
//!
//! Auto-merge is a reservation: GitHub merges once every required check on
//! the head is green. A review that only lives in the Monitor therefore
//! cannot stop a merge by itself. This module reports the verdict the daemon
//! accepted as a check run named [`REVIEW_CHECK_NAME`] on the PR head, so the
//! repository can require it.
//!
//! Only `PASS` for the exact head becomes `success`. A missing verdict is an
//! in-progress check, a `FAIL` is a failure, and a PR this Monitor cannot
//! classify gets no check at all, which a required check reads as "waiting".
//! PRs outside the independent review receive a `success` that says so; they
//! merged without a review before this check existed.
//!
//! The publisher is a dedicated GitHub App (owner decision 49d25aaa). Check
//! runs can only be created by an App installation, and the branch protection
//! entry pins the check to this App, so a commit status with the same name
//! from a user token does not satisfy it. The App's private key is read from
//! the macOS Keychain by the daemon; no `gwtd` operation publishes a check.
//!
//! Publication is level-triggered: each scan compares the state every open PR
//! should show with what was last published and writes the difference. A
//! restart or a lost write is repaired by the next scan.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use gwt_core::per_key::PerKey;

use crate::scheduler_review_target::{work_issue_number, Asked, ReviewTarget, ReviewTargets};

/// The check name registered as a required status check.
pub const REVIEW_CHECK_NAME: &str = "Independent Review";

/// Keychain service of the App credentials. The account is the App ID and the
/// secret is the base64 of the App's private key PEM.
pub const REVIEW_CHECK_KEYCHAIN_SERVICE: &str = "gwt.review-check";

const GITHUB_API: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Installation tokens live for one hour.
const TOKEN_LIFETIME: Duration = Duration::from_secs(50 * 60);
const CREDENTIAL_RETRY: Duration = Duration::from_secs(10 * 60);
/// Bounds the first scan after a start, when nothing is known as published.
const MAX_WRITES_PER_SCAN: usize = 20;

const TITLE_PENDING: &str = "Waiting for the independent review";
const TITLE_PASSED: &str = "Independent review passed";
const TITLE_FAILED: &str = "Independent review failed";
const TITLE_UNPROVEN: &str = "Waiting for the record of whose pull request this is";
const TITLE_NOT_APPLICABLE: &str = "Not subject to independent review";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReviewCheckState {
    Pending,
    Passed,
    Failed,
    /// An Issue under work may be delivered by it, and its owner has not
    /// settled that (issue-monitor-autonomous-mode FR-181).
    Unproven,
    NotApplicable,
}

impl ReviewCheckState {
    /// Whether `published` stays although this host wants `self`. Neither
    /// "not ours" nor "not settled" says anything against what another host,
    /// or an earlier scan, reported for the same commit.
    fn gives_way_to(self, published: Self) -> bool {
        match self {
            Self::NotApplicable => published != Self::NotApplicable,
            Self::Unproven => {
                matches!(published, Self::Pending | Self::Passed | Self::Failed)
            }
            Self::Pending | Self::Passed | Self::Failed => false,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Pending => TITLE_PENDING,
            Self::Passed => TITLE_PASSED,
            Self::Failed => TITLE_FAILED,
            Self::Unproven => TITLE_UNPROVEN,
            Self::NotApplicable => TITLE_NOT_APPLICABLE,
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Self::Pending => {
                "gwt Issues has not accepted a PASS verdict for this head commit yet."
            }
            Self::Passed => "gwt Issues accepted a PASS verdict for this head commit.",
            Self::Failed => {
                "gwt Issues accepted a FAIL verdict for this head commit. A new head is reviewed again."
            }
            Self::Unproven => {
                "An Issue that gwt works on may be delivered by this pull request. Its agent runs pr.review_target.record to say so. A new commit is looked at again."
            }
            Self::NotApplicable => {
                "This pull request is not delivered through the gwt Issues independent review."
            }
        }
    }

    fn request_body(self, head_sha: &str) -> serde_json::Value {
        let mut body = serde_json::json!({
            "name": REVIEW_CHECK_NAME,
            "head_sha": head_sha,
            "status": if matches!(self, Self::Pending | Self::Unproven) { "in_progress" } else { "completed" },
            "output": { "title": self.title(), "summary": self.summary() },
        });
        match self {
            Self::Pending | Self::Unproven => {}
            Self::Failed => body["conclusion"] = "failure".into(),
            Self::Passed | Self::NotApplicable => body["conclusion"] = "success".into(),
        }
        body
    }

    /// The state a check run read back from GitHub shows. Anything this
    /// module did not write is `None` and gets overwritten.
    fn from_check_run(run: &serde_json::Value) -> Option<Self> {
        let title = run["output"]["title"].as_str();
        match (run["status"].as_str()?, run["conclusion"].as_str()) {
            ("completed", Some("success")) if title == Some(TITLE_PASSED) => Some(Self::Passed),
            ("completed", Some("success")) if title == Some(TITLE_NOT_APPLICABLE) => {
                Some(Self::NotApplicable)
            }
            ("completed", Some("failure")) => Some(Self::Failed),
            ("in_progress", _) if title == Some(TITLE_UNPROVEN) => Some(Self::Unproven),
            ("in_progress", _) => Some(Self::Pending),
            _ => None,
        }
    }
}

/// What this Monitor knows about the review of the Issue a PR belongs to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OwnReview<'a> {
    pub pr_number: Option<u64>,
    pub reviewed_sha: Option<&'a str>,
    pub review_passed: Option<bool>,
}

/// The check of a PR whose Issue this host reviews, or `None` when the Issue
/// is not under work here. Only a verdict bound to this PR and this head
/// counts; everything else is pending.
///
/// Without a local record, an Issue PR may belong to another host. Never
/// overwrite its check with a not-applicable success (decision 70).
pub(crate) fn desired_review_check(
    pr_number: u64,
    head_sha: &str,
    own: Option<OwnReview<'_>>,
) -> Option<ReviewCheckState> {
    let own = own?;
    let bound = own.pr_number == Some(pr_number) && own.reviewed_sha == Some(head_sha);
    Some(match own.review_passed.filter(|_| bound) {
        Some(true) => ReviewCheckState::Passed,
        Some(false) => ReviewCheckState::Failed,
        None => ReviewCheckState::Pending,
    })
}

/// One open PR and the check it should show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesiredReviewCheck {
    pub pr_number: u64,
    pub head_sha: String,
    pub state: ReviewCheckState,
}

pub(crate) fn desired_review_checks(
    monitor: &crate::SchedulerState,
    open: &gwt_git::pr_status::OpenPrInventory,
    targets: &ReviewTargets,
) -> Vec<DesiredReviewCheck> {
    let in_flight = monitor.autonomous_in_flight_issues();
    let own = |issue_number: u64| {
        let record = monitor.autonomous_record(issue_number)?;
        Some(OwnReview {
            pr_number: record.pr_number,
            reviewed_sha: record.reviewed_sha.as_deref(),
            review_passed: record.review_passed,
        })
    };
    let resolved = in_flight
        .iter()
        .map(|&issue_number| {
            let branch = monitor.work_branch(issue_number);
            let under_review = own(issue_number)
                .and_then(|own| Some((own.pr_number?, own.reviewed_sha?)));
            let asked = Asked {
                issue_number,
                branch: &branch,
                under_review,
            };
            (issue_number, targets.resolve(&asked, open))
        })
        .collect::<Vec<_>>();
    // FR-181 (4): a PR from another branch than a work branch.
    let of_another_branch = |head: &gwt_git::pr_status::OpenPrHead| {
        for (issue_number, target) in &resolved {
            match target {
                Ok(ReviewTarget::Pull(pull)) if pull.number == head.number => {
                    return desired_review_check(head.number, &head.head_sha, own(*issue_number));
                }
                Ok(ReviewTarget::Held(held)) if held.pulls.contains(&head.number) => {
                    return Some(ReviewCheckState::Unproven);
                }
                _ => {}
            }
        }
        // A record that no Issue under work here answers for may be another
        // host's to judge. What cannot be read is no reason to pass it.
        match targets.names(head.number) {
            Ok(false) => Some(ReviewCheckState::NotApplicable),
            Ok(true) => None,
            Err(error) => {
                tracing::warn!(pr = head.number, %error, "review check withheld");
                None
            }
        }
    };
    open.heads
        .iter()
        .filter_map(|head| {
            let state = match work_issue_number(&head.head_ref) {
                Some(number) => desired_review_check(
                    head.number,
                    &head.head_sha,
                    own(number).filter(|_| in_flight.contains(&number)),
                ),
                None => of_another_branch(head),
            }?;
            Some(DesiredReviewCheck {
                pr_number: head.number,
                head_sha: head.head_sha.clone(),
                state,
            })
        })
        .collect()
}

/// The GitHub side of the check, per repository.
pub(crate) trait ReviewCheckApi {
    /// The newest check of this App on `head_sha`, if this module wrote it.
    fn published(&mut self, head_sha: &str) -> Result<Option<ReviewCheckState>, String>;
    fn publish(&mut self, head_sha: &str, state: ReviewCheckState) -> Result<(), String>;
}

/// What this process last saw published, by PR.
#[derive(Debug, Default)]
pub(crate) struct ReviewCheckLedger(HashMap<u64, (String, ReviewCheckState)>);

/// Write every check that differs from what is published. Returns the number
/// of checks written. A failed read or write leaves the rest for the next scan.
pub(crate) fn reconcile_review_checks(
    desired: &[DesiredReviewCheck],
    ledger: &mut ReviewCheckLedger,
    api: &mut dyn ReviewCheckApi,
) -> usize {
    ledger
        .0
        .retain(|pr, _| desired.iter().any(|check| check.pr_number == *pr));
    let mut written = 0;
    for check in desired {
        let wanted = (check.head_sha.clone(), check.state);
        if ledger.0.get(&check.pr_number) == Some(&wanted) {
            continue;
        }
        if written == MAX_WRITES_PER_SCAN {
            break;
        }
        // A head this process has not written to may already carry the check
        // from before a restart or from another host.
        let known = ledger
            .0
            .get(&check.pr_number)
            .filter(|(sha, _)| *sha == check.head_sha)
            .map(|(_, state)| *state);
        // This process may take back its own question about the owner.
        let asked_here = known == Some(ReviewCheckState::Unproven);
        let gives_way = |published| {
            check.state.gives_way_to(published)
                && !(asked_here && published == ReviewCheckState::Unproven)
        };
        if known.is_none_or(|known| check.state.gives_way_to(known)) {
            match api.published(&check.head_sha) {
                Ok(Some(state)) if state == check.state || gives_way(state) => {
                    ledger.0.insert(check.pr_number, wanted);
                    continue;
                }
                Ok(_) => {}
                // GitHub is unreachable for every PR alike: the rest of the
                // scan budget is not spent on timeouts.
                Err(error) => {
                    tracing::warn!(pr = check.pr_number, %error, "review check readback failed");
                    break;
                }
            }
        }
        match api.publish(&check.head_sha, check.state) {
            Ok(()) => {
                tracing::info!(
                    pr = check.pr_number,
                    head_sha = %check.head_sha,
                    state = ?check.state,
                    "published the independent review check"
                );
                ledger.0.insert(check.pr_number, wanted);
                written += 1;
            }
            Err(error) => {
                tracing::warn!(pr = check.pr_number, %error, "review check publish failed");
                break;
            }
        }
    }
    written
}

/// The App identity the daemon signs with.
#[derive(Clone)]
pub(crate) struct ReviewCheckCredentials {
    pub app_id: String,
    pub private_key_pem: String,
}

/// The `acct` attribute of `security find-generic-password` output.
#[cfg(any(test, all(target_os = "macos", not(feature = "test-gh-guard"))))]
fn keychain_account(attributes: &str) -> Option<String> {
    let value = attributes
        .lines()
        .find_map(|line| line.trim().strip_prefix("\"acct\"<blob>=\""))?
        .strip_suffix('"')?;
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.to_string())
}

#[cfg(any(test, all(target_os = "macos", not(feature = "test-gh-guard"))))]
fn keychain_private_key(secret: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(secret.trim())
        .ok()?;
    String::from_utf8(bytes)
        .ok()
        .filter(|pem| pem.contains("PRIVATE KEY"))
}

#[cfg(all(target_os = "macos", not(any(test, feature = "test-gh-guard"))))]
fn load_credentials() -> Option<ReviewCheckCredentials> {
    let read = |args: &[&str]| {
        let output = gwt_core::process::hidden_command("security")
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).ok())
            .flatten()
    };
    let service = REVIEW_CHECK_KEYCHAIN_SERVICE;
    Some(ReviewCheckCredentials {
        app_id: keychain_account(&read(&["find-generic-password", "-s", service])?)?,
        private_key_pem: keychain_private_key(&read(&[
            "find-generic-password",
            "-s",
            service,
            "-w",
        ])?)?,
    })
}

/// Tests never read the developer's Keychain, and other platforms have no
/// supported key store yet: no check is published there.
#[cfg(not(all(target_os = "macos", not(any(test, feature = "test-gh-guard")))))]
fn load_credentials() -> Option<ReviewCheckCredentials> {
    None
}

fn rsa_key(pem: &str) -> Result<ring::signature::RsaKeyPair, String> {
    let der = base64::engine::general_purpose::STANDARD
        .decode(
            pem.lines()
                .filter(|line| !line.starts_with("-----"))
                .collect::<String>(),
        )
        .map_err(|error| format!("App private key is not PEM: {error}"))?;
    if pem.contains("RSA PRIVATE KEY") {
        ring::signature::RsaKeyPair::from_der(&der)
    } else {
        ring::signature::RsaKeyPair::from_pkcs8(&der)
    }
    .map_err(|error| format!("App private key rejected: {error}"))
}

/// The fingerprint GitHub lists beside an App's key: the SHA-256 of its public
/// half. It tells keys apart and is not a secret.
pub(crate) fn key_fingerprint(pem: &str) -> Result<String, String> {
    fn tagged(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let content = parts.concat();
        let length = content.len().to_be_bytes();
        let used = &length[length.iter().take_while(|byte| **byte == 0).count()..];
        let mut der = vec![tag];
        if content.len() < 0x80 {
            der.push(content.len() as u8);
        } else {
            der.push(0x80 | used.len() as u8);
            der.extend_from_slice(used);
        }
        der.extend(content);
        der
    }
    /// `rsaEncryption` without parameters, as an AlgorithmIdentifier's content.
    const RSA: &[u8] = &[
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let key = rsa_key(pem)?;
    let public = tagged(
        0x30,
        &[
            &tagged(0x30, &[RSA]),
            &tagged(0x03, &[&[0], key.public().as_ref()]),
        ],
    );
    let digest = ring::digest::digest(&ring::digest::SHA256, &public);
    Ok(format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    ))
}

/// The RS256 JWT a GitHub App authenticates with.
pub(crate) fn app_jwt(
    credentials: &ReviewCheckCredentials,
    now_secs: u64,
) -> Result<String, String> {
    let key = rsa_key(&credentials.private_key_pem)?;
    let encode = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    // GitHub allows ten minutes; the start is backdated for clock drift.
    let claims = serde_json::json!({
        "iat": now_secs.saturating_sub(60),
        "exp": now_secs + 9 * 60,
        "iss": credentials.app_id,
    });
    let signed = format!(
        "{}.{}",
        encode(br#"{"alg":"RS256","typ":"JWT"}"#),
        encode(claims.to_string().as_bytes())
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|error| format!("App JWT signing failed: {error}"))?;
    Ok(format!("{signed}.{}", encode(&signature)))
}

/// [`ReviewCheckApi`] over the GitHub REST API as the App installation.
pub(crate) struct GitHubReviewChecks {
    api_base: String,
    repository: String,
    credentials: ReviewCheckCredentials,
    client: reqwest::blocking::Client,
    token: Option<(String, Instant)>,
}

impl GitHubReviewChecks {
    pub(crate) fn new(
        api_base: &str,
        repository: &str,
        credentials: ReviewCheckCredentials,
    ) -> Result<Self, String> {
        Ok(Self {
            api_base: api_base.trim_end_matches('/').to_string(),
            repository: repository.to_string(),
            credentials,
            client: reqwest::blocking::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .user_agent("gwt-review-check")
                .build()
                .map_err(|error| error.to_string())?,
            token: None,
        })
    }

    fn send(
        &self,
        request: reqwest::blocking::RequestBuilder,
        bearer: &str,
    ) -> Result<serde_json::Value, String> {
        let response = request
            .bearer_auth(bearer)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("GitHub answered {status}: {}", body.trim()));
        }
        serde_json::from_str(&body).map_err(|error| format!("GitHub answer invalid: {error}"))
    }

    /// An installation token limited to check writes on this repository.
    fn token(&mut self) -> Result<String, String> {
        if let Some((token, minted)) = &self.token {
            if minted.elapsed() < TOKEN_LIFETIME {
                return Ok(token.clone());
            }
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_secs();
        let jwt = app_jwt(&self.credentials, now)?;
        let installation = self.send(
            self.client.get(format!(
                "{}/repos/{}/installation",
                self.api_base, self.repository
            )),
            &jwt,
        )?;
        let installation = installation["id"]
            .as_u64()
            .ok_or("the App is not installed on this repository")?;
        let repository = self.repository.rsplit('/').next().unwrap_or_default();
        let grant = self.send(
            self.client
                .post(format!(
                    "{}/app/installations/{installation}/access_tokens",
                    self.api_base
                ))
                .json(&serde_json::json!({
                    "repositories": [repository],
                    "permissions": { "checks": "write" },
                })),
            &jwt,
        )?;
        let token = grant["token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or("GitHub returned no installation token")?
            .to_string();
        self.token = Some((token.clone(), Instant::now()));
        Ok(token)
    }
}

impl ReviewCheckApi for GitHubReviewChecks {
    fn published(&mut self, head_sha: &str) -> Result<Option<ReviewCheckState>, String> {
        let token = self.token()?;
        let runs = self.send(
            self.client
                .get(format!(
                    "{}/repos/{}/commits/{head_sha}/check-runs",
                    self.api_base, self.repository
                ))
                .query(&[
                    ("check_name", REVIEW_CHECK_NAME),
                    ("app_id", self.credentials.app_id.as_str()),
                    ("filter", "latest"),
                ]),
            &token,
        )?;
        Ok(runs["check_runs"]
            .as_array()
            .and_then(|runs| runs.iter().max_by_key(|run| run["id"].as_u64()))
            .and_then(ReviewCheckState::from_check_run))
    }

    fn publish(&mut self, head_sha: &str, state: ReviewCheckState) -> Result<(), String> {
        let token = self.token()?;
        self.send(
            self.client
                .post(format!(
                    "{}/repos/{}/check-runs",
                    self.api_base, self.repository
                ))
                .json(&state.request_body(head_sha)),
            &token,
        )
        .map(|_| ())
    }
}

static CREDENTIALS_MISSING_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

/// Held while GitHub is asked, so there is one for each repository.
static PUBLISHERS: PerKey<String, Option<(ReviewCheckLedger, GitHubReviewChecks)>> =
    PerKey::new(64);

/// Publish the review check of every open PR. Runs in the daemon's scan and
/// never fails it: a host without the App credentials publishes nothing.
pub(crate) fn publish_review_checks(
    monitor: &crate::SchedulerState,
    repository: &str,
    repo_path: &Path,
    inventory: Option<&gwt_git::pr_status::OpenPrInventory>,
) {
    let publisher = PUBLISHERS.of(&repository.to_string());
    let mut publisher = publisher
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if publisher.is_none() {
        let missing_since = || {
            CREDENTIALS_MISSING_SINCE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        if missing_since().is_some_and(|since| since.elapsed() < CREDENTIAL_RETRY) {
            return;
        }
        let Some(credentials) = load_credentials() else {
            *missing_since() = Some(Instant::now());
            return;
        };
        match GitHubReviewChecks::new(GITHUB_API, repository, credentials) {
            Ok(api) => *publisher = Some((ReviewCheckLedger::default(), api)),
            Err(error) => {
                tracing::warn!(%error, "review check publisher unavailable");
                return;
            }
        }
    }
    let fetched;
    let inventory = match inventory {
        Some(inventory) => inventory,
        None => match gwt_git::pr_status::try_fetch_open_pr_inventory_for_monitor(repo_path) {
            Ok(inventory) => {
                fetched = inventory;
                &fetched
            }
            Err(error) => {
                tracing::warn!(%error, "review check skipped: open PR inventory unavailable");
                return;
            }
        },
    };
    let targets = ReviewTargets::read(repo_path, repository);
    let desired = desired_review_checks(monitor, inventory, &targets);
    if let Some((ledger, api)) = publisher.as_mut() {
        reconcile_review_checks(&desired, ledger, api);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    const PR: u64 = 7;
    const HEAD: &str = "aaa111";

    fn own(pr: Option<u64>, sha: Option<&str>, passed: Option<bool>) -> Option<OwnReview<'_>> {
        Some(OwnReview {
            pr_number: pr,
            reviewed_sha: sha,
            review_passed: passed,
        })
    }

    /// AC-3: only a PASS accepted for this PR at this head is a success.
    #[test]
    fn only_a_pass_verdict_for_the_current_head_succeeds() {
        let desired = |own| desired_review_check(PR, HEAD, own);
        assert_eq!(
            desired(own(Some(PR), Some(HEAD), Some(true))),
            Some(ReviewCheckState::Passed)
        );
        assert_eq!(
            desired(own(Some(PR), Some(HEAD), Some(false))),
            Some(ReviewCheckState::Failed)
        );
        for not_passed in [
            own(Some(PR), Some(HEAD), None),           // dispatched, no verdict
            own(None, None, None),                     // PR not bound to a review yet
            own(Some(PR), Some("old000"), Some(true)), // PASS for a previous head
            own(Some(6), Some(HEAD), Some(true)),      // PASS for another PR
        ] {
            assert_eq!(desired(not_passed), Some(ReviewCheckState::Pending));
        }
    }

    /// A PR this host does not review is published only when it is provably
    /// outside the review; otherwise the required check stays unreported.
    #[test]
    fn prs_without_an_own_review_are_classified_fail_closed() {
        use crate::scheduler_review_target::tests as fixtures;
        let monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs::default(),
        );
        let desired = |head_ref| {
            let open = fixtures::open(&[fixtures::head(PR, head_ref, &[])]);
            let targets = fixtures::targets(Vec::new(), |_| Ok(true));
            desired_review_checks(&monitor, &open, &targets)
                .first()
                .map(|check| check.state)
        };
        assert_eq!(
            desired("dependabot/cargo/serde-1.0"),
            Some(ReviewCheckState::NotApplicable)
        );
        assert_eq!(
            desired("work/issue-42x"),
            Some(ReviewCheckState::NotApplicable)
        );
        assert_eq!(desired("work/issue-42"), None, "unknown review owner");
    }

    #[test]
    fn check_bodies_never_report_success_without_a_pass() {
        let body = |state: ReviewCheckState| state.request_body(HEAD);
        assert_eq!(body(ReviewCheckState::Passed)["conclusion"], "success");
        assert_eq!(body(ReviewCheckState::Failed)["conclusion"], "failure");
        let pending = body(ReviewCheckState::Pending);
        assert_eq!(pending["status"], "in_progress");
        assert!(pending.get("conclusion").is_none());
        assert_eq!(pending["name"], REVIEW_CHECK_NAME);
        assert_eq!(pending["head_sha"], HEAD);
        let unproven = body(ReviewCheckState::Unproven);
        assert_eq!(unproven["status"], "in_progress");
        assert!(unproven.get("conclusion").is_none());
        for state in [
            ReviewCheckState::Pending,
            ReviewCheckState::Passed,
            ReviewCheckState::Failed,
            ReviewCheckState::Unproven,
            ReviewCheckState::NotApplicable,
        ] {
            let mut run = body(state);
            assert_eq!(ReviewCheckState::from_check_run(&run), Some(state));
            run["output"]["title"] = "someone else".into();
            if matches!(
                state,
                ReviewCheckState::Passed | ReviewCheckState::NotApplicable
            ) {
                assert_eq!(ReviewCheckState::from_check_run(&run), None);
            }
        }
    }

    #[derive(Default)]
    struct FakeApi {
        remote: HashMap<String, ReviewCheckState>,
        reads: usize,
        writes: Vec<(String, ReviewCheckState)>,
        fail: bool,
    }

    impl ReviewCheckApi for FakeApi {
        fn published(&mut self, head_sha: &str) -> Result<Option<ReviewCheckState>, String> {
            self.reads += 1;
            if self.fail {
                return Err("offline".into());
            }
            Ok(self.remote.get(head_sha).copied())
        }

        fn publish(&mut self, head_sha: &str, state: ReviewCheckState) -> Result<(), String> {
            if self.fail {
                return Err("offline".into());
            }
            self.remote.insert(head_sha.to_string(), state);
            self.writes.push((head_sha.to_string(), state));
            Ok(())
        }
    }

    fn check(pr_number: u64, head_sha: &str, state: ReviewCheckState) -> DesiredReviewCheck {
        DesiredReviewCheck {
            pr_number,
            head_sha: head_sha.to_string(),
            state,
        }
    }

    #[test]
    fn reconcile_writes_only_what_differs_from_the_published_check() {
        let mut ledger = ReviewCheckLedger::default();
        let mut api = FakeApi::default();
        // PR 8 already carries its check from before this process started.
        api.remote
            .insert("bbb".into(), ReviewCheckState::NotApplicable);
        let pending = [
            check(7, "aaa", ReviewCheckState::Pending),
            check(8, "bbb", ReviewCheckState::NotApplicable),
        ];
        assert_eq!(reconcile_review_checks(&pending, &mut ledger, &mut api), 1);
        assert_eq!(api.writes, [("aaa".to_string(), ReviewCheckState::Pending)]);

        // Nothing changed: no request at all.
        let reads = api.reads;
        assert_eq!(reconcile_review_checks(&pending, &mut ledger, &mut api), 0);
        assert_eq!(api.reads, reads);

        // The verdict arrives, then the head moves.
        let passed = [check(7, "aaa", ReviewCheckState::Passed)];
        assert_eq!(reconcile_review_checks(&passed, &mut ledger, &mut api), 1);
        let moved = [check(7, "ccc", ReviewCheckState::Pending)];
        assert_eq!(reconcile_review_checks(&moved, &mut ledger, &mut api), 1);
        assert_eq!(
            api.writes[1..],
            [
                ("aaa".to_string(), ReviewCheckState::Passed),
                ("ccc".to_string(), ReviewCheckState::Pending)
            ]
        );
    }

    /// A success someone else left on the head does not stand in for a verdict.
    #[test]
    fn reconcile_overwrites_a_published_success_that_is_no_longer_wanted() {
        let mut ledger = ReviewCheckLedger::default();
        let mut api = FakeApi::default();
        api.remote
            .insert("aaa".into(), ReviewCheckState::NotApplicable);
        let desired = [check(7, "aaa", ReviewCheckState::Pending)];
        assert_eq!(reconcile_review_checks(&desired, &mut ledger, &mut api), 1);
        assert_eq!(api.remote["aaa"], ReviewCheckState::Pending);
    }

    /// AC-196: what this host cannot tell never replaces what another host
    /// published, and it is not asked about again on every scan.
    #[test]
    fn a_host_that_reviews_nothing_keeps_the_check_of_the_one_that_does() {
        use ReviewCheckState::{Failed, NotApplicable, Passed, Pending, Unproven};
        for (wanted, published, kept) in [
            (NotApplicable, Some(Pending), true),
            (NotApplicable, Some(Passed), true),
            (NotApplicable, Some(Failed), true),
            (NotApplicable, Some(Unproven), true),
            (NotApplicable, None, false),
            (Unproven, Some(Pending), true),
            (Unproven, Some(Passed), true),
            (Unproven, Some(Failed), true),
            (Unproven, Some(NotApplicable), false),
            (Unproven, None, false),
            (Pending, Some(Unproven), false),
        ] {
            let mut ledger = ReviewCheckLedger::default();
            let mut api = FakeApi::default();
            api.remote
                .extend(published.map(|state| ("aaa".to_string(), state)));
            let desired = [check(9, "aaa", wanted)];
            for _ in 0..2 {
                reconcile_review_checks(&desired, &mut ledger, &mut api);
            }
            let expected = if kept { published.unwrap() } else { wanted };
            assert_eq!(api.remote["aaa"], expected, "{wanted:?} over {published:?}");
            assert_eq!(api.reads, 1, "{wanted:?} over {published:?}");
        }
        // A verdict stays after its review is over. The question of whose pull
        // request it is ends when this process no longer asks it.
        for (first, kept) in [(Passed, true), (Unproven, false)] {
            let mut ledger = ReviewCheckLedger::default();
            let mut api = FakeApi::default();
            for state in [first, NotApplicable] {
                reconcile_review_checks(&[check(9, "aaa", state)], &mut ledger, &mut api);
            }
            assert_eq!(api.remote["aaa"], if kept { first } else { NotApplicable });
        }
    }

    /// AC-196: the check of a pull request from another branch follows the
    /// same target as its review.
    #[test]
    fn the_check_follows_the_target_that_the_review_uses() {
        use crate::scheduler_review_target::tests as fixtures;
        use ReviewCheckState::{NotApplicable, Passed, Pending, Unproven};
        let fresh = || {
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::SchedulerPrefs::default(),
            );
            monitor.set_source_repository(Some(("owner", "repo")));
            monitor
        };
        let mut monitor = fresh();
        monitor.set_autonomous_phase(42, crate::AutonomousPhase::Implementing);
        let state = |monitor: &crate::SchedulerState, head: gwt_git::pr_status::OpenPrHead, records, current| {
            desired_review_checks(
                monitor,
                &fixtures::open(&[head]),
                &fixtures::targets(records, current),
            )
            .first()
            .map(|check| check.state)
        };
        let alias = || fixtures::head(9, "claude/fix", &[]);
        let claims = || fixtures::head(9, "claude/fix", &[42]);
        let recorded = || vec![fixtures::record(42, 9)];
        assert_eq!(state(&monitor, alias(), recorded(), |_| Ok(true)), Some(Pending));
        assert_eq!(state(&monitor, claims(), vec![], |_| Ok(true)), Some(Unproven));
        assert_eq!(state(&monitor, alias(), recorded(), |_| Ok(false)), Some(Unproven));
        assert_eq!(
            state(&monitor, alias(), recorded(), |_| Err(std::io::Error::other("busy"))),
            None,
            "nothing is said when the owner cannot be asked"
        );
        assert_eq!(state(&monitor, alias(), vec![], |_| Ok(true)), Some(NotApplicable));

        monitor.begin_review(42, 9, "aaa111");
        monitor.record_review_verdict(42, true);
        // The agent may be gone once its review ran.
        assert_eq!(state(&monitor, alias(), recorded(), |_| Ok(false)), Some(Passed));
        let mut moved = alias();
        moved.head_sha = "bbb222".into();
        assert_eq!(state(&monitor, moved, recorded(), |_| Ok(true)), Some(Unproven));

        // The Issue is not under work here: another host may review it.
        let idle = fresh();
        assert_eq!(state(&idle, alias(), recorded(), |_| Ok(true)), None);
        assert_eq!(state(&idle, claims(), vec![], |_| Ok(true)), Some(NotApplicable));
    }

    #[test]
    fn reconcile_retries_a_failed_write_on_the_next_scan() {
        let mut ledger = ReviewCheckLedger::default();
        let mut api = FakeApi {
            fail: true,
            ..FakeApi::default()
        };
        let desired = [check(7, "aaa", ReviewCheckState::Failed)];
        assert_eq!(reconcile_review_checks(&desired, &mut ledger, &mut api), 0);
        api.fail = false;
        assert_eq!(reconcile_review_checks(&desired, &mut ledger, &mut api), 1);
        assert_eq!(api.remote["aaa"], ReviewCheckState::Failed);
    }

    #[test]
    fn reconcile_bounds_the_writes_of_one_scan() {
        let desired: Vec<_> = (0..MAX_WRITES_PER_SCAN as u64 + 5)
            .map(|pr| check(pr, &format!("sha{pr}"), ReviewCheckState::NotApplicable))
            .collect();
        let mut ledger = ReviewCheckLedger::default();
        let mut api = FakeApi::default();
        assert_eq!(
            reconcile_review_checks(&desired, &mut ledger, &mut api),
            MAX_WRITES_PER_SCAN
        );
        assert_eq!(reconcile_review_checks(&desired, &mut ledger, &mut api), 5);
    }

    #[test]
    fn keychain_item_yields_the_app_id_and_private_key() {
        let attributes = "keychain: \"login.keychain-db\"\nattributes:\n    \"acct\"<blob>=\"123456\"\n    \"svce\"<blob>=\"gwt.review-check\"\n";
        assert_eq!(keychain_account(attributes).as_deref(), Some("123456"));
        assert_eq!(keychain_account("    \"acct\"<blob>=\"me\"\n"), None);
        assert_eq!(keychain_account("    \"acct\"<blob>=<NULL>\n"), None);

        let pem = "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n";
        let stored = base64::engine::general_purpose::STANDARD.encode(pem);
        assert_eq!(
            keychain_private_key(&format!("{stored}\n")).as_deref(),
            Some(pem)
        );
        assert_eq!(keychain_private_key("not base64 !"), None);
        assert_eq!(keychain_private_key("aGVsbG8="), None);
        assert!(
            load_credentials().is_none(),
            "tests never read the Keychain"
        );
    }

    fn test_credentials() -> ReviewCheckCredentials {
        let der = include_str!("../tests/fixtures/review_check/throwaway_rsa_pkcs1_der.b64");
        ReviewCheckCredentials {
            app_id: "123456".to_string(),
            private_key_pem: format!(
                "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n",
                der.trim()
            ),
        }
    }

    #[test]
    fn app_jwt_is_an_rs256_token_issued_by_the_app() {
        let credentials = test_credentials();
        let jwt = app_jwt(&credentials, 1_000_000).expect("sign");
        let parts: Vec<_> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let decode = |part: &str| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(part)
                .expect("base64url")
        };
        let header: serde_json::Value = serde_json::from_slice(&decode(parts[0])).unwrap();
        assert_eq!(header["alg"], "RS256");
        let claims: serde_json::Value = serde_json::from_slice(&decode(parts[1])).unwrap();
        assert_eq!(claims["iss"], "123456");
        assert_eq!(claims["iat"], 999_940);
        assert_eq!(claims["exp"], 1_000_540);

        let der = base64::engine::general_purpose::STANDARD
            .decode(
                include_str!("../tests/fixtures/review_check/throwaway_rsa_pkcs1_der.b64").trim(),
            )
            .unwrap();
        let key = ring::signature::RsaKeyPair::from_der(&der).unwrap();
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            key.public().as_ref(),
        )
        .verify(
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &decode(parts[2]),
        )
        .expect("the signature verifies against the App's public key");

        let broken = ReviewCheckCredentials {
            private_key_pem:
                "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n".to_string(),
            ..credentials
        };
        assert!(app_jwt(&broken, 1_000_000).is_err());
    }

    /// What one request carried: `(method and path, authorization header, body)`.
    type SeenRequest = (String, String, String);

    /// Serves `answers` in order and returns what was requested.
    fn serve(
        answers: Vec<(u16, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<SeenRequest>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, answer) in answers {
                let (stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream);
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let (mut authorization, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    match name.to_ascii_lowercase().as_str() {
                        "authorization" => authorization = value.trim().to_string(),
                        "content-length" => length = value.trim().parse().unwrap(),
                        _ => {}
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                seen.push((
                    request_line
                        .trim_end()
                        .trim_end_matches(" HTTP/1.1")
                        .to_string(),
                    authorization,
                    String::from_utf8(body).unwrap(),
                ));
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
            seen
        });
        (base, handle)
    }

    #[test]
    fn github_checks_are_written_as_the_app_installation() {
        let (base, server) = serve(vec![
            (200, r#"{"id":55}"#),
            (201, r#"{"token":"ghs_installation"}"#),
            (
                200,
                r#"{"check_runs":[{"id":1,"status":"completed","conclusion":"success","output":{"title":"Not subject to independent review"}},{"id":2,"status":"in_progress","conclusion":null,"output":{"title":"Waiting for the independent review"}}]}"#,
            ),
            (201, r#"{"id":3}"#),
        ]);
        let mut api =
            GitHubReviewChecks::new(&base, "akiojin/gwt", test_credentials()).expect("client");
        assert_eq!(api.published(HEAD), Ok(Some(ReviewCheckState::Pending)));
        assert_eq!(api.publish(HEAD, ReviewCheckState::Passed), Ok(()));

        let seen = server.join().expect("server");
        assert_eq!(seen[0].0, "GET /repos/akiojin/gwt/installation");
        assert!(seen[0].1.starts_with("Bearer ey"), "the App JWT");
        assert_eq!(seen[1].0, "POST /app/installations/55/access_tokens");
        let grant: serde_json::Value = serde_json::from_str(&seen[1].2).unwrap();
        assert_eq!(grant["repositories"], serde_json::json!(["gwt"]));
        assert_eq!(grant["permissions"], serde_json::json!({"checks": "write"}));
        assert_eq!(
            seen[2].0,
            "GET /repos/akiojin/gwt/commits/aaa111/check-runs?check_name=Independent+Review&app_id=123456&filter=latest"
        );
        // One installation token serves both calls.
        assert_eq!(seen[2].1, "Bearer ghs_installation");
        assert_eq!(seen[3].0, "POST /repos/akiojin/gwt/check-runs");
        assert_eq!(seen[3].1, "Bearer ghs_installation");
        let written: serde_json::Value = serde_json::from_str(&seen[3].2).unwrap();
        assert_eq!(written, ReviewCheckState::Passed.request_body(HEAD));
    }

    #[test]
    fn github_errors_are_reported_without_a_token() {
        let (base, server) = serve(vec![(404, r#"{"message":"Not Found"}"#)]);
        let mut api =
            GitHubReviewChecks::new(&base, "akiojin/gwt", test_credentials()).expect("client");
        let error = api.publish(HEAD, ReviewCheckState::Passed).unwrap_err();
        assert!(error.contains("404"), "{error}");
        server.join().expect("server");
    }
}
