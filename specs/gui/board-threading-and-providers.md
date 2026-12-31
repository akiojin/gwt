---
id: board-threading-and-providers
title: Board スレッド化 — スレッド形式（深さ1）と正本 GitHub Discussions
area: gui
version: 7
revision: 2
status: current
depends_on:
  - coordination-domain
  - board-window
issues:
  - 2959
supersedes_issues:
  - 2959
---

# Board スレッド化 — スレッド形式（深さ1）と正本 GitHub Discussions

> 転記注記：出典は Issue #2959 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜10 を AC-001〜AC-010 へ、成功基準の 7 項目を AC-011〜AC-017 へ対応づけた。FR-001〜FR-024 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する（オフライン動作は FR-024 が担う）。原典の tasks 節とコメント側の plan は転記対象外（plan の trait 契約・データモデルの要点は FR 群に含まれている）。

## 目的と対象範囲

Board（Coordination ドメインの shared chat timeline）は現在フラットな時系列一覧で表示される。複数の Work（branch/worktree）で並行稼働するエージェントとユーザーの投稿が時系列で混在するため、特定の Work の文脈を追うことが難しい。ユーザーは「Work 単位でスレッド化された表示」と「リプライのような会話感」を求めている。

調査の結果、リプライ基盤（`BoardEntry.parent_id`）と返信 UI（Reply ボタン・返信バナー・引用リンク）は既に実装済みだが、描画がフラットなため返信は親への引用リンクが付くだけで会話としてまとまらない。Work 帰属シグナルは投稿種別で非対称で、agent 投稿は `origin_branch` と `audience`(workspace_id) を持つ一方、GUI の人間投稿は `origin_branch` を持たず assigned agent がいる時のみ `audience` を持つ。

加えてユーザーは Board backend を設定で Local / Slack / Teams に切り替え可能にすることを望んでいる。現状 coordination は filesystem 直叩きの free function であり、SPEC-1974 が言及する "local provider abstraction" は概念のみで実体（trait）が存在しない。Board は hook 駆動のエージェント間 coordination 基盤でもあり、SPEC-1974 はオフライン動作を要件化している。

本仕様は (1) Board を Work 単位レーンへスレッド化する GUI 表示、(2) provider 抽象（`BoardProvider` trait + `LocalProvider`）と設定切替の scaffold、を 1 つのゴールとして扱う。Slack / Teams の実 adapter は未知（API 能力・レート・hook 再配線・privacy）が多く、別途 investigation（後続 backlog + gwt-discussion）で扱う。本仕様は Local を canonical/offline に保ったまま将来の provider 切替に備える契約を確定する。

v2（2026-12-05）の意味変更（変換計画の別表 D4）で、本仕様のうち表示形式と実体（正本）の前提を確定し直した。Work 単位レーン表示と provider 切替設定（実体の選択）は置き換えであり、確定形は FR-026・FR-027・FR-030 が持つ（変更履歴 v2 r1 を参照）。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- （2026-12-25 補足：Slack・Teams は掲示板の元から外れた（オーナー裁定 2026-12-10）。次の「別 backlog」は、後で作る予定の意味を持たない）Slack / Teams provider adapter の実装本体（別 backlog Issue + 後続 gwt-discussion で investigation。remote 正本論点・OAuth・レート・hook 再配線・privacy を解く）。
- reply の入れ子（nested）描画（hybrid）。レーン内の返信表現は既存の引用リンクのみとする。
- 仮想スクロール（既存どおり未実装のまま）。
- provider 間のデータ移行・双方向同期。
- Board provider のプロジェクト単位オーバーライド（v1 はグローバル設定のみ）。（provider の選択そのものは v2 の D4 確定で置き換えた。変更履歴 v2 r1 を参照）

## 用語

