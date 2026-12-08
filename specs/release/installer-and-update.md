---
id: installer-and-update
title: インストーラとアップデート — 配布 asset 契約・自動更新・更新 CTA・プラットフォーム別 installer
area: release
version: 1
revision: 2
status: current
depends_on:
  - runtime-daemon
issues:
  - 2041
  - 8213
supersedes_issues:
  - 2041
  - 1338
---

# インストーラとアップデート — 配布 asset 契約・自動更新・更新 CTA・プラットフォーム別 installer

> 転記注記：出典は Issue #2041 のコメントに格納された SPEC 本体（`artifact:spec`、2026-11-27 再掲の 2 部構成が現行形）。原典は基底仕様（FR-001〜FR-017、シナリオ 1〜8）に多数の追補が同居する複合 artifact であり、各追補は節見出しに日付と根拠を明記して取り込んだ。FR-001〜FR-092 は原典 ID を保持する。受け入れ基準への対応づけ：シナリオ 1〜38 を文書順に AC-001〜AC-038 へ（**原典の番号重複**：シナリオ 14 / 15 は 2026-05-07 CTA 追補と 2026-05-06 ポーリング追補の両方に異なる内容で存在し、シナリオ 17 / 18 は欠番である。本ファイルでは文書順に一意化した）、SC-001a/b を AC-039〜AC-040 へ、SC-001c/d を AC-041〜AC-042 へ、SC-014a〜e を AC-043〜AC-047 へ、SC-015a〜e を AC-048〜AC-052 へ対応づけた。Part 2 の Issue 参照型追補（#4801 等）は、受け入れ基準が参照先 Issue 側にあるため、本ファイルでは FR 本文があるものだけを取り込み、他は参照として記録する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節は転記対象外。コメント側の legacy fallback event 契約（2026-07-06）は設計節へ取り込んだ。

## 目的と対象範囲

gwt の配布と更新の契約を定義する。対象は、GitHub Releases の asset 契約（stable name と bundle 構成）、起動時・定期ポーリングによる更新検出、更新 CTA（単一ボタン化、文言、dismiss、interaction hardening、post-click modal）、プラットフォーム別 installer（macOS 署名済み DMG・arch 別 DMG・authorization helper、Windows per-user MSI と migration）、npm / bunx 配布、更新再起動後の回復（drain、pending manifest、適用結果の回収）である。

## 対象外

- リリース手順そのもの（release-flow、#1932 の範囲）。
- gwtd との bundle 責務分界の定義（runtime-daemon、#2077 の範囲。本仕様はその実装側契約を持つ）。

## 用語

- **bundle**：gwt と gwtd を一体として配布・更新する単位（#2077 FR-009 / FR-010）。
- **update CTA**：右下に表示される更新通知の単一ボタン（`#update-cta`）。
- **pending update**：ダウンロード済みで再起動待ちの更新 payload（`~/.gwt/pending-update/<version>/`）。
- **drain**：更新再起動に際して実行中セッション等を安全に排出・回復する仕組み。

## 振る舞い

### 基底シナリオ（AC-001〜AC-008 に対応）

1. 起動時自動検出・トースト表示・承認・更新
2. 起動時に最新バージョン
3. 起動時チェック失敗・リトライ・サイレント失敗
4. `gwt update` 手動コマンド
5. CI 環境でスキップ
6. TTL キャッシュ
7. macOS CLI / Homebrew install からの安全な更新
8. npm / bunx install が portable archive から実行バイナリを配置する

### 追補シナリオ（AC-009〜AC-038 に対応）

