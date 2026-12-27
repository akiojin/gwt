---
id: release-notes-window
title: gwt の更新の画面 — 版と更新の状態・CHANGELOG バンドル閲覧・任意バージョンへの更新／ダウングレード
area: gui
version: 10
revision: 1
status: current
depends_on:
  - release-flow
  - installer-and-update
issues:
  - 2780
supersedes_issues:
  - 2780
---

# gwt の更新の画面 — 版と更新の状態・CHANGELOG バンドル閲覧・任意バージョンへの更新／ダウングレード

> 転記注記：出典は Issue #2780 のコメントに格納された SPEC 本体（`artifact:spec`、2026-06-24 版）。原典は v1 本体に 2026-05-28 Amendment（v2、FR-011〜FR-019）と 2026-06-24 Amendment（FR-020〜FR-025）が同居する複合 artifact であり、各追補は節見出しに日付を明記して取り込んだ。原典の受け入れシナリオ 1〜13 は AC-001〜AC-013 へ対応づけた。FR-001〜FR-025 は原典 ID を保持する。各 Amendment の成功基準はテストコマンド列挙の形であり、検証方法として設計節に記録する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節（Phase A〜I）は転記対象外。 追記（v2 r1、2026-12-09）: 原典（コメント 4786399996、2026-06-24 作成・同日最終更新）と箇条単位で照合した。FR-015 は原典の子の箇条書き（ボタンの 3 状態の条件・ラベル・様式）が落ちていたので原典の全文に戻した。成功基準（3 節、計 19 項目。原典に ID なし）は、要約を設計節に置くだけだったので、原典の文面のまま AC-014〜AC-032 として受け入れ基準に加えた。対象外に、原典の Out of Scope 3 節の項目を原文で加えた。

## 目的と対象範囲

> v3（2026-12-25、全体のモックの反映）で、浮いた窓だった Release Notes window を「gwt updates」という1つの画面に作り替えた。版と更新の状態、更新の操作、変わったことを1か所で見る。以下の節に残る「window」は、この画面を指す。食い違うときは 2026-12-25 Amendment（FR-026〜FR-034）が優先する。

gwt のリリースノートをアプリ内の Canvas floating window で閲覧できるようにする。CHANGELOG はバイナリにバンドルされ、オフラインでも全バージョンのノートを参照できる。v2 では任意バージョンへの更新／ダウングレードをノート画面から直接実行できるようにし、2026-06-24 Amendment ではバンドルに無い最新バージョンのフォールバック取得、Current バッジ、release note のノイズ抑制を追加する。

## 対象外

原典のスコープ外をそのまま保持する：

- v1 除外：`gwtd release notes` CLI subcommand、検索 / フィルタ、Unreleased section の auto-modal
- v2 除外：data migration の双方向対応、複数 update channel 管理、CLI からの version 指定 update

原典の Out of Scope の各節の項目は次のとおり（原文）：

- Out of Scope (v1)
  - `gwtd release notes` CLI subcommand（v2 候補）
  - 検索 / フィルタ機能（v2 候補）
  - 更新通知時の "What's new" auto-modal 表示（update-cta からの手動動線で代替）
  - Unreleased section 表示（現状 CHANGELOG.md に該当 section なし）
- Out of Scope (v2)
  - 過去バージョンのバイナリのローカルアーカイブ化 (毎回 GitHub から fetch)
  - データ migration の双方向対応 (downgrade で破損するデータの自動 rollback は別 SPEC)
  - "ベータチャネル" のような複数 update channel 管理
  - Release Notes window 以外の場所からの version 指定 update UI (将来 CLI `gwtd update --version v1.2.3` は v3 候補)
- Out of Scope (2026-06-24)
  - 既に公開済みの GitHub Release v9.62.0 body をこの作業で編集すること
  - Release Notes window 内の全文検索 / filter UI
  - GitHub Releases API の永続キャッシュ追加（既存 update cache 以外の保存層は作らない）

## 用語

