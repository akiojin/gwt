//! What a prompt asks to be done with work that was asked for before: put it on
//! hold, change what it covers, or something that is not clear (managed-hooks-v2
//! FR-152, FR-153). Taking a request back is
//! [`action_obligation::withdrawal`](super::withdrawal).
//!
//! Only words are read here, and only words that can mean one thing decide
//! anything. For the rest the agent is told to ask.

use std::sync::LazyLock;

use regex::Regex;

use super::classify_prompt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserDirective {
    /// Stop for now. The request stays.
    Pause,
    /// The scope is named and changed ("narrow the scope to …").
    ScopeChange,
    /// A part is left out ("the tests are not needed").
    LeaveOut,
    /// It can mean taking back, pausing or leaving out ("stop").
    Unclear,
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("valid directive pattern")
}

/// What `prompt` says about the work so far. `None` for an ordinary request, a
/// question, and a request that is taken back in clear words.
#[must_use]
pub fn user_directive(prompt: &str) -> Option<UserDirective> {
    static PAUSE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?xi)^\W*
            (?:(?:
                ごめん(?:なさい|ね)?|すみません|
                (?:それ|これ|(?:その|この)(?:件|話|作業|依頼|指示|タスク)|作業|実装|開発|対応|修正|検証|全部)(?:は|を|も)?|
                (?:actually|ok(?:ay)?|sorry|please|let'?s|can\s+you|could\s+you)(?-u:\b)
            )[\s、,，]*)*
            (?:
                (?:(?:いったん|一旦|一度|ちょっと|少し|しばらく|とりあえず|今は|今日は|ここで)(?:は|だけ)?[\s、,，]*)+
                (?:止めて|とめて|止まって|とまって|ストップ(?:して|で)?|中断(?:して|で)?|休んで|待って(?:いて|て)?|
                   保留(?:にして|して|で)?)|
                (?:一時停止|中断|保留)(?:に?して|で)|
                pause(?:\s+(?:it|this|that|here|(?:the|this|that)\s+(?:work|task)))?|
                (?P<wait>(?:待って|まって)(?:いて|て)?|wait|hold\s+on)|
                hold\s+off(?:\s+(?:on\s+)?(?:it|this|that))?|
                put\s+(?:it|this|that)\s+on\s+hold|
                (?:stop|wait)(?:\s+(?:it|this|that|here))?\s+for\s+(?:now|a\s+(?:moment|minute|while|bit|sec(?:ond)?))
            )
            (?:おいて|ください|下さい|お願いします|(?:もらえますか|くれますか)[?？]?|ね)*
            (?:\s+(?:please|for\s+now|for\s+a\s+(?:moment|minute|while|bit|sec(?:ond)?)|a\s+(?:moment|minute|sec(?:ond)?)|thanks))*
            \s*(?:$|[。．.!！、,，;\n])",
        )
    });
    static UNCLEAR: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?xi)^\W*
            (?:(?:
                (?:それ|これ|(?:その|この)(?:件|話|作業|依頼|指示|タスク))(?:は|を|も)?|もう|
                (?:actually|ok(?:ay)?|no|please|just)(?-u:\b)
            )[\s、,，]*)*
            (?:
                (?:やめて|止めて|とめて|ストップ(?:して)?|なしで|要らない|いらない|いりません|不要(?:です)?)|
                stop(?:\s+(?:it|this|that))?|don'?t|drop\s+(?:it|that|this)|
                (?:not\s+needed|no\s+longer\s+needed)
            )
            (?:おいて|ください|下さい|お願いします|です|よ|ね)*
            (?:\s+please)?
            \s*(?:$|[。．.!！\n])\s*$",
        )
    });
    static SCOPE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?xi)
            (?:(?:^\W*|[。、\n]\s*|作業の|今回の|タスクの|依頼の|対応の|この)(?:範囲|スコープ)|受け入れ(?:基準|条件))[^。．.!！?？\n]{0,40}
            (?:広げ|狭め|せばめ|絞|しぼ|変え|変更し|減らし|増やし|足し|加え|追加し|含め|入れ|外し|除い|縮め|限定し|だけにし)
            (?:て|って|で|ないで)(?:ください|下さい|ほしい|欲しい|おいて|お願いします|ね)*
            \s*(?:$|[。．.!！、,，\n])
            |
            (?-u:\b)(?:narrow|widen|expand|reduce|shrink|limit|change|extend|cut)\s+
            (?:down\s+)?(?:the|its|this)\s+(?:scope(?:\s*(?:$|[.,!;:\n]|to(?-u:\b)))|acceptance\s+criteria)",
        )
    });
    static LEAVE_OUT: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?xi)
            [^\s。．.!！?？、,，](?:は|も|の分は|まで(?:は)?)\s*
            (?:もう|今回は|やっぱり|やはり)?[\s、]*
            (?:やめて|なしで|なしにして|含めないで|入れないで|触らないで|不要|いらない|要らない|いりません|
               (?:やら|し|作ら|入れ|直さ)なくて(?:も)?(?:いい|良い|よい|大丈夫))
            (?:おいて|ください|下さい|お願いします|です|よ|ね)*
            \s*(?:$|[。．.!！\n])
            |
            (?-u:\b)(?:leave\s+out|skip|drop|without)\s+(?:the|this|that|any)\s+[\w\s-]{2,40}(?:$|[.!\n])
            |
            (?:だけ|のみ)で(?:いい|良い|よい|お願いします)
            (?:ください|下さい|です|よ|ね)*\s*(?:$|[。．.!！\n])",
        )
    });

    let withdrawn = super::withdrawal(prompt).is_some();
    if withdrawn {
        return None;
    }
    if let Some(paused) = PAUSE.captures(prompt) {
        let rest = &prompt[paused.get(0).map_or(0, |found| found.end())..];
        if classify_prompt(rest).is_none() {
            return Some(UserDirective::Pause);
        }
        // "Wait, fix this" is an order. "Stop for a moment. Fix this instead":
        // is the work before it still wanted?
        return paused
            .name("wait")
            .is_none()
            .then_some(UserDirective::Unclear);
    }
    if UNCLEAR.is_match(prompt) {
        return Some(UserDirective::Unclear);
    }
    if SCOPE.is_match(prompt) {
        return Some(UserDirective::ScopeChange);
    }
    // With an order to do something, it is a limit on that order.
    (classify_prompt(prompt).is_none() && LEAVE_OUT.is_match(prompt))
        .then_some(UserDirective::LeaveOut)
}

