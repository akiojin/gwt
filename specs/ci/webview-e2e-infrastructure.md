---
id: webview-e2e-infrastructure
title: Playwright ベースの実装テスト基盤（WebView UI）
area: ci
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 1326
  - 8149
  - 9937
supersedes_issues:
  - 1326
---

# Playwright ベースの実装テスト基盤（WebView UI）

> 転記注記：出典は Issue #1326 の本文（原典仕様 ID は SPEC-7d1a4b2e、2026-02-13 作成）。本文に Spec・Plan・Tasks が同居する形式で、Spec と Plan を転記した（Tasks は全件完了の記録で、転記していない）。原典の受け入れシナリオ 6 件は AC-001〜AC-006 へ、成功基準 SC-001〜SC-004 は AC-007〜AC-010 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた（各行に原典番号を併記）。FR-001〜FR-006 は原典 ID を保持する。内容は原文どおり転記し、現行との食い違いは差異注記に留めた。
>
> 位置づけ（2026-12-07、#8149）：#1326 は 2026-03-09 に「Superseded by Unity migration #1553」で閉じられ、2026-03-16 に別リポジトリ（Kaguya#493）への移行が記録された。Unity 移行系列は不採用になっており、未判定リストでは引き継ぎ先を確定できていなかった。照合の結果、Playwright による WebView の E2E 基盤は形を変えて現行に残っており、基盤そのものを所有する仕様が specs/ に無い（各仕様の受け入れ基準が headed E2E を参照し、gui-react-rendering-migration の FR-008 が「維持する」と述べるのみ）。本ファイルはその所有先の案である。
>
> 差異注記（2026-12-07 の照合、develop `769b81f8689b`）：
> (1) 対象パッケージ。原典は `gwt-gui`（Svelte）と `pnpm` を前提にする（FR-001・FR-002、AC-001、AC-007、制約）。現行に `gwt-gui` は無く、基盤は `crates/gwt/playwright/`（`playwright.config.ts`、`tests/` に spec 171 件、`fixtures/`）にある。実行は `bash scripts/run-visual-tests.sh` で、`pnpm run test:e2e` は無い。
> (2) Tauri のモック（FR-003、AC-005、AC-010）。現行は Tauri を使っておらず、`window.__TAURI_INTERNALS__` を注入する方式は無い。代わりに、決定的な embedded-backend fixture で画面を動かし、`GWT_PLAYWRIGHT_BASE_URL` を設定したときだけ実バックエンドに対する spec が走る（`crates/gwt/playwright/README.md`）。
> (3) スモークシナリオ（FR-004、AC-006、AC-009）。「Open Project（Recent Project）→ Agent Mode 送信」は当時の画面の導線で、同じ形のシナリオが現行にあるかは確認していない。
> (4) ブラウザとテーマ（NF-001）。Chromium のみという点は現行も同じだが、現行は dark／light の 2 プロジェクト（`chromium-dark`・`chromium-light`）で両テーマを通す。原典に両テーマの要件は無い。
> (5) CI（FR-005、AC-003、AC-004、AC-008、NF-003）。現行のジョブは `test.yml` の `test-frontend`（表示名「Test (Frontend + WebView E2E)」、`.github/workflows/test.yml:1407`）で、原典の `e2e` ジョブという名前ではない。成果物は `webview-headed-<run-id>-<attempt>` として保存され、エージェントの視覚確認の入力になる。この視覚確認の契約は原典に無い。
> (6) README（FR-006）。README.md／README.ja.md に Playwright の実行手順は見当たらず（一致は別文脈の 1 行のみ）、手順は `crates/gwt/playwright/README.md` にある。
> (7) 現行の基盤が持つ契約（fixture の方針、headed／headless の使い分け、Node.js と Playwright の版の固定、証跡の保存と視覚確認）は原典に無く、本ファイルにも要件として書いていない。as-built の要件として追記するかはレビューで決める。

## 目的と対象範囲

原典の背景：

- 現在の `gwt-gui` は Vitest による単体テストが中心で、WebView UI の実装テスト（E2E 相当）を継続運用する基盤が不足している。
- Tauri 依存（`@tauri-apps/api`）を含む画面導線を、Web 層で再現可能なモック戦略とともに CI に組み込みたい。

対象は、WebView UI に対する Playwright の実行設定、ローカルでの実行手段、ネイティブ依存のモック、スモークシナリオ、CI ジョブ、実行手順の文書である（差異注記 (1)〜(6) 参照）。

## 対象外

原典の制約とロールアウトによる。

- Tauri ネイティブ統合 E2E（対象は Web 層 E2E のみ。別タスク）
- Firefox／WebKit への拡張（別 Issue で拡張）

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

### ユーザーストーリー 1 - 開発者が Playwright をローカルで再現実行できる（優先度: P0）

