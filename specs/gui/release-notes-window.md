---
id: release-notes-window
title: リリースノートウィンドウ — CHANGELOG バンドル閲覧・任意バージョンへの更新／ダウングレード
area: gui
version: 1
revision: 2
status: current
depends_on:
  - release-flow
  - installer-and-update
issues:
  - 2780
supersedes_issues:
  - 2780
---

# リリースノートウィンドウ — CHANGELOG バンドル閲覧・任意バージョンへの更新／ダウングレード

> 転記注記：出典は Issue #2780 のコメントに格納された SPEC 本体（`artifact:spec`、2026-06-24 版）。原典は v1 本体に 2026-05-28 Amendment（v2、FR-011〜FR-019）と 2026-06-24 Amendment（FR-020〜FR-025）が同居する複合 artifact であり、各追補は節見出しに日付を明記して取り込んだ。原典の受け入れシナリオ 1〜13 は AC-001〜AC-013 へ対応づけた。FR-001〜FR-025 は原典 ID を保持する。各 Amendment の成功基準はテストコマンド列挙の形であり、検証方法として設計節に記録する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節（Phase A〜I）は転記対象外。

## 目的と対象範囲

gwt のリリースノートをアプリ内の Canvas floating window で閲覧できるようにする。CHANGELOG はバイナリにバンドルされ、オフラインでも全バージョンのノートを参照できる。v2 では任意バージョンへの更新／ダウングレードをノート画面から直接実行できるようにし、2026-06-24 Amendment ではバンドルに無い最新バージョンのフォールバック取得、Current バッジ、release note のノイズ抑制を追加する。

## 対象外

原典のスコープ外をそのまま保持する：

- v1 除外：`gwtd release notes` CLI subcommand、検索 / フィルタ、Unreleased section の auto-modal
- v2 除外：data migration の双方向対応、複数 update channel 管理、CLI からの version 指定 update

## 用語

- **ReleaseEntry**：1 バージョン分のリリースノート構造（バージョン、日付、カテゴリ別項目）。
- **focus_version**：Release Notes window を開くときに初期選択するバージョン。
- **Current バッジ**：現在実行中のバージョンの行に表示する標識。

## 振る舞い

### v1: ノート閲覧

`#app-version` ラベルのクリックで現バージョンを focus して window を開く。左 sidebar に全バージョン一覧、右 pane に選択バージョンの notes を表示する。更新モーダル（`#update-modal`）の "View release notes" リンクからは最新バージョンを focus して開く。

### v2（2026-05-28 Amendment）: 選択バージョンへの更新

content pane header 右上に sticky な action button を配置し、状態は current / update / downgrade の 3 種。Downgrade は native `confirm()` を使わず in-app modal で確認する。Apply 押下で Release Notes window は閉じ、進捗 UI は既存の `#update-modal` が描画する。

### 2026-06-24 Amendment: フォールバックとノイズ抑制

focus version が bundled entries に無い場合、GitHub Releases から該当バージョンの release body を取得して先頭に追加する。sidebar の現行バージョン行に Current バッジを表示する。CHANGELOG 生成（`cliff.toml`）では merge / develop sync 等の利用者向けでないノイズを除外する。

## 機能要件

### v1 本体

- **FR-001**: gwt-core クレートはビルド時に repo 直下の `CHANGELOG.md` を `include_str!` でバイナリにバンドルする（`crates/gwt-core/src/release_notes.rs::CHANGELOG_RAW`）
- **FR-002**: gwt-core は `parse_changelog(input: &str) -> Vec<ReleaseEntry>` を提供し、Keep a Changelog 形式（`## [X.Y.Z] - YYYY-MM-DD` ヘッダ、`### category` サブ見出し、`-` リスト項目、`**bold**` 強調）を構造化する
- **FR-003**: WebSocket プロトコルは `FrontendCommand::OpenReleaseNotes { focus_version: Option<String> }` と `BackendEvent::ReleaseNotesPayload { entries: Vec<ReleaseEntry> }` を追加する
- **FR-004**: gwt WebView は Canvas floating window（既存 WindowList / WindowState framework）で Release Notes window を実装し、左 sidebar に全バージョン一覧、右 pane に選択バージョンの notes を表示する
- **FR-005**: Sidebar は全 334+ バージョンを vertical scroll で提供する。pagination / 仮想スクロール不要
- **FR-006**: Markdown rendering は client-side 最小カスタム実装（h2 / h3 / unordered list / `**bold**` のみ、~50 行 JS）。marked.js 等の外部 markdown ライブラリは追加しない
- **FR-007**: エントリポイント (1): `#app-version` label の `hidden` 属性を解除し、`role="button" tabindex="0"` で操作可能化、クリックで現バージョン focus にウィンドウを開く
- **FR-008**: エントリポイント (2): `update-cta.js` の `#update-modal` に "View release notes" リンクを追加し、`focus_version = latestVersion` でウィンドウを開く
- **FR-009**: `parse_changelog()` は不正 markdown / 空 input / 不完全 section に対して panic せず、可能な限り部分結果を返す（unit test と proptest で防御）
- **FR-010**: v1 スコープから除外: `gwtd release notes` CLI subcommand、検索 / フィルタ、Unreleased section auto-modal

