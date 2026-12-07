---
id: board-threading-and-providers
title: Board スレッド化 — Work単位レーン表示と Board provider 切替設定 (Local/Slack/Teams)
area: gui
version: 2
revision: 1
status: current
depends_on:
  - coordination-domain
  - board-window
issues:
  - 2959
supersedes_issues:
  - 2959
---

# Board スレッド化 — Work単位レーン表示と Board provider 切替設定 (Local/Slack/Teams)

> 転記注記：出典は Issue #2959 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜10 を AC-001〜AC-010 へ、成功基準の 7 項目を AC-011〜AC-017 へ対応づけた。FR-001〜FR-024 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する（オフライン動作は FR-024 が担う）。原典の tasks 節とコメント側の plan は転記対象外（plan の trait 契約・データモデルの要点は FR 群に含まれている）。
>
> 変更注記（v2、2026-12-07、変更要求ドラフト）：前提を「Local を canonical／offline に保つ」から次へ変える。掲示板（Board）の正本は GitHub Discussions とする（2026-12-04 決定）。ローカルは送信待ち（outbox）と読み取りキャッシュとして扱い、外部の障害時はローカルに貯めて復旧後に流す。根拠：再構築計画 §9.2（#8149 の作業指示に転記された文面）の 6 番。計画の本文と DECISIONS.md はこの起草の席から読めておらず、決定の文面は `docs/design/issue-7007/spec-coverage.md` の記述に依った。確定前に DECISIONS.md と突き合わせること。
> 本ドラフトで変えた箇所：目的の末尾の前提と、依存仕様の #2963 の項。Work 単位レーンのスレッド表示（FR のうち表示に関する部分）はこの変更の影響を受けない。
> 未整理の点（本ドラフトでは文面を変えていない）：
> (1) provider の切替設定（FR-004・FR-006 と、Local／Slack／Teams の selector に関する要件・シナリオ 8〜10）。正本が Discussions に決まったことで、利用者が provider を選ぶ設定を残すのかが決まっていない。設計正本の項目 152（実体はプロジェクトごとに選ぶ）より 2026-12-04 の決定が優先すると記録されている。
> (2) Slack／Teams の provider 実装を維持するか撤去するかは、#2963 に関するオーナー判断待ちである（MIGRATION.md の未判定）。
> (3) `LocalProvider`（FR-002・FR-003・FR-005）は、正本ではなく送信待ちと読み取りキャッシュの実装として残ると読めるが、`BoardProvider` trait の契約をどう変えるかは決まっていない。
> (4) オフライン動作（FR-024）は、送信待ちに貯める形で成り立つと読める。

## 目的と対象範囲

Board（Coordination ドメインの shared chat timeline）は現在フラットな時系列一覧で表示される。複数の Work（branch/worktree）で並行稼働するエージェントとユーザーの投稿が時系列で混在するため、特定の Work の文脈を追うことが難しい。ユーザーは「Work 単位でスレッド化された表示」と「リプライのような会話感」を求めている。

調査の結果、リプライ基盤（`BoardEntry.parent_id`）と返信 UI（Reply ボタン・返信バナー・引用リンク）は既に実装済みだが、描画がフラットなため返信は親への引用リンクが付くだけで会話としてまとまらない。Work 帰属シグナルは投稿種別で非対称で、agent 投稿は `origin_branch` と `audience`(workspace_id) を持つ一方、GUI の人間投稿は `origin_branch` を持たず assigned agent がいる時のみ `audience` を持つ。

加えてユーザーは Board backend を設定で Local / Slack / Teams に切り替え可能にすることを望んでいる。現状 coordination は filesystem 直叩きの free function であり、SPEC-1974 が言及する "local provider abstraction" は概念のみで実体（trait）が存在しない。Board は hook 駆動のエージェント間 coordination 基盤でもあり、SPEC-1974 はオフライン動作を要件化している。

本仕様は (1) Board を Work 単位レーンへスレッド化する GUI 表示、(2) provider 抽象（`BoardProvider` trait + `LocalProvider`）と設定切替の scaffold、を 1 つのゴールとして扱う。Slack / Teams の実 adapter は未知（API 能力・レート・hook 再配線・privacy）が多く、別途 investigation（後続 backlog + gwt-discussion）で扱う。本仕様は Local を canonical/offline に保ったまま将来の provider 切替に備える契約を確定する（v1 の前提。v2 では掲示板の正本は GitHub Discussions で、ローカルは送信待ちと読み取りキャッシュである。変更注記参照）。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- Slack / Teams provider adapter の実装本体（別 backlog Issue + 後続 gwt-discussion で investigation。remote 正本論点・OAuth・レート・hook 再配線・privacy を解く）。
- reply の入れ子（nested）描画（hybrid）。レーン内の返信表現は既存の引用リンクのみとする。
- 仮想スクロール（既存どおり未実装のまま）。
- provider 間のデータ移行・双方向同期。
- Board provider のプロジェクト単位オーバーライド（v1 はグローバル設定のみ）。

