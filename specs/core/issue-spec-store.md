---
id: issue-spec-store
title: GitHub Issue ベース SPEC ストア — issue.spec 操作と Issue キャッシュ
area: core
version: 7
revision: 1
status: current
depends_on: []
issues:
  - 8632
  - 1930
  - 8149
supersedes_issues:
  - 1930
  - 1327
  - 4250
  - 4390
  - 4613
  - 4838
  - 7825
---

# GitHub Issue ベース SPEC ストア — issue.spec 操作と Issue キャッシュ

> 転記注記：出典は Issue #1930（SPEC-12）のコメントに格納された SPEC 本体（`artifact:spec`、issuecomment-4203589085）であり、2026-04-15 Frontend Migration Note、2026-05-10 owner reconciliation、2026-08-13 Addendum（Per-resource Issue Cache Freshness）を含む。原典の受け入れシナリオ（US-1〜US-9 の 34 件）は AC-001〜AC-034 へ、成功基準 SC-001〜SC-011 は AC-035〜AC-045 へ、Addendum の AS-012-1〜AS-012-10 は AC-046〜AC-055 へ、SC-012〜SC-014 は AC-056〜AC-058 へ対応づけた（各行に原典番号を併記）。FR は原典 ID を保持する（原典で FR-009・FR-027・FR-028・FR-038・FR-039・FR-046〜FR-049 は欠番。FR-019a〜c・FR-022a〜k は原典の枝番）。内容は原文どおり転記し、現行との食い違いは差異注記に留めた。 追記（v2 r1、2026-12-08）: 原典（コメント 4203589085）と 1 行ずつ照合し、原典の語句が落ちていた 3 件を原典の全文に差し替えた：FR-029（「普遍化のため」「SPEC ファイル本文」）、AC-010（原典の When「キャッシュを確認」）、AC-016（原典の Given「dry-run で問題なし」）。この 2 件の受け入れ基準は原典の Given／When／Then の形のまま書いた。ほかの受け入れ基準は、原典の Given／When／Then を文につないだ形（語句の欠落なし）のままである。2026-08-13 Addendum（FR-022a〜k、AC-046〜AC-058）は原典が英語で、本ファイルは日本語訳である（欠落なし）。 追記（v3 r1、2026-12-09）: 原典に同じ ID の無い行（受け入れ基準、FR 群 G）を含む全 151 行を、原典（Issue #1930 のコメント 4203589085 と、Issue #4250・#4390・#4613・#4838・#7825 の本文、Issue #1714 のコメント 4087835865）の箇条と突き合わせ、語句が落ちていた 4 件を原典の全文に差し替えた：AC-005（原典の Given「のみ必要」と When「それぞれ」）、AC-007（原典の Given「SPEC 2001」）、FR-056（元 Issue #4390 の AC-1 の第 2 文）、FR-065（元 Issue #4838 の AC-3 の再実行の文）。AC-005・AC-007 は原典の Given／When／Then の形のまま書いた。エッジケース 2 項目と対象外 3 項目の、落ちていた語句も原典どおりに戻した。
>
> 位置づけ（2026-12-07、#8149）：#1930 は未判定リストで「統治面の後継は仕様のファイル管理（spec-management、#8148）」とされ、振る舞い面の置き場が決まっていなかった。現行コードとの照合で、`issue.spec.*` の操作群と Issue キャッシュは製品機能として残っており、所有する仕様ファイルが specs/ に無いことを確認した（`crates/gwt/src/cli/operation_catalog.rs:558-598` に 11 operation、`crates/gwt-github/src/`、`crates/gwt/src/cli/issue_spec/`）。本ファイルはその振る舞い面を所有する。「SPEC の正本をどこに置くか」は spec-management が所有し、本ファイルは定めない。
>
> 差異注記（2026-12-07 の照合。行番号は develop `769b81f8689b` で確認）：
> (1) 正本の所在。原典は GitHub Issue を SPEC の唯一の真実とし、ローカル `specs/` の完全廃止を目的に掲げる（目的、FR-043、AC-017、AC-042）。gwt 自身の仕様については spec-management（#8148）がこれを置き換え、`specs/` が正本になった。該当箇所は原典の記録として残す。製品コードに `specs/` の仕様ファイルを読む経路はまだ無く（`crates/`・`scripts/`・`.github/` の参照は、旧 `specs/SPEC-N` の移行と除外規則、初期化時のディレクトリ作成 `crates/gwt-git/src/repository.rs:463`、テストの除外指定のみ）、`issue.spec.*` が動作する。
> (2) FR-053 と AC-027（起動時以外の背景同期をしない）は現行コードで守られていない。Issue Monitor の scan が、TTL 15 分を過ぎるたびに Issue キャッシュを更新する（`crates/gwt/src/issue_cache.rs:36`、`crates/gwt/src/issue_monitor_worker.rs:2448`・`:2655`、出典は Issue #4087 の AC-4）。#1930 の 2026-07-28 の棚卸しコメントは「衝突していない」としていたが、その後の変更で衝突している。FR-053 を取り下げるか適用範囲を限定するかの判断は未了。（決着、2026-12-25：控えは期限で読み直す形に決まり（設計者議論の結論の採用 2026-12-13、裁定33）、FR-053 と AC-027 に置き換えを明記した）
> (3) 操作の形。原典は `gwt issue spec ...` の引数形式で書かれている。現行は `gwtd` の JSON operation（`issue.spec.create`／`edit`／`pull`／`list`／`read`／`repair`／`section`）で、原典に無い `issue.spec.audit`／`rename`／`lint`／`inspection.complete` が加わっている。この 4 つの契約は本ファイルに未記載。（決着、2026-12-25：FR-071〜FR-074 に書いた）
> (4) キャッシュの配置。原典は `~/.gwt/cache/issues/<n>/`（FR-020）。現行はリポジトリごとの `~/.gwt/cache/issues/<repo-hash>/<n>/`（`crates/gwt-github/src/cache.rs:9`、`crates/gwt/src/issue_cache.rs:219`）。
> (5) マイグレーション（FR-018、FR-040〜FR-045）。`crates/gwt-github/src/migration.rs` は残るが、`crates/gwt/src` に `migrate-specs` の呼び出しは見つからない（grep 0 件）。operation として提供されているかは未確認。
> (6) FR 群 D のスキル名（`gwt-spec-design`／`gwt-spec-plan`／`gwt-spec-build`／`gwt-issue`）は原典時点のもので、現行の公開スキルは `gwt-discussion`／`gwt-plan-spec`／`gwt-execute` などに変わっている。スキル側の契約は skill-system-and-hooks（#1935）が所有する。
> (7) 上記以外の FR が現行コードで成り立つかは、1 件ずつは確認していない。
>
> (8) 後続の修正 Issue との関係（2026-12-08 の束ね。行番号は develop `4d3b35c381bc` で確認）。次の記述は原典（#1930）の記録として残すが、後続の Issue が定めた FR 群 G が優先する。エッジケース「マーカーが壊れた場合はバックアップから再構築、`history/` に 3 世代」と FR-017 は、FR-058・FR-064・FR-068 が現行の修復の形を定める（`history/` のバックアップは `crates/gwt-github/src` に見つからない）。エッジケース「コメントが手動削除された場合は空として再初期化」は、FR-061〜FR-063 が置き換える（再初期化せず、欠落した comment ID つきで報告する）。エッジケース「同時編集は last-write-wins、楽観ロックは導入しない」、対象外の「楽観ロック／OCC」、FR-023 の「競合時は last-write-wins」は、FR-059・FR-060 が置き換える（同じ host の gwt writer を直列化し、fresh な全文比較と guarded rollback で守る。真の CAS と、跨 Host・外部 writer・通信結果不明の場合の原子性は、引き続き対象外）。FR-026（プロセス内の直列化）は、FR-059 が host 内の gwt writer の間へ広げる。FR-012 と AC-006（存在しないセクションは可用セクション一覧つきで失敗）は、索引が健全な場合に限り、索引の参照先が失われている場合は FR-062 による。エッジケース「コメント 50 件上限」は、Issue #4613 の着地コメントが「全コメントのページを取得する」と述べており合わないが、取得経路のページングの行までは確かめていない。
>
> 束ね（2026-12-08 実施、#8149）：#4250・#4390・#4613・#4838・#7825 の受け入れ基準のうち、現行コードで確かめられたものを FR-054〜FR-069・AC-059〜AC-076 として転記した（MIGRATION.md「未判定リストの再判定」）。#1714 はキャッシュの厳密な lookup（FR-070）だけを転記した（linkage の部分は git/github-issue-pr-browsing へ束ね済み。#1714 は supersedes_issues に加えていない）。#1327 は追記なしの束ねで、supersedes_issues に加えた。
>
> 転記しなかったもの（判断待ち。材料は元 Issue と現行コード）：#4250 の AC-4（create 直後の readback 検証。現行の `create_spec` に見つからない）と AC-2 の「受理した param 名と期待する param 名をエラーに含める」（確かめられない）。#4390 の AC-3・AC-4（ラベルによる header 書き込みの防止、書き込み時の index 書式検証。現行に見つからない）。#1714 の FR-008（`since` の差分更新・プロジェクトを開いたときの自動フル同期・手動の差分／フルの 3 戦略。現行は「空なら同期／TTL 15 分切れなら同期／無条件の一括／1 件だけ」）と、シナリオ 7（失敗時は古いキャッシュを返す。FR-022e・AC-050 の fail closed と逆で、そちらが新しい）。#4250 の AC-5 は monitor/issue-auto-improve-monitor の持ち分。一回限りの実測と、テスト・PR の証跡だけの受け入れ基準（#4613 の AC-6、#4838 の AC-6・AC-7、#7825 の AC-4 の証跡部分）は転記の対象にしていない。