- **シナリオ 9**: macOS Release asset が署名・notarize 済みで公開される（2026-04-21）
- **シナリオ 10**: Windows MSI install 後に gwt がすぐ使える（2026-04-21）
- **シナリオ 11**: 旧 per-machine MSI がある場合は per-user install を止める（2026-04-21）
- **シナリオ 12**: 既存 Program Files install は updater で per-user MSI に移行できる（2026-04-21 追補）
- **シナリオ 13**: per-user MSI install は future self-update でも MSI を使い続ける（2026-04-21 追補）
- **シナリオ 14**: 更新通知は単一 CTA として表示され、承認後に適用を開始する（2026-05-07 追補）
- **シナリオ 15**: 更新適用開始に失敗した場合、同じ CTA で失敗が見える（2026-05-07 追補）
- **シナリオ 16**: 起動中の新バージョン検出と永続ボタン（2026-05-06 更新。原典シナリオ 14）
- **シナリオ 17**: ポーリング連続失敗時の指数バックオフ（2026-05-06 更新。原典シナリオ 15）
- **シナリオ 18**: CI 環境でポーリング自体を起動しない（2026-05-06 更新。原典シナリオ 16）
- **シナリオ 19**: 更新 CTA はクリック可能な更新導線として読める（2026-05-07 文言追補。原典シナリオ 19。17 / 18 は原典欠番）
- **シナリオ 20**: 更新 CTA を一時的に非表示にできる（2026-05-08 追補）
- **シナリオ 21**: 適用中は CTA を消せない（2026-05-08 追補）
- **シナリオ 22**: 更新 CTA 全体がクリック可能な単一 button として動作する（2026-05-09 追補）
- **シナリオ 23**: 旧 split UI が残っていても次の update_state で正規化される（2026-05-09 追補）
- **シナリオ 24**: クリック後に進捗 modal が開き、ダウンロード完了で Update ready に遷移する（2026-05-10 Phase 14）
- **シナリオ 25**: 失敗は同じ modal の `failed` 状態で詳細表示される（Phase 14）
- **シナリオ 26**: `[Restart now]` で確認なし即 restart、`[Later]` で binary 保持（Phase 14）
- **シナリオ 27**: 次回起動時に pending binary が透明適用される（Phase 14）
- **シナリオ 28**: Update ready modal が compact な operational dialog として見える（2026-05-28 追補）
- **シナリオ 29**: Apple Silicon には arm64-only DMG が配布される（2026-06-16 追補）
- **シナリオ 30**: Intel Mac には x86_64-only DMG が配布される（2026-06-16 追補）
- **シナリオ 31**: updater は host arch の macOS DMG を選ぶ（2026-06-16 追補）
- **シナリオ 32**: macOS update の認証ダイアログが GWT と識別できる（2026-07-06 追補）
- **シナリオ 33**: helper 失敗時は明示確認なしに osascript fallback しない（2026-07-06 追補）
- **シナリオ 34**: release artifact は signed helper を必ず含む（2026-07-06 追補）
- **シナリオ 35**: helper 搭載前バージョンからの移行制約が説明される（2026-07-06 追補）
- **シナリオ 36**: 更新 CTA と sticky alert が同時に見え、操作できる（2026-07-19 追補）
- **シナリオ 37**: alerts stack の増減を shared host が吸収する（2026-07-19 追補）
- **シナリオ 38**: CTA の状態機械とアクセシビリティ境界を維持する（2026-07-19 追補）

## 機能要件

### 基底

- **FR-001**: 起動後 3 秒（STARTUP_UPDATE_INITIAL_DELAY_MS = 3000）に GitHub Releases API で最新バージョンを確認（TTL: 24h キャッシュ）
- **FR-002**: 失敗した場合、3 秒間隔で最大 3 回リトライ。全失敗時はサイレント（エラー非表示）
- **FR-003**: 新バージョン検出時、WebSocket イベント `update_state` を frontend に送信
- **FR-004**: Frontend はトースト通知を 8 秒表示（"Update available: vX → vY — click to apply"）
- **FR-005**: クリックで確認ダイアログ表示（"Update available: vX.Y.Z\nRestart to update now? [Y/N]"）
- **FR-006**: 承認後、プラットフォームに応じたペイロードをダウンロード・適用・再起動
- **FR-007**: 適用は `__internal apply-update` / `run-installer` サブプロセス経由（親プロセス終了後に置換・再起動）
- **FR-008**: `gwt update` サブコマンドで手動チェック＆適用（TTL 無視、force=true）
- **FR-009**: 環境変数 `CI=true` の場合、更新チェックをスキップ
- **FR-010**: TTL 内（24h）は GitHub API を再度呼ばずキャッシュ結果を使用
- **FR-011**: Help メニュー（または同等の UI 要素）に "Check for Updates..." エントリを追加
- **FR-012**: macOS で実行中バイナリが `.app` bundle 外（CLI / Homebrew install など）にある場合、`choose_apply_plan` は target の親ディレクトリが書き込み可能なら portable archive を優先し、in-place 置換できない場合は DMG / PKG installer にフォールバックする
- **FR-013**: macOS の DMG / PKG 適用後は、`target_exe` が `.app` bundle 外なら `/Applications` 配下にインストールされた `.app` の実行ファイルを再起動対象として解決する
- **FR-014**: macOS の DMG 適用は copy-then-swap で行い、copy 成功前に既存 `.app` を削除しない
- **FR-015**: GitHub Release は installer と portable asset を stable name で同時に公開する
- **FR-016**: npm postinstall と `bin/gwt.cjs` は raw binary ではなく portable archive を取得し、同じ release asset 契約を参照して `bin/gwt` / `bin/gwt.exe` を配置する
- **FR-017**: Node package が `"type": "module"` でも postinstall / launcher は実行可能であること

### 2026-04-20 更新: Runtime Daemon bundle update 契約

- **FR-018**: update payload は `gwt` と `gwtd` を同一 bundle として扱い、片方だけを steady-state に残す部分更新を許可してはならない。
- **FR-019**: startup update check と `gwt update` は bundle version を解決し、post-update の `gwt` と `gwtd` が同一 revision であることを確認しなければならない。
- **FR-020**: installer、portable archive、npm / bunx、Docker bootstrap は bundle contract を共有し、binary ごとに別 version source を持ってはならない。

### 2026-04-21 更新: macOS signed/notarized DMG 契約

