---
id: canvas-window-usability
title: Canvas ウィンドウ操作性向上 — 起動時カメラフレーミング・8方向リサイズ・パン/俯瞰導線
area: gui
version: 1
revision: 1
status: retired
depends_on: []
issues:
  - 3263
supersedes_issues:
  - 3263
---

# Canvas ウィンドウ操作性向上 — 起動時カメラフレーミング・8方向リサイズ・パン/俯瞰導線

> 転記注記：出典は Issue #3263 のコメントに格納された SPEC 本体（`artifact:spec`、コメント ID 5436753757、2026-08-27 版。コメント格納型。Issue 本文は tasks と節索引）。2026-08-07 Current Baseline、2026-08-27 Addendum（Issue #3551、Agent-prioritized focus cycling）、Issue #4812 節、Issue #5033 節を含む。受け入れシナリオ・成功基準への AC 付番は対応表のとおり（基底シナリオ 1〜7→AC-001〜AC-007、基底成功基準 5 項目→AC-008〜AC-012、Addendum シナリオ 1〜6→AC-013〜AC-018、Addendum 成功基準 5 項目→AC-019〜AC-023、#5033 の受け入れ→AC-024）。FR-001〜FR-022 と NFR-001〜NFR-004→NF-001〜NF-004 は原典 ID を保持する。
>
> 状態注記（retired の根拠）：本 SPEC は 2026-10-05 の PM 裁定で close された。自由配置キャンバスは #4777 が段階的に外す裁定済み（AC-7）で、本 SPEC の未完了作業（T-028 以外すべて）が撤去される面を前提にしていたためである。部分ごとの最終状態は次のとおり：基底の FR-001〜FR-013（カメラ・パン・ズーム・minimap・リサイズハンドル）は「無限平面 + per-viewer カメラ」が無くなると要求そのものが消える。US4（FR-014〜FR-019、エージェントペイン巡回）はタブ／分割モデルでも必要な成果として生き残り着地済みで、残った T-028（dark/light headed 検証）は #4777 の tasks へ移管された（本 SPEC の task 番号は引き継がせない）。FR-020〜FR-022 は #5033 が owner で、対象は #4777 T-4 で作った新しいエージェント面であり撤去対象ではない（PM 裁定が混同防止を明記）。キャンバス撤去後に導線が不足した場合は reopen せずタブ／分割の面に対して新規起票することとされた。

## 目的と対象範囲

gwt の Canvas ワークスペースは無限平面 + per-viewer カメラモデル（SPEC-2008）を採用し、最大化/最小化を廃してカメラフォーカスへ置き換えた。しかし当時の実装では、エージェント起動時に新規ウィンドウが 1280×800 固定（`preset.rs` の `default_size()`）で生成される一方、カメラは自動では移動しないため「起動したのにどこに出たか分からない」「ビューポートからはみ出したまま」という状態が頻発した。混雑時のカスケード配置は最終フォールバックで右下隅に clamp され積み上がった。

操作系も不足していた。リサイズは右下角の 1 ハンドルのみで、最小サイズ契約もフロントエンド（420×260）とバックエンド（360×260）で不一致だった。ウィンドウが画面を埋めると空き領域ドラッグによるパンの掴み所がなくなり、無限平面上で迷子になった際の復帰導線も乏しく、ホイールジェスチャーのパン/ズーム判定にも誤判定があった。

方針（gwt-discussion 2026-07-09 で確定）：Canvas モデル（無限平面 + カメラ）は維持したまま、起動時のカメラ自動フレーミング、8 方向リサイズ、パン/俯瞰導線の拡充で操作性を引き上げる。最大化やスナップの再導入は行わない。

Current Baseline（2026-08-07、原典冒頭）：

- Middle-button pan, Esc Fit All, and minimap cell-click navigation are delivered.
- This SPEC reabsorbs the previously #2008-owned interaction gaps so they are not ownerless: targeted `window_spawned`, Space-drag pan, minimap frame drag, eight-direction resize, and unified minimum-size behavior.
- Camera auto-focus is limited to a user-initiated Execution/window open from the origin client. Monitor/autonomous launch, restore, and other-client events must not move the camera; discovery uses #3206 notification/minimap affordances.