- **Board provider**: Board の永続化と読み書きを担う差し替え可能な実装。`local` / `slack` / `teams` のいずれか。既定は `local`。（一部廃止、2026-12-26 に明記：`slack` と `teams` は外した。写す先は GitHub Discussions だけである。削除せず明記して残す）
- **`BoardProvider` trait**: 現行 coordination オペレーション（投稿・スナップショット読込・差分読込・履歴ページ・最近投稿判定・entry 存在確認）を抽象化する gwt-core の trait。
- **LocalProvider**: filesystem（segmented JSONL event log + hot projection `board.latest.json`）に永続化する `BoardProvider` 実装。現行挙動と同一。
  - （読み替え、2026-12-25：掲示板の正本は GitHub Discussions である（オーナー決定 2026-12-04、FR-027）。端末のファイルは、正本を読んだ控えと、届くまでの投稿の置き場であり、正本ではない。後継は core/board-remote-discussion-sync）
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

> 廃止済み（2026-12-25 に明記）：掲示板の元は GitHub Discussions だけとし、Slack・Teams・Local から選ぶ設定は設けない（オーナー裁定 2026-12-10。後継は specs/core/board-remote-discussion-sync.md）。原典の記録として残す。

設定 System タブを開いて Board provider selector を確認すると、Local が選択可能で、Slack/Teams は「coming soon」として選択不可表示される。選択した値は config.toml に永続化され再起動後も保持される。

### シナリオ 9: Local provider parity

> 廃止済み（2026-12-25 に明記）：Local を選ぶ設定が無くなったため、このシナリオの前提は無い（オーナー裁定 2026-12-10。後継は specs/core/board-remote-discussion-sync.md）。原典の記録として残す。

provider=Local のとき、既存の投稿・閲覧・hook 注入・検索を行うと、抽象化導入前と同一の挙動になる。

### シナリオ 10: オフライン

provider=Local かつネットワーク切断のとき、Board に投稿/閲覧すると、従来どおり動作する。

## 機能要件

- **FR-001**: gwt-core に `BoardProvider` trait を導入し、現行 coordination オペレーション（`post_entry` / `load_snapshot` / `load_entries_since` / `load_entries_before` / `has_recent_post_by` / `board_entry_exists` 相当）を抽象化する。
- **FR-002**: filesystem 永続化（segmented JSONL event log + hot projection）を行う `LocalProvider` を実装し、抽象化導入前と同一の挙動を提供する。
- **FR-003**: 既存の coordination free function は `LocalProvider` への委譲として残し、後方互換を維持する。
- **FR-004**: provider は設定値に基づき factory で解決する。未設定または未知値の場合は `local` にフォールバックする。
- **FR-005**: GUI・CLI・hook・index の全 coordination 呼び出しを provider 経由に統一し、`local` 選択時の挙動を変更前と同一に保つ。
- **FR-006**: `~/.gwt/config.toml`（`Settings`）に Board provider 設定（`local` | `slack` | `teams`、既定 `local`）を追加する。（2026-12-10 のオーナー裁定で置き換え：Board の元は GitHub Discussions のみ。Slack・Teams は Board の元から外す（通知は別）。この行のうち食い違う部分は廃止済み。後継は board-remote-discussion-sync FR-017・FR-018。削除せず明記して残す）
- **FR-007**: 設定 UI（System タブ）に Board provider selector を表示し、`local` を選択可能とする。`slack` / `teams` は「coming soon」として表示し選択不可とする。（2026-12-10 のオーナー裁定で置き換え：Board の元は GitHub Discussions のみ。Slack・Teams は Board の元から外す（通知は別）。この行のうち食い違う部分は廃止済み。後継は board-remote-discussion-sync FR-017・FR-018。削除せず明記して残す）
- **FR-008**: Board provider 設定の変更は config に永続化され、再起動後も保持される。（2026-12-10 のオーナー裁定で置き換え：Board の元は GitHub Discussions のみ。Slack・Teams は Board の元から外す（通知は別）。この行のうち食い違う部分は廃止済み。後継は board-remote-discussion-sync FR-017・FR-018。削除せず明記して残す）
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

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