/// Whether `prompt` tells a paused agent to go on. An order for new work does.
#[must_use]
pub fn goes_on(prompt: &str) -> bool {
    static GO_ON: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?xi)
            (?:続け|つづけ|再開し|再開で|進め|すすめ)(?:て|よう|ましょう|$)(?:ください|下さい|いい|良い|よい|おいて|ね|よ|\s)*(?:です|よ|ね)*\s*(?:$|[。．.!！、,，\n])|
            再開(?:お願いします|$)|
            ^\W*(?:ok(?:ay)?[\s,.]*)?(?:please\s+)?(?:you\s+can\s+)?(?:go\s+(?:on|ahead)|continue|resume|proceed|carry\s+on|keep\s+going)(?-u:\b)[^?\n]*$",
        )
    });
    user_directive(prompt).is_none()
        && (GO_ON.is_match(prompt) || classify_prompt(prompt).is_some())
}

/// What gwt itself sends into an agent. It neither pauses nor lifts a pause.
#[must_use]
pub fn sent_by_gwt(prompt: &str) -> bool {
    let start = prompt.trim_start();
    start.starts_with("[gwt]")
        || start.starts_with("GWT checkpoint request")
        || crate::pm_conversation::internal_prompt(prompt)
}

const ASK_WHICH: &str = "These words can mean three things: take the request back, pause it, or leave out a part of it. If they answer a question of yours, take them as that answer. If the conversation settles which one it is, act on that and say so in one sentence. Otherwise change nothing: ask once, with these three as the choices, and wait for the answer.";

/// What an agent at work is told. `issue` is the Issue it works on.
#[must_use]
pub fn worker_context(directive: UserDirective, issue: Option<u64>) -> String {
    match (directive, issue) {
        (UserDirective::Pause, issue) => {
            let wait = issue
                .map(|issue| format!(" If the scheduler started this task, declare `scheduler.wait` with `params.number` {issue}, the reason that you were asked to pause, and the resume condition that you are told to go on; clear it first when you are."))
                .unwrap_or_default();
            format!("You were asked to pause this work. The request stays open, and you may end your turn with it open. Start nothing new and change no more files; leave what is there as it is, and undo nothing.{wait} Then say in one or two sentences where the work stands, and end the turn. Go on only when you are told to.")
        }
        (UserDirective::Unclear, _) => ASK_WHICH.to_string(),
        (UserDirective::LeaveOut, issue) => {
            let write = issue
                .map(|issue| format!(" write it down first, with `issue.comment` on Issue #{issue}, so that the Project Manager brings the acceptance criteria in line, and"))
                .unwrap_or_default();
            format!("This may leave out a part of what was asked. If it only says how to do the work, follow it and leave this note aside. If you cannot tell what is out, ask once with the choices and wait. If a part of the result is no longer wanted,{write} leave that part out of what you make and report.")
        }
        (UserDirective::ScopeChange, Some(issue)) => format!("This changes what the work covers. If what is now in and what is out is not clear, ask once with the choices and wait. Otherwise write it down before you go on: a comment on Issue #{issue} with `issue.comment` that names what is in and what is out, so that the Project Manager brings the acceptance criteria in line. Stop work on what is out, and leave it out of the pull request."),
        (UserDirective::ScopeChange, None) => "This changes what the work covers. If what is now in and what is out is not clear, ask once with the choices and wait. Otherwise say in one sentence what is in and what is out, and leave out the rest.".to_string(),
    }
}