2026-08-27 Addendum（Issue #3551）：既存の `Cmd/Ctrl+Shift+Left/Right` フォーカスショートカットは全 Canvas ウィンドウを生成順に巡回し、非 Agent 面が割り込んだ。本 Addendum は巡回を Agent 優先の安定順序に変える。canonical runtime state は SPEC #1921 が所有し、本 Addendum は Canvas navigation の境界だけを拡張する。

Issue #5033 節：狭い可視 Canvas で新しい Agent / Claude / Codex サーフェスを開いたときも、右端のタイトルバー操作とリサイズグリップに到達できるようにする（PM 裁定 2026-10-06：既存の最小幅 420px を維持し、420px 以上 1280px 未満の可視幅を対象とする）。

## 対象外

原典の Out of Scope（v1）をそのまま保持する：

- 最大化 / 最小化の復活、半分スナップ・エッジスナップ、従来型ウィンドウマネージャへの移行。
- 起動時ウィンドウサイズや自動フレーミング on/off の設定化（gwt-discussion でユーザーが非採用を明示）。
- workspace.json 永続化スキーマの変更。
- Tile / Stack / Align 整列アルゴリズム自体の刷新。
- 8 方向リサイズハンドルと Smart Guides の本 SPEC 側での重複実装（SPEC-2008 US-27 Phase 39 T-328〜T-346 が正本 owner）。

2026-08-27 Addendum の対象外：Agent Kanban カードや Canvas ウィンドウを持たない background Agents へのフォーカスモデル提供、汎用全ウィンドウ巡回の新ショートカット追加、canonical runtime-state モデル・永続化スキーマ・backend protocol・Agent lifecycle の変更、project-tab Up/Down ショートカットと非キーボード導線の変更。

Issue #5033 節の対象外：420px 未満の世界座標幅での最小幅緩和、既存窓の高さ/サイズ変更、#4777 のタブ/分割 UI 変更。

## 用語

- **Canvas**: ウィンドウを世界座標で配置する、パン/ズーム可能な無限平面（SPEC-2008）。
- **ビューポート**: 各 viewer が現在見ている Canvas の可視範囲。`{x, y, zoom}` で表現され per-viewer・非伝播。
- **カメラフレーミング**: 指定ウィンドウ全体が可視になるようビューポートを移動/ズームする操作（`frameWindow`、zoom 上限 1:1）。
- **手動起動**: ユーザーがその viewer 上の UI（Launch Wizard / Start Work / resume / メニュー等）から明示的にウィンドウを開く操作。Issue Monitor の自動起動や startup 復元は含まない。
- **8 方向リサイズ**: ウィンドウの 4 辺 + 4 角のいずれからでもリサイズできる操作系。
- **geometry revision**: ウィンドウジオメトリの楽観並行制御用の単調増加リビジョン（`base_geometry_revision` 契約）。
- **Agent focus candidate**（2026-08-27 Addendum）: a Canvas-placed window whose exact identity has a non-empty `agent_id` or whose preset is `agent`, `claude`, or `codex`. Hidden members of a Canvas tab group remain candidates. Non-Canvas Agent Kanban cards are not candidates in this slice.
- **Runtime priority bucket**: the stable navigation grouping derived from the composed window runtime state: active (`running` / `starting`), attention or idle (`waiting` / `idle`), then other terminal or exceptional states.
- **Stable cycle order**: runtime priority bucket first, then the existing workspace window order within a bucket.
- **Navigation-only focus**: per-viewer camera framing plus exact window/tab focus that does not launch, stop, claim, enqueue, or mutate Agent runtime state.

## 振る舞い

Primary User Story：gwt でエージェントを起動する開発者は、起動直後に新しいウィンドウが完全に見える状態で操作を開始でき、複数ウィンドウが画面を埋めた状態でも視点移動・リサイズ・俯瞰復帰を迷いなく行える。

2026-08-27 Addendum の User Story：As an operator supervising multiple Agents, I want one keyboard action to move to the next or previous Agent in a predictable activity-aware order so that non-Agent surfaces never interrupt Agent review.

Issue #4812 節（FR は持たず、受け入れは #4812 AC-1..AC-4 側で追跡）：As an operator, I can return a tabbed Issue agent to its list without manually detaching it. Return to list validates the linked Issue and preview host before changing state, detaches the member using the existing group normalization, and places it in Issue preview. Remaining members preserve geometry and retain their group unless only one member remains, matching detach_window_tab. Refusal (including no linked Issue or no Issue/Issue Monitor host) sends a frontend notice with its reason and preserves placement/group state. Both header and titlebar actions follow this contract.

