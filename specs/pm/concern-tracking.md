---
id: concern-tracking
title: Concern の永続追跡 — ユーザー指摘を検証述語つきで解消まで押し込む
area: pm
version: 1
revision: 1
status: current
depends_on:
  - pm-agent
issues:
  - 4320
supersedes_issues:
  - 4320
---

# Concern の永続追跡 — ユーザー指摘を検証述語つきで解消まで押し込む

> 転記注記: 原典は Issue #4320 の本文格納型 SPEC（spec=本文、plan=コメント ID 5661123765）。FR-001〜FR-008 は原典 ID を保持し、原典 AC-1〜AC-8 を AC-001〜AC-008 へ対応づけた（原典のチェック欄は持ち越さない）。原典の成功基準は設計節へ要約転記し、tasks 成果物に含まれる「状態と測定の契約」は設計節へ転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は完了クローズし、PR #4331 で develop へ配信済み。

## 目的と対象範囲

ユーザーが PM に問題を指摘したとき、その指摘自体はどこにも永続化されない。会話に残り、PM が調査し、報告し、必要なら Issue を登録する — そこで PM の責務は終わる。結果として、(1) 同じ指摘が繰り返される（PM は毎回ゼロから調査し直す）、(2) 解消が検証されない（owner Issue が close されても、ユーザーが訴えた症状が実際に消えたかは誰も測らない）、(3) PM が能動的に押し込まない（登録した Issue がキューに沈んでも進捗報告も優先度引き上げもない）。本仕様は、ユーザー指摘を Concern として永続化し、PM が再測定・検証・エスカレーションまで担う契約を定める。

## 対象外

- Concern の GitHub 同期（マシンローカルに閉じる）
- GUI 上の Concern 表示（本仕様は PM 契約と JSON operation まで）
- 既存 Issue の自動 Concern 化（遡及的な移行は行わない）

## 用語

- **Concern（懸案）**: ユーザーが指摘した問題を表す永続レコード。測定可能な症状、その基準値、解消を担う owner Issue 群、検証述語、状態を持つ。
- **検証述語（verification predicate）**: 「この Concern が解消された」と言い切るために実行する具体的な測定と、その期待結果。自然文ではなく実行可能な形で保持する。
- **Concern の状態**: `open`（症状が再現する） / `fix_landed`（owner Issue が全て着地したが未検証） / `verified`（述語が期待結果を返した） / `withdrawn`（ユーザーが取り下げた）。

## 振る舞い

- シナリオ 1（指摘が記録され、PM が毎周回で追う）: ユーザーが症状を指摘する。PM は症状を測定し、その値を基準値として Concern を登録し、owner Issue を紐付ける。以後 PM は毎周回で症状を再測定し、owner Issue の進捗を報告する。ユーザーが再度尋ねなくても、前回からの差分が digest に現れる。
- シナリオ 2（Issue が close されても Concern は閉じない）: owner Issue が全て close された。PM は Concern を `fix_landed` にし、検証述語を実行する。期待結果を返せば `verified` にしてユーザーへ報告する。返さなければ `open` に戻し、「Issue は着地したが症状は残っている」と報告して新しい owner Issue を起票する。Issue の close を解消の証拠として扱わない。
- シナリオ 3（停滞した Concern が自動でエスカレーションされる）: Concern の owner Issue が N 周回（既定 10）進捗しない場合、PM は digest にエスカレーションとして提示する。優先度を上げるか、スコープを分割するか、ユーザーに判断を仰ぐかを PM が提案する。黙って沈ませない。
- シナリオ 4（同じ指摘の重複を検出する）: ユーザーが既存 Concern と同じ症状を指摘した場合、PM は新規登録せず、既存 Concern の再測定結果と owner Issue の現状を提示する。「前回から何が変わったか」を答えられること。

## 機能要件

