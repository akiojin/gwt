//! What gwt does about boosts while it is open: end the one that is over, and
//! start the one the person agreed to (the boost specification, FR-005,
//! FR-006 and FR-009).
//!
//! Nothing here asks for a boost. While none runs and no card waits, a round
//! reads one small file.

use std::path::{Path, PathBuf};

use gwt_core::{
    boost::{
        boost_record_path, Boost, BoostAnswer, BoostCheck, BoostOffer, BoostReading, BoostRecord,
    },
    project_execution_policy::project_key,
    timestamp::UtcTimestamp,
    usage::ProviderUsage,
};

use crate::{
    boost_account::{may_boost, NotForBoost},
    execution_environments::load_for_work_of_project,
};

/// What the person has not heard yet. Each comes once.
#[derive(Debug, Clone, PartialEq)]
pub enum BoostNews {
    Ended(Box<Boost>),
    Started(Box<Boost>),
    /// They agreed, and it could not start. In plain words.
    Refused {
        project_key: String,
        why: String,
    },
}

/// One round for the projects at `roots`, which this gwt has open.
pub fn round(roots: &[PathBuf]) -> Vec<BoostNews> {
    let rows = crate::usage_reading::accounts();
    let now = UtcTimestamp::now();
    round_at(&boost_record_path(), roots, &rows, now, |root, offer| {
        let store = load_for_work_of_project(root).map_err(|_| {
            BoostCheck::Unread("gwt cannot read the accounts of this project".into())
        })?;
        may_boost(&store, &offer.account, &rows, now).map_err(|why| match why {
            NotForBoost::NotRead => BoostCheck::Unread(why.text().into()),
            _ => BoostCheck::No(why.text().into()),
        })
    })
}

/// The first round after an end reports it, before anything new starts.
fn round_at(
    path: &Path,
    roots: &[PathBuf],
    rows: &[ProviderUsage],
    now: UtcTimestamp,
    check: impl Fn(&Path, &BoostOffer) -> Result<BoostReading, BoostCheck>,
) -> Vec<BoostNews> {
    let mut news = Vec::new();
    let record = BoostRecord::read(path);
    if let Some(boost) = record.running() {
        let reading = reading_of(rows, boost);
        match BoostRecord::settle(path, now, reading.as_ref()) {
            Ok(ended) => news.extend(ended.map(|boost| BoostNews::Ended(Box::new(boost)))),
            Err(error) => tracing::warn!(%error, "the boost could not be looked at"),
        }
    }
    let Some(waiting) = record.offered() else {
        return news;
    };
    // A project may be open twice; its card is one.
    let Some((root, key)) = roots
        .iter()
        .map(|root| (root, project_key(root)))
        .find(|(_, key)| *key == waiting.offer.project_key)
    else {
        return news;
    };
    match BoostRecord::take_answer(path, root, &key, now, |offer| check(root, offer)) {
        Ok(BoostAnswer::Started(boost)) => news.push(BoostNews::Started(boost)),
        Ok(BoostAnswer::Refused(why)) => news.push(BoostNews::Refused {
            project_key: key,
            why,
        }),
        Ok(BoostAnswer::None | BoostAnswer::Waiting | BoostAnswer::Declined(_)) => {}
        Err(error) => tracing::warn!(%error, "the answer about a boost could not be read"),
    }
    news
}