## 目的と対象範囲

gwt が管理する SPEC は過去 3 度にわたり保管場所を変えてきた。

1. ローカルファイル（初期）— `specs/SPEC-{N}/*.md`
2. GitHub Issue（第 2 期）— `gwt-spec` ラベル付き Issue ＋「1 アーティファクト = 1 コメント」形式
3. ローカルファイル（原典時点の現行）— `specs/SPEC-{N}/*.md` に再度戻された

第 2 期から第 3 期への移行理由は、`gh` CLI 経由の API 呼び出しが頻繁にレートリミットに到達したことだった。1 SPEC の読み込みに `gh issue view` ＋ `gh issue comment list` ＋各コメント fetch が必要で、1 SPEC あたり 7〜9 API call、11 SPEC で 80 call 規模の突発トラフィックが発生していた。

本仕様は第 4 期として、GitHub Issue を SPEC の唯一の真実（SOT）とする（差異注記 (1) 参照）。次を満たすことを目的とする。

- 1 SPEC の読み取りを GraphQL 1 回の API コールに圧縮する。
- エージェントが SPEC を参照するときのコンテキスト注入トークンをセクション粒度に限定する。
- Issue 本文 64 KiB 上限に対して、ハイブリッド・ストレージ（本文＋コメント）で安全に収まる。
- ローカル `specs/SPEC-*/` ディレクトリは完全に廃止し、作業ツリーの汚染をゼロにする（差異注記 (1) 参照）。
- CLI は `gwt` バイナリのサブコマンドとして配信され、他プロジェクトでも追加インストール不要。
- エージェント向けの canonical path を gwt CLI ＋ local cache に固定し、Bash からの direct `gh issue`／`gh pr`／Issue/PR 系 `gh api` を前提にしない。

本仕様は canonical SPEC storage、cache layout、section edit semantics、startup sync、CLI surface の owner である（2026-04-15 Frontend Migration Note）。GUI 側の SPEC 閲覧・編集・起動導線は `gwt issue spec ...` と `~/.gwt/cache/issues/` を再利用し、parallel storage や direct GitHub API render path を増やしてはならない。GUI Knowledge Bridge の presentation／interaction は #2017 が、Issue/PR cache visibility は #1938 が owner である（2026-05-10 owner reconciliation）。

## 対象外

- GitHub Projects との自動連携（将来 SPEC で検討）
- GraphQL mutation による本文編集（REST PATCH で十分）
- 楽観ロック / OCC（将来 SPEC で検討）
- 複数リポジトリ横断の SPEC 管理
- 過去 commit メッセージや既にマージ済み PR 本文の書き換え（git 履歴は不変）
- Webhook 駆動のリアルタイム同期
- Issue コメントへの CI/bot 投稿との共存設計（汎用 `gwt-issue` 側で対応）
- REST ETag migration、linked pull request conditional transport、shared transport cache schema（2026-08-13 Addendum）
- SPEC の正本の所在と仕様ファイルの形式・変更手続き（spec-management が所有。位置づけ参照）

## 用語