- **FR-021**: macOS Release workflow は `APPLE_CERT_APP_BASE64`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_ID_PASSWORD`, `APPLE_TEAM_ID` を使い、`GWT.app` と `gwt-macos-universal.dmg` を Developer ID Application 署名・notarization・staple 済みで公開しなければならない。
- **FR-022**: macOS DMG 生成後、CI は `codesign --verify`, `xcrun stapler validate`, `spctl --assess`, `hdiutil attach` による検証を行い、いずれかが失敗した場合は release asset upload 前に fail しなければならない。
- **FR-023**: macOS portable archive に含める `gwt` / `gwtd` は Developer ID Application 署名済み binary とし、npm / bunx install でも未署名 binary を配布しない。

### 2026-04-21 更新: Windows per-user MSI usability 契約

- **FR-024**: Windows MSI は per-user installer とし、管理者権限なしで `%LOCALAPPDATA%\Programs\GWT` に `gwt.exe` / `gwtd.exe` を配置しなければならない。
- **FR-025**: Windows MSI は install folder を user `PATH` に追加し、アンインストール時にこの PATH 追加を削除しなければならない。
- **FR-026**: Windows MSI は Start Menu に `GWT` shortcut を作成し、アンインストール時に削除しなければならない。Desktop shortcut は作成しない。
- **FR-027**: Windows build は旧 Tauri アイコン資産を復元し、Windows executable resource、MSI metadata、Start Menu shortcut、native window icon に同じ GWT アイコンを使用しなければならない。
- **FR-028**: 旧 per-machine MSI が `Program Files\GWT` に存在する場合、新 per-user MSI は side-by-side install を避けるため install を停止し、旧版アンインストール後の再実行を案内しなければならない。

### 2026-04-21 更新: release asset contract の single source 化

- **FR-029**: stable release asset 名 (`portable` / `installer`) と bundle binary membership (`gwt` / `gwtd`) は repo 内の machine-readable contract を唯一の正本とし、Rust updater と Node downloader はこの contract を参照しなければならない。
- **FR-030**: release contract test は release workflow、installer contract、downloader helper が machine-readable contract と一致することを検証し、stable name drift を merge 前に fail させなければならない。

### 2026-04-21 追補: Windows updater migration 契約

- **FR-031**: FR-028 の legacy block は手動で MSI を起動した場合に限定し、updater 経由の migration では公開プロパティ `GWT_ALLOW_LEGACY_MIGRATION=1` により bypass できなければならない。
- **FR-032**: legacy `Program Files\GWT\gwt.exe` から `gwt update` または GUI updater を実行した場合、updater は Windows MSI を選択し、per-user MSI 系列へ migration できなければならない。
- **FR-033**: `%LOCALAPPDATA%\Programs\GWT\gwt.exe` から実行中の per-user MSI install は、install folder が writable でも future self-update で portable ZIP に落ちず、継続して Windows MSI を選択しなければならない。
- **FR-034**: Windows MSI 適用で install root が変わる migration の場合、post-install restart target は `%LOCALAPPDATA%\Programs\GWT\gwt.exe` を優先解決しなければならない。

### 2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン（FR-001 / FR-004 / FR-010 を refine）

- **FR-035**: GUI 起動 3 秒後に初回チェック → 以降 5 分間隔 (300_000 ms) で `force=true` ポーリングを継続する。`is_ci()` が true の環境ではポーリング自体を起動しない (FR-009 は維持)。FR-001 の「起動時 1 回」は本 FR で 5 分間隔ポーリングへ拡張される。
- **FR-036**: Available 検出時、frontend は **初回検出時に限り** 既存トースト UI (FR-004) を 8 秒表示し、以後は右下フローティング「Update available」ボタン (`.update-button`) を永続表示する。トーストは 8 秒経過後にフェードアウトしてもボタンは残り、次の更新適用または再起動まで消えない。同一 latest version への重複検出ではトーストを再表示しない。
- **FR-037**: ポーリング失敗時は指数バックオフ (5min → 10min → 20min → 60min cap) で間隔を延長する。次の成功で 5min interval にリセットする。FR-002 (起動時 3 回リトライ) は初回チェックでのみ適用、定期ポーリング中は本 FR のバックオフが優先される。

### 2026-05-07 追補: GUI 更新通知 CTA 一体化

- **FR-038**: Frontend は更新通知を `.update-toast` と `.update-button` の 2 要素に分けず、単一の `.update-cta` として表示しなければならない。
- **FR-039**: `.update-cta` は `available` / `applying` / `error` の状態を持ち、同一 `latest` の重複 `update_state` では二重作成されてはならない。
- **FR-040**: `.update-cta` をクリックした場合、適用前に `window.confirm` でユーザー確認を取り、承認後に WebSocket `{ kind: "apply_update" }` を送信し、CTA は直ちに `Applying update...` を表示しなければならない。
- **FR-041**: ユーザーが確認をキャンセルした場合、`apply_update` は送信せず、CTA は `available` 状態のまま残らなければならない。
- **FR-042**: Backend から `update_apply_error` を受け取った場合、Frontend は同じ `.update-cta` を `error` 状態へ更新し、失敗理由と再試行可能な導線を表示しなければならない。

### 2026-05-07 追補: GUI 更新 CTA 文言明確化

- **FR-043**: `.update-cta` の available 表示、`title`、`aria-label` は `Update available: vX.Y.Z - Click to update` とし、同じ CTA から確認ダイアログ付き更新適用へ進めることを明示しなければならない。

### 2026-05-08 追補: GUI 更新 CTA 一時非表示

- **FR-044**: `.update-cta` の `available` と `error` 状態には close icon button を表示し、ユーザーが現在の CTA 表示を明示的に消せなければならない。
- **FR-045**: close icon button を押しても `apply_update` を送信してはならず、更新確認ダイアログも表示してはならない。
- **FR-046**: dismiss は永続設定ではなく frontend の一時状態として扱う。将来 `update_state` available を再受信した場合、同じ latest version でも CTA を再表示してよい。
- **FR-047**: `applying` 状態では close icon button を表示してはならない。適用開始後の進行状態は隠さず、二重クリック抑制を維持する。

### 2026-05-09 追補: GUI 更新 CTA interaction hardening

- **FR-048**: 更新適用の主操作は `#update-cta` そのものの button とし、更新通知は外側 wrapper と内側 apply button の二層構造にしてはならない。
- **FR-049**: `update_state` available を受信した時点で legacy DOM (`.update-toast`, `.update-button`) が存在する場合、frontend はそれらを削除し、右下の更新通知を単一 `#update-cta` に正規化しなければならない。
- **FR-050**: `#update-cta` のどこをクリックしても、dismiss 操作を除き、既存どおり `window.confirm` を経由して承認時のみ `{ kind: "apply_update" }` を送信しなければならない。
- **FR-051**: WebView が古い mutable frontend asset を再利用しないよう、`/`、`/app.js`、root JS modules、`/styles/*.css` などの mutable assets は stale cache を避ける response header を返さなければならない。font や vendor asset の immutable cache は維持する。