### 2026-05-28 Amendment（v2）

- **FR-011**: gwt-core::update は `UpdateManager::fetch_release_by_tag(&self, tag: &str) -> Result<GitHubRelease, String>` を提供し、`GET /repos/{owner}/{repo}/releases/tags/v{tag}` で任意バージョンの release を取得する。既存 `fetch_latest_release` と共通ヘッダ・タイムアウト・エラー処理を共有する
- **FR-012**: gwt-core::update は `UpdateManager::resolve_state_for_version(&self, version: &str, current_exe: Option<&Path>) -> Result<UpdateState, String>` を提供し、`fetch_release_by_tag` と `choose_apply_plan` で platform-specific asset を解決して `UpdateState::Available { current, latest: version, release_url, asset_url, checked_at }` を返す。Downgrade ケースでは `latest < current` も成立し得るが、payload の `latest` フィールドはこの context では「選択中のバージョン」を表す
- **FR-013**: `BackendEvent::ReleaseNotesPayload` に `current_version: String` フィールドを追加し、frontend が button state 判定 (current / update / downgrade) に使用できるようにする。現在の running version は `env!("CARGO_PKG_VERSION")` から取得する
- **FR-014**: `FrontendEvent` に `ApplyUpdateToVersion { version: String }` を追加する。Backend handler は `resolve_state_for_version` で UpdateState を構築し、既存の `ApplyUpdateStart` パイプライン経由で `prepare_update_payload_with_progress` → `apply_prepared_payload_with_ops` に流す。進捗・完了・失敗は既存の `UpdateProgress` / `UpdateReady` / `UpdateApplyError` でブロードキャストする
- **FR-015**: Release Notes window の content pane header 右上に sticky な action button を配置する。状態 3 種（current / update / downgrade）
- **FR-016**: Downgrade ボタンクリック時は native `confirm()` を使用せず、in-app modal で「v{x} へダウングレードしますか? データ形式の互換性は保証されません」と Cancel / Confirm Downgrade を表示する。Confirm のみが `ApplyUpdateToVersion` を送信する
- **FR-017**: Apply ボタン押下 (downgrade では Confirm 押下) で Release Notes window は閉じ、以降の進捗 UI は既存の `#update-modal` (update-cta.js) が描画する
- **FR-018**: 過去バージョンのバイナリはローカルに保持しない (毎回 GitHub Releases から fetch する)。`~/.gwt/updates/` は staging payload のみで apply 完了時にクリーンアップされる現状を維持する
- **FR-019**: v2 スコープから除外: data migration の双方向対応、複数 update channel 管理、CLI からの version 指定 update

### 2026-06-24 Amendment

- **FR-020**: `OpenReleaseNotes { focus_version }` の focus version が bundled entries に存在しない場合、backend は `GET /repos/akiojin/gwt/releases/tags/v{focus_version}` の release `body` を取得し、`parse_release_body(version, body)` で 1 件の `ReleaseEntry` として payload 先頭に追加する。bundled entries に既に同じ version がある場合は remote fetch しない
- **FR-021**: `gwt_core::release_notes` は GitHub Release body を `ReleaseEntry` に変換する `parse_release_body(version, body)` と、公開ノート用 item sanitizer を提供する。sanitizer は merge / develop sync noise を除外し、空になった section を落とす
- **FR-022**: `gwt_core::update` は既存の release-by-tag HTTP 経路を再利用し、release body から release notes entry を取得する公開 API を提供する。timeout / User-Agent / error handling は既存 update check と共有する
- **FR-023**: `BackendEvent::ReleaseNotesPayload` は引き続き `current_version` を含み、frontend は sidebar 上の matching row に `Current` badge と accessible label を表示する
- **FR-024**: `#app-version` 表示が `v{current} -> v{latest}` の場合、クリック / Enter / Space は latest version を focus して Release Notes window を開く。About GWT の導線は current version focus を維持する
- **FR-025**: `cliff.toml` は merge commits を changelog body loop から除外し、`chore:` 系の develop sync / merge-only / verification handoff 記録など利用者向けでない release-note noise を `^chore` group より前に skip する

## 受け入れ基準

原典の受け入れシナリオ 1〜13 を、原典の文書の順で書き出した（原典は Issue #2780 のコメント 4786399996。シナリオは見出し語と叙述の形で、Given/When/Then の形ではない）。