/// What the Project Manager is told: it decides for more than one task.
#[must_use]
pub fn pm_context(directive: UserDirective) -> String {
    match directive {
        UserDirective::Pause => "The user asks to pause. First settle what: one task, several, or the whole project. If their words and the conversation do not say, ask once with those choices, and change nothing until they answer. A pause takes nothing back: keep the Issues and what was made. For a running task that goes on soon, tell its agent to pause with `pm.message.send`; its row then carries a wait, so do not chase it. To free its place, use `scheduler.stop` with `params.wait_for_save: true`. Take a task that has not started out of the way with `scheduler.queue.demote`. Say what is paused and how to go on.".to_string(),
        UserDirective::Unclear => format!("{ASK_WHICH} Name the task you think they mean in the question."),
        UserDirective::ScopeChange | UserDirective::LeaveOut => "The user changes what a task covers, or may. If which task, or what is in and what is out, is not clear, ask once with the choices, and change nothing until they answer. Otherwise bring the acceptance criteria of its Issue in line now; gwt tells a running agent about it. What is left out is not done, so never report it as done, and ask whether it becomes a task of its own only when it still seems wanted.".to_string(),
    }
}

/// What the agent of a task is told when the user takes back what it works on.
#[must_use]
pub fn taken_back_context(issue: u64) -> String {
    format!("What you were asked for was taken back. gwt starts no review, merge or new start for Issue #{issue} until you are told to go on. Start nothing new, change no more files, and undo nothing. If they may have meant only the last thing they asked for, ask once whether the rest of the task goes on. Otherwise say in one or two sentences where the work stands, and end the turn.")
}

/// What an agent that was asked to pause is told with every later prompt.
#[must_use]
pub fn still_paused_context(since: &str) -> String {
    format!("You were asked to pause this work ({since}), and nothing here reads as the word to go on. If this message does tell you to go on, go on, and clear the wait you declared. Otherwise answer it, leave the work as it is, and end the turn.")
}

#[cfg(test)]
mod tests {
    use super::*;

    // managed-hooks-v2 FR-152.
    #[test]
    fn only_words_with_one_meaning_decide() {
        use UserDirective::{LeaveOut, Pause, ScopeChange, Unclear};
        for (prompt, expected) in [
            ("いったん止めて", Pause),
            ("ごめん、その作業は一旦ストップでお願いします。", Pause),
            ("実装はちょっと待って", Pause),
            ("待ってください", Pause),
            ("一時停止してください！", Pause),
            ("この件は保留にしておいて", Pause),
            ("今日はここで止めてもらえますか？", Pause),
            ("Pause the work please", Pause),
            ("ok, hold off for now", Pause),
            ("Stop for now. I will look at it tomorrow.", Pause),
            ("止めて", Unclear),
            ("やめて", Unclear),
            ("それはもういらない", Unclear),
            ("Stop.", Unclear),
            ("いったん止めて、テストだけ直して", Unclear),
            ("範囲を画面だけに絞って", ScopeChange),
            ("今回の範囲はログインまでに狭めてください", ScopeChange),
            ("受け入れ基準を減らして", ScopeChange),
            ("Please narrow the scope to the API", ScopeChange),
            ("英語版はやらなくていい", LeaveOut),
            ("やっぱりテストの追加はやめて", LeaveOut),
            ("画面だけでいいです", LeaveOut),
            ("Skip the Windows part.", LeaveOut),
        ] {
            assert_eq!(user_directive(prompt), Some(expected), "{prompt}");
        }
        for prompt in [
            "",
            "バグを修正して",
            // Taken back in clear words, which is settled elsewhere.
            "やっぱりやめて",
            // A question, or a report.
            "いったん止めてもいい？",
            "止めていたのはなぜ？",
            "なぜ待っていますか",
            "stop the server when the test ends",
            "wait for the CI",
            "待って、先にバグを修正して",
            "Wait, fix the login first",
            // What is to be made, not what the work covers.
            "検索の範囲を広げて",
            "expand the scope of the search",
            "ボタンは一つだけにして",
            // A limit that comes with the order itself.
            "バグを修正して。英語版はやらなくていい",
            "ありがとう",
        ] {
            assert_eq!(user_directive(prompt), None, "{prompt}");
        }
    }

    #[test]
    fn a_pause_ends_with_the_word_to_go_on() {
        for prompt in [
            "続けて",
            "作業を再開してください",
            "もう進めていいですよ",
            "go on",
            "OK, please continue",
            "バグを修正して",
        ] {
            assert!(goes_on(prompt), "{prompt}");
        }
        for prompt in [
            "どこまで進んだ？",
            "続けていたのはなぜ？",
            "まだ再開しないで",
            "should we continue?",
            "ありがとう",
            "いったん止めて",
            "やめて",
        ] {
            assert!(!goes_on(prompt), "{prompt}");
        }
    }
}
