---
id: terminal-emulation
title: ターミナルエミュレーション — vt100 レンダリング、scrollback、選択
area: terminal
version: 5
revision: 3
status: current
depends_on: []
issues:
  - 1919
supersedes_issues:
  - 1919
---

# ターミナルエミュレーション — vt100 レンダリング、scrollback、選択

> 転記注記：出典は Issue #1919 のコメントに格納された SPEC 本体（2026-11-13 統合版、issuecomment-6858689951／6858690364）であり、後続 Issue（#3350、#4104、#6693、#6730、#6860、#7221）による追補を含む。原典には冒頭の Web terminal 節と本体とで FR／SC／NFR の番号が重複していたため、冒頭節の基準は次のとおり付け替えた（内容は変更していない）：冒頭 FR-001〜FR-003 → FR-013〜FR-015、冒頭 SC-001・SC-002 → AC-041・AC-042、冒頭 NFR-001 → NF-010。本体の SC-001〜SC-040 は AC-001〜AC-040 へ、追補の SC-005f〜SC-005i は AC-043〜AC-046 へ対応づけた。本体の NFR は NF-001〜NF-009 へ対応づけた（NFR-002a→NF-003、NFR-004a→NF-006、NFR-004b→NF-007 を含む）。追補由来の FR-003p〜FR-003t、FR-4104、FR-6693-1／2、FR-6730-1〜3、FR-6860、FR-7221 は原典の ID をそのまま保持した。 原典の ID なしの規範的な箇条のうち、注記節（2026-04-16 Web terminal copy note の overlay text の項、2026-05-07 Web terminal paste note、2026-04-23 Windows shim input regression note、2026-06-01 Windows Ctrl+C selection copy amendment）の 13 件は FR-020〜FR-032 として付番し、原典の文面のまま収録した（v2 r1）。2026-05-10 追記の追加受け入れシナリオ (US-1) 2 件、2026-07-27 Amendment（Issue #3350）の US-6 とその受け入れシナリオ 5 件、同 Amendment のエッジケース 3 項と Out of Scope / Related Artifacts 2 項は、付番せずに「振る舞い」と「対象外」へ原典の文面のまま置いた。

## 目的と対象範囲

ターミナルエミュレーション（vt100 レンダリング、scrollback、選択、URL 検出、alt-screen）の振る舞いを定義する。対象は、レンダラー層（`vt100::Parser` と `renderer.rs`）と、セッションペイン／GUI terminal surface のインタラクション層（scrollback 操作、選択コピー、URL オープン）の両方である。

境界：terminal emulation は viewport、scrollback、rendering、selection、URL hit-testing、alt-screen behavior の owner を維持する。それを支える host terminal lifecycle と raw input normalization は terminal runtime 境界が提供し、workspace shell 統合は #1920 の owner である。本 SPEC は、その runtime 契約を消費する user-visible な scrollback／viewport behavior、alternate-screen scroll behavior、leaked SGR mouse normalization outcome の owner を維持する。

移行注記（2026-04-15）：#2008 が native/browser GUI canvas における terminal window surface の owner になる。本 SPEC は terminal runtime contract、PTY lifecycle、scrollback semantics、transport 互換性の owner として維持する。ratatui／`gwt-tui` 固有の描画要件は、移行支援や CLI fallback を除いて product frontend requirement ではない。Shell runtime bootstrap は #1920、agent launch semantics は #1921 が owner であり、GUI 側の copy／selection／link-open surface は #2008 から本 SPEC の terminal contract を利用する。Web／xterm.js terminal windows も本 SPEC の copy contract を利用する（2026-04-16 注記）。

原典の状態記録：フェーズは implementation。US-1（P0）部分実装済み、US-2（P0）未実装、US-3（P1）未実装、US-4（P1）未実装、US-5（P2）レンダラー層のみ検証済み。冒頭節の US-1（Web terminal live rendering stability、P0）は in-progress。

## 対象外

- snapshot の完全復元のための新しい snapshot protocol または consumer の direct-state restore の導入（#3350 追補の範囲外事項）。
- wire event／base64 payload schema の変更、xterm parser 実装の fork、snapshot acknowledgement protocol の追加（2026-07-27 追補の対象外事項）。
- PTY spawn 時の初期 geometry handshake は Issue #2923、snapshot / geometry sync の性能最適化は Issue #3351 が所有する。（原典「2026-07-27 Amendment: Semantic terminal snapshot fidelity (Issue #3350)」の Out of Scope / Related Artifacts）
- 本追補は `TerminalSnapshot` event schema を変更せず、Issue #3350 の correctness repair のみを扱う。（原典「2026-07-27 Amendment: Semantic terminal snapshot fidelity (Issue #3350)」の Out of Scope / Related Artifacts）

## 用語

- **semantic snapshot**：terminal 状態を fresh consumer へ再構築するためのスナップショット。その normative state は current visible cell、current cursor、pending-wrap、active attributes、active screen、interaction mode とする。
- **ペインローカルなメモリ内キャッシュ**：ペインの生存期間中だけ保持される scrollback／スナップショット履歴。永続化されない。

## 振る舞い

### US-1（冒頭節）: Web terminal live rendering stability（P0）

開発者として、GUI の shell／agent window が VS Code に近い安定した terminal surface として表示されてほしい。それにより resize、scroll、copy、wide glyph、burst output の日常操作で表示が揺れない。

1. Shell／Claude／Codex／Agent window が同じ GUI terminal surface を使っているとき、PTY output が連続して到達しても、xterm.js が live rendering の唯一の正本として描画し、出力ごとの geometry fit は発生しない。
2. GUI が network access のない環境で起動するとき、terminal window を開くと、xterm.js と addon-fit と stylesheet は embedded local asset route から読み込まれ、CDN へ依存しない。
3. terminal window を resize、minimize、restore するとき、PTY resize と xterm fit は window visibility／size transition によって発生し、通常 output burst では geometry が揺れない。同じ端末をスマートフォンで使っている間は、mobile-remote-access FR-030 の大きさで描く。

### US-1: ANSI カラーおよび属性を完全にサポートしたエージェント出力の表示（P0）

1. ANSI 256 色エスケープシーケンスを含む PTY 出力は、すべての Named、Indexed、RGB カラーが正しく表示される。
2. bold、italic、underline、strikethrough 属性を含む PTY 出力は、各属性が視覚的に区別できる。
3. 高速な PTY 出力（毎秒 1000 行以上）でもフレームが 1 つも落とされず、最終的にすべての内容が見える。
4. vt100 セルが emoji presentation sequence や zero-width joiner を含む複数 codepoint の grapheme cluster を保持している場合、先頭 codepoint だけへ切り詰めず、その grapheme cluster 全体を維持する。
5. 可視セッションペインの幅が vt100 画面幅より狭く、ワイド文字の trailing cell が可視右端の外側へはみ出す場合、半分だけ見える glyph を描かず、その右端セルを空白のまま保つ。
6. フルスクリーン再描画中に CJK などのワイド glyph が前フレームの非空 trailing cell を上書きする場合、その trailing cell を明示的にクリアし、右半分に stale text を残さない。
7. ワイド glyph の trailing cell クリアが必要な場合、更新順は trailing clear が visible glyph より先でなければならず、crossterm backend が空白を後描きして一時的な余分なスペースを表示しない。
8. terminal の可視行が右端に収まらないワイド glyph を含んだまま pane 幅 shrink、再接続時の snapshot 取得、または geometry 同期を受ける場合、continuation cell を失った invalid wide glyph を残さず、はみ出した glyph を落として後続の erase／redraw／snapshot で panic しない。

追加受け入れシナリオ（US-1。原典「2026-05-10 追記: GUI snapshot replay と scrollback の SGR 保持」、原典の文面のまま）：

1. Given pane に色付き出力 (例: `git diff --color=always`、`ls -G`、agent の colored prompt) が蓄積されている、When GUI が tab 切替 / focus cycle / WebSocket reconnect で TerminalSnapshot を replay する、Then 既存セルの foreground / background color、bold、italic、underline、inverse などの SGR 属性が保持され、画面全体がデフォルト色に潰れない。
2. Given pane が 1 画面分を超える色付き出力を保持している、When ユーザーが scrollback を上へスクロールする、Then 過去行も SGR 属性込みで復元される (xterm.js が plain text として描画する状態にならない)。

### US-2: ターミナル履歴のスクロール（P0）

