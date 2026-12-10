---
id: review-window-launch-failure-visibility
title: レビュー窓が hook 実行前に死んだとき、起動失敗として inbox に出る
area: monitor
version: 3
revision: 1
status: current
depends_on:
  - issue-monitor-autonomous-mode
issues:
  - 4923
supersedes_issues:
  - 4923
---

# レビュー窓が hook 実行前に死んだとき、起動失敗として inbox に出る

> 転記注記: 原典は Issue #4923 の本文格納型 SPEC（spec=本文、2026-10-02 作成・2026-11-11 最終更新。plan=コメント ID 5955388274）。原典は FR を持たず、背景（Issue #4815 の AC-3 の引き継ぎ）・実測で特定済みの原因（3 点）・修正案 A/B・AC-1〜AC-5・Out of Scope・Notes で構成されるため、転記時に FR-001〜FR-003 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-5 を、原典の番号順に AC-001〜AC-005 へ対応づけた（原典のチェック欄は持ち越さない。原典では 5 件すべてチェック済み）。原典に用語の節と独立した非機能要件の節はない。本文末尾の tasks 成果物は転記対象外。状態注記: Issue は完了クローズ（PR #7061、2026-11-11 マージ）。
> 注記（コメント側の AC 候補）: コメントには、同一 Issue に対する session 再生成の inbox 記録（コメント ID 5974472212）と `pane.list` が backend の既知一覧に無い窓の行を返す phantom 行（コメント ID 5974651202）という 2 件の AC 候補が観測記録として投稿されたが、いずれも本仕様の AC には採られず、配送（PR #7061）は AC-1〜AC-5 の範囲で実施された。phantom 行の観測自体は別欠陥の記録として残る。

## 目的と対象範囲

Issue #4815 の AC-3（「hook 前に死んだ review window は、PTY ハンドオフ扱いではなく launch failure として inbox 行の `error_message` に出る」）は、本番経路では満たされていない。Issue #4815 の担当窓が `cb88e442c` 時点で実測した（Board 2026-10-02 05:39Z）。

Issue #4815 本体（AC-1 / AC-2 = SHA ごとの attempt/backoff と 3 回での停止）は別途着地する。本仕様は AC-3 だけを引き取る。親 SPEC は Issue #3200（issue-monitor-autonomous-mode）。発端は、Issue #4815 の独立 review 窓の verdict fail（Board 2026-10-02 05:39Z）。

## 対象外

- Issue #4815 の AC-1 / AC-2（SHA ごとの attempt/backoff と 3 回での停止）。PR #4916 で着地する
- 実装窓（review ではない launch）の bind 欠損（Issue #4904 / Issue #4852 の系統）
- `pane.list` と backend の既知一覧の不一致（コメントに観測記録があるが、本仕様の AC には採られていない）

## 用語

- **review dispatch**: Issue Monitor がレビュー窓を起動する配送機構。ledger と canvas は本仕様の配送でも再利用された
- **hook 前の死**: レビュー窓が起動直後、hook が 1 回も実行される前に終了すること

## 振る舞い

実測で特定済みの原因（3 点）:

```text
1  文言の入口が配信経路に繋がっていない
   review_failure_message は、渡された message が空か "PTY handoff complete" のときだけ出る。
   テストは record_launch_failed_at に直接注入しているが、GUI はこの文字列を launch_failed に
   載せない（launch_errors.rs は実 spawn error を送る）

2  Issue 番号が解決できない
   handoff 後に死んだ review window の agent_failed は Issue 番号を持たない。
   pending_launch_feedback_contexts は launch.rs:3602 で除去済み。
   review window は launch binding を持たないので launched_window_issue も解決できず、
   daemon の AgentFailed 分岐で破棄される

3  reconcile が死んだ pane を束縛しない
   reconcile は生きている review pane しか ledger に束縛しない。
   起動直後に死んだ pane は 300s の grace 後に「never appeared within 300s」として数えられ、
   row の文言は launch failure にならない
```

修正案（担当窓の提案、PM が採用）:

```text
A  daemon が unmapped な review window を、review ledger / snapshot の review_dispatch 観測から
   Issue へ解決する
B  reconcile が死んだ review pane も束縛し、hook 前の死を launch failure として書く
```

## 機能要件

- **FR-001**: daemon が、launch binding を持たない review window を、review ledger / snapshot の `review_dispatch` 観測から Issue へ解決できるようにする（元は ID なし、転記時に付番。原典の修正案 A）。
- **FR-002**: reconcile が、初回から死亡した review pane も束縛し、hook 前の死を launch failure として書き込む。通知と snapshot の両到着順で重複計上を防ぎ、生存 pane を先に束縛し、古い死亡 pane で現在の review を閉じない（元は ID なし、転記時に付番。原典の修正案 B と配送記録の確認内容）。
- **FR-003**: 上記の経路が**本番の配信経路**で成立する。テストが `record_launch_failed_at` へ直接注入する形では受理しない（元は ID なし、転記時に付番。原典 AC-3 の規範内容）。

## 受け入れ基準

- **AC-001**: hook が 1 本も届かないうちに死んだ review window が、その Issue の inbox 行の `error_message` に **launch failure として**現れる。"PTY handoff complete" 系の文言にならない（検証方法：原典 AC-1）。
- **AC-002**: その行の文言は 300s の grace を待たずに現れる。「never appeared within 300s」に落ちない（検証方法：原典 AC-2）。
- **AC-003**: 上記の経路が**本番の配信経路**で成立する。テストが `record_launch_failed_at` へ直接注入する形では受理しない（検証方法：原典 AC-3）。
- **AC-004**: launch binding を持たない review window でも Issue 番号が解決される（review ledger / snapshot の `review_dispatch` 観測から）（検証方法：原典 AC-4）。
- **AC-005**: 生きている review window の既存の束縛・verdict 経路が壊れていない（検証方法：原典 AC-5）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-monitor-autonomous-mode（#3200。親 SPEC）

引き継ぎ元: #4815 の AC-3（本仕様が引き継ぐのはこの 1 件のみ）。

## 設計

配送記録（PR #7061、2026-11-11 マージ）: 原因は、launch binding が無い review window を daemon が Issue へ解決できず、reconcile も初回から死亡した pane を束縛せずに 300 秒の grace へ残していたこと。既存の ledger / canvas を使う review 専用処理を追加し、通知と snapshot の両到着順で重複計上を防いだ。変更対象は `crates/gwt/src/issue_monitor.rs`、`crates/gwt/src/cli/daemon/server.rs`、`crates/gwt/playwright/tests/agent-state-notifications.spec.ts`。canonical 検証 vrr-cd70bc313a0f403d8b427c28e6c3c6cb は全 9 コマンド PASS。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4923 から転記（#8148 第13弾）。転記時に FR-001〜FR-003 を付番。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #4923 の本文）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（AC-001〜AC-005 の全文、振る舞いの「3 つの機序」、目的の `workspace.ensure failed`・`done` 表示の記述、対象外の Issue #4933、FR-003 の出典付記「原典 AC-4」）。FR-001・FR-002 の文面は変えていない。
- v3 r1（2026-12-09、#8149）：原典（Issue #4923 の本文、spec 節）と箇条単位で照合し、言い換えで識別子 `record_launch_failed_at` が落ちていた FR-003 を原典 AC-3 の全文へ差し替えた（1 件）。追加 0 件。FR-001・FR-002、AC-001〜AC-005 とほかの節は変えていない。