### 2026-05-10 追補: Phase 14 — Post-click Modal & Restart UX

- **FR-052**: Frontend は `.update-cta` クリック後に `#update-modal` を表示し、`window.confirm` を使用してはならない。
- **FR-053**: `#update-modal` は `downloading` / `ready` / `failed` の 3 状態を持ち、それぞれ進捗 / 完了確認 / 失敗詳細を 1 つの modal の中で遷移しなければならない。
- **FR-054**: Backend は download 中に `BackendEvent::UpdateProgress { downloaded, total, asset, version }` を WebSocket で frontend に push し、`#update-modal` は受信した進捗を progress bar と byte counter で更新しなければならない。
- **FR-055**: `#update-modal` の `downloading` 状態は `[Cancel]` を提供し、Cancel が押された場合は backend に `cancel_update_download` を送信し、partial file を削除し、`.update-cta` を `available` に戻し、polling を再開しなければならない。
- **FR-056**: download が成功した場合、backend は binary を `~/.gwt/pending-update/<version>/` に persist し、manifest (target version, asset checksum, downloaded_at) を書き込み、`BackendEvent::UpdateReady` を frontend に送信しなければならない。
- **FR-057**: `#update-modal` の `ready` 状態は `[Later]` と `[Restart now]` を提供しなければならない。
- **FR-058**: `[Restart now]` を押した場合、backend は確認なしで全 pane / Agent session を SIGTERM → SIGKILL し、helper 経由で pending binary をスワップ・再起動しなければならない。
- **FR-059**: `[Later]` を押した場合、modal を閉じ、polling を停止し、`.update-cta` 文言を `Update vX.Y.Z ready — Restart now` に変更し、`x` (dismiss) を残さなければならない。
- **FR-060**: `Later` 状態で再度 CTA をクリックした場合、download は再実行せず `#update-modal` を `ready` 状態から開かなければならない。
- **FR-061**: `Later` 状態で `x` (dismiss) が押された場合、binary は保持され、CTA は隠され、次回 polling で再表示しなければならない。
- **FR-062**: 次回 gwt 起動時、bootstrap は `~/.gwt/pending-update/<version>/manifest.json` を読み、`current_version < pending_version` かつ checksum 一致なら `replace_bundle_executables` を実行し、pending dir をクリーンアップし、同 args で `exec` (Unix) / `re-spawn` (Windows) しなければならない。
- **FR-063**: download / replace / verify のいずれかが失敗した場合、backend は `BackendEvent::UpdateApplyError { stage, reason, log_path }` を frontend に送信し、`#update-modal` は `failed` 状態に遷移し、`Stage` / `Reason` / `Log path` を表示し、`[Open log] [Retry] [Close]` を提供しなければならない。
- **FR-064**: `apply_update_state_and_exit` は撤去し、`start_update_download` / `commit_update_restart_now` / `commit_update_later_pending` の 3 関数に分割しなければならない。`std::process::exit(0)` は `commit_update_restart_now` 内でのみ呼ばれ、download 中・ready 状態・Later 選択時には親プロセスを終了してはならない。
- **FR-065**: update stage (`download_start` / `download_progress` / `download_complete` / `persist_pending` / `replace_binary` / `spawn_new` / `cancel` / `fail`) は `~/.gwt/logs/update-<YYYY-MM-DD>.log` に append され、`[Open log]` ボタンで OS default app (macOS: `open`、Linux: `xdg-open`、Windows: `start`) で開けなければならない。
- **FR-066**: completion gate として、CI green だけでは Phase 14 を done にしてはならない。Gate 3 manual smoke (実 GitHub Release を使った往復 1 回の手動検証) を tasks.md の最終 task に必須化し、未通過のままで PR を merge してはならない。

### 2026-05-28 追補: Update ready modal visual polish