- **AC-001**: 現バージョン閲覧 — gwt GUI 起動後、画面上の `#app-version` バージョンラベルをクリックすると、Release Notes ウィンドウが開き、右ペインに現バージョンの notes が表示される（原典シナリオ 1、v1）
- **AC-002**: 過去バージョン切替 — ウィンドウ内 sidebar で別バージョンを選択すると、右ペインの内容が選択バージョンに即座に切り替わる（原典シナリオ 2、v1）
- **AC-003**: 更新通知連動 — `#update-modal`（新バージョン通知）内の "View release notes" リンクをクリックすると、最新版の notes を事前確認できる（原典シナリオ 3、v1）
- **AC-004**: オフライン動作 — ネットワーク非接続でも、バンドルされた CHANGELOG.md からすべてのバージョン履歴を閲覧できる（原典シナリオ 4、v1）
- **AC-005**: エラー時挙動 — CHANGELOG.md のパースに想定外の失敗があっても、UI は panic / クラッシュせず、エラー pane と repo URL を案内する（原典シナリオ 5、v1）
- **AC-006**: 現バージョン選択時の disabled 状態 — Release Notes window で現在インストール中のバージョンを選択すると、コンテンツペイン右上のアクションボタンは "Current version" ラベルで disabled になり、クリックできない（原典シナリオ 6、v2）
- **AC-007**: 新バージョンへの update — より新しいバージョンを選択して "Update to v{x}" をクリックすると、Release Notes window が閉じ、既存の update modal が downloading 状態で起動して進捗を表示する。Ready 後は既存の Restart now / Later フローに合流する（原典シナリオ 7、v2）
- **AC-008**: 古いバージョンへの downgrade — より古いバージョンを選択して "Downgrade to v{x}" をクリックすると、データ互換性警告つきの確認 modal が表示される。Confirm で update flow に進み、Cancel で何も起きない（原典シナリオ 8、v2）
- **AC-009**: GitHub tag fetch 失敗時 — 選択バージョンの tag が GitHub Releases に存在しない、または platform 用 asset が無い場合、update modal の failed 状態でエラーメッセージが表示され、Release Notes window は閉じない（原典シナリオ 9、v2）
- **AC-010**: 未更新バイナリから最新版ノートを閲覧 — v9.61.0 実行中に更新状態が `v9.62.0` を通知している場合、上部バージョンラベル `v9.61.0 -> v9.62.0` をクリックすると Release Notes window は v9.62.0 を選択し、GitHub Release body 由来の v9.62.0 notes を表示する（原典シナリオ 10、Amendment）
- **AC-011**: Sidebar current badge — Release Notes window の左 sidebar では、現在実行中バージョンの行に `Current` badge が表示され、選択中の row styling と混同しない（原典シナリオ 11、Amendment）
- **AC-012**: Release note noise suppression — Release Notes window と今後生成される `CHANGELOG.md` / GitHub Release body には、merge commit と develop 同期だけを目的にした chore commit を利用者向け item として表示しない（原典シナリオ 12、Amendment）
- **AC-013**: Remote fallback failure — focus version が同梱履歴になく GitHub Release body 取得にも失敗した場合、window はクラッシュせずエラー pane と GitHub Releases / CHANGELOG 導線を表示する（原典シナリオ 13、Amendment）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- リリースフロー（`release-flow`、#1932）：CHANGELOG の生成とリリース手順の owner。
- インストーラとアップデート（`installer-and-update`、#2041）：`UpdateManager` と更新適用パイプライン（`update.rs`、更新 CTA）の owner。FR-011〜FR-019 はその上に構築される。

## 設計

原典の検証方法（各 Amendment の成功基準はテストコマンド列挙の形で定義される）：

- v1：`parse_changelog` の unit test と proptest（FR-009 の防御）、frontend の window 表示確認。
- v2：`fetch_release_by_tag` / `resolve_state_for_version` の単体検証と、既存 `ApplyUpdateStart` パイプライン経由の進捗ブロードキャスト確認。
- 2026-06-24 Amendment：bundled 外バージョンのフォールバック取得、Current バッジ表示、`cliff.toml` のノイズ除外の確認。

## 変更履歴

- v1 r2（2026-12-08、#8149）：受け入れ基準のまとめ書き（AC-001〜AC-013）を、原典（Issue #2780 のコメント 4786399996）のシナリオ 1〜13 の原文で書き出した。意味の変更はない。
- v1（2026-12-04、#8148）：Issue #2780 から転記。v1 本体（FR-001〜010）、2026-05-28 Amendment（v2、FR-011〜019）、2026-06-24 Amendment（FR-020〜025）を帰属つきで取り込んだ。Quiet Work UI（#2356）からの cross-link（Release Notes window は Quiet Work の対象面の 1 つ）は operator-design-system 側にも記録がある。