- **ReleaseEntry**：1 バージョン分のリリースノート構造（バージョン、日付、カテゴリ別項目）。
- **focus_version**：Release Notes window を開くときに初期選択するバージョン。
- **Current バッジ**：現在実行中のバージョンの行に表示する標識。v3 からの表示は `In use`。
- **更新の状態**：更新 CTA（`#update-cta`、installer-and-update）が持つ、確認・取得・待ち・予定の状態。この画面は同じ状態を読むだけで、別に持たない。
- **次に開いた時の更新**：取得済みの版を、利用者が次に gwt を開いた時に適用する予定（installer-and-update の `manual_later`）。

## 振る舞い

### v1: ノート閲覧

`#app-version` ラベルのクリックで現バージョンを focus して window を開く。左 sidebar に全バージョン一覧、右 pane に選択バージョンの notes を表示する。更新モーダル（`#update-modal`）の "View release notes" リンクからは最新バージョンを focus して開く。

### v2（2026-05-28 Amendment）: 選択バージョンへの更新

content pane header 右上に sticky な action button を配置し、状態は current / update / downgrade の 3 種。Downgrade は native `confirm()` を使わず in-app modal で確認する。Apply 押下で Release Notes window は閉じ、進捗 UI は既存の `#update-modal` が描画する。

### 2026-06-24 Amendment: フォールバックとノイズ抑制

focus version が bundled entries に無い場合、GitHub Releases から該当バージョンの release body を取得して先頭に追加する。sidebar の現行バージョン行に Current バッジを表示する。CHANGELOG 生成（`cliff.toml`）では merge / develop sync 等の利用者向けでないノイズを除外する。

### v3（2026-12-25 Amendment）: gwt の更新の画面

画面の上から、(1) 版・更新の状態・最後に確認した時刻・自動更新の切り替え・操作、(2) 今の状態の説明（予定の秒読み、待っている相手、前回の失敗）、(3) 変わったこと（版ごとの行。開くと詳しく読める）を並べる。更新は、これまでどおり取得の後に影響の確認を経てから適用する。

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
- **FR-015**: Release Notes window の content pane header 右上に sticky な action button を配置する。状態 3 種:
  - `version === current_version` → `Current version` (disabled)
  - `version > current_version` → `Update to v{x}` (primary)
  - `version < current_version` → `Downgrade to v{x}` (caution style)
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

### 2026-12-25 Amendment（v3、全体のモック「gwt の更新」）

