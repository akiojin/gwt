---
id: auto-feedback-structured-reporting
title: 自動設定の gwt-feedback を非対話かつ機密を含まない構造化起票にする
area: core
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 6576
supersedes_issues:
  - 6576
---

# 自動設定の gwt-feedback を非対話かつ機密を含まない構造化起票にする

> 転記注記: 原典は Issue #6576 のコメント格納型 SPEC（spec=コメント ID 6550709244）。原典の FR-001〜FR-010 と AC-1〜AC-7 をそのまま対応づけた（原典のチェック欄は持ち越さない。原典では AC-2〜AC-6 がチェック済み、AC-1／AC-7 は未達）。状態注記: Issue は OPEN のまま。残境界は、実 credential-backed Auto Sent、実 GitHub POST 後 kill の実証、gh-only／native reader の採用、create-suspended→Job 割当前 hard-kill の orphan／retained-env risk の採用判断で、これらは PM が同 owner の次の有限 Goal と許可された実証経路を確定するまで hold を維持する。原典コメントの大部分は配送・CI・待機の精算記録であり、本ファイルには確定した契約のみを転記する。

## 目的と対象範囲

ユーザーは自動設定時に Windows の専用確認ダイアログも表示せず起票すること、および機密情報を記載しないことを明示し、安全な構造化送信案の提示後にも同じ指示を再表明した。この指示を実装権限とし、追加確認待ちにはしない。現行は repository-local origin により実 gwt リポジトリ以外の同意を要求し、macOS/Linux/Windows の native consent を持つが、自動設定は同意判定に使われていない。既知パターンの mask だけでは任意の未知 secret を自由文から完全に除去できないため、自動送信は自由文を受け取らない専用公開型へ限定する。Issue #6574 で登録した提案を本 SPEC へ移管し、実装 owner は本 SPEC だけとする。Issue #4810 は既存 feedback 経路の reference-only baseline であり、その Manual 実運用証拠・未完 AC14/15/17 を本件で完了扱いにしない。

## 対象外

- 任意原文や raw log の無確認公開、一般の approval gate 無効化、秘密の自動収集
- デバッグ／開発者計測モードと、既存の Improvement Inbox や Stop 判定の再実装
- PM による production 編集、手動 PASS、検証・レビュー・merge gate の迂回
- 新 credential 取得・OS credential API・login/refresh・公開 dummy Issue・endpoint override（既採用範囲外として実行しない）

## 用語

- **信頼された Auto 判定**: Settings > Autonomous で選択する既存の自動運用設定（canonical prefs.autonomous_mode）。Max active の Auto 容量計算とは別。実アプリと認可済み control の正本から取得する。agent JSON 引数・環境変数・報告元リポジトリの設定を送信権限にしない（読み替え、2026-12-25：「Settings > Autonomous」は、プロジェクトの設定の「自動で進める」と読む。置き場所は specs/core/settings-and-profiles.md FR-033。設定の値は変わらない）
- **SafeAutoReport**: 任意文字列を持たず、固定 schema/template、既知操作・エラー分類 enum、信頼した package の数値 semver、OS family/architecture だけから作る公開用構造
- **Manual 経路**: 非 Auto・不明な設定での既存同意経路と、元仕様で認めた実 gwt リポジトリの扱い
- **Uncertain**: 起票の成否が確定しない状態。成功を仮定せず、自動再送もしない

## 振る舞い

### US-1: 自動設定で作業を中断せず報告する (P1)

利用者として、自動設定時は Windows を含む全 OS で確認操作なしに安全な不具合報告を作成したい。

1. 信頼した Auto 状態で feedback を受け付けたとき、同意・preview・認証・失敗 fallback の dialog や browser、Windows worker console を開かず、元作業を待たせず送信する。
2. desktop 不在・認証不足・設定読取不能・network 失敗時も、対話へ fallback せず静的な状態と receipt を残す。設定不明は Auto に昇格しない。

### US-2: 機密が自動公開されない (P0)

利用者として、報告入力に機密が含まれても自動起票先やログへ流出させたくない。

1. title/body/refusal/reproduction/workaround/label 等へ既知・未知形式の秘密、パス、URL、source を混ぜても、Auto 公開 payload・Auto durable snapshot・診断 log の内容が変化しない。
2. 信頼した数値 semver／既知 enum だけを採用し、任意 version suffix、未知値、agent 数・project metadata を公開しない。