- **FR-067**: `#update-modal` ready state は compact dialog density とし、panel width / padding / typography / action height を Operator Design tokens に揃えなければならない。
- **FR-068**: ready state の `View release notes` は primary / secondary button ではなく inline link-style action として表示し、keyboard focus と hover state を持たなければならない。
- **FR-069**: ready state の説明文は対象アプリ名と version を含み、`gwt vX.Y.Z is ready to install.` のように何の更新かを明確にしなければならない。
- **FR-070**: `downloading` / `ready` / `failed` state は同じ panel and button primitives を共有し、ready state だけが過大・高彩度に見えないようにしなければならない。

### 2026-06-16 追補: macOS arch 別 DMG 契約

- **FR-071**: macOS GUI installer は `gwt-macos-arm64.dmg` と `gwt-macos-x86_64.dmg` の arch 別 stable asset として公開し、current release contract から `gwt-macos-universal.dmg` を外さなければならない。
- **FR-072**: `gwt-macos-arm64.dmg` 内の `GWT.app/Contents/MacOS/gwt` と `gwtd` は `arm64` slice のみを含み、`gwt-macos-x86_64.dmg` 内の同 binary は `x86_64` slice のみを含まなければならない。
- **FR-073**: arch 別 DMG は既存の macOS release hardening と同じく Developer ID Application 署名、notarization、staple、Gatekeeper / mount 検証を通過した場合のみ upload されなければならない。
- **FR-074**: release asset manifest、Rust updater、Node release helper は macOS installer を OS+arch で解決し、Apple Silicon では `gwt-macos-arm64.dmg`、Intel Mac では `gwt-macos-x86_64.dmg` を primary installer として選択しなければならない。Windows installer と portable archive 契約は維持する。
- **FR-075**: updater の legacy fallback は旧 release の universal DMG を引き続き認識してよいが、新しい arch 別 DMG が存在する場合は cross-arch DMG や universal DMG を優先してはならない。
- **FR-076**: README / README.ja.md は macOS install 導線を Apple Silicon と Intel Mac の 2 asset に分けて案内しなければならない。
- **FR-077**: release contract test は workflow、manifest、Rust helper、Node helper、README が arch 別 DMG 契約から drift した場合に merge 前に fail しなければならない。

### 2026-07-06 追補: macOS authorization identity hardening

- **FR-078**: macOS DMG / app bundle 更新の primary path は `/usr/bin/osascript` を呼び出してはならない。GWT に同梱された署名済み helper 経由で privileged install を実行しなければならない。
- **FR-079**: `GWT Update Helper` は `GWT.app` 内に bundle され、Developer ID 署名、notarization、staple、Gatekeeper 検証の release gate に含まれなければならない。
- **FR-080**: helper が実行できる操作は GWT update install に必要な検証済み source / target / backup path の copy-then-swap と restart 支援に限定し、任意 shell command を受け取ってはならない。
- **FR-081**: macOS の権限要求は GWT / `GWT Update Helper` から開始され、認証ダイアログが `osascript` ではなく GWT または GWT Update Helper と識別できる状態で表示されなければならない。
- **FR-082**: helper の登録、認証、実行が失敗した場合、backend は silent に `osascript` fallback を実行してはならない。`legacy_fallback_available`、失敗 stage、理由、log path を含む update error を frontend に返さなければならない。
- **FR-083**: legacy `osascript` fallback は、frontend が「旧方式の macOS 認証ダイアログでは osascript と表示される可能性がある」と明示した GWT modal を表示し、ユーザーが `apply_update_legacy_fallback_confirmed` を送った場合にのみ実行してよい。
- **FR-084**: helper 搭載前の旧バージョンから helper 搭載版へ更新する最初の 1 回は既存 `osascript` prompt が表示されうる。この migration limitation は release note または update UI / manual update guidance で説明されなければならない。
- **FR-085**: macOS 実機の視覚検証で、helper primary path の認証ダイアログが GWT / GWT Update Helper と識別でき、`osascript` prompt ではないことを screenshot または同等 evidence で確認するまで、Ready PR / merge してはならない。

### 2026-07-19 追補: 更新 CTA と alerts の右下共有レイアウト

- **FR-086**: Frontend は右下の operational notice surface に shared notice layout host を 1 つだけ持ち、fixed position、inline size、gap、stacking level をその host で一元管理しなければならない。
- **FR-087**: Transient alerts lane と persistent update CTA lane は shared notice layout host の sibling とし、alerts を上、更新 CTA を下に積まなければならない。同時表示時に両者の可視領域は交差してはならない。
- **FR-088**: Shared notice layout host と更新 CTA lane は alerts の role="status" / live-region の外側に置かなければならない。Alerts の既存 live-region semantics を維持し、更新 CTA の状態変更を重複して読み上げてはならない。
- **FR-089**: button#update-cta の単一主操作、available / applying / ready / error、dismiss、update modal、WebSocket protocol の既存契約を変更してはならない。
- **FR-090**: Alerts の sticky / non-sticky、deduplication、activation、dismiss の既存契約を変更してはならず、更新 CTA を通常の toast item または notification center history として記録してはならない。
- **FR-091**: Shared notice layout は狭幅 viewport でも viewport 外へ水平 overflow せず、alerts と CTA の操作可能領域および focus-visible 表示を保持しなければならない。
- **FR-092**: UI 実装は Operator Design System tokens と既存 modal primitive を維持し、新しい raw color palette または独自 overlay shell を追加してはならない。

