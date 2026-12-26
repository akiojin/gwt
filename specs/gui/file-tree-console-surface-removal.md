---
id: file-tree-console-surface-removal
title: 未使用サーフェスの撤去 — File Tree / Console / GUI 内 PR 閲覧経路
area: gui
version: 2
revision: 2
status: current
depends_on: []
issues:
  - 4174
supersedes_issues:
  - 4174
---

# 未使用サーフェスの撤去 — File Tree / Console / GUI 内 PR 閲覧経路

> 転記注記: 原典は Issue #4174 の本文格納型 SPEC（spec=本文、plan=コメント ID 5598202365）。本体（2026-09-09）に 2026-10-16 の実装前同期（2026-10-15 のユーザー追補コメント ID 6199036746／6199041240 の反映）が含まれ、本転記はその統合状態を転記する。FR-001〜FR-009 は原典 ID を保持し、原典 AC-1〜AC-14 を AC-001〜AC-014 へ対応づけた（原典のチェック欄は持ち越さない）。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は完了クローズし、撤去は PR #5572 で配信済み。
>
> 差異注記: 本仕様の撤去により、file-tree-browser（#2006）の File Tree サーフェスと console-window（#2809）の Console サーフェスは製品から除去された。両仕様ファイル自体は当時の契約の記録として保持するが、現行の到達可能性は本仕様が正本である。あわせて GUI 内の PR 一覧・詳細の閲覧経路も撤去され、PR の確認は GitHub Web へ委ねる（`pr.*` JSON operation と PM／agent の PR 運用は維持）。

## 目的と対象範囲

リポジトリオーナーの判断により実運用で使われていない File Tree サーフェスと Console サーフェスを撤去し、コードとテストを削減して CI 時間を短縮する。あわせて、2026-10-15 のユーザー指示により、GUI から PR を閲覧する機能すべて（Add Window の PR タイル、PR 一覧・詳細の描画経路）を撤去する。撤去後も旧 workspace の復元互換（撤去済み種別を含む workspace.json をエラーなく読み、該当ウィンドウだけを破棄すること）は必須の契約として残す。

## 対象外

- `pr.*` JSON operations（`pr.list` / `pr.create` / `pr.edit` / `pr.ready`）。PM の PR ライフサイクル運用が依存しており、いかなる形でも変更しない。
- `ProcessConsoleHub` およびその供給側（FR-007）。
- ピッカーの他のサーフェス（LOGS / BOARD / ISSUE / INDEX / SETTINGS / PROFILE / WORK / IMPROVEMENT）。

## 用語

- **サーフェス (surface)**: gwt の canvas に配置できるウィンドウの種別。GUI の「ADD WINDOW / DEPLOY A SURFACE」ピッカーから選んで配置する。
- **WindowPreset**: サーフェス種別の正本 enum（`crates/gwt/src/preset.rs`）。serde は `rename_all = "snake_case"`。`WindowPreset::ALL` がピッカーの並びを駆動する。
- **legacy-only variant**: enum には残すが `WindowPreset::ALL` には出さず、workspace load 時に破棄される variant。`Memo`（`"preset": "memo"`）と `IssueMonitor` が既にこの扱いになっている。破棄は `persistence.rs` の `.retain(|window| !window.preset.is_removed_legacy())` で行われる。
- **File Tree サーフェス**: リポジトリのファイルを読み取り専用ツリーで閲覧するウィンドウ。`WindowPreset::FileTree`（wire `"file_tree"`）/ `WindowSurface::FileTree`（wire `"file-tree"`）。
- **Console サーフェス**: 外部プロセスの stdout/stderr を種別ごとに表示するウィンドウ。`WindowPreset::Console`（wire `"console"`）/ `WindowSurface::Console`。
- **ProcessConsoleHub**: プロセス出力を集約する内部ハブ。Console サーフェスのデータ供給元だが、供給側は他の用途にも使われており本仕様の削除対象ではない。

## 振る舞い

- シナリオ 1: ユーザーが「ADD WINDOW」を開く。ピッカーに FILE TREE と CONSOLE（および PR）が表示されない。他のサーフェスは従来どおり選べる。
- シナリオ 2: 撤去前のバージョンで File Tree / Console ウィンドウを配置したまま gwt を終了し、撤去後のバージョンで起動する。起動が成功し、残りのウィンドウは正常に復元される。撤去されたサーフェスのウィンドウは静かに読み飛ばされ、その旨がログに残る。起動失敗・パニック・復元処理全体の中断は許容しない。
- シナリオ 3: CI が走る。削除したサーフェスに紐づく Rust テスト・フロントエンドテスト・Playwright spec が存在せず、Test workflow の所要時間が短縮される。残ったテストは全て green。
- シナリオ 4: 開発者が `WindowPreset` を使うコードを書く。撤去した WindowSurface variant は存在せず、参照するとコンパイルエラーになる。WindowPreset variant は旧 workspace 復元専用に残る。`WindowPreset::ALL` の要素数 assertion も新しい値に更新されている。