### US-3: 既存の報告状態を壊さない (P1)

利用者として、Manual 同意・重複防止・再送制約・安全な結果表示を維持したい。

1. 非 Auto の既存同意、固定宛先、既存の receipt 状態を回帰検証する。利用者が選択済みの Auto は追加の feedback 同意なしで本 safe 経路を使い、Manual／不明な設定を Auto へ書き換えない。
2. 並行要求・retry・policy 変更でも同一 safe snapshot と dedupe を保ち、Uncertain を自動再送しない。

### Edge Cases

- エージェントが Auto 引数や環境変数を偽装する、報告元 origin が不明、native 設定変更と worker 実行が競合する。
- 安全な情報が不足する、任意文字列を含む version/build 値、OS/arch や operation が未知、既存 raw receipt を retry する。
- desktop/session 不在、認証 expired、network timeout、保存失敗、duplicate、成否不明、同時 worker。
- 実アプリで選択済みの Auto を正本から読み、追加の feedback 専用 opt-in や各報告の確認を要求しない。設定表示で safe 自動起票の意味を説明し、Manual／不明を Auto に移行しない。説明の文と置く場所は [[bug-report-sheet]] の FR-014 と FR-015 に従う。

## 機能要件

- **FR-001**: 正本の利用者設定に基づき Auto／非 Auto／不明を分類する。既存の利用者選択済み Auto では追加確認なしに本 safe 経路を使う。agent 制御の入力で Auto に昇格させず、保存済み Manual／不明を Auto へ書き換えない。
- **FR-002**: Auto は全 OS で同意・preview・認証・エラー fallback の modal/browser/console を起動せず、元作業に対して detached かつ非 blocking で実行する。
- **FR-003**: Auto 公開型は固定 template、既知 operation/error enum、信頼した app/gwtd の数値 semver、OS family/architecture だけを許す。数値境界を定め、任意 suffix 等は固定 unknown へ縮退する。
- **FR-004**: Auto の任意 title/body/labels／原文／再現手順／回避策／raw log／env／credential／URL／path／source／元 receipt 添付を禁止する。project hash、repo/branch/Issue/PR/commit 識別子、報告元言語／framework、agent 数等もキーごと除外する。
- **FR-005**: 正規化前の raw 入力を Auto の durable 保存・公開 snapshot・log・network に流さない。例外や拒否の diagnostics も静的な分類のみとする。regex mask を安全性の唯一の根拠にしない。
- **FR-006**: 安全な情報不足時は最小 safe payload か送信保留とし、非 modal の receipt/status で説明する。認証不足時の browser/device-code 等の対話 fallback を禁止する。
- **FR-007**: 送信直前にも正本 policy を評価し、Auto 権限の失効／変更と同時 worker を安全に扱う。既存 raw receipt をそのまま Auto 送信せず、安全な snapshot からのみ送信する。
- **FR-008**: 固定宛先 akiojin/gwt、dedupe、durable receipt、同一 snapshot 送信、Uncertain の自動再送禁止を維持し、成功を偽装しない。
- **FR-009**: 非 Auto／不明 policy は既存 Manual 方針を維持する。元 Issue #4810 の報告元情報除外と未完実証を弱めない。
- **FR-010**: 独立 security review、任意秘密の noninterference 試験、Windows 実経路の無 dialog／無 console 実証、cross-platform 回帰と通常 CI/review gates を配送前に満たす。
- **FR-011**: 保留にした自動の報告は、判断待ちの問いにしない。状態と理由は受領の記録と「Report a gwt bug」の History で読める（specs/pm/decision-queue.md FR-038）。人が書いた報告と、送ってよいかを聞く Manual の問いは変えない。

## 受け入れ基準