- **FR-026**: Release Notes window（FR-004 の浮いた窓）を、画面の領域に出る1つの画面 `gwt updates` に置き換える。案内の並び、上の帯、下の帯は見えたままにし、窓の「閉じる」と Escape は持たない（ほかの画面へは案内の並びから移る）。画面の名前は `updates` で、左の案内の「この端末の画面」に `gwt updates` の項目を置く。プロジェクトを開いていないページでは、この項目は押せず、理由を出す。About GWT と版番号のラベルも同じ画面を開き、選ぶ版は FR-024 のとおりとする
- **FR-027**: 画面は、変わったことの一覧の返事を待たずに開く。返事が来るまで一覧の場所に `Loading release notes…` と出す。読めないときは、一覧の場所にだけ理由と CHANGELOG への行き先を出し、版と更新の操作は使えるままにする
- **FR-028**: 版の枠に、動いている版、更新の状態、最後に確認した時刻、`Update automatically` の切り替え（端末全体の `auto_apply_updates`。読めるまで操作できない）、状態に合う操作を出す。状態と操作は更新 CTA と同じものを使い、画面だけの状態を作らない。この画面を見ている間は、同じ内容の右下の知らせ（`#update-cta` と確認の詳細）を隠す。新しい版があるときは `Update to v{x}` と `Update when gwt next opens`、ないときは `Check for updates` を出す。この端末に合う配布物が無いときは更新の操作を出さず、理由とリリースのページを出す
- **FR-029**: 画面のどの操作も、確かめずに gwt を入れ替えない。`Update to v{x}` は取得を始めて `#update-modal` を開き、再起動の前に影響の確認（`Restart now` の確認）を必ず通る。版の枠には、更新の仕上げに gwt が再起動して担当が止まることと、再起動の前に止まる担当を示し、全員が終わるまで待てることを書く。担当が止まらない仕組みが入るまで、作業が止まらないという案内は出さず、`Restart now` の確認と `Apply after all agents finish` を残す
- **FR-030**: `Update when gwt next opens` は、まだなら版を取得し、取得が済んだら `apply_update_later` を送る。このとき `#update-modal` は再起動を勧める表示へ進まずに閉じる。次に開いた時の更新があるときは `Updates when gwt next opens` と示し、操作を `Update now` と `Cancel` にする。`Cancel` は取得済みの版を捨てる（`cancel_update_download`）。予定の有無は backend が答えた値（`update_settings` の `status.staged_update`：版と `applies_on_next_start`）だけで決め、画面で推測しない。値は、画面を開いた時と、取得・保留・取り消しの知らせが来た時に読み直し、定期の問い合わせはしない
- **FR-031**: 自動更新の予定（`scheduled`）の間は、残り秒数と `Skip this time`（`cancel_update_auto_apply`）を出す。担当が終わるのを待つ間（`draining`）は、待っている相手と `Stop waiting` を出す。前回の更新の版の食い違い（FR-6769-3）は、期待した版、実際の版、記録にある説明、`Retry update`、`Manual install` をこの画面にも出す。取得や適用に失敗したときは、どこで失敗したか、理由、`Open log`、`Try again` を出し、失敗の dialog を閉じた後も次に始めるまで残す。あわせて、今の版のまま動いていて、担当を止めていないことを1文で出し、その間は、再起動で担当が止まるという説明（FR-029）を出さない。管理者の許可が要る版（FR-101）は、その理由を出す
- **FR-032**: 変わったことは、版ごとの1行を新しい順に並べる。行には版、`In use` または `New`、種類ごとの件数（例 `Features 2 · Bug Fixes 5`）、日付を出す。行を押すと詳しい内容が開き、いくつでも同時に開ける。開いた時に選ぶ版（focus version）の行は、開いた状態で見える位置に出す。開いた行には、これまでの更新／ダウングレード／使用中のボタン（FR-015、FR-016）を置く
- **FR-033**: `#update-modal` の `View release notes` を押すと、modal を閉じてこの画面を開く。取得済みの版はそのまま残る。画面から版を選んで適用しても画面は閉じず、`#update-modal` がその上に開く（FR-017 の「閉じる」を置き換える）
- **FR-034**: 画面は幅 360px から使え、横にあふれない。押せるものはキーボードで届き、行の開閉は `aria-expanded` で伝える

### 2026-12-26 Amendment（v4、更新を待たせているタスク）

- **FR-035**: 担当が終わるのを待つ間（`draining`）、版の枠に、待っている相手を1つ1行で並べる。上に、いくつ待っているかと、終わるまで新しいタスクを始めないこと、終われば gwt が自分で更新することを書く。行には、このページで開けるタスクなら題名と状態を出し、押すとその会話を開く。ほかのプロジェクトのもの、または gwt の処理の途中（端末の準備など）は、プロジェクトの名前か処理の名前を出し、押せない行にする。行の中身は、更新の状態の知らせ（`update_drain`）と、このページが既に持っているタスクの一覧から作り、新しい問い合わせはしない

