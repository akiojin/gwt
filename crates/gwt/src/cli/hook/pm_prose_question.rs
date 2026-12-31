//! A choice that the PM puts to the user in the middle of its text
//! (decision-queue FR-039).
//!
//! The PM's guidance says to register such a question, and gwt refuses the
//! provider's choice screen. A question that is simply written down reaches
//! neither. It is easy to miss in a conversation, and Home does not count it.
//!
//! Holding a turn that is over costs the user more than a missed question, so
//! only what plainly asks for one of a few answers counts, at the end of what
//! the PM said.

use std::sync::LazyLock;

use regex::Regex;

/// A question that one of a few answers settles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProseQuestion {
    pub(super) question: String,
    /// The label and what follows it. Empty when the text lists none.
    pub(super) options: Vec<(String, String)>,
}

/// More than a decision card takes.
const MAX_OPTIONS: usize = 4;
/// More than this is a report, not a choice.
const MAX_LISTED: usize = 6;

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("pattern"));
    };
}

pattern!(CODE, r"(?ms)^\s*(?:```|~~~).*?(?:^\s*(?:```|~~~)\s*$|\z)");
// What somebody else said, or what a screen shows. An option may stand in
// quotes too, so a mark stays where the words were.
pattern!(
    QUOTED,
    "`[^`\n]*`|「[^」\n]*」|『[^』\n]*』|“[^”\n]*”|\"[^\"\n]*\""
);
pattern!(
    LISTED,
    r"^\s*(?:[-*+•・]\s+)?(?:\*\*)?(?:\d{1,2}[.)．）:：]|[A-Ha-h][.)．）:：]|[①-⑨]|案\s*[A-Ha-h\d１-９]\s*[.)．）:：]?|[-*+•・]\s)\s*(.+)$"
);
// Marks inside quotes end no sentence.
pattern!(
    SENTENCE,
    "(?:`[^`\n]*`|「[^」\n]*」|『[^』\n]*』|“[^”\n]*”|\"[^\"\n]*\"|[^。！!？?])+[。！!？?]*"
);
pattern!(
    ASKS,
    r"(?:[？?]|(?:ます|です|でしょう|ましょう|ません)か[。]?)\s*(?:[)）*_]*)$"
);
pattern!(
    ASKS_TO_ANSWER,
    r"(?:教えて|選んで|お選び|決めて|お決め|答えて|お答え|返して|お返事|知らせて|お知らせ)(?:くだ|下)さい[。]?\s*$"
);
// Only what the PM itself would do next is a choice for a card. What the user
// saw, did or has is a question for a conversation, however it is worded.
macro_rules! steps {
    () => {
        "(?:進め|止め|待ち|出し|し|消し|残し|直し|取り込み|戻し|始め|入れ|分け|作り|続け|やめ|変え|急ぎ|見送り|延ばし|行き|やり|閉じ)"
    };
}
macro_rules! asked_step {
    () => {
        concat!(
            "(?:",
            steps!(),
            "(?:ますか|ましょうか)|(?:使い|選び)ましょうか)"
        )
    };
}
// Two answers named in the question itself.
pattern!(
    ONE_OF_TWO,
    concat!(
        "(?i)(?:どちら|どっち)(?:の[^、。]{1,12}?)?(?:に|で|を|から)[^、。]{0,12}?",
        asked_step!(),
        "|(?:どちら|どっち)(?:の[^、。]{1,12}?)?(?:が|で)(?:よい|いい|良い|よろしい)(?:です|でしょう)か",
        "|(?:どちら|どっち)か?(?:に|で|を|から)(?:する|進める|選ぶ|始める|お選び|選んで|決めて)",
        "|",
        asked_step!(),
        "[、,].*",
        asked_step!(),
        "|^それとも.*",
        asked_step!(),
        "|\\b(?:should|shall) (?:i|we)\\b.*\\bor\\b",
        "|\\b(?:do you want|would you (?:like|prefer)) me to\\b.*\\bor\\b",
        "|\\bwould you (?:prefer|rather)\\b.*\\bor\\b"
    )
);
// One of what is listed next to the question.
pattern!(
    ONE_OF_THE_LISTED,
    concat!(
        "(?i)(?:どれ|どの(?:案|方|やり方|選択肢|順番?|形|進め方))(?:に|で|を|から)[^、。]{0,8}?",
        asked_step!(),
        "|(?:どれ|どの(?:案|方|やり方|選択肢|順番?|形|進め方))(?:が|で)(?:よい|いい|良い|よろしい)(?:です|でしょう)か",
        "|(?:どれ|どの(?:案|方|やり方|選択肢|順番?|形|進め方))か?(?:に|で|を|から)(?:する|進める|選ぶ|始める|お選び|選んで|決めて)",
        "|から(?:1 ?つ|一つ|どれか)?(?:を)?(?:お選び|選んで)",
        "|\\bwhich (?:one|option|of these|of them|approach|way) (?:should (?:i|we)|do you (?:want|prefer)|would you)\\b",
        "|\\bwhich (?:do|would) you (?:want|prefer|like)\\b"
    )
);
// The answers follow a question that names none.
pattern!(
    WHAT_NOW,
    r"^(?:では、?|さて、?)?どう(?:し|進め)(?:ますか|ましょうか)"
);
// Yes or no to a step the PM is about to take.
pattern!(
    MAY_I,
    r"(?i)(?:て|んで|案で|方針で|内容で|形で|順番で|方法で)も?(?:よい|いい|良い|よろしい|大丈夫)(?:です|でしょう)か|^\W*(?:(?:should|shall|may) i|do you want me to) (?:go ahead|proceed|start|merge|continue|delete|remove|release|close)\b|\bis it (?:ok|okay|fine|all right) (?:to|if i) (?:go ahead|proceed|start|merge|continue|delete|remove|release|close)\b"
);
// A request to the user, what happened, or a step that only may be wanted.
pattern!(
    NO_CHOICE,
    r"(?i)(?:もらって|貰って|いただいて|頂いて|くれて|聞いて|伺って|尋ねて|質問して|確認して|教えて|見せて|送って)も?(?:よい|いい|良い|よろしい|大丈夫)|(?:まし|でし)たか|てい?(?:ます|る)か|起き|出た|出る|見え|見たい|動かな|使って|近い物|普段|ふだん|社内|毎日|今の使い方|(?:文は|問い|前|今|asked|says?)\s*[、:：,]|(?:時|場合)(?:に)?は|たら|れば|なら|\b(?:did|does|was|were)\b|shouldn't|or anything|anything else|more detail|is this enough|me to (?:explain|look|show|keep|tell)\b|\bif you\b"
);
// The PM went on to say what it did about it.
pattern!(
    SETTLED,
    r"(?i)^(?:と|→|->|です|はい|いいえ|大丈夫です|(?:yes|no|not yet|i'll|i will|merging)\b)|(?:で進め|に(?:し|答え))ます(?:。|$)|(?:答えて|にして)おきます|(?:に|を|と|て|で|も)し(?:まし)?た|選びました|決めました|決まって|試し(?:て|ました)|[^待]って(?:い)?ます(?:。|$)|[^待っ]て(?:い)?ます(?:。|$)|\bso i\b|\bi (?:chose|picked|went|did)\b|\balready\b|\bgoing ahead\b|\bit (?:was|is)\b|\bthe rule says\b"
);
// The question is on a card, and the text only speaks of it.
pattern!(
    ON_A_CARD,
    r"(?i)カード|判断待ち|\bcards?\b|decision\.register"
);

