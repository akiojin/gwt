---
id: operator-ui-refinement
title: Operator UI Refinement — Command Rail / Telemetry Tabs / Close Guard / Full-surface polish
area: gui
version: 2
revision: 1
status: current
depends_on:
  - operator-design-system
issues:
  - 3038
supersedes_issues:
  - 3038
---

# Operator UI Refinement — Command Rail / Telemetry Tabs / Close Guard / Full-surface polish

> 転記注記：出典は Issue #3038 のコメントに格納された SPEC 本体（`artifact:spec`、コメント ID 4755929626、2026-06-20 投稿。コメント格納型、ステータス completed）。本文は tasks のみで、plan はコメント側にあるため転記対象外。本文の受け入れシナリオ AS-1.1〜AS-6.2 を AC-001〜AC-024 へ、2026-06-20 Update の追加シナリオ AS-1.4a・AS-1.4b を AC-025・AC-026 へ、成功基準を AC-027〜AC-032 へ対応づけた。FR-001〜FR-017 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典内の改訂（2026-06-12 Update、2026-06-20 Update 2 件）は差異注記として各所に記録し、本文は原文どおり転記した。本 SPEC は 2026-06-20 に Done クローズされた（PR #3129 で develop へ配信）。

## 目的と対象範囲

SPEC-2356（Operator Design System、operator-design-system）で導入された Mission Control デザイン言語（カーボン + ネオンシアン、Hubot Sans / Mona Sans / JetBrains Mono、WCAG AA 検証済みトークン）は方向性として確立されたが、コンポーネントの実装品質に課題が残っている。ユーザーから以下の指摘を受けた:

1. サイドバーのデザインが悪い — チェックボックス風の空インジケーター行（QUICK セクション）、黒一色の塊ボタンの連続（WINDOWS セクション: TILE / STACK / ALIGN / WINDOWS）、アイコン・視覚階層の欠如。6px のピークバンドにホバーして 240px パネルをオーバーレイ表示する方式は発見性が低く、表示時にキャンバス上のウィンドウを覆い隠す
2. アプリ全体の UI/UX 品質が低く、根本的な改善が必要
3. ウィンドウをタブ化（スタック/ドック）した際、各タブにエージェントの実行状態（active / idle / blocked）もエージェント色も表示されず、状態が分からない
4. タブの × もタイトルバーの × も確認なしで即座に `close_window` を送信し、実行中のエージェントが警告なく殺される（プロジェクトタブには確認モーダルが存在するのにウィンドウには無い）

ユーザーとの設計確認（2026-06-10 実施）で以下を確定済み:

- サイドバーは 56px のアイコンレール常時表示（ホバーでラベルのフライアウトチップ）へ刷新する
- ビジュアルは Mission Control（カーボン + ネオンシアン）を維持し、コンポーネント実装品質を全面的に作り直す（`tokens.css` / `typography.css` は原則不変）
- ウィンドウ close は実行状態に関わらず常に確認モーダルを表示する
- スコープは全画面フルリデザイン（チローム + タブ + close 保護 + モーダル群 + 各サーフェス）

## 対象外

原典の Out of Scope をそのまま保持する：

- `tokens.css` / `typography.css` のデザイントークン変更（色・フォント・モーション定義の刷新）
- ターミナルエミュレーション（xterm.js）内部の描画・配色
- バックエンド（Rust）の close_window 処理セマンティクス変更（確認はフロントエンドで実施）
- Board / Work 運用ガイダンスや coordination 機能の仕様変更
- 新機能の追加（本 SPEC は既存機能の UI/UX 刷新に限定）

## 用語

- **Operator**: gwt の WebView GUI シェル全体（project bar / sidebar / canvas / status strip）。
- **Command Rail**: 本仕様で導入する常時表示の 56px アイコンレール（旧 `.op-sidebar` の置き換え）。
- **Flyout**: レールアイテムのホバー時に右側へ表示するラベル + ショートカットのチップ。
- **Telemetry Tab**: エージェント色リムと短い状態ピルを持つウィンドウタブ（`.window-tab` の刷新）。
- **Close Guard**: ウィンドウを閉じる前に常に表示する確認モーダル。
- **Agent tab state**: window tab が表示する runtime-derived state pill（START / RUN / IDLE / WAIT / BLOCK / DONE）。
- **Surface**: キャンバス上のウィンドウとして開く機能画面（Board / Work / Logs / Console / File Tree / Issue / SPEC / PR / Index / Settings / Profile）。
- **Mission Control トークン**: `tokens.css` / `typography.css` で定義済みのデザイントークン群（本仕様では原則変更しない）。

