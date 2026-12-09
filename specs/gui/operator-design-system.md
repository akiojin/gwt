---
id: operator-design-system
title: Operator Design System — デザイントークン・テーマ・Living Telemetry・Operator 安心
area: gui
version: 2
revision: 1
status: current
depends_on:
  - agent-color-coding
issues:
  - 2356
supersedes_issues:
  - 2356
---

# Operator Design System — デザイントークン・テーマ・Living Telemetry・Operator 安心

> 転記注記：出典は Issue #2356 のコメントに格納された SPEC 本体（`artifact:spec`、2026-05-06 版）。Issue 本文は索引であり、仕様本体はコメント側にある。原典は基底仕様（US-1〜7、FR-001〜FR-032、NFR-001〜NFR-008、SC-001〜SC-012）に、Quiet Work UI Addendum（規則散文、FR 番号なし）、Text-First Addendum（US-8、FR-033〜FR-038、SC-013〜SC-016）、2026-06-20 Addendum「Operator 安心」（US-9〜12、FR-039〜FR-047、散文の成功基準）、2026-06-21 Phase 2 記録、2026-06-25 Follow-up（FR-048〜FR-051）が同居する複合 artifact であり、各追補は節見出しに日付を明記して取り込んだ。受け入れ基準への対応づけ：US-1〜7 のシナリオ群を AC-001〜AC-040 へ、SC-001〜SC-012 を AC-041〜AC-052 へ、Quiet Work UI の成功基準 4 項目を AC-053〜AC-056 へ、US-8 のシナリオを AC-057〜AC-061 へ、SC-013〜SC-016 を AC-062〜AC-065 へ、US-9〜12 のシナリオを AC-066〜AC-074 へ、Operator 安心の成功基準 6 項目を AC-075〜AC-080 へ、Phase 2 の受け入れ 2 項目を AC-081〜AC-082 へ、2026-06-25 Follow-up のシナリオを AC-083〜AC-087 へ対応づけた。NFR-001〜NFR-008 は NF-001〜NF-008 へ対応づけた。FR は原典 ID を保持する。原典の tasks 節は転記対象外。本仕様は未判定の傘 SPEC #1784 の子であり、子仕様の転記が #1784 の判定材料になる。
>
> 差異注記：FR-046（状態駆動 Agent Kanban）は 2026-06-21 の Phase 2 で drop された。理由は、対象の `agent-kanban-surface.js` が実験の残骸（vestigial）であり、エージェントをレーンで整理する役割は #2359 で刷新された Workspace overview に統合・superseded 済みだったため。本ファイルは FR-046 を原典どおり転記し、drop の事実と理由をここに記録する。

## 目的と対象範囲

gwt の GUI 全体の視覚・対話の基盤（Operator Design System）を定義する。デザイントークン（CSS Custom Properties）、Dark / Light dual theme、同梱フォント（Mona Sans / Hubot Sans / JetBrains Mono）、Living Telemetry（Status Strip、pulse rim、Mission Briefing）、Operator Chrome（Sidebar、Drawer、Command Palette、Hotkey）、アクセシビリティ（WCAG 2.1 AA、prefers-reduced-motion、forced-colors）を所有する。個別サーフェスの SPEC は本仕様の token と規範に従う。

## 対象外

- 個別サーフェスの機能仕様（各サーフェス SPEC の範囲）。
- camera-focus（#2008 系）の窓挙動は Operator 安心 Addendum と独立（原典の Out of Scope）。
- Operator 安心の次段：multi-line メッセージ送信、2 エージェント同時表示の Split、ETA/velocity の予測。

## 用語

- **デザイントークン**：色・タイポグラフィ・スペーシング等を保持する CSS Custom Properties。全 Web 表示はこれを経由する（FR-001）。
- **Living Telemetry**：エージェントの状態を常時可視化する Status Strip / pulse rim 等の総称。
- **Operator 安心**：2026-06-20 Addendum の 4 軸（alerting / stop・steer / ambient activity / mission progress）。
- **needs_input**：`WaitingInput` の telemetry 表現（FR-039）。通知 flavor としては残るが、2026-06-25 Follow-up で Status Strip の表示語彙からは外れた（FR-048〜FR-051）。

## 振る舞い

### 基底（US-1〜7）

原典 US-1〜US-7 は、テーマとトークン、同梱フォント、Living Telemetry、Operator Chrome Shell、Command Palette と Hotkey、アクセシビリティ、hover-reveal chrome の各シナリオ群を定義する（シナリオ総数 40、AC-001〜AC-040 に対応。Given/When/Then は原典 artifact に保持される）。本仕様は 2026-05-10 に完了した（最終回帰修正は PR #2604）。

