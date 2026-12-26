---
id: knowledge-bridge-window
title: ナレッジブリッジウィンドウ — SPEC/Issue Kanban View 刷新
area: gui
version: 5
revision: 2
status: current
depends_on:
  - github-issue-pr-browsing
  - semantic-search-infrastructure
issues:
  - 2017
  - 8149
supersedes_issues:
  - 2017
  - 2010
---

# ナレッジブリッジウィンドウ — SPEC/Issue Kanban View 刷新

> 転記注記：出典は Issue #2017 のコメントに格納された SPEC 本体（`artifact:spec`、issuecomment-4439575978）。本体（Kanban 刷新）に 2026-05-13 Update（Markdown detail rendering）、2026-05-13 Addendum（Stale phase synchronization）、2026-06-16 Addendum（Issue Bridge exits lifecycle Kanban）を含む。原典の成功基準 SC-011〜SC-027 は AC-011〜AC-027 へ、NFR-004〜NFR-007 は NF-004〜NF-007 へ対応づけた。FR-013〜FR-039 は原典 ID を保持する。
>
> 原典に本文が残っていない範囲：FR-001〜FR-012、NFR-001〜NFR-003、SC-001〜SC-010 は原典が「既存仕様を維持」とのみ記し、更新前の本文は現行 artifact に保持されていない（#1974 の転記注記と同型）。US-1〜US-3 も「旧 / 維持」として要約のみが残る。これらは ID と維持の旨をそのまま転記し、本文の復元は旧版 artifact の確定が別途必要である。
>
> 差異注記：2026-07-28 の棚卸しコメント（issuecomment-5101154136）により、FR-036／FR-037 と AC-025〜AC-027（原典 SC-025〜SC-027）は #3273 FR-008 へ supersede され、実装は既に #3273 に従っていることが記録されている。内容は原文どおり転記し、各所に注記を付けた。
>
> 変更注記（v2、2026-12-07、変更要求ドラフト）：カードのドラッグによる段階（phase）の変更を取り下げ、SPEC の閲覧を読み取り専用にする。仕様の確定は仕様 PR のマージで行う方式（spec-management FR-006）で、画面から段階を書き換える操作はこれと食い違うためである。根拠：再構築計画 §9.2（#8149 の作業指示に転記された文面）の 8 番。
> 本ドラフトで変えた箇所：US-8 を取り下げ、FR-017・FR-018・FR-024・FR-035、AC-012、NF-004 を欠番にし、FR-040 と AC-028 を追加した。設計の節の Drag and Drop API と WebSocket 拡張の 2 項目も取り下げた。
> 読み替え：本文のほかの箇所に残る D&D・drop・phase の書き戻しへの言及（US-10 のシナリオ 3、Stale phase synchronization のシナリオ 2、2026-06-16 Addendum のシナリオ 5、エッジケースの「Kanban / D&D 系」）は、v2 では取り下げ済みの操作を指す。FR-025 と AC-016 の「プレーン Issue は D&D 不可」は、D&D そのものが無くなるため意味を持たなくなるが、文面は変えていない。
> 決着（v4、2026-12-24）：次の「未整理の点」のうち、SPEC の閲覧画面が何を元に表示するかは 2026-12-13 の裁定22 で決まった。`specs/` のファイルの読み取り専用の投影へ置き換える（FR-041）。並べ方は未決事項に置く。
> 未整理の点（v2 の時点の記録）：Kanban の列は `gwt-spec` ラベル付き Issue の `phase/*` ラベルで分類する前提で書かれている。仕様の正本が specs/ のファイルに移ったあと、SPEC の閲覧画面が何を一覧し、列を何で分けるかは決まっていない。本ドラフトは操作の取り下げだけを行い、表示の前提は変えていない。

## 目的と対象範囲

本仕様は、Knowledge Bridge ウィンドウ全体を Kanban 形式（6 カラム Kanban Board）に再設計し、phase 進行を一目で把握できる UX に刷新する。旧 SPEC-2017 では Knowledge Bridge ウィンドウを「リスト + 詳細ペイン」の 2 カラム split で実装し、Issue / SPEC / PR を flat list で表示していた。Issue cache・semantic search・linked branch indicator・Launch Agent 起動などのドメインロジックは完成度が高く、本仕様の更新でも保持する。