1. 1 画面を超える出力を持つセッションでマウスホイールで上にスクロールすると、より古い出力が見える。
2. scrollback バッファが最大容量（10,000 行）の場合、新しい出力が到着すると最も古い行から先に退避される。
3. 上にスクロールしている状態で新しい出力が到着しても、スクロール位置に留まる（自動ジャンプしない）。
4. セッションが画面に収まるよりも多い履歴を持つ場合でも、垂直スクロールバーや gutter は表示されず、ターミナル内容はペインの全幅を使用し続け、スクロール位置は依然として更新される。
5. ホストターミナルが Terminal.app である場合、gwt が alternate screen に入りユーザーがセッションペイン上でトラックパッドを使ってスクロールすると、そのジェスチャはホストターミナルによってカーソルキーに変換されずにスクロール入力として gwt に届く。
6. Terminal.app が 2 本指ジェスチャをホイールイベントではなく右ボタンドラッグイベントとして報告する場合、ドラッグがセッションペイン上を垂直方向に動くと、gwt はその動きを scrollback ナビゲーションにマップする。
7. ペインが vt100 行 scrollback を蓄積せずにフルスクリーン UI を再描画する場合、可視ビューポートが複数フレームにわたって垂直に進行した後に上方向にスクロールすると、直近の過去のビューポートが gwt のペインローカルなメモリ内キャッシュから見える。
8. 古いメモリ内スナップショットを閲覧している最中に新しい出力が到着しても、最新フレームに戻るまでその古いフレームに留まる。
9. Terminal.app がパース済みマウスイベントではなく SGR マウスレポートをリークする場合、そのシーケンスはマウス入力として消費され、リテラルな `[<...M` テキストとしてセッションペインに描画されない。
10. ホストターミナルが 1 回のトラックパッドジェスチャで連続するホイールイベントのバーストを送出する場合、gwt は次の再描画の前にバースト全体を適用し、スクロールが反応的であり続け、境界の非スクロール入力が保持される。
11. ペインがスナップショットベースの scrollback を使用している場合、スクロールバーの装飾は現れず、可視ターミナル内容は依然としてペインの全幅を使用する。
12. 1 回のイベントループドレインの中で複数の PTY リーダーチャンクとしてフルスクリーンペイン再描画が到達する場合、scrollback レビュー中に部分的に描画された中間状態を露出する代わりに、その通過における最終的にドレインされたフレームのみを保持する。
13. フルスクリーンペイン再描画がビューポートを進めずに同じ可視行を上書きまたはクリアする場合、新しい VT 解釈フレームは（差分がある場合）区別可能な履歴として保持され、古いクリア済み行は可視フレーム内に表示されない。
14. 直前のフルスクリーンフレームが視覚的にブランクであり、次のフレームが下部の行付近にのみ内容を導入する場合、先頭のブランク履歴が刈り込まれ、最古のフレームにスクロールしても空のファントム画面が現れない。
15. 過去のスナップショットに古いブランクフレームが既に含まれており、より新しいフレームが可視テキストを含む場合、先頭のブランクフレームが刈り込まれ、最古の位置までスクロールしても意味のある内容が表示される。
16. スナップショットベースの scrollback がライブフォロー中、1 ステップ上にスクロールすると、gwt は履歴モードに入り、より古いフレームを飛ばすのではなく直前のスナップショットに着地する（1 ステップ移動）。
17. リークした SGR ホイールシーケンスが文字間の小さな遅延を伴って到着する場合、シーケンス全体がマウス入力として消費され、リテラルな `[<...M` テキストとして現れない。
18. Terminal.app ペインがフォーカスされておらず、ホストが SGR ホイールシーケンスをリークする場合、gwt はシーケンスをマウスイベントに正規化し、リテラルなエスケープフラグメントを転送する代わりにセッションをフォーカス＋スクロールできる。
19. フルスクリーン再描画がオーバーラップ行を変更する場合（例：ヘッダ／ステータスの churn）、結果として得られる可視 VT フレームが前のフレームと異なるなら、gwt はオーバーラップヒューリスティックに依存せずにそのフレームを新しいスナップショットとして記録する。
20. ペインが既存のメイン画面の行 scrollback を持っており、その後 alternate screen に入る場合、alternate-screen 出力を閲覧しながらのスクロールでは、古いメイン画面の行 scrollback ではなく、可視の alternate-screen フレームに対してスナップショットベースの履歴を使用する。
21. scrollback 操作、URL ヒットテスト、選択コピー、ターミナルレンダリングが 1 つのペイン内で行われる場合、ビューポートが動いても、それらすべてが別個のライブ／スナップショットソースを混在させる代わりに、同じキャッシュされた可視サーフェスに対して解決する。
22. Claude／Codex エージェントペインが動作しており 1 画面を超える PTY 出力を持つ場合、直近履歴を上方向にスクロールすると、gwt は VT 由来のメモリ内キャッシュのみを読み、セッションログ由来のテキストに切り替えない。
23. Claude／Codex エージェントペインが ANSI スタイル付きテキストを出力する場合、そのメモリ内履歴をスクロールしても、色およびテキスト属性は到達可能なキャッシュ全体を通じて可視のまま保たれる。
24. Claude／Codex エージェントペインが起動、ブランク、またはステータスフレームをインプレースで再描画する場合、vt100 行 scrollback が存在するなら、gwt はターミナル風の行 scrollback キャッシュを優先し、上書きされた一時画面が独立した履歴エントリとして現れないようにする。
25. Claude／Codex エージェントペインがフルスクリーンフレームをインプレースで再描画し、vt100 行 scrollback がゼロのままである場合、直近履歴のスクロールでは、scrollback を完全に失う代わりに同じペインローカルなメモリ内フレームキャッシュにフォールバックする。
26. Claude／Codex エージェントペインが閉じた、または gwt が再起動した場合、ペインが再び開かれても過去の scrollback はセッションログから復元されず、履歴は新鮮な PTY 出力から開始する。
27. 古いターミナル履歴を閲覧している状態で PTY に転送されるキーを押すと、gwt はその入力を送信する前にビューポートをライブに戻す。
28. エージェントペインが SGR マウスレポートをネゴシエートしていない場合、マウスホイールまたは Terminal.app の右ドラッグフォールバックでスクロールしても、gwt はそのジェスチャをペインローカルな scrollback に留め、カーソルキー PTY 入力を合成しない。
29. Codex スタイルのエージェントペインがフルスクリーンを垂直 1 行シフトで再描画するが vt100 行 scrollback はゼロのままである場合、gwt はその再描画シフトをローカル行履歴に昇格させ、PTY キーボード注入なしで行単位のスクロールが維持される。
30. 古いスナップショットベースのエージェントフレームを閲覧している最中に新しい PTY 出力が到着し、その再描画が行履歴エントリを生成するようになった場合、gwt はユーザーが明示的にライブフォローに戻るまで選択されたスナップショットを表示し続ける。
31. Codex スタイルの再描画が同じ垂直シフトを保つが、進捗またはスピナーの churn によりフレーム間の連続したオーバーラップが途切れる場合、スパースな同一オフセットマッチでそのシフトを示すことができれば、gwt はスナップショット全体を 1 ステップ進める代わりにローカル行履歴を導出する。
32. gwt が Codex エージェントセッションを起動する場合、Codex CLI は alternate screen ではなく CLI のインラインな scrollback 保持モードで動作し、PTY 出力が通常の行 scrollback セマンティクスを保持する。
33. `Esc` プレフィックスの入力シーケンスが実際には SGR マウスレポートでない場合、gwt が SGR 正規化を中止すると、バッファされたキーは元の順序で下流の入力処理に再生される。
34. Terminal.app の右ドラッグスクロールがセッションペイン上で開始される場合、マウスアップがペインの外に着地するか、アクティブセッション／フォーカスがターミナルから離れると、gwt はドラッグアンカーをクリアし、後続の操作が古いスクロール状態を継承しないようにする。

### US-3: ターミナル出力からのテキスト選択とコピー（P1）

1. ターミナル出力が可視であり、ターミナルペインが既にフォーカスを持っている状態で、ユーザーが左マウスボタンでドラッグし、イベントがローカル選択パスに留まると、選択された領域が反転表示でハイライトされ、マウスボタンを離すとシステムクリップボードにコピーされる。
2. ターミナルペインがフォーカスされていない状態で、ユーザーがアクティブなターミナルコンテンツ領域内で左クリックすると、gwt はフォーカスを移すのみで、そのクリックで新しい選択やクリップボード書き込みを開始しない。
3. 既存のターミナル選択が存在する状態で、ユーザーが別のペインをクリックしてフォーカスを移すと、その前の選択は新しいペインがフォーカスを取る前にクリアされる。
4. 選択が行 scrollback またはスナップショットベースの履歴にまたがる場合、ユーザーがドラッグ選択を離すと、コピーされるテキストは現在表示されているビューポートサーフェスから解決される。
5. ホストターミナルが macOS で `Cmd+C` または Linux／Windows で `Ctrl+Shift+C` を転送し、ターミナル選択が存在する状態で、ユーザーがそのショートカットを押すと、gwt は明示的ショートカットパスでも選択テキストをコピーできる。
6. エージェントペインが PTY マウスレポートを有効にしている状態で、ユーザーがローカル選択バイパス修飾キーなしで左クリックまたはドラッグすると、gwt はマウスイベントを PTY に転送し、ローカル選択コピーをトリガしない。

Web terminal の copy contract（2026-04-16 注記）：primary copy path は drag selection 後の mouse release とし、selection がない focus-only click は copy を発火しない。Windows／Linux では `Ctrl+Shift+C` を selection copy の補助経路として残し、`Ctrl+C` は PTY／agent interrupt のままとする。

### US-4: ターミナル出力の URL をクリックしてブラウザで開く（P1）

1. ターミナル出力が URL（http:// または https://）を含むと、URL テキストが下線付きになる。
2. 検出された URL が可視であるとき Ctrl+クリックすると、デフォルトブラウザが URL を開く。
3. ターミナル出力が同じ行に複数の URL を含む場合、各 URL が独立してクリック可能になる。
4. URL が 2 つのターミナル行にまたがる場合、完全な URL が認識されクリック可能になる。

### US-5: Alt-Screen バッファを使用する TUI アプリの実行（P2）

