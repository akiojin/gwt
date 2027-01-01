---
id: installer-and-update
title: インストーラとアップデート — 配布 asset 契約・自動更新・更新 CTA・プラットフォーム別 installer
area: release
version: 23
revision: 1
status: current
depends_on:
  - runtime-daemon
issues:
  - 2041
  - 8213
  - 8211
supersedes_issues:
  - 2041
  - 1338
---

# インストーラとアップデート — 配布 asset 契約・自動更新・更新 CTA・プラットフォーム別 installer

> 転記注記：出典は Issue #2041 のコメントに格納された SPEC 本体（`artifact:spec`、2026-11-27 再掲の 2 部構成が現行形）。原典は基底仕様（FR-001〜FR-017、シナリオ 1〜8）に多数の追補が同居する複合 artifact であり、各追補は節見出しに日付と根拠を明記して取り込んだ。FR-001〜FR-092 は原典 ID を保持する。受け入れ基準への対応づけ：シナリオ 1〜38 を文書順に AC-001〜AC-038 へ（**原典の番号重複**：シナリオ 14 / 15 は 2026-05-07 CTA 追補と 2026-05-06 ポーリング追補の両方に異なる内容で存在し、シナリオ 17 / 18 は欠番である。本ファイルでは文書順に一意化した）、SC-001a/b を AC-039〜AC-040 へ、SC-001c/d を AC-041〜AC-042 へ、SC-014a〜e を AC-043〜AC-047 へ、SC-015a〜e を AC-048〜AC-052 へ対応づけた。Part 2 の Issue 参照型追補（#4801 等）は、受け入れ基準が参照先 Issue 側にあるため、本ファイルでは FR 本文があるものだけを取り込み、他は参照として記録する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節は転記対象外。コメント側の legacy fallback event 契約（2026-07-06）は設計節へ取り込んだ。 追記（v2 r1、2026-12-08）: 原典の現行の spec コメントは 7467245315／7467245566（いずれも 2026-12-06 作成の再掲）である。原典の Part 2 の Issue 節が ID を付けて定義している受け入れ基準 11 件（AC-5351-1〜4、AC-6757-1〜3、AC-6769、AC-6914、AC-7072、AC-7247-1）を、原典の ID と文面のまま、受け入れ基準の節の末尾に原典の節名の小見出しで収録した（原典で AC-7072 は未チェック、AC-5351-1〜4 はチェック欄なし、残り 6 件はチェック済み）。また、本文が原典より短かった 11 件を原典の全文に差し替えた：FR-006・FR-015（原典の子の箇条書き〔asset 名の一覧〕が落ちていた。一覧の `gwt-macos-universal.dmg` は FR-071 で現行の契約から外れている）、FR-5351-2・FR-5510-1・FR-5510-2・FR-6757-2・FR-6769-1・FR-6769-2・FR-6914-1（「後続は原典参照」で切っていた）、FR-7249（「本文は原典参照」としていた）、AC-045（原典 SC-014c の要旨だった）。 追記（v3 r1、2026-12-09）: 原典の現行の spec コメント（7467245315／7467245566）を箇条単位で読み直した。AC-001〜AC-038 は原典の番号つきの手順を順序どおりにつないだ文で、語句の欠落は無い。原典が ID を付けていない規範の文で本ファイルに無かったものを、原典の文面のまま加えた：Part 1 の成功基準 51 項目（AC-053〜AC-103）、「FR-010 refinement」（FR-093）、Issue ごとの節の本文 29 項目（FR-094〜FR-122）と受け入れの記述 14 項目（AC-104〜AC-117）、各節の Out of Scope。これにより、上の「他は参照として記録する」とした Issue 参照型追補（Issue #4801 ほか）の本文も本ファイルに入った。Issue #8211・Issue #3019 の節は、原典の現行の版にあり、本ファイルには参照の記録も無かった。

## 目的と対象範囲

gwt の配布と更新の契約を定義する。対象は、GitHub Releases の asset 契約（stable name と bundle 構成）、起動時・定期ポーリングによる更新検出、更新 CTA（単一ボタン化、文言、dismiss、interaction hardening、post-click modal）、プラットフォーム別 installer（macOS 署名済み DMG・arch 別 DMG・authorization helper、Windows per-user MSI と migration）、npm / bunx 配布、更新再起動後の回復（drain、pending manifest、適用結果の回収）である。

## 対象外

- リリース手順そのもの（release-flow、#1932 の範囲）。
- gwtd との bundle 責務分界の定義（runtime-daemon、#2077 の範囲。本仕様はその実装側契約を持つ）。

原典の各節が Out of Scope として書いている項目（原文）：

- 2026-07-19 追補（更新 CTA と alerts の右下共有レイアウト）
  - SPEC #3206 の notification center history への更新 CTA 統合は Out of Scope とする
  - Backend update protocol、download / restart state machine、更新 CTA の Project Bar / sidebar 移設は変更しない
