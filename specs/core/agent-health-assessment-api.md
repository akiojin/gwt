---
id: agent-health-assessment-api
title: エージェント健全性判定 API — PM の停滞検知を推測から観測へ置き換える
area: core
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 3834
supersedes_issues:
  - 3834
---

# エージェント健全性判定 API — PM の停滞検知を推測から観測へ置き換える

> 転記注記: 原典は Issue #3834 の本文格納型 SPEC（spec=本文、plan=コメント ID 5486507409）。FR-001〜FR-009 は原典 ID を保持し、原典 AC-1〜AC-10 を AC-001〜AC-010 へ対応づけた（原典のチェック欄は持ち越さない）。原典の成功基準は AC-001〜AC-010 に包含される要約として扱い、個別の対応づけは行っていない。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は completed でクローズ。`pane.health` は PR #6009 で、Windows census の生存契約修正（Issue #6057）は PR #6067 で develop へ配信済み。

## 目的と対象範囲

PM は実装エージェントが止まっているかどうかを推測でしか判定できない。判定材料が壊れているか、飽和時に落ちるかのどちらかだからである。2026-08-31 実測の欠陥は次のとおり。

| 判定材料 | 実際に起きたこと |
| --- | --- |
| `issue.monitor.status` の `last_activity_at` | #3830 は 14 分以上無更新だったが、pane では `cargo test` が実行中だった。launch 時刻から進まない既知欠陥は #3537 |
| `pane.list` の state | `idle` の 10 窓を個別に読んだ結果、理由は 4 種類に割れた（turn 完了で入力待ち / 外部 signal 15 での中断 / GraphQL rate limit 枯渇 / 承認プロンプト待ち）。state からは区別できない |
| `pane.read` の総当たり | 現状これが唯一の確実な手段だが、窓数に比例してコストが増え、GUI event-loop 飽和時にはまさに必要なときに失敗する |
| Board の自己申告 | agent が自分で止まったと気付けない場合は投稿されない |

結果として PM は「10 窓を 1 つずつ読んで 4 種類に分類する」作業を毎周回強いられ、しかもその分類は LLM の解釈依存でテストに固定できない。本仕様は gwt backend に健全性判定 operation を新設し、PM 契約を「毎周回その API を読んで処置する」に置き換える。

## 対象外

- 停滞した agent への能動的な指示出し（steering）は #3767 が owner。
- launch / stop の authority と slot 管理は #3712 が owner。
- プロセスツリー単位の資源分離（nice 値等）は #3813 が owner。本仕様は #3813 が扱うプロセスツリー観測を読み取り側で再利用する。

## 用語

- **健全性判定**: pane の状態を観測事実から分類し、理由コードと推奨アクションを付して返す判定。
- **分類**: `healthy` / `settled_idle` / `waiting_for_human` / `stalled` / `blocked` の 5 種。

## 振る舞い

- シナリオ 1: 実装 agent が 20 分かかる `cargo test` を実行している。`last_activity_at` は更新されない。PM が健全性 API を読むと `healthy`（理由: PTY 子プロセスに `cargo` が生存）と返り、PM は何もしない。
- シナリオ 2: agent の turn が終了し、子プロセスが無く、入力待ちのまま 10 分が経過した。API は `settled_idle`（理由: 子プロセス無し・turn 終了）と、推奨アクション `close_or_relaunch` を返す。PM はそれに従って pane を閉じる。
- シナリオ 3: agent が directory-trust 等の承認プロンプトで停止している。API は `waiting_for_human` と、プロンプトの種別のみ（コマンド本文・パス・トークンを含まない）を返す。PM はユーザーへ 1 度だけ報告する。
- シナリオ 4: API の判定が誤っていても、gwt 自身は stop も requeue も実行しない。処置は必ず PM が行う。

## 機能要件

- **FR-001**: 新 operation `pane.health`（または同等名）を追加する。対象は 1 pane または全 pane。
- **FR-002**: 判定は PTY 子プロセスツリーを主軸とする。pane の PTY 配下に生きた子プロセスが存在すれば `healthy` とし、`last_activity_at` や出力差分では覆さない。ただし、エージェントの開始から 30 秒以内に始まった子は、エージェントの一部（ランチャーの下で動く本体、ツールのサーバーなど）とみなし、数えない。その子から後で始まったプロセスは数える。エージェントが答えや承認を待っている間は、待ち始めた後に始まった子だけを数える（許可されたばかりのコマンドは作業で、前から動かしていた開発用サーバーは作業ではない）。Windows census の生存契約（Issue #6057）: 「生きた子プロセス」は Windows の sysinfo status=Run のみでは証明できない。終了済みプロセスを保持中の Child handle が残っていても census から除外し、生存中の観測を維持する。zero-time native wait が終了を確認できる場合、または PID が無効な場合だけ除外し、権限不足など判定不能な観測は保持する。公開 API・分類規則は変更しない。
- **FR-003**: 分類は最低限 `healthy` / `settled_idle` / `waiting_for_human` / `stalled` / `blocked` を返し、それぞれに機械可読な理由コードを付す。
- **FR-004**: 各分類に推奨アクション（`none` / `close_or_relaunch` / `report_to_human` / `stop_and_requeue`）を付す。
- **FR-005**: gwt 自身は検知結果に基づく stop / requeue / close を自動実行しない。API は観測と推奨に徹する。
- **FR-006**: `waiting_for_human` の理由には、プロンプトの種別のみを含める。コマンド本文・ファイルパス・トークン・ツール引数を含めてはならない。
- **FR-007**: GUI event-loop が飽和していても応答する。`pane.read` に依存しない経路で判定する。
- **FR-008**: gwt-pm skill に「毎周回 `pane.health` を読み、推奨アクションに従って処置する」を定型業務として記載する。pane 総当たりの `pane.read` は、API が理由を返せなかった場合の fallback に降格する。
- **FR-009**: 判定に使ったプロセス情報（プロセス名・経過時間）を理由に含め、PM が報告でそのまま引用できるようにする。