## 振る舞い

### US-1: Command Rail（サイドバー刷新）

オペレーターとして、主要機能（Start Work / Work / Board / Logs / ウィンドウ操作 / Palette / Update）へ常時 1 クリックでアクセスしたい。隠れたサイドバーを探したり、開いたパネルにウィンドウを覆われたりしたくない。

1. アプリ起動時、左端に 56px の Command Rail が常時表示され、キャンバスはレールの右側で完結する（オーバーレイしない）
2. レールアイテムにポインタを乗せると、ラベルと実在するキーボードショートカットを示すフライアウトチップが右側に表示される
3. Start Work / Work / Board / Logs / Tile / Stack / Align / Windows 一覧 / Add window / Command Palette / Update（利用可能時のみ）が Unicode シンボルのアイコンで表示され、既存のクリック動作がすべて機能する（2026-06-20 Update で Board / Logs のレールボタンは撤去され、Work 入口は 2026-06-12 Update で「Workspace」表記に読み替える。下記の差異注記を参照）
4. Windows アイテムには開いているウィンドウ数のバッジが表示される（2026-06-20 Update で全プロジェクトタブ横断の合計に改訂。下記の差異注記を参照）
5. 更新が利用可能になると Update アイテムが出現しパルスで注意を引く（2026-06-12 Update でレール内アンカーは不採用となり右下固定 CTA に変更。下記の差異注記を参照）
6. 旧 6px ピークバンドと hover-reveal 動作は撤去される

### US-2: Telemetry Tabs（タブの実行状態可視化）

オペレーターとして、ウィンドウをタブ化した状態でも各エージェントの実行状態（実行中 / 待機 / ブロック / 完了）とエージェント種別を一目で把握したい。

1. タブ化されたウィンドウの各タブに、エージェント色の左リムと実行状態ピルが表示される
2. 状態ピルは `START` / `RUN` / `IDLE` / `WAIT` / `BLOCK` / `DONE` の短い英字ラベル、色、太めのリムで区別され、連続点滅には依存しない
3. 非アクティブタブでも `BLOCK` 状態が赤で視認できる
4. タブの × はホバー時のみ表示され、誤クリックしにくい

### US-3: Close Guard（ウィンドウ close の常時確認）

オペレーターとして、ウィンドウを閉じる操作では常に確認を挟みたい。誤クリックで実行中のエージェントを失いたくない。

1. タイトルバーの × またはタブの × をクリックすると、ウィンドウタイトル・エージェント種別・現在状態を表示する確認モーダルが開く（実行状態に関わらず常に表示）
2. エージェントが running の場合、モーダルに警告表示（destructive 強調）が出る
3. Cancel（デフォルトフォーカス）/ Esc / バックドロップクリックで閉じずに戻る。Close window（destructive スタイル）で初めて `close_window` が送信される
4. 確認モーダルは既存の focus-trap / `.modal-shell` 契約に従う

### US-4: Chrome polish（チローム細部）

オペレーターとして、常時表示のノイズ（操作ヒントバー）や意味の分かりにくいラベル（WK / T）のない、整理されたチロームで作業したい。

1. キャンバス上部の常時ヒントバー（Drag windows | Scroll/drag canvas ...）が撤去され、操作ガイドは ⌘? ホットキーオーバーレイに統合される
2. 接続状態表示はステータス帯の ONLINE セルに一本化される（2026-06-12 Update で接続断フルスクリーンオーバーレイが加わり 2 系統となった。下記の差異注記を参照）
3. ステータス帯のラベルが明確化される（WK → WORK 等）
4. テーマトグルがコンパクト化され、プロジェクトタブのアクティブ状態が明確になる
5. ウィンドウが 1 つもないキャンバスには、最初のウィンドウ追加へ誘導する empty state が表示される

### US-5: Modals & wizards pass

オペレーターとして、Add window / Launch wizard / project picker / drawer 群で統一されたボタン階層・余白・ヘッダ構造を体験したい。