\#7007 の掲示板の実体とスレッド形式（項目152）を統合する。項目152は項目95・項目16・スライス T-024 の前提を置き換えるもので、項目95（Board の正本はプロジェクト画面の中）は置き場の点では維持し、実体の点を本項目で置き換える。掲示板の正本モデルと実体の選択の扱い、および表示形式の読みは、意味変更表 D4 としてバッチ B30 で確定した（FR-027 を確定形に書き換え、FR-030 を追加。変更履歴 v2 r1 を参照）。確定の要点：実体（正本）は GitHub Discussions であり、項目152の実体選択（プロジェクトごとに選ぶ・既定ローカル）は置き換えとする。表示形式は FR-026 のスレッド形式（深さ1）を正とし、既存部（#2959 由来）の Work 単位レーン表示は置き換えとする（根拠：項目152は #7007 刷新側の後の確定であり前提の置き換えを自ら宣言していること、正本が Discussions である以上、表示は正本の形（スレッド）に従うこと）。

- **FR-025**: 掲示板は記録専用とし、確認済み・要対応などの状態遷移の仕組み（状態管理）は持たない（#7007 項目152）
- **FR-026**: 掲示板の形式はスレッド形式（投稿に返信がぶら下がる、深さ1）とし、掲示板のスレッドは共有先（正本である GitHub Discussions）のスレッドと対応する（#7007 項目152。表示形式の正として意味変更表 D4 で確定）
- **FR-027**: 掲示板の実体（正本）は GitHub Discussions（プロジェクトのリポの Discussions）とし、プロジェクトごとに実体を選ぶ方式（既定ローカルを含む）と、端末側のグローバルな provider 設定による実体の切替は、置き換えとする。ローカルは正本ではなく、送信待ち行列と読み取りキャッシュとして持つ（正本モデルは specs/core/board-remote-discussion-sync.md が正本）。プロジェクト設定に実体の選択は置かない（#7007 項目152。意味変更表 D4 として確定形に書き換え）
- **FR-028**: 未解決の詰まりの索引（fold）は掲示板から外し、課題一覧の状態＋理由（項目150の「詰まっている」と理由）に寄せる。項目16のうち fold を掲示板に出す部分と、項目132の索引の置き場は、本項目で置き換える（#7007 項目152）
- **FR-029**: PM の報告が掲示板に残る形（T-024）は、記録として残る形で維持する（#7007 項目152）
- **FR-030**: 既存部（#2959 由来）のうち、Work 単位レーン表示（FR-009〜FR-017）とレーン帰属を前提とする composer の To: selector（FR-018〜FR-022）は、表示形式の確定（FR-026）により置き換える。Board provider の切替設定（FR-006〜FR-008）は、実体（正本）の確定（FR-027）により置き換える。置き換えた要件の本文は履歴として残し、確定形は FR-026・FR-027 が持つ（意味変更表 D4 として確定）

## 受け入れ基準