### Quiet Work UI Addendum

作業画面を静かで読みやすい状態に保つ規則群（散文、FR 番号なし）。Workspace（#2359）と Release Notes（#2780）への cross-link を含む。成功基準 4 項目は AC-053〜AC-056 に対応する。

### Text-First Addendum（US-8）

開発者が長時間の作業で transcript・ログ・メタデータを読み続けるため、すべての text-bearing surface は不透明で一貫した書式を持ち、Light / Dark 両テーマで可読でなければならない。受け入れシナリオ：

1. Canvas floating window が terminal / agent / board / logs 等を含む場合、Light / Dark ともに chrome と body は不透明 surface を使い、半透明 overlay・装飾 blur・テキスト背後の Canvas grid 可視化に依存しない。
2. agent terminal window が active な場合、xterm の viewport / screen / padding は両テーマで Dark Operator terminal background と連続し、transcript 領域を通して Canvas や隣接 window が見えない。
3. text-bearing surface が prose / metadata / code / logs / 状態行を描く場合、共有の body/mono typography、可読な line height、安定した scroll ownership、一貫した metadata 階層、コピー可能な code/pre 書式を使う。
4. Light / Dark を切り替えても、同じ surface の contrast と surface separation は十分であり、テキスト不透明度を下げたりテーマ固有の回避策に頼らない。
5. 新しい frontend surface が後から追加された場合、contract test はその surface に text-first 規則への opt-in か、非テキスト装飾としての免除の明示を要求する。

### Operator 安心 Addendum（2026-06-20、US-9〜12）

#### US-9: 入力待ち/異常に"向こうから"気づける (P0)

エージェントが入力待ち/blocked/error/done になったら、探さずに目立つ形で知らされ、ワンクリックでそこへ飛べる。

1. 稼働中エージェントが入力待ち（WaitingInput）に遷移すると、telemetry が idle と区別される loud な独立表示（色＋pulse）になり、status strip の WAITING 件数が増え、Fleet Minimap セルが loud pulse する。
2. 入力待ち/blocked/error/done への遷移では、在席中でも控えめな in-app トースト「<agent> が入力待ち」が出て、クリックすると当該エージェントへ frame で移動する。

#### US-10: 即停止・介入できる（キルスイッチ） (P0)

1. 稼働中エージェントで「停止（閉じない）」を実行すると、PTY は停止するが window と出力は残り、状態は stopped、再実行可能。
2. 複数エージェントでの「全停止」は、1 つの到達可能なコントロールから全エージェントを停止する（確認付き）。
3. 選択中エージェントへ 1 行メッセージを送ると、`pane_send_input` 経由で stdin に注入される。
4. error 状態の window で「再実行」すると、同 preset/config で relaunch される（出力保持オプション）。

#### US-11: 各エージェントが今何しているか分かる (P1)

Fleet Minimap セル hover / switcher 行で `dynamic_title` と最終活動（last line）が表示され、開かずに「誰が何をしているか」を走査できる。

#### US-12: 艦隊の進捗・収束が見える (P1)

1. Agent Kanban でカードが `data-agent-state` で自動的にレーン（Plan/Active/Blocked/Done）へ移動し（手動 drag は override 可）、blocked/needs_input は注意レーンに自動で上がる。※ 本シナリオの実装対象 FR-046 は Phase 2 で drop された（差異注記参照）。
2. status strip / Kanban ヘッダで done/total と in-flight 時間の収束インジケータが見える。

### 2026-06-25 Follow-up: Agent Status Vocabulary Alignment のシナリオ

1. agent runtime が running または starting のとき、Status Strip 再計算で RUNNING セルが増え、ACTIVE ラベルは表示されない。
2. agent runtime が入力待ちのとき、WAITING セルが増え、window/minimap の telemetry key は `needs_input` ではなく `waiting` になる。
3. agent runtime が error のとき、ERROR セルが増え、telemetry key は `blocked` ではなく `error` になる。
4. Workspace projection が `blocked_agents` を報告しても、window runtime error が無ければ Status Strip の ERROR セルは増えない。
5. 通知ロジックが legacy `needs_input` flavor を出しても、利用者向けラベルは RUNNING / IDLE / WAITING / ERROR のままである。

## 機能要件

### 基底