開発者として、`pnpm` コマンドで Playwright スモークテストを実行し、GUI の主要導線を検証したい。

### ユーザーストーリー 2 - CI で同じ Playwright スモークを実行できる（優先度: P0）

開発者として、PR 時に CI 上でも同じ E2E が実行され、回帰を検知したい。

### ユーザーストーリー 3 - Tauri 依存を Web E2E で明示的にモックできる（優先度: P0）

開発者として、Tauri ネイティブ依存を切り分けた Web E2E を安定運用したい。

### 制約

- 対象は Web 層 E2E のみ（Tauri ネイティブ統合 E2E は別タスク）
- CI は既存 `test.yml` へ統合する
- パッケージ管理は `pnpm` を利用する（差異注記 (1) 参照）

## 機能要件

- **FR-001**: `gwt-gui` に Playwright 実行設定（Chromium）を追加しなければならない。（差異注記 (1) 参照）
- **FR-002**: `gwt-gui/package.json` に `test:e2e` スクリプトを追加しなければならない。（差異注記 (1) 参照）
- **FR-003**: Tauri API 依存を E2E 実行時に明示的にモックする仕組みを追加しなければならない。（差異注記 (2) 参照）
- **FR-004**: 起動 → Open Project（Recent Project）→ Agent Mode 送信までのスモークシナリオを追加しなければならない。（差異注記 (3) 参照）
- **FR-005**: CI（`test.yml`）で Playwright ジョブを 1 つ以上追加しなければならない。
- **FR-006**: README（英語／日本語）にローカルと CI の実行手順を記載しなければならない。（差異注記 (6) 参照）（決着、2026-12-26 に明記：手順の置き場は `crates/gwt/playwright/README.md` とし、README には書かない。削除せず明記して残す）
- **FR-007**: Playwright の headed・headless 実行では、通常終了、失敗、タイムアウト、中断時に所有する context とブラウザを閉じる。worker が強制終了しても、その実行のブラウザだけを回収する。他の実行や利用者のブラウザを終了しない（#8636）。（一部置き換え、2027-01-02 に明記：headed の実行は無くなった。ブラウザを閉じる決まりは headless の実行にそのまま効く。FR-009）
- **FR-008**: ローカルの Playwright は実バックエンドを含め既定で headless とする。個別試験や検証スクリプトは表示を強制せず、実ウィンドウが必要な試験は明示的な headed 実行時だけ行う。CI の headed 証跡の収集を維持する（#7855、#8636）。（置き換え、2027-01-02 に明記：明示的な headed 実行と CI の headed 証跡は無くなった。FR-009〜FR-014 が置き換える）
- **FR-009**: Playwright のブラウザは、CI、手元、計測のどの経路でも headless で起動する。headless は、ブラウザの実際の起動モードを指す。仮想の画面（Xvfb）に出した窓や、画面の外へ動かした窓は headless に数えない。ブラウザだけを動かす CI の実行には、画面を与えない。gwt 本体の窓は対象にしない（#9937）。
- **FR-010**: 窓を求める指定は、黙って無視せず、ブラウザを起動する前に、指定の名前を付けて断る。対象は `--headed`、`--debug`、`--ui`、`--ui-host`、`--ui-port`、`PWDEBUG`、`GWT_HEADED_E2E`、`P01_HEADED`。断る所は、共有の起動境界（`crates/gwt/playwright/browser-guard.cjs`。Playwright の設定ファイルと、直接起動する計測が必ず通す）と、`verify.run` が `headed_e2e_commands` に指名されたコマンドを受ける所の2つ（`P01_HEADED` は起動境界だけが見る）。起動境界は、`launch`、`launchServer`、`launchPersistentContext` のどれにも headless を明示して渡し、Playwright が足す `--headless` を外す指定（`ignoreDefaultArgs`）も断る。関係のない引数は、変えずにそのまま渡す。失敗した実行の HTML レポートは、自動で開かない（#9937）。
- **FR-011**: 証跡は、動いているブラウザ本体に聞いた起動モードで判定する（`Browser.getVersion` の user agent。ページ側の上書きの影響を受けない）。プロジェクトの設定に書かれた値は証拠にしない。ブラウザに聞けなかった時だけ、トレースに残った起動の引数を使う（古い Playwright の形。skills/managed-hooks-v2 FR-314）。`PWDEBUG` が立っている間は、その引数も証拠にしない。headless と分かった Chromium で通った試験だけを、dark と light に分けて数える。窓を開いたと測れた試験は `headed_launches` に数え、その実行を不合格にする。測れなかった試験は数えず、headed とも記録しない。報告の無い実行、失敗、中断は合格にしない（#9937）。
- **FR-012**: ページの前面と背面の切り替えを確かめる試験は、省かない。タブと窓を実際に持つフルの Chromium を headless で起動し、同じ目的を確かめる（#9937）。
- **FR-013**: 既にある検証記録は読めるままにし、`headed_launches` の無い記録の合否を変えない。`headed_e2e_commands`、`GWT_HEADED_E2E_REPORT`、`Headed Evidence: CI`、CI のステップの ID、成果物の名前は、導入済みの gwt と記録のために変えない。CI の確認の行は `Agent Visual Check: pass (headless CI <run>/<attempt>, <head>)` とし、以前の `headed CI` の行も、同じ実行と同じ先頭に対して受け付ける（#9937）。
- **FR-014**: 実際の gwt を使う試験のランナー（`scripts/run-live-visual-tests.mjs`）は、`verify.run` が足す引数を、`--` の有無によらず Playwright へ渡す。求められたレポーターは、ランナー自身の JSON の報告に足し、置き換えない。求められた配色ごとに、別の gwt で実行し、証跡を足し合わせる。報告の無い実行があれば、ランナーは失敗する（#9937、#9895 の報告）。
- **FR-015**: `verify.run` の拒否（FR-010）と、headless だけを数えて窓を不合格にする判定（FR-011）は、gwt のリポジトリで動く時だけ効く。ほかのプロジェクトの試験の起動モードは、そのプロジェクトが決める。そこでは gwtd はコマンドを断らず、レポーターは従来どおり、どちらのモードでも通った Chromium を数える。gwtd が `--headed` を足すことは、どのプロジェクトでも無い（`GWT_HEADED_E2E` は廃止）（#9937）。