- **AC-001**: シナリオ 1（Work レーン分割）の期待結果を満たす。（廃止、2026-12-27 に明記：掲示板の画面は無い。担当どうしの連絡は、プロジェクトのログで読む。FR-030、specs/gui/logs-window.md FR-025）
- **AC-002**: シナリオ 2（General レーン）の期待結果を満たす。（廃止、2026-12-27 に明記：掲示板の画面は無い。担当どうしの連絡は、プロジェクトのログで読む。FR-030、specs/gui/logs-window.md FR-025）
- **AC-003**: シナリオ 3（agent broadcast フォールバック）の期待結果を満たす。（廃止、2026-12-27 に明記：掲示板の画面は無い。担当どうしの連絡は、プロジェクトのログで読む。FR-030、specs/gui/logs-window.md FR-025）
- **AC-004**: シナリオ 4（既定展開と Done 折りたたみ）の期待結果を満たす。（廃止、2026-12-27 に明記：掲示板の画面は無い。担当どうしの連絡は、プロジェクトのログで読む。FR-030、specs/gui/logs-window.md FR-025）
- **AC-005**: シナリオ 5（未読バッジ）の期待結果を満たす。（廃止、2026-12-27 に明記：掲示板の画面は無い。担当どうしの連絡は、プロジェクトのログで読む。FR-030、specs/gui/logs-window.md FR-025）
- **AC-006**: シナリオ 6（composer To: 既定）の期待結果を満たす。（廃止、2026-12-27 に明記：人が掲示板に投稿する欄は無い。人が何かを頼む時は PM に話す。FR-030、変更履歴の v6 r1）
- **AC-007**: シナリオ 7（composer To: 選択）の期待結果を満たす。（廃止、2026-12-27 に明記：人が掲示板に投稿する欄は無い。人が何かを頼む時は PM に話す。FR-030、変更履歴の v6 r1）
- **AC-008**: シナリオ 8（provider 設定）の期待結果を満たす。（v5 で廃止：選ぶ設定を無くした。後継は board-remote-discussion-sync の FR-033・AC-029）
- **AC-009**: シナリオ 9（Local provider parity）の期待結果を満たす。
- **AC-010**: シナリオ 10（オフライン）の期待結果を満たす。
- **AC-011**: `cargo test -p gwt-core -p gwt --all-features` が GREEN（provider parity・audience・protocol・settings のテストを含む）（原典 成功基準）。
- **AC-012**: `cargo clippy --all-targets --all-features -- -D warnings` が PASS（原典 成功基準）。
- **AC-013**: `cargo fmt --check` が PASS（原典 成功基準）。
- **AC-014**: frontend テスト（`crates/gwt/web/__tests__/` の board / settings 関連）が GREEN（原典 成功基準）。
- **AC-015**: gwt 起動後、複数 Work 相当の投稿（CLI を `GWT_SESSION_ID` 付きで／GUI で作成）が Work レーンに分割表示され、活動順・auto-expand・Done 折りたたみ・composer To: selector・General レーン・collapsed lane の未読バッジが目視確認できる（原典 成功基準）。（廃止、2026-12-27 に明記：掲示板の画面は無い。担当どうしの連絡は、プロジェクトのログで読む。人が掲示板に投稿する欄は無い。人が何かを頼む時は PM に話す。FR-030、specs/gui/logs-window.md FR-025）
- **AC-016**: 設定 System タブで Board provider selector が `local` を表示し、選択が `~/.gwt/config.toml` に永続化されることを確認できる（原典 成功基準）。（v5 で廃止：選ぶ設定を無くした。後継は board-remote-discussion-sync の FR-033・AC-029）
- **AC-017**: provider=`local` でネットワーク切断時も Board の投稿/閲覧が従来どおり動作する（原典 成功基準）。

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