### Part 2: Issue 参照型追補（FR 本文を取り込むもの）

- **FR-5351-1**（Issue #5351、applied-version update drain recovery）: reconcile drains whose valid semantic version is at most the running GWT version through the existing locked prefs transaction. Preserve newer drains and fail closed on malformed version/prefs data.
- **FR-5351-2**（Issue #5351）: a project drain holds cross-project launches only when a usable, newer, non-deferred host pending update matches it. The diagnostic names the existing host-wide release.update.defer operation（後続は原典参照）。
- **FR-5510-1**（Issue #5510、running GUI owns an explicit CLI update）: after CLI consent and payload staging, if the user-scoped tray guard is held, dispatch the requested staged version through the existing authenticated local control token to that GUI（後続は原典参照）。
- **FR-5510-2**（Issue #5510）: preserve standalone CLI apply when no tray owner exists. A missing/corrupt token, starting GUI, refused request, or timeout must name the owner/recovery action without exposing credentials（後続は原典参照）。
- **FR-5510-3**（Issue #5510）: bootstrap may apply pending state only after acquiring both singleton locks; a second launch cannot install an update while the old GUI owns the runtime.
- **FR-5510-4**（Issue #5510）: retain SPEC #3393 exact Active Session restoration; no duplicate authority implementation or automatic takeover of corrupt/ambiguous sessions is added.
- **FR-6757-1**（Issue #6757、failed update state is terminal）: normal discovery and cached candidates require a strictly newer version. Explicit Release Notes rollback remains confirmation-gated and separate.
- **FR-6757-2**（Issue #6757）: record expected/observed versions on failure, remove the matching pending manifest and managed staged payload, and consume the resume marker so another launch cannot repeat that failed attempt（後続は原典参照）。
- **FR-6757-3**（Issue #6757）: normal discovery must not reoffer the recorded failed version. An explicit release selection may start a new attempt. A newer release remains discoverable.
- **FR-6757-4**（Issue #6757）: authoritative up-to-date state clears the old ready CTA/modal and restores the running-version header for connected clients.
- **FR-6769-1**（Issue #6769、WebView header manual update check、FR-011 restoration）: The header Check button issues a fresh GitHub release lookup, bypassing TTL, cached outcomes and periodic scheduling, with source=manual in update logs（後続は原典参照）。
- **FR-6769-2**（Issue #6769）: Manual check is an explicit choice under FR-6757-3 and may offer a previously failed release only when newer than the running version. Automatic checks retain failed-version suppression（後続は原典参照）。
- **FR-6769-3**（Issue #6769）: A previous mismatch is shown with expected and observed versions, a retry through the normal update dialog and a manual-install release link. Never offer current or older versions.
- **FR-6914-1**（Issue #6914、Windows MSI scope enumeration re-entry）: Complete each native MSI client enumeration through ERROR_NO_MORE_ITEMS before returning a matching registration decision, so repeated admission checks on the same thread can start at index zero（後続は原典参照）。
- **FR-6914-2**（Issue #6914）: Preserve the existing per-user, current-executable, writable-target, MSI metadata, legacy migration and fail-closed unknown-scope guards. Do not infer per-user eligibility after an enumeration error.
- **FR-6914-3**（Issue #6914）: Preserve the existing PM/GUI diagnostic and manual-action path on refusal, and the existing failed-version/drain-release behavior; no unattended retry loop for a rejected update.
- **FR-7250-1**（Issue #7250、自動適用の取消操作と猶予の表示）: `scheduled` 中は更新通知に残り秒数と明示的な取消ボタンを表示する。通知本文は操作を持たず、ボタンだけが既存の取消要求を送る。
- **FR-7250-2**（Issue #7250）: 猶予開始後の経過に合わせて残り秒数を更新する。適用可否はバックエンドの状態に従い、予定の終了後は取消操作とカウントダウンを片付ける。
- **FR-7249**（Issue #7249、更新 payload の完全性検証）：更新 payload の完全性検証に関する要件（本文は原典参照）。
- **FR-7247-1**（Issue #7247、installer と CLI の適用結果回収）: installer と GUI なし CLI は、ヘルパー起動前に適用対象を resume marker に記録する。次回起動で実行中の版と照合し、apply-result に成否を保存する。
- **FR-7247-2**（Issue #7247）: CLI が先に精算した場合も次回 GUI 起動時に結果を通知する。失敗通知から既存の Release Notes による明示的な再試行を案内する。
- **FR-7247-3**（Issue #7247）: ヘルパーが稼働中は、別の CLI や GUI の起動から適用失敗を確定せず、使用中の payload を保持する。CLI の --check は精算を行わない。

### Part 2: Issue 参照型追補（参照のみ記録するもの）

以下の追補は受け入れ基準・要件の正本が参照先 Issue 側にあるため、本ファイルでは参照として記録する（詳細は各 Issue を正とする）：

