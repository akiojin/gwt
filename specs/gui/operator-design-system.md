---
id: operator-design-system
title: Operator Design System — デザイントークン・テーマ・Living Telemetry・Operator 安心
area: gui
version: 30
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

> 転記注記：出典は Issue #2356 のコメントに格納された SPEC 本体（`artifact:spec`、2026-05-06 版）。Issue 本文は索引であり、仕様本体はコメント側にある。原典は基底仕様（US-1〜7、FR-001〜FR-032、NFR-001〜NFR-008、SC-001〜SC-012）に、Quiet Work UI Addendum（規則散文、FR 番号なし）、Text-First Addendum（US-8、FR-033〜FR-038、SC-013〜SC-016）、2026-06-20 Addendum「Operator 安心」（US-9〜12、FR-039〜FR-047、散文の成功基準）、2026-06-21 Phase 2 記録、2026-06-25 Follow-up（FR-048〜FR-051）が同居する複合 artifact であり、各追補は節見出しに日付を明記して取り込んだ。受け入れ基準への対応づけ：US-1〜7 のシナリオ群を AC-001〜AC-040 へ、SC-001〜SC-012 を AC-041〜AC-052 へ、Quiet Work UI の成功基準 4 項目を AC-053〜AC-056 へ、US-8 のシナリオを AC-057〜AC-061 へ、SC-013〜SC-016 を AC-062〜AC-065 へ、US-9〜12 のシナリオを AC-066〜AC-074 へ、Operator 安心の成功基準 6 項目を AC-075〜AC-080 へ、Phase 2 の受け入れ 2 項目を AC-081〜AC-082 へ、2026-06-25 Follow-up のシナリオを AC-083〜AC-087 へ対応づけた。NFR-001〜NFR-008 は NF-001〜NF-008 へ対応づけた。FR は原典 ID を保持する。原典の tasks 節は転記対象外。本仕様は未判定の傘 SPEC #1784 の子であり、子仕様の転記が #1784 の判定材料になる。 追記（v2 r1、2026-12-09）: 原典（コメント 4385995267、2026-05-06 作成・2026-06-25 最終更新）と箇条単位で照合した。US-1〜7 のシナリオのうち、原典の Given／When の語句が落ちていた、または文の順序が入れ替わっていた 10 件（AC-001・AC-006・AC-016・AC-024・AC-025・AC-032〜AC-034・AC-038・AC-040）は、原典の Given／When／Then の形のまま書いた（ほかのシナリオは文につないだ形で、語句の欠落はない）。SC-009・SC-011・SC-012 の要旨だった AC-049・AC-051・AC-052 は原典の全文に差し替え、付記の「要旨」を外した。Quiet Work UI Addendum の規則 6 項目と First Wave の 10 項目（原典に ID なし）は FR-057〜FR-072 として原文で加え、振る舞いに原典の Edge Cases 13 項目と 2026-06-25 Follow-up の User-Facing Vocabulary 3 項目を原文で加えた。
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

原典の Edge Cases（13 項目、原文）：

- prefers-reduced-motion: reduce → Living Telemetry の pulse / ticking / Mission Briefing intro / Sidebar・Window controls の hover-reveal slide が静的表現 (instant snap) に縮退する。（Mission Briefing の部分は廃止済み：2026-12-25、FR-018）
- prefers-color-scheme の OS 設定が動的に変わる → 手動 override が無い場合のみ追従する (override がある場合は維持)。
- forced-colors: active (Windows High Contrast 等) → system colors にフォールバックし、Operator トークンを上書きする。terminal body Dark 固定 (FR-013) も system colors 優先に道を譲る。
- ブラウザ / WebView 200% ズーム → レイアウトが overflow せず、Status Strip / Sidebar Layers が縮退表示される。peek 帯の幅は ズーム後も pointer hit に十分な実寸を保つ。
- Wide Gamut display → トークンは sRGB で定義し、color() / display-p3 fallback を提供しない (将来検討)。
- xterm.js 内で実行されるアプリ (vim, less, tmux) → overall theme と独立に動作し、app theme switch で xterm palette を変更しないためフォアグラウンドアプリの再描画を壊さない。
- WebView 起動直後にテーマ設定が未読込 → flash of unstyled content (FOUC) を避けるため、initial render 時から正しいテーマで描画する (theme をブートストラップ HTML に inline)。
- agent 色トークン (SPEC-2133) を Light テーマで使う際、bone 背景上で contrast が不足する場合 → Light 用に lightness を下げた variant を定義する。
- tabbed window で `.surface-terminal` と他 surface (Board / Logs / File Tree など) を切替えた場合 → アクティブタブが terminal の時のみ body Dark 固定を適用し、他 surface タブに切替えると通常のテーマ色 (`--color-surface`) に戻す。
- `@media (hover: none)` (タッチデバイス・ペン優先環境) → Sidebar / Window controls の peek 帯は pointer tap で reveal、tap-away または focus-out で収納する。クリック型 chip と hotkey に依存しないため代替トリガを必ず確保する。
- Bottom Window controls の `+` へ移動する pointer path → Tile / Stack / Windows / Add window は一つの連続した hover 維持対象にまとめ、Palette / Zoom controls は常時表示のまま別位置に逃がす。peek 帯から Add window へ向かう途中で close timer が満了しないことを保証する。
- floating window の resize / drag 操作中 → resize 中は peek 帯の `pointer-events: none` で操作と衝突させない。SPEC-2008 の resize finalizer 完了後に peek 帯の pointer-events を復帰する。
- 旧バージョンから upgrade した既存ユーザー → 起動時に `localStorage["gwt:ui:sidebar-collapsed"]` と `localStorage["gwt:ui:window-controls"]` を `removeItem` で 1 回だけ migration し、新仕様の auto-hide 既定に統合する。Hotkey overlay の "Toggle sidebar / ⌘\" 行も削除する。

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

原典の User-Facing Vocabulary（3 項目、原文）：