- **FR-001**: Concern を永続レコードとして登録・更新・一覧・状態遷移できる JSON operation を提供する（`concern.create` / `concern.update` / `concern.list` / `concern.resolve` 系）。保存先はマシンローカルの project-state とし、GitHub には同期しない。
- **FR-002**: Concern は最低限、`summary`（ユーザーの指摘の要約）、`raised_at`、`symptom_measurement`（実行可能な測定の定義）、`baseline`（登録時の測定値）、`verification_predicate`（期待結果）、`owner_issues[]`、`state`、`last_measured_at`、`last_measurement` を持つ。
- **FR-003**: PM の毎周回契約に「open な Concern を全て再測定し、前回値との差分を持つ」定型業務を追加する。測定は PM が実行し、結果を Concern に記録する。
- **FR-004**: PM は owner Issue の進捗（キュー位置・active/needs_human・紐づく PR の lifecycle）を Concern 単位で集約して報告できる。ユーザーが尋ねなくても、変化があれば digest に現れる。
- **FR-005**: owner Issue が全て closed になった時点で Concern は自動的に `verified` にならない。検証述語の実行が必須であり、その結果が期待と一致した場合のみ `verified` へ遷移する。
- **FR-006**: Concern が `escalate_after_cycles`（既定 10）周回にわたって owner Issue に進捗がない場合、PM の digest にエスカレーションとして必ず現れる。
- **FR-007**: 新しい指摘を登録する前に既存 Concern を検索し、同一症状なら重複登録しない。既存 Concern の再測定結果を返す。
- **FR-008**: `issue.monitor.status` または専用 operation から、open な Concern の件数と最古の `raised_at` が読める。PM が周回開始時に見落とさないこと。

## 受け入れ基準

- **AC-001**: Concern の登録・更新・一覧・状態遷移が JSON operation で行え、マシンローカルに永続する（検証方法：原典 AC-1）。
- **AC-002**: Concern が FR-002 の全フィールドを保持し、`symptom_measurement` が実行可能な形式である（検証方法：原典 AC-2）。
- **AC-003**: PM の毎周回契約に Concern の再測定が定型業務として追加され、`gwt-pm` の canonical skill 本文に反映される（検証方法：原典 AC-3）。
- **AC-004**: owner Issue が全て closed でも、検証述語が期待結果を返すまで Concern は `verified` にならない。これを回帰テストで固定する（検証方法：原典 AC-4）。
- **AC-005**: owner Issue に 10 周回進捗がない Concern が、PM の digest にエスカレーションとして現れる（検証方法：原典 AC-5）。
- **AC-006**: 既存 Concern と同一症状の指摘を重複登録しない。既存 Concern の再測定結果を返す（検証方法：原典 AC-6）。
- **AC-007**: open な Concern の件数と最古の `raised_at` が周回開始時に読める（検証方法：原典 AC-7）。
- **AC-008**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings` が通る（検証方法：原典 AC-8）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- pm-agent（#3431。PM の毎周回契約へ定型業務を追加する先）

関連する既存 Issue: #3531（error pane の disposition 契約。PM 周回の定型業務を足した先例）、#3767（稼働中 agent への steering を PM 契約に組み込んだ先例）、#3834（エージェント健全性判定 API）、#4250（`issue.spec.create` が本文を捨てる既知の罠）。

## 設計

状態と測定の契約（原典 tasks 成果物「実装範囲」節より）: 毎周回 `open` と `fix_landed` を測定する。owner の変化がない周回を数え、設定閾値（既定10）でエスカレーションする。同一 `cycle_id` の再送では周回数を増やさず、同一測定・同一 owner 進捗なら元の差分も保持する。測定の実行主体は PM。operation へ構造化結果を記録する。測定定義や述語、owner の変更は検証証拠を無効化する。同じ定義の再申告は terminal 状態も含めて再利用する。取り下げ済みの再申告は `open` に戻して再測定する。`gwtd_operation` の params は、実行側と一致する JSON object に限定する。

原典の成功基準: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings` が通ること。Concern を 1 件登録し、PM 周回を 2 回まわしたとき、2 回目の digest に前回からの測定差分が現れること（手動確認）。owner Issue を全て close しても、検証述語が失敗する限り Concern が `verified` にならないことを回帰テストで固定すること。

最初の Concern（実装後に PM が登録する第 1 号）: 「意味のないウィンドウの復元」。`symptom_measurement` は `workspace.json` の `status == "Stopped"` 件数および `work/issue-*` プロセス数、baseline は 2026-09-14 時点で Stopped 38 件 / プロセス 194、`verification_predicate` は GWT.app 再起動後に復元されたウィンドウ数が `active_launches` 件数以下であること、owner_issues は #4059 / #4074 / #4305 / #4207。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4320 から転記（#8148 第11弾）。