/// Where the account of `boost` stands, whoever is signed in there now.
fn reading_of(rows: &[ProviderUsage], boost: &Boost) -> Option<BoostReading> {
    rows.iter()
        .find(|row| row.provider == boost.provider && row.pool_account() == boost.account)
        .and_then(BoostReading::of)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::{
        boost::{BoostEnd, BoostReason, BoostScope},
        decision_queue::{self, AnsweredBy},
        test_support::ScopedGwtHome,
        usage::{UsageProvider, UsageState, UsageWindow, WindowKind},
    };

    const HOUR: i64 = 3600;

    fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_790_000_000 + secs, 0).unwrap()
    }

    fn row(at: i64, percent: f32) -> ProviderUsage {
        let mut row = ProviderUsage::degraded(UsageProvider::Codex, UsageState::Ok);
        row.fetched_at = Some(t(at));
        row.account_id = Some("fingerprint-a".into());
        row.windows = vec![UsageWindow::new(
            WindowKind::Weekly,
            percent,
            Some(t(20 * HOUR)),
        )];
        row
    }

    struct Desk {
        _home: ScopedGwtHome,
        temp: tempfile::TempDir,
    }

    impl Desk {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = ScopedGwtHome::set(temp.path().join("home"));
            for name in ["shop", "blog"] {
                std::fs::create_dir_all(temp.path().join(name)).unwrap();
            }
            Self { _home: home, temp }
        }

        fn root(&self, name: &str) -> PathBuf {
            self.temp.path().join(name)
        }

        fn path(&self) -> PathBuf {
            self.temp.path().join("boost.json")
        }

        /// A card of `name` that the person said yes to.
        fn agreed(&self, name: &str) {
            self.agreed_at(&self.path(), name, t(0));
        }

        fn agreed_at(&self, path: &Path, name: &str, now: UtcTimestamp) {
            let root = self.root(name);
            let offer = BoostOffer {
                project_key: project_key(&root),
                project: name.into(),
                reason: BoostReason::Spare,
                scope: BoostScope::Queue,
                provider: UsageProvider::Codex,
                account: "codex".into(),
                account_name: "Codex".into(),
                identity: "fingerprint-a".into(),
                hours: 3,
                budget_percent: 15.0,
                spare_percent: Some(40.0),
                week_resets_at: UtcTimestamp::from_timestamp(now.timestamp() + 20 * HOUR, 0)
                    .unwrap(),
                waiting: 2,
            };
            let card = BoostRecord::offer(path, &root, offer, now).unwrap();
            decision_queue::answer(
                &root,
                &card.decision_id,
                "Boost for 3 hours",
                AnsweredBy::User,
            )
            .unwrap();
        }

        fn round(&self, roots: &[&str], at: i64, percent: f32) -> Vec<BoostNews> {
            let roots: Vec<_> = roots.iter().map(|name| self.root(name)).collect();
            let rows = [row(at, percent)];
            round_at(&self.path(), &roots, &rows, t(at), |_, _| {
                BoostReading::of(&rows[0]).ok_or_else(|| BoostCheck::No(String::new()))
            })
        }
    }

    #[test]
    fn a_yes_starts_once_and_its_end_is_told_once() {
        let desk = Desk::new();
        desk.agreed("shop");
        // The project of the card is not open here: another gwt has it.
        assert_eq!(desk.round(&["blog"], 60, 20.0), []);
        let news = desk.round(&["blog", "shop", "shop"], 60, 20.0);
        let [BoostNews::Started(boost)] = &news[..] else {
            panic!("{news:?}");
        };
        assert_eq!(boost.project_key, project_key(&desk.root("shop")));
        assert_eq!(desk.round(&["shop"], HOUR, 30.0), []);
        // The project may be closed by then.
        let news = desk.round(&[], HOUR + 60, 35.0);
        let [BoostNews::Ended(boost)] = &news[..] else {
            panic!("{news:?}");
        };
        let ended = boost.ended.as_ref().unwrap();
        assert_eq!(
            (ended.why, ended.used_percent),
            (BoostEnd::Budget, Some(15.0))
        );
        assert_eq!(desk.round(&["shop"], HOUR + 120, 36.0), []);
    }

    #[test]
    fn a_yes_that_cannot_start_is_told_in_words() {
        let desk = Desk::new();
        desk.agreed("shop");
        let news = round_at(&desk.path(), &[desk.root("shop")], &[], t(60), |_, _| {
            Err(BoostCheck::No(
                "This account goes on with paid use at its limit".into(),
            ))
        });
        let [BoostNews::Refused { why, .. }] = &news[..] else {
            panic!("{news:?}");
        };
        assert!(why.contains("paid use"), "{why}");
        assert!(BoostRecord::read(&desk.path()).running().is_none());
        assert_eq!(desk.round(&["shop"], 120, 20.0), []);
    }

    /// The whole way with this computer's own files, which know no account.
    #[test]
    fn an_account_the_project_does_not_have_starts_nothing() {
        let desk = Desk::new();
        desk.agreed_at(&boost_record_path(), "shop", UtcTimestamp::now());
        let news = round(&[desk.root("shop")]);
        let [BoostNews::Refused { why, .. }] = &news[..] else {
            panic!("{news:?}");
        };
        assert!(why.contains("does not use this account"), "{why}");
        assert!(BoostRecord::read(&boost_record_path()).running().is_none());
    }
}