- **FR-036**: 版の枠と「変わったこと」の間に、更新の記録（`Update history`）を新しい順に出す。1行に、更新できた・できなかった・前の版に戻した、の別と版、時刻、できなかった理由を出す。取得の失敗も、適用の失敗も記録する。同じ版を同じ理由で続けて失敗した時は、1行にまとめて回数を出す。記録は端末の `~/.gwt/updates/apply-history.json` に、新しい 200 件まで持ち、画面には 20 件まで出す。この記録が無い端末では、残っている最後の適用結果から始める。別のインストールの更新は出さない。記録は更新の判断に使わず、読めない・書けない時も更新は止めない
- **FR-037**: 一番新しい行が、いま動いている版への更新なら、`Go back to {前の版}` を出す。前の版が古い時は、ダウングレードの確認（FR-016）を必ず通る。自動更新がオンなら、確認の窓に、戻すと自動更新がオフになることを書き、戻す時にオフにする（戻した直後に、また新しい版へ更新されないため）。変わったことの行からのダウングレードも同じにする
- **FR-038**: 入れ終わっていて Windows の再起動を待っている間（installer-and-update FR-108）、版の枠に `{版} is installed` と、Windows を再起動すると使えることを出す。その間、版の枠の操作、一覧からの更新とダウングレード、前の版に戻す操作は押せない
- **FR-039**: 版の変更は、gwt を使う人に分かる物（Security、Upgrade Notes、Features、Bug Fixes、Performance、Revert の順。知らない種類はその後）を先に出す。gwt 自体の開発の行（Documentation、Refactor、Styling、Testing、Ci、Build、Miscellaneous Tasks、Merge、Version）は「Changes for the people who build gwt」に畳む。使う人に分かる物が1つも無い版では、初めから開いておく。畳んだ物も消さない。
- **FR-040**: 更新を勧めている間（`available`、`ready`）、版の枠に、いま動いている物の数（担当、始まる前のタスク、仕上がりの検査）と、今すぐ更新すると止まる物、続く物を出す。gwt が裏で進めている AI ツールの更新は、担当に数えず「update of an AI tool」と出し、終わるまで gwt は起動し直せないと書く。動いている物が無ければ、何も止まらないと書く。数は再起動の前の確認（`get_update_restart_impact`）と同じ物を使い、画面を開いている間だけ、出した時と 30 秒ごとに読み直す。読めない時と、まだ返事が無い時は、数を出さずに、担当が止まることだけを書く（FR-029 の文）。再起動の前の確認は、これとは別に必ず読み直す。

## 受け入れ基準

原典の受け入れシナリオ 1〜13 を、原典の文書の順で書き出した（原典は Issue #2780 のコメント 4786399996。シナリオは見出し語と叙述の形で、Given/When/Then の形ではない）。

- **AC-001**: 現バージョン閲覧 — gwt GUI 起動後、画面上の `#app-version` バージョンラベルをクリックすると、Release Notes ウィンドウが開き、右ペインに現バージョンの notes が表示される（原典シナリオ 1、v1）
- **AC-002**: 過去バージョン切替 — ウィンドウ内 sidebar で別バージョンを選択すると、右ペインの内容が選択バージョンに即座に切り替わる（原典シナリオ 2、v1）（廃止、2026-12-27 に明記：左の版の一覧と右の枠は無くした。版ごとの 1 行を並べ、押した行の下に内容を開く。FR-026・FR-032）
- **AC-003**: 更新通知連動 — `#update-modal`（新バージョン通知）内の "View release notes" リンクをクリックすると、最新版の notes を事前確認できる（原典シナリオ 3、v1）
- **AC-004**: オフライン動作 — ネットワーク非接続でも、バンドルされた CHANGELOG.md からすべてのバージョン履歴を閲覧できる（原典シナリオ 4、v1）
- **AC-005**: エラー時挙動 — CHANGELOG.md のパースに想定外の失敗があっても、UI は panic / クラッシュせず、エラー pane と repo URL を案内する（原典シナリオ 5、v1）
- **AC-006**: 現バージョン選択時の disabled 状態 — Release Notes window で現在インストール中のバージョンを選択すると、コンテンツペイン右上のアクションボタンは "Current version" ラベルで disabled になり、クリックできない（原典シナリオ 6、v2）
- **AC-007**: 新バージョンへの update — より新しいバージョンを選択して "Update to v{x}" をクリックすると、Release Notes window が閉じ、既存の update modal が downloading 状態で起動して進捗を表示する。Ready 後は既存の Restart now / Later フローに合流する（原典シナリオ 7、v2）（一部置き換え、2026-12-27 に明記：版を選んで更新しても画面は閉じず、`#update-modal` がその上に開く。取得の進みを示し、済んだ後に再起動の確認へ進むことは今も有効。FR-033）
- **AC-008**: 古いバージョンへの downgrade — より古いバージョンを選択して "Downgrade to v{x}" をクリックすると、データ互換性警告つきの確認 modal が表示される。Confirm で update flow に進み、Cancel で何も起きない（原典シナリオ 8、v2）
- **AC-009**: GitHub tag fetch 失敗時 — 選択バージョンの tag が GitHub Releases に存在しない、または platform 用 asset が無い場合、update modal の failed 状態でエラーメッセージが表示され、Release Notes window は閉じない（原典シナリオ 9、v2）
- **AC-010**: 未更新バイナリから最新版ノートを閲覧 — v9.61.0 実行中に更新状態が `v9.62.0` を通知している場合、上部バージョンラベル `v9.61.0 -> v9.62.0` をクリックすると Release Notes window は v9.62.0 を選択し、GitHub Release body 由来の v9.62.0 notes を表示する（原典シナリオ 10、Amendment）
- **AC-011**: Sidebar current badge — Release Notes window の左 sidebar では、現在実行中バージョンの行に `Current` badge が表示され、選択中の row styling と混同しない（原典シナリオ 11、Amendment）（廃止、2026-12-27 に明記：左の版の一覧は無くした。動いている版の行に `In use` の印を付ける。FR-026・FR-032）
- **AC-012**: Release note noise suppression — Release Notes window と今後生成される `CHANGELOG.md` / GitHub Release body には、merge commit と develop 同期だけを目的にした chore commit を利用者向け item として表示しない（原典シナリオ 12、Amendment）
- **AC-013**: Remote fallback failure — focus version が同梱履歴になく GitHub Release body 取得にも失敗した場合、window はクラッシュせずエラー pane と GitHub Releases / CHANGELOG 導線を表示する（原典シナリオ 13、Amendment）