## 用語

- **Board provider**: Board の永続化と読み書きを担う差し替え可能な実装。`local` / `slack` / `teams` のいずれか。既定は `local`。
- **`BoardProvider` trait**: 現行 coordination オペレーション（投稿・スナップショット読込・差分読込・履歴ページ・最近投稿判定・entry 存在確認）を抽象化する gwt-core の trait。
- **LocalProvider**: filesystem（segmented JSONL event log + hot projection `board.latest.json`）に永続化する `BoardProvider` 実装。現行挙動と同一。
- **Work**: branch/worktree を中心とした作業単位。`WorkspaceProjection`（workspace_id・branch・lifecycle stage 等）で表現される。
- **Work レーン**: 同一 Work に帰属する Board 投稿をまとめて表示する折りたたみ可能なグループ。
- **General レーン**: どの Work にも帰属しない broadcast 投稿・帰属不能投稿を表示するレーン。
- **audience**: Board entry の可視 workspace_id 集合。空のとき broadcast。本仕様ではレーン grouping key の第一候補として用いる。
- **To: selector**: GUI composer に追加する投稿先選択 UI。投稿の帰属 Work（または General）を選ぶ。
- **未読バッジ**: 折りたたまれたレーンに新着投稿があることを示すレーンヘッダ上のインジケータ。

## 振る舞い

### シナリオ 1: Work レーン分割

複数の Work から投稿があるとき、Board ウィンドウを開くと、投稿は Work 単位レーンにグルーピングされ、レーンは最終投稿時刻の新しい順に並ぶ。

### シナリオ 2: General レーン

audience を持たない broadcast 投稿があるとき、Board を確認すると、その投稿は General レーンに表示される。

### シナリオ 3: agent broadcast フォールバック

audience 空だが `origin_branch` を持つ agent 投稿があるとき、Board を確認すると、その投稿は General ではなく `origin_branch` から解決した Work レーンに表示される。

### シナリオ 4: 既定展開と Done 折りたたみ

active な Work と Done/Archived な Work があるとき、Board を開くと、active/最近のレーンは展開され、Done/Archived レーンは末尾に折りたたんで表示される。

### シナリオ 5: 未読バッジ

折りたたまれたレーンがあるとき、そのレーンに新着投稿が届くと、レーンヘッダに未読バッジが表示される。

### シナリオ 6: composer To: 既定

アクティブな Work があるとき、GUI composer を確認すると、To: selector の既定がそのアクティブ Work になっている。

### シナリオ 7: composer To: 選択

To: selector で別 Work または General を選んで投稿すると、投稿は選んだ Work レーン（または General レーン）に表示される。

### シナリオ 8: provider 設定

設定 System タブを開いて Board provider selector を確認すると、Local が選択可能で、Slack/Teams は「coming soon」として選択不可表示される。選択した値は config.toml に永続化され再起動後も保持される。

### シナリオ 9: Local provider parity

provider=Local のとき、既存の投稿・閲覧・hook 注入・検索を行うと、抽象化導入前と同一の挙動になる。

### シナリオ 10: オフライン

provider=Local かつネットワーク切断のとき、Board に投稿/閲覧すると、従来どおり動作する。

## 機能要件