## 受け入れ基準

- **AC-001**: 依存インストール済みの状態で `cd gwt-gui && pnpm run test:e2e` を実行すると、Chromium で E2E が実行される（原典 ストーリー 1 シナリオ 1。差異注記 (1) 参照）。（廃止、2026-12-27 に明記：`gwt-gui` と `pnpm` の構成は無くなり、`crates/gwt/playwright/` の試験を `bash scripts/run-visual-tests.sh` で実行する。冒頭の差異注記 (1)、FR-008）
- **AC-002**: テストが失敗したとき、レポート出力を確認すると、失敗内容を追跡できる（原典 ストーリー 1 シナリオ 2）。
- **AC-003**: PR を作成して GitHub Actions `test.yml` が実行されると、`e2e` ジョブで Playwright が実行される（原典 ストーリー 2 シナリオ 1。差異注記 (5) 参照）。（一部置き換え、2026-12-27 に明記：ジョブの名前は `e2e` ではなく、`test.yml` の `Test (Frontend + WebView E2E)` とする。PR の CI で Playwright を実行することは今も有効。冒頭の差異注記 (5)）
- **AC-004**: E2E が失敗したとき、CI artifact を確認すると、Playwright レポートを参照できる（原典 ストーリー 2 シナリオ 2）。
- **AC-005**: Playwright テスト実行時に `window.__TAURI_INTERNALS__` を初期化して画面を起動すると、`@tauri-apps/api` 依存でクラッシュしない（原典 ストーリー 3 シナリオ 1。差異注記 (2) 参照）。（廃止、2026-12-27 に明記：Tauri を使わないので、`window.__TAURI_INTERNALS__` は用意しない。画面の試験は、決まった答えを返す模擬の裏側で動かす。冒頭の差異注記 (2)、specs/core/tray-only-browser-front-door.md FR-002）
- **AC-006**: Open Project 導線で、Recent Project クリック後に Agent Mode で送信操作をすると、主要 UI フロー（起動・入力・送信）が通る（原典 ストーリー 3 シナリオ 2。差異注記 (3) 参照）。
- **AC-007**: `pnpm run test:e2e` で Playwright テストがローカル再現できる（原典 SC-001。差異注記 (1) 参照）。（一部置き換え、2026-12-27 に明記：`pnpm run test:e2e` は無くなり、`bash scripts/run-visual-tests.sh` で実行する。Playwright の試験を手元で再現できることは今も有効。冒頭の差異注記 (1)、FR-006）
- **AC-008**: `test.yml` の E2E ジョブで同一テストが実行される（原典 SC-002）。
- **AC-009**: スモークシナリオで起動・主要入力・送信が通る（原典 SC-003。差異注記 (3) 参照）。
- **AC-010**: Tauri 依存が E2E で明示的にモックされている（原典 SC-004。差異注記 (2) 参照）。（廃止、2026-12-27 に明記：Tauri を使わないので、模擬する相手が無い。画面の試験は、決まった答えを返す模擬の裏側で動かす。冒頭の差異注記 (2)、specs/core/tray-only-browser-front-door.md FR-002）
- **AC-011**: 並列実行の一方を中断しても他方が継続でき、終了した実行の Chrome for Testing がプロセス一覧に残らない。通常終了・失敗・タイムアウトでも同様に確認する。既存テストの件数と成否を変えない（#8636）。
- **AC-012**: 標準のローカル実行でウィンドウが表示されず、個別の起動設定でも同様であることを実機で確認する。headless の測定を headed として記録しない。（一部置き換え、2027-01-02 に明記：対象を、標準のローカル実行から全経路へ広げた。AC-013〜AC-016）
- **AC-013**: Git が管理するスクリプト、設定、ワークフロー、試験のファイル（JavaScript、TypeScript、shell、PowerShell、Python、YAML）を読む回帰検査が、起動経路（CI の6か所、スクリプトの引数の転送、直接の launch、launchServer、永続コンテキスト、個別の設定、計測）を数え、窓を求める書き方が1つでもあれば失敗する。Playwright の設定と、直接起動するスクリプトが起動境界を通していない時も失敗する（FR-009、FR-010）。
- **AC-014**: 窓を求める指定を付けた実行は、ブラウザを起動する前に、その指定の名前を付けて失敗する。関係のない引数は、同じ順でそのまま届く（FR-010）。
- **AC-015**: 実際のブラウザで dark と light の代表の試験が通り、画像とトレースが残り、測ったモードが headless である。窓を開いたと測れた実行、証跡の無い実行、失敗、中断は、どれも合格にならない（FR-011、FR-014）。
- **AC-016**: ページの前面と背面を切り替える試験が、headless の両方の配色で実行され、skip されない（FR-012）。
- **AC-017**: gwt のリポジトリの外では、窓を求める指名コマンドも開始され、レポーターはどちらのモードの Chromium も数える。gwt のリポジトリの中では、同じコマンドは開始の前に断られる（FR-015）。