原典の成功基準（v1 の 7 項目、2026-05-28 Amendment の 6 項目、2026-06-24 Amendment の 6 項目。いずれも ID なし）を、原典の文面のまま書き出した（AC-014〜AC-032）。

- **AC-014**: `cargo test -p gwt-core release_notes::tests` が GREEN（unit: parser fixture + 既存 v9.38.0 / v9.37.0 / 古い形式バージョン）（原典 成功基準 1、v1。元は ID なし、転記時に付番）
- **AC-015**: WebSocket round-trip テスト（`OpenReleaseNotes` → `ReleaseNotesPayload`）が GREEN（原典 成功基準 2、v1。元は ID なし、転記時に付番）
- **AC-016**: `pnpm test:frontend-unit` で release-notes-window.js の DOM / 簡易 markdown レンダリングテストが GREEN（原典 成功基準 3、v1。元は ID なし、転記時に付番）
- **AC-017**: Playwright E2E で acceptance scenarios 1〜5 が全て PASS（原典 成功基準 4、v1。元は ID なし、転記時に付番）
- **AC-018**: `cargo clippy --all-targets --all-features -- -D warnings` クリーン（原典 成功基準 5、v1。元は ID なし、転記時に付番）
- **AC-019**: `cargo run -p gwt --bin gwt` で目視確認: バージョンラベル click → window 開く → version 切替 → content 更新の golden path が動作（原典 成功基準 6、v1。元は ID なし、転記時に付番）
- **AC-020**: markdownlint / commitlint クリーン（原典 成功基準 7、v1。元は ID なし、転記時に付番）
- **AC-021**: `cargo test -p gwt-core update::tests` に `fetch_release_by_tag` / `resolve_state_for_version` (downgrade 含む) の unit test が GREEN（原典 追加 成功基準 1、v2。元は ID なし、転記時に付番）
- **AC-022**: WebSocket round-trip テスト (`ApplyUpdateToVersion` → `UpdateProgress` → `UpdateReady`) が GREEN（原典 追加 成功基準 2、v2。元は ID なし、転記時に付番）
- **AC-023**: `pnpm test:frontend-unit` で release-notes-window.test.js の button states (current / update / downgrade) + confirm modal のテストが GREEN（原典 追加 成功基準 3、v2。元は ID なし、転記時に付番）
- **AC-024**: Playwright E2E で Acceptance Scenarios 6〜9 が PASS（原典 追加 成功基準 4、v2。元は ID なし、転記時に付番）
- **AC-025**: `cargo clippy --all-targets --all-features -- -D warnings` クリーン（原典 追加 成功基準 5、v2。元は ID なし、転記時に付番）
- **AC-026**: `cargo run -p gwt --bin gwt` 起動後、`#app-version` クリック → Release Notes window → sidebar 切替で content header button が current / update / downgrade に正しく切り替わることを目視確認（原典 追加 成功基準 6、v2。元は ID なし、転記時に付番）
- **AC-027**: `cargo test -p gwt-core release_notes::tests` で release body parsing と noise suppression が GREEN（原典 追加 成功基準 1、Amendment。元は ID なし、転記時に付番）
- **AC-028**: `cargo test -p gwt-core update::tests::fetch_release_notes_entry_returns_sanitized_entry` が GREEN（原典 追加 成功基準 2、Amendment。元は ID なし、転記時に付番）
- **AC-029**: `cargo test -p gwt --test release_notes_protocol_test` と runtime focused tests が GREEN（原典 追加 成功基準 3、Amendment。元は ID なし、転記時に付番）
- **AC-030**: `pnpm --dir crates/gwt test:frontend-unit -- release-notes-window` で current badge と selected row の独立表示が GREEN（原典 追加 成功基準 4、Amendment。元は ID なし、転記時に付番）
- **AC-031**: `pnpm --dir crates/gwt test:frontend-unit -- app-version` または既存 app wiring test で `vCurrent -> vLatest` click が latest focus になることを確認（原典 追加 成功基準 5、Amendment。元は ID なし、転記時に付番）
- **AC-032**: `git-cliff` の local/offline focused verification で merge commit item と develop sync chore item が v9.62.0 相当 output に出ないことを確認（原典 追加 成功基準 6、Amendment。元は ID なし、転記時に付番）