1. TUI アプリ（例：vi）が gwt セッション内で起動され alt-screen モードに入ると、メイン scrollback が保持され、alt-screen の内容がレンダリングされる。
2. TUI アプリが alt-screen モードを終了しメイン画面が復元されると、元の scrollback 内容が無傷である。
3. TUI アプリがカーソル移動および画面クリアを使用する場合、表示がネイティブターミナルの挙動と一致する。

### US-6: 開発者が再接続や tab 切替後も同じ端末状態へ戻れる（P0、#3350 追補。受け入れシナリオは原典の文面のまま）

開発者として、Codex / Claude Code / shell の TUI を操作中に tab 切替、focus cycle、dock / detach、WebSocket reconnect が起きても、直前の画面・履歴・cursor・active screen を壊さず復元したい。

1. Given PTY output が cursor movement と erase を使って同一行を更新している、When `TerminalSnapshot` を新しい xterm parser へ replay する、Then 文字の重複・連結・消し残りがなく、backend vt100 の最終可視 cell と一致する。
2. Given normal screen に bounded scrollback と現在の可視行がある、When snapshot を replay する、Then scrollback と可視行の境界で重複せず、soft-wrap・wide character・SGR 属性を含む semantic state が復元される。
3. Given application が alternate screen を active にしている、When snapshot を replay する、Then replay 後も alternate screen が active で現在の TUI frame と cursor が表示され、normal screen の履歴は alternate frame に混入しない。
4. Given input mode、cursor visibility、title 等の replay 対象 mode が変更されている、When snapshot を replay する、Then現在の端末 interaction に必要な mode が復元される。
5. Given live stream の末尾が不完全な UTF-8 sequence で終わった直後に snapshot replacement が届く、When frontend が snapshot を置換する、Then過去の streaming decoder state を混ぜず、snapshot 先頭に replacement character を生成しない。

### US-7: 開発者が連続 snapshot 中も最新の terminal state を復元できる（P0、#3350 追補）

開発者として、live output と複数 snapshot が短時間に交差しても、最新 snapshot より古い byte が復元後の画面へ混入せず、最新境界後の live output だけがその後に続く terminal を使いたい。

1. live output または snapshot A が parser の非同期 write queue で未完了であるとき snapshot B を受信すると、既発行 write の完了境界を待ってから reset／B を適用し、A の state を B の後へ混入させない。
2. snapshot A の適用中に snapshot B または empty snapshot を受信すると、A の parser write が完了した時点で B を latest snapshot として再度 reset から適用し、empty snapshot なら空の復元 state を確定する。
3. latest snapshot receipt 後に live output が届くと、latest snapshot の parser write が完了した時点でその live output を snapshot 後に順序どおり適用する。
4. snapshot 適用待ちの terminal runtime が teardown された場合、parser callback が後着しても破棄済み runtime を再生成・更新しない。
5.（Phase 16B 追加）malformed snapshot または consumer の同期失敗が発生し snapshot replay を継続できない場合、失敗 snapshot を破棄して ordering latch を解放し、後続の valid snapshot または live output を処理できる状態へ復旧する。

### 後続 Issue による追補のユーザーストーリー

- #4104：Windows の利用者は、agent terminal の可視行をドラッグした範囲と同じ内容をコピーできる。
- #6693：Codex／Claude Code／shell の利用者は、mouse tracking が有効でも端末の保持済み履歴をホイールでレビューし、範囲を選択してコピーできる。
- #6730：Codex／Claude Code terminal users can review at least 1,000 retained output lines after tab switches, resize and GUI reconnect.

### エッジケース（原典の記録）