背景：SPEC は GitHub ラベルとして phase 体系（`phase/draft` → `phase/planning` → `phase/implementation` → `phase/review` → `phase/done`）を既に持っているにも関わらず、UI 上ではこの状態情報がほとんど可視化されておらず、リストの labels chip 群に埋もれていた。`listScope` フィルタも GitHub Issue の open/closed という 2 値だけで、phase 進行は読めない。検索・詳細閲覧・Launch Agent などの既存機能は維持しつつ、表示モードのみを Kanban に置き換える。

後続の更新で、Knowledge detail section の Markdown レンダリング（2026-05-13）、開いている Kanban ウィンドウの stale phase 同期（2026-05-13）、Issue Bridge の lifecycle Kanban からの離脱（2026-06-16。SPEC Bridge は Kanban を維持し、プレーン Issue Bridge は dense list + 右 detail pane へ戻す）が加わった。

## 対象外

- **WIP 制限**：Kanban カラムごとの最大カード数制約は本 SPEC 範囲外。必要なら別 SPEC で扱う。
- **phase ラベル一括バックフィル**：既存 SPEC で phase 未設定のものを一括設定する作業は別 task。Backlog カラムで救済するため必須ではない。
- **Multi-select & bulk move**：複数カードの一括 phase 変更は本 SPEC 範囲外。
- **Custom phase 追加**：draft/planning/impl/review/done 以外の phase は本 SPEC 範囲外。
- **Sort / 並び順カスタマイズ**：本 SPEC では cache 取得順 or 最終更新降順を採用。
- **PR の Kanban 化**：PR window は disabled state 維持。

## 用語

- **phase ラベル**：`phase/draft` / `phase/planning` / `phase/implementation` / `phase/review` / `phase/done` の正規セット。これが Kanban カラムへの分類の正本。
- **Drawer**：カードクリックで右からスライドする詳細表示。SPEC-2356 の `.op-drawer` パターンを再利用する。
- **hot projection** ではなく本仕様の文脈での **cache**：Knowledge Bridge が表示する Issue/SPEC の cache。外部変更への収束は FR-033〜FR-035 の auto-refresh が担う。

## 振る舞い

### US-1（旧 / 維持）: Issue 一覧の閲覧と semantic 検索

受け入れシナリオは既存仕様を維持。検索枠は Kanban 上のフィルタとしても機能し、検索ヒットしたカードは Kanban 上で強調、それ以外は半透明化される。検索結果の `87% match` 類似度はカード上に表示される。`#1234` 形式の番号一致 / 完全一致タイトル / 完全一致ラベルは semantic ranking より優先される。linked branch 件数 indicator は Kanban カード上の chip として表示される。

### US-2（旧 / 維持 + Drawer 化）: SPEC section 詳細閲覧

カードをクリックすると Drawer が右からスライドし、SPEC の `spec` / `plan` / `tasks` section を確認できる。既存の右ペイン詳細表示は廃止し、Drawer に統一する。Drawer 内から Launch Agent ボタンで既存 launch wizard が開く（issue number 引き継ぎ）。

### US-3（旧 / 維持）: PR ウィンドウの dependency-aware disabled state

PR ウィンドウは cache-backed PR source が整うまで disabled state を維持し、Kanban 化の対象外。

### US-7（新）: Kanban 表示で phase 進行を可視化