## 機能要件

- **FR-001**: `WindowPreset::FileTree` と `WindowPreset::Console` を enum から削除してはならない。`Memo` / `IssueMonitor` と同じ legacy-only variant に変換する。具体的には (a) variant 本体と「legacy-only。旧 workspace ファイルの復元のためだけに残す」旨の doc comment を残し、(b) `WindowPreset::ALL` から除外して `preset.rs:512` の要素数 assertion を 12 → 9 に更新し、(c) `is_removed_legacy()` が両者に `true` を返すようにする。→ 既存の `persistence.rs:307` の retain により、旧ウィンドウは load 時に破棄される。
- **FR-002**: `WindowSurface::FileTree` と `WindowSurface::Console` は削除する。こちらは `WindowPreset` から導出される内部 enum で serde を derive していないため永続化されておらず、削除しても復元互換に影響しない。
- **FR-003**: GUI ピッカー（`crates/gwt/web/index.html`）から FILE TREE（558 行付近）と CONSOLE（572 行付近）のボタンを削除する。
- **FR-004**: 両サーフェス専用のファイルを削除する。File Tree: `file_tree.rs` / `file_content.rs` / `path_filter.rs` / `app_runtime/file_windows.rs` / `file_tree_test.rs` / `file_content_test.rs` / `web/file-tree-surface.js` / `__tests__/file-tree-worktree-picker.smoke.test.mjs` / `playwright/tests/file-tree-editor.spec.ts`。Console: `web/console-window.js` / `__tests__/console-window.test.mjs` / `playwright/tests/console-window-live.spec.ts`。
- **FR-005**: 両サーフェスに対応する `FrontendEvent` / `BackendEvent` variant（`protocol.rs` の File Tree 5+5 variant、Console の `LoadProcessConsole` / `ProcessLine` / `ProcessConsoleSnapshot`）と、そのディスパッチ経路・イベントポリシー表のエントリを削除する。
- **FR-006**: 永続化されたウィンドウ状態に撤去済みの種別が含まれていても、起動時 restore は失敗してはならない。FR-001 の legacy-only 化により満たされる。これは任意要件ではなく必須である。理由: `persistence.rs:354` の `load_workspace_state` は `serde_json::from_str(&content)?` をウィンドウ単位のエラー許容なしに実行するため、未知の variant が 1 つでもあると workspace.json 全体のデシリアライズが失敗し、キャンバス全体が復元されない。variant を素朴に削除すると、既存ユーザーの起動を壊す。
- **FR-007**: `ProcessConsoleHub` にデータを供給しているだけのコード（Console サーフェス以外の利用者）は削除しない。Console 表示経路のみを取り除く。
- **FR-008**: 両サーフェスに言及しているドキュメント（README.md / README.ja.md）とスキル・生成ガイダンスがあれば、同じ変更で更新する。
- **FR-009**: （2026-10-15 ユーザー追補）Pr を legacy-only 化し、ALL / ピッカー / `WindowSurface::Knowledge` へのマッピング / GUI の PR kind・一覧・詳細・関連イベント経路を撤去する。Issue / SPEC の PR 番号は GitHub Web リンクとして残せる。現行 ALL は 12 種であり、3 種撤去後は 9 種。IssueMonitor は現行では Settings へ復元移行するため、この挙動は変更しない。

## 受け入れ基準