- PTY 出力がストリームの途中で不完全／不正な ANSI エスケープシーケンスを含む。
- ターミナル幅を超える極端に長い行（10,000 文字超）。
- PTY に誤って書き込まれたバイナリデータ（非 UTF-8 バイト）。
- scrollback バッファ境界：ちょうど 10,000 行で高速な新出力が続く状態。
- 可視 session pane が一時的に vt100 画面幅より狭く、ワイド文字の trailing cell だけが可視領域外へ押し出される状態。
- 特殊文字（括弧、クエリ文字列、フラグメント）を含む URL。
- 退避されようとしている scrollback バッファの末尾にある URL。
- ワイド（CJK）文字を含む領域にまたがるマウス選択。
- 狭いターミナルでスクロールバーの装飾を取り除いたときに、折り返しテキストのレイアウトまたはカーソル配置を壊さないこと。
- 可視履歴内で選択を開始し、追加のスクロール移動の後に終了する場合でも、意図した範囲をコピーできる。
- gwt セッションがバックグラウンド化された後に alt-screen アプリが出力を送信する。
- スナップショット履歴が存在する状態でペインが閉じられる。ペインを再度開いた場合、ライブ出力のみから開始する。
- snapshot 取得時点が normal / alternate screen のどちらでも、active screen と cursor state を一意に復元できること。（原典「2026-07-27 Amendment: Semantic terminal snapshot fidelity (Issue #3350)」のエッジケース）
- scrollback 上限を超えた履歴は既存の bounded policy に従い切り詰めるが、raw line と formatted grid の文字列比較による overlap 推測は行わないこと。（原典「2026-07-27 Amendment: Semantic terminal snapshot fidelity (Issue #3350)」のエッジケース）
- incomplete UTF-8 は live stream 内では次 chunk へ継続できるが、snapshot replacement は独立した byte stream として decode すること。（原典「2026-07-27 Amendment: Semantic terminal snapshot fidelity (Issue #3350)」のエッジケース）

## 機能要件

- **FR-001**: `vt100::Parser` は生の PTY バイトを、セルレベルの色および属性データを持つ画面バッファに処理する。
- **FR-001a**: backend が frontend へ送る `TerminalSnapshot` payload は vt100 SGR を保持した形式 (vt100 `Screen::contents_formatted()` 相当) でシリアライズしなければならない。`Screen::contents()` 等の plain-text API を使った serialize は禁止する。これにより xterm.js 側で `terminal.write` するだけで色 / 装飾を含む元のセル状態が再現できる。
- **FR-002**: `renderer.rs` は vt100 セルを ratatui `Buffer` に変換し、色マッピングは Named を Named、Indexed を Indexed、RGB を Rgb とする。
- **FR-003**: scrollback バッファはペインあたり最大 10,000 行を保持し、設定で変更可能である。（一部置き換え、2026-12-26 に明記：さかのぼれる行は 1 つの端末につき 5,000 行で固定する。設定では変えられない。削除せず明記して残す）
- **FR-003a**: ペインの可視画面が vt100 行 scrollback を露出しない場合、gwt はそのペインの生存期間中、直近の可視ビューポート状態をペインローカルなメモリ内リングバッファに保持する。
- **FR-003b**: エージェントペインの scrollback キャッシュはメモリ内にエフェメラルのまま保たれ、ペインが閉じられると破棄される。
- **FR-003c**: Claude／Codex エージェントペインについて、gwt はセッションの `jsonl` またはセッションログファイルから実行時 scrollback をハイドレートしない。scrollback ソースはライブ PTY 由来のメモリ内キャッシュのみである。
- **FR-003d**: エージェントペインの scrollback は、到達可能なメモリ内履歴全体を通して VT 由来の色およびテキスト属性を保持する。
- **FR-003e**: Claude／Codex エージェントペインについて、gwt は正規化された行ベースのターミナルバッファからの直近 scrollback を優先する。これにより、行履歴が存在するときにビューポートを上書きするクリア／再描画／起動画面が独立した scrollback エントリとして現れない。
- **FR-003f**: Claude／Codex エージェントペインが vt100 行 scrollback を進めずにフルスクリーン内容を再描画する場合、gwt はセッションログやトランスクリプト再構築ではなく同じペインローカルなメモリ内スナップショット履歴にフォールバックする。
- **FR-003g**: エージェントペインの行 scrollback 容量は標準のターミナル行履歴制限よりも大きく、同時にそのペインの生存期間中メモリ内にエフェメラルのままである。
- **FR-003h**: エージェントペインが閉じられた、または gwt が再起動した場合、過去の scrollback は破棄され、永続化されたセッションアーティファクトから再構築されない。
- **FR-003i**: Codex の起動は CLI のインライン scrollback 保持モード（`--no-alt-screen`）を要求しなければならない。これにより gwt は fullscreen alternate-screen の再描画のみの出力ではなく通常の PTY 行 scrollback を受け取る。
- **FR-003j**: scrollback ring buffer (`scrollback.rs` 等) は行を「plain text + wrap flag」だけで保持してはならず、SGR 属性を含む cell 表現として保持し、scrollback replay 時に元の色 / 装飾を再構成できなければならない。FR-003d (エージェントペインの色保持) は gwt-tui だけでなく GUI xterm.js の scrollback replay 経路にも適用する。
- **FR-003k**: `TerminalSnapshot` は vt100 parser が解析済みの cell、cursor、wrap、attribute、mode state から生成しなければならない。raw PTY fragment を newline 単位で保存・再送し、CSI final byte の allowlist で意味を推測する方式を snapshot の正本にしてはならない。
- **FR-003l**: semantic snapshot は bounded normal-screen scrollback と current primary screen を重複なく直列化し、cursor movement、erase、soft-wrap、wide character、SGR を replay 後の同一 cell state として再構築しなければならない。
- **FR-003m**: alternate screen が active な場合、snapshot は normal-screen state と alternate-screen activation / current frame を区別して再構築し、replay 後の active screen と cursor を維持しなければならない。
- **FR-003n**: frontend の snapshot replacement は live output の streaming `TextDecoder` state を破棄し、snapshot を独立 stream として decode した後、後続 live output 用 decoder を fresh state から再開しなければならない。
- **FR-003o**: wire event と base64 byte payload schema は維持する。既存 consumer に新しい snapshot protocol version の解釈を要求してはならない。
- **FR-003p**: semantic snapshot の current visible cell、current cursor、pending-wrap、active attributes、active screen、interaction mode は saved cursor state より優先しなければならない。distinct saved cursor／attributes と blank-cell pending-wrap が同時に存在し標準 byte stream で双方を表現できない場合に限り saved state を best-effort とし、current blank cell を literal space へ変換してはならない。（#3350 追補）
- **FR-003q**: frontend snapshot replacement は xterm parser の既発行 asynchronous write が完了する ordering boundary を設け、その境界後に reset と latest snapshot replay を実行しなければならない。（2026-07-27 追補、#3350）
- **FR-003r**: snapshot replay 中の追加 snapshot は latest-wins とし、境界後 live output は latest snapshot replay 完了まで deferred にしてから順序どおり再開しなければならない。empty snapshot と runtime teardown も同じ ordering contract に従う。（2026-07-27 追補、#3350）
- **FR-003s**: snapshot decode／reset／write／completion effect の失敗は per-runtime ordering latch を永久保持してはならない。失敗 snapshot を隔離し、current runtime なら後続 snapshot を優先して再開し、無ければ境界後 live output を解放しなければならない。（Phase 16B 追補、#3350）
- **FR-003t**: semantic snapshot は現在の grid 幅より広い retained scrollback row について、保存されている全 cell を欠落なく直列化しなければならない。visible drawing rows の narrow resize safety、bounded history、wire/schema、current cursor continuation は維持する。（2026-07-28 追補、#3350）
- **FR-004**: マウスホイールおよびトラックパッドのスクロールは、ターミナルペインがフォーカスを持っている間は常に有効である。
- **FR-004a**: ターミナル履歴に対して垂直スクロールバーや右端の gutter はレンダリングされない。可視ターミナル内容は常にペインの全幅を使用する。
- **FR-004b**: 起動時に gwt は、その alternate-screen セッションに対してホストターミナルの alternate-scroll モードを無効化し、Terminal.app のトラックパッドジェスチャが gwt のマウススクロール処理に到達するようにする。
- **FR-004c**: Terminal.app がトラックパッドの動きをセッションペイン上の `Down/Drag/Up(Right)` として報告する場合、gwt は垂直ドラッグデルタを scrollback の動きとして解釈し、左ボタンのテキスト選択には影響を与えない。
- **FR-004d**: 外部ターミナルが SGR マウスレポートをエスケープキーシーケンスとしてリークする場合、gwt は PTY 転送前にそれをマウス入力に正規化する（または飲み込む）。これによりリテラルなマウスレポートテキストがペイン内にエコーされない。
- **FR-004e**: 外部ターミナルのキュー内で既に待機している連続ホイールイベントは、次のレンダリングパスの前に制限付きバーストとしてドレインされる。これにより 1 つのジェスチャが生のホイールイベントごとに 1 回のフル再描画を強制しない。
- **FR-004f**: SGR マウスリーク正規化は文字間非アクティブタイムアウトセマンティクスを使用する。これにより適度に遅延したシーケンスのフラグメントでも 1 つのマウスイベントとして再構築され、部分的なリテラルテキストがリークしない。
- **FR-004g**: SGR リーク正規化は現在のターミナルフォーカス状態に依存せず適用される。これによりリークしたホイールレポートがマウスイベントにリカバーされ、セッションフォーカスの引き渡しおよびスクロールをトリガできる。
- **FR-004h**: `Esc` プレフィックスのシーケンスが SGR マウスレポート構文に一致しなくなった場合、gwt はバッファされた入力を下流のキー処理に対して元のキー順序で再生する。`Esc` を後続のキーの後ろに並べ替えない。
- **FR-004i**: Terminal.app の右ドラッグフォールバック状態は、ドラッグがアクティブセッションペイン外で終了したとき、またはフォーカス／アクティブセッションがターミナルから離れたときにクリアされる。これにより古いドラッグアンカーがペイン間で漏れない。
- **FR-005**: ライブフォローモードは新しい出力時に自動的に最下部までスクロールする。ユーザーが上にスクロールすると解除される。
- **FR-005a**: ビューポートの動きは、レンダリングされたスクロールバーのサムや gutter に依存せず正しく動作する。
- **FR-005b**: ユーザーが古いスナップショットベースのフレームを閲覧している間、新しい出力は履歴キャッシュに追記される。ユーザーが最新フレームまで下にスクロールするまで、ビューポートを強制的にライブへ戻さない。
- **FR-005c**: スナップショットベースの履歴はスクロールバー溝を確保しない。ペインの全幅はターミナル内容に使用できるままであり、ビューポートナビゲーションは引き続き機能する。
- **FR-005d**: 同じイベントループパスでドレインされた PTY 出力チャンクは、アプリ更新パスに入る前にセッションごとに結合される。これによりスナップショットベースの scrollback は PTY リーダーチャンク境界ではなくレンダリングされたフレームを追跡する。
- **FR-005e**: スナップショットベースの履歴は、区別可能なすべての VT 解釈可視フレームを保存する。インプレース再描画および clear+redraw の更新は、結果フレームが最新のキャッシュと異なる場合に履歴フレームとして追記される。
- **FR-005f**: スナップショットの追記判断は最終的な VT 画面状態に基づく（生の PTY チャンク境界やオーバーラップヒューリスティックではない）。連続する同一フレームは重複排除される。
- **FR-005g**: スナップショットベースの履歴は、新しい非ブランクフレームが存在する場合は常に先頭のブランクフレームを刈り込む。これにより到達可能な最古のビューポートが空のファントムフレームにならない。
- **FR-005h**: ライブフォローからのスナップショットスクロールナビゲーションは正確な 1 ステップのデルタを適用する。ライブからの最初の上方ステップは、1 つ飛ばしのオフバイワンなしに `latest - 1` に着地する。
- **FR-005i**: フルスクリーンペインのスナップショット進行はビューポートシフトのオーバーラップスコアリングを必要としない。区別可能な可視フレームはスナップショット scrollback を通じてレビュー可能なままとなる。
- **FR-005j**: alternate screen がアクティブな間、メイン画面の行 scrollback が存在していてもスナップショットベースの scrollback が主な履歴ソースとなる。
- **FR-005k**: セッションビューポート操作は 1 つのキャッシュベースの可視サーフェス API 経由でルーティングされ、レンダラー／URL 検出／選択コピーはすべて同じサーフェスを消費する。
- **FR-005l**: アクティブな PTY に転送されるキー入力は最初にセッションビューポートをライブフォローに戻す。これによりコマンド入力が古い履歴ビューポートに取り残されない。
- **FR-005m**: PTY マウススクロールを明示的にネゴシエートするエージェントペインは、ホイール／トラックパッドのスクロール入力を gwt ローカル scrollback ではなく PTY を通して受け取る。これによりエージェントが再描画およびスクロール状態の真の情報源であり続ける。
- **FR-005n**: PTY 所有のスクロールパスを含めて、gwt はターミナルまたはエージェントペインのためのローカルスクロールバーオーバーレイを決してレンダリングしない。
- **FR-005o**: 結合された 1 つの PTY ペイロードに複数のフルスクリーン clear+redraw フレームが含まれる場合でも、エージェントペインのメモリ内スナップショット履歴は各区別可能なフレームを保持する。これによりローカルの Codex スタイル scrollback が最終の可視フレームのみに潰れない。
- **FR-005p**: SGR マウスレポートをネゴシエートしないエージェントペインは、ホイール／Terminal.app 右ドラッグスクロールを gwt ローカル履歴に保つ。gwt はスクロールの代替としてカーソル上下の PTY 入力を決して合成しない。
- **FR-005q**: PTY 所有のスクロールをネゴシエートせず、行ベースのローカル履歴に留まるエージェントペインは、引き続き gwt ローカル行 scrollback を使用する。
- **FR-005r**: 連続するフルスクリーン再描画フレームが垂直オーバーラップシフトを持つ場合、gwt はスクロールオフされた行をペインローカル行履歴に昇格させる。これにより Codex スタイルの再描画ペインはスナップショット履歴へのフォールバックの前に行単位でスクロールできる。
- **FR-005s**: ユーザーが現在スナップショットベースの履歴を閲覧している場合、新たに昇格された行履歴エントリはその選択されたスナップショットを置き換えない。スナップショットビューはユーザーがライブフォローに戻るまでロックされたままである。
- **FR-005t**: エージェントペインの再描画シフト正規化は、連続したオーバーラップが進捗またはスピナーの churn によって中断されたときに、スパースな同一オフセットマッチを行履歴のエビデンスとして受け入れる。
- **FR-006**: マウスドラッグによるテキスト選択は、選択されたセルに対して反転表示ハイライトを適用する。
- **FR-006a**: 選択座標はビューポートセル空間で追跡され、アクティブな scrollback オフセットに対して解決される。これにより、コピーされるテキストが現在表示されている履歴に一致する。
- **FR-006b**: フォーカスをアクティブなターミナルコンテンツ領域に移す目的のみの左クリックは `begin_selection` を呼んではならない。ターミナル選択は、ペインが既にフォーカスを持ち、ユーザーがドラッグジェスチャを開始した後にのみ始まる。
- **FR-007**: ローカルドラッグ選択パスで選択されたテキストは `MouseEventKind::Up(MouseButton::Left)` 時にシステムクリップボードにコピーされる。
- **FR-007a**: コピーされるペイロードは、行 scrollback およびスナップショットベースの履歴を含む、現在表示されているビューポートサーフェスから解決される。
- **FR-007b**: 自動コピーの成功時、gwt は可視のターミナル選択をそのまま残す。クリップボード書き込みの一環として複数セルの選択をクリアしない。
- **FR-007c**: フォーカスをアクティブなターミナルコンテンツ領域に移す目的のみの左クリックは、選択を開始したりクリップボードに書き込んではならない。
- **FR-007d**: 明示的コピーショートカット（macOS では `Cmd+C`、非 macOS では `Ctrl+Shift+C`）は、ホストターミナルがそのキーイベントを gwt に配信する場合の互換コピーパスとして残る。
- **FR-007e**: PTY 転送されたマウス操作はローカル選択コピーをトリガしてはならない。マウスリリース時にクリップボードテキストを書き込めるのはローカル選択パスのみである。
- **FR-008**: 正規表現パターンマッチング（http/https スキーム）を使用してターミナル出力内の URL を検出する。
- **FR-009**: 検出された URL 上で Ctrl+クリックまたは Enter によりデフォルトブラウザを `open`（macOS）／`xdg-open`（Linux）経由で開く。画面（xterm.js）の端末では、Ctrl（macOS は Command も）を押しながらのクリックで、http／https の URL だけを、今の画面を残したままブラウザの新しいタブで開く。ただのクリックでは開かない。折り返した URL は 1 つとして扱い、文末の句読点と閉じ括弧は URL に含めない。
- **FR-010**: alt-screen バッファサポート：vt100 crate は alternate screen の有効化／無効化のために DECSET 1049 を処理する。
- **FR-011**: レンダリングはワイド文字（CJK）および複数 codepoint の terminal grapheme cluster を正しいセル幅で処理する。可視右端で trailing cell が収まらない場合は、先頭 codepoint のみを半端に描かず、その glyph を抑止する。wide continuation cell は hidden cell として扱われ、selection／URL overlay は glyph 全体へ反映される。さらに wide glyph が前フレームの trailing cell を上書きする場合、backend diff はその trailing cell を明示的にクリアし、その clear は visible glyph の描画より先に適用される。
- **FR-011a**: terminal 幅を shrink して vt100 画面を再構築する経路（pane resize、reconnect snapshot 前の整形、geometry 同期を含む）は、右端で continuation cell を失う wide glyph を orphan 状態のまま保持してはならない。収まらない glyph は drop してよく、後続の erase/delete/snapshot で panic してはならない。
- **FR-012**: 不正な ANSI シーケンスは画面バッファを破損することなく静かに破棄される。
- **FR-013**: Web terminal live rendering は xterm.js を正本とし、backend vt100 は process state、snapshot、diagnostics の補助に限定する。（原典冒頭節の FR-001）
- **FR-014**: GUI frontend は xterm.js、addon-fit、xterm stylesheet を embedded local asset route から読み込み、runtime CDN import を使用してはならない。（原典冒頭節の FR-002）
- **FR-015**: TerminalOutput／TerminalSnapshot の write callback は xterm refresh を schedule してよいが、PTY output chunk ごとに terminal geometry fit／sendGeometry を実行してはならない。（原典冒頭節の FR-003）
- **FR-4104**: 200 行以上の出力、途中の scrollback、hidden/visible と snapshot 再同期の後でも、ハイライトとドラッグ開始・終了行は一致する。Ctrl+C と右クリック Copy は同じ既存選択をコピーし、選択のない Copy は無効化する。（#4104）
- **FR-6693-1**: active normal buffer に scrollback がある場合、plain wheel はアプリの mouse tracking より履歴のスクロールを優先する。Ctrl/Meta zoom と、scrollback のない fullscreen アプリへの既存 mouse wheel 転送は保持し、Codex に PageUp/PageDown を合成しない。（#6693）
- **FR-6693-2**: tracking 有効時は xterm の修飾キーによる選択を維持し、Windows/Linux の Shift+drag と macOS の Option+drag の操作を端末 UI で案内する。tab、split、再 mount、snapshot、復元後も同じ scroll/selection 契約を満たす。（#6693）
- **FR-6730-1**: GUI replacement snapshots must include the pane's bounded parsed normal-screen history, not only the visible grid. Normal live output projections remain bounded visible frames; request semantic history snapshots only at restore/repair boundaries.（#6730）
- **FR-6730-2**: Reconnect, output-gap and explicit client snapshot repair must obtain the current exact owner/incarnation snapshot and preserve existing sequence and stale-completion fences. Final closed-pane snapshots also retain bounded history.（#6730）
- **FR-6730-3**: Regression coverage must measure actual terminal buffer length and wheel displacement of at least 1,000 lines, plus retention after tab/resize/reconnect. Test helpers must not replace visible-only production projections with history-bearing snapshots and thereby mask the bug.（#6730）
- **FR-6860**: A ready GUI terminal must parse queued RAW output and in-flight xterm writes at their existing grid before applying a new fitted grid. Relative CSI erases must leave only the current spinner line after resize and dense output. Preserve snapshot recovery and input behavior.（#6860）
- **FR-7221**: The vendored xterm browser process shim must not classify the browser as Node. macOS Option+drag must force local selection without PTY mouse reports; Windows/Linux Shift+drag and existing wheel/copy behavior remain unchanged.（#7221）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

\#7007 のターミナル表示の項目（58・185・192）と、項目140の是正単位 (e) のターミナル表示側を統合する。

- **FR-016**: ターミナル表示の要件は、browser-terminal（bt）で実際に起きて解決した描画問題が再発しないこととして定める。問題を再現したり許容したりする前提にしない。要件は次のとおり。(1) 出力のスケジューリング：フレーム合流とバッチ書き込みにより、大量の出力が流れても入力と描画が詰まらない。(2) スクロールの性能が時間とともに劣化しない（蓄積型の重さが出ない）。(3) ワイド文字の残像や文字の重なりが出ない。(4) スクロールバックの再生（再接続時の再送）が途中で切れない。(5) 端末への問い合わせに対する応答（前景色・背景色の応答、一次 DA 等）が正しく、入力欄の帯のような表示崩れが出ない。(6) セッションがサーバー再起動等で消えても固着せず、自動で復帰する（入力が無言で捨てられない）（#7007 項目58）
- **FR-017**: FR-016 の6要件の合否は、数値基準ではなく、実機での再現手順（bt で実証された問題の再現手順を実機で踏み、起きないことを確認する手順）を要件に含めて判定する。実装スライス T-036（#7654、v3 総合 E2E）の合格基準は、この再現手順と対応させる（#7007 項目185。項目58の補足）
- **FR-018**: ターミナル表示は「見るだけ」の表示ではなく、bt と同じく入力もできる実ターミナルとして扱う。権限「通常（都度確認）」の確認は、ツール自身の確認プロンプトにターミナルの中で答える形とし、gwt 側の別の確認 UI は作らない。サインイン用シェル・ツールのセットアップ・セッションの再開も、この入力できる前提で扱う。FR-016 の描画要件は維持する（#7007 項目192）
- **FR-019**: ターミナル表示に出る推論レベル・速度は、ツール側の実際の段階の表記ではなく、共通語彙（推論レベルは低め／標準／高め／最大、速度は通常／速め／最速）で出す。語彙とツール側の段階との対応付け自体は agent-registry（#7007 項目181、バッチ B21 で作成）が持つ（#7007 項目140の是正単位 (e)）
- **FR-033**: 窓を低くしたとき、裏側の画面の写しは、画面の xterm と同じ行を残す。カーソルより下を先に捨て、足りなければ上の行を履歴へ移す。新しい行を失わず、つなぎ直した後も同じ画面になる（FR-016 (4)）
- **FR-034**: 端末への問い合わせのうち、一次と二次の DA、状態（DSR 5）、カーソルの位置、前景色、背景色、同時更新（モード 2026）には、裏側が 1 回だけ答える。開いている画面の数と、画面が隠れているかどうかは、答えに影響しない。答えの中身は、画面の xterm と同じにする（FR-016 (5)）
- **FR-035**: macOS と Linux では、端末の行編集が、日本語などの複数バイトの文字を 1 文字として消す
- **FR-036**: 誰も見ていない端末の未処理の出力が、窓ごとの上限（512 KiB）を超えたら、その出力だけを捨て、つなぎ直さない。プロジェクトの合計の上限（4 MiB）を超えたら、見ていない端末の大きいものから先に捨てる。捨てた端末は、次に見えたときに、同じ接続で今の画面を 1 回だけ取り直し、それまで古い画面へ続きを書かない。10 秒たっても届かなければ、つなぎ直す。見えている端末の出力が上限を超えたときは、従来どおりつなぎ直す。
- **FR-037**: 画面の端末は、1 文字の幅を裏側の写しと同じ表で数える。絵文字の多くは 2 桁、結合文字は 0 桁とする。文字に直せないバイト（U+FFFD）は、写しでも 1 桁の文字として残す。
- **FR-038**: 画面の端末は、改行（LF）で行だけを進め、桁を変えない。裏側の写しと同じにする。

### 2026-04-16 Web terminal copy note（原典）

- **FR-020**: 起動進捗、停止、エラーなどの terminal overlay に表示される detail text も GUI terminal copy contract の一部とし、表示中の overlay text は通常の DOM テキスト選択と明示的な Copy control の両方でコピーできる。Copy control は既存の clipboard writer を再利用し、`Ctrl+C` の PTY / agent interrupt 契約を変更しない。（元は ID なし、転記時に付番。原典「2026-04-16 Web terminal copy note」）（注記、2026-12-25：端末を覆う表示は出さないと決まっている（console-window FR-016）ので、当てはまる overlay は無い。起動の進み具合、停止、エラーの文は、窓の状態の印の説明と知らせの画面で読む。）

### 2026-05-07 Web terminal paste note（原典）

- **FR-021**: Web/xterm.js terminal windows は右クリックまたは macOS の二本指クリックで terminal-local context menu を表示する。（元は ID なし、転記時に付番。原典「2026-05-07 Web terminal paste note」）
- **FR-022**: context menu の primary action は `Paste` とし、ショートカットキーは基本導線として要求しない。既存 OS 標準ショートカットが動く場合も互換経路に留める。（元は ID なし、転記時に付番。原典「2026-05-07 Web terminal paste note」）
- **FR-023**: `Paste` は clipboard text を読み取り、active terminal の xterm paste API に渡して PTY 入力へ流す。ブラウザ/WebView の標準 context menu には依存しない。（元は ID なし、転記時に付番。原典「2026-05-07 Web terminal paste note」）
- **FR-024**: canvas 全体の既存 contextmenu 抑止は維持するが、terminal surface 上では gwt-owned context menu が抑止後に表示される。terminal 以外の canvas/panel でネイティブ menu が出ない現行契約は維持する。（元は ID なし、転記時に付番。原典「2026-05-07 Web terminal paste note」）
- **FR-025**: `Paste` 失敗時は terminal focus を壊さず、menu を閉じる。失敗表示を追加する場合も terminal output や PTY 入力へエラー文字列を注入してはならない。（元は ID なし、転記時に付番。原典「2026-05-07 Web terminal paste note」）

### 2026-04-23 Windows shim input regression note（原典）

- **FR-026**: Windows `.cmd` / `.bat` agent shims must keep the interactive `cmd.exe /K <expression> & exit` contract for PTY launches so ConPTY forwards normal typing and escape-sequence input correctly.（元は ID なし、転記時に付番。原典「2026-04-23 Windows shim input regression note」）
- **FR-027**: The wrapper must preserve quoting for spaced shim paths and forwarded args, and must not reintroduce `/S`.（元は ID なし、転記時に付番。原典「2026-04-23 Windows shim input regression note」）

### 2026-06-01 Windows Ctrl+C selection copy amendment（原典）

- **FR-028**: Web/xterm.js terminal windows keep drag-selection release as the primary copy path.（元は ID なし、転記時に付番。原典「2026-06-01 Windows Ctrl+C selection copy amendment」）
- **FR-029**: On Windows only, `Ctrl+C` copies the current terminal selection and clears that selection after a successful clipboard write.（元は ID なし、転記時に付番。原典「2026-06-01 Windows Ctrl+C selection copy amendment」）
- **FR-030**: If the Windows terminal has no selection, `Ctrl+C` continues down the normal PTY input path so the running agent/process can receive interrupt.（元は ID なし、転記時に付番。原典「2026-06-01 Windows Ctrl+C selection copy amendment」）
- **FR-031**: Linux keeps the existing `Ctrl+Shift+C` explicit-copy compatibility path; plain `Ctrl+C` remains PTY input even when a selection exists.（元は ID なし、転記時に付番。原典「2026-06-01 Windows Ctrl+C selection copy amendment」）
- **FR-032**: macOS stays outside the Ctrl-based handler.（元は ID なし、転記時に付番。原典「2026-06-01 Windows Ctrl+C selection copy amendment」）

## 受け入れ基準

- **AC-001**: 既存の 17 以上のキーバインドおよびビューポートテストが引き続き通る。（検証方法：テスト実行。原典 SC-001）（廃止、2026-12-27 に明記：ratatui の端末の画面は製品から無くなり、キー操作と表示の範囲は画面の xterm.js が受け持つ。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-002**: URL 検出は、一般的なパターンをカバーするテストフィクスチャ内の URL を正しく識別する。（検証方法：テスト実行。原典 SC-002）
- **AC-003**: URL 上の Ctrl+クリックはプラットフォームブラウザオープナーを正しい URL で呼び出す。（検証方法：テスト実行。原典 SC-003）
- **AC-004**: alt-screen バッファの有効化／無効化はメイン scrollback の整合性を保持する。（検証方法：テスト実行。原典 SC-004）
- **AC-005**: 色マッピングテストは Named、Indexed、RGB の色空間をカバーする。（検証方法：テスト実行。原典 SC-005）
- **AC-006**: 10,000 行境界での scrollback 退避がデータ破損なしに動作する。（検証方法：テスト実行。原典 SC-006）（一部置き換え、2026-12-26 に明記：さかのぼれる行は 1 つの端末につき 5,000 行で固定する。設定では変えられない。削除せず明記して残す）
- **AC-007**: どのペイン状態でも、ターミナル履歴のためのスクロールバー装飾や gutter が現れない。（検証方法：テスト実行。原典 SC-007）
- **AC-008**: 単一行および複数行 scrollback にまたがるドラッグ選択が、期待通りのプレーンテキストペイロードをクリップボードにコピーする。（検証方法：テスト実行。原典 SC-008）
- **AC-009**: `max_scrollback == 0` のフルスクリーンペインが、メモリ内スナップショット scrollback を通じて直近のフレームを依然として露出し、ユーザーが最新のフレームに戻ったときにのみライブフォローが再開する。（検証方法：テスト実行。原典 SC-009）（廃止、2026-12-27 に明記：ratatui の画面のために過去の表示の写しを持つことはやめ、さかのぼれるのは xterm.js と端末が持つ行の履歴とする。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-010**: 連続するホイールイベントは再描画前にバッチされ、バースト後の最初の非スクロールメッセージが保持される。これにより Terminal.app のイベントフラッド下でもトラックパッドのスクロールが反応的なままとなる。（検証方法：テスト実行。原典 SC-010）（廃止、2026-12-27 に明記：ホイールのイベントはブラウザが受け取り、描画は xterm.js が行うので、gwt が再描画の前にイベントをまとめる処理は持たない。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-011**: スナップショットベースの履歴は、スクロールバーのサムや gutter をレンダリングせずにスクロール可能のままとなる。（検証方法：テスト実行。原典 SC-011）
- **AC-012**: スナップショットベースの scrollback は、同じドレインパス内で PTY リーダーチャンクの間にのみ存在していた部分描画の中間状態を露出しなくなる。（検証方法：テスト実行。原典 SC-012）（廃止、2026-12-27 に明記：過去の表示の写しを並べる履歴は持たず、さかのぼれるのは xterm.js と端末が持つ行の履歴とする。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-013**: 同じ可視行をクリアまたは上書きするインプレース再描画は最新のキャッシュされたフレームで正しくレンダリングされる一方、より古い区別可能なフレームはスナップショット scrollback 経由で依然としてレビュー可能である。（検証方法：テスト実行。原典 SC-013）
- **AC-014**: ブランクから最下段揃えの最初の描画への遷移の後、最古のスナップショットまでスクロールしても空のファントムフレームが現れなくなる。（検証方法：テスト実行。原典 SC-014）（廃止、2026-12-27 に明記：過去の表示の写しを並べる履歴は持たないので、空の写しが残ることも無い。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-015**: 以前にブランクフレームがキャプチャされていても、後続の非ブランクフレームによってブランク履歴プレフィックスが刈り込まれる。これにより最上部までスクロールしても可視内容がレンダリングされる。（検証方法：テスト実行。原典 SC-015）
- **AC-016**: ライブスナップショットモードからの最初の上方スクロールは、ちょうど 1 スナップショット分だけ後退する。ライブから履歴への遷移でのフレームスキップは排除される。（検証方法：テスト実行。原典 SC-016）
- **AC-017**: リークした SGR ホイールレポートは、文字が短いギャップで到着する場合でも正規化されたままとなる。リテラルな `[<...M` アーティファクトはもはやペイン出力に現れない。（検証方法：テスト実行。原典 SC-017）（廃止、2026-12-27 に明記：ホイールはブラウザのイベントとして受け取るので、外の端末から漏れたマウスの文字列を直す処理は持たない。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-018**: スクロール前にターミナルペインがフォーカスされていなかった場合でも、リークした SGR ホイールシーケンスはマウススクロール入力として復元され、ペインテキストにリークしない。（検証方法：テスト実行。原典 SC-018）（廃止、2026-12-27 に明記：ホイールはブラウザのイベントとして受け取るので、外の端末から漏れたマウスの文字列を直す処理は持たない。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-019**: スナップショット履歴は、オーバーラップ行の churn の下でも、区別可能なフルスクリーンフレームに対して前進する。これにより動的なペインでの実質的な scrollback の枯渇を防ぐ。（検証方法：テスト実行。原典 SC-019）
- **AC-020**: alternate-screen ペインは、レガシーなメイン画面の行 scrollback が存在する場合でも、スナップショット履歴を通じてスクロール可能のままであり、かつスクロールバー表示は現れない。（検証方法：テスト実行。原典 SC-020）
- **AC-021**: ビューポートの動きは、レンダリングされたテキスト、URL ヒットテスト、コピー選択を 1 つの可視キャッシュサーフェスから一貫して更新する。機能間でソースの不一致は発生しない。（検証方法：テスト実行。原典 SC-021）
- **AC-022**: エージェントペインの scrollback は、メモリ内履歴のナビゲーション全体を通して VT 由来の色およびテキスト属性を保持し、トランスクリプト／セッションログのフォールバックに切り替わらない。（検証方法：テスト実行。原典 SC-022）
- **AC-023**: vt100 行 scrollback を生成せずにフルスクリーンフレームを再描画するエージェントペインも、ペインローカルなメモリ内スナップショット履歴を通じて依然としてスクロール可能のままとなる。行専用回帰は防止される。（検証方法：テスト実行。原典 SC-023）
- **AC-024**: 行またはスナップショット履歴を閲覧している間、PTY 宛のキー入力はいずれも、入力が転送される前にビューポートをライブ画面に戻す。（検証方法：テスト実行。原典 SC-024）
- **AC-025**: エージェントペインが PTY 所有のスクロールを明示的にネゴシエートする場合、マウスホイールおよび Terminal.app 右ドラッグのフォールバック入力は SGR ホイールイベントとして PTY に転送され、gwt はその操作をローカル scrollback として再解釈しようとしない。（検証方法：テスト実行。原典 SC-025）
- **AC-026**: PTY 所有およびローカルスクロールのいずれのパスも、gwt スクロールバーオーバーレイを伴わずにレンダリングされる。これによりエージェントペインに誤解を招くサムが現れない。（検証方法：テスト実行。原典 SC-026）
- **AC-027**: エージェントが 1 つの結合された PTY ペイロード内に複数のフルスクリーンフレームを再描画する場合、ホイール駆動のローカル scrollback はペイロード内の最終フレームのみを露出する代わりに、それらの中間の区別可能なフレームを遡って辿れる。（検証方法：テスト実行。原典 SC-027）（廃止、2026-12-27 に明記：1 度に届いた複数の画面を別々の写しとして残すことはせず、さかのぼれるのは上へ送られた行の履歴とする。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-028**: SGR マウスレポートをネゴシエートしないエージェントペインは、ホイール／Terminal.app 右ドラッグスクロールを gwt ローカル履歴に保ち、Codex スタイルの再描画ペインはカーソルキー PTY 入力を注入する代わりに垂直再描画シフトから行単位の行履歴を導出する。（検証方法：テスト実行。原典 SC-028）
- **AC-029**: ユーザーがスナップショットベースのエージェント履歴を閲覧している間、受信 PTY 再描画が行履歴エントリを生成し始めても、ライブフォローが復元されるまで選択されたスナップショットを置き換えず、可視ソースをスナップショットモードから強制的に離脱させない。（検証方法：テスト実行。原典 SC-029）
- **AC-030**: オーバーラップが連続ではなくスパースな Codex スタイルの再描画は、同一オフセットマッチが垂直シフトを証明するのに十分であれば、ページサイズのスナップショットスクロールを避けられる。（検証方法：テスト実行。原典 SC-030）（廃止、2026-12-27 に明記：画面の文字を見比べて行のずれを推し量ることはせず、端末の制御の決まりどおりに上へ送られた行を履歴に残す。FR-003k、本仕様の移行注記（2026-04-15））
- **AC-031**: Codex 起動設定は常に `--no-alt-screen` を含み、ウィザードベースの Codex セッションもそのフラグを継承する。これにより実行時 PTY 出力は gwt ローカルフォールバックロジックが必要となる前に scrollback フレンドリーのままとなる。（検証方法：テスト実行。原典 SC-031）
- **AC-032**: 中断された SGR マウスレポート正規化は元の `Esc` キーの順序を保持し、Terminal.app の右ドラッグフォールバック状態は外部マウスアップやターミナルから非ターミナルへのフォーカス／セッション変更を決して生き延びない。（検証方法：テスト実行。原典 SC-032）（廃止、2026-12-27 に明記：キーとマウスはブラウザのイベントとして受け取るので、漏れたマウスの文字列を組み直す処理と、Terminal.app の右ドラッグを読み替える処理は持たない。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-033**: emoji presentation sequence を含む vt100 セルは、レンダリング後も grapheme cluster 全体が維持され、先頭 codepoint のみへ切り詰められない。（検証方法：テスト実行。原典 SC-033）
- **AC-034**: 可視 pane 幅が vt100 画面幅より狭く、ワイド文字の trailing cell が可視右端の外へ出る場合、右端には半分だけ見える glyph が現れず、空白セルとして描画される。（検証方法：テスト実行。原典 SC-034）
- **AC-035**: CJK などのワイド glyph が full-screen redraw で前フレームの非空 trailing cell を上書きする場合、backend diff は trailing cell の空白更新を出力し、右半分に stale text が残らない。（検証方法：テスト実行。原典 SC-035）
- **AC-036**: wide glyph redraw で trailing clear が必要な場合でも、crossterm backend の更新列は trailing clear を先に、visible glyph を後に出力するため、余分な空白が選択や hover を契機にのみ正常化する状態が発生しない。（検証方法：テスト実行。原典 SC-036）（廃止、2026-12-27 に明記：crossterm を使う描画は無くなり、文字の描画は xterm.js が行う。本仕様の移行注記（2026-04-15）、FR-013）
- **AC-037**: ローカルターミナルドラッグ選択後にマウスボタンを離すと、選択テキストが選択オーバーレイと同じ可視ビューポートコントラクトを使用して即座にクリップボードに書き込まれる。（検証方法：テスト実行。原典 SC-037）
- **AC-038**: フォーカスのみのクリックとクロスペインのフォーカス変更は、stale な選択やクリップボードの副作用を残さない。（検証方法：テスト実行。原典 SC-038）
- **AC-039**: 明示的コピーショートカットは、基本的なターミナル選択コピー UX の必須条件ではなく、オプションの互換動作として残る。（検証方法：テスト実行。原典 SC-039）
- **AC-040**: Windows PowerShell prompt など wide glyph を含む行が右端付近にある状態でも、pane width shrink、再接続時の snapshot 取得、follow-up erase/redraw は `vt100` panic を起こさず、右端に収まらない glyph は単に欠落する。（検証方法：テスト実行。原典 SC-040）
- **AC-041**: Embedded frontend contract test は CDN import が存在しないこと、local xterm asset route を使用すること、output refresh が geometry refit を呼ばないことを検出できる。（検証方法：テスト実行。原典冒頭節の SC-001）
- **AC-042**: Embedded server test は xterm module、addon-fit module、stylesheet を正しい content type で配信できることを確認する。（検証方法：テスト実行。原典冒頭節の SC-002）
- **AC-043**: Rust contract test は distinct saved cursor／attributes と blank-cell pending-wrap を同時に作る到達可能な terminal state を再現し、snapshot replay が current cell、current cursor、pending-wrap、active attributes を維持し、空セルを literal space へ変換しないことを検証する。saved cursor の完全復元はこの複合状態の assertion 対象にしない。（検証方法：テスト実行。原典 SC-005f、#3350）
- **AC-044**: async terminal behavior test が未完了 live write、連続 snapshot、empty latest snapshot、境界後 live output、teardown callback を再現し、latest snapshot のみが fresh reset state の正本になることを検証する。（検証方法：テスト実行。原典 SC-005g、#3350）
- **AC-045**: frontend behavior tests が snapshot decode／reset／write の同期失敗と completion effect の失敗を注入し、latch 解放、次 valid snapshot の適用、境界後 live output の再開を検証する。（検証方法：テスト実行。原典 SC-005h、#3350）
- **AC-046**: Rust contract test は、wide grid で履歴化した ASCII／SGR／wide-character 行を narrow grid へ resize した後に snapshot replay し、旧幅の右側 cell が失われず、replay 側の現在幅で到達可能な履歴として再構築されることを検証する。（検証方法：テスト実行。原典 SC-005i、#3350）
- **AC-047**: headed Windows Chromium の dark／light で、240 行の fixture、実マウス、選択矩形、コピー内容、console／page errors を検証する。現 develop の座標変換は再現試験で正常なため変更しない。行高原因が確認されない場合 AC-4 の OS display scaling 行列は非該当、snapshot 原因が確認されない場合 AC-5 の #4095 固有 fixture 追加は非該当。（検証方法：実機検証。#4104 の Acceptance）
- **AC-048**: unit の tracking+scrollback 回帰を RED／GREEN で固定し、checkout fresh HOME の実 headed Chromium dark／light で 3 窓種の wheel・selection／copy と lifecycle を検証、console／page errors はゼロとする。macOS 実機は本 Windows 環境では未実施として明示する。（検証方法：テスト実行と実機検証。#6693 の Acceptance）
- **AC-049**: production-owner snapshot and repair tests, real headed Chromium dark/light on an isolated checkout/fresh HOME, zero console/page errors. Actual provider sessions and macOS hardware evidence must be distinguished from deterministic provider-output fixtures; unmeasured platform criteria remain unchecked.（検証方法：テスト実行と実機検証。#6730 の Acceptance）
- **AC-050**: reproduce old-width wrap plus relative cursor-up/erase concurrent with resize; verify no stale rows in isolated headed Chromium dark/light, capture screenshots and zero console/page errors. Audit v9.154.0 and Issues #6806/#6730 history.（検証方法：実機検証。#6860 の Acceptance）
- **AC-051**: A deterministic platform regression and macOS headed Chromium dark/light exercise this contract.（検証方法：テスト実行と実機検証。#7221 の Acceptance）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **AC-052**: bt で実証された描画問題の再現手順を実機で踏み、FR-016 の6要件（出力のスケジューリング、スクロール性能の非劣化、ワイド文字の残像・重なりなし、スクロールバック再生の完走、端末問い合わせ応答の正常、セッション消失時の自動復帰）のいずれも起きないことを確認する。（検証方法：実機検証）（#7007 項目58）
- **AC-053**: FR-016 の6要件の合否判定が数値基準ではなく実機の再現手順で行われ、その再現手順が要件として保持され、実装スライス T-036（#7654）の合格基準と対応付けられている。（検証方法：要件と合格基準の対応確認）（#7007 項目185）
- **AC-054**: ターミナル表示で入力ができ、権限「通常（都度確認）」の確認にツール自身の確認プロンプトへターミナルの中で答えられ、gwt 側の別の確認 UI が出ない。サインイン用シェル・ツールのセットアップ・セッションの再開も入力できるターミナルとして扱われる。（検証方法：実機検証）（#7007 項目192）
- **AC-055**: ターミナル表示に出る推論レベル・速度が共通語彙（低め／標準／高め／最大、通常／速め／最速）で表示され、ツール側の実際の段階の表記が出ない。（検証方法：表示確認）（#7007 項目140の是正単位 (e)）
- **AC-056**: 履歴のある画面を低くして写しを作り直すと、新しい行とカーソルが残り、上の行は履歴から読める。同時に狭くしても、履歴へ移した行は欠けない。（検証方法：自動テスト。FR-033）
- **AC-057**: FR-034 の問い合わせは、読み取りの途中で分かれても 1 回だけ答えられ、画面へは渡らない。同じ始まり方の別の指示は、そのまま画面へ渡る。（検証方法：自動テスト。FR-034）
- **AC-058**: `read` のような行編集で、日本語を Backspace で消して打ち直すと、正しい文字が届く。（検証方法：自動テスト。FR-035）
- **AC-059**: 見ていない端末へ 512 KiB を超える出力が届いても、接続の数が変わらない。その端末を開くと、画面の取り直しが 1 回だけ送られ、新しい画面とその後の出力が欠けずに出る。（検証方法：自動テスト。FR-036）
- **AC-060**: 画面の幅の表は、裏側の端末がすべての文字に数える幅と一致する。同梱の xterm でも、絵文字の後の文字が裏側と同じ桁に出る。（検証方法：自動テスト。FR-037）
- **AC-061**: 起動に失敗した理由が複数行でも、各行が左端から出る。（検証方法：自動テスト。FR-038）

### 2026-05-10 追記: GUI snapshot replay と scrollback の SGR 保持（原典）

- **SC-005a**: snapshot replay contract test が、色付き PTY output を backend snapshot にシリアライズ → frontend xterm.js write でラウンドトリップしたとき、SGR 属性 (前景色、背景色、bold、italic、underline、inverse) が抜け落ちないことを assert する。
- **SC-005b**: scrollback storage の unit test が、色付き行を push → scroll up replay で同じ SGR 属性付き cell を再構成できることを assert する。

### 2026-07-27 Amendment: Semantic terminal snapshot fidelity (Issue #3350) ＞ 成功基準（追加）（原典）

- **SC-005c**: Rust round-trip tests が cursor movement / erase / scrollback overlap / soft-wrap / wide character を semantic snapshot replay して最終 cell state の一致を検証する。
- **SC-005d**: Rust round-trip tests が normal history と alternate-screen current frame / active mode / cursor を同時に保持することを検証する。
- **SC-005e**: frontend unit test が incomplete live UTF-8 chunk 後の snapshot replacement と後続 live output を独立 decoder state で正しく表示することを検証する。

## 非機能要件

- **NF-001**: 60fps の視覚的滑らかさを維持するため、1 フレームあたりのレンダリング遅延は 16ms 未満とする。（測定条件：レンダリングパス計測。原典 NFR-001）
- **NF-002**: メモリ使用量は scrollback サイズに比例する。10,000 行はペインあたり 50MB 未満を消費する。（測定条件：メモリ計測。原典 NFR-002）
- **NF-003**: スナップショットベースの scrollback は固定サイズのメモリ内リングバッファ（2048 フレーム）を使用する。これによりフルスクリーンペインはトランスクリプト永続化なしに有界のままとなる。（測定条件：実装確認。原典 NFR-002a）
- **NF-004**: crossterm バックエンドを介したクロスプラットフォームサポート（macOS、Linux、Windows）。（測定条件：各 OS での動作確認。原典 NFR-003）
- **NF-005**: 高速出力中に可視のちらつきが発生しない（スムーズなレンダリングパイプライン）。（測定条件：描画確認。原典 NFR-004）
- **NF-006**: gwt はターミナルペインでポインタ移動ホバーセマンティクスを使用しないため、ホバーのみのマウス移動フラッドはセッションの再描画処理をトリガしない。（測定条件：イベント処理確認。原典 NFR-004a）
- **NF-007**: Terminal.app のようなホストターミナルからの高頻度ホイールバーストは、バースト内の生のホイールイベントごとに完全なフレームレンダリングを強制することで操作を劣化させない。（測定条件：レンダリング回数計測。原典 NFR-004b）
- **NF-008**: クリップボード操作は 100ms 以内に完了する。（測定条件：処理時間計測。原典 NFR-005）
- **NF-009**: URL 検出は通常のレンダリングパスに対して計測可能な遅延を追加しない。（測定条件：レンダリングパス計測。原典 NFR-006）
- **NF-010**: Terminal frontend assets は package／binary に固定され、network availability や CDN の動的 bundle 差分に依存しない。（測定条件：アセット配信確認。原典冒頭節の NFR-001）

## 依存仕様

- workspace shell 統合は #1920（未転記）が owner であり、本仕様はその runtime 契約を消費する。
- agent launch semantics は #1921（未転記）が owner である。
- native／browser GUI canvas における terminal window surface は #2008（未転記）が owner であり、本仕様の terminal contract を利用する。

## 変更履歴

- v1 r1（2026-12-04）：Issue #1919 から転記。原典はコメント格納型（issuecomment-6858689951／6858690364 の統合版）で、後続 Issue #3350・#4104・#6693・#6730・#6860・#7221 の追補を含む。番号の付け替え（冒頭節 FR→FR-013〜FR-015、SC→AC、本体 NFR→NF）は転記注記と `specs/MIGRATION.md` の対応表に記録した。内容の変更はしていない。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B17 として、項目58・185・192 と項目140の是正単位 (e) を統合し、FR-016〜FR-019・AC-052〜AC-055 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-08、#8149）：原典（Issue #1919 の spec コメント）に ID つきの定義行があるのに仕様に ID も文面も無かった 機能要件 7 行・受け入れ基準 5 行（計 12 行：FR-001 系 1、FR-003 系 6、SC-005 系 5）を、原典の ID のまま・原典の文面のまま追記した。同じ系列の並びがあるものはその並びへ、無いものは各節の末尾に原典の節名を小見出しにして置いた。既存の行と ID は変更なし。SC-005a〜SC-005e は原典の ID のまま収録し、AC への付け替えはしていない。
- v2 r1（2026-12-09、#8149）：原典（Issue #1919 の spec コメント 6858689951／6858690364）の ID なしの規範的な箇条で仕様のどこにも無かった 25 件を、原典の文面のまま追記した（機能要件 FR-020〜FR-032 の 13 行、「振る舞い」へ US-1 の追加受け入れシナリオ 2 件と US-6 の受け入れシナリオ 5 件およびエッジケース 3 項、「対象外」へ 2 項）。既存の行と ID は変更していない（転記注記への追記を除く）。
- v2 r2（2026-12-25、#7007、抜けの確認 G158）：FR-009 に、画面の端末での URL の開き方（修飾キー付きのクリック、折り返し、句読点の扱い）を加えた。
- v3 r1（2026-12-25）：意味変更。窓を低くしたときの写し（FR-033）、裏側が答える問い合わせの範囲（FR-034）、複数バイトの文字の削除（FR-035）と、AC-056〜AC-058 を足した。
- v4 r1（2026-12-25）：意味変更。見ていない端末の未処理の出力（FR-036）、文字の幅（FR-037）、改行（FR-038）と、AC-059〜AC-061 を足した。
- v4 r2（2026-12-25）：FR-036 に、頼んだ画面が 10 秒たっても届かない時の動きを足した。
- v4 r3（2026-12-25、#9188）：FR-020 に、端末を覆う表示がもう無いことを書き添えた。動きは変えていない。
- v5 r1（2026-12-26、#8149）：意味変更。さかのぼれる行の数を、今の形（5,000 行、固定）に合わせた。文面は変えていない。
- v5 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 11 件に、廃止または置き換えの印を付けた（AC-001、AC-009、AC-010、AC-012、AC-014、AC-017、AC-018、AC-027、AC-030、AC-032、AC-036）。
- v5 r3（2026-12-27、#6476）：意味を変えない参照の追加。スマートフォンで使っている間の大きさは、mobile-remote-access FR-030 が決める。