- **AC-018**: 掲示板が記録専用（状態遷移の仕組みを持たない）であり、スレッド形式（深さ1）で表示され、掲示板のスレッドが共有先のスレッドと対応する（検証方法：掲示板の表示確認）（#7007 項目152）
- **AC-019**: 掲示板の正本が GitHub Discussions（プロジェクトのリポ）であり、プロジェクト設定に実体の選択が無く、掲示板に取得元（そのプロジェクトのリポの Discussions）が表示される（検証方法：プロジェクト設定と掲示板の表示確認）（#7007 項目152。意味変更表 D4 として確定形に書き換え）（一部置き換え、2026-12-27 に明記：掲示板の画面に取得元を出す部分は廃止。GitHub Discussions へ送る設定は初めは切で、切の間は手元の記録だけを使う。入れている間は、設定の「Notifications & messages」に置き場を出す。提供元を選ぶ項目が無いことは有効。specs/core/board-remote-discussion-sync.md FR-024・FR-033・FR-034）
- **AC-020**: 掲示板に未解決の詰まりの索引（fold）が出ず、未解決の詰まりが課題一覧の状態＋理由で追える。PM の報告が掲示板に記録として残る（検証方法：掲示板と課題一覧の表示確認）（#7007 項目152）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- Coordination ドメイン（`coordination-domain`、#1974）：Board のドメイン owner。`BoardProvider` 抽象が言及する "local provider abstraction" の出所であり、オフライン要件の owner。
- Board ウィンドウ（`board-window`、#2018）：Board GUI の owner。本仕様のレーン表示はその上の表示変更である。
- Board remote provider（#2963。2026-12-10 のオーナー裁定で不採用。以下は当時の記録）：本仕様の scaffold の上に Slack/Teams を remote-sole の正本とする後続 SPEC。現行仕様 #4833 との方向の衝突により 2026-10-16 に not planned でクローズされており、本仕様の Local canonical 前提とは別方向である（#2963 の判定は未判定リストを参照）。Local canonical の前提自体は v2 の D4 確定で置き換えられた（正本は GitHub Discussions）。#2963 の再判定は本仕様とは別に扱う。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2959 から転記。受け入れシナリオと成功基準へ AC 番号を付番した。FR-011 は原典の一部文字が文字化けしていたため、文意（audience を持たない）から復元して転記した。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B13 として、項目152 を統合し、FR-025〜FR-029・AC-018〜AC-020 を追記した。既存部（provider のグローバル設定・プロジェクト単位オーバーライド対象外）と転記分（実体はプロジェクトごとに選択）の読みの確定は、意味変更表 D4 としてバッチ B30 で行う。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-05）：意味変更（変換計画の別表 D4）。#7007 設計項目の変換バッチ B30 として、掲示板の実体と表示形式を確定した。根拠はオーナー決定（2026-12-04 15:09、DECISIONS.md「掲示板の正本」：正本は GitHub Discussions、置き場はプロジェクトのリポの Discussions）。確定内容：(1) 実体（正本）は GitHub Discussions とし、項目152の実体選択（Slack／Teams／GitHub Discussions／ローカルからプロジェクトごとに選択し、既定はローカル）は置き換えとして本履歴に残す（FR-027 を確定形に書き換え、AC-019 も合わせた）。(2) 表示形式は項目152のスレッド形式（深さ1）を正とし、既存部（#2959 由来）の Work 単位レーン表示は置き換えとする（FR-030 を追加し、置き換え対象の FR を明示した）。根拠は、項目152が #7007 刷新側の後の確定であり前提の置き換えを自ら宣言していることと、正本が Discussions である以上は表示が正本の形（スレッド）に従うこと。(3) 項目95（Board の正本はプロジェクト画面の中）は、置き場（プロジェクト画面の中・プロジェクト単位）の点では維持し、実体の点は本確定で置き換えたものとして確定した。題名も確定形に合わせて改めた。対応表は specs/MIGRATION.md を参照。
- v3 r1（2026-12-10、#8149）：2026-12-10 のオーナー裁定と食い違う 3 行（FR-006、FR-007、FR-008）に「置き換え」と後継の仕様を明記した。文面は変えていない。
- v4 r2（2026-12-25、#7007）：FR-026 のスレッド形式と、FR-030 によるレーン表示の置き換えを画面に反映した。画面の要件は board-window の FR-038〜FR-047 が持つ。投稿先の選択（FR-018〜FR-022）は、投稿の宛て先として残している。要件の文面は変えていない。
- v4 r1（2026-12-25、#8149）：掲示板の元を GitHub Discussions だけとする決定（2026-12-04、2026-12-10）に合わせ、用語の LocalProvider、対象外、シナリオ 8・9、依存仕様に残っていた Slack・Teams と Local 正本の記述に、廃止・読み替えを明記した。製品に残る設定を消すことは、本版では定めていない。
- v5 r1（2026-12-25、#8149）意味変更。掲示板の元を選ぶ設定を製品から外した（オーナー決定 2026-12-25「掲示板のSlackとTeamsは外します／保存した設定は残ります」）。AC-008・AC-016 を廃止とし、後継を board-remote-discussion-sync の FR-033・AC-029 とした。
- v6 r1（2026-12-25、#7007）：意味変更。掲示板の画面を無くした（board-window v9）ので、表示だけを定めた要件（FR-009〜FR-021、FR-026 の表示形式）は廃止済みとする。投稿の宛て先と返信の保存の形（FR-022・FR-023・FR-026 の深さ 1）、正本の定め（FR-027）は有効である。
- v7 r1（2026-12-26、#8149）：意味変更。提供元の一覧に、Slack と Teams の廃止を明記した。文面は変えていない。
- v7 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 9 件に、置き換えの印を付けた（AC-001、AC-002、AC-003、AC-004、AC-005、AC-006、AC-007、AC-015、AC-019）。元の文面は変えていない。