- **FR-001**: 全 Web 表示はデザイントークン (CSS Custom Properties) を経由して描画される。インライン色指定は禁止。
- **FR-002**: Dark / Light の dual theme を提供する。両テーマでタイポグラフィ・スペーシング・モーション・コンポーネント API は共通。
- **FR-003**: 初期テーマは prefers-color-scheme に従う。
- **FR-004**: ユーザーは手動でテーマを切り替えられ、選択は永続化されて次回起動でも維持される。
- **FR-005**: Mona Sans / Hubot Sans / JetBrains Mono の WOFF2 をバイナリに `include_str!` で同梱し、`/assets/fonts/` から配信する。
- **FR-006**: ディスプレイ見出しは Hubot Sans wght=700 / wdth=72 を基本とし、文脈に応じて wdth を 72〜100 で動かす。
- **FR-007**: 本文は Mona Sans、数値・ID・ターミナル表示は JetBrains Mono を用いる。
- **FR-008**: Active な agent ウィンドウは agent 色の pulse rim を表示する。状態が idle / blocked / done に遷移すると rim が変化または消失する。
- **FR-009**: Status Strip は秒単位で更新されるライブセクションクロック + active / idle / blocked カウンタ + ライブインジケータを表示する。
- **FR-010**: Command Palette を ⌘P で開く。プロジェクト切替・サーフェス起動・Agent 起動などのアクションを fuzzy 検索可能に提供する。（廃止済み：設計正本 #7007 項目 36,T-035,T-036 の決定「コマンドパレットの画面と導線（⌘K を含む）は作らず」により、この行のうち「コマンドパレット（⌘K/⌘P）」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-011**: Hotkey ⌘B / ⌘G / ⌘L / ⌘? がそれぞれ Board / Git / Logs / Hotkey Overlay にマップされる。（廃止済み：設計正本 #7007 項目 138,151 の決定「ホットキー参照カードは、いずれも作らない」により、この行のうち「ホットキー参照カード」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-012**: Branch Cleanup / Migration などの既存モーダルは Drawer pattern (slide-over) に置換される。
- **FR-013**: 通常テーマでは xterm.js の本文テーマ (foreground / background / ANSI palette) は Dark Operator palette に固定する。terminal window の chrome（タイトルバー・タブ strip・操作部・外枠 border）は overall theme に追従する。一方、terminal window の body 領域（`.surface-terminal .window-body` および `.terminal-root` の padding を含む xterm 周辺）は xterm の Dark Operator background と連続させるため、Light テーマでも Dark Operator background (`var(--color-canvas-dark)` 相当) に固定する。tabbed window で `.surface-terminal` 以外のサーフェスがアクティブな場合は、その body は通常のテーマ色 (`var(--color-surface)`) を保つ。forced-colors: active では system colors を優先する。
- **FR-014**: SPEC-2133 で確定した Agent 色トークンの semantic mapping は保持される。Dark/Light で chroma/lightness のみ再調整する。
- **FR-015**: 全コンポーネントは Dark / Light 両方で WCAG 2.1 AA contrast (normal 4.5:1, large 3:1) を満たす。
- **FR-016**: prefers-reduced-motion: reduce で Living Telemetry の pulse / ticking / 状態遷移アニメ / Mission Briefing intro が静的表現に縮退する。
- **FR-017**: forced-colors: active で system colors にフォールバックする。
- **FR-018**: Mission Briefing intro は起動セッションごとに 1 回だけ表示され、OPERATOR ONLINE 表示後 canvas に fade-in する。
- **FR-019**: bracket ornament (⌜⌟) / scan-grid 背景 / 補助 grain overlay を Operator chrome の補助意匠として整備する。
- **FR-020**: Sidebar Layers (agents / git / hooks 等) の表示状態を切替・永続化できる。
- **FR-021**: Sidebar (`op-sidebar`) は既定で auto-hide とし、画面左端の 4〜8px peek 帯への pointer hover / keyboard focus / pointer tap のいずれかで canvas の上に overlay として 240px 展開する (canvas は reflow しない)。Panel + peek 領域から pointer が離れて 200〜400ms 経過後に収納する。クリック型 `<<` / `>>` chip ボタンと `Cmd+\` hotkey、`localStorage["gwt:ui:sidebar-collapsed"]` の永続化機構は提供しない。Hotkey overlay の "Toggle sidebar / ⌘\" 行は削除する。
- **FR-022**: Bottom Window controls (Tile / Stack / Windows / Add window) は既定で auto-hide とし、canvas 内 bottom-right の peek 帯への pointer hover / keyboard focus / pointer tap のいずれかで canvas の上に overlay として展開する。Tile / Stack / Windows / Add window は一つの連続した hover 維持対象として配置し、peek 帯から Add window へ移動する途中で Palette / Zoom controls や空白を横断する必要がないようにする。Panel + peek 領域から pointer が離れて 200〜400ms 経過後に収納する。クリック型 `vv` / `^^` chip ボタンと `localStorage["gwt:ui:window-controls"]` 永続化機構は提供しない。Palette と Zoom controls は対象外として元位置で常時表示する。
- **FR-023**: Sidebar は `Layers → Quick → Active Work` の順で表示し、伸縮する Active Work agent list が Quick 操作導線を画面外へ押し下げない。
- **FR-024**: テーマ切替 UI は AUTO / DARK / LIGHT を並列表示する 3 択 segmented control とする。サイクル方式は採用しない。各ボタンは `aria-pressed` を排他的に持ち、現在の preference を視覚的に明示する。`role="group"` でラップし、左右矢印キーで focus 移動、Enter/Space で確定する。AUTO 選択時は副次インジケータ（`▮` / `▯`）で effective theme を読み取れる。
- **FR-025**: 全ペイント可能領域（Project Bar / Sidebar Layers / Quick / Active Work / Branches / Agent window chrome / Floating actions / Board / Dialog / Modal / Drawer / Toast / Hotkey overlay）は `var(--color-*)` トークン経由でのみ前景・背景を指定する。インラインや hex/rgb のハードコードは禁止し、harness の `REQUIRED_PAIRS` は当該コンポーネントが実際に使う前景・背景ペアを網羅する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ホットキー参照カードは、いずれも作らない」により、この行のうち「ホットキー参照カード」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-026**: Light テーマは WCAG text contrast だけでなく、surface stack (`canvas` / `surface` / `surface-elevated`)、通常/強調 border、active tint の視覚分離を token-level regression test で保証する。既存 token 名は維持し、値の調整で改善する。
- **FR-027**: Developer readability defaults として既存 Mona Sans / Hubot Sans / JetBrains Mono stack を維持しつつ、UI の最小 typography token は `--type-xs >= 0.75rem`、`--type-sm >= 0.875rem` とし、mono utility / counters / terminal の line-height は 1.4 以上（xterm は 1.25 以上）を既定にする。
- **FR-028**: xterm.js terminal runtime は `var(--font-mono)` stack、`fontSize >= 14`、`lineHeight >= 1.25` を既定にし、theme toggle による Dark Operator palette 固定契約 (FR-013) は維持する。
- **FR-029**: Hubot Sans condensed / display typography は見出し・chrome label 用途に限定し、開発作業で読む本文・説明・ID・path・log-like 情報は Mona Sans または JetBrains Mono の通常幅で描画する。
- **FR-030**: Sidebar Layer ボタン (`.op-layer`) などサイドバー操作の `<button>` 要素は UA default chrome（border / background / appearance）を解除し、状態表現は `.op-layer__indicator` の active 色変化、label 色、および token 駆動の focus ring のみで完結させる。WebView2 / Chromium / WebKit のいずれの runtime でも灰色 UA chrome が描画されないことを構造テストで固定する。
- **FR-031**: Sidebar / Window controls の hover-reveal は state machine `idle → opening → open → closing → idle` で表現される。`opening` への遷移は pointer hover / keyboard focus / pointer tap に対して open delay = 0ms、`closing` への遷移は panel + peek 領域からの pointer 離脱・focus-out 後 close delay 200〜400ms で起動する。Window controls では peek 帯と Tile / Stack / Windows / Add window の連続 control group のいずれかへ pointerenter / focusin した時点で close timer をキャンセルする。`prefers-reduced-motion: reduce` 環境では slide-in / slide-out アニメは instant snap (transition: none) に縮退する。
- **FR-032**: 起動時に旧仕様の永続化キー `localStorage["gwt:ui:sidebar-collapsed"]` と `localStorage["gwt:ui:window-controls"]` を 1 回だけ `removeItem` で migration し、新仕様の auto-hide 既定に統合する。Hotkey overlay の "Toggle sidebar / ⌘\" 行と `wireGlobalHotkeys` の `Cmd+\` 登録、`<<` / `>>` / `vv` / `^^` chip ボタン (`op-sidebar-edge-toggle` / `op-window-controls-edge-toggle`) は廃止する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ホットキー参照カードは、いずれも作らない」により、この行のうち「ホットキー参照カード」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### Text-First Addendum

- **FR-033**: Text-bearing app surfaces must use opaque backgrounds. `backdrop-filter`, transparent backgrounds, or `color-mix(... transparent)` are not allowed on readable window bodies, terminal roots, message containers, metadata rows, code/pre blocks, release notes, workspace details, board/log rows, modals, drawers, or toasts.
- **FR-034**: Canvas floating windows must share a single opaque window grammar: solid outer shell, solid titlebar, solid body, stable border, consistent role badge/status chip density, and consistent tab strip separation.
- **FR-035**: Terminal and agent transcript surfaces must keep `.window-body`, `.terminal-root`, xterm root, viewport, screen, helper textarea, and overlay surfaces visually continuous with the Dark Operator terminal body in both themes.
- **FR-036**: Shared text content primitives must exist for message/content blocks, metadata rows, code/pre blocks, state rows, and scroll panes. They must use body or mono typography only; display/condensed typography is reserved for chrome labels and compact headings.
- **FR-037**: Loading, empty, error, blocked, running, selected, and action states must use one shared visual grammar based on tokens, not one-off translucent chips or decorative glows.
- **FR-038**: App-wide text-first guardrail tests must cover the Project Bar, Sidebar, Status Strip, Canvas windows, terminal windows, Board, Logs, Knowledge/Index, File Tree, Branches, Profile, Console, Release Notes, Launch Wizard, modals, drawers, and toasts at the contract level.

### 2026-06-20 Addendum: Operator 安心

- **FR-039**: `WaitingInput` を独立 telemetry 状態 `needs_input`（専用色＋pulse）として surface する。`window-runtime-state.js::mapAgentTelemetryState` の `waiting`→`idle` 潰しをやめる。status strip に WAITING セルを追加（`recomputeOperatorTelemetry`）、Fleet Minimap セルを loud pulse。
- **FR-040**: in-app attention トーストを needs_input/blocked/error/done で（在席中でも）出し、click で当該エージェントへ frame 移動。既存 desktop 通知ロジック（離席＋5 分）は維持。
- **FR-041**: `stop_window`（新 protocol）— PTY を kill するが window/出力を保持。停止後は `stopped` 状態、再実行可能。window chrome に close（×）とは別の停止コントロールを追加。
- **FR-042**: 到達可能な「全停止」（command rail / palette / status strip）を確認付きで提供し `stop_all_runtimes` に接続。（廃止済み：設計正本 #7007 項目 259(2),179(5) の決定「全エージェント停止は廃止する」により、この行のうち「全エージェント停止 / Stop All」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-043**: `pane_send_input` を UI 配線し、focused/選択エージェントへ 1 行注入できる送信 affordance。
- **FR-044**: error/stopped エージェントを同 preset/config で relaunch する「再実行」を window から提供（出力保持オプション）。
- **FR-045**: 各 agent window の last activity（最終出力行/直近アクション）を軽量に projection し、Fleet Minimap tooltip / switcher 行 /（任意で）status strip に `dynamic_title`＋最終行を surface。
- **FR-046**: Agent Kanban のレーンを状態駆動にする（`data-agent-state`→レーン自動移動、手動 drag は override）。needs_input/blocked は注意レーンへ自動。※ 2026-06-21 Phase 2 で drop（差異注記参照）。（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-047**: mission 収束インジケータ（done/total・in-flight 時間）を status strip か Kanban ヘッダに表示。（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### 2026-06-25 Follow-up: Agent Status Vocabulary Alignment

- **FR-048**: `mapAgentTelemetryState` emits `running`, `idle`, `waiting`, `error`, or `done` for agent telemetry. Runtime `starting` aggregates into `running`; `stopped` and legacy `exited` aggregate into `done`.
- **FR-049**: Status Strip displays `RUNNING`, `IDLE`, `WAITING`, and `ERROR` cells with matching IDs / CSS modifiers (`op-strip-running`, `op-strip-idle`, `op-strip-waiting`, `op-strip-error`).
- **FR-050**: Status Strip `ERROR` counts only live window runtime `error` telemetry. Workspace-level `active_work_projection.blocked_agents` or `status_category=blocked` must not be projected into the `ERROR` cell.
- **FR-051**: Fleet Minimap and agent window telemetry data attributes use the same aligned keys: `running`, `idle`, `waiting`, `error`, and `done`.

### #7007 設計項目からの統合（2026-12-05、バッチ B15）

\#7007 の UI 原則とデザイントークンの項目（80・110・118・120）を統合する。項目118は #7007 のデザインパスで確定した刷新後 GUI のトークン値の記録であり、本仕様の既存トークン体系（FR-001〜FR-051）と並べて保持する。

- **FR-052**: 選べない操作は隠さず、無効な状態で置き、理由を添える（「無いように見える機能」と「押せるのに意味がないボタン」のどちらにも利用者が迷わないための出し分け）。アカウント追加ウィザードのステップ1（種類を選ぶ）にも適用する：選択できるのは既にインストール済みのツールだけとし、インストールされていないツールのボタンは表示したまま無効にし、未インストールであることが分かる表示（ボタンの文言への明示と、ツール管理への案内）にする（#7007 項目80。項目78のセット型の削除ボタンへの指定を一般化したもの）
- **FR-053**: 画面に常時表示する文は、項目ラベル・状態の表示・操作に必要な最小限の短い補足だけにする。どうしても要る補足はホバー（ツールチップ）で出す。設計の意図・根拠は画面の中に置かず、設計正本側に置く（#7007 項目110。設定画面では「意味が読めること」を優先する例外を specs/core/settings-and-profiles.md の FR-012（項目122）が持つ）
- **FR-054**: #7007 のデザインパスで確定したトークンを保持する。基調は現行のライト基調（背景 #f2f3f5／面 #ffffff／文字 #1b1e24／アクセント #0f766e）を正として継承する。状態色はセマンティックトークンで管理する（ok＝緑（アクセントと同系）／warn＝琥珀／err＝赤／info＝青。バッジ・重要度・自律駆動の状態表示はこの語彙に寄せる）。タイポグラフィは固定スケール（12／13／14／16／20px、本文は 13〜14px）へ正規化する（画面見出し・文書側の見出し・表示用の大きな数字は対象外）。余白（4／8／12／16px）と角丸（8／10／12px とピル）もトークン化する。操作の状態（ホバー／フォーカスリング／入力欄のフォーカス枠）を全画面に持つ（#7007 項目118）
- **FR-055**: ボタンのアイコン化は全面化しない。アイコンにするのは、頻繁に使う操作で意味が一目で分かる慣習的なもの（戻る／検索／追加／出力を見る／並び替えの上へ・下へ等）に限り、アイコンには必ずツールチップ（title）と aria-label を付け、トースト等の文言は aria-label から取る。テキストのままにするのは、判断が要る操作・頻度の低い操作・間違えると影響が大きい操作（割り当て直し／停止／削除／再開／候補を編集等）と、主要な実行ボタン（送信／始める等）とする（#7007 項目120。項目120の例に挙げられていた「保存」は項目196の自動保存統一で置き換えられ、保存ボタン自体を置かない）

### #7007 設計項目からの統合（2026-12-05、バッチ B16）

\#7007 の UI 原則の項目（133）を統合する。項目133は項目126（一覧は行クリックで詳細を開く作法。specs/gui/operator-ui-refinement.md の FR-019）と対をなす。

- **FR-056**: ボタンは「何かを実行する動作」（始める・止める・承認する・送信する等）にだけ使う。画面移動（開く・見る・〜へ）はボタンにせず、行クリック／テキストリンク／シェブロンで表す。行クリックの前提として、押せることが分かる見た目（ホバーでの変化やシェブロン）を付け、行の中の操作とはイベントを分ける。モバイル幅（約390px）では行全体が大きなタップ対象になるよう、行の高さ（タップ対象の大きさ）を確保する（#7007 項目133）

## 受け入れ基準

- **AC-001〜AC-040**: 原典 US-1〜US-7 の受け入れシナリオ群（US-1: 2 件、US-2: 4 件、US-3: 10 件、US-4: 14 件、US-5: 4 件、US-6: 3 件、US-7: 3 件）。
- **AC-041**: Dark / Light の各 fg/bg ペア・ボタン状態・agent 色 vs 背景・Status Strip の各組合せが WCAG 2.1 AA を unit test で assert される（原典 SC-001）。
- **AC-042**: prefers-reduced-motion / prefers-color-scheme / forced-colors の各 media query 応答が自動テストでカバーされる（原典 SC-002）。
- **AC-043**: 全サーフェス × Dark/Light の Playwright snapshot が CI ベースラインと一致し、drift 検出時は CI fail する（原典 SC-003）。
- **AC-044**: 既存 E2E (Launch Wizard / Branch Cleanup / Migration / その他フロー) が回帰しない（原典 SC-004）。
- **AC-045**: 各サーフェスごとに Acceptance Scenario が SPEC に明記され、PR レビューでスクリーンショットが両テーマで添付される（原典 SC-005）。
- **AC-046**: cargo test -p gwt-core -p gwt / cargo clippy --all-targets --all-features -- -D warnings / cargo fmt --check が成功する（原典 SC-006）。
- **AC-047**: 起動から canvas 着地までが (prefers-reduced-motion: no-preference 環境で) 3 秒以内に完了する（原典 SC-007）。
- **AC-048**: テーマ切替の視覚反映が 200ms 以内に完了する（原典 SC-008）。
- **AC-049**: Light テーマの surface separation / border visibility / active tint regression が `contrast.test.mjs` で assert される（原典 SC-009、要旨）。
- **AC-050**: Developer readability defaults が frontend unit test で固定され、`typography.css` の minimum token と `app.js` の xterm font metrics が regression で検出できる（原典 SC-010）。
- **AC-051**: `.surface-terminal .window-body` の Light テーマ background が xterm の Dark Operator background と連続することが contrast test で assert される（原典 SC-011、要旨）。
- **AC-052**: Hover-reveal chrome (Sidebar / Window controls) の state machine 遷移 (idle → opening → open → closing → idle)、open delay = 0ms、close delay 200〜400ms が検証される（原典 SC-012、要旨）。
- **AC-053〜AC-056**: Quiet Work UI Addendum の成功基準 4 項目。
- **AC-057〜AC-061**: US-8（Text-First）の受け入れシナリオ 1〜5。
- **AC-062**: Frontend contract tests fail if a text-bearing surface reintroduces translucent/blurred readable backgrounds, inconsistent floating-window chrome, or terminal transcript transparency（原典 SC-013）。
- **AC-063**: Typography and formatting tests fail if prose/log/chat/code surfaces use display typography, unreadable line height, missing shared metadata rows, or one-off code/pre formatting（原典 SC-014）。
- **AC-064**: Dark and Light contrast checks include the core app-wide text surfaces and remain green after the text-first hardening（原典 SC-015）。
- **AC-065**: Browser verification provides Light and Dark evidence for the Canvas terminal/readable-window path before PR work is considered ready（原典 SC-016）。
- **AC-066〜AC-074**: US-9〜US-12 の受け入れシナリオ（US-9: 2 件、US-10: 4 件、US-11: 1 件、US-12: 2 件）。
- **AC-075〜AC-080**: Operator 安心 Addendum の成功基準 6 項目（入力待ちの loud 表示と気づき、全停止、1 行指示、Kanban 自動配置、last activity 表示等）。（廃止済み：設計正本 #7007 項目 259(2),179(5) の決定「全エージェント停止は廃止する」により、この行のうち「全エージェント停止 / Stop All」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-081**: エージェントの最新 activity（dynamic_title_detail）が Fleet Minimap hover と Window Switcher 行でターミナルを開かずに読める（Phase 2 受け入れ、FR-045）。
- **AC-082**: Status Strip の MISSION セルが done/total を表示し、全 stopped で complete 状態になる（Phase 2 受け入れ、FR-047）。
- **AC-083〜AC-087**: 2026-06-25 Follow-up の受け入れシナリオ 1〜5（語彙整合）。
- **AC-088**: 選べない操作が無効な状態で理由つきで表示され、アカウント追加ウィザードのステップ1では未インストールのツールだけが無効表示（未インストールの明示とツール管理への案内つき）になる。（検証方法：各画面の表示確認）（#7007 項目80）
- **AC-089**: 画面の常時表示文が項目ラベル・状態の表示・最小限の短い補足だけに限られ、追加の補足はホバー（ツールチップ）で表示される。（検証方法：各画面の表示確認）（#7007 項目110）
- **AC-090**: #7007 のデザインパスのトークン（基調色・状態色のセマンティック語彙・タイポグラフィの固定スケール・余白・角丸）がトークンとして整理され、全画面で操作の状態（ホバー／フォーカスリング／入力欄のフォーカス枠）が表示される。（検証方法：トークン定義の確認と各画面の表示確認）（#7007 項目118）
- **AC-091**: 頻繁に使う慣習的な操作だけがアイコン化され、ツールチップ（title）と aria-label を持ち、判断が要る操作・頻度の低い操作・影響の大きい操作と主要な実行ボタンはテキストのままである。（検証方法：各画面の表示確認）（#7007 項目120）

### #7007 設計項目からの統合（2026-12-05、バッチ B16）

- **AC-092**: 画面移動がボタンではなく行クリック／テキストリンク／シェブロンで表され、ボタンは実行する動作だけに使われる。行には押せることが分かる見た目があり、行の中の操作とイベントが分かれ、モバイル幅で行の高さが確保される。（検証方法：各画面の表示確認）（#7007 項目133）

## 非機能要件

- **NF-001**: フロントエンドアセット (HTML / CSS / JS / フォント) は `include_str!` でバイナリに同梱され、Axum 経由で配信される（原典 NFR-001）。
- **NF-002**: フォントは OFL (SIL Open Font License) ライセンスのみを採用する（原典 NFR-002）。
- **NF-003**: 既存の WebSocket protocol (FrontendEvent / BackendEvent) は変更しない。テーマ切替は局所状態で完結する（原典 NFR-003）。
- **NF-004**: 個別サーフェス SPEC (SPEC-2014/2015/2016/2017/2018/2019/2009/2006/2008/1936) を block しない（原典 NFR-004）。
- **NF-005**: Playwright によるビジュアルリグレッションを CI で実行する。surface × theme マトリクスをカバーする（原典 NFR-005）。
- **NF-006**: デザイントークン契約 (CSS Custom Properties の命名・グルーピング) は変更時に CHANGELOG に記載される（原典 NFR-006）。
- **NF-007**: Mission Control 体験 (Living Telemetry / Mission Briefing) のフレームレートは 60fps を維持する (低スペック環境では prefers-reduced-motion 経由で縮退)（原典 NFR-007）。
- **NF-008**: テーマ切替の反映は 200ms 以内に完了する (FOUC を避ける)（原典 NFR-008）。

## 依存仕様

- エージェント色分け（`agent-color-coding`、#2133）：FR-014 が保持する Agent 色トークンの semantic mapping の owner。
- ランタイムデーモン（`runtime-daemon`、#2077）：Operator 安心の制御/lifecycle の土台（`stop_all_runtimes`、`pane_send_input` 等の protocol）。
- Workspace / Start Work（#2359、未判定）：FR-046 の役割を引き継いだ Workspace overview の owner。Quiet Work UI の cross-link 先。
- リリースノートウィンドウ（`release-notes-window`、#2780）：Quiet Work UI の cross-link 先。
- エージェント管理（#1921、未転記）：Operator 安心の制御/lifecycle の関連仕様。front matter の depends_on には未転記のため入れず本文で言及する。

## 設計

### 2026-06-21 Phase 2 実装サマリ（FR-045 / FR-047 の出荷分）

- **FR-045**: 各エージェントの `dynamic_title_detail` を Fleet Minimap セルの tooltip（`title · detail`）と Window Switcher 行（`window-list-activity`）に surface する。既存 projection のデータを surface するだけで backend 変更なし。
- **FR-047**: Status Strip に MISSION セル（`done/total agents`）を追加。全エージェントが done に収束したら complete 状態（subtle positive tint、loud pulse なし）。`done` は telemetry `stopped`（プロセス終了）のみカウントする（長命 idle エージェントは done に数えない、ユーザー確認済み）。
- 検証：`node --test`（fleet-minimap cellTooltip、MISSION セル、Window Switcher activity 行）、playwright `anshin-phase2.spec.ts`、embedded_web english-only contract、browser-check による実機確認。

### Cross-reference: SPEC-1933 の Settings タブ構造（2026-05-07 コメント）

SPEC-1933 が GUI Settings にタブ構造を初めて導入する際、Settings タブの aria 属性・focus ring・active 表現は本仕様の Operator token に従う。NFR 注記として、SPEC-1933 NFR-004（設定 UI の文言は英語のみ）は維持され、唯一の例外として Language select の選択肢ラベル「日本語」の日本語表記を許容するかがレビュー事項として原典コメントに記録されている。

## 変更履歴

- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B16 として、項目133 を統合し、FR-056・AC-092 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B15 として、項目80・110・118・120 を統合し、FR-052〜FR-055・AC-088〜AC-091 を追記した。対応表は specs/MIGRATION.md を参照。
- v1（2026-12-04、#8148）：Issue #2356 から転記。基底仕様（FR-001〜032）に、Quiet Work UI Addendum、Text-First Addendum（FR-033〜038）、Operator 安心 Addendum（FR-039〜047）、Phase 2 記録（FR-046 drop、2026-06-21）、語彙整合 Follow-up（FR-048〜051、2026-06-25）を帰属つきで取り込んだ。本仕様は 2026-05-10 に完了宣言されている（PR #2604）。
- v2 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 8 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-042、AC-075〜AC-080、FR-010、FR-011、FR-025、FR-032、FR-046、FR-047。文面は変えていない。