1. Knowledge Bridge を開いたとき、6 カラム（`Backlog` / `Draft` / `Planning` / `Implementation` / `Review` / `Done`）が左から順に表示される。
2. `gwt-spec` ラベル付き Issue は phase/* ラベルに対応するカラムに配置される。
3. phase ラベルを持たない Issue（プレーン Issue または phase 未設定 SPEC）は **Backlog** カラムに集約される。
4. closed Issue と `phase/done` ラベル付き open Issue は **Done** カラムに統合表示される。
5. ツールバーの **Hide done** トグルで Done カラムを非表示にできる（localStorage で永続化）。
6. 各カラムのヘッダにはカード件数と phase 名が表示される。
7. リスト用 `listScope` トグル（open/closed）は廃止される。

### US-8（新）: D&D で phase 遷移 — v2 で取り下げ

v2 で取り下げた。段階の変更は画面から行わず、SPEC の閲覧は読み取り専用とする（FR-040）。v1 のシナリオ 1〜8（ドラッグ開始時のハイライト、楽観的 UI、phase ラベルの書き戻し、失敗時の rollback、競合時の再取得、Backlog への drop、プレーン Issue の D&D 不可）は git 履歴を参照。

### US-9（新）: Drawer で詳細閲覧

1. カードをクリックすると Drawer が右から slide-over で開く。
2. Drawer は SPEC-2356 Operator Design System の `.op-drawer` パターンを再利用、`focus-trap.js` が起動する。
3. Esc キーまたは Drawer 外の背景クリックで Drawer が閉じる。
4. Drawer 中は Kanban が背景に見えたまま、別カードをクリックすると Drawer の中身が差し替えられる（再 open 不要）。
5. Drawer 内に SPEC の `spec` / `plan` / `tasks` section、または Issue の body / comment / linked branch が表示される。
6. Drawer 内の Launch Agent ボタンをクリックすると既存 launch wizard が開き、issue number が引き継がれる。
7. `prefers-reduced-motion: reduce` でスライドアニメーションが縮退する。

### US-10（新）: プレーン Issue を Backlog に集約

1. プレーン Issue（gwt-spec ラベル無し）は Backlog カラムに集約される。
2. プレーン Issue カードには「(plain)」など type indicator が表示される。
3. プレーン Issue は D&D 不可（phase ラベル体系外のため）。

### US-11（新）: closed Issue を Done に統合

1. closed Issue（GitHub state = Closed）は Done カラムに表示される。
2. `phase/done` ラベル付き open Issue も Done カラムに統合表示される。
3. closed と open の主表示は lifecycle vocabulary（`Done`）に統一し、raw GitHub state（`CLOSED`）や raw `phase/*` label は primary chip に出さない。必要な場合のみ subdued warning として表示する。
4. Hide done トグル ON の状態で reload しても、Done カラムは非表示のまま維持される。

### US-12: Markdown rendered detail content（2026-05-13 Update）

SPEC / Issue / PR bridge の詳細本文を Markdown として読めることで、見出し・リスト・コード・表をプレーンテキストではなく構造化された文書として確認したい。

1. SPEC ウィンドウで `spec` / `plan` / `tasks` / 任意 section を表示すると、Markdown の見出し・リスト・コード・表・リンクが視覚的に整形される。
2. Issue ウィンドウで description / comments / linked branches を表示すると、同じ Markdown renderer で整形される。
3. PR bridge disabled/status detail など、Knowledge detail section の全本文は同じ renderer を通る。
4. GitHub / cache 由来の raw HTML、script、event handler、危険な URL scheme は sanitized HTML から除去される。
5. 互換性のため raw Markdown 本文は `body` に残り、HTML 非対応クライアントは従来通り plaintext fallback できる。
6. Board / terminal / logs など Knowledge detail 以外の plaintext surface は Markdown rendering の対象外で、既存の plaintext 表示を維持する。

### Stale phase synchronization（2026-05-13 Addendum）の受け入れシナリオ

Knowledge Bridge / SPEC Kanban windows は、phase label、Issue close、SPEC artifact update が別の agent や CLI command によって外部から行われても、最新の GitHub Issue state に収束しなければならない。初期の cache-backed render は stale かもしれないし、開いたままの window は source of truth が `phase/done` に移った後も古い `phase/review` entry を保持し続け得る。

1. Given a SPEC window is open and a SPEC Issue is changed externally from `phase/review` to `phase/done` / closed, when the Knowledge window remains open, then the window periodically requests a force refresh and replaces its cached entries with the refreshed source-of-truth entries.
2. Given a card phase update succeeds through the Kanban D&D write-back path, when the backend returns `fresh_entry`, then both visible `entries` and search base `baseEntries` are updated so clearing a search or re-rendering cannot resurrect the stale phase.
3. Given semantic search is active, when refreshed base entries arrive, then `baseEntries` is updated and the existing queued search path re-runs against the fresh cache without directly overwriting active search results.

### Issue Bridge exits lifecycle Kanban（2026-06-16 Addendum）の受け入れシナリオ

6 カラム lifecycle Kanban は phase/* ラベルを持つ SPEC Bridge には正しいが、Planning / Implementation lifecycle カラムを持たないプレーン Issue Bridge には正しくない。Issue Bridge は dense な Issue browsing layout へ戻し、SPEC Bridge は Kanban board を維持する。

1. Given an Issue Bridge window is opened, when cached Issues are loaded, then the primary surface is a dense Issue list with a persistent right detail pane.
2. Given an Issue Bridge window is opened, then Planning, Implementation, Draft, Review, Done lifecycle columns and Hide done are not shown.
3. Given cached Issues include open and closed items, then the default Issue filter shows Open only, and the user can switch to Closed or All.
4. Given a user selects an Issue row, then the right detail pane shows the cached Markdown detail, labels, linked branch information, and Launch Agent action.
5. Given a SPEC Bridge window is opened, then the existing six-column lifecycle Kanban, phase chips, D&D behavior, and Hide done behavior remain unchanged.
6. Given Issue Bridge load or refresh races with delayed cache responses, then the SPEC-3096 load recovery behavior still populates the list instead of leaving the view empty.

（注記：上記シナリオ 1〜4 に対応する FR-036／FR-037 は #3273 FR-008 へ supersede 済み。下記の差異注記を参照。）

### エッジケース

Kanban / D&D 系（新）：

- D&D 中に WebSocket 切断 → drop イベントを保留、再接続後に再送。
- 競合時の最終勝者は GitHub の最終 PATCH で決まる、UI は cache を再取得して同期。
- phase ラベルを持つが正規セット外のラベル（例：`phase/legacy`）→ Backlog で表示し、warning indicator を出す。
- closed かつ phase ラベル無し → Done カラムに統合表示。
- カラム内のカード並び順は cache 取得順（または最終更新降順）、ユーザー操作で変更不可。
- D&D 中にカードを Kanban 外（例：ウィンドウ外）にドロップした場合、何も起こらず元位置に戻る。

既存（維持）：

- cache が空または未同期 → empty state と manual refresh を表示。
- cache 読み込み失敗 → error state を表示。
- linked branch store なし → 0 件として扱う。
- semantic index 未構築 / 不健康 → #1939 runner の自動修復を待つ、substring fallback で隠さない。
- semantic search の古い request → request id で破棄。
- PR window → cache-backed source が整うまで disabled state。

## 機能要件

- **FR-001〜FR-012**: 既存仕様を維持（Issue cache 読み込み / semantic search / launch wizard / window contract など。本文は現行 artifact に残っていない。転記注記を参照）。
- **FR-013**: Knowledge Bridge は 6 カラム Kanban レイアウト（`Backlog` / `Draft` / `Planning` / `Implementation` / `Review` / `Done`）を提供する。（v4 で置き換え：SPEC の表示に関わる部分は FR-041 に従い、この行のその部分は廃止済み。削除せず明記して残す）
- **FR-014**: phase ラベル抽出ロジックは labels 配列から `phase/*` プレフィックスを取り出し、正規セット外のものは warning indicator 付きで Backlog に分類する。（v4 で置き換え：SPEC の表示に関わる部分は FR-041 に従い、この行のその部分は廃止済み。削除せず明記して残す）
- **FR-015**: gwt-spec ラベル無しの Issue は Backlog カラムに集約され、type indicator「(plain)」が付与される。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-016**: closed Issue と phase/done ラベル付き open Issue は Done カラムに統合表示される。主表示は `Done` lifecycle label に統一し、`CLOSED` / raw `phase/*` label は primary chip に使わない。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-017**: 欠番（v2 で取り下げ。変更注記参照）。v1 の文面：D&D による phase 変更は楽観的 UI で即時反映され、失敗時は rollback + エラートーストが出る。
- **FR-018**: 欠番（v2 で取り下げ。変更注記参照）。v1 の文面：phase 書き戻し API は `gwtd` CLI の subcommand 経由で実行され、内部で gh API を呼ぶ。新規認証スコープは追加しない。
- **FR-019**: カードクリック → Drawer で詳細表示。SPEC-2356 Drawer パターンと `focus-trap.js` を再利用。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-020**: Hide done トグルで Done カラムを非表示にでき、localStorage で永続化される。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-021**: Kanban カラム / カード / state chip / focus ring は WCAG 2.1 AA contrast を満たす（Operator Design System トークン経由）。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-022**: 検索結果は既存 `knowledge_search_results` イベントの結果を Kanban 上に強調表示し、ヒットしないカードは半透明化される。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-023**: Drawer は keyboard-only ナビゲーション（Tab cycling / Esc-close / focus 復元）を満たす。
- **FR-024**: 欠番（v2 で取り下げ。変更注記参照）。v1 の文面：Backlog カラムへの drop は phase ラベルの **削除**（無 phase 状態への遷移）として扱う。
- **FR-025**: プレーン Issue（gwt-spec ラベル無し）は D&D 不可で、カード上に lock indicator を表示する。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-026**: 楽観的 UI 中のカードには「pending」状態を示すスピナーまたは半透明化を適用する。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-027**: 競合検出時、最新の cache を再取得して全カードを再描画する。（v4 で置き換え、2026-12-25 に明記：SPEC の表示を `phase/*` ラベルのカンバンで行う形は、裁定22（2026-12-13）で `specs/` のファイルの読み取り専用の投影に替わった。後継は FR-041。課題の一覧は #3273 FR-008 が持つ。削除せず明記して残す）
- **FR-028**: `KnowledgeDetailSection` は raw Markdown `body` に加えて、backend が許可リスト型の Markdown 節点木 `body_tree` を返す。HTML 文字列は返さない（2026-05-13 Update、v3 r2 で `body_html` から変更）。
- **FR-029**: Markdown の解析は Rust 側で行い、frontend は節点木を要素に写すだけにする。frontend は HTML 文字列を解析せず、`innerHTML` を使ってはならない（2026-05-13 Update、v3 r2 で変更）。
- **FR-030**: Markdown renderer は見出し、段落、箇条書き、番号リスト、task list、blockquote、inline code、fenced code、table、link を扱う（2026-05-13 Update）。
- **FR-031**: 節点木は script/style 実行や inline event handler を表現できない。生 HTML は文字列のまま残し、link の URL scheme は http・https・mailto に限る（2026-05-13 Update、v3 r2 で変更）。
- **FR-032**: `body_tree` が無いか空の場合、frontend は raw `body` を textContent で表示する（2026-05-13 Update、v3 r2 で変更）。
- **FR-033**: Knowledge Bridge state must track a low-frequency auto-refresh timer per window and request `refresh=true` so external GitHub/SPEC changes are fetched even when the cache TTL has not expired（2026-05-13 Addendum）。
- **FR-034**: Auto-refresh must be skipped while the window is already loading, refreshing, searching, or has an in-flight search to avoid fighting active user operations（2026-05-13 Addendum）。
- **FR-035**: 欠番（v2 で取り下げ。変更注記参照）。v1 の文面：`knowledge_bridge_phase_updated` success handling must update both `entries` and `baseEntries` for the returned `fresh_entry`（2026-05-13 Addendum）。
- **FR-036**: Knowledge Bridge rendering must branch by knowledge kind: `spec` uses the lifecycle Kanban, `issue` uses a dense list plus right detail pane, and `pr` remains outside this change（2026-06-16 Addendum。注記：#3273 FR-008 へ supersede 済み）。（v4 で置き換え：SPEC の表示に関わる部分は FR-041 に従い、この行のその部分は廃止済み。削除せず明記して残す）
- **FR-037**: Issue Bridge must not expose SPEC lifecycle columns, phase D&D, Hide done, or `(plain)` type indicators as primary Issue UI（2026-06-16 Addendum。注記：#3273 FR-008 へ supersede 済み）。
- **FR-038**: Issue Bridge must default to Open Issues and provide Open / Closed / All filtering without changing the backend cache schema（2026-06-16 Addendum）。（廃止済み：設計正本 #7007 項目 117,154,218 の決定「課題画面に Close 済みの課題を出す切り替えは作らない」により、この行のうち「Closed 課題の表示切り替え・キャッシュ保持」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-039**: Issue Bridge search, refresh, detail rendering, linked branch visibility, Launch Agent, and load recovery must continue to use the existing cache-backed Knowledge Bridge events（2026-06-16 Addendum）。
- **FR-040**: SPEC の閲覧は読み取り専用とする。段階（phase）を変更する操作（カードのドラッグ、Backlog への drop を含む）を画面に置かない。段階は仕様 PR のマージで確定する（v2 で追加）。
- **FR-041**: SPEC の閲覧は、`specs/` のファイルの読み取り専用の投影へ置き換える。`gwt-spec` ラベルの付いた Issue と `phase/*` ラベルを、SPEC の一覧や分類の元にしない。投影から仕様のファイルを書き換えない。（設計者議論の結論の採用、2026-12-13、裁定22）
- **FR-042**: SPEC の閲覧から、その仕様への変更を求める Issue を起こす導線を 1 つ置く。仕様の変更は、その Issue と仕様の PR で行う。（同上）

### 未決事項

1. SPEC の一覧の並べ方と分け方（領域、状態、版など）。FR-041 で段階の列は元を失うが、代わりの分け方は決まっていない。
2. 投影の置き場。この画面に置くか、仕様の進捗のビュー（specs/pm/spec-progress-view.md）と 1 つにするか。

## 受け入れ基準

- **AC-001〜AC-010**: 既存仕様を維持（本文は現行 artifact に残っていない。転記注記を参照）。
- **AC-011**: Knowledge Bridge を開いたとき、6 カラム Kanban に phase ラベル分類で SPEC/Issue が表示される（原典 SC-011）。（v4 で置き換え：SPEC の表示に関わる部分は FR-041 に従い、この行のその部分は廃止済み。削除せず明記して残す）
- **AC-012**: 欠番（v2 で取り下げ。変更注記参照）。v1 の文面：カードを別カラムに D&D したとき、phase ラベルが GitHub Issue に書き戻され、cache が更新される（原典 SC-012）。
- **AC-013**: 失敗時に UI が rollback され、エラー UI が表示される（原典 SC-013）。（廃止、2026-12-27 に明記：カードを動かして段階を変える操作を無くしたので、失敗した時に元へ戻す表示も無い。FR-040）
- **AC-014**: カードクリック → Drawer で詳細閲覧、Esc で閉じる、Tab cycling が trap される（原典 SC-014）。（廃止、2026-12-27 に明記：詳細は横から出る Drawer ではなく、一覧の場所に開く。specs/gui/issue-window-sole-work-surface.md FR-068）
- **AC-015**: Hide done トグルで Done カラムが非表示になり、reload しても状態が保持される（原典 SC-015）。（廃止、2026-12-27 に明記：カンバンの列が無いので Done を隠す切り替えも無く、閉じた課題は一覧に入れない。FR-041、specs/gui/issue-window-sole-work-surface.md FR-047）
- **AC-016**: gwt-spec ラベル無し Issue が Backlog カラムに集約され、D&D 不可で表示される（原典 SC-016）。（廃止、2026-12-27 に明記：カンバンの列とカードを動かす操作は無く、課題はラベルに関わらず 1 つの一覧に並べる。FR-040・FR-041、specs/core/work-item-model-unification.md FR-008）
- **AC-017**: closed Issue が Done カラムに統合表示され、primary chip / detail summary は `Done` lifecycle label として統一表示される（原典 SC-017）。（廃止、2026-12-27 に明記：Done の列は無く、閉じた課題は一覧に入れずに、テーマ、検索、リンクから開く。FR-041、specs/gui/issue-window-sole-work-surface.md FR-047）
- **AC-018**: WCAG 2.1 AA contrast を Kanban カード / カラムヘッダ / state chip で満たす（原典 SC-018）。（廃止、2026-12-27 に明記：対象のカンバンのカード、列の見出し、状態の印は画面に無い。FR-041、specs/core/work-item-model-unification.md FR-008）
- **AC-019**: 検索結果が Kanban 上に強調表示される（原典 SC-019）。（廃止、2026-12-27 に明記：検索の結果はカンバンの上で目立たせるのではなく、1 本の一覧に絞って出す。FR-041、specs/gui/issue-window-sole-work-surface.md FR-062）
- **AC-020**: SPEC / Issue / PR bridge detail sections が Markdown として整形表示される（原典 SC-020、2026-05-13 Update）。
- **AC-021**: malicious Markdown / raw HTML fixture が sanitized HTML として返り、危険な HTML が DOM に入らない（原典 SC-021、2026-05-13 Update）。
- **AC-022**: Board message plaintext contract は変更されない（原典 SC-022、2026-05-13 Update）。（廃止、2026-12-27 に明記：Board の投稿の本文も、文字だけではなく型の付いた Markdown の木で渡し、掲示板の画面は無くした。specs/core/frontend-shared-state-model.md AC-019、specs/gui/board-window.md v9）
- **AC-023**: Open SPEC / Issue Kanban windows no longer require reopen to converge on external phase/close changes（原典 SC-023、2026-05-13 Addendum）。
- **AC-024**: Focused frontend tests cover the auto-refresh wiring and `baseEntries` synchronization contract（原典 SC-024、2026-05-13 Addendum）。
- **AC-025**: Issue Bridge no longer shows Planning / Implementation columns for plain GitHub Issues（原典 SC-025、2026-06-16 Addendum。注記：#3273 FR-008 へ supersede 済み）。
- **AC-026**: Issue Bridge shows an Open-only list by default and can switch to Closed / All（原典 SC-026、2026-06-16 Addendum。注記：#3273 FR-008 へ supersede 済み）。（一部置き換え、2026-12-27 に明記：Closed と All に切り替えて閉じた課題を出すことはできず、閉じた課題はテーマ、検索、リンクから開くが、一覧に開いている課題だけを出すことは有効。FR-038、specs/gui/issue-window-sole-work-surface.md FR-047）
- **AC-027**: SPEC Bridge Kanban visual and behavioral coverage remains green（原典 SC-027、2026-06-16 Addendum。注記：#3273 FR-008 へ supersede 済み）。（v4 で置き換え：SPEC の表示に関わる部分は FR-041 に従い、この行のその部分は廃止済み。削除せず明記して残す）
- **AC-028**: SPEC の閲覧画面に段階を変更する操作が無く、カードをドラッグしても段階が変わらない。画面からの操作で phase ラベルの書き戻しが発生しない（v2 で追加）。
- **AC-029**: `specs/` にあって対応する Issue が無い仕様が SPEC の閲覧に現れ、内容が `specs/` のファイルと一致する。Issue の `phase/*` ラベルを変えても表示は変わらない（検証方法：Issue の無い仕様を置いた自動テスト）。（FR-041）
- **AC-030**: SPEC の閲覧に、仕様の内容を書き換える操作が無く、変更を求める Issue への導線がちょうど 1 つある（検証方法：画面の確認）。（FR-041・FR-042）

## 非機能要件

- **NF-001〜NF-003**: 既存仕様を維持（本文は現行 artifact に残っていない。転記注記を参照。原典 NFR-001〜NFR-003）。
- **NF-004**: 欠番（v2 で取り下げ。変更注記参照）。v1 の文面：D&D の楽観的 UI は drop から **100ms 以内** に視覚反映する（原典 NFR-004）。
- **NF-005**: Drawer のスライドアニメーションは `prefers-reduced-motion: reduce` で **縮退**（または静止）する（原典 NFR-005）。
- **NF-006**: Kanban の初期描画は cache 読み込み完了後 **200ms 以内**（原典 NFR-006）。
- **NF-007**: 楽観的 UI の rollback は失敗検出から **300ms 以内**（原典 NFR-007）。

## 依存仕様

- GitHub Issue・PR 閲覧（`github-issue-pr-browsing`、#1938）：Issue/PR のドメイン owner。
- ローカル SPEC 管理（#1930）：SPEC のドメイン owner（未転記・未判定）。
- 意味検索基盤（`semantic-search-infrastructure`、#1939）：検索基盤の依存先。
- Operator Design System（SPEC-2356）：Drawer パターン + `focus-trap.js` + Operator tokens を再利用する（デザイン依存）。

## 設計

原典の参考実装パターン：

- **Drawer パターン**：SPEC-2356 で確立済の `crates/gwt/web/styles/components.css` の `.op-drawer` セクション、`crates/gwt/web/focus-trap.js` を再利用。
- **WCAG コントラスト**：SPEC-2356 で確立済の Operator tokens（`crates/gwt/web/styles/tokens.css`）を Kanban カードと state chip に流用。
- **CSS Grid**：6 カラムは `grid-template-columns: repeat(6, minmax(220px, 1fr))` で flex shrink 抑制、横スクロール許容。
- （v2 で取り下げ）**HTML5 Drag and Drop API**：dragstart / dragover / drop イベントで phase 遷移をハンドリング、`dataTransfer.setData('text/plain', issueNumber)` で受け渡し。
- （v2 で取り下げ）**WebSocket 拡張**：新規 request `update_knowledge_phase`（issue number, target phase）と response `knowledge_phase_updated`（success / failure + reason）。

## 変更履歴

- v5 r1（2026-12-25、#8149）：意味変更。裁定22 の後継 FR-041 と食い違うカンバンの行（FR-015・FR-016・FR-019〜FR-022・FR-025〜FR-027）に、v4 と同じ置き換えの印を付けた。元の文面は変えていない。
- v4 r1（2026-12-24、#8149）：裁定22（2026-12-13、棚卸し B-14）を FR-041・FR-042・AC-029・AC-030 に入れた。SPEC の表示を `phase/*` ラベルの付いた Issue に頼る行（FR-013・FR-014・FR-036、AC-011・AC-027）に置き換えを明記した。Issue の表示に関わる部分は変えていない。
- v3 r2（2026-12-21、#5016 AC-019 / T-HTML-3）：Knowledge の section 本文を host が組んだ HTML（`body_html`）から許可リスト型の Markdown 節点木（`body_tree`）に替えた（PM 裁定 2026-12-20 案 D）。対象：FR-028・FR-029・FR-031・FR-032。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-038。文面は変えていない。
- v2 r1（2026-12-07、#8149）：ドラッグによる段階の変更を取り下げ、SPEC の閲覧を読み取り専用にした。US-8 を取り下げ、FR-017・FR-018・FR-024・FR-035・AC-012・NF-004 を欠番にし、FR-040・AC-028 を追加。
- v1（2026-12-04、#8148）：Issue #2017 から転記。本体（Kanban 刷新）に 2026-05-13 の2つの追補と 2026-06-16 Addendum を含む。FR-001〜FR-012 等の既存維持範囲は本文が現行 artifact に残っていないことを転記注記に記録し、FR-036／FR-037／AC-025〜AC-027 の #3273 FR-008 への supersession を差異注記として記録した。
- 束ね記録（2026-12-04、#8148 第30弾）: Issue #2010（GUI SPEC: Knowledge Workspace Windows）を本仕様と profile-window（#2015）・memo-window（#2016）へ束ねた。根拠は #2010 本文自身の SUPERSEDED 宣言（#2015・#2016・#2017 への分割）とクローズコメント（issuecomment-4249404025）で、クローズ理由は分割による後継への移行であり不採用ではない。照合結果: #2010 本文に固有の FR／AC は無く（分割宣言と tasks のみ）、Knowledge Bridge ウィンドウ分（ドメイン所有 #1938・#1930）は本仕様が引き継ぎ、#2010 の plan が定めた原則（refresh／save semantics を GitHub API -> cache -> GUI に統一し、GUI に parallel storage や direct GitHub render path を追加しない）は本仕様の cache-backed 契約が担う。
- v5 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 9 件に、廃止または置き換えの印を付けた（AC-013、AC-014、AC-015、AC-016、AC-017、AC-018、AC-019、AC-022、AC-026）。