- Status Strip agent cells are RUNNING / IDLE / WAITING / ERROR.
- Agent window status labels continue to use runtime terms such as Running, Idle, Waiting, Error, and Stopped.
- Internal notification flavors such as `needs_input` may remain for toast compatibility, but they are not Status Strip labels or agent telemetry data attributes.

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
- **FR-009**: Status Strip は秒単位で更新されるライブセクションクロック + active / idle / blocked カウンタ + ライブインジケータを表示する。（一部置き換え、2026-12-26 に明記：下の帯はモック v4 の「稼働指標の帯」とする、というオーナー確認（2026-12-13、裁定39）により、時計は置かない。数字とつながりの印は有効。後継は specs/gui/gui-full-refresh.md FR-009。削除せず明記して残す）
- **FR-010**: Command Palette を ⌘P で開く。プロジェクト切替・サーフェス起動・Agent 起動などのアクションを fuzzy 検索可能に提供する。（廃止済み：設計正本 #7007 項目 36,T-035,T-036 の決定「コマンドパレットの画面と導線（⌘K を含む）は作らず」により、この行のうち「コマンドパレット（⌘K/⌘P）」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-011**: Hotkey ⌘B / ⌘G / ⌘L / ⌘? がそれぞれ Board / Git / Logs / Hotkey Overlay にマップされる。（廃止済み：設計正本 #7007 項目 138,151 の決定「ホットキー参照カードは、いずれも作らない」により、この行のうち「ホットキー参照カード」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）（⌘B は廃止済み：掲示板の画面を外したため。2026-12-26）（⌘B、⌘G、⌘L、⌘? の割り当てと一覧は、2026-12-26 に FR-074〜FR-077 が置き換えた）
- **FR-012**: Branch Cleanup / Migration などの既存モーダルは Drawer pattern (slide-over) に置換される。（2026-12-26 に置き換え：引き出しは使わず、真ん中のシートにする。後継は gui-full-refresh の FR-014。削除せず明記して残す）
- **FR-013**: 通常テーマでは xterm.js の本文テーマ (foreground / background / ANSI palette) は Dark Operator palette に固定する。terminal window の chrome（タイトルバー・タブ strip・操作部・外枠 border）は overall theme に追従する。一方、terminal window の body 領域（`.surface-terminal .window-body` および `.terminal-root` の padding を含む xterm 周辺）は xterm の Dark Operator background と連続させるため、Light テーマでも Dark Operator background (`var(--color-canvas-dark)` 相当) に固定する。tabbed window で `.surface-terminal` 以外のサーフェスがアクティブな場合は、その body は通常のテーマ色 (`var(--color-surface)`) を保つ。forced-colors: active では system colors を優先する。
- **FR-014**: SPEC-2133 で確定した Agent 色トークンの semantic mapping は保持される。Dark/Light で chroma/lightness のみ再調整する。
- **FR-015**: 全コンポーネントは Dark / Light 両方で WCAG 2.1 AA contrast (normal 4.5:1, large 3:1) を満たす。
- **FR-016**: prefers-reduced-motion: reduce で Living Telemetry の pulse / ticking / 状態遷移アニメ / Mission Briefing intro が静的表現に縮退する。（Mission Briefing の部分は廃止済み：2026-12-25、FR-018）
- **FR-017**: forced-colors: active で system colors にフォールバックする。
- **FR-018**: Mission Briefing intro は起動セッションごとに 1 回だけ表示され、OPERATOR ONLINE 表示後 canvas に fade-in する。（廃止済み：2026-12-25、オーナー決定。始まりの画面は外した。起動したら、いつもの画面の枠を、読み込み中の表示のまま、すぐに出す：FR-073）
- **FR-019**: bracket ornament (⌜⌟) / scan-grid 背景 / 補助 grain overlay を Operator chrome の補助意匠として整備する。
- **FR-020**: Sidebar Layers (agents / git / hooks 等) の表示状態を切替・永続化できる。（廃止、2026-12-26 に明記：左の帯（Layers、Quick、Active Work）は無い。どの画面でも同じ左の案内を使う。後継は specs/gui/gui-full-refresh.md の FR-009・FR-011。削除せず明記して残す）
- **FR-021**: Sidebar (`op-sidebar`) は既定で auto-hide とし、画面左端の 4〜8px peek 帯への pointer hover / keyboard focus / pointer tap のいずれかで canvas の上に overlay として 240px 展開する (canvas は reflow しない)。Panel + peek 領域から pointer が離れて 200〜400ms 経過後に収納する。クリック型 `<<` / `>>` chip ボタンと `Cmd+\` hotkey、`localStorage["gwt:ui:sidebar-collapsed"]` の永続化機構は提供しない。Hotkey overlay の "Toggle sidebar / ⌘\" 行は削除する。（置き換え、2026-12-25 に明記：Sidebar を自動で隠し、端に触れて出す形は使わない。画面の移動は、全ページ共通の左の案内（オーナー決定 2026-12-25「この形で作る」）で行う。後継は specs/gui/gui-full-refresh.md FR-009。削除せず明記して残す）
- **FR-022**: Bottom Window controls (Tile / Stack / Windows / Add window) は既定で auto-hide とし、canvas 内 bottom-right の peek 帯への pointer hover / keyboard focus / pointer tap のいずれかで canvas の上に overlay として展開する。Tile / Stack / Windows / Add window は一つの連続した hover 維持対象として配置し、peek 帯から Add window へ移動する途中で Palette / Zoom controls や空白を横断する必要がないようにする。Panel + peek 領域から pointer が離れて 200〜400ms 経過後に収納する。クリック型 `vv` / `^^` chip ボタンと `localStorage["gwt:ui:window-controls"]` 永続化機構は提供しない。Palette と Zoom controls は対象外として元位置で常時表示する。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。Tile、Stack、Windows、Add window の操作が無い。削除せず明記して残す）
- **FR-023**: Sidebar は `Layers → Quick → Active Work` の順で表示し、伸縮する Active Work agent list が Quick 操作導線を画面外へ押し下げない。（廃止、2026-12-26 に明記：左の帯（Layers、Quick、Active Work）は無い。どの画面でも同じ左の案内を使う。後継は specs/gui/gui-full-refresh.md の FR-009・FR-011。削除せず明記して残す）
- **FR-024**: テーマ切替 UI は AUTO / DARK / LIGHT を並列表示する 3 択 segmented control とする。サイクル方式は採用しない。各ボタンは `aria-pressed` を排他的に持ち、現在の preference を視覚的に明示する。`role="group"` でラップし、左右矢印キーで focus 移動、Enter/Space で確定する。AUTO のボタンの副次インジケータ（暗い時は塗った丸、明るい時は輪）で effective theme を読み取れる。印は文字でなく CSS で描き、字体に形が無い環境でも同じに見えるようにする。
- **FR-025**: 全ペイント可能領域（Project Bar / Sidebar Layers / Quick / Active Work / Branches / Agent window chrome / Floating actions / Board / Dialog / Modal / Drawer / Toast / Hotkey overlay）は `var(--color-*)` トークン経由でのみ前景・背景を指定する。インラインや hex/rgb のハードコードは禁止し、harness の `REQUIRED_PAIRS` は当該コンポーネントが実際に使う前景・背景ペアを網羅する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ホットキー参照カードは、いずれも作らない」により、この行のうち「ホットキー参照カード」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-026**: Light テーマは WCAG text contrast だけでなく、surface stack (`canvas` / `surface` / `surface-elevated`)、通常/強調 border、active tint の視覚分離を token-level regression test で保証する。既存 token 名は維持し、値の調整で改善する。
- **FR-027**: Developer readability defaults として既存 Mona Sans / Hubot Sans / JetBrains Mono stack を維持しつつ、UI の最小 typography token は `--type-xs >= 0.75rem`、`--type-sm >= 0.875rem` とし、mono utility / counters / terminal の line-height は 1.4 以上（xterm は 1.25 以上）を既定にする。
- **FR-028**: xterm.js terminal runtime は `var(--font-mono)` stack、`fontSize >= 14`、`lineHeight >= 1.25` を既定にし、theme toggle による Dark Operator palette 固定契約 (FR-013) は維持する。
- **FR-029**: Hubot Sans condensed / display typography は見出し・chrome label 用途に限定し、開発作業で読む本文・説明・ID・path・log-like 情報は Mona Sans または JetBrains Mono の通常幅で描画する。
- **FR-030**: Sidebar Layer ボタン (`.op-layer`) などサイドバー操作の `<button>` 要素は UA default chrome（border / background / appearance）を解除し、状態表現は `.op-layer__indicator` の active 色変化、label 色、および token 駆動の focus ring のみで完結させる。WebView2 / Chromium / WebKit のいずれの runtime でも灰色 UA chrome が描画されないことを構造テストで固定する。（廃止、2026-12-26 に明記：左の帯（Layers、Quick、Active Work）は無い。どの画面でも同じ左の案内を使う。後継は specs/gui/gui-full-refresh.md の FR-009・FR-011。削除せず明記して残す）
- **FR-031**: Sidebar / Window controls の hover-reveal は state machine `idle → opening → open → closing → idle` で表現される。`opening` への遷移は pointer hover / keyboard focus / pointer tap に対して open delay = 0ms、`closing` への遷移は panel + peek 領域からの pointer 離脱・focus-out 後 close delay 200〜400ms で起動する。Window controls では peek 帯と Tile / Stack / Windows / Add window の連続 control group のいずれかへ pointerenter / focusin した時点で close timer をキャンセルする。`prefers-reduced-motion: reduce` 環境では slide-in / slide-out アニメは instant snap (transition: none) に縮退する。（廃止、2026-12-26 に明記：左の帯（Layers、Quick、Active Work）は無い。どの画面でも同じ左の案内を使う。後継は specs/gui/gui-full-refresh.md の FR-009・FR-011。削除せず明記して残す）
- **FR-032**: 起動時に旧仕様の永続化キー `localStorage["gwt:ui:sidebar-collapsed"]` と `localStorage["gwt:ui:window-controls"]` を 1 回だけ `removeItem` で migration し、新仕様の auto-hide 既定に統合する。Hotkey overlay の "Toggle sidebar / ⌘\" 行と `wireGlobalHotkeys` の `Cmd+\` 登録、`<<` / `>>` / `vv` / `^^` chip ボタン (`op-sidebar-edge-toggle` / `op-window-controls-edge-toggle`) は廃止する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ホットキー参照カードは、いずれも作らない」により、この行のうち「ホットキー参照カード」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### Text-First Addendum

- **FR-033**: Text-bearing app surfaces must use opaque backgrounds. `backdrop-filter`, transparent backgrounds, or `color-mix(... transparent)` are not allowed on readable window bodies, terminal roots, message containers, metadata rows, code/pre blocks, release notes, workspace details, board/log rows, modals, drawers, or toasts.
- **FR-034**: Canvas floating windows must share a single opaque window grammar: solid outer shell, solid titlebar, solid body, stable border, consistent role badge/status chip density, and consistent tab strip separation.（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。キャンバスに浮く窓が無い。削除せず明記して残す）
- **FR-035**: Terminal and agent transcript surfaces must keep `.window-body`, `.terminal-root`, xterm root, viewport, screen, helper textarea, and overlay surfaces visually continuous with the Dark Operator terminal body in both themes.
- **FR-036**: Shared text content primitives must exist for message/content blocks, metadata rows, code/pre blocks, state rows, and scroll panes. They must use body or mono typography only; display/condensed typography is reserved for chrome labels and compact headings.
- **FR-037**: Loading, empty, error, blocked, running, selected, and action states must use one shared visual grammar based on tokens, not one-off translucent chips or decorative glows.
- **FR-038**: App-wide text-first guardrail tests must cover the Project Bar, Sidebar, Status Strip, Canvas windows, terminal windows, Board, Logs, Knowledge/Index, File Tree, Branches, Profile, Console, Release Notes, Launch Wizard, modals, drawers, and toasts at the contract level.

### 2026-06-20 Addendum: Operator 安心

- **FR-039**: `WaitingInput` を独立 telemetry 状態 `needs_input`（専用色＋pulse）として surface する。`window-runtime-state.js::mapAgentTelemetryState` の `waiting`→`idle` 潰しをやめる。status strip に WAITING セルを追加（`recomputeOperatorTelemetry`）、Fleet Minimap セルを loud pulse。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。Fleet Minimap のセルは当てはまらない。入力待ちを idle と分けて示すことは有効。削除せず明記して残す）（2026-12-26 補足：下の帯の数字は、色と印で分け、点滅させない。動くのは、動いている物の印だけ。specs/gui/gui-full-refresh.md FR-009）
- **FR-040**: in-app attention トーストを needs_input/blocked/error/done で（在席中でも）出し、click で当該エージェントへ frame 移動。既存 desktop 通知ロジック（離席＋5 分）は維持。
- **FR-041**: `stop_window`（新 protocol）— PTY を kill するが window/出力を保持。停止後は `stopped` 状態、再実行可能。window chrome に close（×）とは別の停止コントロールを追加。（読み替え、2026-12-26 に明記：窓の枠の操作は無い。止める、文を送る、もう一度始めるは、タスクの会話の画面で行う。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **FR-042**: 到達可能な「全停止」（command rail / palette / status strip）を確認付きで提供し `stop_all_runtimes` に接続。（廃止済み：設計正本 #7007 項目 259(2),179(5) の決定「全エージェント停止は廃止する」により、この行のうち「全エージェント停止 / Stop All」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-043**: `pane_send_input` を UI 配線し、focused/選択エージェントへ 1 行注入できる送信 affordance。（読み替え、2026-12-26 に明記：窓の枠の操作は無い。止める、文を送る、もう一度始めるは、タスクの会話の画面で行う。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **FR-044**: error/stopped エージェントを同 preset/config で relaunch する「再実行」を window から提供（出力保持オプション）。（読み替え、2026-12-26 に明記：窓の枠の操作は無い。止める、文を送る、もう一度始めるは、タスクの会話の画面で行う。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **FR-045**: 各 agent window の last activity（最終出力行/直近アクション）を軽量に projection し、Fleet Minimap tooltip / switcher 行 /（任意で）status strip に `dynamic_title`＋最終行を surface。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。Fleet Minimap の tooltip と window switcher の行は当てはまらない。端末を開かずに担当の最後の活動が分かることは有効。削除せず明記して残す）
- **FR-046**: Agent Kanban のレーンを状態駆動にする（`data-agent-state`→レーン自動移動、手動 drag は override）。needs_input/blocked は注意レーンへ自動。※ 2026-06-21 Phase 2 で drop（差異注記参照）。（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-047**: mission 収束インジケータ（done/total・in-flight 時間）を status strip か Kanban ヘッダに表示。（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### 2026-06-25 Follow-up: Agent Status Vocabulary Alignment

- **FR-048**: `mapAgentTelemetryState` emits `running`, `idle`, `waiting`, `error`, or `done` for agent telemetry. Runtime `starting` aggregates into `running`; `stopped` and legacy `exited` aggregate into `done`.
- **FR-049**: Status Strip displays `RUNNING`, `IDLE`, `WAITING`, and `ERROR` cells with matching IDs / CSS modifiers (`op-strip-running`, `op-strip-idle`, `op-strip-waiting`, `op-strip-error`).
- **FR-050**: Status Strip `ERROR` counts only live window runtime `error` telemetry. Workspace-level `active_work_projection.blocked_agents` or `status_category=blocked` must not be projected into the `ERROR` cell.
- **FR-051**: Fleet Minimap and agent window telemetry data attributes use the same aligned keys: `running`, `idle`, `waiting`, `error`, and `done`.（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。Fleet Minimap と agent window の属性は当てはまらない。状態の呼び名をそろえることは有効。ただし `done` は specs/core/agent-interruption-lifecycle.md FR-014 により使わない。削除せず明記して残す）

### #7007 設計項目からの統合（2026-12-05、バッチ B15）

\#7007 の UI 原則とデザイントークンの項目（80・110・118・120）を統合する。項目118は #7007 のデザインパスで確定した刷新後 GUI のトークン値の記録であり、本仕様の既存トークン体系（FR-001〜FR-051）と並べて保持する。

- **FR-052**: 選べない操作は隠さず、無効な状態で置き、理由を添える（「無いように見える機能」と「押せるのに意味がないボタン」のどちらにも利用者が迷わないための出し分け）。アカウント追加ウィザードのステップ1（種類を選ぶ）にも適用する：選択できるのは既にインストール済みのツールだけとし、インストールされていないツールのボタンは表示したまま無効にし、未インストールであることが分かる表示（ボタンの文言への明示と、ツール管理への案内）にする（#7007 項目80。項目78のセット型の削除ボタンへの指定を一般化したもの）
- **FR-053**: 画面に常時表示する文は、項目ラベル・状態の表示・操作に必要な最小限の短い補足だけにする。どうしても要る補足はホバー（ツールチップ）で出す。設計の意図・根拠は画面の中に置かず、設計正本側に置く（#7007 項目110。設定画面では「意味が読めること」を優先する例外を specs/core/settings-and-profiles.md の FR-012（項目122）が持つ）
- **FR-054**: 色・文字・余白・角丸のトークンは、モック v4（`docs/design/issue-7007/mock-full-refresh-v4.html`）の配色を正とする。ダークは背景 #0d0e10／面 #141518／浮いた面 #1b1c20／文字 #ededef／アクセント #5e9bff、ライトは面 #ffffff／文字 #18181b／主要ボタン #1f6feb とする。画面の地は、置く場所で 4 つに分ける：本文（`--color-canvas`）、左の案内・スマホの下のタブ・下の帯（`--color-rail`）、カードとボタン（`--color-surface`）、浮く物＝シート・メニュー・知らせ（`--color-raised`）。暗い方は、本文と左が同じ濃さで、カードだけが浮く。明るい方は、左が本文より少し濃く、カードと浮く物が白（2026-12-26 追記）。モックの値が WCAG AA（文字 4.5:1）や面どうしの見分けの下限に届かないときは、届くまで濃淡だけを変える。操作・選択の色（アクセント＝青、`--color-accent`）と状態の色を分ける。状態色はセマンティックトークンで管理する（動作中・完了＝緑／人の対応が要る＝琥珀／エラー＝赤／情報＝青。バッジ・重要度・自律駆動の状態表示はこの語彙に寄せる）。タイポグラフィは固定スケール（12／13／14／16／20px、本文は 13〜14px、見出しの太さは 600、12px 未満は使わない）へ正規化する（画面見出し・文書側の見出し・表示用の大きな数字は対象外）。余白（4／8／12／16px）と角丸もトークン化する。角丸は、札 4px、入力欄 8px、小さい枠 10px、カードと浮く物 16px、ボタンと絞り込みとスイッチはピル（`--radius-control`）とする。カードは細い線と薄い影（`--shadow-card`）で地から浮かせ、forced-colors では影を付けず線だけにする（2026-12-30、オーナーが示した見本に合わせた。それまでの角丸は 4／6／8／10px）。操作の状態（ホバー／フォーカスリング／入力欄のフォーカス枠）を全画面に持つ（#7007 項目118）（一部置き換え、v28：色の値、操作の色、角丸、影は FR-097 の決まりにする。画面の地の分け方、状態色の語彙、文字の段、余白、操作の状態は、この行のまま）
- **FR-055**: ボタンのアイコン化は全面化しない。アイコンにするのは、頻繁に使う操作で意味が一目で分かる慣習的なもの（戻る／検索／追加／出力を見る／並び替えの上へ・下へ等）に限り、アイコンには必ずツールチップ（title）と aria-label を付け、トースト等の文言は aria-label から取る。テキストのままにするのは、判断が要る操作・頻度の低い操作・間違えると影響が大きい操作（割り当て直し／停止／削除／再開／候補を編集等）と、主要な実行ボタン（送信／始める等）とする（#7007 項目120。項目120の例に挙げられていた「保存」は項目196の自動保存統一で置き換えられ、保存ボタン自体を置かない）

### #7007 設計項目からの統合（2026-12-05、バッチ B16）

\#7007 の UI 原則の項目（133）を統合する。項目133は項目126（一覧は行クリックで詳細を開く作法。specs/gui/operator-ui-refinement.md の FR-019）と対をなす。

- **FR-056**: ボタンは「何かを実行する動作」（始める・止める・承認する・送信する等）にだけ使う。画面移動（開く・見る・〜へ）はボタンにせず、行クリック／テキストリンク／シェブロンで表す。行クリックの前提として、押せることが分かる見た目（ホバーでの変化やシェブロン）を付け、行の中の操作とはイベントを分ける。モバイル幅（約390px）では行全体が大きなタップ対象になるよう、行の高さ（タップ対象の大きさ）を確保する（#7007 項目133）

### Quiet Work UI Addendum の規則（原典は FR 番号なし。転記時に付番）

原典の Quiet Work UI Addendum（Workspace / Release Notes First Wave）の規則 6 項目と、Workspace First Wave・Release Notes First Wave の各 5 項目を、原典の文面（英語）のまま書き出した。

- **FR-057**: Work surfaces use body typography for content. Condensed / display typography is reserved for short chrome labels and compact section headings, never for long summaries, paths, IDs, logs, release notes, or coordination text.（原典 Quiet Work UI Rules 1。元は ID なし、転記時に付番）
- **FR-058**: Work surfaces must be dense but calm: no decorative glow, scan-grid emphasis, oversized cards, stacked card-in-card layouts, or excessive chip rows for primary reading flows.（原典 Quiet Work UI Rules 2。元は ID なし、転記時に付番）
- **FR-059**: Every split layout must have one explicit scroll owner per pane and must use stable min-width / min-height constraints so long text cannot expand or overlap surrounding controls.（原典 Quiet Work UI Rules 3。元は ID なし、転記時に付番）
- **FR-060**: Branch, worktree, PR, version, and runtime identifiers are secondary metadata unless they are the current task's primary decision point.（原典 Quiet Work UI Rules 4。元は ID なし、転記時に付番）
- **FR-061**: App-global UI must not be incorrectly modeled as project workspace state. gwt Release Notes are generated from the bundled gwt CHANGELOG and must remain available without an opened project.（原典 Quiet Work UI Rules 5。元は ID なし、転記時に付番）
- **FR-062**: New or changed UI surfaces must add contract tests for structure, typography guardrails, scroll ownership, and Dark / Light contrast. User-visible work-surface changes must also have Playwright or equivalent live screenshot evidence.（原典 Quiet Work UI Rules 6。元は ID なし、転記時に付番）
- **FR-063**: Workspace Overview switches from a Kanban board to a List + Detail model.（原典 Workspace First Wave 1。元は ID なし、転記時に付番）（廃止、2026-12-26 に明記：Workspace Overview の画面は無い。動いているものはタスクの一覧で見る。後継は specs/gui/issue-window-sole-work-surface.md の FR-046。削除せず明記して残す）
- **FR-064**: The list pane groups active workspace items and unassigned agents into compact rows with status, title, and secondary metadata.（原典 Workspace First Wave 2。元は ID なし、転記時に付番）（廃止、2026-12-26 に明記：Workspace Overview の画面は無い。動いているものはタスクの一覧で見る。後継は specs/gui/issue-window-sole-work-surface.md の FR-046。削除せず明記して残す）
- **FR-065**: The detail pane shows the selected workspace with structured sections for summary, agents, lifecycle, branch/worktree/PR, and latest coordination signals.（原典 Workspace First Wave 3。元は ID なし、転記時に付番）（廃止、2026-12-26 に明記：Workspace Overview の画面は無い。動いているものはタスクの一覧で見る。後継は specs/gui/issue-window-sole-work-surface.md の FR-046。削除せず明記して残す）
- **FR-066**: Long text is rendered as readable body content, not preformatted dumps.（原典 Workspace First Wave 4。元は ID なし、転記時に付番）（廃止、2026-12-26 に明記：Workspace Overview の画面は無い。動いているものはタスクの一覧で見る。後継は specs/gui/issue-window-sole-work-surface.md の FR-046。削除せず明記して残す）
- **FR-067**: Existing Workspace payload and WebSocket contracts remain unchanged.（原典 Workspace First Wave 5。元は ID なし、転記時に付番）（廃止、2026-12-26 に明記：Workspace Overview の画面は無い。動いているものはタスクの一覧で見る。後継は specs/gui/issue-window-sole-work-surface.md の FR-046。削除せず明記して残す）
- **FR-068**: Release Notes remains an app-global surface backed by bundled gwt `CHANGELOG.md` entries.（原典 Release Notes First Wave 1。元は ID なし、転記時に付番）
- **FR-069**: It must open from the app version label and update CTA even when no project tab is open.（原典 Release Notes First Wave 2。元は ID なし、転記時に付番）
- **FR-070**: It must use a reusable global floating-window chrome pattern with titlebar, close affordance, keyboard dismissal, focus handling, viewport-safe bounds, and shared typography / color tokens.（原典 Release Notes First Wave 3。元は ID なし、転記時に付番）
- **FR-071**: It must not become a project workspace preset or require `active_tab_id`.（原典 Release Notes First Wave 4。元は ID なし、転記時に付番）
- **FR-072**: Existing `open_release_notes` / `release_notes_payload` / `release_notes_error` protocol remains unchanged.（原典 Release Notes First Wave 5。元は ID なし、転記時に付番）
- **FR-073**: 起動の時に、画面をおおう始まりの画面を出さない。いつもの画面の枠を、読み込み中の表示（帯の「Warming up」、画面の「Opening Issues…」など）のまま、すぐに出す。（2026-12-25、オーナー決定。FR-018 を置き換える）
- **FR-074**: どの画面でも同じ組み合わせを、1つの表で決める。Mac は `⌘`、Windows と Linux は `Ctrl` を使う。画面へ行くもの：`1` ホーム、`2` Needs you、`3` タスク、`4` 並べた端末、`K` 検索、`,` 設定、`L` ログ。操作：`B` 案内の並びを隠す・出す、`G` ホームを開いて PM への入力欄に入る、`O` プロジェクトを開く（project-tab-management FR-025）、`⇧→` と `⇧←` 次と前の動いている担当、`/` 組み合わせの一覧。`⌘?` でも一覧が開く。プロジェクトを開いていないページで使えない組み合わせは、一覧にも出さない。（2026-12-26、全体のモック「キーボードの操作」。設計正本 #7007 項目 151 の「作らない」は、後から承認されたこのモックが置き換えた）
- **FR-075**: 組み合わせは、書いている人の邪魔をしない。文字の変換の途中のキーは受け取らない。`⌘` の組み合わせは入力欄と端末の中でも働く。`Ctrl` の組み合わせは、端末の中では端末に渡し、Mac の入力欄では文字の編集に使う。`O` だけは、どの入力欄の中でも働かない。確認の窓などのダイアログが開いている間は、後ろの画面を動かさない。押し続けても1回だけ働く。
- **FR-076**: 一覧は、組み合わせと行き先を2つの組（Screens、Actions）で並べ、その端末のキーの名前で書く。3つ目の組（Writing a message）に、言葉を送るキーと改行のキーを、その端末での働きで書く（pm-conversation-home FR-056）。一覧が開いている間に押した組み合わせは、一覧を閉じてから働く。`Escape` を押すか、外側か、右上の × を押すと閉じ、キーボードの位置は元に戻る。設定の General からも同じ一覧を開ける。
- **FR-077**: 案内の並びを隠すと、画面の領域が全幅になり、左上に、戻すためのボタン（`Show navigation`）が出る。隠したかどうかは、そのブラウザのタブの間だけ覚える。幅の狭い画面の、開いて閉じる案内は変えない。
- **FR-078**: シート（確認の窓や、入力の窓）は、どれも同じ形にする：幅は 720px まで、上に題（14px・600）と閉じるボタン（`Close`）、その下に線。中身が長い時も、題と閉じるボタンは上に残る。後ろの幕の濃さは1つにする。幅 860px 以下では、下の端から全幅で出て、高さは画面の88%まで。閉じるボタンは Escape と同じ働きをし、開いた時の焦点は受けない。取り消せない段のシートには、閉じるボタンを出さない。起動のウィザードと、右から出る引き出しは対象の外。
- **FR-079**: ボタンは、どの画面でも同じ大きさにする：高さ 30px、文字は `--type-caption`・500、角は `--radius-control`。小さいボタンは高さ 26px、文字は `--type-xs`。幅 600px 以下では、高さをそれぞれ 40px、34px 以上にする。44px 以上と決めてある所は、その決まりのまま。
- **FR-080**: 止める、消すなどの確認で、最後に押すボタンは、赤（`--color-state-blocked`）で塗る。そこへ進むだけの小さいボタンは、薄い赤のまま。
- **FR-081**: どのページでも、最初の Tab は `Skip to the page` に着く。ふだんは見えず、焦点がある間だけ見出しの上に出る。押すと、見出しと案内の並びを飛ばして本文（`main`）へ焦点が移る。本文は1つだけで、読み上げる名前は今の画面の名前にする。
- **FR-082**: 画面が替わって、押した物が無くなった時は、新しい画面の本文が焦点を受ける。ほかに焦点を持つ物が残っていれば動かさない。窓を閉じた時は開いた物へ戻し、それが無いか使えない時も、焦点をページの先頭へは戻さない。
- **FR-083**: メニュー（`role="menu"`）は、開くと最初の項目に焦点が入る。上下の矢印で項目を回り、`Home` と `End` で端へ行く。`Escape` は閉じて、開いたボタンへ戻る。`Tab` は閉じて、そのボタンの次へ進む。
- **FR-084**: 見えない物、覆われている物に Tab は止まらない。覆われた画面は `inert` に、閉じている一覧は `visibility: hidden` にする。
- **FR-085**: 文字の大きさは `rem` の段だけで決め、px で書かない。文字を入れるボタンと帯は、高さを px で固定せず、2行になっても大きい文字でも、文字を枠の中に収める。
- **FR-086**: 窓の中身は縮めない。低い画面では窓が縦に動き、終わりのボタンが入力欄に重ならない。メニューと答えの選び方は、幅 320px から画面の中に収まる。右下の知らせのカードは、文字を書く欄と送るボタンのある画面では、その上に出る。スマホの幅で、同じ印に付く件数と失敗の印は、左右に分ける。
- **FR-087**: 入力欄の見本の文字は `--color-text-muted` にする。使わない設定にした行も、不透明度で薄くせず `--color-text-disabled` にして、本文と同じ 4.5:1 を保つ。
- **FR-088**: 本文の字は、`--type-base`（パソコンは 13px、幅 860px 以下は 14px）、行の間は `--leading-body`（1.5）にする。会話の言葉と、読み物の本文は 14px・1.7〜1.8 のまま。画面の題は 16px・600。文字の濃さは3つ：本文（`--color-text`）、添える言葉（`--color-text-muted`）、時刻・件数・説明の行などの控えめな言葉（`--color-text-faint`）。どれも、置く地の上で AA を満たす。文字を入れる欄の地は、どの画面でも `--color-field` にする。形を決めていない `b`・見出しは 600、`small` は 12px、`code` は等幅でまわりと同じ大きさ、`a` は `--color-link` にする。モック（`docs/design/issue-7007`）と同じ値で、AA に届かない所だけ、届くまで濃くする。
- **FR-089**: 動きは、状態が変わった事を伝える時だけ使う。1回の動きは 400ms 以内で終わり、くり返さない（動いているタスクの印と、読み込み中の印だけは、その間動く）。何も変わらない画面では、動きのための計算も描き直しもしない。動きを減らす設定の人と、隠れているページには、動かさずに新しい状態だけを出す。仕事の進みで変わる物（数字、行の順、印の形）は、前の変化から 10 秒以上静かだった時だけ動く。その変化と同じ時（0.3 秒以内）に変わった物は一緒に動き、その後に続く変化は、動かさずにすぐ替える。人が選んだ事への動き（FR-092）と、並びの中で人が押した事の結果（FR-091）は、いつでも動く。すりガラス、ぼかし、動き続ける背景、文字を1つずつ出す見出しは使わない（FR-033、FR-058）。
- **FR-090**: 件数、使用量の割合、終わったタスクの数が変わった時は、変わった桁だけが回って替わる（増えたら上へ、減ったら下へ）。桁の数が変わった時は、数字全体が替わる。読める文字は、最初の瞬間から新しい値である。ほかのタブを見ている間に変わった数字は、戻った時に回さず、新しい値で出す。テーマの進み具合は、数字の横のゲージ（FR-099）で示し、替わる時は動かさない。
- **FR-091**: 仕事の進みでタスクの順が変わった時は、行が前の場所から新しい場所へ滑り、新しい行は薄く現れる。上がる行は、ほかの行の上を通る。印の形が替わった時は、その印だけが1度ふくらむ。人が絞り込みや検索で別の行を求めた時は、滑らせずに出す。Needs you の質問に答えた時、通知を消した時、ルールを足した、変えた、外した時も、下にある物がその場所へ滑る。押してから 2 秒以内に届いた結果を、押した事の結果とみなし、1 回押すと 1 回だけ動く。
- **FR-092**: 幾つかから1つを選ぶ並び（プロジェクトの画面のタブ、タスクの絞り込み、テーマの切り替え、設定の画面のタブと選択、通知の種類、タスクの Conversation と Terminal、仕様の分野、ログの種類、担当の履歴、プロジェクトの開き方、不具合の報告）では、選んだ印が前の場所から滑る。見た目は、下線、丸い枠の中のつまみ、丸い札の 3 つだけにする。つまみは、暗い画面でも、枠の中の色より明るい。スイッチは 36×20px とし、つまみは押している間だけ伸び、決まった側へ少し行き過ぎて止まる。押せる物は、押している間だけわずかに縮む。返事を待つ間のスイッチの見せ方は変えない。コピーのボタンは、コピーできた時にチェックが描かれ、2 秒で元に戻る。設定とスマホの接続では、できなかった時の文を、次に押すまで残す。
- **FR-093**: 行を押すと下に中身が開く所（折りたたみ）の印は、どの画面でも同じ細い矢印にし、開くと右向きから下向きへ回る。`+` と `−`、`▸` は使わない。Tools and accounts の画面は、その画面の作り直しの時に合わせる。
- **FR-094**: 質問に答えた時、またはルールを外した時に並びが詰まっても、続けた 2 度目の押しは、同じ場所に来た別の質問やルールを押した事にしない。並びが変わってから 0.5 秒の間、前に押した場所（24px 以内）で別の物を押した時は、何もしない。対象は、Needs you、PM との会話、タスクの会話の質問、ルールの一覧。動きを減らす設定でも同じにする。別の場所を押した時と、キーボードの操作は待たせない。質問、ルール、通知の滑っている行は、止まるまで押せず、続けて押しても止まるのは遅れない。
- **FR-095**: 並びの中を押し始めてから離すまで、押した物は動かない。その間に届いた新しい順は、離した後に出し、いつもの決まり（FR-089、FR-091）で滑らせる。滑っている行を押した時は、その場で止まり、離すと続きから滑る。押した物には、滑っている間でも届く（質問、ルール、通知は FR-094）。押した事の結果は、待たせずにその場で出す。離した事が分からない時も、3 秒で新しい順を出す。
- **FR-096**: 塗ったボタンは、押せる時と押せない時の色を、間の色を通さずに替える（文字と地の色が途中で近づき、読めなくなるため）。タスクの画面で押した塗りのボタンは、送っている間も塗ったまま、していることを文字で出す（`Putting it back…`、`Adding…`、`Telling the PM…`）。その間は押せない。
- **FR-097**（建設現場の見た目）: 画面は、1 ドット＝2px の升で描いた建設現場に見えるようにする。角は丸めず、枠は 2px の線で、四隅の 1 ドットを欠く。ぼかしは使わない。色は、現場の絵（木、れんが、真ちゅう、石、屋根の青緑、窓の明かり、夜の紺）から取る。暗いテーマは夜で、地が夜の紺、カードが暗い木。明るいテーマは昼で、地が淡い石、カードが紙。押せる物、リンク、選んだ事、人の言葉は、屋根の青緑（`--color-accent`、`--color-link`、`--color-button-bg`、`--px-mine`）にする。画面の骨組みは、見出しの下の梁、案内の横の柱、下の帯の上の梁。スマートフォンのページが自分で描く見出しと下のタブも、どのタブにいても同じ骨組みにし、PC から届く画面との間で、色と枠が変わって見えないようにする。スマートフォンの見出しでは、PC の名前、Project の名前、端末を選ぶ欄が互いの場所を奪わず、1 行に並ばない幅では、選ぶ欄を次の行に置く。画面でいちばん大事な箱（様子を見せる帯）だけを、四隅にくぎのある木の枠にする。ボタンは上の縁が明るい板、テーマの見出しも板にする。飾りは骨組みとこの箱だけに置き、一覧の行やカードの中には足さない。本文の字は、今までの読みやすい字のままにする（ドットの字は、数字と gwt の名前だけ）。色は `tokens.css` の 2 つのテーマの値だけで決め、`--px-*` は物の名前（`--px-timber`、`--px-brick`、`--px-tape` など）で置く。枠とゲージは CSS だけで描き、画像を使わない。
- **FR-098**（黄色と黒のテープ）: 黄色と黒のテープ（`--px-tape`）と、状態の黄色（`--color-state-needs-input`）は、人の番である事だけに使う。答えを待つ質問は、新しい方の 1 件だけの上にテープを張る。人を待つ件数の札も同じ黄色にする。今いる所は、現場の旗（`--px-flag`）で示し、黄色を使わない。スマートフォンの下のタブも同じで、旗は地の色と 3:1 以上の差を付ける。答えは 1 つを 1 枚の板にして並べる。色だけでは伝えず、「Needs you」などの言葉と、印の形を必ず添える。印の形は、動いている＝金づち、人を待つ＝「!」の看板、エラー＝打ち付けた板、止まった＝柵、順番待ち＝積んだ木材、キューの外＝空き地、確かめている＝虫めがね、終わった＝家。
- **FR-099**（ゲージ）: 数の分かる物（席、テーマのタスク、使用量）は、れんがの並びで見せる。12 までは 1 つを 1 個にする。それより多い時と割合は 10 個にまとめ、最後の 1 個は、全部終わった時か 100% の時だけ積む。ゲージの横には、必ず数字か言葉を置く。使用量は 80% から赤にする。れんがは、替わる時に動かさない。
- **FR-100**（ドットの動き）: 動いているタスクの金づちは、上と、1/4 回した所の 2 つの間を、段で行き来する。見えない所、隠れた窓、動きを減らす設定では止まる。ボタンは 1 ドット浮いて見え、押している間は 1 ドット下がる。
- **FR-101**（ボタンと画面の印）: 画面、ボタン、通知の印も、線画ではなく、縦横 8 ドットの絵で描く。表は 1 か所（`Pixel.jsx`）に置き、各画面は名前で呼ぶ。いくつも選べる四角は角のある箱と印で、1 つだけ選ぶ丸は、ドットの段で丸めた輪と点で描き、選ぶ前でも見分けがつくようにする。スマホのカメラが読む符号だけは別とする。

## 受け入れ基準

原典 US-1〜US-7 の受け入れシナリオ群（US-1: 2 件、US-2: 4 件、US-3: 10 件、US-4: 14 件、US-5: 4 件、US-6: 3 件、US-7: 3 件）を、原典（Issue #2356 のコメント 4385995267）から書き出した（AC-001〜AC-040）。

- **AC-001**: Given Dark テーマで起動, when gwt を立ち上げる, then Mission Briefing intro が表示され、OPERATOR ONLINE 表示後 canvas に fade-in 着地する（原典 US-1 シナリオ 1）。（廃止済み：2026-12-25、オーナー決定。始まりの画面は外した。起動したら、いつもの画面の枠を、読み込み中の表示のまま、すぐに出す：FR-073）
- **AC-002**: prefers-reduced-motion: reduce の環境で起動すると、intro は静止 splash に縮退する（原典 US-1 シナリオ 2）。（廃止済み：2026-12-25、オーナー決定。始まりの画面は外した。起動したら、いつもの画面の枠を、読み込み中の表示のまま、すぐに出す：FR-073）
- **AC-003**: agent ウィンドウが open の状態で agent 状態が in-progress に遷移すると、window が agent 色 (SPEC-2133) の pulse rim を獲得する（原典 US-2 シナリオ 1）。
- **AC-004**: gwt の起動中に Status Strip を観察すると、ライブセクションクロックが秒単位で更新され、active / idle / blocked カウンタが状態変化に同期する（原典 US-2 シナリオ 2）。（一部置き換え、2026-12-26 に明記：時計は置かない。FR-009 の注記のとおり。削除せず明記して残す）
- **AC-005**: prefers-reduced-motion: reduce の環境で Living Telemetry が描画されると、pulse / ticking は静的表現 (color tint + 数値表示) に縮退する（原典 US-2 シナリオ 3）。
- **AC-006**: Given window が idle に遷移, when 表示を観察する, then pulse rim が消失し dim 表現に置換される（原典 US-2 シナリオ 4）。
- **AC-007**: 初回起動でテーマ設定が未保存のとき、prefers-color-scheme に従って初期テーマが決定される（原典 US-3 シナリオ 1）。
- **AC-008**: ユーザーが手動でテーマを切り替えた後に gwt を再起動すると、前回の手動選択が維持される（原典 US-3 シナリオ 2）。
- **AC-009**: 全コンポーネント (Project Bar / Status Strip / Sidebar Layers / 各サーフェス / モーダル / Drawer / Command Palette / Hotkey Overlay) は、Dark / Light どちらで描画しても WCAG 2.1 AA contrast を満たす（原典 US-3 シナリオ 3）。
- **AC-010**: forced-colors: active 環境で描画すると、system colors にフォールバックし可読性を維持する（原典 US-3 シナリオ 4）。
- **AC-011**: xterm.js terminal pane で overall theme を切り替えても、xterm の foreground/background/ANSI palette は Dark Operator のまま維持され、terminal window のタイトルバー・タブ strip・操作部のみが overall theme に追従する。terminal window の body 領域（`.window-body` と `.terminal-root` padding）は xterm と連続させるため両テーマで Dark Operator background に固定する（原典 US-3 シナリオ 5）。
- **AC-012**: Project Bar のテーマ切替 UI を表示すると、AUTO / DARK / LIGHT の 3 ボタンが並列表示され、現在の preference に対応するボタンだけが `aria-pressed="true"` でアクティブ状態を示す（原典 US-3 シナリオ 6）。
- **AC-013**: Project Bar のテーマ切替 UI で AUTO 以外を選択中に、任意の操作経路（クリック / 矢印キー + Enter）で AUTO ボタンを押すと、preference が AUTO に戻り、ローカルストレージから手動 override が削除される（原典 US-3 シナリオ 7）。
- **AC-014**: Light テーマで Project Bar / Sidebar / floating windows / dialogs を描画し、canvas / surface / surface-elevated / border / active tint が隣接するとき、白背景同士が平板に溶けず、surface 階層・chrome 境界・active/hover 状態が unit test で固定された視覚分離を満たす（原典 US-3 シナリオ 8）。
- **AC-015**: Light テーマで `.surface-terminal` ウィンドウを描画し、xterm を内包する `.window-body` 領域を観察すると、`--color-canvas` 由来の light background は出ず、xterm の Dark Operator background と連続する Dark 背景として描画され、xterm の周辺に light gray の「外枠」が見えない（原典 US-3 シナリオ 9）。
- **AC-016**: Given tabbed window で `.surface-terminal` 以外のサーフェス（Board / Logs / File Tree など）が選択されている, when そのサーフェスを描画する, then `.window-body` は通常のテーマ色（`--color-surface`）を保ち、terminal 専用の Dark 固定挙動は適用されない（原典 US-3 シナリオ 10）。
- **AC-017**: gwt の起動中に ⌘P を押すと、プロジェクト切替 Command Palette が overlay として開く（原典 US-4 シナリオ 1）。（廃止済み、2026-12-25 に明記：コマンドパレットの画面と導線（⌘K を含む）は作らない（#7007 項目36）。削除せず明記して残す）
- **AC-018**: gwt の起動中に ⌘B を押すと、Board サーフェスがフォーカスされる（原典 US-4 シナリオ 2）。（廃止済み：掲示板の画面を外したため、⌘B は何も開かず、ホットキーの一覧にも出さない。2026-12-26）
- **AC-019**: gwt の起動中に ⌘G を押すと、Git ビューがフォーカスされる（原典 US-4 シナリオ 3）。（廃止済み：⌘G は、ホームを開いて PM に話す操作になった。FR-074、AC-094。2026-12-26）
- **AC-020**: gwt の起動中に ⌘L を押すと、Logs ビューがフォーカスされる（原典 US-4 シナリオ 4）。
- **AC-021**: Branch Cleanup / Migration の従来モーダルは、起動条件を満たすと Drawer pattern (slide-over) として描画される（原典 US-4 シナリオ 5）。（廃止、2026-12-27 に明記：片付けとフォルダーの形の変更は、横から出る引き出しではなく、真ん中のシートで聞く。FR-012、specs/gui/gui-full-refresh.md の FR-014）
- **AC-022**: gwt の起動中に ⌘? を押すと、Hotkey overlay が表示される（原典 US-4 シナリオ 6）。（一覧の中身と、開く組み合わせは、FR-074 と FR-076 に従う）
- **AC-023**: Sidebar Layers で agents / git / hooks の各レイヤーをトグルすると、該当レイヤーの表示が切り替わる（原典 US-4 シナリオ 7）。（廃止、2026-12-27 に明記：左の帯（Layers）は無く、どの画面でも同じ左の案内を使う。FR-020、specs/gui/gui-full-refresh.md の FR-009・FR-011）
- **AC-024**: Given Sidebar peek 帯（画面左端 4〜8px の細い帯）, when user が pointer hover / keyboard focus / pointer tap のいずれかを行う, then `op-sidebar` が canvas の上に overlay として 240px 展開し、canvas は reflow しない。Panel + peek 領域から pointer が離れて 200〜400ms 経過後に sidebar は収納される。クリック型 `<<` / `>>` chip ボタンと `Cmd+\` hotkey、`localStorage["gwt:ui:sidebar-collapsed"]` の永続化機構は提供しない（原典 US-4 シナリオ 8）。（置き換え、2026-12-25 に明記：FR-021 の注記と同じ。後継は specs/gui/gui-full-refresh.md FR-009。削除せず明記して残す）
- **AC-025**: Given Bottom Window controls peek 帯（canvas 内 bottom-right の細い帯）, when user が pointer hover / keyboard focus / pointer tap のいずれかを行う, then Tile / Stack / Windows / Add window が canvas の上に overlay として展開し、Tile / Stack / Windows / Add window は連続した hover 維持対象として扱われる。Palette と Zoom controls は元位置で常時表示されるが、その間を通らないと Add window に到達できない配置にはしない。Panel + peek 領域から pointer が離れて 200〜400ms 経過後に収納される。クリック型 `vv` / `^^` chip ボタンと `localStorage["gwt:ui:window-controls"]` の永続化機構は提供しない（原典 US-4 シナリオ 9）。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-022 の注記と同じ。削除せず明記して残す）
- **AC-026**: Sidebar Layers で Active Work に複数 agent cards が表示されるとき、Quick セクションは Active Work より前に表示され、Start Work / Board / Git / Logs の導線が agent 一覧に押し下げられない（原典 US-4 シナリオ 10）。（廃止、2026-12-27 に明記：左の帯の Quick と Active Work は無く、どの画面でも同じ左の案内を使う。FR-023、specs/gui/gui-full-refresh.md の FR-009・FR-011）
- **AC-027**: Sidebar Layers の各操作ボタン (`.op-layer`) を WebView2 / Chromium / WebKit のいずれかで描画しても、UA `<button>` の border / background chrome は出現せず、状態（hover / aria-pressed=true / focus-visible）は indicator dot と label 色および token 駆動の focus ring のみで表現される（原典 US-4 シナリオ 11）。（廃止、2026-12-27 に明記：左の帯のボタン（`.op-layer`）は無く、どの画面でも同じ左の案内を使う。FR-030、specs/gui/gui-full-refresh.md の FR-009・FR-011）
- **AC-028**: Sidebar / Window controls の peek 帯を keyboard の Tab focus または touch tap、`@media (hover: none)` 環境で操作すると、hover と同等の reveal 動作が走り、focus を外すか tap-away または focus-out で 200〜400ms 後に収納される。これはクリック型 chip と hotkey に依存しない代替トリガとして必ず提供される（原典 US-4 シナリオ 12）。（廃止、2026-12-27 に明記：端に触れて出す左の帯と窓の操作は無く、左の案内はいつも見える。FR-021・FR-022・FR-031、specs/gui/gui-full-refresh.md の FR-009）
- **AC-029**: Sidebar / Window controls の peek 帯と展開アニメーションを `prefers-reduced-motion: reduce` 環境で描画すると、slide-in / slide-out は instant snap (transition: none) に縮退する（原典 US-4 シナリオ 13）。（廃止、2026-12-27 に明記：端に触れて出す左の帯と窓の操作は無く、左の案内はいつも見える。FR-021・FR-022・FR-031、specs/gui/gui-full-refresh.md の FR-009）
- **AC-030**: Bottom Window controls が reveal されている状態で peek 帯から Add window の `+` へ pointer を移動するとき、`+` へ到達するまでに Palette / Zoom controls や空白を横断したことを理由に window controls は収納されず、Add window をクリックできる（原典 US-4 シナリオ 14）。（廃止、2026-12-27 に明記：右下の窓の操作（Tile、Stack、Windows、Add window）は無い。FR-022）
- **AC-031**: gwt をビルドしてバイナリを配布すると、Mona Sans / Hubot Sans / JetBrains Mono の WOFF2 が `include_str!` で同梱され、Axum 経由で /assets/fonts/ から配信される（原典 US-5 シナリオ 1）。
- **AC-032**: Given ディスプレイ見出しコンポーネント, when 描画する, then Hubot Sans wght=700 / wdth=72 で stretch 表現される（原典 US-5 シナリオ 2）。
- **AC-033**: Given 本文テキスト, when 描画する, then Mona Sans wght=400/500 で表示される（原典 US-5 シナリオ 3）。
- **AC-034**: Given ターミナル / 数値 / ID 表示, when 描画する, then JetBrains Mono で表示される（原典 US-5 シナリオ 4）。
- **AC-035**: 本 SPEC が phase/draft または phase/implementation のとき、並走する個別サーフェス SPEC は現状 style で進行を継続できる（原典 US-6 シナリオ 1）。
- **AC-036**: 本 SPEC の Phase 1〜2 が完了 (基盤 + Operator chrome shell が安定) した後に個別 SPEC owner が adoption するとき、各 SPEC は意匠刷新のタスクのみを追加し、機能追加は含めない（原典 US-6 シナリオ 2）。
- **AC-037**: SPEC-1784 (Frontend Integration umbrella) の metadata を更新すると、本 SPEC が child link として記載される（原典 US-6 シナリオ 3）。
- **AC-038**: Given gwt の主要 UI chrome と作業情報が描画される, when CSS typography token を確認する, then `--type-xs` は 12px 相当以上、`--type-sm` は 14px 相当以上で、作業用本文が 11px 相当に戻らない（原典 US-7 シナリオ 1）。
- **AC-039**: xterm.js terminal pane を開いて terminal runtime を初期化すると、terminal font は JetBrains Mono stack を維持しつつ 14px 以上、line-height は 1.25 以上で描画される（原典 US-7 シナリオ 2）。
- **AC-040**: Given Operator display 見出しやラベルを描画する, when developer-readable な作業内容・ID・ログ・説明文と並ぶ, then condensed / display 用指定は見出し用途に限定され、本文や mono 情報は通常幅で読める（原典 US-7 シナリオ 3）。
- **AC-041**: Dark / Light の各 fg/bg ペア・ボタン状態・agent 色 vs 背景・Status Strip の各組合せが WCAG 2.1 AA を unit test で assert される（原典 SC-001）。
- **AC-042**: prefers-reduced-motion / prefers-color-scheme / forced-colors の各 media query 応答が自動テストでカバーされる（原典 SC-002）。
- **AC-043**: 全サーフェス × Dark/Light の Playwright snapshot が CI ベースラインと一致し、drift 検出時は CI fail する（原典 SC-003）。
- **AC-044**: 既存 E2E (Launch Wizard / Branch Cleanup / Migration / その他フロー) が回帰しない（原典 SC-004）。
- **AC-045**: 各サーフェスごとに Acceptance Scenario が SPEC に明記され、PR レビューでスクリーンショットが両テーマで添付される（原典 SC-005）。
- **AC-046**: cargo test -p gwt-core -p gwt / cargo clippy --all-targets --all-features -- -D warnings / cargo fmt --check が成功する（原典 SC-006）。
- **AC-047**: 起動から canvas 着地までが (prefers-reduced-motion: no-preference 環境で) 3 秒以内に完了する（原典 SC-007）。
- **AC-048**: テーマ切替の視覚反映が 200ms 以内に完了する（原典 SC-008）。
- **AC-049**: Light テーマの surface separation / border visibility / active tint regression が `crates/gwt/web/__tests__/contrast.test.mjs` で assert され、既存の Dark/Light WCAG ペアと同時に GREEN になる（原典 SC-009）。
- **AC-050**: Developer readability defaults が frontend unit test で固定され、`typography.css` の minimum token と `app.js` の xterm font metrics が regression で検出できる（原典 SC-010）。
- **AC-051**: `.surface-terminal .window-body` の Light テーマ background が xterm の Dark Operator background と連続することを `crates/gwt/web/__tests__/contrast.test.mjs` または同等の構造テストで固定し、`.op-layer` が UA `<button>` chrome を引き継がないことを `crates/gwt/web/__tests__/operator-chrome-structure.test.mjs` または同等の構造テストで固定する。両テストは Playwright snapshot による視覚回帰と組み合わせて二重に保証する（原典 SC-011）。
- **AC-052**: Hover-reveal chrome (Sidebar / Window controls) の state machine 遷移 (idle → opening → open → closing → idle)、open delay = 0ms、close delay 200〜400ms、`@media (hover: none)` での tap/focus 代替トリガ、`prefers-reduced-motion: reduce` 環境での instant snap 縮退、起動時の旧 localStorage キー migration が、frontend unit test (state machine) と Playwright (`crates/gwt/playwright/tests/chrome.spec.ts`) の両方で固定される。Window controls は peek 帯から Add window へ pointer を移動しても収納されないことを regression test で固定する。`<<` / `>>` / `vv` / `^^` chip ボタンと `Cmd+\` hotkey、Hotkey overlay の "Toggle sidebar / ⌘\" 行が DOM から除去されていることを構造テストで assert する（原典 SC-012）。（一部置き換え、2026-12-27 に明記：端に触れて出す仕組みは無くしたので、その動きの試験は当てはまらず、古い localStorage のキーを起動時に片付けることと、古いボタン、`Cmd+\`、一覧の「Toggle sidebar」の行が無いことは変わらない。FR-021・FR-022・FR-031・FR-032）
Quiet Work UI Addendum の成功基準 4 項目を、原典（Issue #2356 のコメント 4385995267）から書き出した（AC-053〜AC-056）。

- **AC-053**: Workspace has no Workspace-specific Kanban columns and presents a list/detail structure with clear selection and scroll ownership（原典 Quiet Work UI Addendum 成功基準 1）。
- **AC-054**: Release Notes opens and renders from the app-global entrypoint without active project state（原典 Quiet Work UI Addendum 成功基準 2）。
- **AC-055**: Contract tests fail if Workspace-specific Kanban UI or Release Notes fixed-overlay positioning is reintroduced（原典 Quiet Work UI Addendum 成功基準 3）。
- **AC-056**: Dark and Light theme contrast checks include Workspace list/detail and Release Notes global window foreground/background pairs（原典 Quiet Work UI Addendum 成功基準 4）。
US-8（Text-First）の受け入れシナリオ 1〜5を、原典（Issue #2356 のコメント 4385995267）から書き出した（AC-057〜AC-061）。

- **AC-057**: Given a Canvas floating window contains terminal, agent, board, logs, file tree, branches, profile, knowledge/index, workspace, console, or mock content, when it is rendered in Light or Dark theme, then the window chrome and body use opaque surfaces and do not rely on translucent overlays, decorative blur, or Canvas grid visibility behind text（原典 US-8 シナリオ 1）。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-034 の注記と同じ。削除せず明記して残す）
- **AC-058**: Given an agent terminal window is active, when xterm.js renders its viewport, screen, and padding area, then the terminal body is continuous with the Dark Operator terminal background in both themes and no Canvas or sibling window content is visible through the transcript area（原典 US-8 シナリオ 2）。
- **AC-059**: Given a text-bearing work surface renders prose, metadata, code, logs, empty/loading/error states, or action rows, when the layout is inspected, then it uses shared body/mono typography, readable line height, stable scroll ownership, consistent metadata hierarchy, and copyable code/pre formatting（原典 US-8 シナリオ 3）。
- **AC-060**: Given the user switches between Light and Dark themes, when the same work surface is shown, then contrast and surface separation remain sufficient without reducing text opacity or relying on a theme-specific workaround（原典 US-8 シナリオ 4）。
- **AC-061**: Given a new frontend work surface is introduced later, when contract tests run, then the surface must opt into the text-first surface/chrome rules or explicitly justify a non-text decorative exemption（原典 US-8 シナリオ 5）。
- **AC-062**: Frontend contract tests fail if a text-bearing surface reintroduces translucent/blurred readable backgrounds, inconsistent floating-window chrome, or terminal transcript transparency（原典 SC-013）。
- **AC-063**: Typography and formatting tests fail if prose/log/chat/code surfaces use display typography, unreadable line height, missing shared metadata rows, or one-off code/pre formatting（原典 SC-014）。
- **AC-064**: Dark and Light contrast checks include the core app-wide text surfaces and remain green after the text-first hardening（原典 SC-015）。
- **AC-065**: Browser verification provides Light and Dark evidence for the Canvas terminal/readable-window path before PR work is considered ready（原典 SC-016）。
US-9〜US-12 の受け入れシナリオ（US-9: 2 件、US-10: 4 件、US-11: 1 件、US-12: 2 件）を、原典（Issue #2356 のコメント 4385995267）から書き出した（AC-066〜AC-074）。

- **AC-066**: 稼働中エージェントが入力待ち（WaitingInput）に遷移すると、telemetry が idle と区別される loud な独立表示（色＋pulse）になり、status strip の WAITING 件数が増え、Fleet Minimap セルが loud pulse する（原典 US-9 シナリオ 1）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。Fleet Minimap のセルは当てはまらない。入力待ちを目立つ独立の表示にすることは有効。削除せず明記して残す）
- **AC-067**: 入力待ち/blocked/error/done への遷移では、在席中でも控えめな in-app トースト「<agent> が入力待ち」が出て、クリックすると当該エージェントへ frame で移動する（原典 US-9 シナリオ 2）。
- **AC-068**: 稼働中エージェントで「停止（閉じない）」を実行すると、PTY は停止するが window と出力は残り、状態は stopped、再実行可能（原典 US-10 シナリオ 1）。
- **AC-069**: 複数エージェントで「全停止」を実行すると、全エージェントが 1 つの到達可能なコントロールから停止する（確認付き）（原典 US-10 シナリオ 2）。（廃止、2026-12-27 に明記：全部のエージェントを一度に止める操作は作らない。FR-042、#7007 項目259・179）
- **AC-070**: 選択中エージェントへ 1 行メッセージを送信すると、`pane_send_input` 経由で stdin に注入される（原典 US-10 シナリオ 3）。
- **AC-071**: error 状態の window で「再実行」すると、同 preset/config で relaunch される（出力保持オプション）（原典 US-10 シナリオ 4）。
- **AC-072**: 稼働中の複数エージェントについて Fleet Minimap セル hover / switcher 行を見ると、`dynamic_title` と最終活動（last line）が表示され、開かずに「誰が何をしているか」を走査できる（原典 US-11 シナリオ 1）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。Fleet Minimap と switcher は当てはまらない。端末を開かずに、だれが何をしているか分かることは有効。削除せず明記して残す）
- **AC-073**: 複数エージェントがある状態で Agent Kanban を見ると、カードが `data-agent-state` で自動的にレーン（Plan/Active/Blocked/Done）へ移動し（手動 drag は override 可）、blocked/needs_input は注意レーンに自動で上がる（原典 US-12 シナリオ 1）。※ 対象の FR-046 は 2026-06-21 の Phase 2 で drop された（差異注記参照）。
- **AC-074**: 進行中のミッションで status strip / Kanban ヘッダを見ると、done/total と in-flight 時間の収束インジケータが見える（原典 US-12 シナリオ 2）。（廃止、2026-12-27 に明記：ミッションの進み具合の欄は無く、下の帯にもカンバンの見出しにも出さない。FR-047、specs/core/agent-interruption-lifecycle.md の FR-015）
Operator 安心 Addendum の成功基準 6 項目（入力待ちの loud 表示と気づき、全停止、1 行指示、Kanban 自動配置、last activity 表示等）を、原典（Issue #2356 のコメント 4385995267）から書き出した（AC-075〜AC-080）。

- **AC-075**: 入力待ちエージェントは idle と区別される loud 表示になり、WAITING 件数・minimap pulse・in-app トースト（click-to-frame）で必ず気づける（原典 Operator 安心 Addendum 成功基準 1）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。minimap pulse は当てはまらない。入力待ちに必ず気づけることは有効。削除せず明記して残す）
- **AC-076**: 稼働中エージェントを出力を失わず停止でき、window は stopped を示し再実行を提供する（原典 Operator 安心 Addendum 成功基準 2）。
- **AC-077**: 「全停止」が 1 つの到達可能コントロールから全エージェントを止める（原典 Operator 安心 Addendum 成功基準 3）。（廃止済み：設計正本 #7007 項目 259(2),179(5) の決定「全エージェント停止は廃止する」により、この行のうち「全エージェント停止 / Stop All」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-078**: 選択エージェントへ UI から 1 行の指示を送れる（原典 Operator 安心 Addendum 成功基準 4）。
- **AC-079**: Agent Kanban は blocked エージェントを手動 drag なしで Blocked レーンへ自動配置する（原典 Operator 安心 Addendum 成功基準 5）。※ 対象の FR-046 は 2026-06-21 の Phase 2 で drop された（差異注記参照）。
- **AC-080**: Fleet Minimap/switcher が各エージェントの last activity を開かずに表示する（原典 Operator 安心 Addendum 成功基準 6）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。AC-072 の注記のとおりに読む。削除せず明記して残す）
- **AC-081**: エージェントの最新 activity（dynamic_title_detail）が Fleet Minimap hover と Window Switcher 行でターミナルを開かずに読める（Phase 2 受け入れ、FR-045）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。AC-072 の注記のとおりに読む。削除せず明記して残す）
- **AC-082**: Status Strip の MISSION セルが done/total を表示し、全 stopped で complete 状態になる（Phase 2 受け入れ、FR-047）。（廃止済み、2026-12-25 に明記：MISSION セルは specs/core/agent-interruption-lifecycle.md FR-015 で外した。削除せず明記して残す）
2026-06-25 Follow-up の受け入れシナリオ 1〜5（語彙整合）を、原典（Issue #2356 のコメント 4385995267）から書き出した（AC-083〜AC-087）。

- **AC-083**: Given an agent runtime is running or starting, when Status Strip telemetry is recomputed, then the RUNNING cell increments and no ACTIVE label is shown（原典 2026-06-25 Follow-up シナリオ 1）。
- **AC-084**: Given an agent runtime is waiting for input, when the UI renders, then the WAITING cell increments and the window/minimap telemetry key is `waiting`, not `needs_input`（原典 2026-06-25 Follow-up シナリオ 2）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。window と minimap の属性は当てはまらない。WAITING の件数と、`waiting` の呼び名は有効。削除せず明記して残す）
- **AC-085**: Given an agent runtime is error, when the UI renders, then the ERROR cell increments and the window/minimap telemetry key is `error`, not `blocked`（原典 2026-06-25 Follow-up シナリオ 3）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。window と minimap の属性は当てはまらない。ERROR の件数と、`error` の呼び名は有効。削除せず明記して残す）
- **AC-086**: Given a Workspace projection reports `blocked_agents`, when there is no window runtime error, then the Status Strip ERROR cell does not increment（原典 2026-06-25 Follow-up シナリオ 4）。
- **AC-087**: Given notification logic emits the legacy `needs_input` flavor, when the Status Strip renders, then user-facing labels remain RUNNING / IDLE / WAITING / ERROR（原典 2026-06-25 Follow-up シナリオ 5）。
- **AC-088**: 選べない操作が無効な状態で理由つきで表示され、アカウント追加ウィザードのステップ1では未インストールのツールだけが無効表示（未インストールの明示とツール管理への案内つき）になる。（検証方法：各画面の表示確認）（#7007 項目80）
- **AC-089**: 画面の常時表示文が項目ラベル・状態の表示・最小限の短い補足だけに限られ、追加の補足はホバー（ツールチップ）で表示される。（検証方法：各画面の表示確認）（#7007 項目110）
- **AC-090**: #7007 のデザインパスのトークン（基調色・状態色のセマンティック語彙・タイポグラフィの固定スケール・余白・角丸）がトークンとして整理され、全画面で操作の状態（ホバー／フォーカスリング／入力欄のフォーカス枠）が表示される。（検証方法：トークン定義の確認と各画面の表示確認）（#7007 項目118）
- **AC-091**: 頻繁に使う慣習的な操作だけがアイコン化され、ツールチップ（title）と aria-label を持ち、判断が要る操作・頻度の低い操作・影響の大きい操作と主要な実行ボタンはテキストのままである。（検証方法：各画面の表示確認）（#7007 項目120）

### #7007 設計項目からの統合（2026-12-05、バッチ B16）

- **AC-092**: 画面移動がボタンではなく行クリック／テキストリンク／シェブロンで表され、ボタンは実行する動作だけに使われる。行には押せることが分かる見た目があり、行の中の操作とイベントが分かれ、モバイル幅で行の高さが確保される。（検証方法：各画面の表示確認）（#7007 項目133）
- **AC-093**: Given gwt を初めて開くブラウザのタブ, when 画面が出る, then 画面をおおう始まりの画面は無く、枠と案内をすぐに使える。（FR-073）
- **AC-094**: Given プロジェクトのページ, when FR-074 の組み合わせを押す, then 表のとおりの画面が開くか操作が起きる。`G` はホームの PM への入力欄に位置が移る。（FR-074）
- **AC-095**: Given 文字の変換の途中、または開いているダイアログ, when 組み合わせを押す, then 何も起きない。端末の中の `Ctrl` の組み合わせは端末に届く。（FR-075）
- **AC-096**: Given 一覧が開いている, when `3` の組み合わせを押す, then 一覧が閉じてタスクの画面が開く。幅 1440、1024、390、360 で、一覧が横にあふれない。（FR-076）
- **AC-097**: Given 案内の並びを隠した, when 同じタブでページを開き直す, then 隠れたままで、`Show navigation` か同じ組み合わせで戻る。画面の領域は横にあふれない。（FR-077）
- **AC-098**: Given 確認のシートが開いた, when 右上の `Close` を押す, then `Cancel` と同じく、何も変えずに閉じる。開いた直後の焦点は `Close` に無い。（FR-078）
- **AC-099**: Given どれかのページを開いた, when Tab を1回押して Enter を押す, then 見えている `Skip to the page` を通って本文に焦点が移り、次の Tab は本文の中の物に着く。（FR-081）
- **AC-100**: Given タスクの会話, when `‹ Tasks` か、タスクの画面の `Up to N at once` を押す, then 焦点は新しい画面の中にある。Given 片付けの窓, when `Escape` を押す, then `Clean up` に戻る。（FR-082）
- **AC-101**: Given `Other views` を Enter で開いた, when 下矢印、`Escape` の順に押す, then 2番目の項目、`Other views` の順に焦点が移り、メニューは閉じる。（FR-083）
- **AC-102**: Given プロジェクトの画面, when Tab を押し続ける, then 着いた物はどれも画面の中に見えている。（FR-084）
- **AC-103**: Given PM、対応待ち、タスク、担当の履歴、仕様、ブランチ、設定の画面, when 幅 1280、390、320 と、1280 を 200% に拡大した大きさ（640×430）と、文字を2倍にした 1280 で見る, then 名前の無い操作、ほかの物に覆われた操作、枠から出た文字、差が足りない文字、ページの横あふれが 0 件である。（FR-084〜FR-087）
- **AC-104**: Given `Add a task` の窓, when AC-103 の大きさで開く, then `Cancel` と `Add` が入力欄に重ならない。（FR-086）
- **AC-105**: Given PM かタスクの会話で知らせのカードが出ている, when AC-103 の大きさで見る, then カードは入力欄と `Send` に重ならない。スマホの下の並びで、件数と失敗の印が両方出ていても重ならない。（FR-086）
- **AC-106**: Given ライトとダークのそれぞれ, when 本文・左の案内・カード・選んだ行・浮く物の上に控えめな言葉を置く, then 4.5:1 以上で読める。文字を入れる欄の地は、どの画面でも同じ色になる。（FR-088）
- **AC-107**: Given 動いているタスクが 1 件の下の帯, when 2 件になる, then その数字は「2」と読めて、前の「1」と入れ替わる動きの後、ただの文字に戻る。9 件から 10 件では、数字全体が1度に替わる。（検証方法：frontend unit）（FR-090）
- **AC-108**: Given 動きを減らす設定、または隠れているページ, when 件数と順が変わる, then 数字も行も動かず、新しい値と順がすぐに出る。（検証方法：frontend unit）（FR-089）
- **AC-109**: Given 2 件のタスクの並び, when 2 件目が人を待つようになって先頭へ移る, then 2 つの行が入れ替わるように滑り、止まった行には動きのための見た目が残らない。順が同じなら、行の場所を測らない。（検証方法：frontend unit）（FR-091、FR-089）
- **AC-110**: Given テーマの切り替え, when AUTO から LIGHT を選ぶ, then 選んだ印は AUTO の場所から滑って LIGHT に着く。（検証方法：frontend unit）（FR-092）
- **AC-111**: Given 4 件のうち 1 件が終わったテーマ, when タスクの一覧を見る, then 横のゲージのれんが 4 個のうち 1 個が積まれている。テーマの画面でも同じである。（検証方法：headed E2E）（FR-090・FR-099）
- **AC-112**: Given 件数が 1 秒ごとに変わり続ける, when 2 回目からの変化が届く, then 数字と行は動かず、新しい値と順がすぐに出る。最後の変化から 10 秒静かだった後の変化では、また動く。（検証方法：frontend unit）（FR-089）
- **AC-113**: Given 仕事の変化が続いている並び, when 人が並びの中を押して順が変わる, then 行は滑る。その次の仕事の変化では滑らない。（検証方法：frontend unit）（FR-091、FR-089）
- **AC-114**: Given しない事のルール 2 件と聞かずに進めるルール 1 件, when 1 件目を外す, then 残りの行と下の入力欄が、外した行の分だけ下から滑って着く。（検証方法：frontend unit）（FR-091）
- **AC-115**: Given 質問が 2 件、またはルールが 2 件, when 1 件目の答え（または Remove）を同じ場所で続けて 2 度押す, then 1 件目だけに届き、2 件目は残る。動きを減らす設定でも同じ。0.5 秒たった後の押し、別の場所の押し、キーボードの操作は、すぐに 2 件目へ届く。（検証方法：frontend unit）（FR-094）
- **AC-116**: Given ライトとダークのテーマ, when 動きを減らす設定で使う, then 折りたたみの矢印、ボタンの色、スイッチは、動かずに替わる。（検証方法：frontend unit）（FR-089）
- **AC-117**: Given 2 件のタスクの並び, when 1 件目を押している間に 2 件目が先頭へ移る, then 離すまで並びは変わらず、離した後に 2 行が入れ替わって滑る。クリックにならなかった時も、離した後に替わる。（検証方法：frontend unit）（FR-095）
- **AC-118**: Given 滑っている 2 行, when 片方を押す, then どちらもその場で止まり、離すと続きから滑る。（検証方法：frontend unit）（FR-095）
- **AC-119**: Given あきらめたタスクの「Put it back in the queue」, when 押す, then ボタンは塗ったまま「Putting it back…」になり、押せず、どの瞬間も文字と地の比は 4.5:1 を下回らない。「Add task」と、入った後の確かめの返事も同じ。（検証方法：frontend unit、headed E2E `task-screen.spec.ts`）（FR-096）
- **AC-120**: Given ライトとダークのそれぞれ, when ホーム、タスク、PM との会話、設定、使用量、知らせを開く, then 枠の中の字、板のボタンの字、テープの色の札の字も含めて、どの字も 4.5:1 以上で読め、丸い角とぼかした影が無い。（検証方法：トークンの組の単体テスト、headed E2E、WebKit での見た目の確認）（FR-097）
- **AC-121**: Given 答えを待つ質問が 2 件, when ホームを開く, then 黄色と黒のテープは新しい方の 1 件だけに付き、どちらにも「Needs you」と印が出る。様子を見せる帯は木の枠で、黄色を使わない。（検証方法：WebKit での見た目の確認）（FR-098）
- **AC-122**: Given 使用量 79%、80%、99%、100%, when 見る, then 10 個のうち 8、8、9、10 個が積まれ、80% からは赤で、横に同じ数字が出る。タスク 40 件のテーマも 10 個である。（検証方法：frontend unit）（FR-099）
- **AC-123**: Given 強制カラーの設定, when 開く, then 枠はその設定の色の 1 本の線になり、塗りの上に文字が隠れない。（検証方法：単体テスト）（FR-097）
- **AC-124**: Given 画面の部品, when 印を探す, then 自分で線画を描く画面が無く、呼ばれた名前の絵がすべて表にある。（検証方法：frontend unit `pixel-icons.test.mjs`）（FR-101）
- **AC-125**: Given スマートフォンの縦と横、ライトとダークのそれぞれ, when PM、Needs you、Tasks、Terminal、More を順に開く, then 見出しの下と下のタブの上に同じ梁があり、今いるタブだけに旗が立つ。見出し、タブ、入力欄は重ならず、字は切れず、丸い角が無い。幅 320、360、390、412 と横向きの Terminal で、「Your computer」と Project の名前、選んだ端末の名前が全部読め、選ぶ欄は高さ 44px 以上で、つなぎ直しの知らせにも隠れない。幅 320 でキーボードを開いても、端末の最後の行と入力欄が見える。端末の字の色は変わらない。（検証方法：headless E2E `phone-page.spec.ts`、WebKit での見た目の確認）（FR-097・FR-098）

## 非機能要件

- **NF-001**: フロントエンドアセット (HTML / CSS / JS / フォント) は `include_str!` でバイナリに同梱され、Axum 経由で配信される（原典 NFR-001）。
- **NF-002**: フォントは OFL (SIL Open Font License) ライセンスのみを採用する（原典 NFR-002）。
- **NF-003**: 既存の WebSocket protocol (FrontendEvent / BackendEvent) は変更しない。テーマ切替は局所状態で完結する（原典 NFR-003）。
- **NF-004**: 個別サーフェス SPEC (SPEC-2014/2015/2016/2017/2018/2019/2009/2006/2008/1936) を block しない（原典 NFR-004）。
- **NF-005**: Playwright によるビジュアルリグレッションを CI で実行する。surface × theme マトリクスをカバーする（原典 NFR-005）。
- **NF-006**: デザイントークン契約 (CSS Custom Properties の命名・グルーピング) は変更時に CHANGELOG に記載される（原典 NFR-006）。
- **NF-007**: Mission Control 体験 (Living Telemetry / Mission Briefing) のフレームレートは 60fps を維持する (低スペック環境では prefers-reduced-motion 経由で縮退)（原典 NFR-007）。（Mission Briefing の部分は廃止済み：2026-12-25、FR-018）
- **NF-008**: テーマ切替の反映は 200ms 以内に完了する (FOUC を避ける)（原典 NFR-008）。

## 依存仕様

- エージェント色分け（`agent-color-coding`、#2133）：FR-014 が保持する Agent 色トークンの semantic mapping の owner。
- ランタイムデーモン（`runtime-daemon`、#2077）：Operator 安心の制御/lifecycle の土台（`stop_all_runtimes`、`pane_send_input` 等の protocol）。
- Workspace / Start Work（#2359、未判定）：FR-046 の役割を引き継いだ Workspace overview の owner。Quiet Work UI の cross-link 先。
- リリースノートウィンドウ（`release-notes-window`、#2780）：Quiet Work UI の cross-link 先。
- エージェント管理（#1921、未転記）：Operator 安心の制御/lifecycle の関連仕様。front matter の depends_on には未転記のため入れず本文で言及する。

## 設計

### 2026-06-21 Phase 2 実装サマリ（FR-045 / FR-047 の出荷分）

- **FR-045**: 各エージェントの `dynamic_title_detail`（今何してるか）を glanceable に出す。Fleet Minimap セルの tooltip を `title · detail` に拡張（`cellTooltip`）、Window Switcher 行に `window-list-activity` 行を追加。既存 projection のデータを surface するだけで backend 変更なし。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。Fleet Minimap の tooltip と window switcher の行は当てはまらない。端末を開かずに担当の最後の活動が分かることは有効。削除せず明記して残す）
- **FR-047**: Status Strip に MISSION セル（`done/total agents`）を追加。全エージェントが done に収束したら complete 状態（subtle positive tint、loud pulse なし）。カウントは既存 `recomputeOperatorTelemetry`（done + agents）を流用。`done` は telemetry `stopped`（プロセス終了）のみカウントする現状維持仕様（ユーザー確認済み: 長命 idle エージェントは done に数えない）。（廃止済み、2026-12-25 に明記：MISSION セルは specs/core/agent-interruption-lifecycle.md FR-015 で外した。削除せず明記して残す）
- 検証：`node --test`（fleet-minimap cellTooltip、MISSION セル、Window Switcher activity 行）、playwright `anshin-phase2.spec.ts`、embedded_web english-only contract、browser-check による実機確認。

### Cross-reference: SPEC-1933 の Settings タブ構造（2026-05-07 コメント）

SPEC-1933 が GUI Settings にタブ構造を初めて導入する際、Settings タブの aria 属性・focus ring・active 表現は本仕様の Operator token に従う。NFR 注記として、SPEC-1933 NFR-004（設定 UI の文言は英語のみ）は維持され、唯一の例外として Language select の選択肢ラベル「日本語」の日本語表記を許容するかがレビュー事項として原典コメントに記録されている。

## 変更履歴

- v1 r4（2026-12-08、#8149）：受け入れ基準のまとめ書き（AC-001〜AC-040、AC-053〜AC-056、AC-057〜AC-061、AC-066〜AC-074、AC-075〜AC-080、AC-083〜AC-087）を、原典（Issue #2356）の受け入れシナリオ・成功基準から書き出した。意味の変更はない。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B16 として、項目133 を統合し、FR-056・AC-092 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B15 として、項目80・110・118・120 を統合し、FR-052〜FR-055・AC-088〜AC-091 を追記した。対応表は specs/MIGRATION.md を参照。
- v1（2026-12-04、#8148）：Issue #2356 から転記。基底仕様（FR-001〜032）に、Quiet Work UI Addendum、Text-First Addendum（FR-033〜038）、Operator 安心 Addendum（FR-039〜047）、Phase 2 記録（FR-046 drop、2026-06-21）、語彙整合 Follow-up（FR-048〜051、2026-06-25）を帰属つきで取り込んだ。本仕様は 2026-05-10 に完了宣言されている（PR #2604）。
- v2 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 8 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-042、AC-075〜AC-080、FR-010、FR-011、FR-025、FR-032、FR-046、FR-047。文面は変えていない。
- v3 r1（2026-12-10、#8149）：原典（Issue #2356 の spec コメント 4385995267）と箇条単位で照合した。受け入れ基準 13 件（AC-001、AC-006、AC-016、AC-024、AC-025、AC-032〜AC-034、AC-038、AC-040、AC-049、AC-051、AC-052）と設計節の Phase 2 実装サマリ 2 行（FR-045、FR-047）を原典の全文に差し替え、ID なしの Quiet Work UI Addendum の規則・First Wave 16 項目を FR-057〜FR-072 として原文で追加し、振る舞いに Edge Cases 13 項目と User-Facing Vocabulary 3 項目を原文で追記した。（差し替え 15 件、追加 16 件） あわせて、v2 r1 が AC-075〜AC-080 のまとめ書きの行に付けた「廃止済み」の明記は、書き出した後の AC-077（全停止）の行へ付け直した（文面は同じ）。
- v4 r1（2026-12-24、#7007、モック v4 の反映）：FR-054 の配色・見出しの太さ・角丸をモック v4 に合わせ、操作の色（アクセント）と状態の色を分けた。余白と文字の段は変えていない。
- v6 r1（2026-12-25、#7007、オーナー決定）：起動の時の始まりの画面（Mission Briefing、FR-018、AC-001、AC-002）を廃止し、FR-073 と受け入れ基準 AC-093 を追加した。
- v5 r1（2026-12-25、#7007、#3340）：意味変更。キャンバスの窓、窓の操作、Fleet Minimap、Sidebar の自動の収納、MISSION セル、コマンドパレットを指す行に、廃止された部分と後継を明記した。元の文面は変えていない。
- v7 r1（2026-12-26）：掲示板の画面を外したことに合わせ、FR-011 の ⌘B と AC-018 を廃止済みにした。
- v8 r1（2026-12-26、全体のモックの反映）：意味変更。どの画面でも同じキーボードの組み合わせ、その一覧、案内の並びを隠す操作を、FR-074〜FR-077・AC-094〜AC-097 に足した。FR-011 の割り当てと AC-019 を置き換えた。
- v9 r1（2026-12-26、#8149）：意味変更。左の帯、窓の操作、Workspace Overview の廃止と後継を明記した。文面は変えていない。
- v10 r1（2026-12-26、#7007）：意味変更。下の帯をモック v4 の形にしたのに合わせ、秒の時計と点滅が無いことを明記した（FR-009・FR-039・AC-004。後継は specs/gui/gui-full-refresh.md FR-009）。
- v11 r1（2026-12-26、#7007）：意味変更。組み合わせの一覧の右上に、閉じるボタンを置いた（FR-076）。
- v12 r1（2026-12-26、#7007）：意味変更。画面の地を、置く場所で4つに分けた（FR-054）：本文、左の案内と下の帯、カード、浮く物。明るい方のカードと浮く物を白、暗い方の本文をカードより濃くして、差を、モックと同じ向きにした。
- v13 r1（2026-12-26、#7007）：意味変更。シート（上に重ねて出る窓）の形を、モックと同じ1つにそろえた（FR-078・AC-098）。
- v14 r1（2026-12-26、#7007）：意味変更。ボタンの大きさと文字を、どの画面でも1つの決まりにした（FR-079）。
- v15 r1（2026-12-26、#7007）：意味変更。取り消せない確認の、最後のボタンを赤で塗る（FR-080）。
- v16 r1（2026-12-26、#7007）：意味変更。札（小さい枠の言葉）の角を、どの画面でも 4px にした（FR-054）。
- v17 r1（2026-12-26、#7007）：意味変更。ボタンを大きくする幅を、ほかの押せる物と同じ 600px 以下にした（FR-079）。
- v18 r1（2026-12-26、#7007）：意味変更。キーボードの組み合わせの一覧（FR-076）に、言葉を送るキーと改行のキーの組を足した。
- v19 r1（2026-12-26、#7007）：意味変更。右から出る引き出し（FR-012）を、真ん中のシートに置き換えたことを明記した。
- v20 r1（2026-12-26、#7007、全体のモックの反映）：意味変更。片付けとフォルダーの形の変更を、引き出しから真ん中のシートへ替えたことを FR-012 に書いた。
- v21 r1（2026-12-27、#7007、全画面の確かめ）：意味変更。キーボードだけ、画面読み上げ、狭い幅、大きい文字で使うための決まりを、FR-081〜FR-087・AC-099〜AC-105 に書いた。
- v22 r1（2026-12-27、#7007）：意味変更。本文の字と行の間、画面の題、控えめな文字の色、入力欄の地を、モックの値にそろえた（FR-088・AC-106）。
- v22 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 10 件に、置き換えの印を付けた（AC-021、AC-023、AC-026〜AC-030、AC-052、AC-069、AC-074）。
- v23 r1（2026-12-28、Windows の実機で見つけた事）：意味変更。AUTO の副次インジケータを、文字（`▮` / `▯`）から、描いた丸と輪に替えた（FR-024）。Windows では、字体に無い字の代わりの四角に見えた。
- v24 r1（2026-12-30、オーナーが示した見本）：意味変更。カードとボタンの角と影（FR-054・FR-079）を見本に合わせ、状態が変わった事を伝える動き（数字、行の移動、選んだ印、スイッチ、コピー、進み具合の輪）を FR-089〜FR-092・AC-107〜AC-112 に決めた。色は変えていない。
- v25 r1（2026-12-30、オーナーが示した見本の 2 回目）：意味変更。選ぶ並びの見た目を 3 つにそろえて印を滑らせ（FR-092）、質問、通知、ルールの行を動かし（FR-091、FR-089、AC-113・AC-114）、折りたたみの印を 1 つにした（FR-093）。続けて 2 度押しても、次の質問やルールに届かない（FR-094・AC-115）。動きを減らす設定が、どちらのテーマにも届く（AC-116）。
- v26 r1（2026-12-30）：意味変更。並びの中を押している間は順を替えず、滑っている行も押せるようにした（FR-095・AC-117・AC-118）。滑っている間は押せない決まり（FR-094）は、質問、ルール、通知だけに残した。
- v27 r1（2026-12-30）：意味変更。押した塗りのボタンが、送っている間も何のボタンかと進んでいる事が分かるようにし、色が替わる途中で文字が消えないようにした（FR-096・AC-119）。
- v28 r1（2026-12-31、オーナー決定）：意味変更。色の値、角、枠、影、状態の印を、建設現場のドットの見た目に替えた（FR-054 の一部を FR-097 に置き換え、FR-098〜FR-100・AC-120〜AC-123）。
- v29 r1（2027-01-01、オーナー決定）：意味変更。残っていた線画の印と、選ぶ丸と四角を、ドットの絵に替えた（FR-101、AC-124）。
- v30 r1（2027-01-02、#9974）：意味変更。スマートフォンで Tasks だけが新しい見た目に見えたため、ページが自分で描く見出しと下のタブにも、同じ梁と旗を求めた（FR-097、FR-098、AC-125）。選ぶ欄の枠を変えた時に PC の名前が切れたので、見出しの名前と選ぶ欄の並べ方も決めた。
