//! Why the server of another company does no more work for a key (the
//! tools-and-accounts specification, FR-044).
//!
//! Claude Code and Codex show the answer of such a server as an API error, in
//! words of that company. One that a wait of some seconds can clear, a busy
//! server above all, is none of these.

use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

use super::api_error::{is_quoted_mention, readable_lines, split_prefix, TAIL_LINES};
use crate::timestamp::UtcTimestamp;

/// What the key has nothing left of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyLacks {
    /// Its plan is used up until the limit resets.
    Room,
    /// No money is left on the account that pays for each use.
    Money,
    /// The plan it belongs to has ended.
    Plan,
    /// The company does not accept it.
    Validity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompanyRefusal {
    pub lacks: KeyLacks,
    /// When it said that work can go on.
    pub resets_at: Option<UtcTimestamp>,
    /// `false` where the tool hid the answer and a busy server looks the same.
    pub certain: bool,
}

/// How many lines a refusal takes on a narrow screen.
const REFUSAL_LINES: usize = 6;

/// Read the refusal that ended the last turn on `screen`. An answer of the
/// agent below it means that it went on.
pub fn on_screen(screen: &str) -> Option<CompanyRefusal> {
    let lines = readable_lines(screen);
    let tail = &lines[lines.len().saturating_sub(TAIL_LINES)..];
    let (at, codex, words) = tail.iter().enumerate().rev().find_map(|(at, line)| {
        if let Some(rest) = split_prefix(line.text) {
            return (!is_quoted_mention(line.text, rest)).then_some((at, false, rest));
        }
        let rest = line.native.then(|| line.text.strip_prefix("■ "))??;
        Some((at, true, rest))
    })?;
    let went_on = |line: &&str| ["⏺ ", "● ", "• "].iter().any(|sign| line.starts_with(sign));
    if tail[at + 1..]
        .iter()
        .map(|line| line.raw)
        .any(|raw| went_on(&raw))
    {
        return None;
    }
    let below = tail[at + 1..].iter().take(REFUSAL_LINES - 1);
    let words = std::iter::once(words)
        .chain(below.map(|line| line.text))
        .collect::<Vec<_>>()
        .join(" ");
    in_words(&words).or_else(|| {
        // Codex tells only the status once it gave up asking.
        (codex && words.contains("last status: 429")).then_some(CompanyRefusal {
            lacks: KeyLacks::Room,
            resets_at: None,
            certain: false,
        })
    })
}

/// Read the refusal in what the tool reports about its failed turn. `cause` is
/// the tool's own name for it.
pub fn in_report(cause: &str, said: &str) -> Option<CompanyRefusal> {
    in_words(said).or_else(|| {
        let lacks = match cause {
            "billing_error" => KeyLacks::Money,
            "authentication_failed" => KeyLacks::Validity,
            _ => return None,
        };
        Some(certain(lacks, None))
    })
}

fn certain(lacks: KeyLacks, resets_at: Option<UtcTimestamp>) -> CompanyRefusal {
    CompanyRefusal {
        lacks,
        resets_at,
        certain: true,
    }
}

fn in_words(words: &str) -> Option<CompanyRefusal> {
    let lower = words.to_ascii_lowercase();
    let says = |phrases: &[&str]| phrases.iter().any(|phrase| lower.contains(phrase));
    let lacks = of_zai(&lower).or_else(|| {
        if says(&[
            "insufficient balance",
            "insufficient_quota",
            "exceeded_current_quota",
            "exceeded your current quota",
        ]) {
            Some(KeyLacks::Money)
        } else if says(&[
            "usage limit reached",
            "limit exhausted",
            "limit will reset at",
        ]) {
            Some(KeyLacks::Room)
        } else if says(&["invalid api key", "incorrect api key", "status 401"]) {
            Some(KeyLacks::Validity)
        } else {
            None
        }
    })?;
    let resets_at = (lacks == KeyLacks::Room)
        .then(|| reset_in(&lower))
        .flatten();
    Some(certain(lacks, resets_at))
}

/// The numbers that Z.ai gives to its refusals (docs.z.ai, API error codes).
fn of_zai(lower: &str) -> Option<KeyLacks> {
    let bare: String = lower
        .chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\'' | '\\'))
        .collect();
    let after_name = bare.split("code:").skip(1);
    let in_brackets = bare.split('[').skip(1);
    after_name.chain(in_brackets).find_map(|rest| {
        let digits = rest.split(|ch: char| !ch.is_ascii_digit()).next()?;
        match digits.parse::<u16>().ok()? {
            1308 | 1310 | 1316..=1321 => Some(KeyLacks::Room),
            1113 => Some(KeyLacks::Money),
            1309 => Some(KeyLacks::Plan),
            1000..=1004 => Some(KeyLacks::Validity),
            _ => None,
        }
    })
}