1. 全モーダルでボタンが primary（画面に 1 つ）/ ghost / destructive の階層に統一される
2. モーダルのヘッダ（kicker + タイトル）とフッタの構造・余白が統一される
3. `.modal-shell` / `.modal-backdrop` のクラス契約と focus guard 動作は維持される

### US-6: Surfaces pass（全サーフェス磨き）

オペレーターとして、Board / Work / Logs / Console / File Tree / Issue / SPEC / PR / Index / Settings / Profile の各サーフェスで統一された視覚言語（セクションヘッダ、リスト行、カード、focus ring、empty state）を体験したい。

1. 各サーフェスに共通プリミティブ（セクションヘッダ、リスト行、カード、スクロールバー、focus ring、empty state）が適用される
2. ダーク / ライト両テーマで WCAG AA コントラストが維持される（contrast.test.mjs PASS）

## 機能要件

- **FR-001**: `#app` グリッドを 2 カラム化（`56px 1fr`）し、Command Rail を `"projectbar projectbar" / "rail canvas" / "strip strip"` のレイアウトでドックする
- **FR-002**: Command Rail は既存の操作 ID（`#tile-button` `#stack-button` `#align-button` `#window-list-button` `#add-button` `#op-palette-button` `#update-cta-anchor` `#op-workspace-overview-entry`）と `data-cmd` 属性を維持し、app.js の配線変更を不要にする
- **FR-003**: レールアイテムは 40×40 の ghost ボタン + Unicode シンボルアイコンで構成し、ホバーでフライアウトチップ（ラベル + 実在ショートカット）を表示する（2026-06-20 Update で Board / Logs のレール列挙は撤去された。下記の差異注記を参照）
- **FR-004**: `.op-sidebar-peek` 要素、`html[data-op-sidebar]` 属性管理、operator-shell.js の sidebar hover-reveal ロジックを撤去する
- **FR-005**: `.window-list-panel` は Command Rail 右側にアンカーするポップオーバーへ変更する（2026-06-20 Update で全プロジェクトタブ列挙へ拡張された。下記の差異注記を参照）
- **FR-006**: `window-tabs-renderer.js` のタブデータにエージェント runtime state とエージェント色を伝搬し、各 `.window-tab` に `data-agent-state` / エージェント色を付与、短い英字ラベルの状態ピル要素を描画する
- **FR-007**: タブの × はホバー/フォーカス時のみ表示し、クリックは直接 `close_window` を送信せず確認コールバックを呼ぶ
- **FR-008**: 新規 `window-close-confirm-modal.js` を追加し、タイトルバー × とタブ × の両方を常時確認モーダル経由にする。モジュールは `embedded_web.rs` の `ROOT_JS_MODULE_ASSETS` に登録する
- **FR-009**: 確認モーダルはウィンドウタイトル・エージェント種別・現在状態を表示し、running 時は警告強調する。Cancel デフォルトフォーカス、Esc / バックドロップで取消
- **FR-010**: 常時ヒントバー（`.hint`）を撤去し、操作ガイドを ⌘? オーバーレイへ統合、接続状態をステータス帯に一本化する（接続表示は 2026-06-12 Update でステータス帯 + 接続断オーバーレイの 2 系統となった。下記の差異注記を参照）
- **FR-011**: ボタン体系を primary / ghost / destructive + sm/md サイズに再編し、チローム・モーダル・サーフェス全体へ適用する
- **FR-012**: kbd チップは実在ショートカットのみに使用する（GO / INFO 等の疑似バッジ廃止）
- **FR-013**: `tokens.css` / `typography.css` のトークンは原則変更しない（新コンポーネントも既存トークンペアのみ使用）
- **FR-014**: UI 文言はすべて英語とする
- **FR-015**: ステータス帯ラベルの明確化（WK → WORK、T セルの時計表示明確化）とセルグルーピング整理
- **FR-016**: 空キャンバス時の empty state（最初のウィンドウ追加導線）を追加する
- **FR-017**: 全モーダル / 全サーフェスへ共通プリミティブを適用する（`.modal-shell` 契約・既存 DOM ID は維持）

差異注記（原典内の改訂。いずれも原文どおり転記し、改訂関係をここに記録する）：

