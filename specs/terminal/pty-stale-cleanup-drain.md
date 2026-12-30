---
id: pty-stale-cleanup-drain
title: macOS の adopt 前 stale cleanup が未 drain の PTY output で child を reap できない
area: terminal
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 5165
supersedes_issues:
  - 5165
---

# macOS の adopt 前 stale cleanup が未 drain の PTY output で child を reap できない

> 転記注記: 原典は Issue #5165 の本文格納型 SPEC（spec=本文、plan=コメント ID 6047974572）。原典は FR を持たず、問題・機序・AC-1〜AC-8 で構成されるため、転記時に FR-001〜FR-005 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-8 を AC-001〜AC-008 へ対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。本文の tasks 成果物と配送証跡は転記対象外（案の採用経緯のみ設計節に記録）。状態注記: Issue は完了クローズ（PR #5214 で配送、必須 CI 12 件 SUCCESS、AC-7 は着地後の追加測定で最終 25 回まで完走し充足）。

## 目的と対象範囲

macOS で、adopt 前の stale cleanup が PTY child の退出を証明できず、既存テスト2件（`continue_work_launch_complete_stale_after_pty_aborts_exact_candidate`、`fresh_execution_worker_stale_completion_preserves_activated_generation`）が恒常的に FAIL して #5158 の Ready gate を塞ぐ。本仕様は、捕捉済みの PTY output を drain したうえで exact child の退出を証明できること、および証明できない場合に理由を区別して返せることを定める。対象は `crates/gwt-terminal`（pane / pty）と `crates/gwt`（session_finalizer / launch）の2クレートにまたがる。

## 対象外

- #5158（external operation lock の explicit unlock。本件の修正を PR に混ぜない）
- #5157（`prepare.rs` の壁時計 fixture）
- 検索系の `runner_deadline_expiry_maps_to_search_unavailable_and_reaps_process_tree`（closed #3506 と同型）
- fake Docker wrapper の timeout 2 件
- macOS 以外のプラットフォームの既存契約の変更

## 用語

- **stale cleanup**: adopt 前に不要となった起動候補（Prepared）を破棄する後始末
- **drain**: PTY に残っている未消費の出力を読み切ること
- **reap**: 終了した child プロセスの退出状態を回収すること
- **exact child**: cleanup の対象である当該 child そのもの（別プロセスと取り違えない）

## 振る舞い

機序（原典の記録）:

```text
crates/gwt-terminal/src/pane.rs:604-617  drain_pty_output
  macOS の slave tty session leader は output が未消費のままだと
  trying to exit（ps の ?NEs）に残り、reap できない

両 fixture の gate helper
  test harness の --nocapture が "running 1 test" を PTY へ出力する
  PreparedAgentLaunchSuccess が adopt 前で reader 未開始のまま stale cleanup に入る

crates/gwt/src/session_finalizer.rs:104-145  kill_and_reap
  出力を drain せずに 2 秒で false を返す
```

つまり「出力が残っているせいで child が exit できない」のに、「child が exit しないから失敗」と判定していた。

- stale cleanup は、捕捉済みの PTY output を drain したうえで exact child の退出を証明する。drain は終了要求後に限定し、通常 reader と競合させない。
- 退出を証明できないときは、理由を「output 未消費／child が別 PGID／child が既に消えている」の3分類で返す。
- canceled Prepared 候補は restorable のまま残らず正しく rollback され、Activated 候補は exact Stopped に落ちる。
- 同一 window ID の replacement は保持され、stale cleanup が replacement の inflight key を落とさない。
- 既存契約（#4608 の bound-silent 回収方針、#4244 の physical census 契約、SPEC-2359 FR-600／FR-601 の exact Activated reconciliation）は変更しない。drain の追加はこれらの判定入力を増やさない。

## 機能要件

- **FR-001**: adopt 前を含む stale cleanup は、捕捉済みの PTY output を drain したうえで exact child の退出を証明できなければならない（元は ID なし、転記時に付番。原典 AC-1 の規範内容）。
- **FR-002**: 退出を確認できないときは、確認できない理由を区別可能な形で返さなければならない。理由は「output 未消費／child が別 PGID／child が既に消えている」の3分類とする（元は ID なし、転記時に付番。原典 AC-1 の規範内容）。
- **FR-003**: stale cleanup は同一 ID の replacement を保持し、replacement の idempotency key（実装上は `AppRuntime::inflight_launches` のキー）を落としてはならない（元は ID なし、転記時に付番。原典 AC-4 の規範内容）。
- **FR-004**: 壁時計の待ちを増やす修正は採らない。deadline の秒数引き上げ・リトライ回数の増加・`#[ignore]`・assertion の緩和は使わない（`kill_and_reap` の 2 秒を伸ばすのは修正ではない）（元は ID なし、転記時に付番。原典 AC-5 の規範内容。#5032 AC-2／#5044 AC-2／#5158 AC-4 と同じ規則）。
- **FR-005**: drain の追加は macOS 以外のプラットフォームの既存契約を変えてはならない。Windows／Linux の reap 経路の挙動は不変とする（元は ID なし、転記時に付番。原典 AC-6 の規範内容）。