/// The choice at the end of `text` that waits for the user, if there is one.
pub(super) fn choice_in_prose(text: &str) -> Option<ProseQuestion> {
    let text = CODE.replace_all(text, "\n\n");
    let blocks = blocks(&text);
    let said: Vec<usize> = (0..blocks.len()).filter(|&at| !blocks[at].listed).collect();
    // A last line may follow the question, such as how to answer it.
    said.iter().rev().take(2).find_map(|&at| {
        let listed_at = |beside: Option<usize>| {
            let block = beside.and_then(|beside| blocks.get(beside))?;
            (block.listed && (2..=MAX_LISTED).contains(&block.lines.len())).then_some(&block.lines)
        };
        let below = listed_at(Some(at + 1));
        let options = below.or_else(|| listed_at(at.checked_sub(1)));
        let list = match (below, options) {
            (Some(_), _) => List::Below,
            (None, Some(_)) => List::Above,
            (None, None) => List::None,
        };
        let around = &blocks[at.saturating_sub(1)..];
        if around
            .iter()
            .flat_map(|block| &block.lines)
            .any(|line| ON_A_CARD.is_match(line))
        {
            return None;
        }
        let sentences: Vec<&str> = blocks[at]
            .lines
            .iter()
            .flat_map(|line| line.split_inclusive(". "))
            .flat_map(|part| SENTENCE.find_iter(part))
            .map(|sentence| sentence.as_str().trim())
            .collect();
        let asked = |sentence: &&&str| asks_to_pick(sentence, list);
        let last = sentences.iter().rposition(|sentence| asked(&sentence))?;
        // A list has at least two; one item is the answer to a "Q.".
        let after = blocks[at + 1..].iter();
        let after = after.filter(|block| !block.listed || block.lines.len() == 1);
        let mut after = after.flat_map(|block| block.lines.iter().map(String::as_str));
        if sentences[last + 1..]
            .iter()
            .any(|said| SETTLED.is_match(said))
            || after.any(|said| SETTLED.is_match(said))
        {
            return None;
        }
        // "Answer with a number" follows the question that it is about.
        let question = (0..=last)
            .rev()
            .filter(|&at| asked(&&sentences[at]))
            .find(|&at| ASKS.is_match(sentences[at]))
            .unwrap_or(last);
        // The second half alone would say nothing on a card.
        let goes_on = sentences[question].starts_with("それとも");
        let first = question - usize::from(goes_on && question > 0);
        // What is listed beside "May I?" is what it is about.
        let options = options
            .filter(|options| options.len() <= MAX_OPTIONS && !MAY_I.is_match(sentences[question]))
            .map(|options| options.iter().map(|line| option(line)).collect())
            .unwrap_or_default();
        Some(ProseQuestion {
            question: sentences[first..=question]
                .join(" ")
                .trim_matches(['*', '_', ' '])
                .to_owned(),
            options,
        })
    })
}