## 受け入れ基準

- **AC-001**: `pane.health` が 1 回の呼び出しで全 pane の分類・理由コード・推奨アクションを返す（検証方法：原典 AC-1）。
- **AC-002**: PTY 配下に生きた子プロセスがある pane は `healthy` と分類され、`last_activity_at` の値に関わらず `stalled` にならない（検証方法：原典 AC-2）。
- **AC-003**: 分類は `healthy` / `settled_idle` / `waiting_for_human` / `stalled` / `blocked` を返し、各々に機械可読な理由コードが付く（検証方法：原典 AC-3）。
- **AC-004**: `waiting_for_human` の理由に、コマンド本文・ファイルパス・トークン・ツール引数が含まれない（検証方法：原典 AC-4）。
- **AC-005**: `pane.health` は stop / requeue / close を実行しない（副作用を持たない）（検証方法：原典 AC-5）。
- **AC-006**: `pane.read` に依存しない経路で応答する（検証方法：原典 AC-6）。
- **AC-007**: 理由に判定根拠のプロセス名と経過時間が含まれる（検証方法：原典 AC-7）。
- **AC-008**: plan の分類決定表の全行が単体テストで固定される（検証方法：原典 AC-8）。
- **AC-009**: `pm_guidance.rs` に「毎周回 `pane.health` を読み推奨アクションに従う」が入り、parity テストが通る（検証方法：原典 AC-9）。
- **AC-010**: 実際に `cargo test` を実行中の pane が `stalled` と誤判定されないことを実データで確認する（検証方法：原典 AC-10）。
- **AC-011**: エージェントと一緒に始まった子だけが残る pane は、ターンが終われば `settled_idle`、承認や入力を待てば `waiting_for_human` になる。後から始まった子があれば `healthy` のままである（検証方法：自動テスト）。（FR-002）
- **AC-012**: 答えや承認を待っているエージェントは、待つ前から動いている子があっても `waiting_for_human` になる。待ち始めた後に始まった子があれば `healthy` になる（検証方法：自動テスト）。（FR-002）

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。吸収する既存 Issue: #3537（`last_activity_at` が launch 時刻から進まず PM の停滞検知が機能しない）— FR-002 が代替経路を用意する。#3537 側の修正自体は独立して有効。#3747（試行ごとの失敗を PM が観測できない）— FR-003 / FR-009 の理由コードで観測面を補う。

## 設計

分類の決定表（原典 plan）: 生きた子プロセス（FR-002 で数えるもの）があれば pane state・scrollback 末尾によらず `healthy` / `none`。子プロセス無しで running＋承認プロンプトなら `waiting_for_human` / `report_to_human`、idle＋入力待ちなら `settled_idle` / `close_or_relaunch`、idle＋中断/異常終了なら `stalled` / `stop_and_requeue`、error / 起動失敗なら `blocked` / `stop_and_requeue`。子プロセスの有無が最優先であり、`last_activity_at` は分類に一切使わない。アーキテクチャは観測層（`crates/gwt-core` のプロセスツリー走査の純関数）・分類層（純関数）・公開層（`crates/gwt/src/cli/pane.rs` の `pane.health`）・契約層（`pm_guidance.rs`）の 4 層で、新しい snapshot publisher / GUI protocol は作らない（2026-10-22 の現行ソース適合で確定）。

## 変更履歴

- v3 r1（2026-12-27、#8149）：意味変更。FR-002 で、待っている間に数える子を、待ち始めた後に始まった物だけにし、AC-012 を足した。途中で開発用サーバーを動かした担当は、承認待ちでも `healthy` に見えていた。
- v2 r1（2026-12-26、#8149）：意味変更。FR-002 で、エージェントと一緒に始まった子を数えないことにし、AC-011 を足した。ツールのサーバーや本体がいつも動いているツールでは、承認待ちも終わったターンも `healthy` に見えていた。
- v1 r1（2026-12-04）：初版。Issue #3834 から転記（#8148 第10弾）。