## 機能要件

Phase 1（起動時カメラフレーミング）:

- **FR-001**: 手動起動で生成された新規ウィンドウ（全 preset）に対し、起動を発行した viewer のカメラが生成直後に自動フレーミングしなければならない（既存 `frameWindow` / FRAME_ZOOM_MAX=1.0 契約を再利用する）。
- **FR-002**: 自動フレーミングは起動を発行した client のみで発動し、他 client のカメラを動かしてはならない（per-viewer 非伝播契約の維持）。
- **FR-003**: Issue Monitor 等の自動起動・startup 復元・他 client 起点のウィンドウ生成ではカメラを移動してはならない。
- **FR-004**: 新規ウィンドウはフォーカス済み（最前面 z-order）で生成されなければならない。

Phase 2（8 方向リサイズ — 実装 owner は SPEC-2008 US-27 Phase 39）:

- **FR-005**: 全ウィンドウは 4 辺 + 4 角のいずれからでもリサイズできなければならず、ポインタカーソルは方向に応じた形状を示さなければならない。（実装 owner: SPEC-2008 T-332/T-333/T-336/T-338。本 SPEC での重複実装禁止）
- **FR-006**: 左辺・上辺・左上等のリサイズでは位置（x/y）とサイズ（width/height）が同時に更新されなければならない。（実装 owner: SPEC-2008 T-332/T-333）
- **FR-007**: 最小ウィンドウサイズ契約はフロントエンドとバックエンドで単一の値に統一されなければならない。SPEC-2008 T-332 は現行 JS 値 420×260 を前提にしており、バックエンド 360×260 との不一致解消の際は SPEC-2008 Phase 39 実装と整合する単一値を確定してから適用する。
- **FR-008**: すべてのリサイズハンドルは `base_geometry_revision` 楽観並行契約と既存の freeze-mitigation（coalesced apply・staleness guard・capture-loss fallback）に従わなければならない。（実装 owner: SPEC-2008 T-336/T-337。本 SPEC は統合検証で追認する）

Phase 3（カメラ操作基盤）:

- **FR-009**: Space キー押下中はウィンドウ上を含む任意位置のドラッグでパンできなければならない。terminal / テキスト入力へフォーカスがある間は Space パンを発動してはならない。
- **FR-010**: マウス中ボタン（または右ボタン）ドラッグで任意位置からパンできなければならない。
- **FR-011**: Fleet Minimap のビューポート枠はドラッグ可能で、ドラッグに追従して viewer の視点が移動しなければならない。
- **FR-012**: ツールバーに「全体俯瞰（Fit All）」および「フォーカス中ウィンドウへ復帰」の常設ボタンを備えなければならない。
- **FR-013**: ホイールジェスチャーのパン/ズーム判定とズーム感度は調整され、パン中の意図しないズーム等の誤判定を再現手順ベースで解消しなければならない。

2026-08-27 Addendum（Issue #3551、Agent-prioritized focus cycling）:

- **FR-014**: Focus cycling MUST derive candidates from the workspace window projection, not mounted DOM elements. Candidate identity MUST accept a non-empty `agent_id` or an Agent preset (`agent`, `claude`, `codex`) and MUST require Canvas placement.
- **FR-015**: Candidate order MUST use composed window runtime state with active (`running`, `starting`) first, attention/idle (`waiting`, `idle`) second, and all other states last. Order within a bucket MUST preserve workspace window order.
- **FR-016**: `Cmd/Ctrl+Shift+Right` MUST traverse forward and `Cmd/Ctrl+Shift+Left` backward with deterministic wrap-around. A non-candidate current focus MUST start at the first/last candidate respectively; zero candidates MUST be a no-op.
- **FR-017**: Selecting a hidden tab-group candidate MUST activate the exact tab, then reuse the existing per-viewer frame/focus path so camera framing and z-order update remain coherent.
- **FR-018**: Agent focus cycling MUST be navigation-only. It MUST NOT create or stop a process, mutate runtime state, create claims or launch requests, change Issue Monitor queue/capacity, or move another viewer's camera.
- **FR-019**: The existing `Cmd/Ctrl+Shift+Up/Down` project-tab shortcut and explicit non-Agent navigation affordances (Window list, Minimap, Command Rail) MUST remain unchanged.