- Issue #5351
  - updater/apply/resume redesign, launch-ledger changes, general daemon PID recovery, Work authority repair (#5335).
- Issue #5343（2026-10-13 追補）
  - 更新基盤/drain/quiescence の再設計、設定再移行、無関係 UI。
- Issue #5510
  - installer privileges, new release assets, drain policy redesign, version-only duplicate launch termination, recovery of unrelated corrupt executions.
- Issue #6001
  - update UI, installer/apply/restart logic, shared GitHub client redesign.
- Issue #5343 Windows per-user 回帰（2026-10-31 追補）
  - installer authoring変更、UAC代理、停止/復帰基盤の再設計。
- Issue #6757
  - updater architecture, restart/drain policy, privilege handling, actual installation or OS reboot.
- Issue #6769
  - macOS installation replacement root cause (Issue #3807), failed-attempt terminal cleanup (Issue #6757).
- Issue #6914
  - installer execution on the real machine, privilege fallback, updater/UI redesign and unrelated admission races.
- Issue #7072
  - starting ghost panes (Issue #7015), updater redesign, real installation or OS restart.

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
  - macOS installer: `gwt-macos-universal.dmg`
  - macOS portable fallback: `gwt-macos-x86_64.tar.gz`, `gwt-macos-arm64.tar.gz`
  - Windows installer: `gwt-windows-x86_64.msi`
  - Windows portable fallback: `gwt-windows-x86_64.zip`
  - Linux portable: `gwt-linux-x86_64.tar.gz`, `gwt-linux-aarch64.tar.gz`
- **FR-007**: 適用は `__internal apply-update` / `run-installer` サブプロセス経由（親プロセス終了後に置換・再起動）
- **FR-008**: `gwt update` サブコマンドで手動チェック＆適用（TTL 無視、force=true）
- **FR-009**: 環境変数 `CI=true` の場合、更新チェックをスキップ
- **FR-010**: TTL 内（24h）は GitHub API を再度呼ばずキャッシュ結果を使用
- **FR-011**: Help メニュー（または同等の UI 要素）に "Check for Updates..." エントリを追加
- **FR-012**: macOS で実行中バイナリが `.app` bundle 外（CLI / Homebrew install など）にある場合、`choose_apply_plan` は target の親ディレクトリが書き込み可能なら portable archive を優先し、in-place 置換できない場合は DMG / PKG installer にフォールバックする
- **FR-013**: macOS の DMG / PKG 適用後は、`target_exe` が `.app` bundle 外なら `/Applications` 配下にインストールされた `.app` の実行ファイルを再起動対象として解決する
- **FR-014**: macOS の DMG 適用は copy-then-swap で行い、copy 成功前に既存 `.app` を削除しない
- **FR-015**: GitHub Release は installer と portable asset を stable name で同時に公開する
  - Linux: `gwt-linux-x86_64.tar.gz`, `gwt-linux-aarch64.tar.gz`
  - macOS: `gwt-macos-x86_64.tar.gz`, `gwt-macos-arm64.tar.gz`, `gwt-macos-universal.dmg`
  - Windows: `gwt-windows-x86_64.zip`, `gwt-windows-x86_64.msi`
- **FR-016**: npm postinstall と `bin/gwt.cjs` は raw binary ではなく portable archive を取得し、同じ release asset 契約を参照して `bin/gwt` / `bin/gwt.exe` を配置する（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）
- **FR-017**: Node package が `"type": "module"` でも postinstall / launcher は実行可能であること（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）

### 2026-04-20 更新: Runtime Daemon bundle update 契約

- **FR-018**: update payload は `gwt` と `gwtd` を同一 bundle として扱い、片方だけを steady-state に残す部分更新を許可してはならない。
- **FR-019**: startup update check と `gwt update` は bundle version を解決し、post-update の `gwt` と `gwtd` が同一 revision であることを確認しなければならない。
- **FR-020**: installer、portable archive、npm / bunx、Docker bootstrap は bundle contract を共有し、binary ごとに別 version source を持ってはならない。（廃止済み：この行のうち、npm・bunx に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）

### 2026-04-21 更新: macOS signed/notarized DMG 契約

- **FR-021**: macOS Release workflow は `APPLE_CERT_APP_BASE64`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_ID_PASSWORD`, `APPLE_TEAM_ID` を使い、`GWT.app` と `gwt-macos-universal.dmg` を Developer ID Application 署名・notarization・staple 済みで公開しなければならない。
- **FR-022**: macOS DMG 生成後、CI は `codesign --verify`, `xcrun stapler validate`, `spctl --assess`, `hdiutil attach` による検証を行い、いずれかが失敗した場合は release asset upload 前に fail しなければならない。（2026-12-29 追加：署名は、どれも Apple の時刻の印を付ける。時刻の印が返らない時だけ、間を空けて合計3回まで同じ署名を試す。ほかの失敗はすぐ止める。印の無い署名や、別の身元での署名に替えることはしない。署名の後に、印が付いていることを確かめる）
- **FR-023**: macOS portable archive に含める `gwt` / `gwtd` は Developer ID Application 署名済み binary とし、npm / bunx install でも未署名 binary を配布しない。（廃止済み：この行のうち、npm・bunx に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）

### 2026-04-21 更新: Windows per-user MSI usability 契約

- **FR-024**: Windows MSI は per-user installer とし、管理者権限なしで `%LOCALAPPDATA%\Programs\GWT` に `gwt.exe` / `gwtd.exe` を配置しなければならない。
- **FR-025**: Windows MSI は install folder を user `PATH` に追加し、アンインストール時にこの PATH 追加を削除しなければならない。
- **FR-026**: Windows MSI は Start Menu に `GWT` shortcut を作成し、アンインストール時に削除しなければならない。Desktop shortcut は作成しない。
- **FR-027**: Windows build は、Windows executable resource、MSI metadata、Start Menu shortcut、native window icon に同じ GWT アイコンを使用しなければならない。アイコンの形は FR-124 に従う。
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
- **FR-037**: ポーリング失敗時は指数バックオフ (5min → 10min → 20min → 60min cap) で間隔を延長する。次の成功で 5min interval にリセットする。FR-002 (起動時 3 回リトライ) は初回チェックでのみ適用、定期ポーリング中は本 FR のバックオフが優先される。自動で始めた取得が失敗したときは、同じ版の取得を、待ってからやり直す（5min → 10min → 20min → 60min cap。別の版では 5min に戻る）。人が始めた取得と、人が取り消した版は、自動ではやり直さない。
- **FR-093**: TTL 24h キャッシュは `gwt update` CLI (FR-008 force=true) と GUI 定期ポーリング (FR-035 force=true) で実効的に bypass される。`DEFAULT_TTL = 24h` 定数は維持し、外部呼び出し側で force flag を制御する。（原典「FR-010 refinement」。独立の番号なし、転記時に付番）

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
- **FR-123**（FR-053、FR-058 の補足、2026-12-27）: `#update-modal` は、更新のいまの段を `Download`、`Check`、`Restart` の 3 つで示す。最後のバイトが届いてから `UpdateReady` が来るまでを `Check` とする（取得した物の照合と取り出し）。`Restart now` を押した後は `Restart` の段を出し、操作は `Close` だけを置く（gwt が再起動を先へ延ばすことがあるため）。gwt との接続が切れたら、新しい gwt が起動中で、ページが自分でつながり直すことと、数分たっても戻らない時は gwt を動かすパソコンで開くことを書く。つながり直して gwt が版を答えたら閉じ、このページが覚えていた更新の案内を消す。求めた版と違う時も、取得済みとは言わない（再起動を始めた時に、取得した物の控えは消えている）。失敗、Windows の再起動待ち、次の更新の案内は、gwt の答え（`update_settings`、`update_state`）から出す。段を出すために、取得、適用、再起動の条件と順は変えない。 再起動を始めたのが別のページ、スマホ、自動の更新でも、待っていた版の gwt が答えた時は、どのページでも更新のボタンと知らせを消す。
- **FR-064**: `apply_update_state_and_exit` は撤去し、`start_update_download` / `commit_update_restart_now` / `commit_update_later_pending` の 3 関数に分割しなければならない。`std::process::exit(0)` は `commit_update_restart_now` 内でのみ呼ばれ、download 中・ready 状態・Later 選択時には親プロセスを終了してはならない。
- **FR-065**: update stage (`download_start` / `download_progress` / `download_complete` / `persist_pending` / `replace_binary` / `spawn_new` / `cancel` / `fail`) は `~/.gwt/logs/update-<YYYY-MM-DD>.log` に append され、`[Open log]` ボタンは、画面の中の gwt 全体のログ（logs-window FR-010）を開かなければならない。スマホや別のパソコンの画面でも読めるようにするためである。プロジェクトを開いていないページ（`/`）でも、同じログをその場の画面で開く（logs-window FR-028）。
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

- **FR-078**: macOS DMG / app bundle 更新の primary path は `/usr/bin/osascript` を呼び出してはならない。GWT に同梱された署名済み helper 経由で privileged install を実行しなければならない。（置き換え、2026-12-26、#2041：`/usr/bin/osascript` を起動しない規則は有効。helper は別の app として同梱せず、gwt の更新役のプロセスが、その中で管理者の許可を求める（FR-2041-4））
- **FR-079**: `GWT Update Helper` は `GWT.app` 内に bundle され、Developer ID 署名、notarization、staple、Gatekeeper 検証の release gate に含まれなければならない。（廃止済み：2026-12-26、#2041。別の helper app は作らない。常駐する特権の部品と、署名する対象を増やさないためである。代わりは FR-2041-4）
- **FR-080**: helper が実行できる操作は GWT update install に必要な検証済み source / target / backup path の copy-then-swap と restart 支援に限定し、任意 shell command を受け取ってはならない。
- **FR-081**: macOS の権限要求は GWT / `GWT Update Helper` から開始され、認証ダイアログが `osascript` ではなく GWT または GWT Update Helper と識別できる状態で表示されなければならない。
- **FR-082**: helper の登録、認証、実行が失敗した場合、backend は silent に `osascript` fallback を実行してはならない。`legacy_fallback_available`、失敗 stage、理由、log path を含む update error を frontend に返さなければならない。（置き換え、2026-12-26、#2041：黙って `osascript` に戻らない規則は有効。戻る先が無いので `legacy_fallback_available` は返さず、理由を適用の結果に書いて、今の版を残す）
- **FR-083**: legacy `osascript` fallback は、frontend が「旧方式の macOS 認証ダイアログでは osascript と表示される可能性がある」と明示した GWT modal を表示し、ユーザーが `apply_update_legacy_fallback_confirmed` を送った場合にのみ実行してよい。（廃止済み：2026-12-26、#2041。旧方式へ戻る道を持たない）
- **FR-084**: helper 搭載前の旧バージョンから helper 搭載版へ更新する最初の 1 回は既存 `osascript` prompt が表示されうる。この migration limitation は release note または update UI / manual update guidance で説明されなければならない。（2026-12-27 補足：更新前の版が出す窓なので、更新の案内として README の macOS の節に、対象の版 v9.186.0 以前と DMG で入れ替える方法を書く）
- **FR-085**: macOS 実機の視覚検証で、helper primary path の認証ダイアログが GWT / GWT Update Helper と識別でき、`osascript` prompt ではないことを screenshot または同等 evidence で確認するまで、Ready PR / merge してはならない。（置き換え、2026-12-26、#2041：新しい入れ替えの道で、確かめる所は同じ）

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
- **FR-5351-2**（Issue #5351）: a project drain holds cross-project launches only when a usable, newer, non-deferred host pending update matches it. The diagnostic names the existing host-wide release.update.defer operation, executable from any project without that project's daemon.
- **FR-5510-1**（Issue #5510、running GUI owns an explicit CLI update）: after CLI consent and payload staging, if the user-scoped tray guard is held, dispatch the requested staged version through the existing authenticated local control token to that GUI. The GUI reuses its existing resolution, admission, resume marker, helper and graceful QuitApp coordinator. Never start a competing CLI helper when dispatch fails or the resident is incompatible.
- **FR-5510-2**（Issue #5510）: preserve standalone CLI apply when no tray owner exists. A missing/corrupt token, starting GUI, refused request, or timeout must name the owner/recovery action without exposing credentials. Existing GUI drain blockers and explicit Apply now anyway/Stop waiting remain the UI recovery path.
- **FR-5510-3**（Issue #5510）: bootstrap may apply pending state only after acquiring both singleton locks; a second launch cannot install an update while the old GUI owns the runtime.
- **FR-5510-4**（Issue #5510）: retain SPEC #3393 exact Active Session restoration; no duplicate authority implementation or automatic takeover of corrupt/ambiguous sessions is added.
- **FR-6757-1**（Issue #6757、failed update state is terminal）: normal discovery and cached candidates require a strictly newer version. Explicit Release Notes rollback remains confirmation-gated and separate.
- **FR-6757-2**（Issue #6757）: record expected/observed versions on failure, remove the matching pending manifest and managed staged payload, and consume the resume marker so another launch cannot repeat that failed attempt. Preserve a different staged release.
- **FR-6757-3**（Issue #6757）: normal discovery must not reoffer the recorded failed version. An explicit release selection may start a new attempt. A newer release remains discoverable.
- **FR-6757-4**（Issue #6757）: authoritative up-to-date state clears the old ready CTA/modal and restores the running-version header for connected clients.
- **FR-6769-1**（Issue #6769、WebView header manual update check、FR-011 restoration）: The header Check button issues a fresh GitHub release lookup, bypassing TTL, cached outcomes and periodic scheduling, with source=manual in update logs. Checking, up-to-date, available and failed states are visible beside the button; failures include the reason and rate-limit retry deadline when present.
- **FR-6769-2**（Issue #6769）: Manual check is an explicit choice under FR-6757-3 and may offer a previously failed release only when newer than the running version. Automatic checks retain failed-version suppression. Checking itself never downloads, stages or applies; existing confirmation, stage admission and drain paths handle the chosen update. Concurrent manual requests are coalesced and share the automatic lookup's serialization boundary.
- **FR-6769-3**（Issue #6769）: A previous mismatch is shown with expected and observed versions, a retry through the normal update dialog and a manual-install release link. Never offer current or older versions.
- **FR-6914-1**（Issue #6914、Windows MSI scope enumeration re-entry）: Complete each native MSI client enumeration through ERROR_NO_MORE_ITEMS before returning a matching registration decision, so repeated admission checks on the same thread can start at index zero without ERROR_INVALID_PARAMETER (87).
- **FR-6914-2**（Issue #6914）: Preserve the existing per-user, current-executable, writable-target, MSI metadata, legacy migration and fail-closed unknown-scope guards. Do not infer per-user eligibility after an enumeration error.
- **FR-6914-3**（Issue #6914）: Preserve the existing PM/GUI diagnostic and manual-action path on refusal, and the existing failed-version/drain-release behavior; no unattended retry loop for a rejected update.
- **FR-7250-1**（Issue #7250、自動適用の取消操作と猶予の表示）: `scheduled` 中は更新通知に残り秒数と明示的な取消ボタンを表示する。通知本文は操作を持たず、ボタンだけが既存の取消要求を送る。
- **FR-7250-2**（Issue #7250）: 猶予開始後の経過に合わせて残り秒数を更新する。適用可否はバックエンドの状態に従い、予定の終了後は取消操作とカウントダウンを片付ける。
- **FR-7249**（Issue #7249、更新 payload の完全性検証）：更新 payload は対象リリースの asset digest (SHA-256) とダウンロード完了後に照合する。digest が欠けるか不一致の場合は、理由をログとエラーに残し、展開・適用・manifest 永続化へ進まない。受け入れシナリオでは、同じ asset URL が異なるバイト列を返したときに更新準備が失敗する。
- **FR-7247-1**（Issue #7247、installer と CLI の適用結果回収）: installer と GUI なし CLI は、ヘルパー起動前に適用対象を resume marker に記録する。次回起動で実行中の版と照合し、apply-result に成否を保存する。
- **FR-7247-2**（Issue #7247）: CLI が先に精算した場合も次回 GUI 起動時に結果を通知する。失敗通知から既存の Release Notes による明示的な再試行を案内する。
- **FR-7247-3**（Issue #7247）: ヘルパーが稼働中は、別の CLI や GUI の起動から適用失敗を確定せず、使用中の payload を保持する。CLI の --check は精算を行わない。
- **FR-2041-1**（Issue #2041、更新の失敗からの復帰）: 元の gwt が終了した後に、置き換えまたは installer が失敗した場合、ヘルパーは元の実行ファイルを元の引数で起動し直す。起動した版は FR-6757-2 のとおり失敗を記録し、同じ更新を繰り返さない。元の gwt が期限までに終了しない場合と、`gwt update` による更新では起動しない。
- **FR-2041-2**（Issue #2041、遅い回線での取得）: 更新 payload の取得は、転送の全体の時間では打ち切らない。何も受信しない時間が 30 秒続いた場合に失敗とする。取消はいつでもできる。
- **FR-2041-3**（新しい版が動くかの確認）: ヘルパーは、置き換えの前に、新しい gwt と gwtd に `--version` を尋ねる。起動できない、または失敗で終わったときは、置き換えずに失敗とし、FR-2041-1 で元の実行ファイルに戻る。ただし v9.184.0 以前の gwt は `--version` を知らず、知らない指定として終了コード 2 で終わる。前の版へ戻せるように、gwt がこのコードで終わったときは起動できたとみなす（gwtd は前から答えるので対象にしない）。30 秒以内に終わらないときは、遅いだけとみなして進む。macOS の dmg と、実行ファイルをそのまま置き換える更新が対象で、installer が中身を取り出す更新（pkg と msi）は対象にしない。
- **FR-2041-4**: Mac で、利用者が書けない場所の gwt を手で更新する時は、更新役のプロセス（ファイルの名前は `GWT Update Helper`）が、自分の中で管理者の許可を求める。窓には、何のための許可かを 1 文で出す。管理者の権利で動かすのは、gwt が組み立てた 1 つの決まった命令（写してから入れ替える、または pkg を入れる）だけで、外から命令を受け取らない。許可は 1 回で終わり、管理者の権利を持つ部品をパソコンに残さない。断られた時と失敗した時は、今の版を残し、理由を適用の結果に書き、別の方法で求め直さない。

### Part 2: Issue 参照型追補（参照のみ記録するもの）

以下の追補は受け入れ基準・要件の正本が参照先 Issue 側にあるため、本ファイルでは参照として記録する（詳細は各 Issue を正とする）。追記（v3 r1）：原典の spec コメントがこれらの節に書いている本文は、下の「Part 2: Issue 節の本文」に収録した（この一覧に無い Issue #8211・Issue #3019 の節を含む）：

- Issue #4801（2026-09-30 / 10-01）：unattended download and observable drain（AC-1〜6）、preserve failed apply for recovery（AC-7〜10）。
- Issue #4933（2026-10-02）：newer release replaces a staged update（AC-1〜5）。
- Issue #5297：pending manifest lock release under concurrent forks（散文、manifest lock）。
- Issue #5343（2026-10-13 追補）：更新由来と昇格の条件（AC-1〜9、failure-safety の明確化）。2026-10-31 追補：Windows per-user 回帰（AC-10〜12）。PR #6596 による MSI exit 3010 の扱いの refinement。なお #2041 は 2026-10-30 に #5343 Windows per-user 回帰の親 Issue として reopen された記録がコメント側にある。
- Issue #6001：authenticated release checks and rate-limit recovery（AC-1〜3）。
- Issue #7072：stopped execution drain and retained diagnostics（散文、AC-7072 は未チェックのまま原典に残る）。
- Issue #7526：waiting agents across update restart（散文）。
- Issue #7614：更新再起動後の実装枠回復（散文）。
- Issue #7246：ダウンロード取消の競合（FR-055 の refinement、散文）。

### Part 2: Issue 節の本文（原典に ID なし。転記時に付番）

原典の spec コメントが Issue ごとの節に ID なしで書いている要件の文を、原典の文面のまま書き出した（FR-094〜FR-122。節の順は原典の順）。受け入れの記述は受け入れ基準の節の AC-104〜AC-117 にある。

- **FR-094**: Autonomous projects with auto-apply enabled must start the shared download/staging path on update discovery without a click (AC-1). Drain start and current blocking pane/execution identities must reach the update log (AC-2). Existing quiescence/grace/graceful apply remains the sole automatic restart path (AC-3). A bounded drain notice names blockers and explains that new Monitor launches are held and which action can clear the blockers (AC-4); running agents are never killed. release.status must expose staged version and drain state (AC-5, implementation coordinated with #4800). Requested cargo test and workspace clippy commands must pass (AC-6).（原典 Issue #4801 の節（2026-09-30）。元は ID なし、転記時に付番）
- **FR-095**: Pending payload state must survive helper spawn and a resume version mismatch. Only confirmation that the running version is at least the pending version clears the pending manifest. An unresolved resume marker prevents bootstrap from immediately applying the same payload in a restart loop; the next running application can explicitly retry the retained payload through the existing update action. The existing refusal of unattended reapplication of a failed version remains in force. Helper installation errors must reach the update log rather than stderr alone. `release.status` must report the recorded expected/observed version mismatch and an executable recovery action; an absent payload must not be described as ready to apply. No change to administrator authorization, release generation, or the #4800 staged/drain projection is included.（原典 Issue #4801 の節（2026-10-01）。元は ID なし、転記時に付番）
- **FR-096**: The newer public version takes precedence over a downloaded, deferred, or failed older version. Discovery must replace the old ready CTA and modal, invalidate the older pending manifest and staged payload, and prevent Restart from consuming a manifest for a different requested version. Discovery during download must remain actionable after staging finishes. Existing five-minute polling and same-version Later suppression remain unchanged. Apply failures themselves and update-drain launch policy are out of scope.（原典 Issue #4933 の節。元は ID なし、転記時に付番）
- **FR-097**: Manifest staging, defer, cleanup and apply-start must release their kernel lock when the critical section ends, including when a concurrent fork retains an inherited descriptor before exec. Genuine concurrent writers retain the existing blocking-staging and fail-closed mutation policy. Manifest format and update UI behavior remain unchanged.（原典 Issue #5297 の節。元は ID なし、転記時に付番）
- **FR-098**: manifest に origin (`manual_later` / `automatic`) を保存する。旧形式の不在値は manual_later。手動ダウンロード/明示 Later は手動、自動ダウンロードは自動。（原典 Issue #5343 追補（2026-10-13）の箇条 1。元は ID なし、転記時に付番）
- **FR-099**: auto_apply_deferred は独立した明示保留として自動起動/予定適用より優先する。明示 Restart now は既存通り保留を迂回する。（原典 Issue #5343 追補（2026-10-13）の箇条 2。元は ID なし、転記時に付番）
- **FR-100**: 新しい有効な手動 pending は全体設定によらず GUI 起動前に適用する。自動 pending は全体 Auto-apply ON かつ起動で復元する open session tab に Autonomous のプロジェクトがある場合だけ許す。recent projects/全保存プロジェクトは open の証拠にしない。不明/読取失敗は staged を保持する。（原典 Issue #5343 追補（2026-10-13）の箇条 3。原典はこの箇条に「FR-062」と付けており、基底の FR-062 の無条件 bootstrap 適用を狭める。番号が重なるため転記時に付番）
- **FR-101**: DMG は copy-then-swap を維持し、置換先を現在ユーザーが書き換え可能なら通常権限で実行する。自動適用では helper も昇格不可とし、管理者権限が必要なら staged のまま手動 CTA と既存通知センターに理由を出す。（原典 Issue #5343 追補（2026-10-13）の箇条 4。元は ID なし、転記時に付番）
- **FR-102**: 自動 pending は helper 起動後も保持する。同一版の resume marker または失敗結果がある場合、bootstrap の再自動適用を止め、既存 settlement と手動 CTA に到達させる。成功再起動は既存 stale-version cleanup で manifest を消す。新しい版と明示 manual_later はこの失敗保留に巻き込まない。（原典 Issue #5343 failure safety clarification。元は ID なし、転記時に付番）
- **FR-103**: Use available GH_TOKEN, GITHUB_TOKEN, or gh credentials for the canonical GitHub release API only. Keep credentials out of logs, downloads, redirected requests and custom API origins; retain anonymous public checks when credentials are unavailable.（原典 Issue #6001 の節の箇条 1。元は ID なし、転記時に付番）
- **FR-104**: On 403/429 classify primary/secondary rate limiting from response metadata and distinguish other forbidden responses in the update log. Preserve the server retry deadline in failure metadata; startup and periodic polling must not retry before it and should resume at that deadline instead of the ordinary failure ladder.（原典 Issue #6001 の節の箇条 2。元は ID なし、転記時に付番）
- **FR-105**: 正式 GWT per-user MSI（ProductName/UpgradeCode、ALLUSERS 空、WordCount bit 3）と現在ユーザーの実インストール範囲、対象ディレクトリへの書込み可を確認できた場合、WindowsMsi の種類だけで昇格必須としない。（原典 Issue #5343 Windows per-user 回帰の追補（2026-10-31）の箇条 1。元は ID なし、転記時に付番）
- **FR-106**: 自動適用は通常権限の msiexec を使用し、RunAs や legacy migration の許可を渡さない。helper でも適用前に同じ確認を行う。（原典 Issue #5343 Windows per-user 回帰の追補（2026-10-31）の箇条 2。元は ID なし、転記時に付番）
- **FR-107**: machine/未知の範囲、書込み不可、legacy ProgramFiles 実体がある場合は staged と既存の具体的理由/手動導線を維持する。明示的手動 migration、全project再起動確認、由来/OFF/drain/checksum/resume/適用後version検証を維持する。旧machine登録を自動削除しない。（原典 Issue #5343 Windows per-user 回帰の追補（2026-10-31）の箇条 3。元は ID なし、転記時に付番）
- **FR-108**: Windows MSI exit 3010 means installation completed but an OS restart is required. Persist that fact in the existing update-resume marker (legacy default false); when the next process still runs the old version, expose reboot-required/pending instead of ordinary failed update, retain staged state and the retry hold, and instruct the user to restart Windows. A matching running version still settles success and clears pending. Never initiate an OS reboot. This preserves the original actual-version acceptance boundary.（原典 Issue #5343 review refinement (PR #6596)。元は ID なし、転記時に付番）
  - 補足（2026-12-26、#7007、実装の形）：管理者の許可で動かした MSI も、終わりの番号を受け取って同じに扱う。どちらも `/norestart` で動かし、gwt は Windows を再起動しない。マーカーに `os_restart_required` を残し、Windows の起動した時刻がその適用より前の間は、成功とも失敗とも決めない。その間は、gwt を開くたびに知らせ、更新の画面と設定に「入っている。Windows を再起動すると使える」と出し、別の更新を探して出すことも、取得も、適用もしない。待たせていたプロジェクトは進める。Windows が起動し直した後の開始で、動いている版を見て、成功か失敗に決める。起動した時刻が分からない時は、これまでどおり失敗とする。
- **FR-109**: This amendment supersedes the failed-payload retention/manual retry rules from Issues #4801 and #5343 only when an apply has actually failed or resume reports a version mismatch. Permission refusal, operator defer, and a successful installation awaiting OS restart keep their existing rules.（原典 Issue #6757 の節の前書き。元は ID なし、転記時に付番）
- **FR-110**: A stopped Session's Active execution must reach the existing exact generation reaper during update drain, independently of Monitor enablement. Retain leases, restore protection and live/unknown holder refusal; do not infer process death from a diagnostic pane alone.（原典 Issue #7072 の節の箇条 1。元は ID なし、転記時に付番）
- **FR-111**: Retained Error/Stopped Monitor panes without a physical runtime must not consume max_active after stop. Preserve their diagnostic visibility and duplicate-pane protection; actual process census continues to reserve capacity.（原典 Issue #7072 の節の箇条 2。元は ID なし、転記時に付番）
- **FR-112**: Long-running drain exposes all blockers and the existing Apply now anyway / Stop waiting recovery actions in the GUI.（原典 Issue #7072 の節の箇条 3。元は ID なし、転記時に付番）
- **FR-113**: Primary execution owner: Issue #7526. Preserve the existing automatic drain decision: Running/Starting panes, pending claims, tracked Active execution generations (for as long as FR-126 says) and descendant verification leases are blockers. Idle/Waiting alone is not a blocker; CI/auto-merge waiting does not settle an Active execution. Two consecutive quiescent ticks and the existing 60-second grace precede automatic apply. The 1800-second duration only paces notices and never forces apply. Explicit Restart now is a separate user-requested apply path. Incident logs on 2026-11-17 at 05:05:28Z record restart_now_requested/apply_update_restart_now, not an automatic drain timeout.（原典 Issue #7526 の節の第 1 段落。元は ID なし、転記時に付番）
- **FR-114**: After any update restart, saved terminal Work retains its existing fresh-Session requirement. A stopped exact runtime proof must not erase independently verified death of that proof's PID/start-time host. With no live or uncertain process, Monitor releases or requeues the obsolete launch using the existing settlement policy, regardless of provider and without an operator stop/requeue. Keep live/unknown successor protection, registration grace, manual holds and retry budgets. A restored physical pane replaces its old reservation and counts once; real duplicate processes still consume separate capacity.（原典 Issue #7526 の節の第 2 段落。元は ID なし、転記時に付番）
- **FR-115**: host death is retained even when exact runtime classification is terminal. With no live/uncertain process and after registration grace, reaper Interrupted releases its old reservation and queues unfinished work without consuming attempts. RecoveryExhausted releases capacity without repeating the closed old-session recovery loop. Prefs remain a union; the commit path reapplies current execution evidence before publishing capacity.（原典 Issue #7526 recovery detail。元は ID なし、転記時に付番）
- **FR-116**: 更新再起動で同じ実行 Session が新しい window ID に復元された場合、Monitor は旧予約を新しい pane と重複計上しない。復元されなかった運用中の担当が複数件ある場合、旧 holder の終了と現在の作業プロセスの不在を確認したスキャンで予約を返却し、再起動可能にする。実機でのリリース後確認は Issue #7614 の AC-4 に記録する。（原典 Issue #7614 の節。元は ID なし、転記時に付番）
- **FR-117**: FR-055 の Cancel は、進行中のアセット転送を停止し、取消済みの完了結果から `UpdateReady` と pending manifest が生成されないようにする。完了の直後に Cancel を処理した場合も、対象の pending manifest を取り除き、次回起動時の bootstrap 適用を防ぐ。（原典 Issue #7246 の節。元は ID なし、転記時に付番）
- **FR-118**: 保留更新、ペイロード、再起動マーカー、最終適用結果はインストールの実行ファイルの配置で分離する。（原典 Issue #8211 の節の箇条 1。元は ID なし、転記時に付番）
- **FR-119**: 適用を始める前にペイロードの所属を検証し、不一致の理由をログに記録する。所属が不明な旧共有状態から自動適用・結果確定を行わない。（原典 Issue #8211 の節の箇条 2。元は ID なし、転記時に付番）
- **FR-120**: 別パスまたは別 HOME のインストールによる更新で、本体の適用や失敗判定が発生しない。`from_version` は適用前の稼働バイナリの版を記録する。（原典 Issue #8211 の節の箇条 3。元は ID なし、転記時に付番）
- **FR-8211-1**（Issue #8211）：FR-118 の分離は、再起動マーカーと最終適用結果に、その適用を始めた実行ファイルを記録して行う。同じ場所にある gwt と gwtd は、1 つのインストールとして扱う。別のインストールの起動は、マーカーを確定も消去もせず、適用結果も記録しない。
- **FR-8211-2**（Issue #8211）：適用を始めたインストールが 1 時間たっても戻らないマーカーは、放棄されたものとして扱う。次に起動した gwt がマーカーを消し、止めていたプロジェクトを再開する。適用結果は記録しない。放棄されたマーカーは、別のインストールの更新を妨げない。
- **FR-8211-3**（Issue #8211）：自動の再適用を止める判断と、画面の表示に使う最終適用結果は、そのインストール自身のものだけとする。実行ファイルの記録が無い旧い版のマーカーと結果は、版の更新をまたぐ再開を失わないよう、これまでどおり自分のものとして扱う。旧い版の Windows の配置から移る更新も、起動し直す場所が変わるため記録しない。
- **FR-121**: Windows で MSI を直接起動すると、インストールの進捗と完了が表示される。失敗した場合はエラーが表示され、旧 per-machine 版を検出した場合は FR-028 のアンインストール案内が表示される。（原典 Issue #3019 の節の箇条 1。元は ID なし、転記時に付番）
- **FR-122**: 通常権限の自動適用は `/quiet /norestart`、昇格を許可する更新経路は `/passive` を維持し、いずれも完了ダイアログへの操作を要求しない。（原典 Issue #3019 の節の箇条 2。元は ID なし、転記時に付番）
- **FR-124**（アプリのアイコン、2026-12-30）: gwt のアイコンは、左の丸から右の2つの丸へ分かれる枝と、その間の短い線とする。背景（`#3a3178`）、枝（`#8ab8ff`）、短い線（`#d0b0ff`）の単色の面だけで描き、グラデーション、影、光、縁の線は使わない。すべての場所の画像は `assets/icons/source/` の元の絵から `scripts/build-icons.py` が作り、元の絵だけを変えて画像を作り直していない時は検査が失敗しなければならない。32px 以下は、同じ形で線と丸を太くした絵を使う。Mac は、1024 の中の 824 の枠に入れた `icon.icns` と、macOS 26 以降の明るい、暗い、透明、色付きの見え方のための Icon Composer のファイル（リリースの時に `Assets.car` へ変える）の両方を同梱する。スマホのホーム画面には、角まで塗った画像を渡す。
- **FR-125**: 同じ版の発見は 1 回しか伝えないので、伝えた時に自動の更新を始められなかった版は、始められるようになった時に取得を始める。始められるようになるのは、自動の更新をオンにした時（画面からでも、PM が gwtd で変えた時でも）と、Work without asking のプロジェクトができた時である。設定の変更には 15 秒、プロジェクトの変更には次の確認（FR-035）までに気付く。取得の途中と、取得の失敗の後に待っている間は、二重に始めない。取得が済んでいて保留のない自動の版は、FR-113 の drain から続ける。drain の途中でオフにした版も、オンにし直すと drain に戻る。時間の外（FR-RC6）では、時間が始まるまで待つ。人が取得か適用を取り消した版は、次に gwt を開くまで、オンにし直しても始めない（FR-037）。今の版より古い版は、人が選んで取得に失敗した物でも、自分からは始めない。
- **FR-126**（FR-113 の例外、2027-01-01）: Active な実行が更新を待たせるのは、その作業の場所で担当が働いている間と、最後に働いてから 10 分までとする。働いているとは、担当のプロセスがあって画面が実行中か起動中である時、担当を始めている・開き直している途中の時、そのプロジェクトとの接続が切れていて様子が分からない時をいう。上限の終わりやレビューを待つ担当、人が止めた担当は、実行を Active のまま何日も持つことがあり、再起動で失う物が無い。担当が裏で動かし続けている物がある時（動いているツール、後から始めたプロセス、読めない事実、コンテナーの担当。見分け方は agent-seat-and-conversation FR-039 のうち、プロセスの事実と同じ）と、人の答えを待つ画面が出ている時は、再起動で途切れる物があるので 2 時間まで待たせる。サーバーや返事の無い質問は何日も続き得るので、それより長くは待たせない。コンピューターが眠っていた時間は数えない。実行の記録は変えず、担当は再起動の後も同じタスクを持つ。働いている担当を更新が止めないこと（FR-RC2）、始まるところのタスク、検証の lease の扱いは変えない。`Restart now` の前の表示は、これまでどおり Active な実行をすべて数える。
- **FR-127**（FR-113 の補足、2027-01-02）: 更新の後の最初の起動は、更新の前に開いていた担当を、古さによらず戻す。そのために、保存してある担当の記録を全部読む。戻せない記録（作業の場所がもう無い、窓を閉じてあった）のために、外のコマンドを呼ばない。記録の数だけ画面が使えるまでの時間が延びると、更新するたびに長く待つことになる。

### RC チャンネルを前提にした自動更新（オーナー指示 2026-12-05、実施の前倒し 2026-12-10、Issue #8213）

2026-12-10 のオーナー決定で、実施の時期を前倒しし、現行の gwt に入れる。RC リリースの出し方は release-flow の FR-RC1〜FR-RC10 が持つ。

- **FR-RC1**: 自動更新の取得と適用は、RC チャンネルを正とする。（Issue #8213）
- **FR-RC2**: 更新の適用は、実行中の作業とセッションを妨げないタイミングに限る。（Issue #8213）
- **FR-RC3**: 保留中の更新は、その更新を取得した実行ファイルを起動した場合に限り、起動時に適用する。別の実行ファイルを起動した場合は、その実行ファイルをそのまま起動し、保留中の更新を適用も破棄もしない。どの実行ファイルが取得したかの記録が無い保留中の更新は、起動時に適用しない。FR-062 と FR-100 の起動時の適用は、この条件を満たす場合に限る。所属の検証と記録は FR-119 と同じ定めである。（Issue #8213 の背景：2026-12-05、保留中の更新の起動時適用が、計測用のバイナリの起動を置き換え、計測が 2 回成立しなかった）
- **FR-RC4**: 更新の確認は、チャンネルに従う。RC チャンネルは、公開済みのリリース（プレリリースを含み、ドラフトを除く）のうち版番号が最も新しいものを候補にする。正式チャンネルは、最新の正式リリースだけを候補にする。チャンネルは、設定 `update_channel`（`rc` または `stable`）があればそれに従い、無ければ起動している版に従う（RC の版は RC チャンネル、正式の版は正式チャンネル）。知らない値の設定は無視する。設定ファイルがあるのに読めないときは、正式チャンネルとして扱う。前の確認の控えにプレリリースが残っていても、正式チャンネルでは候補にせず、取り直す。（Issue #8213、FR-RC1 の具体化。全利用者の既定を RC チャンネルにするかは未整理の点）
- **FR-RC5**: FR-RC2 の「妨げないタイミング」は、次のとおりとする。自動の再起動は、FR-113 の drain が静止を確かめた後（実行中・起動中の画面、保留中の claim、更新を待たせる Active な実行（FR-126）、検証の lease が無い観測が 2 回続き、猶予を経た後）にだけ始まる。利用者が再起動を明示して選んだ場合（`Restart now`、`Apply now anyway`）は、影響の表示（FR-108 系の確認）を経た利用者の選択として扱う。起動時の適用は、その gwt がまだ作業を始めていない時点で行う。（Issue #8213、FR-RC2 の具体化）
- **FR-RC6**: 自動の更新をする時間を、端末ごとに選べる。選べるのは、いつでも（`any`、初めの値）と、夜だけ（`night`、その端末の時刻で 23:00〜6:00）。保存先は設定ファイルの `update_hours`。夜だけの時、時間の外では、自動の取得、新しいタスクを止めること（FR-113 の drain）、適用、起動の時の自動の適用のどれも始めない。6:00 までに適用できなかった更新は、取得した物を残したまま drain を解き、次の 23:00 に続ける。人が押した更新と、次に開いた時に当てると人が決めた更新は、時間に関わらず進む。端末の時間帯が分からない時と、知らない値の時は、いつでもとして扱う。（2026-12-26、全体のモックの「更新する時間」）
- **FR-RC7**: 更新が成功したら、次に開いた画面で、新しい版の番号を 1 回だけ知らせる。1 日より前の更新は知らせない。更新の前に、止まる物の数を「担当」「始まるところのタスク」「終わった作業の検査」のように普通の言葉で出し、中の言葉（claim、verification lease、execution）は出さない。

未整理の点（本変更では決めていない）：(1) RC は更新の頻度が高いので、通知の出し方（FR-036 のボタンの常時表示、FR-035 の 5 分間隔の確認）を RC でどうするか。(2) 全利用者の既定を RC チャンネルにするか。本変更では、正式の版の利用者へ RC を配り始めない側を既定にした。(3) 同じ `HOME` で動く別の実行ファイルが、実行中に（起動時でなく）保留中の更新を適用する経路。`HOME` を分けることを前提とし（release-flow FR-RC9）、残りは Issue #8211（FR-118〜FR-120）が持つ。(4) `update_channel` を GUI の設定から選べるようにするか。

## 受け入れ基準

振る舞い節のシナリオ 1〜38（文書順の一意化済み番号）を、原典（Issue #2041 のコメント 7467245315）の受け入れシナリオから書き出した。原典は番号つきの手順で、各行はその手順を順序どおりにつないだものである。

注記（原典の中の新旧の食い違い。書き出しは原典のまま）：AC-001・AC-014・AC-016・AC-019・AC-021・AC-022 が述べる確認ダイアログ（`window.confirm`）は、後の FR-052（`window.confirm` を使わず modal にする）で置き換えられている。AC-009 の `gwt-macos-universal.dmg` は、FR-071（arch 別 DMG）で現行の契約から外れている。AC-001 のトーストの位置（右上）は、後の追補（右下）で変わっている。これらの行は、後の要件が優先する。

- **AC-001**: gwt GUI を起動して 3 秒後に GitHub Releases で新バージョン (v9.2.0) が検出されると、画面右上にトースト "Update available: v9.1.0 → v9.2.0 — click to apply" が 8 秒表示される。トーストをクリックすると "Update available: v9.2.0. Restart to update now?" ダイアログが表示され、Y を選択するとダウンロード・インストーラー適用（macOS: DMG, Windows: MSI）・再起動が実行される。（原典シナリオ 1：起動時自動検出・トースト表示・承認・更新）（一部置き換え、2026-12-27 に明記：新しい版は、右上のトーストではなく右下の 1 つの案内（`.update-cta`）で知らせ、押すと確認のダイアログではなく更新の窓が開いて取得が始まるが、起動の 3 秒後に確かめることと、適用して再起動することは有効。FR-038・FR-052・FR-053）
- **AC-002**: gwt GUI を起動し、起動 3 秒後のチェック結果が最新バージョンである場合、トーストは表示されない。（原典シナリオ 2：起動時に最新バージョン）
- **AC-003**: gwt GUI の起動時チェックがネットワークエラーで失敗した場合、3 秒後にリトライ（最大 3 回）し、全試行が失敗してもエラーを表示しない（サイレント）。（原典シナリオ 3：起動時チェック失敗・リトライ・サイレント失敗）
- **AC-004**: ターミナルで `gwt update` を実行すると、TTL を無視して GitHub Releases を確認し、新バージョンを検出したら "Update available: v9.1.0 → v9.2.0. Apply? [Y/n]" を表示する。Y を選ぶとダウンロード・適用・再起動が行われる。（原典シナリオ 4：`gwt update` 手動コマンド）
- **AC-005**: `CI=true gwt` で起動した場合、更新チェックは実行されない。（原典シナリオ 5：CI 環境でスキップ）
- **AC-006**: 起動時に更新チェック済み（最新）の状態で 24h 以内に再起動した場合、GitHub API は呼ばれず、キャッシュ結果を使用する。（原典シナリオ 6：TTL キャッシュ）（廃止、2026-12-27 に明記：画面のある gwt は、起動の時も 5 分ごとの確認でも、控えを使わずに GitHub へ確かめる。FR-035・FR-093）
- **AC-007**: macOS で `.app` bundle 外の `gwt` を実行しており、release に DMG と portable tarball の両方がある場合、updater は target の親ディレクトリが書き込み可能なら portable tarball を選び、non-writable なら DMG / PKG installer にフォールバックする。DMG / PKG を適用する経路では再起動対象は `/Applications` 配下の `.app` 実行ファイルになり、DMG の app bundle 置換は既存 `.app` を事前削除せず copy 成功後に swap される。（原典シナリオ 7：macOS CLI / Homebrew install からの安全な更新）
- **AC-008**: package.json が `"type": "module"` を維持した状態で `postinstall` が走ると、platform/arch に対応する portable archive を release から取得し、archive から `gwt` / `gwt.exe` を抽出して `bin/` に配置する。`bin/gwt.cjs` も同じ asset 契約を参照して on-demand install できる。（原典シナリオ 8：npm / bunx install が portable archive から実行バイナリを配置する）（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）
- **AC-009**: Release workflow の macOS jobs が実行されると、`APPLE_*` secrets から一時 keychain が作成され、universal `gwt` / `gwtd`、`GWT.app`、`gwt-macos-universal.dmg` が署名され、`gwt-macos-universal.dmg` が Apple notarization に提出されて staple される。CI が codesign / stapler / Gatekeeper / mount 検証を通過した場合のみ GitHub Release に asset を upload する。（原典シナリオ 9：macOS Release asset が署名・notarize 済みで公開される）（一部置き換え、2026-12-27 に明記：配るのは universal の DMG ではなく、機種別の `gwt-macos-arm64.dmg` と `gwt-macos-x86_64.dmg` だが、署名、公証、検証を通った物だけを公開することは有効。FR-071）
- **AC-010**: Windows ユーザーが `gwt-windows-x86_64.msi` を実行すると、MSI は `%LOCALAPPDATA%\Programs\GWT` に `gwt.exe` / `gwtd.exe` を配置し、新しい terminal で `gwt --version` が PATH 経由で実行でき、Start Menu の `GWT` shortcut から GUI を起動でき、executable / shortcut / native window に GWT アイコンが表示される。アンインストールすると PATH 追加、Start Menu shortcut、install folder が削除される。（原典シナリオ 10：Windows MSI install 後に gwt がすぐ使える）
- **AC-011**: `Program Files\GWT\gwt.exe` が存在する環境で新 MSI を実行すると、MSI は install を停止し、旧 per-machine GWT を Windows Settings からアンインストールするよう案内する。ユーザーが旧版を削除してから新 MSI を再実行すると per-user install が成功する。（原典シナリオ 11：旧 per-machine MSI がある場合は per-user install を止める）
- **AC-012**: 旧 per-machine GWT が `Program Files\GWT\gwt.exe` に入っている状態でユーザーが `gwt update` または GUI updater を実行すると、updater は Windows MSI を選択し、`GWT_ALLOW_LEGACY_MIGRATION=1` 付きで MSI を起動する。MSI install 完了後、再起動対象は `%LOCALAPPDATA%\Programs\GWT\gwt.exe` に解決され、以後の更新は per-user MSI 系列で継続する。（原典シナリオ 12：既存 Program Files install は updater で per-user MSI に移行できる）
- **AC-013**: `%LOCALAPPDATA%\Programs\GWT\gwt.exe` から実行しており、release に MSI と ZIP の両方がある場合、updater は install folder が writable でも ZIP ではなく MSI を選ぶ。Windows Settings の installed version、shortcut、PATH、file layout は次回更新後も MSI authoring と同期する。（原典シナリオ 13：per-user MSI install は future self-update でも MSI を使い続ける）
- **AC-014**: gwt GUI が `update_state` available を受信すると、右下に単一の `.update-cta` が表示され、`.update-toast` と `.update-button` は作成されない。ユーザーが CTA をクリックすると確認ダイアログが表示され、承認すると `{ kind: "apply_update" }` が送信され、CTA は `Applying update...` を表示して二重クリックを防ぐ。（原典シナリオ 14〔2026-05-07 CTA 一体化追補〕：更新通知は単一 CTA として表示され、承認後に適用を開始する）（一部置き換え、2026-12-27 に明記：案内を押すと確認のダイアログではなく更新の窓が開き、取得が始まるが、案内が 1 つだけであることと二重に押せないことは有効。FR-052・FR-053）
- **AC-015**: `.update-cta` から更新適用を承認し、Backend が `update_apply_error` を返した場合、`.update-cta` は error 状態になり失敗理由を表示する。ユーザーは同じ CTA を再クリックして再試行できる。（原典シナリオ 15〔2026-05-07 CTA 一体化追補〕：更新適用開始に失敗した場合、同じ CTA で失敗が見える）
- **AC-016**: gwt GUI を起動し（起動時は最新）、起動 3 秒後の初回チェックが UpToDate で、ユーザーが GUI を開いたまま作業を続けている間に GitHub Release に新バージョン v9.19.0 が公開されると、5 分以内のポーリングで Available を検出し、右下にトースト "Update available: v9.18.0 → v9.19.0 — click to apply" が 8 秒表示される。8 秒経過後トーストはフェードアウトするが右下フローティングボタン「Update available」が永続表示され、ユーザーがボタンをクリックすると `window.confirm("Apply update to v9.19.0 now?")` が表示され、OK で apply_update が送信されてダウンロード・適用・再起動される。（原典シナリオ 14〔2026-05-06 ポーリング更新〕：起動中の新バージョン検出と永続ボタン）（一部置き換え、2026-12-27 に明記：トーストと別のボタンではなく右下の 1 つの案内で知らせ、押すと確認のダイアログではなく更新の窓が開くが、5 分ごとに新しい版を確かめることは有効。FR-038・FR-052）
- **AC-017**: ネットワーク障害で 5min ポーリングが失敗すると次のチェックは 10min 後になり、失敗継続で 20min → 60min と倍増して 60min で cap する。ネットワーク復帰後、最初の成功チェックで interval が 5min にリセットされ、失敗・成功に関わらず frontend は無音である（バックオフ中はエラー表示しない）。（原典シナリオ 15〔2026-05-06 ポーリング更新〕：ポーリング連続失敗時の指数バックオフ）
- **AC-018**: `CI=true gwt` で起動した場合、初回チェックも定期ポーリングも実行されず、WebSocket `update_state` イベントは送信されない。（原典シナリオ 16〔2026-05-06 ポーリング更新〕：CI 環境でポーリング自体を起動しない）
- **AC-019**: gwt GUI が `update_state` available を受信すると、右下の単一 `.update-cta` は `Update available: v9.23.0 - Click to update` と表示され、同じ文言が `title` と `aria-label` にも設定される。CTA をクリックすると既存どおり確認ダイアログが表示され、承認時のみ `apply_update` が送信される。（原典シナリオ 19：更新 CTA はクリック可能な更新導線として読める）（一部置き換え、2026-12-27 に明記：案内を押すと確認のダイアログではなく更新の窓が開き、取得が始まるが、案内の文言と、それを `title` と `aria-label` にも付けることは有効。FR-052・FR-053）
- **AC-020**: gwt GUI が `update_state` available を受信すると、右下の単一 `.update-cta` は更新適用 button と close icon button を表示する。ユーザーが close icon button を押すと `.update-cta` は DOM から削除され、`apply_update` は送信されず確認ダイアログも表示されず、その後 `update_state` available を再受信すると `.update-cta` は再表示される。（原典シナリオ 20：更新 CTA を一時的に非表示にできる）
- **AC-021**: ユーザーが `.update-cta` の更新適用 button を押して確認ダイアログを承認すると、`.update-cta` は `Applying update...` を表示し、close icon button は表示されない。`update_apply_error` を受信した場合は error 状態になり、retry と close icon button が表示される。（原典シナリオ 21：適用中は CTA を消せない）（一部置き換え、2026-12-27 に明記：確認のダイアログは出さず、案内を押すと更新の窓が開くが、適用中は案内を消せないことと、失敗したらやり直しと閉じる操作を出すことは有効。FR-052・FR-053）
- **AC-022**: gwt GUI が `update_state` available を受信すると、右下には `button#update-cta` が 1 つだけ表示され、`.update-toast` と `.update-button` は DOM に残らない。ユーザーが `#update-cta` 自体をクリックすると確認ダイアログが表示され、承認すると `{ kind: "apply_update" }` が送信され、CTA は `Applying update...` を表示して dismiss control は表示されない。（原典シナリオ 22：更新 CTA 全体がクリック可能な単一 button として動作する）（一部置き換え、2026-12-27 に明記：案内を押すと確認のダイアログではなく更新の窓が開き、取得が始まるが、案内全体が 1 つのボタンであることと、適用中に消せないことは有効。FR-052・FR-053）
- **AC-023**: 何らかの stale DOM により `.update-toast` と `.update-button` が存在する状態で gwt GUI が `update_state` available を受信すると、frontend は `.update-toast` と `.update-button` を削除し、右下の更新通知は単一 `#update-cta` に統一される。（原典シナリオ 23：旧 split UI が残っていても次の update_state で正規化される）
- **AC-024**: `.update-cta` をクリックすると `#update-modal` が開き、`downloading` 状態でタイトル `Updating gwt`、progress bar、`12.4 MB / 15.8 MB` のような byte counter、`[Cancel]` が表示され、backend からの `update_progress` イベントごとに progress bar と byte counter が更新される。download が完了すると modal は `ready` 状態に遷移し、タイトル `Update ready`、`v9.25.0 → v9.26.0` の説明、`[Later] [Restart now]` が表示される。（原典シナリオ 24：クリック後に進捗 modal が開き、ダウンロード完了で Update ready に遷移する）
- **AC-025**: 進捗 modal の最中に backend で download error が発生し、backend が `update_apply_error { stage: "Download asset", reason: "HTTP 503", log_path: "..." }` を送信すると、`#update-modal` は `failed` 状態に遷移し、`Stage` / `Reason` / `Log path` / `[Open log] [Retry] [Close]` を表示する。`[Retry]` は download を再実行し、`[Open log]` は画面の中の gwt 全体のログを開き、`[Close]` は modal を閉じて CTA を `available` に戻す。（原典シナリオ 25：失敗は同じ modal の `failed` 状態で詳細表示される）
- **AC-026**: `Update ready` 状態で `[Restart now]` をクリックすると、開いている全 pane / Agent session が SIGTERM → SIGKILL され、helper が pending binary を swap して新 gwt を再起動する。同じ状態で `[Later]` をクリックすると、modal が閉じ、download 済 binary は `~/.gwt/pending-update/v9.26.0/` に保持され、CTA は `Update v9.26.0 ready — Restart now` に変わって `x` (dismiss) ボタンが表示され、同 session の polling は停止する。（原典シナリオ 26：`[Restart now]` で確認なし即 restart、`[Later]` で binary 保持）（一部置き換え、2026-12-27 に明記：`Restart now` は、止まる作業を見せて確かめてから再起動し、`Later` の後も新しい版の確認を続けるが、取得した物を残して案内の文を変えることは有効。specs/gui/release-notes-window.md FR-029、FR-096・AC-105）
- **AC-027**: `[Later]` を選んだ後にユーザーが gwt を手動で quit して次回 gwt を起動すると、bootstrap が `~/.gwt/pending-update/v9.26.0/manifest.json` を読み、`current_version (9.25.0) < pending_version (9.26.0)` を確認し、asset checksum が manifest と一致することを検証する。その後 `replace_bundle_executables` で binary を swap して pending dir を cleanup し、同 args で `exec` し、ユーザーには新バージョンが起動したように見える。（原典シナリオ 27：次回起動時に pending binary が透明適用される）
- **AC-028**: update download が完了して `#update-modal[data-state="ready"]` が表示されると、panel は内容量に対して過大ではなく、background scrim により terminal content より modal が優先され、body text は `gwt vX.Y.Z is ready to install.` と表示される。`View release notes` は subdued link-style action として表示されて `Later` / `Restart now` と同じ button group には混ざらず、`Later` と `Restart now` は同じ高さ・typography・focus-visible contract を持つ。（原典シナリオ 28：Update ready modal が compact な operational dialog として見える）
- **AC-029**: Release workflow の macOS DMG job が実行されると、arm64 target から `GWT.app` が作成され、`gwt` / `gwtd` の `lipo -archs` が `arm64` のみであることを CI が確認し、`gwt-macos-arm64.dmg` が署名・notarize・staple・mount 検証後に upload される。Apple Silicon ユーザーがこの DMG から起動しても Intel app support warning が表示されない。（原典シナリオ 29：Apple Silicon には arm64-only DMG が配布される）
- **AC-030**: Release workflow の macOS DMG job が x86_64 target から `GWT.app` を作成すると、`gwt` / `gwtd` の `lipo -archs` が `x86_64` のみであることを CI が確認し、`gwt-macos-x86_64.dmg` が署名・notarize・staple・mount 検証後に upload される。Intel Mac ユーザーは従来どおり DMG installer から GUI を起動できる。（原典シナリオ 30：Intel Mac には x86_64-only DMG が配布される）
- **AC-031**: GitHub Release に `gwt-macos-arm64.dmg`、`gwt-macos-x86_64.dmg`、portable tarball がある状態で Apple Silicon の `.app` bundle から update check が走ると、updater は `gwt-macos-arm64.dmg` を選び、`gwt-macos-x86_64.dmg` や legacy universal DMG を選ばない。Intel Mac では `gwt-macos-x86_64.dmg` を選ぶ。（原典シナリオ 31：updater は host arch の macOS DMG を選ぶ）
- **AC-032**: helper 搭載済みの署名・notarize 済み `GWT.app` を `/Applications` から起動し、更新 modal で `Restart now` を選ぶと macOS の認証ダイアログが表示され、ダイアログ上の要求元は `osascript` ではなく GWT または `GWT Update Helper` と識別できる。更新処理は helper primary path で copy-then-swap を完了し、新しい GWT が起動する。（原典シナリオ 32：macOS update の認証ダイアログが GWT と識別できる）（置き換え、2026-12-26、#2041：「helper 搭載済み」は、FR-2041-4 の更新役を持つ版と読む）
- **AC-033**: helper の登録または実行をテストで失敗させると、backend は `legacy_fallback_available=true` の `UpdateApplyError` を返し、frontend は GWT modal で、旧方式 fallback では macOS prompt が `osascript` と表示される可能性を説明する。ユーザーが確認しない場合 `osascript` は実行されず更新は failed state のまま維持され、ユーザーが fallback を確認した場合だけ legacy `osascript` path が実行される。（原典シナリオ 33：helper 失敗時は明示確認なしに osascript fallback しない）（廃止済み：2026-12-26、#2041。FR-079、FR-083 と同じ。代わりは AC-2041-4）
- **AC-034**: macOS release workflow が arch 別 DMG を作成すると、`GWT.app` 内に `GWT Update Helper` が含まれ、CI は helper の存在、architecture、codesign、notarization / staple、Gatekeeper 検証を upload 前に確認する。helper が missing / unsigned / wrong arch の場合、release job は失敗する。（原典シナリオ 34：release artifact は signed helper を必ず含む）（廃止済み：2026-12-26、#2041。FR-079、FR-083 と同じ。代わりは AC-2041-4）
- **AC-035**: helper 非搭載の旧 GWT から helper 搭載版へ更新する初回更新では既存 updater が `osascript` prompt を表示しうるため、release note または update UI はこの 1 回限りの制約と、手動 DMG install の回避策を説明する。helper 搭載版への更新後、次回以降の更新は helper primary path で GWT と識別できる認証表示になる。（原典シナリオ 35：helper 搭載前バージョンからの移行制約が説明される）
- **AC-036**: gwt GUI が update available state を受信して右下に button#update-cta を表示し、同時に sticky error alert を transient alerts lane に表示すると、Alert stack は更新 CTA の上に配置され、両者の bounding box の交差面積は 0 になる。Alert の本文と action を確認・操作でき、更新 CTA 全体と dismiss control を既存どおり操作できる。（原典シナリオ 36：更新 CTA と sticky alert が同時に見え、操作できる）
- **AC-037**: 更新 CTA が表示されている状態で複数の alerts を追加すると、Alerts は CTA を覆わず CTA の上方向へ stack し、Alert の activation、deduplication、dismiss、自動消去後も CTA は右下の persistent lane に残る。CTA を dismiss した場合、alerts lane の挙動と live-region semantics は変化しない。（原典シナリオ 37：alerts stack の増減を shared host が吸収する）
- **AC-038**: 更新 CTA を available から applying、ready、error へ遷移させると、Applying 中の非 dismiss、ready / error の modal 再表示を含む既存 state machine が維持され、更新 CTA は alerts の live region に含まれず、CTA 更新による alerts の重複読み上げが発生しない。狭幅 viewport でも CTA と alerts が水平 overflow せず、keyboard focus を視認できる。（原典シナリオ 38：CTA の状態機械とアクセシビリティ境界を維持する）
- **AC-039**: updater 適用後に `gwt` と `gwtd` の version skew を steady-state に残さない（原典 SC-001a）。
- **AC-040**: release asset / installer / portable archive / npm / bunx / Docker が同じ bundle contract を参照する（原典 SC-001b）。（廃止済み：この行のうち、npm・bunx に関わる部分。npm の配布は 2026-05-21 に製品から無くなった。ほかの部分は有効）
- **AC-041**: `gwt-core` と Node downloader が同じ machine-readable release asset contract を参照する（原典 SC-001c）。
- **AC-042**: release workflow / installer / downloader の asset drift は contract-based regression test で検出される（原典 SC-001d）。
- **AC-043**: クリック後に進捗 / 成功 / 失敗 / 確認 / 完了がすべて UI に surface される silent failure 経路が構造的に消える（原典 SC-014a）。
- **AC-044**: `apply_update_state_and_exit` が撤去され、`std::process::exit(0)` は `commit_update_restart_now` のみで呼ばれる（原典 SC-014b）。
- **AC-045**: `~/.gwt/pending-update/<version>/` の persistence + bootstrap swap で、Later 選択後に gwt を手動 quit → 再起動した場合、新バージョンが透明に起動する（原典 SC-014c）。
- **AC-046**: Gate 3 manual smoke が tasks.md の最終 task に必須化され、CI green のみで PR を merge しない仕組みが成立する（原典 SC-014d）。
- **AC-047**: download / persist / replace / spawn の各 stage が `~/.gwt/logs/update-<YYYY-MM-DD>.log` に append され、`[Open log]` ボタンで開ける（原典 SC-014e、要旨）。
- **AC-048**: `crates/gwt-core/src/update.rs` の macOS primary update path は `osascript` を実行しないことを unit test が固定する（原典 SC-015a）。
- **AC-049**: helper failure は fallback eligible error として frontend に surface され、ユーザー確認なしに legacy path を実行しない（原典 SC-015b）。（廃止済み：2026-12-26、#2041。FR-079、FR-083 と同じ。代わりは AC-2041-4）
- **AC-050**: frontend unit / contract test が fallback warning copy と `apply_update_legacy_fallback_confirmed` event を検証する（原典 SC-015c）。（廃止済み：2026-12-26、#2041。FR-079、FR-083 と同じ。代わりは AC-2041-4）
- **AC-051**: release contract test が `GWT Update Helper` の bundle / sign / notarize / arch validation drift を検出する（原典 SC-015d）。（廃止済み：2026-12-26、#2041。FR-079、FR-083 と同じ。代わりは AC-2041-4）
- **AC-052**: macOS 実機 screenshot gate で、primary auth prompt が GWT / GWT Update Helper と分かることを確認する（原典 SC-015e）。

原典の Part 1 の成功基準のうち ID を持たない 51 項目（基底の「成功基準」と、各追補の「追加成功基準」）を、原典の文面のまま書き出した（AC-053〜AC-103）。原典では、「2026-05-07 追補: GUI 更新通知 CTA 一体化」の節に「追加成功基準」が 2 つあり、2 つ目の 3 項目は内容が Windows updater migration のものである。

- **AC-053**: 起動後 3 秒で自動チェック（失敗時は 3 回リトライ、全失敗でサイレント）（原典 基底の成功基準 1。元は ID なし、転記時に付番）
- **AC-054**: macOS は DMG、Windows は MSI でインストーラー適用（原典 基底の成功基準 2。元は ID なし、転記時に付番）
- **AC-055**: 手動 `gwt update` コマンドが正常動作（原典 基底の成功基準 3。元は ID なし、転記時に付番）
- **AC-056**: CI 環境でスキップ確認済み（原典 基底の成功基準 4。元は ID なし、転記時に付番）
- **AC-057**: 全 5 プラットフォーム対応（原典 基底の成功基準 5。元は ID なし、転記時に付番）
- **AC-058**: 旧実装 (`c84ead1b`) のコアロジックが gwt-core に復元されている（原典 基底の成功基準 6。元は ID なし、転記時に付番）
- **AC-059**: macOS CLI / Homebrew install では、書き込み可能なら portable update を優先し、 in-place 置換できない場合は installer にフォールバックする（原典 基底の成功基準 7。元は ID なし、転記時に付番）
- **AC-060**: macOS の DMG / PKG 適用後は、新しい `.app` から再起動する（原典 基底の成功基準 8。元は ID なし、転記時に付番）
- **AC-061**: macOS DMG install は copy-then-swap で行い、copy 失敗時に既存 `.app` を失わない（原典 基底の成功基準 9。元は ID なし、転記時に付番）
- **AC-062**: GitHub Release が portable archive と installer asset を stable name で公開する（原典 基底の成功基準 10。元は ID なし、転記時に付番）
- **AC-063**: npm / bunx downloader と Rust updater fallback が同じ release asset 契約を参照する（原典 基底の成功基準 11。元は ID なし、転記時に付番）（廃止済み：npm と bunx での配布は 2026-05-21 の変更（コミット c8d269c072「npm の配布経路を外す」）で製品から無くなった。配布は GitHub Releases の installer と portable archive で行う。削除せず明記して残す）
- **AC-064**: `gwt-macos-universal.dmg` は signed/notarized/stapled asset として公開される（原典「2026-04-21 更新: macOS signed/notarized DMG 契約」の追加成功基準 1。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：配るのは universal の DMG ではなく、機種別の `gwt-macos-arm64.dmg` と `gwt-macos-x86_64.dmg` だが、署名、公証、staple を済ませて公開することは有効。FR-071）
- **AC-065**: macOS portable archive 内の `gwt` / `gwtd` も署名済みである（原典「2026-04-21 更新: macOS signed/notarized DMG 契約」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-066**: Release workflow の contract test が signing / notarization / staple / validation step の欠落を検知する（原典「2026-04-21 更新: macOS signed/notarized DMG 契約」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-067**: Windows MSI は per-user install、user PATH 登録、Start Menu shortcut、GWT アイコンを含む（原典「2026-04-21 更新: Windows per-user MSI usability 契約」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-068**: `node scripts/test_release_assets.cjs` が Windows MSI 契約の欠落を検知する（原典「2026-04-21 更新: Windows per-user MSI usability 契約」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-069**: `wix build -arch x64 ... wix/main.wxs ...` が Windows ローカルで成功する（原典「2026-04-21 更新: Windows per-user MSI usability 契約」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-070**: 更新通知 UI は右下に 1 つだけ表示され、toast/button の二重表示が発生しない（原典「2026-05-07 追補: GUI 更新通知 CTA 一体化」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-071**: CTA クリックは実 DOM interaction test で `apply_update` 送信まで検証される（原典「2026-05-07 追補: GUI 更新通知 CTA 一体化」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-072**: 失敗時に alert だけへ依存せず、画面上に失敗状態が残る（原典「2026-05-07 追補: GUI 更新通知 CTA 一体化」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-073**: 手動 MSI 実行では旧 per-machine install の side-by-side を block しつつ、updater 経由の migration は成功する（原典「2026-05-07 追補: GUI 更新通知 CTA 一体化」の追加成功基準（2 つ目の節） 1。元は ID なし、転記時に付番）
- **AC-074**: per-user MSI install は future self-update でも Windows MSI update channel に残る（原典「2026-05-07 追補: GUI 更新通知 CTA 一体化」の追加成功基準（2 つ目の節） 2。元は ID なし、転記時に付番）
- **AC-075**: migration 後の再起動は新しい `%LOCALAPPDATA%\Programs\GWT\gwt.exe` を優先する（原典「2026-05-07 追補: GUI 更新通知 CTA 一体化」の追加成功基準（2 つ目の節） 3。元は ID なし、転記時に付番）
- **AC-076**: 起動 3 秒後 + 5min interval で Available を検出、初回トースト → 永続ボタンの状態遷移が動作する（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 1。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：トーストから別のボタンへ移るのではなく、はじめから右下の 1 つの案内で知らせるが、起動の 3 秒後と 5 分ごとに確かめることは有効。FR-038）
- **AC-077**: 永続ボタンは更新適用または gwt 再起動まで消えない（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 2。元は ID なし、転記時に付番）（廃止、2026-12-27 に明記：案内は利用者が閉じるボタンで消せ、次に更新の知らせを受け取るとまた出る。FR-044・FR-046）
- **AC-078**: 指数バックオフ (5/10/20/60min cap) が連続失敗で動作し、成功でリセットされる（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-079**: `is_ci()` true ではポーリング自体が起動しない（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 4。元は ID なし、転記時に付番）
- **AC-080**: `gwt update` CLI (FR-008) は従来通り 1 回限りの手動更新として動作する (本 FR の影響を受けない)（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 5。元は ID なし、転記時に付番）
- **AC-081**: frontend unit test が永続ボタンの render persistence を検証する（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 6。元は ID なし、転記時に付番）
- **AC-082**: backend unit test が exponential backoff の interval 推移を検証する（原典「2026-05-06 更新: GUI 自動更新フロー — 5min ポーリング + 永続ボタン」の追加成功基準 7。元は ID なし、転記時に付番）
- **AC-083**: available CTA が操作可能な更新導線として読める（原典「2026-05-07 追補: GUI 更新 CTA 文言明確化」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-084**: 単一 CTA 設計、confirm cancel、confirm approve、error retry の既存挙動は維持される（原典「2026-05-07 追補: GUI 更新 CTA 文言明確化」の追加成功基準 2。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：確認のダイアログの取り消しと承認は、更新の窓での取り消しと再起動の選択に替えたが、案内が 1 つであることと、失敗からやり直せることは有効。FR-052・FR-055・FR-057）
- **AC-085**: available/error 状態の CTA はユーザー操作で一時的に消せる（原典「2026-05-08 追補: GUI 更新 CTA 一時非表示」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-086**: dismiss 操作は更新適用処理を起動しない（原典「2026-05-08 追補: GUI 更新 CTA 一時非表示」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-087**: applying 状態の進行表示は隠せない（原典「2026-05-08 追補: GUI 更新 CTA 一時非表示」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-088**: 単一 CTA 設計、confirm cancel、confirm approve、error retry の既存挙動は維持される（原典「2026-05-08 追補: GUI 更新 CTA 一時非表示」の追加成功基準 4。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：確認のダイアログの取り消しと承認は、更新の窓での取り消しと再起動の選択に替えたが、案内が 1 つであることと、失敗からやり直せることは有効。FR-052・FR-055・FR-057）
- **AC-089**: 更新通知は DOM 上も視覚上も単一の主 CTA button として表示される（原典「2026-05-09 追補: GUI 更新 CTA interaction hardening」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-090**: CTA の主クリック領域全体から更新適用 confirmation に進める（原典「2026-05-09 追補: GUI 更新 CTA interaction hardening」の追加成功基準 2。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：進む先は確認のダイアログではなく更新の窓だが、案内のどこを押しても進めることは有効。FR-052）
- **AC-091**: legacy split UI が残っても次の update_state で除去される（原典「2026-05-09 追補: GUI 更新 CTA interaction hardening」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-092**: mutable WebView assets は stale cache を避ける header contract で配信される（原典「2026-05-09 追補: GUI 更新 CTA interaction hardening」の追加成功基準 4。元は ID なし、転記時に付番）
- **AC-093**: frontend unit / contract test が ready modal copy、release notes action hierarchy、CSS density contract を検証する（原典「2026-05-28 追補: Update ready modal visual polish」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-094**: 既存の Phase 19 update modal state machine tests はすべて GREEN のまま維持される（原典「2026-05-28 追補: Update ready modal visual polish」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-095**: visual smoke で dark theme の ready modal が compact かつ過度に高彩度でないことを確認する（原典「2026-05-28 追補: Update ready modal visual polish」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-096**: GitHub Release に macOS GUI installer として `gwt-macos-arm64.dmg` と `gwt-macos-x86_64.dmg` が公開され、`gwt-macos-universal.dmg` は current contract から除外される（原典「2026-06-16 追補: macOS arch別 DMG 契約」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-097**: macOS arm64 DMG の app bundle は x86_64 slice を含まない（原典「2026-06-16 追補: macOS arch別 DMG 契約」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-098**: macOS x86_64 DMG の app bundle は arm64 slice を含まない（原典「2026-06-16 追補: macOS arch別 DMG 契約」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-099**: updater / release helper / README は同じ arch 別 installer contract を参照する（原典「2026-06-16 追補: macOS arch別 DMG 契約」の追加成功基準 4。元は ID なし、転記時に付番）
- **AC-100**: 実ブラウザの cross-surface regression test が CTA と sticky alert の同時表示で bounding box 交差面積 0 を検証する（原典「2026-07-19 追補: 更新 CTA と alerts の右下共有レイアウト」の追加成功基準 1。元は ID なし、転記時に付番）
- **AC-101**: Frontend contract test が shared host の単一 corner ownership、alerts / CTA の sibling lane、live-region 境界、Operator token 使用を固定する（原典「2026-07-19 追補: 更新 CTA と alerts の右下共有レイアウト」の追加成功基準 2。元は ID なし、転記時に付番）
- **AC-102**: 既存 update CTA、toast host、update modal の unit / Playwright tests はすべて GREEN を維持する（原典「2026-07-19 追補: 更新 CTA と alerts の右下共有レイアウト」の追加成功基準 3。元は ID なし、転記時に付番）
- **AC-103**: Fresh checkout の browser verification で通常幅と狭幅の双方について、alerts と CTA が同時に読めて操作できることを確認する（原典「2026-07-19 追補: 更新 CTA と alerts の右下共有レイアウト」の追加成功基準 4。元は ID なし、転記時に付番）

### Issue #5351: applied-version update drain recovery

- **AC-5351-1**: equal/older drains are durably removed on the next open-project drain scan and cannot deny another project's launch.
- **AC-5351-2**: a future drain without a matching host pending update does not deny cross-project admission; a matching pending update still holds admission and its release operation works without a project daemon.
- **AC-5351-3**: two-project runtime regression verifies admission and persisted stale-drain removal; existing genuine pending-update holds remain covered.
- **AC-5351-4**: spec, plan and tasks record this change and its verification evidence.

### Issue #2041: 更新の失敗からの復帰と、遅い回線での取得

- **AC-2041-1**: 置き換える payload が無い更新は失敗として記録され、元の実行ファイルが元の引数で 1 回だけ起動する。`gwt update` の更新では起動しない。
- **AC-2041-2**: payload の取得には転送の全体の時間の上限が無く、受信が 30 秒途切れた場合の上限だけがある。
- **AC-2041-3**: 新しい gwt か gwtd のどちらかが起動できない更新は、どちらの実行ファイルも置き換えずに失敗として記録され、元の gwt が起動する。答えが遅いだけの更新は適用される。
- **AC-2041-4**: 書けない場所の app の更新で、許可の窓に `osascript` ではなく `GWT Update Helper` と目的の 1 文が出る。断ると今の版が残り、許すと新しい版に入れ替わる（検証方法：自動テストで命令、断り、失敗の扱いを確かめ、窓は Mac での表示確認）（FR-2041-4）。
- **AC-8211-1**（Issue #8211）：別のインストールが始めた更新のマーカーがあるとき、起動した gwt は、版が一致しても違っても、マーカーと適用結果を変えない。1 時間後はマーカーを消し、適用結果は記録しない。（FR-8211-1・FR-8211-2）
- **AC-8211-2**（Issue #8211）：自分が始めた更新の成否は、これまでどおり記録される。別のインストールの失敗を理由に、自動の適用を止めない。（FR-8211-3）

### Issue #6757: failed update state is terminal

- **AC-6757-1**: older/equal normal candidates are excluded; explicit confirmed rollback remains available.
- **AC-6757-2**: failed/mismatched attempts clear their pending state and cannot reappear as Restart now after reconnect/restart.
- **AC-6757-3**: scoped Rust regressions plus real headed Chromium dark/light checks pass without console/page errors.

### Issue #6769: WebView header manual update check (FR-011 restoration)

- **AC-6769**: Issue #6769 AC-1 through AC-6 verified and source delivered to develop.

### Issue #6914: Windows MSI scope enumeration re-entry

- **AC-6914**: Issue #6914 regression verified and source delivered to develop.

### Issue #7072: stopped execution drain and retained diagnostics

- **AC-7072**: Issue #7072 AC-1 through AC-3 verified and source delivered to main.

### Issue #7247: installer と CLI の適用結果回収

- **AC-7247-1**: installer と CLI の marker 生成、版一致と不一致の精算、失敗通知を回帰テストで確認する。

### Issue 節の受け入れの記述（原典に ID なし。転記時に付番）

原典の Issue ごとの節が ID なしで書いている Acceptance・受け入れシナリオの文を、原典の文面のまま書き出した（AC-104〜AC-117）。

- **AC-104**: a fake apply helper followed by an old-version bootstrap retains its manifest and records failure without spawning another helper; a matching-version bootstrap clears the manifest; an explicit retry can use the retained payload. These are deterministic filesystem/executor tests with no real application restart. See Issue #4801 AC-7 through AC-10.（原典 Issue #4801 の節（2026-10-01）の Acceptance。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：適用に失敗した版の記録と取得した物は、残してやり直すのではなく片付けて同じ版を勧めないが、失敗を記録して適用を繰り返さないことと、同じ版で起動したら記録を消すことは有効。FR-109・FR-6757-2・FR-6757-3）
- **AC-105**: Acceptance is Issue #4933 AC-1 through AC-5: newer presentation after ready, old payload/manifest cleanup, continued discovery after failure/deferral, observable two-release fake in headed Chromium in both themes, and no repeated CTA for the same deferred release.（原典 Issue #4933 の節の Acceptance。元は ID なし、転記時に付番）
- **AC-106**: a Linux duplicated descriptor reproduces the inherited open-file-description case deterministically; the pending manifest tests pass under parallel llvm-cov and develop Lint/coverage recovers.（原典 Issue #5297 の節の Acceptance。元は ID なし、転記時に付番）
- **AC-107**: after GWT restarts on the drained version or a newer version, every open project's stale drain is cleared at startup or its next scan, including projects without a running daemon. Launch ledgers and monitor settings remain intact.（原典 Issue #5351 の節の User scenario。元は ID なし、転記時に付番）
- **AC-108**: #5343 AC-1..9。由来×設定4通り、Autonomous 不在、legacy、明示保留優先、再起動 disk reload、writable/non-writable の昇格有無と自動拒否を scoped HOME/temp だけで検証する（原典 Issue #5343 追補（2026-10-13）の Acceptance。元は ID なし、転記時に付番）
- **AC-109**: Issue #5510 AC-1..4. Prove CLI dispatch cannot spawn its own helper, refusal fails closed, no-resident standalone still works, authenticated control requests only use an existing matching staged manifest, normal authority restoration stays valid, and Windows eight-pane update handoff has regression evidence. Use isolated headed Chromium dark/light for the UI and no production process or installer mutation.（原典 Issue #5510 の節の Acceptance。元は ID なし、転記時に付番）
- **AC-110**: Issue #6001 AC-1 through AC-3. Deterministic local response fixtures verify authentication selection, forbidden classification and server retry scheduling. Existing update behavior remains covered.（原典 Issue #6001 の節の Acceptance。元は ID なし、転記時に付番）
- **AC-111**: AC-10〜12。隔離MSI DB・install scope・executor fixtureで許可/拒否/通常権限実行と手動migrationの既存契約を確認する。実HOME・実インストール先・実registryを書き換えない（原典 Issue #5343 Windows per-user 回帰の追補（2026-10-31）の Acceptance。元は ID なし、転記時に付番）
- **AC-112**: click Check with a fresh cache or future periodic deadline and observe a fresh manual lookup; retry a failed newer release through the existing confirmation dialog; equal/older releases yield Up to date; network/rate-limit errors remain visible; repeated clicks do not duplicate work; prior mismatch shows both versions and manual installation. Rust regressions cover forced lookup, version filtering and single-flight admission; headed Chromium covers dark/light and zero console/page errors.（原典 Issue #6769 の節の Acceptance scenarios。元は ID なし、転記時に付番）
- **AC-113**: repeated completed scans succeed; a matching registration cannot short-circuit consumption; native scan errors remain refusals; the existing managed/machine/unrelated-target and failed-update regressions pass. Delivery requires canonical verification and a merged PR with source in origin/develop.（原典 Issue #6914 の節の Acceptance。元は ID なし、転記時に付番）
- **AC-114**: stopped holder plus retained error pane clears drain after canonical recovery and consecutive quiet observations; stopped delivered launch no longer reserves capacity without a process; genuine live/unknown holders and process census remain protected; headed Chromium dark/light validates blocker details and recovery controls with zero console/page errors.（原典 Issue #7072 の節の Acceptance scenarios。元は ID なし、転記時に付番）
- **AC-115**: Acceptance is Issue #7526's four criteria and its requested restored-pane duplicate-capacity regression. Verify Codex/Claude CI-wait recovery, exact dead-host versus live-host contrasts, restored binding with exact runtime census, persistence/rebase and the existing drain decisions. Parent SPEC acceptance outside this slice remains unchanged.（原典 Issue #7526 の節の Acceptance。元は ID なし、転記時に付番）
- **AC-116**: 自動適用予定を受信すると取消ボタンと残り秒数が表示される。時間を進めると表示が減り、通知本文を押しても要求は送られない。取消ボタンを操作すると既存の取消要求が送られ、取消応答後は手動再起動の通知に戻る（原典 Issue #7250 の節の受け入れシナリオ。元は ID なし、転記時に付番）
- **AC-117**: 受け入れ確認は標準 WiX ダイアログの組み込みとビルド契約、更新引数の回帰テスト、Windows の MSI 実行証跡で行う。develop 反映後の配布確認は Release が担当する（原典 Issue #3019 の節の箇条 3。元は ID なし、転記時に付番）

### RC チャンネルを前提にした自動更新（オーナー指示 2026-12-05、Issue #8213）

- **AC-118**: 自動更新が、RC チャンネルの最新のリリースを更新の候補として検出する。正式チャンネルでは、RC が候補に出ない。（検証方法：`gwt-core` の `issue_8213_rc_channel_offers_the_newest_prerelease`、`issue_8213_stable_channel_asks_only_for_the_latest_release`、`issue_8213_update_channel_follows_the_setting_then_the_running_build`。RC を出した後の実機の更新確認はオーナーの確認）（Issue #8213、FR-RC1・FR-RC4）
- **AC-119**: 実行中の作業またはセッションがある間は、更新の適用による自動の再起動が始まらない。（検証方法：`update_drain` の `running_and_starting_panes_block_with_their_identity`、`tracker_resets_the_streak_on_any_blocker`、`planner_postpones_when_a_blocker_appears_during_the_grace`）（Issue #8213、FR-RC2・FR-RC5）
- **AC-120**: 保留中の更新がある状態で、その更新を取得したものとは別の実行ファイルを起動すると、その実行ファイルがそのまま起動し、保留中の更新は適用も破棄もされない。（検証方法：`gwt` の `issue_8213_bootstrap_leaves_a_payload_staged_for_another_executable`、`gwt-core` の `issue_8213_pending_payload_names_the_executable_it_was_staged_for`、および保留中の更新を置いた `HOME` での別の実行ファイルの起動）（Issue #8213、FR-RC3）
- **AC-121**: RC チャンネルの確認の控えが新しいまま正式チャンネルに変えると、控えの RC は候補に出ず、最新の正式リリースを取り直す。設定ファイルが壊れている RC の版は、次の RC へ進まない。（検証方法：`gwt-core` の `stable_channel_does_not_offer_a_prerelease_cached_by_the_rc_channel`、`unreadable_settings_keep_updates_on_formal_releases`）
- **AC-122**: 夜だけにした端末で、5:59 に適用の予告が出ていて 6:00 になると、予告が取り下げられ、新しいタスクが始まるようになる。取得した版は残り、23:00 に同じ版の drain が始まる。昼に見つかった版は、23:00 に取得が始まる。人が押した更新は、昼でも進む。（検証方法：`an_automatic_update_waits_for_the_next_update_hours`、`night_hours_run_from_23_to_6_in_local_time`）
- **AC-123**: MSI が 3010 で終わった後に古い版で開くと、失敗の記録が増えず、Windows の再起動を求める知らせが出て、更新の画面に更新の操作が出ない。Windows の再起動の後に新しい版で開くと成功、古い版のままなら失敗になる。（検証方法：自動テストと画面の確認。実際の Windows の MSI では未確認）（FR-108）
- **AC-124**: 取得の途中は `Download`、全部届くと `Check`、再起動を確かめた後は `Restart` が、いまの段になる。接続が切れる前に古い gwt が版を答えても閉じず、つながり直した gwt が答えると閉じる。古い版で戻った時は、更新の失敗が出て、`ready` には戻らない。再起動を断られた時は `failed` になる。取得し直す時は `Download` から始まる。再起動を自分で始めていないページが、待ち、適用中、`ready` のどれを出していても、その版の gwt が答えると消える。（検証方法：frontend unit）（FR-123）
- **AC-125**: Mac の署名で、時刻の印が2回返らず3回目に返ると、署名が済む。3回とも返らない時、ほかの理由で断られた時、印の無い署名ができた時は、公開の前に失敗する。（検証方法：`release_workflow_contract_test` の `sign` の試験。本物の Mac では、次の RC の実行で確かめる）（FR-022）
- **AC-126**: `assets/icons/source/` の絵、または `scripts/build-icons.py` だけを変えて画像を作り直さずに検査を流すと、作り直す命令を示して失敗する。Mac の配布物には `icon.icns` と `Assets.car` の両方が入っている（FR-124）。
- **AC-127**: 自動の更新がオフの時に新しい版が見つかり、その後にオンにすると、gwt を開き直さなくても、その版の取得が 1 回始まり、画面を開いていなくても更新が済む。画面、PM、プロジェクトの設定のどれで変えても同じである。取得が済んで担当を待っていた版は、オフにすると待つのをやめ、オンにし直すとまた待つ。人が取り消した版は、どちらも始まらない。（検証方法：`a_known_release_is_downloaded_once_automatic_updates_are_switched_on`、`a_downloaded_update_goes_on_once_automatic_updates_are_switched_on_again` と、通しの試験の「a new version is known, then automatic updates are switched on」）（FR-125）
- **AC-128**: 更新の待ちの間、上限を待っていてプロセスの無い担当と、応答を終えて手の空いた担当は、どちらも 10 分までは更新を待たせ、その後は待たせずに更新が当たる。裏で命令が動いている担当と、人の答えを待つ担当は 10 分を過ぎても待たせ、2 時間で待たせなくなる。働いている担当がいる間は、いつまでも更新は当たらない。どの担当の実行も Active のまま残る。（検証方法：`an_update_does_not_wait_for_an_agent_that_does_not_work`、`only_time_without_work_in_a_row_counts_as_quiet`、`an_execution_nobody_works_on_holds_an_update_for_a_time_only`）（FR-126）
- **AC-129**: 更新の後の最初の起動で、作業の場所が無くなった担当の記録が 300 件あっても、どの担当を戻すかを決める間に始まる git は 5 回以下である。更新の前に開いていた担当は、これまでどおり戻る。（検証方法：自動テスト）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- ランタイムデーモン（`runtime-daemon`、#2077）：bundle の責務分界の owner。FR-018〜FR-020 は #2077 の FR-009 / FR-010 に対応する実装側契約。
- リリースノートウィンドウ（`release-notes-window`、#2780）：FR-068 の `View release notes` 導線と、選択バージョンへの更新（#2780 の FR-011〜FR-019）が本仕様の更新パイプラインを使う。
- オペレーターデザインシステム（`operator-design-system`、#2356）：FR-067 / FR-092 が参照する Operator Design tokens の owner。

## 設計

### legacy fallback event 契約（2026-07-06、コメント側の契約資料）

（廃止済み：2026-12-26、#2041。旧方式へ戻る道を持たない。FR-2041-4）

macOS authorization helper の legacy fallback は、frontend が `apply_update_legacy_fallback_confirmed` を送った場合にのみ実行される（FR-083）。backend は helper 失敗時に `legacy_fallback_available`、失敗 stage、理由、log path を含む update error を返し（FR-082）、frontend は「旧方式の macOS 認証ダイアログでは osascript と表示される可能性がある」旨を明示した GWT modal を表示してから確認イベントを送る。

### completion reconciliation（2026-05-10、コメント側の記録）

2026-05-10 の completion reconciliation で、基底〜Phase 14 時点の各契約の実装・検証状況が原典コメントに記録されている。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2041 から転記。基底仕様（FR-001〜017）に、bundle update 契約（2026-04-20）、macOS 署名 DMG（2026-04-21）、Windows per-user MSI（2026-04-21）、asset contract single source 化（2026-04-21）、Windows updater migration（2026-04-21）、CTA 一体化（2026-05-07）、5min ポーリング（2026-05-06）、CTA 文言（2026-05-07）、CTA dismiss（2026-05-08）、CTA hardening（2026-05-09）、Phase 14 post-click modal（2026-05-10）、modal polish（2026-05-28）、arch 別 DMG（2026-06-16）、authorization helper（2026-07-06）、共有レイアウト（2026-07-19）の各追補と、Part 2 の Issue 参照型追補群（#4801〜#7247）を帰属つきで取り込んだ。原典のシナリオ番号重複（14 / 15）と欠番（17 / 18）を転記注記に記録した。
- 束ね記録（2026-12-04、#8148 第18弾）: Issue #1338（起動時アプリ更新チェックの取りこぼし防止（遅延 + 再試行））を本仕様へ束ねた。照合結果: #1338 の FR-700（起動時更新チェックをアプリ起動から 3 秒遅延して開始する）は、本仕様 FR-001（起動後 3 秒に GitHub Releases API で最新バージョンを確認）と FR-035（GUI 起動 3 秒後に初回チェック）に引き継がれている。FR-701（起動時チェックが失敗した場合は 3 秒間隔で最大 3 回再試行する）は、本仕様 FR-002（失敗した場合、3 秒間隔で最大 3 回リトライ）に引き継がれており、FR-037 も「FR-002（起動時 3 回リトライ）は初回チェックでのみ適用」と存続を明言している。FR-702（再試行中に available を取得した場合は更新通知トーストを 1 回だけ表示する）は、FR-004（新バージョン検出時のトースト通知）と FR-036（初回検出時に限りトーストを表示し、同一 latest version への重複検出では再表示しない）に引き継がれている。FR-703（全試行が失敗した場合はユーザー向け失敗トーストを表示しない）は、FR-002（全失敗時はサイレント（エラー非表示））と基底シナリオ 3（起動時チェック失敗・リトライ・サイレント失敗）に引き継がれている。NFR-700（UI 初期表示をブロックしない非同期実行）は FR-035 のポーリング設計に、NFR-701（全 OS 共通）は本仕様の更新フロー全体がプラットフォーム共通の契約として記述されている前提に含まれている。FR-704（起動時チェック失敗時にフロントエンドとバックエンドのログへ失敗情報を記録する）は、本仕様の本文に同形の明記を確認できないため引き継がない。FR-705（手動更新チェックコマンド `check_app_update` / `apply_app_update` の公開インターフェースを変更しない）の具体的な Tauri コマンド名は現行の gwtd／WebSocket 方式へ置き換わったため引き継がない（手動更新チェックの導線自体は基底シナリオ 4（`gwt update` 手動コマンド）と更新 CTA の導線に引き継がれている）。#1338 は 2026-03-09 に「Superseded by Unity migration #1553」で閉じられたが、Unity 移行系列（#1539〜#1557）は不採用のため束ね先とはならず、現行仕様である本仕様を束ね先とする（目視判定）。
- v1 r2（2026-12-08、#8149）：受け入れ基準のまとめ書き（AC-001〜AC-038）を、原典（Issue #2041）の受け入れシナリオから書き出した。意味の変更はない。
- v2 r1（2026-12-08、#8149）：原典（Issue #2041 の spec コメント 7467245315／7467245566）と照合し、(1) 原典に ID つきの定義行があり本ファイルに無かった受け入れ基準 11 件（AC-5351-1〜4、AC-6757-1〜3、AC-6769、AC-6914、AC-7072、AC-7247-1）を原典の ID と文面のまま追加し、(2) 本文が原典の切り詰め・要約だった 11 件（FR-006、FR-015、FR-5351-2、FR-5510-1、FR-5510-2、FR-6757-2、FR-6769-1、FR-6769-2、FR-6914-1、FR-7249、AC-045）を原典の全文に差し替えた。ほかの行は変えていない。（追加 11 件、差し替え 11 件）
- v3 r1（2026-12-09、#8149）：原典（Issue #2041 の spec コメント 7467245315／7467245566）と箇条単位で照合した。原典に同じ ID の無い行（AC-001〜AC-038 ほか）に語句の欠落は無く、差し替えは 0 件。原典が ID を付けていない規範の文で本ファイルに無かった 95 件を原文で追加した：Part 1 の成功基準 51 件（AC-053〜AC-103）、FR-010 refinement（FR-093）、Issue ごとの節の本文 29 件（FR-094〜FR-122）、Issue ごとの節の受け入れの記述 14 件（AC-104〜AC-117）。対象外に原典の Out of Scope 11 項目を原文で追記した。（差し替え 0 件、追加 95 件）
- v4 r1（2026-12-10、#8149）：意味変更。オーナー指示（2026-12-05、Issue #8213）を反映し、RC チャンネルを前提にした自動更新の定め（FR-RC1〜FR-RC3、AC-118〜AC-120）を追加した（起草 2026-12-08）。実施は再設計・再構築の後。FR-RC1・FR-RC2 は Issue #8213 のオーナー指示の文面どおり。FR-RC3 と受け入れ基準の文面は、Issue #8213 の背景から起こした起草時の案である。適用のタイミングの条件、透明適用との関係、通知の頻度、正式チャンネルの選択は未整理（本文に記録）。2026-12-10 のオーナー裁定の要点 12 点と突き合わせ、食い違いは無い（12 点にリリース方式を扱う項は無い）。決定の原文（DECISIONS.md「リリース方式」）との突き合わせは未了で、Issue #8213 が引く文面までを確かめた。
- v5 r1（2026-12-10、#8213）：意味変更。2026-12-10 のオーナー決定（RC フローの実施の前倒し）を受けて、RC を前提にした自動更新の定めを確定した。FR-RC3 を起草時の案から確定の文面（取得した実行ファイルの起動でだけ起動時に適用する）へ書き換え、FR-RC4（チャンネルの決め方）と FR-RC5（妨げないタイミングの定義）を追加し、AC-118〜AC-120 の文面と検証方法を確定した。FR-RC1・FR-RC2 はオーナー指示の文面のまま。全利用者の既定を RC チャンネルにするか、RC の通知の頻度、GUI からのチャンネルの選択は未整理（本文に記録）。
- v6 r1（2026-12-25、#8149）：npm・bunx での配布が 2026-05-21 に製品から無くなっていたことに合わせ、FR-016・FR-017・FR-020・FR-023、AC-008・AC-040・AC-063 に「廃止済み」と明記した。文面は変えていない。
- v7 r1（2026-12-25、#2041）：意味変更。更新の適用に失敗したときに元の gwt を起動し直す規則と、payload の取得を受信の途切れだけで打ち切る規則を FR-2041-1・FR-2041-2・AC-2041-1・AC-2041-2 に追加した。
- v8 r1（2026-12-24、#8211）：意味変更。FR-118〜FR-120 の分離を、再起動マーカーと最終適用結果に実行ファイルを記録する形で定めた（FR-8211-1〜FR-8211-3、AC-8211-1・AC-8211-2）。
- v9 r1（2026-12-25、#2041）：意味変更。FR-037 に、自動の取得が失敗したときのやり直しを加えた。同じ版の発見は 1 回しか伝えないので、1 回の失敗でその版が自動で入らなくなっていたためである。
- v10 r1（2026-12-25、#8213）：意味変更。FR-RC4 に、設定が読めないときと、チャンネルを正式へ変えた直後の扱いを加えた（AC-121）。どちらも、利用者が選んでいない RC が候補に出ていたためである。
- v11 r1（2026-12-25、#2041）：意味変更。置き換えの前に新しい版が動くかを確かめる FR-2041-3 と AC-2041-3 を足した。
- v12 r1（2026-12-26、全体のモックの反映）：意味変更。自動の更新をする時間を選べる規則を FR-RC6・AC-122 に足した。
- v13 r1（2026-12-26、#2041）：意味変更。Mac の許可の窓に gwt の名前が出る方法を、同梱する helper app から、更新役のプロセスが自分で求める形に替えた（FR-2041-4・AC-2041-4。FR-078・FR-079・FR-082・FR-083・FR-085 と、AC-032〜AC-034・AC-049〜AC-051 に注記）。常駐する特権の部品、新しい署名、旧方式へ戻る道を持たない。
- v14 r1（2026-12-26、#7007）：意味変更。更新の後に Windows の再起動が要る時の扱いを、FR-108 の補足と AC-123 に書いた。
- v14 r2（2026-12-26、#7007、全体のモックとの比べ直し）：更新が成功したことを、次に開いた画面で 1 回だけ知らせることと、待っている物と止まる物を、中の言葉（claim、lease、execution）ではなく普通の言葉で出すことを、FR-RC6 の次に書いた。
- v15 r1（2026-12-26、#9199）：意味変更。FR-2041-3 に、`--version` を知らない前の版の gwt へ戻せることを足した。
- v16 r1（2026-12-26、#7007、全体のモックとの比べ直し）：意味変更。更新の失敗の `Open log` は、gwt が動くパソコンでファイルを開かず、画面の中の gwt のログを開く（FR-065、AC-025、AC-047）。
- v16 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 16 件に、廃止または置き換えの印を付けた（AC-001、AC-006、AC-009、AC-014、AC-016、AC-019、AC-021、AC-022、AC-026、AC-064、AC-076、AC-077、AC-084、AC-088、AC-090、AC-104）。
- v16 r3（2026-12-27、#2041）：意味を変えない補足。FR-084 の説明を書く場所を README と明記した。どこにも書かれていなかったためである。
- v17 r1（2026-12-27、#7007、全体のモックとの比べ直し）：意味変更。更新のいまの段と、再起動の後につながり直すまでの表示を足した（FR-123、AC-124）。
- v18 r1（2026-12-27、#7007）：意味変更。更新の失敗の `Open log` は、プロジェクトを開いていないページでも、gwt のログをその場の画面で開く（FR-065、AC-025。画面の決まりは logs-window FR-028）。
- v19 r1（2026-12-29）：意味追加。Mac の署名で、Apple の時刻の印が返らない時だけ合計3回まで試し、印が付いていることを確かめる定め（FR-022、AC-125）を加えた。印が1回返らなかっただけで、約30分の組み立てごと失敗した RC があったためである。
- v20 r1（2026-12-30）：意味変更。アプリのアイコンを、枝と短い線の単色の絵に替え、すべての大きさを1つの元の絵から作る定めと、macOS 26 以降の見え方の定めを加えた（FR-124、AC-126）。FR-027 から、旧 Tauri のアイコンを復元する定めを外した。
- v21 r1（2027-01-01、#8213）：意味変更。知らせた後で自動の更新をオンにした版も、自分で取得を始める定め（FR-125、AC-127）を加えた。同じ版は 1 回しか伝えないので、伝えた時にオフだと、後でオンにしても、次の版か開き直しまで何も始まらなかった。
- v22 r1（2027-01-01、#8213）：意味変更。働いていない担当の Active な実行は、10 分（裏で動く物や人への質問が残る時は 2 時間）で更新を待たせなくなる定め（FR-126、AC-128）を加え、FR-113 と FR-RC5 から指した。上限やレビューを待つ担当がいると、誰も働いていないのに更新が始まらず、その間は新しいタスクも始まらなかったためである。あわせて、更新が済んだ後もほかのページやスマホに `Restart now` が残らない定めを FR-123、AC-124 に加えた。
- v23 r1（2027-01-02、#8213）：意味変更。更新の後の最初の起動が、戻せない担当の記録のために git を呼ばない定め（FR-127、AC-129）を加えた。作業の場所が無くなった担当の記録 1 件ごとに git を 1 回呼んでいて、画面から更新した直後だけ、画面が使えるまで長くかかっていた。