- **セクション（artifact）**：SPEC を構成する単位（spec／plan／tasks／research／data-model／quickstart／contracts/*）。本文またはコメントに置かれる。
- **index マップ**：Issue 本文の `<!-- sections: ... -->`。各セクションが `body` か `comment:<comment_id>` のどちらにあるかを記録する。
- **ハイブリッド・ストレージ**：セクションを Issue 本文とコメントに分けて置く方式。
- **昇格**：本文側のセクションをコメントへ移すこと。
- **authoritative validation receipt**：キャッシュ済みの Issue スナップショットが、成功したリモート検証で観測した本文とコメントの全体を含むことを示す専用 sidecar（2026-08-13 Addendum）。
- **revalidation**：期限切れの receipt が現在のリモート状態をまだ表しているかを確かめること。
- **lightweight probe**：本文やコメントを転送する前に、リモートの更新メタデータだけを取得する要求。

## 振る舞い

### US-1 (P0): 単一 API コールでの SPEC 読み取り — 実装済み

gwt エージェントとして、1 SPEC の全アーティファクトを 1 回の GitHub API コールで取得できてほしい。これにより API レートリミットが実運用で発生しない。

### US-2 (P0): セクション粒度の読み取り — 実装済み

gwt エージェントとして、SPEC の特定セクションだけを読み取れてほしい。これによりエージェントのコンテキストに不要なアーティファクトが注入されず、トークン消費が最小化される。

### US-3 (P0): セクション単位の書き込み — 実装済み

gwt エージェントとして、SPEC の特定セクションだけを書き換えられてほしい。これにより tasks チェック 1 つのために SPEC 全体を PATCH する事故が起きない。

### US-4 (P0): 本文 64 KiB 上限の自動回避（ハイブリッド昇格）— 実装済み

SPEC 作成者として、SPEC が大きくなっても本文の文字数上限で壊れないでほしい。これにより長大な plan や research を含む SPEC も問題なく運用できる。

### US-5 (P0): 既存 11 SPEC の一括マイグレーション — 実装済み（差異注記 (5) 参照）

プロジェクトオーナーとして、`specs/SPEC-1`〜`SPEC-11` を 1 回のコマンドで Issue 化し、その後ローカル SPEC ディレクトリを完全廃止したい。これにより二重管理の期間をゼロにできる。

### US-6 (P0): 既存スキル群のインプレース更新 — 実装済み（差異注記 (6) 参照）

gwt エージェントとして、公開スキルから Issue 経路で SPEC を扱ってほしい。これによりユーザーの `/gwt:*` 呼び出し習慣を壊さず、ローカル SPEC ファイルを再導入しない。

### US-7 (P1): gwt 起動時の自動インデックス更新 — 実装済み（差異注記 (2) 参照）

gwt 利用者として、`gwt` 起動時に最新の SPEC 一覧が自動で取り込まれ、`gwt-search --specs` がすぐに機能してほしい。これにより他のメンバーが GitHub で作成した SPEC を意識せず検索できる。

### US-8 (P1): TUI からの SPEC 操作 — owner 分割済み

gwt 利用者として、UI から SPEC の一覧・詳細・ラベル変更ができてほしい。これにより CLI を意識せず GUI 的に運用できる。画面側は #2017／#1938 が owner である。

### US-9 (P1): GUI Knowledge Bridge から SPEC を cache-backed に操作する — owner 分割済み

gwt GUI 利用者として、canvas 上の SPEC bridge window から SPEC を section-granular に扱えてほしい。これにより direct `gh` を使わず CLI と同じ canonical workflow を共有できる。

### US-012: Issue キャッシュの資源ごとの鮮度（2026-08-13 Addendum）

Issue、そのコメント、linked pull request を読むエージェントとして、キャッシュが限られた鮮度の窓の中でだけ再利用されてほしい。これにより、明示的な更新をしなくても外部の状態変化が見え、不要な本文の転送も避けられる。

背景：単票の読み取りはキャッシュがあれば無期限に新鮮として扱っていた一方、一括更新には 15 分の TTL があった。linked pull request のキャッシュは、書き込みのたびに資源全体を置き換えるため自己検証的である。

### エッジケース

- Issue 本文が手動編集でセクションマーカーが壊れた場合 — `gwt issue spec <n> --repair` でバックアップから再構築する。バックアップは直近 3 世代の本文を cache 内 `history/` に持つ。
- コメントがユーザーにより手動削除された場合 — index マップの `comment:<id>` 参照が 404 になる。`--repair` で該当セクションを空として再初期化し、警告を表示する。
- 同一 SPEC を複数エージェントが同時編集 — last-write-wins。`updated_at` 比較で事後検知し、競合発生時は後勝ちエージェントの stderr に警告する。楽観ロックは初期バージョンでは導入しない。
- コメント 50 件超の SPEC — GraphQL ページングが必要。初期バージョンは 50 件上限を警告付きで強制し、50 件超は `--repair` で圧縮を提案する。
- GraphQL レート制限（1 時間 5000 ポイント）— 1 SPEC あたり 1 ポイント換算で、通常使用では到達しない。バッチ `pull --all` は 200 SPEC 以下を想定する。
- ネットワーク未接続 — 読み取りは cache を返し 0 API コール。書き込みは明示エラー終了（キューイングしない）。
- `gh auth` 未認証 — 最初の CLI 実行時にエラーメッセージと `gh auth login` への誘導を表示する。
- Issue の転送・番号付け替え — GitHub Issue は転送できないため考慮不要。ただしリポジトリ移動時は `gwt issue migrate-repo` のような別経路が必要（本 SPEC では対応しない）。
- マイグレーション途中失敗 — `migration-report.json` にスナップショットを書き続ける。再実行時は既作成 Issue を検出してスキップする。
- マイグレーション後の commit/PR 本文に残る旧 SPEC-N 参照 — git 履歴は書き換えず、README/CLAUDE.md/AGENTS.md/現行 tasks 等の *現在* 参照されるドキュメントのみ自動置換。過去履歴内の参照は古い ID として残す。
- Issue validation sidecar が無い・読めない・不正・generation が不安定な場合は未検証として扱い、無条件の全件取得を要する（Addendum）。
- 検証時刻が現在時刻より未来の sidecar は新鮮ではなく、リモートでの再検証を要する（Addendum）。
- linked pull request の更新失敗は Issue 内容のキャッシュに影響しないが、linked pull request の読み取りは失敗する（Addendum）。
- Issue メタデータの probe 失敗では freshness receipt を更新しない（Addendum）。
- キャッシュ書き込みは常に Issue sidecar を無効化する。新しい validation generation が成立するのは、リモート検証の成功に加えて、期待スナップショットと必要な index の確認が済んだときだけである（Addendum）。

## 機能要件

### FR 群 A: ストレージと本文フォーマット

- **FR-001**: 旧形式の SPEC Issue は本文の既存ヘッダー（FR-002 または旧形式の ID）で識別する。裁定69 によりラベルでの識別・進捗管理を廃止する。仕様ファイルの状態には既存の status を用いる。
  - 廃止済み（裁定69） 1 SPEC = 1 GitHub Issue、`gwt-spec` ラベル必須、`phase/{draft|planning|implementation|review|done}` のいずれか 1 つを付与。
- **FR-002**: Issue 本文先頭に HTML コメントでメタヘッダ `<!-- gwt-spec id=<issue_number> version=1 -->` を持つ。
- **FR-003**: Issue 本文に `<!-- sections: ... -->` の index マップを持ち、各セクションが `body` または `comment:<comment_id>` にマップされる。
- **FR-004**: 各セクションの境界は HTML コメント `<!-- artifact:<name> BEGIN -->`／`<!-- artifact:<name> END -->` のペアで囲む（本文側・コメント側ともに）。
- **FR-005**: 配置の既定は `spec=body`、`tasks=body`、`plan=comment`、`research=comment`、`data-model=comment`、`quickstart=comment`、`contracts/*=comment`。
- **FR-006**: セクション書き込み時、そのセクション単独サイズが 16 KiB を超える場合は自動的に本文 → コメントへ昇格する。
- **FR-007**: Issue 本文全体が 60 KiB を超える書き込みは、最も大きい body 側セクションをコメント昇格させてリトライする。
- **FR-008**: `tasks` セクションの本文内表記は GitHub Task List チェックボックス `- [ ] T-001 ...` を標準とし、in-progress／blocked は行末 `[in-progress @agent-name]` のインラインタグで表現する。

### FR 群 B: CLI 層（差異注記 (3) 参照）

- **FR-010**: `gwt` バイナリは引数無しで従来通り TUI を起動し、引数あり（`gwt issue ...` 等）ではサブコマンド CLI モードに入る。
- **FR-011**: `gwt issue spec <n>` は全セクションを stdout に出力する（本文とコメントをセクション順に並べた展開結果）。
- **FR-012**: `gwt issue spec <n> --section <name>` は指定セクションのみを出力する。存在しなければ非ゼロ終了し、stderr に可用セクション一覧を出す。
- **FR-013**: `gwt issue spec <n> --edit <section> -f <file>` は指定セクションだけを書き換える。`-f -` で stdin 読み込みを許可する。
- **FR-014**: 一覧は状態指定を受け付け、Issue 本文をページごとに取得して SPEC を識別する。
  - 廃止済み（裁定69） `gwt issue spec list [--phase=<p>] [--label=<l>]` は GraphQL 1 回で `gwt-spec` Issue を列挙する。
- **FR-015**: 作成時はセクションを自動配分し、利用者が指定したラベルだけを渡す。
  - 廃止済み（裁定69） `gwt issue spec create --title <t> -f <body_file>` は新規 SPEC Issue を作成し、セクションを自動配分した上で `phase/draft` ラベルを付与する。
- **FR-016**: 一括取得は本文で識別した SPEC Issue の差分を対象とする。
  - 廃止済み（裁定69） `gwt issue spec pull [--all | <n>...]` は cache を強制更新する。`--all` は `gwt-spec` ラベル全件を対象にし、差分がある Issue のみ更新する。
- **FR-017**: `gwt issue spec repair <n>` は cache／index マップを Issue の実状から再構築する。
- **FR-018**: `gwt issue migrate-specs [--dry-run | --execute] [--rollback]` は `specs/SPEC-*/` を Issue 化する。（差異注記 (5) 参照）（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **FR-019**: エージェント向けの SPEC/Issue canonical surface は `gwt issue spec ...`、`gwt issue spec pull ...`、`gwt-search`、`~/.gwt/cache/issues/` とする。Bash tool からの direct `gh issue`、`gh pr`、Issue/PR-oriented `gh api` はサポート対象外であり、managed hooks により block され得る。GitHub API／`gh` CLI の利用は `gwt-github` と gwt-managed workflow の内部実装詳細としてのみ許容する。
- **FR-019a**: `gwt pr *` が未実装の間、PR automation は dedicated gwt-managed workflow が担う。direct Bash `gh pr` は canonical agent surface ではない。
- **FR-019b**: GUI の SPEC bridge surface（#2010 owner。分割後は #2017）は、本仕様が定義する cache layout、SpecOps、section-granular read/write/repair semantics をそのまま再利用しなければならない。GUI presentation は独自化してよいが、parallel SPEC storage や direct GitHub render path を追加してはならない。（置き換え、2026-12-25 に明記：画面の SPEC の閲覧は、`specs/` のファイルの読み取り専用の投影とする（設計者議論の結論の採用 2026-12-13、裁定22。specs/gui/knowledge-bridge-window.md FR-040・FR-041）。画面から書き換える・修復する部分は廃止済み。削除せず明記して残す）
- **FR-019c**: GUI に可視化される refresh／update／repair の結果は `GitHub API -> cache -> GUI` の一方向フローに従わなければならない。GUI は raw API response を直接レンダリングせず、sync 完了後に cache を再読込する。

### FR 群 C: キャッシュと API 層

- **FR-020**: キャッシュルートは `~/.gwt/cache/issues/` とし、1 Issue あたり `<n>/{body.md, meta.json, sections/*.md, comments/<cid>.md, history/}` の構造を持つ。（差異注記 (4) 参照）
- **FR-021**: `meta.json` は `{ id, title, updated_at, etag (optional), labels, sections: { name -> body|comment:<cid> } }` を保持する。
- **FR-022**: 読み取りフローは GraphQL 1 呼び出しで `{ issue.body, issue.updatedAt, comments.nodes[] }` を取得し、`updatedAt` 比較で更新なしならキャッシュを返す。
- **FR-022a**: Issue 詳細とコメントの読み取りは、Issue ごとの専用 sidecar `issue-validation.json`（`{ version, generation, validated_at }`）を共有し、既存の cache policy と同じ 15 分の TTL を使う。
- **FR-022b**: linked pull request の読み取りは、linked pull request のキャッシュファイルを独立した freshness receipt として使い、同じ TTL を適用する。
- **FR-022c**: 条件つきの Issue 再検証は、まずリモートの更新時刻だけを要求する。その値がキャッシュ済みの更新時刻と異なる場合に限り、本文・ラベル・状態・コメントを取得してよい。
- **FR-022d**: not-modified の結果では、キャッシュ内容を保持し、キャッシュ済みスナップショットが probe したスナップショットと一致している場合に限って Issue validation sidecar を更新する。
- **FR-022e**: 再検証のエラーは fail closed とし、古いキャッシュへのフォールバックをしない。
- **FR-022f**: 明示的な refresh は無条件のままとし、TTL と条件つき probe を迂回する。
- **FR-022g**: 既存の `meta.json`、Issue の本文／コメントファイル、linked pull request の直列化形式は互換を保つ。既存キャッシュに移行は不要で、新しい sidecar が無い場合は無条件の自己修復 fetch が 1 回走る。
- **FR-022h**: すべての `Cache::write_snapshot` とラベルのみのメタデータ書き込みは、書き込みの前後で Issue validation sidecar を無効化する。失敗または部分的な書き込みでは receipt を不在のままにする。
- **FR-022i**: 新鮮で安定した sidecar はキャッシュの再利用を許す。有効だが期限切れの sidecar は条件つき再検証を許す。無い・読めない・不正・generation が不安定な sidecar は無条件の全件取得を要する。
- **FR-022j**: reader がキャッシュ済み Issue を返してよいのは、エントリの読み込みの前後で receipt の generation が厳密に同じ場合だけである。receipt の更新は新しい一意の generation を使い、現在のキャッシュ済みスナップショットが検証済みスナップショットと一致することを確認する。
- **FR-022k**: 変更あり、または未検証の Issue キャッシュ読み取りでは、必要なキャッシュ書き込みと Issue index の再構築が成功した後にだけ sidecar を更新する。再構築に失敗した場合は receipt を不在のままにし、次の読み取りで再試行させる。
- **FR-023**: 書き込みフローは (1) 最新取得 (2) 本文 or コメントの該当セクションを置換 (3) PATCH (4) cache atomic 更新、の 4 段階で行い、競合時は last-write-wins。
- **FR-024**: REST API は `https://api.github.com`、GraphQL API は `https://api.github.com/graphql` を使用し、認証は `gh auth token` で取得した PAT を使う。
- **FR-025**: 書き込みは REST PATCH のみ（本文 `/repos/:o/:r/issues/:n`、コメント `/repos/:o/:r/issues/comments/:cid`）。新規コメント作成は REST POST `/repos/:o/:r/issues/:n/comments`。
- **FR-026**: 同一 Issue に対する書き込みは CLI プロセス内でシリアライズする（キャッシュの Flock で保護）。

### FR 群 D: スキルとワークフロー統合・ユーザー言語（差異注記 (6) 参照）

- **FR-029**: 本スキル（`gwt-spec-design` / `gwt-spec-plan` / `gwt-spec-build` / `gwt issue migrate-specs`）は、Issue タイトル・本文・コメント・自動挿入テキストを **実行時のユーザー言語**（LLM とユーザーが対話している言語）で生成する。スキル本体（SKILL.md・スクリプト・コード・コメント）は普遍化のため英語で記述してよいが、出力（ユーザー目線の成果物）はハードコードせずユーザー言語に従う。SPEC ファイル本文の翻訳が必要な場合も同原則に従う。
- **FR-030**: `gwt-spec-design` は `gwt issue spec create` を呼び出して新規 SPEC を作成し、ローカルファイルを作成しない。（読み替え、2026-12-25：仕様をファイルで持つプロジェクト（gwt 自身を含む）では、仕様は `specs/` のファイルに書き、Issue には作らない（specs/skills/spec-registration-skill.md FR-015〜FR-020）。本行は、仕様を Issue で持つプロジェクトにだけ当てはまる）
- **FR-031**: `gwt-spec-plan` は `gwt issue spec <n> --section spec` で読み取り、`--edit plan/tasks/research/data-model/quickstart/contract/*` で書き込む。
- **FR-032**: `gwt-spec-build` は tasks のチェックを `gwt issue spec <n> --edit tasks` で反映する。
- **FR-033**: `gwt-arch-review` は `gwt issue spec list` と個別セクション取得を組み合わせて全 SPEC の横断分析を行う。
- **FR-034**: `gwt-search` は ChromaDB の対象ディレクトリを `~/.gwt/cache/issues/` に切り替え、各チャンクに `type=spec` または `type=issue` のメタデータを付与する。
- **FR-035**: `gwt-issue` スキルは汎用 Issue 用途を維持し、SPEC 固有の処理は `gwt issue spec` サブコマンドに委譲する。
- **FR-036**: `gwt-spec-to-issue-migration` スキルは廃止し、新 `gwt issue migrate-specs` のドキュメントとして再構成する。
- **FR-037**: `.claude/scripts/spec_artifact.py` は削除される。

### FR 群 E: マイグレーション（差異注記 (5) 参照）

- **FR-040**: `gwt issue migrate-specs --dry-run` は作成予定 Issue 件数、推定 API コール総数、推定所要時間、本文／コメント配分プレビューを出力する。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **FR-041**: `--execute` は各 SPEC について Issue 作成 → 必要数のコメント作成 → index マップを含む本文の最終 PATCH、を 1 SPEC あたり 6 API コール以下で実行する。バースト回避のため各 SPEC 間に 2 秒スリープを入れる。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **FR-042**: マイグレーション中、各 SPEC の結果を `migration-report.json` に逐次追記する。再実行時は成功済みをスキップする（冪等）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **FR-043**: 全 SPEC 成功後、`git rm -rf specs/`／`.claude/scripts/spec_artifact.py` 削除／`.gitignore` への `specs/` 追加／README・CLAUDE.md・AGENTS.md 内の `specs/SPEC-N` 参照の `#<issue>` への自動置換、を一括実行する。（差異注記 (1) 参照）（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **FR-044**: `--rollback` は `migration-report.json` を元に、作成済み Issue を `[ABANDONED by migration rollback]` タイトル接頭辞付きでクローズし、ローカル `specs/` を git から復旧する。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **FR-045**: マイグレーションは自身（SPEC-12）を含めて実行でき、SPEC-12 もマイグレーション対象の 1 つとして Issue 化される。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）

### FR 群 F: 起動時インデックス

- **FR-050**: 一覧の更新時は更新日時の差分により必要な SPEC だけを取得する。
  - 廃止済み（裁定69） `gwt` 起動時に `gwt-spec` ラベルの Issue リストを GraphQL 1 回で取得し、`updated_at` 差分があるものだけ `pull` して cache を更新する。
- **FR-051**: 起動時同期はバックグラウンドスレッドで実行され、TUI 起動自体はブロックしない。
- **FR-052**: ネットワーク未接続・認証失敗時は cache のみで起動し、警告を `~/.gwt/logs/` に記録する。
- **FR-053**: 起動時以外のバックグラウンド自動同期は行わない。明示的に `gwt issue spec pull --all` を呼んだときのみ更新する。（現行コードでは守られていない。差異注記 (2) 参照）（置き換え、2026-12-25 に明記：課題の控えは有限の期限を持ち、期限に達したら読み直す。起動のとき以外の自動の読み直しを行わない、という定めは廃止済み。後継は specs/core/cache-freshness-contract.md FR-007・FR-123。いまの期限は 15 分。削除せず明記して残す）

### FR 群 G: 後続の修正 Issue が定めた契約（2026-12-08 に束ね。差異注記 (8) 参照）

`issue.spec.create` の本文（Issue #4250）:

- **FR-054**: `issue.spec.create` に本文を渡すと、`spec` section として書き込まれる。マーカーの無い本文を捨てて空の SPEC を作らない（元 Issue #4250 の AC-1）。
- **FR-055**: 本文を伴わない `issue.spec.create` は拒否する。無指定での空作成を許さず、`ok:true` で空の SPEC を作らない（元 Issue #4250 の AC-2・AC-3）。

索引の形式不正と修復経路（Issue #4390）:

- **FR-056**: `sections` index の形式不正を検出したとき、`issue.edit` を拒否しない。本文の全置換は index の正否に依存しない操作であり、「壊れているから直せない」は閉路である（元 Issue #4390 の AC-1）。
- **FR-057**: 不正 index の Issue でも `issue.comment` を拒否しない。コメントは本文と独立しており、index の正否に依存しない（元 Issue #4390 の AC-7）。
- **FR-058**: `issue.spec.repair` は spec section の無い Issue も扱える（元 Issue #4390 の AC-2）。

section 書き込みの索引整合性（Issue #4613）:

- **FR-059**: section の書き込みでは、索引の更新と comment の作成・削除が、片方だけ成立した状態を残さない。保証範囲は host-local に限る（host 内 gwt writer の直列化 + fresh 全文比較 + guarded rollback）。跨 Host／外部 writer／通信結果不明のケースは対象外である（元 Issue #4613 の AC-1）。
- **FR-060**: section 操作は、取得時の index 全体をそのまま書き戻さない。index の更新は、読み取った時点から変化していないことを確認したうえで行う。GitHub の Issue PATCH には conditional mutation／CAS の契約が無いため、FR-059 と同じ host-local の範囲で満たす（元 Issue #4613 の AC-2）。
- **FR-061**: section 書き込みの後、索引が指す全 entry が実在することを確認し、1 つでも解決できなければその旨を明示的に報告する。`readback verified` は、索引が指す先の comment が実在することまで確認した結果である（元 Issue #4613 の AC-2b・AC-3）。
- **FR-062**: 索引が指す comment が存在しない場合、`issue.spec.section` は `section 'X' not found` ではなく、「索引は存在するが参照先が失われている」と区別できる文面を返す。欠落している comment ID を文面に含める（元 Issue #4613 の AC-4）。
- **FR-063**: 索引に載っていない `<!-- artifact:<section> BEGIN part=n/m -->` 形式の comment が存在する場合、`issue.spec.lint` がそれを検出して報告する。人手で comment を探す必要をなくす（元 Issue #4613 の AC-5。置き場所は着地コメント 5779675102 の `issue.spec.lint`）。

repair の自己拒否の解消と edit の結果契約（Issue #4838）:

- **FR-064**: `issue.spec.repair` は、マーカーが壊れた SPEC に対して実行できる。整合性チェックで自分自身を拒否しない（元 Issue #4838 の AC-1）。
- **FR-065**: `issue.spec.edit` が `ok:false` を返すのは、書き込みが成立していない場合だけである。書き込みの確定点（cleanup 開始）より後の失敗（最終 fetch の失敗など）は `ok:false` にせず、「書き込み済み・確認未了」と区別できる結果（例: `outcome: committed_unverified`）で返す。`ok:false` の後に同じ edit を再実行しても SPEC は壊れない（マーカーが二重にならない）。通信結果が不明な場合の厳密な全か無かは保証しない（#4613 の host-local 保証の裁定に従う）（元 Issue #4838 の AC-3、PM 裁定 2026-11-04 で改訂後）。
- **FR-066**: section の本文にマーカーが含まれていた場合、書き込む前に拒否する。拒否文は「マーカーは operation が付けるので本文に含めない」と述べる（元 Issue #4838 の AC-4）。
- **FR-067**: SPEC のマーカーが壊れている Issue は `issue.monitor.status` から観測でき、`needs_human_reason` にその旨が出る（元 Issue #4838 の AC-5）。

見出しの無い本文の包み直し（Issue #7825）:

- **FR-068**: 見出し（`<!-- gwt-spec id=... -->`）と区画の目次（`<!-- sections: -->`）を持たない gwt-spec Issue の本文を、内容を変えずに spec 区画として包み、区画の目次を付けられる。読み返しで内容の一致を確認する。操作は `issue.spec.repair` の `wrap_body` である（元 Issue #7825 の AC-1。as-built の形は PR #7964）。
- **FR-069**: 見出しの無い SPEC に `issue.spec.edit` を実行したときのエラーは、原因（区画の目次が無い）と、使うべき操作を示す。途中で残ったコメントを片付ける手段も示す（元 Issue #7825 の AC-3）。

Issue キャッシュの厳密な lookup（Issue #1714 のキャッシュ部分）:

- **FR-070**: Issue のキャッシュは、Issue 番号から Issue のメタデータを引く厳密な lookup を提供する（元 Issue #1714 の FR-003 の前半）。

点検・改名など 4 つの操作（2026-12-25 追加。現行の実装 `crates/gwt/src/cli/issue_spec/mod.rs` の動作を書いた）:

- **FR-071**: `issue.spec.audit` は、SPEC の `tasks` の区画に、チェック欄の無い作業の行が残っている Issue を挙げる。調べる範囲は、指定が無ければ閉じた Issue とし、開いた Issue と全件も選べる。調べた件数、挙げた件数、`tasks` の無い件数、読めなかった Issue も返す。読むだけで、何も書き換えない（Issue #4146）。
- **FR-072**: `issue.spec.rename` は、Issue の題名だけを変え、変えた結果を控えに反映する。本文と区画は変えない。
- **FR-073**: `issue.spec.lint` は、控えではなく GitHub の Issue を読み直してから、決まった規則で区画を点検する。区画の指定が無ければ `spec`・`plan`・`tasks` を見る。目次が壊れているときは、点検せずに失敗として返す。重大な指摘が 1 件でもあれば失敗とする。指定が無ければ、点検したときの区画の内容の印（ハッシュ）と、指摘の処置の台帳を残す（Issue #4541）。
- **FR-074**: `issue.spec.inspection.complete` は、点検が終わったかを gwt が自分で確かめる。呼び出した側の申告は受け取らない。FR-073 の印が無いときは失敗とする。GitHub から区画を読み直し、印と一致しない、処置の決まっていない重大な指摘がある、または GitHub に届かず控えしか読めないときは、終わったと認めず、理由を返す（Issue #4541）。
- **FR-075**: 空でない区画を丸ごと書き換える `issue.spec.edit` は、元にした文を名乗る（`expected_sha256`）。値は `issue.spec.section` の返事の `data.sha256` で、前後の改行は数えない。今の文と違う時と、値を渡さない時は、何も書かずに断り、読み直してやり直すよう伝える。同じ文をもう一度送った時は通す。`structured` で `replace` を付けない書き換えは、名指しした部分だけを変えるので、値は無くてもよい。GitHub には条件つきの書き込みが無いので、読み直しと書き込みの間のごく短い重なりは、本文の書き込みの直前の読み直しで見る（managed-hooks-v2 AS-0707j-57、59、AC-015）。

## 受け入れ基準

### US-1（原典 受け入れシナリオ 1〜3）

- **AC-001**: 既に `gwt issue spec pull 2001` でキャッシュされた SPEC に対して `gwt issue spec 2001` を実行すると、更新検知のために GraphQL を 1 回実行し、未更新であればキャッシュを使用する（原典 US-1 シナリオ 1）。
- **AC-002**: 未キャッシュの SPEC に対して `gwt issue spec 2001` を実行すると、GraphQL 1 回で Issue 本文と全コメントを取得し、セクション分割してキャッシュに書き出す（原典 US-1 シナリオ 2）。
- **AC-003**: ラベルなしの SPEC Issue もページ境界を越えて列挙する。本文にヘッダーがない通常 Issue を含めない。
  - 廃止済み（裁定69） 11 個の SPEC がある状態で `gwt issue spec list --phase=implementation` を実行すると、GraphQL 1 回でフィルタ済み一覧を返す（原典 US-1 シナリオ 3）。

### US-2

- **AC-004**: SPEC 2001 がキャッシュ済みのとき `gwt issue spec 2001 --section tasks` を実行すると、tasks セクションのみを stdout に出力する（body／comment の配置は透過的）（原典 US-2 シナリオ 1）。
- **AC-005**: Given エージェントが spec と tasks のみ必要、When それぞれ `--section` 指定で取得、Then plan/research/data-model/quickstart は一切読み込まれず、コンテキストサイズは要求セクションの合計サイズに比例する（原典 US-2 シナリオ 2）。
- **AC-006**: 存在しないセクション名を指定すると、非ゼロ終了コードと、利用可能なセクション一覧を stderr に出力する（原典 US-2 シナリオ 3）。

### US-3

- **AC-007**: Given SPEC 2001、When `gwt issue spec 2001 --edit tasks -f new_tasks.md` を実行、Then その他セクション（spec/plan/research/...）は 1 バイトも変更されず、tasks のセクションだけが GitHub 上で更新される（原典 US-3 シナリオ 1）。
- **AC-008**: tasks がハイブリッド配置の本文側にあるとき `--edit tasks` を実行すると、REST PATCH `/repos/:o/:r/issues/:n` が 1 回だけ呼ばれる（原典 US-3 シナリオ 2）。
- **AC-009**: plan がコメント側にあるとき `--edit plan` を実行すると、対応するコメント ID に対して REST PATCH `/repos/:o/:r/issues/comments/:cid` が 1 回だけ呼ばれ、本文側は触らない（原典 US-3 シナリオ 3）。
- **AC-010**: Given 書き込み後、When キャッシュを確認、Then ローカルのセクション分割ファイルと index マップが atomic に更新されている。（原典 US-3 シナリオ 4）。

### US-4

- **AC-011**: 書き込むセクションのサイズが 16 KiB 以下で、そのセクションが本文配置なら、本文のまま維持される（原典 US-4 シナリオ 1）。
- **AC-012**: 書き込むセクションのサイズが 16 KiB を超え、そのセクションが現在本文配置なら、自動的にコメントに昇格され、本文にはプレースホルダと index マップ上の `comment:<id>` 参照が記録される（原典 US-4 シナリオ 2）。
- **AC-013**: Issue 本文全体が 60 KiB を超える書き込みを実行すると、警告と自動昇格（複数セクションの一括退避）が発動し、最終的に本文は 60 KiB 未満に収まる（原典 US-4 シナリオ 3）。
- **AC-014**: GitHub API が 65536 文字上限エラー（422）を返却した場合、CLI は失敗ではなく昇格リトライを 1 回試行する（原典 US-4 シナリオ 4）。

### US-5（差異注記 (1)・(5) 参照）

- **AC-015**: `specs/SPEC-*/` が存在する状態で `gwt issue migrate-specs --dry-run` を実行すると、作成予定の Issue 件数・本文／コメント配分・推定 API コール数を出力し、何も変更しない（原典 US-5 シナリオ 1）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **AC-016**: Given dry-run で問題なし、When `gwt issue migrate-specs --execute` を実行、Then 各 SPEC を順次 Issue 化し、1 SPEC ≤ 6 API call（create + 必要コメント数）を守る。（原典 US-5 シナリオ 2）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **AC-017**: 全 SPEC の Issue 化に成功してマイグレーションが完了すると、`specs/` ディレクトリが `git rm -rf` され、`migration-report.json` に旧 SPEC-N と新 Issue 番号のマッピングが残る（原典 US-5 シナリオ 3）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **AC-018**: マイグレーション途中で失敗した後に次回 `--execute` を実行すると、作成済み Issue をスキップし、未作成の SPEC のみ再試行する（冪等性）（原典 US-5 シナリオ 4）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **AC-019**: マイグレーション完了後、README.md／CLAUDE.md／AGENTS.md／tasks.md 内の `specs/SPEC-N` 参照がすべて `#<issue-number>` に自動置換されている（原典 US-5 シナリオ 5）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）

### US-6（差異注記 (6) 参照）

- **AC-020**: ユーザーが新規作業を登録し、`gwt-register-issue`／`gwt-discussion` が SPEC を必要と判断すると、`gwtd issue spec create` が呼ばれて GitHub Issue が作成される（ローカルファイル作成は発生しない）（原典 US-6 シナリオ 1）。（読み替え、2026-12-25：仕様をファイルで持つプロジェクト（gwt 自身を含む）では、仕様は `specs/` のファイルに書き、Issue には作らない（specs/skills/spec-registration-skill.md FR-015〜FR-020）。本行は、仕様を Issue で持つプロジェクトにだけ当てはまる）
- **AC-021**: 既存 SPEC 上で `gwt-plan-spec` を実行してプラン策定を進めると、`gwtd issue spec <n> --section spec` で spec を読み、`--edit plan/tasks/research/data-model/quickstart` で成果物を書き込む（原典 US-6 シナリオ 2）。（読み替え、2026-12-25：仕様をファイルで持つプロジェクト（gwt 自身を含む）では、仕様は `specs/` のファイルに書き、Issue には作らない（specs/skills/spec-registration-skill.md FR-015〜FR-020）。本行は、仕様を Issue で持つプロジェクトにだけ当てはまる）
- **AC-022**: `gwt-build-spec` を実行してタスク完了時に tasks を更新すると、`gwtd issue spec <n> --edit tasks` 経由でチェックボックスが更新される（原典 US-6 シナリオ 3）。
- **AC-023**: スキルが従来使っていた `.claude/scripts/spec_artifact.py` は、現行の public workflow から参照されない（原典 US-6 シナリオ 4）。

### US-7

- **AC-024**: 一覧の差分から必要なキャッシュだけを更新する。
  - 廃止済み（裁定69） `gwt` の起動初期化フェーズで、1 GraphQL 呼び出しで `gwt-spec` ラベル Issue の更新差分を取得し、必要なものだけ cache を更新する（原典 US-7 シナリオ 1）。
- **AC-025**: cache 更新が発生すると、watcher が差分を ChromaDB のインデックスに反映する（原典 US-7 シナリオ 2）。
- **AC-026**: 起動中にネットワーク未接続の場合、既存 cache を使い、警告をログに記録する（起動は失敗しない）（原典 US-7 シナリオ 3）。
- **AC-027**: 起動時以外の更新は `gwt issue spec pull --all` を手動で叩くことで行う（バックグラウンド同期は行わない）（原典 US-7 シナリオ 4。現行コードでは守られていない。差異注記 (2) 参照）。（置き換え、2026-12-25 に明記：課題の控えは有限の期限を持ち、期限に達したら読み直す。起動のとき以外の自動の読み直しを行わない、という定めは廃止済み。後継は specs/core/cache-freshness-contract.md FR-007・FR-123。いまの期限は 15 分。削除せず明記して残す）

### US-8

- **AC-028**: Knowledge Bridge window で SPEC 一覧を開くと、cache から即座にレンダリングされる（原典 US-8 シナリオ 1。#2017）。
- **AC-029**: SPEC 詳細画面でセクションを切り替えると、cache のセクションファイルを読み取り瞬時に表示する（API コール 0）（原典 US-8 シナリオ 2。#2017）。
- **AC-030**: 画面と CLI に旧フェーズを指定する操作はなく、移行処理もフェーズを書き込まない。
  - 廃止済み（裁定69） フェーズ変更操作を実行すると、managed Issue update path でラベルを更新し、cache の meta.json も反映する（原典 US-8 シナリオ 3。#2017／#1938）。

### US-9

- **AC-031**: GUI SPEC bridge window で一覧または詳細を開くと、data source は `~/.gwt/cache/issues/` と SpecOps／cache path であり、render path で GitHub API を直接呼ばない（原典 US-9 シナリオ 1）。
- **AC-032**: SPEC 詳細画面で spec／plan／tasks などの section を切り替えると、`gwt issue spec <n> --section <name>` と同じ section-granular contract で読み込む（原典 US-9 シナリオ 2）。
- **AC-033**: editable section の保存を実行すると、`gwt issue spec <n> --edit <section>` と同じ write path を通り、対象 section だけが更新された後に GUI が cache を再読込する（原典 US-9 シナリオ 3）。（置き換え、2026-12-25 に明記：画面の SPEC の閲覧は、`specs/` のファイルの読み取り専用の投影とする（設計者議論の結論の採用 2026-12-13、裁定22。specs/gui/knowledge-bridge-window.md FR-040・FR-041）。画面から書き換える・修復する部分は廃止済み。削除せず明記して残す）
- **AC-034**: cache drift または marker 破損の状態で refresh／repair を実行すると、`pull`／`repair` と同じ semantics で cache を更新してから GUI を再描画する（原典 US-9 シナリオ 4）。（置き換え、2026-12-25 に明記：画面の SPEC の閲覧は、`specs/` のファイルの読み取り専用の投影とする（設計者議論の結論の採用 2026-12-13、裁定22。specs/gui/knowledge-bridge-window.md FR-040・FR-041）。画面から書き換える・修復する部分は廃止済み。削除せず明記して残す）

### 成功基準（原典 SC-001〜SC-011）

- **AC-035**: 1 SPEC の全アーティファクト読み取りが旧 7〜9 call から新 1 GraphQL call になる（85% 以上の削減）（原典 SC-001）。
- **AC-036**: 1 SPEC の tasks チェック 1 つの更新が旧 1〜2 call から新 1 REST PATCH call になる（ペイロードも削減）（原典 SC-002）。
- **AC-037**: 11 SPEC 分の再読取（更新無し想定）が旧 77 call 以上から新 1 GraphQL call になる（updatedAt 差分のみ取得）（原典 SC-003）。
- **AC-038**: 新規 6 アーティファクト SPEC の作成が旧 7 call から新 6 call 以下になる（原典 SC-004）。
- **AC-039**: `gwt-spec-build` 実行時の典型的な SPEC コンテキスト注入量が旧 15k〜40k tok/SPEC から新 2k〜6k tok/SPEC になる（原典 SC-005）。
- **AC-040**: `gwt-spec-plan` 実行時が旧 40k 前後から新 8k 前後になる（原典 SC-006）。
- **AC-041**: 任意の大きさの SPEC（plan 40 KiB、research 20 KiB、data-model 20 KiB、quickstart 5 KiB を含むケース）が 422 エラー無しで保存できる。上限に到達しそうなケースは自動昇格で回避される（原典 SC-007）。
- **AC-042**: `gwt issue migrate-specs --execute` の実行中から完了までの間、既存スキル呼び出しが壊れない。完了後、`specs/` ディレクトリが完全に削除され、古い参照がドキュメントに残っていない（原典 SC-008。差異注記 (1) 参照）。（廃止済み、2026-12-25 に明記：gwt の仕様の正本は `specs/` のファイルである（オーナー決定 2026-12-02、specs/core/spec-management.md）。`specs/` を Issue へ移す一括の移行は行わない。移行の向きは逆になり、Issue からファイルへ移す手順は spec-management FR-010 が持つ。削除せず明記して残す）
- **AC-043**: `gwt` を別のプロジェクトに導入した直後から、追加の Python スクリプトを配布することなく `gwt issue spec *` が動作する。別プロジェクトでも同一フォーマットで SPEC を Issue 化できる（原典 SC-009）。
- **AC-044**: SPEC／Issue の read path は `gwt issue spec ...`、`gwt-search`、`~/.gwt/cache/issues/` に揃っており、workflow documentation が direct Bash `gh issue`／`gh pr` を要求しない（原典 SC-010）。
- **AC-045**: GUI SPEC bridge が `gwt issue spec` と同じ cache-backed section contract で list／detail／edit／repair を扱える。GUI／agent-facing guidance が direct `gh issue`／`gh pr` を要求せず、canonical path を維持する（原典 SC-011）。（置き換え、2026-12-25 に明記：画面の SPEC の閲覧は、`specs/` のファイルの読み取り専用の投影とする（設計者議論の結論の採用 2026-12-13、裁定22。specs/gui/knowledge-bridge-window.md FR-040・FR-041）。画面から書き換える・修復する部分は廃止済み。削除せず明記して残す）

### 2026-08-13 Addendum（原典 AS-012-1〜AS-012-10、SC-012〜SC-014）

- **AC-046**: freshness receipt が 15 分以内のキャッシュ済み Issue について、Issue 詳細またはコメントを読むと、ネットワーク要求なしでキャッシュが返る（原典 AS-012-1）。
- **AC-047**: freshness receipt が 15 分より古く、リモートの更新時刻が変わっているキャッシュ済み Issue について、Issue 詳細またはコメントを読むと、軽量な更新 probe が 1 回の全件取得に先行し、更新後のキャッシュが返る（原典 AS-012-2）。
- **AC-048**: freshness receipt が 15 分より古く、リモートの更新時刻が変わっていないキャッシュ済み Issue について、Issue 詳細またはコメントを読むと、キャッシュ済みの本文とコメントが転送なしで再利用され、freshness receipt だけが更新される（原典 AS-012-3）。
- **AC-049**: freshness receipt が 15 分より古いキャッシュ済みの linked pull request を読むと、その資源が独立に更新され、更新後の結果が返る（原典 AS-012-4）。
- **AC-050**: キャッシュが古く、再検証が失敗した場合、対象の読み取りはエラーを返し、古いデータを現在のものとして提示しない（原典 AS-012-5）。
- **AC-051**: validation sidecar が無い・読めない・不正・不安定なキャッシュ済み Issue について、Issue 詳細またはコメントを読むと、キャッシュは未検証として扱われ、キャッシュ内容が再利用される前に無条件の全件取得が行われる（原典 AS-012-6）。
- **AC-052**: 有効だが期限切れ、または未来日付の validation sidecar がある場合、Issue 詳細またはコメントを読むと、キャッシュ済みの更新時刻は条件つき再検証に使ってよいが、リモート確認なしでキャッシュを返さない（原典 AS-012-7）。
- **AC-053**: Issue とコメントの完全なスナップショットを含まない一括またはラベルのみのキャッシュ書き込みが走ると、その書き込みは Issue validation sidecar を無効化し、部分的な内容を新鮮にできない（原典 AS-012-8）。
- **AC-054**: reader がエントリを読み込む間に、並行するキャッシュ writer が validation generation を変更または削除した場合、reader は混在したスナップショットを新鮮なものとして返さず、再検証する（原典 AS-012-9）。
- **AC-055**: 変更されたキャッシュスナップショットで必要な Issue index の再構築が失敗した場合、次の読み取りでは validation receipt が無いため、全件検証と index 再構築が再試行される（原典 AS-012-10）。
- **AC-056**: 自動テストが、fresh、stale-changed、stale-not-modified、failure、receipt の欠落／不正／未来日付／不安定、bulk-partial comments、linked pull request、explicit refresh、index-retry の各経路を証明する（原典 SC-012）。
- **AC-057**: transport テストが、変更なしの条件つき再検証では Issue 本文もコメントも要求・転送しないことを証明する（原典 SC-013）。
- **AC-058**: 既存のキャッシュエントリは移行なしで読める。sidecar の欠落は無条件の全件取得で自己修復し、並行または失敗した書き込みは部分的な内容を新鮮にできない（原典 SC-014）。

### 後続の修正 Issue の受け入れ基準（2026-12-08 に束ね）

- **AC-059**: `issue.spec.create` に本文を渡すと、直後の `issue.spec.section {section:"spec"}` が同じ内容を返す（検証方法：元 Issue #4250 の AC-1）。
- **AC-060**: `body` が無い、または空白だけの `issue.spec.create` は `ok:false` で拒否され、Issue は作られない（検証方法：元 Issue #4250 の AC-2・AC-3）。
- **AC-061**: `sections` index が形式不正の Issue に `issue.edit` で本文を渡すと、拒否されずに本文が置き換わる（検証方法：元 Issue #4390 の AC-1）。
- **AC-062**: `sections` index が形式不正の Issue でも、読み取りと `issue.comment` が拒否されない（検証方法：元 Issue #4390 の AC-7 とクローズ時のコメント）。
- **AC-063**: spec section の無い Issue に `issue.spec.repair` を実行すると、`section 'spec' not found` で止まらずに完了する（検証方法：元 Issue #4390 の AC-2）。
- **AC-064**: 同じ host で、別 section の操作が古い index を持ったまま書き込んでも、先に成功した section の索引は巻き戻らない（検証方法：元 Issue #4613 の AC-1・AC-2 と「原因（特定済み）」の順序）。
- **AC-065**: section の書き込み中に本文が別の writer に書き換えられた場合、新しい index を上書きせずに拒否する（検証方法：元 Issue #4613 の AC-2）。
- **AC-066**: section 書き込みの後に索引の参照が 1 つでも解決できない場合、書き込みは検証済みとして返らず、未解決の entry が ID つきで報告される（検証方法：元 Issue #4613 の AC-2b・AC-3）。
- **AC-067**: 索引が存在しない comment を指す状態で `issue.spec.section` を実行すると、`section 'X' not found` ではなく、欠落している comment ID を含む索引整合性のエラーが返る（検証方法：元 Issue #4613 の AC-4・AC-6）。
- **AC-068**: 索引に載っていない artifact comment がある Issue に `issue.spec.lint` を実行すると、その section、comment ID、part 番号が報告される（検証方法：元 Issue #4613 の AC-5）。
- **AC-069**: マーカーが壊れた SPEC に `issue.spec.repair` を実行すると、索引整合性のエラーで拒否されずに完了する（検証方法：元 Issue #4838 の AC-1）。
- **AC-070**: 修復後に `issue.spec.lint` の索引とマーカーの診断が健全を返し、`issue.spec.edit` が通常どおり動く（検証方法：元 Issue #4838 の AC-2）。
- **AC-071**: 書き込みの確定点より後で最終 fetch または後始末の削除が失敗した場合、結果は `ok:false` ではなく `outcome: committed_unverified` で返る。古い索引へは戻さず、同じ edit を再実行してもマーカーが二重にならない（検証方法：元 Issue #4838 の AC-3 とコメント 6626898273）。
- **AC-072**: マーカーを含む本文で `issue.spec.edit` を実行すると、何も書き込まれないまま拒否され、拒否文が「マーカーは operation が付けるので本文に含めない」と述べる（検証方法：元 Issue #4838 の AC-4）。
- **AC-073**: マーカーが壊れた SPEC が `issue.monitor.status` の行に出て、`needs_human_reason` に破損の内容が入る。修復後はその理由が消える（検証方法：元 Issue #4838 の AC-5 とコメント 6633299463）。
- **AC-074**: 見出しの無い gwt-spec Issue に `issue.spec.repair` を `wrap_body` つきで実行すると、本文が内容を変えずに spec 区画になり、区画の目次が付く。読み返した spec 区画が元の本文と一致する（検証方法：元 Issue #7825 の AC-1・AC-4）。
- **AC-075**: その操作のあと、`issue.spec.edit` で plan／tasks を保存でき、読み返しが一致する（検証方法：元 Issue #7825 の AC-2 の前半・AC-4）。
- **AC-076**: 見出しの無い SPEC に `issue.spec.edit` を実行すると、何も書き込まれないまま拒否され、エラーが原因、使うべき操作、残ったコメントを片付ける手段を示す（検証方法：元 Issue #7825 の AC-3）。
- **AC-077**: `tasks` にチェック欄の無い行がある閉じた Issue と、無い閉じた Issue を置いて `issue.spec.audit` を呼ぶと、前者だけが挙がり、どちらの Issue も変わらない（検証方法：自動テスト。FR-071）。
- **AC-078**: `issue.spec.rename` の後、GitHub と控えの題名が新しくなり、本文は変わらない（検証方法：自動テスト。FR-072）。
- **AC-079**: 点検の後で区画を書き換えると、`issue.spec.inspection.complete` は終わったと認めない。点検を一度もしていない Issue でも認めない（検証方法：自動テスト。FR-073・FR-074）。
- **AC-080**: 同じ文から作った 2 つの書き換えのうち、後の方は断られ、先の文が残る。元にした文を名乗らない書き換えも、空でない区画では断られる。空の区画への書き込みと、同じ文の送り直しは通る（FR-075。検証方法：`a_section_edit_never_replaces_text_its_writer_has_not_seen`）。

## 非機能要件

なし（原典は独立した非機能要件の節を設けず、API コール数の上限や文字数の上限を FR-006・FR-007・FR-022 などの機能要件に統合している）。

## 依存仕様

- 仕様のファイル管理（spec-management、#8148）：SPEC の正本の所在と変更手続きを所有する。本仕様の「GitHub Issue が SPEC の唯一の真実」という前提を、gwt 自身の仕様について置き換えた（差異注記 (1)）。
- GitHub Issue/PR 閲覧（github-issue-pr-browsing、#1938）：Issue/PR cache visibility の owner。同仕様の FR-010 は本仕様の cache 基盤を前提にする。worktree と Issue の linkage store は同仕様の FR-014 が所有する。
- ナレッジブリッジウィンドウ（knowledge-bridge-window、#2017）：GUI の SPEC bridge の presentation／interaction の owner。
- スキルシステムとフック（skill-system-and-hooks、#1935）：スキル側の契約の owner（差異注記 (6)）。
- セマンティック検索基盤（semantic-search-infrastructure、#1939）：キャッシュを対象にした検索インデックスの owner。
- プロジェクトデータディレクトリ（project-data-directory）：`cache/issues/<repo-hash>/<issue-number>/` を本仕様の所有として記載している。

## 設計

原典の research／data-model／tasks の現行分（#1930 のコメントと本文）から。正本の所在に関する記述は差異注記 (1) の対象である。

- GitHub Issue を SPEC の正本とする。レビュー履歴・ラベル・コメント・リモートでの協働状態を保てるためである。
- `~/.gwt/cache/issues/` のローカルキャッシュは投影であり、コンテキストの節約・オフライン読み取り・UI 描画・Chroma の索引に使う。キャッシュは破棄と修復ができ、書き込みの正本として扱わない。
- フェーズの状態は GitHub ラベル 1 つ（`phase/draft`／`phase/planning`／`phase/implementation`／`phase/review`／`phase/done`）で持つ。一覧の絞り込みはこのラベルで行い、遷移時は前のラベルを外してから次を付ける。（廃止、2026-12-26 に明記：仕様の段階をラベルで持たない（裁定69）。削除せず明記して残す）
- セクションの置換は artifact の境界で atomic に行う。任意セクションの欠落は空として扱う。`spec` セクションは計画・実装に進む前に必須とする。
- 読み書きの境界は `crates/gwt-github/src/` の `spec_ops.rs`・`cache.rs`・`sections.rs`・`body.rs` に限る（原典 tasks T-002）。
- GUI は SPEC の描画のために GitHub を直接呼ばず、キャッシュ済みの Issue の投影を使う。
- 退けた代替案：リポジトリ内の SPEC ファイルを正本にする案（GitHub 上の議論・ラベルと正本が分かれるため）、ブラウザ内や GUI だけの SPEC 状態（CLI・検索・エージェントの見え方がずれるため）、direct `gh issue` を通常の手順にする案（セクション解析とキャッシュ更新を一か所に保つため）。

## 変更履歴

- v1 r1（2026-12-07、#8149）：Issue #1930 から転記。原典はコメント格納型（`artifact:spec`）で、2026-08-13 Addendum を含む。未判定リストの再判定（現行コードとの照合）で、振る舞い面を所有する仕様ファイルとして新設した。現行との食い違い 7 件を差異注記として記録し、内容は原文どおりとした。#4250・#4390・#4613・#4838・#7825・#1327・#1714（キャッシュ同期部分）の束ねは未実施。
- v1 r2（2026-12-08、#8149）：未判定リストの再判定で本ファイルへ束ねるとされた Issue #4250・#4390・#4613・#4838・#7825・#1327・#1714（キャッシュ部分）を束ねた。FR 群 G（FR-054〜FR-070）と受け入れ基準 AC-059〜AC-076 を追記し、原典の記述のうち後続の Issue と逆になるものを差異注記 (8) に記録した（原典の文面は変えていない）。現行コードで確かめられなかった受け入れ基準は転記せず、冒頭の注記に列挙した。
- v2 r1（2026-12-08、#8149）：原典（Issue #1930 の spec コメント 4203589085）と 1 行ずつ照合し、原典の語句が落ちていた 3 件（FR-029、AC-010、AC-016）を原典の全文に差し替えた。追加はない。ほかの行は変えていない。（追加 0 件、差し替え 3 件）
- v3 r1（2026-12-09、#8149）：原典に同じ ID の無い行を含む全 151 行を原典の箇条と突き合わせ、本文が原典の切り詰めだった 4 件（AC-005、AC-007、FR-056、FR-065）を原典の全文に差し替えた。振る舞いのエッジケース 2 項目（Issue の転送・番号付け替え、マイグレーション後の旧 SPEC-N 参照）と、対象外 3 項目（GitHub Projects、楽観ロック、CI/bot 投稿）の落ちていた語句を原典どおりに戻した。追加はない。ほかの行は変えていない。（追加 0 件、差し替え 4 件）
- v4 r1（2026-12-16、#8632）：旧 SPEC ラベルの読み書きとフェーズ管理を廃止した。
- v5 r1（2026-12-25、#8149）：意味変更。SPEC の閲覧は読むだけとする裁定22、正本は `specs/` のファイルとする決定、控えを期限で読み直す形（裁定33、cache-freshness-contract）に合わせ、FR-018・FR-019b・FR-030・FR-040〜FR-045・FR-053、AC-015〜AC-021・AC-027・AC-033・AC-034・AC-042・AC-045 に、廃止・置き換え・読み替えを明記した。`issue.spec.audit`・`rename`・`lint`・`inspection.complete` の契約を FR-071〜FR-074・AC-077〜AC-079 として足し、差異注記 (2)(3) を決着にした。
- v6 r1（2026-12-26、#8149）：意味変更。フェーズの状態を `phase/*` ラベルで持つ設計の行に、廃止を明記した。文面は変えていない。
- v7 r1（2026-12-27、#8149）：意味変更。区画の書き換えが、元にした文を名乗るようにした（FR-075、AC-080）。