2026-12-25 Amendment（v3）の受け入れ基準：

- **AC-033**: 版番号のラベルを押すと、一覧の返事が来る前に `gwt updates` の画面が画面の領域に出て、版と更新の状態が読める。案内の並びと上の帯は見えたままである（FR-026、FR-027）
- **AC-034**: 一覧の読み込みに失敗しても、版の枠の `Check for updates` と更新の操作が使え、失敗の理由と CHANGELOG への行き先が一覧の場所に出る（FR-027）
- **AC-035**: 新しい版があるとき、`Update to v{x}` を押すと `apply_update_start` が1回だけ送られて `#update-modal` が取得中で開く。再起動の要求は、影響の確認で押すまで送られない（FR-028、FR-029）
- **AC-036**: `Update when gwt next opens` を押すと、取得が済んだ時に `apply_update_later` が1回だけ送られ、再起動を勧める modal は出ない。backend が `applies_on_next_start: true` を返すと `Updates when gwt next opens` が出る。`Cancel` で `cancel_update_download` が送られ、backend の答えが変わるまで取り消しできたとは出さない（FR-030）
- **AC-037**: `update_settings` の `status.staged_update` は、この実行ファイルが取得した、動いている版より新しい、利用者が後回しにした版だけを `applies_on_next_start: true` とする。自動で取得した版、明示して止めた版、古い版は `false`、別の実行ファイルが取得した版は出さない（FR-030、installer-and-update FR-RC3・FR-100）
- **AC-038**: `scheduled` の間、画面の残り秒数が更新 CTA と同じ値で減り、`Skip this time` で `cancel_update_auto_apply` が1回だけ送られる。`draining` の間は、待っている相手と `Stop waiting` が出る（FR-031）
- **AC-042**: 取得や適用に失敗すると、失敗の dialog を閉じた後もこの画面に、失敗した所、理由、今の版のまま担当も動いていること、`Open log` が出て、更新の操作が使える。次に始めると消える（FR-031、installer-and-update FR-063）
- **AC-039**: 行は `aria-expanded` を持ち、2つ以上を同時に開ける。focus version の行が最初に開いている。`In use` は動いている版の行だけに、`New` はそれより新しい版の行だけに付く（FR-032）
- **AC-040**: `#update-modal` の `View release notes` を押すと modal が閉じて画面が開き、取得済みの版は残る。画面から版を選んで適用しても画面は開いたままである（FR-033）
- **AC-041**: 幅 1440、1024、390、360 で、画面が横にあふれない（FR-034）
- **AC-043**: `draining` の間、待っている相手の数だけ行が出る。このプロジェクトのタスクの行を押すと、その会話が開く。開けない相手の行は押せず、理由の代わりにプロジェクトか処理の名前が読める。待つ相手が減ると、行も減る（FR-035）
- **AC-044**: 更新が決着するたびに記録が1件増え、同じ決着を2回書いても増えない。同じ理由の取得の失敗が続くと、行は増えずに回数が増える。記録の無い端末では、最後の適用結果が最初の行になる。読めない記録のファイルは書き換えない（FR-036）
- **AC-045**: 自動更新がオンの時に `Go back to {前の版}` を押すと、確認の窓に自動更新が止まることが出る。押すまでは何も送られず、押すと、自動更新のオフと `apply_update_to_version` が1回ずつ送られる。動いている版が記録と違う時は、このボタンは出ない（FR-037）
- **AC-046**: `update_settings` の `status.awaiting_os_restart` があると、版の枠に、入っている版と Windows の再起動の案内が出て、更新の操作が出ない。幅 390 でも横にあふれない（FR-038）
- **AC-047**: Documentation、UX、Bug Fixes、Testing、Features、Security の順に書かれた版を開くと、Security、Features、Bug Fixes、UX が見え、残りは畳まれている。（検証方法：frontend unit）（FR-039）
- **AC-048**: 更新があるまま画面を開くと、押す前に、動いている担当の数と、止まる物、続く物が出る。動いている物が無い時、読めない時は、それぞれの文になる。画面を閉じると、読み直さない。（検証方法：frontend unit）（FR-040）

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