/// Where the list next to a question stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    None,
    Above,
    Below,
}

fn asks_to_pick(sentence: &str, list: List) -> bool {
    let bare = QUOTED.replace_all(sentence, "…");
    let bare = bare.as_ref();
    let is_question = ASKS.is_match(bare);
    if (!is_question && !ASKS_TO_ANSWER.is_match(bare)) || NO_CHOICE.is_match(bare) {
        return false;
    }
    ONE_OF_TWO.is_match(bare)
        || (list != List::None && ONE_OF_THE_LISTED.is_match(bare))
        || (list == List::Below && WHAT_NOW.is_match(bare))
        || (is_question && MAY_I.is_match(bare))
}

struct Block {
    /// Whether its lines are the items of a list, without their marks.
    listed: bool,
    lines: Vec<String>,
}

/// Paragraphs and lists, in order. What is quoted belongs to somebody else.
fn blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            // A list may have empty lines between its items.
            open &= blocks.last().is_some_and(|block| block.listed);
            continue;
        }
        if line.trim_start().starts_with(['>', '|']) {
            open = false;
            continue;
        }
        let item = LISTED.captures(line).map(|found| found[1].to_owned());
        let listed = item.is_some();
        // What is indented under an item goes on with it.
        if !listed && open && line.starts_with([' ', '\t', '\u{3000}']) {
            if let Some(block) = blocks.last_mut().filter(|block| block.listed) {
                if let Some(last) = block.lines.last_mut() {
                    last.push(' ');
                    last.push_str(line.trim());
                }
                continue;
            }
        }
        let words = item.unwrap_or_else(|| line.trim().to_owned());
        match blocks
            .last_mut()
            .filter(|block| open && block.listed == listed)
        {
            Some(block) => block.lines.push(words),
            None => blocks.push(Block {
                listed,
                lines: vec![words],
            }),
        }
        open = true;
    }
    blocks
}