## 受け入れ基準

- **AC-001**: adopt 前の stale cleanup でも、捕捉済みの PTY output を drain したうえで exact child の退出を証明できる。退出を確認できないときは「確認できない理由」を区別可能な形で返す（output 未消費／child が別 PGID／child が既に消えている）（検証方法：terminal の未消費出力終了・診断理由を固定するテスト）。
- **AC-002**: `continue_work_launch_complete_stale_after_pty_aborts_exact_candidate` が macOS で PASS する。canceled Prepared 候補が restorable のまま残らず、正しく rollback される（検証方法：対象テストの exact 実行）。
- **AC-003**: `fresh_execution_worker_stale_completion_preserves_activated_generation` が macOS で PASS する。Activated 候補が exact Stopped に落ち、`Unknown` のまま残らない（検証方法：対象テストの exact 実行）。
- **AC-004**: 同一 ID の replacement が保持される。stale cleanup が replacement の idempotency key を落とさない（検証方法：`continuation_completion_tests.rs` の同一 window ID replacement の保持を固定するテスト）。
- **AC-005**: **壁時計の待ちを増やす修正は採らない。** `#5032` AC-2 / `#5044` AC-2 / `#5158` AC-4 と同じ規則。deadline の秒数引き上げ・リトライ回数の増加・`#[ignore]`・assertion の緩和は使わない（`kill_and_reap` の 2 秒を伸ばすのは修正ではない）（検証方法：diff で deadline／retry／ignore／assertion の変更がないことを示す）。
- **AC-006**: macOS 以外のプラットフォームの既存契約が保持される。drain の追加が Windows／Linux の reap 経路の挙動を変えない（検証方法：required CI の Windows／Linux ジョブ）。
- **AC-007**: `cargo nextest run -p gwt --all-features` を既定並列度で 20 連続実行し、上記 2 テストが 20 回すべて PASS する。修正前の再現率（本日の実測は 2/2 FAIL）も併記する（検証方法：full nextest 既定並列 20 回の実測。原典の実測では修正前は対象2テストが 2/2 FAIL、対照測定では修正前 13/20 FAIL・20/20 FAIL → 修正後はいずれも 20/20 PASS）。
- **AC-008**: `cargo clippy --workspace --all-targets --all-features -- -D warnings` と `cargo fmt --all -- --check` が PASS する（検証方法：コマンド実行）。

## 非機能要件

なし（計測条件は AC-007 が保持する）。

## 依存仕様

なし。

## 設計

- 責務配置の分岐（plan、コメント ID 6047974572）: 案 A（`gwt-terminal` 側に「reap 前に drain する」を閉じ込める）と案 B（`gwt-terminal` が drain 結果を返す小さい診断 API を公開し、`gwt` 側が判定する）。PM default ruling は「案 A から試し、理由区別が表現できないと実測で分かった時点で案 B へ切り替える」だったが、実装調査（2026-10-09）で既存 API の契約上、理由を返すには案 B の小さい診断 API が必要と判明し、案 B を採用した。
- 実装対象: `crates/gwt-terminal/src/pty.rs`（macOS の終了要求後のみ、未 reader の出力を bounded nonblocking drain。通常 reader を登録して競合回避、shared FD flags を復元、Drop 時の descriptor 解放を保持）と `crates/gwt/src/session_finalizer.rs`（既存2秒 deadline の超過時に terminal の診断 API から期限超過理由を返す）。
- 実測上の注意: macOS の PTY master は FIONREAD が未消費出力を持っていても 0 を返すため、出力診断は zero-timeout poll(POLLIN) で観測し、byte count は返さず EOF／exit proof の代用にしない。
- 検証条件の改訂経緯: PM 裁定（2026-10-08、Board e9bf95ac／0a6501c1）で full nextest の対象外 FAIL（#4740 族）は本 Issue で修正せず、必須 Linux CI を gate に先行着地させ、AC-7 の 20 回要件は着地後に充足する形へ改訂された。測定の前提は対照測定（修正前／修正後の凍結 build を交互に各20回、各試行開始時の load average を記録）に置き換えられた（PM 裁定 2026-10-09、Board 1c1fa558）。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #5165（本文格納型 SPEC）から転記。FR は原典に ID がなかったため転記時に FR-001〜FR-005 を付番し、原典 AC-1〜AC-8 を AC-001〜AC-008 へ対応づけた。
- v2 r1（2026-12-08、#8149）：原典（Issue #5165 の本文、spec 節）と箇条単位で照合し、切り詰めになっていた 2 件（AC-005・AC-007）を原典の受け入れ基準の全文へ差し替えた。追加 0 件。
