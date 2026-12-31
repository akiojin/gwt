//! Which notices reach this computer as desktop notifications, persisted under
//! `[notifications]` in `~/.gwt/config.toml` (notification-toast-center FR-031).
//!
//! Read at each delivery, so an edit takes effect on the next notice. The
//! history inside gwt records every notice regardless of these settings.

use serde::{Deserialize, Serialize};

const MINUTES_PER_DAY: u32 = 24 * 60;

/// `[notifications]` settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    /// Notices that wait for the user's answer.
    pub decision: bool,
    /// Reports that work finished.
    pub report: bool,
    /// Everything else, including agents that failed or were interrupted.
    pub info: bool,
    /// Play a sound with a notice that waits for an answer.
    pub sound: bool,
    pub quiet_hours: QuietHours,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            decision: true,
            report: true,
            info: true,
            sound: true,
            quiet_hours: QuietHours::default(),
        }
    }
}

/// A daily span, in this computer's local time, without desktop notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuietHours {
    pub enabled: bool,
    /// `HH:MM`, inclusive.
    pub start: String,
    /// `HH:MM`, exclusive. An end before the start is on the next day.
    pub end: String,
    /// Whether a question that waits for the user is held back as well. Work
    /// stands until it is answered, so it gets through unless they say so.
    pub decisions: bool,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start: "22:00".into(),
            end: "07:00".into(),
            decisions: false,
        }
    }
}

fn minutes_of(time: &str) -> Option<u32> {
    let (hours, minutes) = time.split_once(':')?;
    let digits = |part: &str| {
        (part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    let (hours, minutes) = (digits(hours)?, digits(minutes)?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

impl QuietHours {
    /// The span in minutes of the day, or why it is not one.
    pub fn span(&self) -> Result<(u32, u32), &'static str> {
        let start = minutes_of(&self.start).ok_or("The start must be a time such as 22:00.")?;
        let end = minutes_of(&self.end).ok_or("The end must be a time such as 07:00.")?;
        if start == end {
            return Err("The start and the end must differ.");
        }
        Ok((start, end))
    }

    /// Whether `minute` of the local day is inside the span. A span that
    /// cannot be read never hides a notice.
    pub fn contains(&self, minute: u32) -> bool {
        let Ok((start, end)) = self.span() else {
            return false;
        };
        let minute = minute % MINUTES_PER_DAY;
        self.enabled
            && if start < end {
                (start..end).contains(&minute)
            } else {
                minute >= start || minute < end
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet(start: &str, end: &str) -> QuietHours {
        QuietHours {
            enabled: true,
            start: start.into(),
            end: end.into(),
            decisions: false,
        }
    }

    #[test]
    fn quiet_hours_cover_a_span_within_a_day_and_across_midnight() {
        let day = quiet("12:00", "13:30");
        assert!(day.contains(12 * 60) && day.contains(13 * 60 + 29));
        assert!(!day.contains(13 * 60 + 30) && !day.contains(11 * 60 + 59));
        let night = quiet("22:00", "07:00");
        assert!(night.contains(22 * 60) && night.contains(0) && night.contains(6 * 60 + 59));
        assert!(!night.contains(7 * 60) && !night.contains(21 * 60 + 59));
        assert!(!QuietHours::default().contains(23 * 60), "off by default");
    }

    #[test]
    fn an_unreadable_span_is_refused_and_hides_nothing() {
        for (start, end) in [
            ("24:00", "07:00"),
            ("9:00", "10:00"),
            ("+1:00", "07:00"),
            ("22:00", "07:60"),
            ("", ""),
            ("08:00", "08:00"),
        ] {
            let hours = quiet(start, end);
            assert!(hours.span().is_err(), "{start}-{end}");
            assert!((0..MINUTES_PER_DAY).all(|minute| !hours.contains(minute)));
        }
    }

    #[test]
    fn a_missing_or_partial_section_keeps_every_notice_on() {
        let settings: crate::Settings = toml::from_str("").unwrap();
        assert_eq!(settings.notifications, NotificationsConfig::default());
        let settings: crate::Settings = toml::from_str(
            "[notifications]\nreport = false\n[notifications.quiet_hours]\nenabled = true\n",
        )
        .unwrap();
        assert!(settings.notifications.decision && !settings.notifications.report);
        assert!(settings.notifications.quiet_hours.contains(23 * 60));
    }
}