- v9 r1（2026-12-27、#7007、全体のモックとの比べ直し）：意味変更。更新を押す前に、止まる物の数を出すことにした（FR-040、AC-048）。
- v8 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 3 件に、廃止または一部置き換えの印を付けた（AC-002、AC-007、AC-011）。元の文面は変えていない。
- v8 r1（2026-12-26、#7007）：意味変更。更新に失敗した時に、今の版のまま動いていて、担当が止まっていないことを出すようにした（FR-031・AC-042）。
- v7 r1（2026-12-26、#7007）：意味変更。使う人に分かる変更を先に出すことにした（FR-039、AC-047）。
- v6 r1（2026-12-26、#7007）：意味変更。Windows の再起動を待っている間の出し方を FR-038・AC-046 に足した。
- v5 r1（2026-12-26、全体のモックの反映）：意味変更。更新の記録と、そこから前の版に戻す操作を FR-036・FR-037・AC-044・AC-045 に足した。
- v4 r1（2026-12-26、全体のモックの反映）：意味変更。更新を待たせているタスクを、押せる行で出すことを FR-035・AC-043 に足した。
- v3 r1（2026-12-25、#7007、全体のモックの反映）：浮いた窓を画面の領域の1つの画面 `gwt updates` に作り替え、版と更新の状態、自動更新の切り替え、次に開いた時の更新、予定の取り消しを1か所に集めた（FR-026〜FR-034、AC-033〜AC-042）。FR-004（浮いた窓）と FR-017（適用で窓を閉じる）を置き換えた。
- v1 r2（2026-12-08、#8149）：受け入れ基準のまとめ書き（AC-001〜AC-013）を、原典（Issue #2780 のコメント 4786399996）のシナリオ 1〜13 の原文で書き出した。意味の変更はない。
- v1（2026-12-04、#8148）：Issue #2780 から転記。v1 本体（FR-001〜010）、2026-05-28 Amendment（v2、FR-011〜019）、2026-06-24 Amendment（FR-020〜025）を帰属つきで取り込んだ。Quiet Work UI（#2356）からの cross-link（Release Notes window は Quiet Work の対象面の 1 つ）は operator-design-system 側にも記録がある。
- v2 r1（2026-12-09、#8149）：原典（Issue #2780 の spec コメント 4786399996）と箇条単位で照合した。原典に同じ ID の無い 13 行（AC-001〜AC-013）は原典のシナリオ 1〜13 と同文。FR-015 を原典の全文（子の箇条書き 3 行）に差し替え、ID なしの成功基準 19 項目を AC-014〜AC-032 として原文で追加し、対象外に原典の Out of Scope 3 節の 11 項目を原文で追記した。（差し替え 1 件、追加 19 件）
- v10 r1（2026-12-27、#7007）：意味変更。AI ツールの更新を、止まる担当の数に入れないことにした（FR-040）。担当が動いていないのに「1 agent」と出ていた。