- **2026-06-12 Update（origin/develop / PR #3045 との統合判断）**：close 確認ポリシーは「常に確認」を維持し、develop の実行中のみ確認機構（window-close-guard.js）は撤去して Close Guard へ一本化。サーフェス入口ラベルは SPEC-2359（#2359、未判定）FR-392 の3層モデルに準拠し、レールの Work 入口は「Workspace」表記とする（AS-1.3 の「Work」は Workspace に読み替える）。Update CTA はレール内アンカー + バッジが不採用となり、右下固定の CTA（PR #3045 検証済み）を採用（AS-1.5 のレール表示は読み替える）。接続断フルスクリーンオーバーレイ（SPEC-2359 FR-399）を develop から取り込み、接続表示はステータス帯 + オーバーレイの 2 系統とする（FR-010 の「一本化」はヒントバー廃止の意図として維持）。
- **2026-06-20 Update（Command Rail から Board / Logs を撤去）**：Navigate グループは Start Work / Workspace のみとし、Board / Logs のレールアイコンボタンは撤去する（AS-1.3 / FR-003 のレール列挙はこの改訂で読み替える）。アクセス経路は機能削除ではなく、Add Window モーダルの preset、Command Palette、ホットキー ⌘B / ⌘L の 3 経路で維持する。回帰防止として operator-chrome-structure.test.mjs がレール内に `data-cmd="open-board"` / `data-cmd="open-logs"` が存在しないことと 3 経路の残存を assert し、rail item 数の下限は 10 → 8 に変更された。
- **2026-06-20 Update（Windows 一覧を全プロジェクトタブ横断に）**：バッジは `windowMap.size`（mount 済み全タブ）を数える一方、一覧は backend `list_windows` がアクティブタブのみを返し不一致になっていた。AS-1.4 は「開いている全プロジェクトタブのウィンドウ合計」を表示することに改訂され、実装は `appState.tabs[].workspace.windows` 由来の真値（`allProjectWindowIds().length`）を用いる。FR-005 は、ポップオーバーが全プロジェクトタブのウィンドウを列挙し（backend `list_windows_event` を全 `self.tabs` 列挙へ拡張、フロントはタブ所属でグループ化、2 タブ以上ではプロジェクトグループ見出しを出しアクティブタブのグループを先頭に置く、単一タブ時はフラット表示）、非アクティブタブのエントリ選択でそのタブへ切替えてフォーカスすること（クロスタブ focus）に改訂された。データソース整合：バッジは `appState` 由来の真値（`allProjectWindowIds().length`）に統一し、一覧は全タブ列挙へ拡張した `list_windows` を `appState` のタブ所属でグループ化する（既存の request/response 往復は維持し dead code を作らない）。empty state（`updateCanvasEmptyState` の `windowMap.size`）は本改訂の対象外。

### #7007 設計項目からの統合（2026-12-05、バッチ B15）

\#7007 の画面作法の項目（98・126）を統合する。ウィンドウを閉じる操作の確認は本仕様の Close Guard（FR-008・FR-009）が持ち、項目98はそれ以外の操作の確認ダイアログを定める。

- **FR-018**: 割り当て直し・削除・停止などの操作には確認ダイアログを置く。対象は、台帳の「PM に割り当てる」（項目100で廃止されるまでの優先指定の変更・解除を含む）、プロジェクトの自律駆動の停止、候補の削除、接続のサインアウト、更新の再起動して適用、前の版に戻す、とする。ダイアログでは、実行で起きることを実製品の文として出す（例：PM の割り当て直しでは、PM のセッションは新しい担当で再起動すること／会話・判断待ちは gwt 側に保持されていて、そのまま引き継がれること）。設計の根拠は画面の中には書かない。もともと専用の確認画面を持つ操作（実行環境の削除、一時停止、プロジェクトを閉じる、環境変数の削除）はそのまま使う。プロジェクト設定の優先度リストから実行環境を「外す」操作は、実行環境そのものの削除ではなく付け替えが容易なため、ダイアログなしで即時反映とする。ただし項目220・233の補足として、最後の1件の「外す」は無効＋理由表示とし、本項目の「ダイアログなしで即時反映」は残り2件以上のときの扱いとする（PM 専用リストも同じ）（#7007 項目98）
- **FR-019**: 一覧は行全体をクリック（タップ）で詳細を開く形に統一し、「開く」系のボタンは置かない。行の中に別の操作（アイコンボタン／トグル／チェック等）がある場合は、その操作のクリックが詳細遷移と競合しないようにイベントを分ける。押せることが分かる見た目（ホバーでの変化とシェブロン）を付ける。適用範囲は全ての一覧とし、テーマ詳細の配下の課題リストも含む（完了済みを含む全行に同じ導線を持たせ、状態別のボタン（作業へ／判断へ）は補助の近道としてリンクの見た目で残す）。例外としてボタンを残す行：フォルダを開く画面の入力欄の「開く」（入力した場所を開く実行ボタン）、未 Git 化フォルダの行の「開く」（遷移先の画面がまだ無い）、ツール自身の設定を開く「設定を開く」（ツールの設定画面を開く明示の操作）（#7007 項目126）