Addendum の Edge Cases（原文保持）：A window with an unknown future runtime state remains eligible but is placed in the final priority bucket. / A custom Agent with a non-empty `agent_id` remains eligible even when its preset is not one of the built-in Agent presets. / A non-Agent terminal such as Shell is excluded even if its runtime state is `running` or `waiting`. / A hidden Agent tab is selected from the workspace projection even though it has no active mounted content. / A stale or missing focused id is treated as non-candidate start, never as an offset from the first candidate. / Repeated keydown events are ignored by the existing shortcut guard.

Issue #5033 節:

- **FR-020**: 新規の中央・カスケード配置で Agent / Claude / Codex の既定幅が可視の世界座標 bounds.width より広い場合、生成幅を bounds 内に収める。受け入れ対象は420px以上1280px未満の bounds.width。
- **FR-021**: FR-003 と per-viewer 契約を維持し、Monitor / 自律起動 / restore / 他クライアントのイベントを契機にカメラを動かさない。
- **FR-022**: 最大化・スナップを再導入しない。1280x800 の preset 既定値、明示 geometry、復元 geometry、ユーザーによるリサイズ、他 preset の配置規則は維持する。

## 受け入れ基準

- **AC-001**: 起動時フレーミング — Given Canvas に複数ウィンドウが表示されている、When ユーザーが Launch Wizard からエージェントを起動する、Then 起動を発行した viewer のカメラが新規ウィンドウへ自動フレーミングし、ウィンドウ全体が追加操作なしで可視かつフォーカス済みになる（原典 受け入れシナリオ 1）。
- **AC-002**: 自動起動はカメラ不動 — Given ユーザーが別ウィンドウで作業中、When Issue Monitor が新しいエージェントを自動起動する（または startup 復元・他 client 起動が発生する）、Then 作業中 viewer のカメラは移動しない（原典 受け入れシナリオ 2）。
- **AC-003**: パネルも同挙動 — Given 任意の Canvas 状態、When ユーザーが Board / Logs 等のパネルウィンドウを開く、Then エージェントウィンドウと同じくカメラが自動フレーミングする（原典 受け入れシナリオ 3）。
- **AC-004**: 8 方向リサイズ — Given 表示中のウィンドウ、When ユーザーが左辺（または上辺・任意の角）をドラッグする、Then その方向にリサイズされ、左/上方向では位置とサイズが同時更新され、最小サイズ未満には縮小しない（原典 受け入れシナリオ 4。実装は SPEC-2008 Phase 39、本 SPEC は統合検証で追認）。
- **AC-005**: ウィンドウ上パン — Given ウィンドウがビューポートを埋めている、When ユーザーが Space を押しながら（または中/右ボタンで）ウィンドウ上をドラッグする、Then カメラがパンする。terminal へ Space 入力は流れない（原典 受け入れシナリオ 5）。
- **AC-006**: 迷子復帰 — Given ビューポートにウィンドウが 1 つも見えない、When ユーザーがツールバーの俯瞰（Fit All）ボタンを押す、Then 全ウィンドウが収まる俯瞰ビューへカメラが移動する（原典 受け入れシナリオ 6）。
- **AC-007**: Minimap 直接移動 — Given Minimap が表示されている、When ユーザーが Minimap 上のビューポート枠をドラッグする、Then ドラッグに追従して視点が移動する（原典 受け入れシナリオ 7）。
- **AC-008**: Playwright embedded-frontend（実 chromium）で受け入れシナリオ 1〜3 / 5〜7 に対応するテストが GREEN（AC-004 は SPEC-2008 Phase 39 の Playwright T-339 系で担保し、本 SPEC は統合検証で確認）（原典 成功基準）。
- **AC-009**: frontend unit（bun test）で spawn framing / pan gating のユニットテストが GREEN（原典 成功基準）。
- **AC-010**: `cargo test -p gwt-core -p gwt --all-features`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo fmt --check` が PASS（原典 成功基準）。
- **AC-011**: 最小サイズ契約の front/back 値が単一定義であることを検証するテストが存在し GREEN（原典 成功基準）。
- **AC-012**: browser-check 隔離起動によるユーザー視覚検証で User Verification Result: confirmed（原典 成功基準）。
- **AC-013**: Given running/starting, waiting/idle, and other Agent windows coexist with non-Agent windows, when the operator presses `Cmd/Ctrl+Shift+Right`, then focus moves to the next Agent in stable cycle order with active Agents before attention/idle Agents and all remaining Agents last（2026-08-27 Addendum、原典シナリオ 1）。
- **AC-014**: Given the same candidates, when the operator presses `Cmd/Ctrl+Shift+Left`, then the same ordered list is traversed backward with wrap-around（原典シナリオ 2）。
- **AC-015**: Given the currently focused window is not an Agent candidate, when forward or backward cycling starts, then forward selects the first candidate and backward selects the last candidate（原典シナリオ 3）。
- **AC-016**: Given an Agent candidate is a hidden member of a Canvas tab group, when it is selected, then that exact tab is activated before the window is framed and brought to the front（原典シナリオ 4）。
- **AC-017**: Given zero candidates, the shortcut is a no-op; given one candidate, either direction frames that candidate without affecting any non-Agent window（原典シナリオ 5）。
- **AC-018**: Given cycling occurs, launch state, claim state, Issue Monitor queue/capacity, Agent process state, and another viewer's camera remain unchanged（原典シナリオ 6）。
- **AC-019**: Pure frontend tests prove candidate identity, state buckets, stable tie-break, forward/backward wrap, non-candidate start, zero/one candidate behavior, and hidden-tab eligibility（Addendum 成功基準）。
- **AC-020**: Embedded Chromium behavior tests prove the shortcut skips non-Agent windows, prioritizes active Agents, activates a hidden Agent tab, and emits only navigation focus messages（Addendum 成功基準）。
- **AC-021**: Headed Chromium verification passes in dark and light themes with no console or page errors（Addendum 成功基準）。
- **AC-022**: README.md and README.ja.md describe that the shortcut cycles Agent panes rather than all windows（Addendum 成功基準）。
- **AC-023**: The affected frontend tests, embedded web contracts, Rust test matrix, clippy, fmt, and project coverage gate pass（Addendum 成功基準）。
- **AC-024**: #5033 の受け入れ — 対象可視幅で Agent / Claude / Codex の右端が bounds 内にあり、追加前後で viewport が変わらない。高さ800pxが見える隔離ブラウザでタイトルバー右端と右下グリップの到達性を dark/light 両テーマで確認し、console/page errorゼロを示す。検証は window_canvas の狭い幅回帰と既存の広い幅・カスケードテスト、project-close-detach.spec.ts の正規 Wizard / 実 backend 回帰、fmt / clippy / canonical 全体検証による（配送の受け入れ条件は Issue #5033 AC-1..AC-5）。

## 非機能要件

- **NF-001**: Candidate selection MUST be deterministic and side-effect-free for the same window projection, composed runtime states, focused id, and direction（原典 NFR-001、2026-08-27 Addendum）。
- **NF-002**: Selection MUST complete synchronously without network, filesystem, process, or backend round trips（原典 NFR-002）。
- **NF-003**: The implementation MUST reuse existing frontend/runtime boundaries and MUST NOT add protocol variants, persistence fields, or a parallel runtime-state model（原典 NFR-003）。
- **NF-004**: User-facing shortcut documentation MUST remain equivalent in English and Japanese（原典 NFR-004）。

基底部分（FR-001〜FR-013）に原典の非機能要件はない。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：#2008 Canvas workspace（未判定。本 SPEC が相互作用の欠落を引き受けた対象で、8 方向リサイズの実装 owner はその Phase 39）、notification-toast-center（#3206、Current Baseline の discovery affordances）、operator-design-system（#2356、Addendum の telemetry 語彙の参照元 FR-048..FR-051）、issue-auto-improve-monitor（#3165、Addendum の navigation-only 原則 FR-094..FR-096）、#1921（未判定。Addendum の canonical runtime state の owner、FR-083..FR-085）、#2014 Launch Wizard（resize freeze-mitigation）、#4777（未転記。キャンバスの段階的撤去と US4 の引き継ぎ先）、Issue #3551（Addendum の Primary Execution Owner、bundled-required）、Issue #4812（Return to list の受け入れ追跡）、Issue #5033（FR-020〜FR-022 の owner）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3263 から転記。受け入れシナリオ・成功基準へ AC 番号を対応づけた。前提面（自由配置キャンバス）の撤去が #4777 で裁定済みとなり SPEC が close されたため retired として転記した（部分ごとの最終状態は冒頭の状態注記に記録）。