- Issue #4801（2026-09-30 / 10-01）：unattended download and observable drain（AC-1〜6）、preserve failed apply for recovery（AC-7〜10）。
- Issue #4933（2026-10-02）：newer release replaces a staged update（AC-1〜5）。
- Issue #5297：pending manifest lock release under concurrent forks（散文、manifest lock）。
- Issue #5343（2026-10-13 追補）：更新由来と昇格の条件（AC-1〜9、failure-safety の明確化）。2026-10-31 追補：Windows per-user 回帰（AC-10〜12）。PR #6596 による MSI exit 3010 の扱いの refinement。なお #2041 は 2026-10-30 に #5343 Windows per-user 回帰の親 Issue として reopen された記録がコメント側にある。
- Issue #6001：authenticated release checks and rate-limit recovery（AC-1〜3）。
- Issue #7072：stopped execution drain and retained diagnostics（散文、AC-7072 は未チェックのまま原典に残る）。
- Issue #7526：waiting agents across update restart（散文）。
- Issue #7614：更新再起動後の実装枠回復（散文）。
- Issue #7246：ダウンロード取消の競合（FR-055 の refinement、散文）。

### RC チャンネルを前提にした自動更新（オーナー指示 2026-12-05、Issue #8213）

実施の時期は、再設計・再構築の後とする。RC リリースの出し方は specs/release/release-flow.md の FR-RC1〜FR-RC3 が持つ。

- **FR-RC1**: 自動更新の取得と適用は、RC チャンネルを正とする。（Issue #8213）
- **FR-RC2**: 更新の適用は、実行中の作業とセッションを妨げないタイミングに限る。（Issue #8213）
- **FR-RC3**: 保留中の更新を起動時に自動で適用しない場合を定める。少なくとも、利用者が実行ファイルを明示して起動した場合は、その実行ファイルをそのまま起動し、保留中の更新に置き換えない。（Issue #8213 の背景：2026-12-05、保留中の更新の起動時適用が、計測用のバイナリの起動を置き換え、計測が 2 回成立しなかった。条件の文面は起草時の案）

未整理の点（本変更要求では決めていない）：(1) 「妨げないタイミング」の判定の条件（実行中のセッションが無いこと、利用者の承認、など）。既存の drain の仕組みと、Issue #4801・#7526・#7614 の定めとの関係。(2) 次回起動時の透明適用（シナリオ 27、AC-045）と FR-RC3 の関係。(3) RC は更新の頻度が高いので、通知の出し方（FR-036 のボタンの常時表示、FR-035 の 5 分間隔の確認）を RC でどうするか。(4) 利用者が正式チャンネルを選べるようにするか。

## 受け入れ基準

- **AC-001〜AC-038**: 振る舞い節のシナリオ 1〜38（文書順の一意化済み番号）に対応する。各シナリオの Given/When/Then は原典 artifact に保持される。
- **AC-039**: updater 適用後に `gwt` と `gwtd` の version skew を steady-state に残さない（原典 SC-001a）。
- **AC-040**: release asset / installer / portable archive / npm / bunx / Docker が同じ bundle contract を参照する（原典 SC-001b）。
- **AC-041**: `gwt-core` と Node downloader が同じ machine-readable release asset contract を参照する（原典 SC-001c）。
- **AC-042**: release workflow / installer / downloader の asset drift は contract-based regression test で検出される（原典 SC-001d）。
- **AC-043**: クリック後に進捗 / 成功 / 失敗 / 確認 / 完了がすべて UI に surface される silent failure 経路が構造的に消える（原典 SC-014a）。
- **AC-044**: `apply_update_state_and_exit` が撤去され、`std::process::exit(0)` は `commit_update_restart_now` のみで呼ばれる（原典 SC-014b）。
- **AC-045**: `~/.gwt/pending-update/<version>/` の persistence + bootstrap swap で、Later 選択後に gwt を手動 quit → 再起動した場合に pending binary が透明適用される（原典 SC-014c、要旨）。
- **AC-046**: Gate 3 manual smoke が tasks.md の最終 task に必須化され、CI green のみで PR を merge しない仕組みが成立する（原典 SC-014d）。
- **AC-047**: download / persist / replace / spawn の各 stage が `~/.gwt/logs/update-<YYYY-MM-DD>.log` に append され、`[Open log]` ボタンで開ける（原典 SC-014e、要旨）。
- **AC-048**: `crates/gwt-core/src/update.rs` の macOS primary update path は `osascript` を実行しないことを unit test が固定する（原典 SC-015a）。
- **AC-049**: helper failure は fallback eligible error として frontend に surface され、ユーザー確認なしに legacy path を実行しない（原典 SC-015b）。
- **AC-050**: frontend unit / contract test が fallback warning copy と `apply_update_legacy_fallback_confirmed` event を検証する（原典 SC-015c）。
- **AC-051**: release contract test が `GWT Update Helper` の bundle / sign / notarize / arch validation drift を検出する（原典 SC-015d）。
- **AC-052**: macOS 実機 screenshot gate で、primary auth prompt が GWT / GWT Update Helper と分かることを確認する（原典 SC-015e）。
- **AC-RC1**: 自動更新が、RC チャンネルの最新のリリースを更新の候補として検出する。（検証方法：RC を出した後の更新確認の結果）（Issue #8213）
- **AC-RC2**: 実行中の作業またはセッションがある間は、更新の適用による再起動が始まらない。（検証方法：セッションを実行したままでの更新の挙動の確認）（Issue #8213）
- **AC-RC3**: 保留中の更新がある状態で、実行ファイルを明示して起動すると、その実行ファイルがそのまま起動し、保留中の更新に置き換わらない。（検証方法：保留中の更新を置いた状態での起動の確認）（Issue #8213）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- ランタイムデーモン（`runtime-daemon`、#2077）：bundle の責務分界の owner。FR-018〜FR-020 は #2077 の FR-009 / FR-010 に対応する実装側契約。
- リリースノートウィンドウ（`release-notes-window`、#2780）：FR-068 の `View release notes` 導線と、選択バージョンへの更新（#2780 の FR-011〜FR-019）が本仕様の更新パイプラインを使う。
- オペレーターデザインシステム（`operator-design-system`、#2356）：FR-067 / FR-092 が参照する Operator Design tokens の owner。