## 受け入れ基準

- **AC-001**: AS-1.1 — アプリ起動時、左端に 56px の Command Rail が常時表示され、キャンバスはレールの右側で完結する（オーバーレイしない）。
- **AC-002**: AS-1.2 — レールアイテムにポインタを乗せると、ラベルと実在するキーボードショートカットを示すフライアウトチップが右側に表示される。
- **AC-003**: AS-1.3 — Start Work / Work / Board / Logs / Tile / Stack / Align / Windows 一覧 / Add window / Command Palette / Update（利用可能時のみ）が Unicode シンボルのアイコンで表示され、既存のクリック動作がすべて機能する（2026-06-12／06-20 Update による読み替えは機能要件の差異注記に従う）。
- **AC-004**: AS-1.4 — Windows アイテムには開いているウィンドウ数のバッジが表示される（2026-06-20 Update で全プロジェクトタブ横断の合計に改訂）。
- **AC-005**: AS-1.5 — 更新が利用可能になると Update アイテムが出現しパルスで注意を引く（クリックで既存の更新 CTA フローが開く）（2026-06-12 Update で右下固定 CTA に変更）。
- **AC-006**: AS-1.6 — 旧 6px ピークバンドと hover-reveal 動作は撤去される。
- **AC-007**: AS-2.1 — タブ化されたウィンドウの各タブに、エージェント色の左リムと実行状態ピルが表示される。
- **AC-008**: AS-2.2 — 状態ピルは `START` / `RUN` / `IDLE` / `WAIT` / `BLOCK` / `DONE` の短い英字ラベル、色、太めのリムで区別され、連続点滅には依存しない。
- **AC-009**: AS-2.3 — 非アクティブタブでも `BLOCK` 状態が赤で視認できる。
- **AC-010**: AS-2.4 — タブの × はホバー時のみ表示され、誤クリックしにくい。
- **AC-011**: AS-3.1 — タイトルバーの × またはタブの × をクリックすると、ウィンドウタイトル・エージェント種別・現在状態を表示する確認モーダルが開く（実行状態に関わらず常に表示）。
- **AC-012**: AS-3.2 — エージェントが running の場合、モーダルに警告表示（destructive 強調）が出る。
- **AC-013**: AS-3.3 — Cancel（デフォルトフォーカス）/ Esc / バックドロップクリックで閉じずに戻る。Close window（destructive スタイル）で初めて `close_window` が送信される。
- **AC-014**: AS-3.4 — 確認モーダルは既存の focus-trap / `.modal-shell` 契約に従う。
- **AC-015**: AS-4.1 — キャンバス上部の常時ヒントバー（Drag windows | Scroll/drag canvas ...）が撤去され、操作ガイドは ⌘? ホットキーオーバーレイに統合される。
- **AC-016**: AS-4.2 — 接続状態表示はステータス帯の ONLINE セルに一本化される（2026-06-12 Update で接続断オーバーレイが加わり 2 系統）。
- **AC-017**: AS-4.3 — ステータス帯のラベルが明確化される（WK → WORK 等）。
- **AC-018**: AS-4.4 — テーマトグルがコンパクト化され、プロジェクトタブのアクティブ状態が明確になる。
- **AC-019**: AS-4.5 — ウィンドウが 1 つもないキャンバスには、最初のウィンドウ追加へ誘導する empty state が表示される。
- **AC-020**: AS-5.1 — 全モーダルでボタンが primary（画面に 1 つ）/ ghost / destructive の階層に統一される。
- **AC-021**: AS-5.2 — モーダルのヘッダ（kicker + タイトル）とフッタの構造・余白が統一される。
- **AC-022**: AS-5.3 — `.modal-shell` / `.modal-backdrop` のクラス契約と focus guard 動作は維持される。
- **AC-023**: AS-6.1 — 各サーフェスに共通プリミティブ（セクションヘッダ、リスト行、カード、スクロールバー、focus ring、empty state）が適用される。
- **AC-024**: AS-6.2 — ダーク / ライト両テーマで WCAG AA コントラストが維持される（検証方法：contrast.test.mjs PASS）。
- **AC-025**: AS-1.4a（2026-06-20 Update 追加）— 2 つのプロジェクトタブ（例: 2 窓 + 3 窓）が開いているとき、Windows バッジは 5 を表示し、ポップオーバー一覧にも 5 件が出る（件数一致）。
- **AC-026**: AS-1.4b（2026-06-20 Update 追加）— 非アクティブタブのウィンドウをポップオーバーから選択すると、そのタブへ切替わり当該ウィンドウがフォーカスされる。
- **AC-027**: ユーザーがサイドバー（Command Rail）・タブ状態表示・close 確認・全体の視覚品質を視覚確認し、改善を confirmed と判定する（原典 成功基準）。
- **AC-028**: `bash scripts/run-frontend-unit-tests.sh` 全 PASS（contrast / chrome-structure / renderers 含む）（原典 成功基準）。
- **AC-029**: `bash scripts/check-frontend-bundle.sh` PASS（原典 成功基準）。
- **AC-030**: `cargo test -p gwt-core -p gwt --all-features` PASS / `cargo clippy --all-targets --all-features -- -D warnings` PASS（原典 成功基準）。
- **AC-031**: Playwright suite が更新済み仕様で PASS（視覚回帰ベースラインは意図的変更として再生成）（原典 成功基準）。
- **AC-032**: ダーク / ライト両テーマ + `prefers-reduced-motion` + forced-colors で表示が破綻しない（原典 成功基準）。
- **AC-033**: 割り当て直し・削除・停止等の対象操作に確認ダイアログが出て、実行で起きることが実製品の文で表示され、専用の確認画面を持つ操作と優先度リストから実行環境を「外す」操作（最後の1件は無効＋理由表示）の扱いが項目98の定めどおりである。（検証方法：各操作の実行確認）（#7007 項目98）
- **AC-034**: 全ての一覧で、行全体のクリック（タップ）で詳細が開き、「開く」系のボタンが例外の3件を除いて無く、行の中の別操作のクリックが詳細遷移と競合しない。（検証方法：各一覧の表示と操作確認）（#7007 項目126）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- operator-design-system（#2356）：本仕様が引き継ぐデザイン言語の確立元。
- その他の参照（front matter の depends_on には入れない）：Issue #2704（modal focus guard、`.modal-backdrop` 契約）、Issue #2698（project tabs renderer）、#2008 Canvas ワークスペース（未判定。window tabs renderer の出自）、repository-browser-window（#2009、File Tree surface）、knowledge-bridge-window（#2017、`.op-drawer` パターン）、#2359 Workspace / Start Work（未判定。入口ラベルと接続断オーバーレイの出自）。

## 変更履歴

- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B15 として、項目98・126 を統合し、FR-018・FR-019・AC-033・AC-034 を追記した。対応表は specs/MIGRATION.md を参照。
- v1（2026-12-04、#8148）：Issue #3038 から転記。受け入れシナリオと成功基準へ AC 番号を付番した。
- v2 r1（2026-12-08、#8149）：原典（Issue #3038 のコメント 4755929626）と箇条単位で照合し、切り詰められていた受け入れ基準 2 件（AC-005・AC-015）の文面を原典の全文へ差し替えた（AC-005 は「クリックで既存の更新 CTA フローが開く」、AC-015 はヒントバーの文言の括弧書きが落ちていた）。機能要件の差異注記（2026-06-20 Update、Windows 一覧）に、落ちていた「データソース整合」の箇条を原文で追記した。追加 0 件。