/// "Your limit will reset at 2025-12-04 17:17:45". Z.ai writes no time zone.
/// Its servers are read as being in Singapore's: too early only means that gwt
/// asks again sooner than it had to.
fn reset_in(lower: &str) -> Option<UtcTimestamp> {
    let (_, rest) = lower.split_once("reset at ")?;
    let mut numbers = rest
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map_while(|part| part.parse::<u16>().ok());
    let mut next = || numbers.next();
    let (year, month, day) = (next()?, next()?, next()?);
    let (hour, minute, second) = (next()?, next()?, next().unwrap_or(0));
    let small = |number: u16| u8::try_from(number).ok();
    let date = Date::from_calendar_date(
        i32::from(year),
        Month::try_from(small(month)?).ok()?,
        small(day)?,
    )
    .ok()?;
    let time = Time::from_hms(small(hour)?, small(minute)?, small(second).unwrap_or(0)).ok()?;
    let zone = UtcOffset::from_hms(8, 0, 0).ok()?;
    let at = PrimitiveDateTime::new(date, time).assume_offset(zone);
    UtcTimestamp::from_unix_seconds(at.unix_timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: &str = r#"API Error: 429 {"error":{"code":"1308","message":"Usage limit reached for 5 hour. Your limit will reset at 2026-12-29 17:17:45"},"request_id":"20261229"}"#;

    #[test]
    fn a_used_up_plan_says_until_when() {
        let reset = UtcTimestamp::parse_rfc3339("2026-12-29T09:17:45Z");
        for said in [
            LIMIT,
            "API Error: Request rejected (429) · Usage limit reached for 5 hour. Your limit will reset at 2026-12-29 17:17:45",
        ] {
            let refusal = in_report("rate_limit", said).unwrap();
            assert_eq!(refusal.lacks, KeyLacks::Room, "{said}");
            assert_eq!(refusal.resets_at, reset, "{said}");
            assert!(refusal.certain);
        }
        let weekly = in_report("rate_limit", "[1310][Weekly/Monthly Limit Exhausted.]").unwrap();
        assert_eq!((weekly.lacks, weekly.resets_at), (KeyLacks::Room, None));
    }

    #[test]
    fn a_key_without_money_a_plan_or_validity_is_told_apart() {
        let lacks = |cause: &str, said: &str| in_report(cause, said).map(|refusal| refusal.lacks);
        let zai =
            |code: u16| format!(r#"API Error: 429 {{"error":{{"code":"{code}","message":"x"}}}}"#);
        assert_eq!(lacks("rate_limit", &zai(1113)), Some(KeyLacks::Money));
        assert_eq!(lacks("rate_limit", &zai(1309)), Some(KeyLacks::Plan));
        let deepseek = r#"API Error: 402 {"error":{"message":"Insufficient Balance"}}"#;
        assert_eq!(lacks("unknown", deepseek), Some(KeyLacks::Money));
        assert_eq!(lacks("billing_error", ""), Some(KeyLacks::Money));
        let refused = "Please run /login · API Error: 401 token expired or incorrect";
        assert_eq!(
            lacks("authentication_failed", refused),
            Some(KeyLacks::Validity)
        );
        // Busy servers let the same key work again in a moment.
        for busy in [zai(1302), zai(1305), "API Error: 529 Overloaded".into()] {
            assert_eq!(lacks("rate_limit", &busy), None, "{busy}");
        }
    }

    #[test]
    fn the_screen_counts_until_the_agent_goes_on() {
        let wrapped = LIMIT
            .replace("Your limit", "\n     Your limit")
            .replace("2026-12-29 17", "2026-12-29\n     17");
        let screen = format!("> go\n\n⏺ Reading it.\n  ⎿  {wrapped}\n\n✻ Baked for 3s\n\n>\n");
        let refusal = on_screen(&screen).unwrap();
        assert_eq!(refusal.lacks, KeyLacks::Room);
        assert_eq!(
            refusal.resets_at,
            UtcTimestamp::parse_rfc3339("2026-12-29T09:17:45Z")
        );
        assert_eq!(on_screen(&format!("{screen}\n⏺ Done.\n")), None);
        assert_eq!(on_screen(&format!("⏺ It said `{LIMIT}` there.")), None);

        let codex = "■ exceeded retry limit, last status: 429 Too Many Requests, request id: 1";
        assert!(!on_screen(codex).unwrap().certain);
        assert_eq!(on_screen("■ Conversation interrupted"), None);
    }
}