- **FR-001**: gwt-core に `BoardProvider` trait を導入し、現行 coordination オペレーション（`post_entry` / `load_snapshot` / `load_entries_since` / `load_entries_before` / `has_recent_post_by` / `board_entry_exists` 相当）を抽象化する。
- **FR-002**: filesystem 永続化（segmented JSONL event log + hot projection）を行う `LocalProvider` を実装し、抽象化導入前と同一の挙動を提供する。
- **FR-003**: 既存の coordination free function は `LocalProvider` への委譲として残し、後方互換を維持する。
- **FR-004**: provider は設定値に基づき factory で解決する。未設定または未知値の場合は `local` にフォールバックする。
- **FR-005**: GUI・CLI・hook・index の全 coordination 呼び出しを provider 経由に統一し、`local` 選択時の挙動を変更前と同一に保つ。
- **FR-006**: `~/.gwt/config.toml`（`Settings`）に Board provider 設定（`local` | `slack` | `teams`、既定 `local`）を追加する。
- **FR-007**: 設定 UI（System タブ）に Board provider selector を表示し、`local` を選択可能とする。`slack` / `teams` は「coming soon」として表示し選択不可とする。
- **FR-008**: Board provider 設定の変更は config に永続化され、再起動後も保持される。
- **FR-009**: Board timeline をフラット時系列ではなく Work 単位レーンにグルーピングして表示する。
- **FR-010**: レーン grouping key は entry の audience(workspace_id) を第一とし、audience が空の場合は `origin_branch` を workspace projection で解決し、いずれも解決できない場合は General レーンに割り当てる。
- **FR-011**: audience を持たない broadcast 投稿および帰属不能投稿は General レーンに表示する。
- **FR-012**: Work レーンは最終投稿時刻の新しい順に並べる。
- **FR-013**: active / 最近活動した Work レーンは既定で展開し、Done / Archived（workspace lifecycle）のレーンは末尾に折りたたんで表示する。
- **FR-014**: 各レーンはヘッダ（ラベル + collapse トグル）を持ち、collapse 状態を Board state に保持する。
- **FR-015**: レーンラベルは title_summary → workspace title → branch → workspace_id の順でフォールバック解決する。
- **FR-016**: 折りたたまれたレーンに新着 entry が届いた場合、レーンヘッダに未読バッジを表示する。
- **FR-017**: レーン内の各 entry は既存の message card 表現（author・timestamp・body・reply 引用リンク・for-you 強調）を維持する。
- **FR-018**: GUI composer に投稿先（To:）selector を追加し、既定を現在アクティブな Work とする。
- **FR-019**: To: selector は他の Work および General（broadcast）を選択できる。
- **FR-020**: To: で Work を選択した投稿は対応する workspace を audience に持ち、その Work レーンに表示される。
- **FR-021**: To: で General を選択した投稿は audience を空（broadcast）とし、General レーンに表示される。
- **FR-022**: `PostBoardEntry` プロトコルに投稿先（target workspace / broadcast）を表現するフィールドを追加し、GUI post handler の audience 計算に反映する。
- **FR-023**: `board.latest.json` および event log のスキーマを変更せず、既存 entry もレーン表示で正しく描画する。
- **FR-024**: provider=`local` 時はネットワーク非依存で Board の全機能が従来どおり動作する。

## 受け入れ基準

- **AC-001**: シナリオ 1（Work レーン分割）の期待結果を満たす。
- **AC-002**: シナリオ 2（General レーン）の期待結果を満たす。
- **AC-003**: シナリオ 3（agent broadcast フォールバック）の期待結果を満たす。
- **AC-004**: シナリオ 4（既定展開と Done 折りたたみ）の期待結果を満たす。
- **AC-005**: シナリオ 5（未読バッジ）の期待結果を満たす。
- **AC-006**: シナリオ 6（composer To: 既定）の期待結果を満たす。
- **AC-007**: シナリオ 7（composer To: 選択）の期待結果を満たす。
- **AC-008**: シナリオ 8（provider 設定）の期待結果を満たす。
- **AC-009**: シナリオ 9（Local provider parity）の期待結果を満たす。
- **AC-010**: シナリオ 10（オフライン）の期待結果を満たす。
- **AC-011**: `cargo test -p gwt-core -p gwt --all-features` が GREEN（provider parity・audience・protocol・settings のテストを含む）（原典 成功基準）。
- **AC-012**: `cargo clippy --all-targets --all-features -- -D warnings` が PASS（原典 成功基準）。
- **AC-013**: `cargo fmt --check` が PASS（原典 成功基準）。
- **AC-014**: frontend テスト（`crates/gwt/web/__tests__/` の board / settings 関連）が GREEN（原典 成功基準）。
- **AC-015**: gwt 起動後、複数 Work 相当の投稿（CLI を `GWT_SESSION_ID` 付きで／GUI で作成）が Work レーンに分割表示され、活動順・auto-expand・Done 折りたたみ・composer To: selector・General レーン・collapsed lane の未読バッジが目視確認できる（原典 成功基準）。
- **AC-016**: 設定 System タブで Board provider selector が `local` を表示し、選択が `~/.gwt/config.toml` に永続化されることを確認できる（原典 成功基準）。
- **AC-017**: provider=`local` でネットワーク切断時も Board の投稿/閲覧が従来どおり動作する（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- Coordination ドメイン（`coordination-domain`、#1974）：Board のドメイン owner。`BoardProvider` 抽象が言及する "local provider abstraction" の出所であり、オフライン要件の owner。
- Board ウィンドウ（`board-window`、#2018）：Board GUI の owner。本仕様のレーン表示はその上の表示変更である。
- Board remote provider（#2963、未判定）：本仕様の scaffold の上に Slack/Teams を remote-sole の正本とする後続 SPEC。現行仕様 #4833 との方向の衝突により 2026-10-16 に not planned でクローズされており、本仕様の Local canonical 前提（v1）とは別方向である（#2963 の判定は未判定リストを参照）。v2 で Local canonical の前提は取り下げた。

## 変更履歴

- v2 r1（2026-12-07、#8149）：掲示板の正本を GitHub Discussions とする決定（2026-12-04）を反映し、Local canonical の前提を取り下げた。provider 切替設定と `BoardProvider` 契約の読み替えは未整理（変更注記）。
- v1（2026-12-04、#8148）：Issue #2959 から転記。受け入れシナリオと成功基準へ AC 番号を付番した。FR-011 は原典の一部文字が文字化けしていたため、文意（audience を持たない）から復元して転記した。