## 設計

### legacy fallback event 契約（2026-07-06、コメント側の契約資料）

macOS authorization helper の legacy fallback は、frontend が `apply_update_legacy_fallback_confirmed` を送った場合にのみ実行される（FR-083）。backend は helper 失敗時に `legacy_fallback_available`、失敗 stage、理由、log path を含む update error を返し（FR-082）、frontend は「旧方式の macOS 認証ダイアログでは osascript と表示される可能性がある」旨を明示した GWT modal を表示してから確認イベントを送る。

### completion reconciliation（2026-05-10、コメント側の記録）

2026-05-10 の completion reconciliation で、基底〜Phase 14 時点の各契約の実装・検証状況が原典コメントに記録されている。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2041 から転記。基底仕様（FR-001〜017）に、bundle update 契約（2026-04-20）、macOS 署名 DMG（2026-04-21）、Windows per-user MSI（2026-04-21）、asset contract single source 化（2026-04-21）、Windows updater migration（2026-04-21）、CTA 一体化（2026-05-07）、5min ポーリング（2026-05-06）、CTA 文言（2026-05-07）、CTA dismiss（2026-05-08）、CTA hardening（2026-05-09）、Phase 14 post-click modal（2026-05-10）、modal polish（2026-05-28）、arch 別 DMG（2026-06-16）、authorization helper（2026-07-06）、共有レイアウト（2026-07-19）の各追補と、Part 2 の Issue 参照型追補群（#4801〜#7247）を帰属つきで取り込んだ。原典のシナリオ番号重複（14 / 15）と欠番（17 / 18）を転記注記に記録した。
- 束ね記録（2026-12-04、#8148 第18弾）: Issue #1338（起動時アプリ更新チェックの取りこぼし防止（遅延 + 再試行））を本仕様へ束ねた。照合結果: #1338 の FR-700（起動時更新チェックをアプリ起動から 3 秒遅延して開始する）は、本仕様 FR-001（起動後 3 秒に GitHub Releases API で最新バージョンを確認）と FR-035（GUI 起動 3 秒後に初回チェック）に引き継がれている。FR-701（起動時チェックが失敗した場合は 3 秒間隔で最大 3 回再試行する）は、本仕様 FR-002（失敗した場合、3 秒間隔で最大 3 回リトライ）に引き継がれており、FR-037 も「FR-002（起動時 3 回リトライ）は初回チェックでのみ適用」と存続を明言している。FR-702（再試行中に available を取得した場合は更新通知トーストを 1 回だけ表示する）は、FR-004（新バージョン検出時のトースト通知）と FR-036（初回検出時に限りトーストを表示し、同一 latest version への重複検出では再表示しない）に引き継がれている。FR-703（全試行が失敗した場合はユーザー向け失敗トーストを表示しない）は、FR-002（全失敗時はサイレント（エラー非表示））と基底シナリオ 3（起動時チェック失敗・リトライ・サイレント失敗）に引き継がれている。NFR-700（UI 初期表示をブロックしない非同期実行）は FR-035 のポーリング設計に、NFR-701（全 OS 共通）は本仕様の更新フロー全体がプラットフォーム共通の契約として記述されている前提に含まれている。FR-704（起動時チェック失敗時にフロントエンドとバックエンドのログへ失敗情報を記録する）は、本仕様の本文に同形の明記を確認できないため引き継がない。FR-705（手動更新チェックコマンド `check_app_update` / `apply_app_update` の公開インターフェースを変更しない）の具体的な Tauri コマンド名は現行の gwtd／WebSocket 方式へ置き換わったため引き継がない（手動更新チェックの導線自体は基底シナリオ 4（`gwt update` 手動コマンド）と更新 CTA の導線に引き継がれている）。#1338 は 2026-03-09 に「Superseded by Unity migration #1553」で閉じられたが、Unity 移行系列（#1539〜#1557）は不採用のため束ね先とはならず、現行仕様である本仕様を束ね先とする（目視判定）。
- v1 r2（2026-12-08、#8149）：オーナー指示（2026-12-05、Issue #8213）を反映し、RC チャンネルを前提にした自動更新の定め（FR-RC1〜FR-RC3、AC-RC1〜AC-RC3）を追加した。実施は再設計・再構築の後。適用のタイミングの条件、透明適用との関係、通知の頻度は未整理（本文に記録）。FR-RC3 と受け入れ基準の文面は起草時の案。変更要求ドラフトであり、決定の原文（DECISIONS.md「リリース方式」）との突き合わせは未了。