- **AC-001**: 信頼した Auto 設定で Windows/macOS/Linux の確認・preview・認証・失敗 dialog/browser/worker console を起動せず、元作業が送信完了待ちで停止しない（未達: 実 credential-backed Auto Sent と実 GitHub POST の実証が残境界）。
- **AC-002**: SafeAutoReport の型と serializer が固定 allowlist だけを受け取り、任意文字列、秘密、ログ、環境、URL/path、source、報告元識別子、agent 数を表現・転送できない（検証方法：型と serializer の回帰）。
- **AC-003**: 既知 token に加え任意の未知 secret・未標識 code を入力へ混ぜた noninterference 試験で、公開 payload・Auto 保存 snapshot・log への流出 0 を示す（検証方法：noninterference 試験と sink 捕捉）。
- **AC-004**: native 正本以外の JSON/env/repo 偽装で Auto にならず、利用者選択済み Auto には追加 opt-in を求めず、Manual／不明を Auto へ無断移行しない。設定失効・変更・送信競合の試験を満たす（検証方法：偽装・失効・競合の回帰）。
- **AC-005**: 情報不足、desktop 不在、認証不足、保存／network 失敗でも dialog なしで状態を区別し、安全な保留／縮退となり Uncertain を自動再送しない（検証方法：失敗系の回帰）。
- **AC-006**: 非 Auto の既存同意、実 gwt リポジトリ方針、固定宛先、dedupe、同一 snapshot、失敗保存、retry 制約を回帰検証する（検証方法：Manual／同意／実 gwt 方針／固定先／dedupe／snapshot／失敗／retry の既存回帰。2026-11-08 の現 checkout Windows 実測で既回帰により確定）。
- **AC-007**: Windows の実 worker 経路の証拠、OS 別回帰、独立 security review、通常最終 HEAD の CI/review／配送証拠を残す。元 4810 の未完 AC を代理達成としない（未達: 実 worker POST と gh-only／native reader 採用の判断が残境界）。
- **AC-008**: Auto正常系では元作業が確認待ちにならず、固定allowlistのIssueが一度だけ作成される（検証方法：原典の成功基準。元は ID なし、転記時に付番）。
- **AC-009**: 任意の未標識秘密を含む入力差分がAutoの公開・永続・log sinkに影響しないことを負例とsink捕捉で示す（検証方法：原典の成功基準。元は ID なし、転記時に付番）。
- **AC-010**: Windows実経路でdialog/browser/console起動0を確認し、macOS/Linuxの相当経路を回帰検証する（検証方法：原典の成功基準。元は ID なし、転記時に付番）。
- **AC-011**: Manual/失敗/Uncertain/重複の状態が混同されず、security reviewと同一最終HEADの証拠が揃う。これは受け入れ時の条件であり、登録時点の実装・PASS宣言ではない（検証方法：原典の成功基準。元は ID なし、転記時に付番）。

## 非機能要件

なし。

## 依存仕様

なし（Issue #6574 は移管元提案で、移管後は本仕様が唯一の実装 owner。Issue #4810 は reference-only baseline、Issue #3164 は reference-only background として再 open／再実装しない）。

## 設計

- PM default ruling（override available）: 自由文を全て除外する最小構造化送信を採用する。未知 secret の mask 漏れを原理的に避けるため。利用者は後から一行の訂正で変更を依頼できる。
- PM default ruling（override available）: Auto では失敗時も非対話を保持する。詳細不足は保留／安全な最小 payload とし、確認 UI へ逆戻りしない。
- User authorization: 安全設計提示後の同一要望の再表明に基づき通常実装へ進む。過去の選択 UI は再表明で置換し、UI 回答済みとは記録しない。auto-merge は PM 既定を適用し、独立 security review と通常 gate は保持する。
- 実装の所在: `crates/gwt/src/app_runtime/mod.rs` の SetIssueMonitorAutonomousMode と canonical prefs.autonomous_mode、`crates/gwt-core/src/feedback.rs`、`crates/gwt/src/cli/feedback.rs`、`crates/gwt/src/cli/feedback_consent.rs` と OS 別 module、native 設定の正本を扱う config/app 境界。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #6576（コメント格納型 SPEC）から転記。原典 FR-001〜FR-010 と AC-1〜AC-7 をそのまま対応づけ、確定状態と残境界を明記した。
- v2 r1（2026-12-08、#8149）：原典（Issue #6576 のコメント 6550709244）と箇条単位で照合し、仕様に無かった成功基準 4 件を AC-008〜AC-011 として原文で足した。差し替え 0 件。
- v2 r2（2026-12-25）：設定表示での説明の文と置く場所を、[[bug-report-sheet]] で決めたことを書いた。
- v3 r1（2026-12-25、#7007）：意味変更。用語「信頼された Auto 判定」の設定の置き場所の名前を、いまの「自動で進める」に読み替えた。元の文面は変えていない。
- v4 r1（2026-12-31）：意味変更。保留にした自動の報告を、判断待ちの問いにしないことを足した（FR-011）。本人が決める事が無いのに、答えを求めていた。