## 非機能要件

- **NF-001**: 初期導入では Chromium のみを対象とする（原典 NFR-001）。
- **NF-002**: E2E は既存 Vitest テストと独立して実行できる（原典 NFR-002）。
- **NF-003**: E2E 失敗時に CI で調査用 artifact（Playwright report／test-results）を取得できる（原典 NFR-003）。

原典の非機能要件に数値と計測条件は無い。

## 依存仕様

フロントマターの depends_on は空にしてある。次の仕様との関係はレビューで確定する。

- critical-path-test-infrastructure（#3014）：実プロセス E2E を「Playwright 経路に委ねる」と述べ、本仕様の基盤を前提にする。再判定では、本ファイルを起こさず同仕様へ追記する代替案も挙げた。
- canonical-verification-throughput（#5082）：`verify.run` による検証の導出と実行の owner。headed E2E の起動方法はそちらが定める。
- gui-react-rendering-migration（#6943）：FR-008 が Playwright による検証の維持を求める。
- pr-ci-throughput：CI ジョブの構成と所要時間の owner。

## 設計

原典の Plan から。

- `gwt-gui` に Playwright を導入し、`e2e/` 配下で Chromium スモークを実行する。
- `page.addInitScript` で `window.__TAURI_INTERNALS__`／`window.__TAURI_EVENT_PLUGIN_INTERNALS__` を注入し、Tauri API 呼び出しを明示的にモックする。
- CI は既存 `.github/workflows/test.yml` に `e2e` ジョブを追加する。
- テスト戦略：Playwright は Open Project スモーク（起動 → Recent Project → Agent Mode 送信）。既存回帰は Vitest と build。
- ロールアウト：初期導入は Chromium のみ。Firefox／WebKit の追加と Tauri ネイティブ統合 E2E は別 Issue で拡張する。

いずれも原典時点の構成で、現行の構成は差異注記のとおり。

## 変更履歴

- v2 r1（2026-12-15、#8636）：FR-007・AC-011 にブラウザ終了と並列実行の分離を追加した。

- v1 r1（2026-12-07、#8149）：Issue #1326 から転記。未判定リストの再判定（現行コードとの照合）で、Playwright による WebView E2E 基盤を所有する仕様として新設した。原典は旧構成（gwt-gui・Tauri・pnpm）を前提にしており、現行との食い違い 7 件を差異注記として記録し、内容は原文どおりとした。
- v3 r1（2026-12-26、#8149）：意味変更。手順の置き場を明記した。文面は変えていない。
- v3 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 5 件に、廃止または一部置き換えの印を付けた（AC-001、AC-003、AC-005、AC-007、AC-010）。元の文面は変えていない。
- v4 r1（2027-01-02、#9937）：意味変更。Playwright を全経路で headless にした。明示的な headed 実行と CI の headed 証跡を無くし（FR-008 の置き換え）、窓を求める指定を起動の前に断ること、測ったモードで証跡を判定すること、前面と背面の試験を headless で続けること、既存の記録と名前を保つこと、実際の gwt を使うランナーの引数と証跡の扱い、gwtd の判定が gwt のリポジトリに限られることを定めた（FR-009〜FR-015、AC-013〜AC-017）。