/// An item's label and what it says about it.
fn option(item: &str) -> (String, String) {
    let plain = item.replace("**", "");
    let (label, effect) = ["：", ": ", " — ", " – ", " - "]
        .iter()
        .filter_map(|mark| plain.split_once(mark))
        .min_by_key(|(label, _)| label.len())
        .unwrap_or((plain.as_str(), ""));
    (label.trim().to_owned(), effect.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        let asked = choice_in_prose(text).unwrap_or_else(|| panic!("not seen: {text}"));
        asked.options.into_iter().map(|(label, _)| label).collect()
    }

    #[test]
    fn a_choice_that_waits_for_the_user_is_seen() {
        for text in [
            "PR は 2 本とも通りました。\n\n今日出すか、明日まで待つか、どちらにしますか？",
            "このまま進めますか、それとも止めますか？",
            "進めますか、待ちますか。",
            "「戻す」か「残す」のどちらかを選んでください。",
            "古い枝が 12 本あります。\n\n消してもよいですか？",
            "この内容で進めてよろしいでしょうか。",
            "この案でよいですか？",
            "Both checks passed. Should I merge it today or wait for the review?",
            "Would you prefer the short form or the long one?",
            "Everything is green.\n\nShould I go ahead?",
            "**どちらにしますか？**",
            "消してもいいですか？ 消すと戻せません。",
            "どちらにしますか？\n\n返事があるまで、何も変えません。",
            "どちらにしますか？ 返事を待っています。",
            "どちらで進めるか教えてください。",
            "どちらがよいですか？",
            "このまま進めて大丈夫ですか？",
            "Do you want me to merge it now?",
        ] {
            assert_eq!(labels(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn the_listed_answers_come_with_it() {
        let text = "直し方は 3 つあります。\n\n1. **すぐ直す**：今日の版に入る\n2. **次の版で直す**：出すのは明後日\n3. 直さない\n\nどれにしますか？ 番号で答えてください。";
        let asked = choice_in_prose(text).unwrap();
        assert_eq!(asked.question, "どれにしますか？");
        assert_eq!(
            asked.options,
            [
                ("すぐ直す".to_owned(), "今日の版に入る".to_owned()),
                ("次の版で直す".to_owned(), "出すのは明後日".to_owned()),
                ("直さない".to_owned(), String::new()),
            ]
        );
        assert_eq!(
            labels("どの案で進めますか？\n\nA. 今の形のまま\n\nB. 作り直す\n   1 週間かかります\n\n番号か記号だけで大丈夫です。"),
            ["今の形のまま", "作り直す 1 週間かかります"]
        );
        assert_eq!(
            labels("Which one do you want?\n- Ship: users get it tonight\n- Wait"),
            ["Ship", "Wait"]
        );
        assert!(labels("次の 2 本です。\n\n1. 枝 A\n2. 枝 B\n\n消してもよいですか？").is_empty());
        assert_eq!(
            labels("どうしますか？\n\n1. 今日出す\n2. 待つ"),
            ["今日出す", "待つ"]
        );
        assert_eq!(
            labels("次の 2 つから選んでください。\n\n1. 今日出す\n2. 待つ"),
            ["今日出す", "待つ"]
        );
        assert_eq!(
            choice_in_prose("今日出しましょうか？ それとも明日にしましょうか？")
                .unwrap()
                .question,
            "今日出しましょうか？ それとも明日にしましょうか？"
        );
        let many = (1..=6)
            .map(|n| format!("{n}. 案の {n}\n"))
            .collect::<String>();
        assert!(labels(&format!("{many}\nどれから始めますか？")).is_empty());
    }

    /// Holding a turn that asks nothing of the kind is the worse mistake.
    #[test]
    fn what_needs_no_card_stays_as_it_is() {
        for text in [
            "",
            "直して取り込みました。",
            // The user's own words, a name, a number, a date.
            "新しいプロジェクトの名前は何にしますか？ 例：gwt-tools",
            "名前は何にしますか？\n\n例:\n- gwt-tools\n- gwt-lab",
            "同時に動かす担当は何人にしますか？",
            "いつまでに要りますか？",
            "どんな画面にしたいですか？",
            "Which issue number do you mean?",
            "What should the new project be called?",
            "どのファイルで起きましたか？",
            "もう一度起動してもらえますか？",
            "ログを送ってもらえますか？",
            "ログを送ってもらってもいいですか？",
            "「許可」を押していただいてもよろしいでしょうか？",
            "お名前を聞いてもいいですか？",
            "1つ確認してもいいですか？ 同時に動かす担当は何人にしますか？",
            "担当は 3 人ですか、5 人ですか、別の数ですか？ 数で答えてください。",
            "いつ出しますか？ 今日ですか、明日ですか、日付で教えてください。",
            "名前は「gwt」でよいですか、それとも別の名前がありますか？",
            // What only the user saw.
            "それは Mac と Windows のどちらで起きましたか？",
            "どちらの画面で止まりましたか？ 分かる範囲で教えてください。",
            "エラーが出たのは起動の時ですか、それとも終了の時ですか？",
            "前と同じですか、それとも変わりましたか？",
            "まだ動いていますか、止まっていますか？",
            "これで合っていますか、違いますか？",
            "見えている画面はどれですか？\n\n1. 赤い帯\n2. 何も出ない",
            "どのやり方で再現しましたか？\n\n1. 再起動\n2. 更新",
            "直した所です。\n\n1. 起動\n2. 終了\n\n動かなかった所を番号で教えてください。",
            "使っている PC を次から選んでください。\n\n- Mac\n- Windows",
            "見たい物を番号で教えてください。\n\n1. 起動\n2. 終了",
            "普段は Mac と Windows のどちらを使いますか？",
            "データは毎日消しますか、それとも残しますか？",
            "Do you prefer dark mode or light mode in your editor?",
            "Do you want me to explain how it works or where it is?",
            "Which one of these did you see on your screen?\n\n- a red bar\n- nothing",
            // Nothing to pick.
            "どちらかが遅ければ教えてください。",
            "起動しない時は、どちらの PC で起きたか教えてください。",
            "直した所です。\n\n1. 起動\n2. 終了\n\n詳しく知りたい物があれば、番号で教えてください。",
            "直した所です。\n\n1. 起動\n2. 終了\n\nどれか気になる物はありますか？",
            "今の担当です。\n\n- #12\n- #13\n\nどれかを急ぎにしたい時は教えてください。",
            "Done. Would you like me to explain any part, or anything else?",
            "Do you want a summary or more detail on any of them?",
            "Would you like more detail or is this enough?",
            "3 つ直しました。\n\n1. 起動\n2. 終了\n3. 再開\n\nほかに気になる所はありますか？",
            "1. 起動を直した\n2. 終了を直した\n\n次はどうしますか？",
            "Fixed both.\n\n- start\n- stop\n\nIs there anything else?",
            "どちらでも動きます。",
            "どちらも直っていますか、という問いには「はい」です。",
            "どれを選んでも同じ結果になりました。",
            "設定の手順です。\n\n1. 設定を開く\n2. モデルを選ぶ\n\n最後に保存を選んでください。",
            // Someone else's words, code, or a screen's.
            "画面に「どちらにしますか？」と出ます。",
            "> どちらにしますか？\n\nこの問いには答えました。",
            "```\nどちらにしますか？\n```\n\nこの文を足しました。",
            "ボタンの文は `Should I merge or wait?` です。",
            "消していいですか？ と聞く画面を外しました。",
            // Asked and settled in the same answer.
            "どちらにしますか、と迷いましたが、速い方にしました。",
            "どちらにするか？\n\n速さで選びました。",
            "どちらにしますか？ 決まっていたので、速い方にしました。",
            "Should I merge or wait? The rule says merge, so I did.",
            "Should I or shouldn't I? Kidding, already merged.",
            "原因は記録の読み直しでしょうか、それとも画面の描き直しでしょうか。今、担当が測っています。",
            "なぜ遅いのでしょうか？ 同じ記録を 2 度読んでいたためです。",
            "閉じてもいいですか？ → はい。",
            "**閉じてもいいですか？**\n\nはい。続きから始まります。",
            "閉じてもいいですか？\n\nいいえ、終わるまで開けておいてください。",
            "どちらで進めますか？ A で進めます。",
            "Q. 途中で閉じてもいいですか？\nA. はい。続きから始まります。",
            "Can I close the window while it runs? Yes.",
            "Should I start again? No, it reconnects by itself.",
            "Should I merge or wait? Merging, since every check is green.",
            // The words of a screen, without quotes.
            "文は、消してもよいですか？ です。",
            "| 確認 | 消してもよいですか？ |",
            "#12 の問い: 消してよいですか？ 私が答えておきます。",
            // It is on a card already.
            "今日出すか待つか、判断カードを出しました。どちらにしますか？",
            "I registered a card on Home: should I merge or wait?",
            "判断カードを出しました。\n\nどちらにしますか？",
        ] {
            assert_eq!(choice_in_prose(text), None, "{text}");
        }
    }
}