- **AC-001**: `WindowPreset::FileTree` / `WindowPreset::Console` が enum に残っており、`Memo` / `IssueMonitor` と同じ legacy-only variant として doc comment 付きで存在する。`WindowPreset::ALL` から除外され、`preset.rs:512` の要素数 assertion が 12 → 9 に更新されている。`is_removed_legacy()` が両者に `true` を返す（検証方法：原典 AC-1）。
- **AC-002**: `WindowSurface::FileTree` / `WindowSurface::Console` が削除されている（検証方法：原典 AC-2）。
- **AC-003**: GUI ピッカー（`crates/gwt/web/index.html`）から FILE TREE と CONSOLE のボタンが削除されている（検証方法：原典 AC-3）。
- **AC-004**: FR-004 が列挙する両サーフェス専用ファイル（File Tree 9 件 / Console 3 件）が削除されている（検証方法：原典 AC-4）。
- **AC-005**: 両サーフェスに対応する `FrontendEvent` / `BackendEvent` variant（`protocol.rs` の File Tree 5+5、Console の `LoadProcessConsole` / `ProcessLine` / `ProcessConsoleSnapshot`）と、そのディスパッチ経路・イベントポリシー表のエントリが削除されている（検証方法：原典 AC-5）。
- **AC-006**: `"preset": "file_tree"` と `"preset": "console"` を含む workspace.json fixture から `load_workspace_state` を実行し、エラーにならず、当該ウィンドウが破棄され、他のウィンドウがすべて復元されることを検証する回帰テストが存在する（`persistence.rs` の `memo` 同等テストに倣う）（検証方法：原典 AC-6）。
- **AC-007**: `ProcessConsoleHub` にデータを供給しているだけのコード（Console サーフェス以外の利用者）が削除されていない（検証方法：原典 AC-7）。
- **AC-008**: README.md / README.ja.md と、両サーフェスに言及するスキル・生成ガイダンスが同じ変更で更新されている（検証方法：原典 AC-8）。
- **AC-009**: 単独削除が 4,841 行以上（File Tree 4,068 / Console 773）であり、Playwright spec が 2 本減っている（`file-tree-editor.spec.ts` / `console-window-live.spec.ts`）（検証方法：原典 AC-9）。
- **AC-010**: `cargo build` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo test -p gwt-core -p gwt --all-features` が green で、削除に伴う dead code 警告が残っていない。フロントエンド contract test と Playwright suite も green（検証方法：原典 AC-10）。
- **AC-011**: Add Window に PR / FILE TREE / CONSOLE のタイルが無く、キーボード移動でも到達しない。他の現行タイルの配置が正常で、headed E2E dark / light が成功する（検証方法：原典 AC-11）。（一部置き換え、2026-12-27 に明記：画面の割り付けを固定にしたので「Add Window」の画面そのものが無いが、PR、FILE TREE、CONSOLE の画面へ入る道が無いことは有効。#7007、specs/core/intake-lane-removal.md FR-010 の注記）
- **AC-012**: preset pr を含む workspace をエラーなく復元し、PR 窓だけを破棄して他の窓を全て保持する回帰テストが成功する（検証方法：原典 AC-12）。
- **AC-013**: pr.list / pr.create / pr.edit / pr.ready の契約を変更せず、既存契約テストが green（検証方法：原典 AC-13）。
- **AC-014**: GUI の PR 一覧・詳細を表示する kind、frontend/backend event、描画経路が残っていない（検証方法：原典 AC-14）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。関連する既存 Issue: #4172（アプリ全体の入力不能。本仕様の実装は起動経路（restore）に触れるため、FR-006 の回帰テストを省略すると #4172 の調査をさらに困難にする）、#3808（コールドスタート所要時間の計測。効果測定は本仕様では行わない）。棚卸し実施日 2026-09-09。編集が必要なファイル数: File Tree 21 / Console 12。

## 設計

原典の成功基準: `cargo build` / `cargo clippy --all-targets --all-features -- -D warnings` が green で削除に伴う dead code 警告が残っていないこと。`cargo test -p gwt-core -p gwt --all-features` が green。フロントエンド contract test と Playwright suite が green。削除実績: 単独削除 4,841 行以上（File Tree 4,068 / Console 773）、うちテスト 1,886 行（Rust 671 / フロントエンド 522 / Playwright 693）。Playwright spec が 2 本減っていることが CI 短縮の主因。シナリオ 2 の回帰テストが存在すること（AC-006）。

2026-10-16 実装前同期の補足（原文）: 既存 workspace loader は未知 preset も窓単位で許容する実装に進んでいるが、本変更は既知 preset の legacy-only パターンを維持する。単独削除対象 12 ファイルの実測は 4,856 行（File Tree 4,083 / Console 773）。成功基準の最低 4,841 行を維持する。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4174 から転記（#8148 第11弾）。2026-10-16 実装前同期（FR-009・AC-011〜AC-014）を含む統合状態を転記。
- v2 r1（2026-12-08、#8149）：原典（Issue #4174 の本文）と箇条単位で照合し、識別子が落ちていた 4 件（FR-001・FR-003・FR-006・AC-001。`preset.rs:512`・`persistence.rs:307`・`persistence.rs:354` と index.html の行位置）の文面を原典の全文へ差し替えた。設計に、2026-10-16 実装前同期の 2 項目を原文で追記した。追加 0 件。
- v2 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、廃止または置き換えの印を付けた（AC-011）。
