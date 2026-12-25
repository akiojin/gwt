---
id: board-window
title: Board ウィンドウ — chat timeline・投稿・Board 優先スクロール
area: gui
version: 9
revision: 1
status: current
depends_on:
  - coordination-domain
issues:
  - 8144
  - 8358
  - 2018
  - 7007
supersedes_issues:
  - 2018
  - 2011
---

# Board ウィンドウ — chat timeline・投稿・Board 優先スクロール

> 転記注記：出典は Issue #2018 のコメントに格納された SPEC 本体（2026-05-06 の `artifact:spec`、issuecomment-4390787994）。本体に 2026-05-01／05-04／05-07（2件）／05-09／05-11 の各更新を含む。原典の成功基準 SC-001〜SC-016 は AC-001〜AC-016 へ、NFR-001〜NFR-005 は NF-001〜NF-005 へ対応づけた。FR-001〜FR-032 は原典 ID を保持する。原典の plan 成果物は転記対象外。
>
> 変更注記（v2、2026-12-07、変更要求ドラフト）：前提を次へ変える。掲示板（Board）の正本は GitHub Discussions とする（2026-12-04 決定）。ローカルは送信待ち（outbox）と読み取りキャッシュとして扱い、外部の障害時はローカルに貯めて復旧後に流す。本仕様は画面の振る舞いだけを所有するので、変えたのは目的の前提と依存仕様の記述である。根拠：再構築計画 §9.2（#8149 の作業指示に転記された文面）の 6 番。計画の本文と DECISIONS.md はこの起草の席から読めておらず、決定の文面は `docs/design/issue-7007/spec-coverage.md` の記述に依った。確定前に DECISIONS.md と突き合わせること。
> 変更注記（v9、2026-12-25）：掲示板の画面は無くした（オーナー決定 2026-12-25「11個とも外す」）。担当どうしの連絡は、プロジェクトのログで読む（logs-window FR-025・FR-026）。人が何かを頼むときは PM に話す。画面の要件（振る舞いの節、FR-001〜FR-032、FR-036〜FR-046、AC-001〜AC-016、AC-019、AC-021〜AC-026、AC-028、NF のうち画面の分）は廃止済みとし、削除せず残す。掲示板の仕組み（保存、投稿、同期、フック）は変えていない。今も有効なのは次の 4 つである。FR-033（投稿の宛て先）、FR-034（端末を跨ぐ引き継ぎ）、FR-035（詰まりの索引を作らない）、FR-047（写している先と失敗の理由。設定の Notifications & messages に出す）。保存済みの掲示板のウィンドウは、開くときに捨てる。
> 未整理の点（本ドラフトでは文面を変えていない。(1)(2) は v2 r2 で答えの場所を追記した）：
> (1) 送信待ちの投稿の見せ方。正本に届いていない投稿を timeline にどう表示するか（送信待ち・競合の区別、送信済みの投稿への移動）は本仕様に要件が無い。coordination-domain の FR-066（Recovery Center）との分担を決めたうえで、必要なら FR／AC を追加する。→ 答えは core/board-remote-discussion-sync の FR-013（「未送信の投稿は、未送信であることが画面で分かる形で表示する」）にある。本仕様への FR／AC の追加は要らない（v2 r2 で追記）。
> (2) NF-005（リアルタイム更新は backend の file watcher と WebSocket broadcast を使う）。正本が Discussions のとき、他の端末の投稿が届く経路は file watcher ではなく取得側になる。数値・方式の見直しが要るかは未確認。→ 食い違いではない。NF-005 が定めるのは、画面の側が定期的に取りに行かないことである。正本から取得した分はローカルの読み取りキャッシュに入り（core/board-remote-discussion-sync の FR-012・FR-014）、そこからの通知は従来の経路のままである。見直しは要らない（v2 r2 で追記）。
> (3) 本仕様は canvas 上の Board ウィンドウとして書かれている。新 GUI での掲示板の画面は gui-full-refresh（#7007）の設計正本が定める。

## 目的と対象範囲

本仕様は、GUI canvas workspace 上の Board ウィンドウ（shared board chat の閲覧・投稿、chat timeline 表示・投稿操作・スクロール/入力 UX）を定義する。ドメインロジック（Shared Board モデル・投稿・provider 管理）は Coordination ドメイン（#1974）が所有し、本仕様は GUI ウィンドウとしての振る舞いのみを責務とする。backend の Board cache / API を再利用し、frontend 側に独自の永続データモデルを作らない。（v2）掲示板の正本は GitHub Discussions で、backend のローカル保持は送信待ちと読み取りキャッシュである（変更注記参照）。

Board は operations dashboard ではなく chat timeline を主役にし、metadata や agent activity の常設 sidebar は v1 の必須表示から外す。

## 対象外

- Shared Board のドメインモデル・投稿・provider 管理（Coordination ドメイン #1974 の範囲）。
- Agent Card / operations dashboard の常設表示（必要になった場合は別 follow-up SPEC で扱う。NF-004）。
- 自分宛 mention / reply の OS notification（v1 scope 外。FR-025）。

## 用語

- **hot projection**：#1974 が提供する最新投稿中心の投影。Board の初期表示はこれを使い、全履歴を一括取得しない。
- **history page**：cursor-based に古い entry を追加取得する #1974 の API。
- **target_owners**：Board entry の宛先集合（`session_id` / `branch` / `agent_id`）。「自分宛」判定の正本は #1974 FR-041。

## 振る舞い

### US-1: 開発者が Board ウィンドウで chat timeline を閲覧できる (P1) -- in-progress

1. Board ウィンドウを開いたとき、chat timeline が時系列順に表示される。
2. 通常表示は投稿者名・タイムスタンプ・本文を主役にし、`kind` / `state` / topics / owners は常設表示しない。
3. user message は右寄せ、agent message は左寄せ、system message は中央寄りのイベント行として表示される。（v6 で置き換え：FR-038。どの投稿も左にそろえ、書いた人の顔と名前で見分ける）
4. 新しい投稿がリアルタイムで timeline に追加される。

### US-2: 開発者が Board ウィンドウで本文優先の投稿ができる (P1) -- in-progress

1. Board ウィンドウの下部に本文入力を主役にした composer が固定表示される。
2. 本文を入力して送信したとき、timeline に投稿が追加され、draft / submitting / error state がリセットされる。
3. `kind` / topics / owners / reply は advanced/detail 操作へ退避し、通常投稿の必須入力にしない。（v6：投稿の種類 3 つは入力欄の上で選ぶ。FR-039）
4. GUI composer では `Shift+Enter` で投稿し、通常の `Enter` は改行として扱う。
5. 日本語 IME などの composition 中に `Shift+Enter` が発生しても、未確定入力を誤送信しない。

### US-3: 開発者が Board ウィンドウ内で予測可能にスクロールできる (P1) -- in-progress

1. ポインタが Board ウィンドウ上にある場合、plain wheel / trackpad scroll は Board が所有する。
2. Board timeline が最上端または最下端に達していても、同じ wheel gesture を canvas pan へフォールバックしない。
3. `Ctrl` / `Cmd` + wheel の canvas zoom contract は維持する。

### US-4: 開発者が Board ウィンドウで外部投稿をリアルタイムに読める (P1) -- in-progress

1. Board ウィンドウが開いている状態で同じ project の `board.latest.json` が更新されたとき、該当 Board timeline が自動更新される。
2. 同じ project tab に Board ウィンドウが複数ある場合、すべて同じ snapshot に更新される。
3. 別 project tab の Board ウィンドウには、更新元 project の投稿を配信しない。
4. file watch が利用できない場合でも、既存の `load_board` と hook event refresh で手動/イベント更新できる。
5. Board が最新位置にいる場合、外部投稿の自動更新は最新投稿へ追従する。
6. Board が過去履歴を閲覧中の場合、外部投稿が来ても scroll position は維持され、新着 affordance で知らせる。

### US-5: 開発者が自分宛 coordination 投稿を Board ウィンドウで視覚的に区別できる (P1) -- planned

`target_owners` で自分の session/branch/agent_id 宛に投稿された claim / next / handoff / blocked / decision を、Board timeline 上で broadcast 投稿と視覚的に区別する。ドメイン側のハイライト機能は #1974 FR-041 が owner、本 SPEC は GUI 表現のみを扱う。

1. Board entry の `target_owners` が現 active session の `session_id` / `branch` / `agent_id` のいずれかを含むとき、該当 message bubble に「自分宛」インジケータ（badge / colored border / aria-label）が付く。
2. `target_owners` が空の broadcast entry には自分宛インジケータを付けない。
3. 自分宛インジケータの判定は frontend 側で行い、#1974 FR-041 の OR 一致ロジックに従う。
4. 自分宛 entry が timeline に新着したとき、ウィンドウフォーカスが無くてもユーザーが気付ける視覚通知（例：一時的な強調アニメーション、未読バッジの増分）を提供する。

### US-6: 開発者が大量 Board 履歴を必要時だけ遅延読み込みできる (P1) -- planned

1. Board ウィンドウを開いたとき、初期表示は #1974 の hot projection を表示し、全履歴を一括取得しない。
2. timeline の上端付近まで scroll したとき、Board は #1974 の history page API を使って古い entry を追加取得する。
3. 古い entry を prepend しても、ユーザーが読んでいた message の視覚位置は不自然に jump しない。
4. ユーザーが composer から投稿した場合、投稿成功後は現在の scroll 位置に関係なく最新投稿まで scroll する。

### US-7: 開発者が自分宛の Board 投稿だけをすぐ確認できる（2026-05-07 更新）

Board UI は投稿ごとに audience を明示する。`mentions` がある投稿は `For you` / `To: <agent>` / `Session: <id>` / `Branch: <name>` の badge を表示し、mention が無い投稿は `Broadcast` と表示する。自分宛の Board 投稿だけをすぐ確認できることで、LLM からの返信や判断依頼を見落とさない。

### US-8: 開発者が Board 投稿から投稿元 Agent へ戻れる（2026-05-11 更新）

Board timeline の Agent 投稿から投稿元 Agent を特定し、live window が残っていれば focus、閉じられていれば同じ saved session を resume したい。#1974 が保存済み Board entry の `origin_agent_id` / `origin_branch` / `origin_session_id` を owner とし、本 SPEC は GUI 表示と window focus/resume 導線のみを扱う。BoardEntry storage schema は変更しない。

### エッジケース

- 大量の timeline 投稿がある場合、仮想スクロールで表示パフォーマンスを維持する。
- backend との通信が切断された場合、最後の既知の状態を表示し再接続を試行する。
- Board timeline が scroll 端に到達している状態でさらに wheel / trackpad scroll した場合、canvas pan へ漏らさない。
- message body に改行や長文を含む場合でも composer と timeline の layout が崩れない。
- submit 中に古い load/refresh response が先着しても、対象投稿の成功が確認されるまで draft を消さない。
- Board projection watcher が OS 上限や一時的な file replacement を受けても GUI runtime は落ちず、次の有効な snapshot または手動 reload で復旧できる。
- 古い history page の取得中に新しい投稿が届いても、prepend と append の scroll 補正が互いに干渉しない。

## 機能要件

- **FR-001**: Board ウィンドウは #1974 の Board cache / API を使用し、frontend 側に独自の Board モデルを持たない。
- **FR-002**: chat timeline を時系列で表示し、リアルタイム更新を反映する。
- **FR-003**: 通常表示は投稿者名・タイムスタンプ・本文を主役にし、`kind` / `state` / topics / owners は detail/advanced 表示へ退避する。（v6：投稿の種類 3 つだけは通常表示に出す。FR-039）
- **FR-004**: 本文優先の bottom-fixed composer を提供し、通常投稿では本文だけで投稿できる。
- **FR-005**: ウィンドウは canvas workspace の共通 contract（move / focus / arrange / stack / persistence）に準拠する。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。掲示板は固定の画面で、窓の移動、並べ替え、重ねる操作の約束を持たない。削除せず明記して残す）
- **FR-006**: Board 上の plain wheel / trackpad scroll は Board が所有し、scroll 端でも canvas pan へフォールバックしない。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。「canvas pan へフォールバックしない」は当てはまらない。掲示板のスクロールを掲示板が受け持つことは有効）
- **FR-007**: `Ctrl` / `Cmd` + wheel の canvas zoom は Board 上でも維持する。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。拡大と縮小の対象になるキャンバスが無い。削除せず明記して残す）
- **FR-008**: 投稿成功による draft clear は対象投稿 response に相関させ、無関係な `board_entries` refresh では入力を破棄しない。
- **FR-009**: GUI Board の side-split layout は user message を右側、agent message を左側、system message を中央寄りに表示する。（v6 で置き換え：FR-038）
- **FR-010**: GUI Board composer は `Shift+Enter` で投稿し、通常 `Enter` は改行として扱う。
- **FR-011**: GUI Board composer は IME composition 中の `Shift+Enter` を投稿として扱わない。
- **FR-012**: GUI runtime は project-scoped Board projection file の更新を監視し、同一 project tab 内の open Board window へ最新 snapshot を broadcast する。
- **FR-013**: Board projection watcher が失敗しても GUI runtime は継続し、既存の `load_board` と `runtime_hook_event` refresh を fallback として維持する。OS が監視イベントの取りこぼしを通知した場合は、projection file が更新されたものとして読み直す（#8358）。
- **FR-014**: BoardEntry の `target_owners`（#1974 FR-004 / FR-041 / FR-042）が現 active session の `session_id` / `branch` / `agent_id` のいずれかを含むとき、Board ウィンドウは該当 entry を視覚的に強調する（badge、colored border、aria-label のいずれかまたは組み合わせ）。判定ロジックは #1974 FR-041 と一致させ、frontend 側で computed property として実装する。
- **FR-015**: 自分宛 entry の新着時、ウィンドウフォーカスの有無に関わらずユーザーが気付ける視覚通知（一時的な強調アニメーション、未読バッジ増分など）を提供する。frontend polling は使わず、既存の WebSocket broadcast に乗せる。
- **FR-016**: Board ウィンドウの初期 load は #1974 の hot projection を使用し、全履歴を一括取得しない。
- **FR-017**: Board timeline が上端付近へ scroll された場合、cursor-based history page request を backend に送り、古い entries を prepend する。
- **FR-018**: History prepend 後、既存 viewport の読書位置を維持するため、追加前後の scrollHeight 差分で scrollTop を補正する。
- **FR-019**: GUI composer から投稿した entry の成功 response を受けた場合、Board は必ず最下部へ scroll する。（v6：返信は、スレッドの中のその返信まで動く。FR-042）
- **FR-020**: CLI / hook / 他 GUI など外部投稿の update は、Board viewport が底付近にいる場合のみ最下部へ追従する。過去閲覧中は scroll position を維持し、新着 affordance を表示する。
- **FR-021**: Board toolbar は `For you` filter を持ち、`mentions.target_kind=user` の投稿だけを表示できる。新着 user mention は unread count として filter に反映する（2026-05-07 更新）。（v6：絞り込みは FR-040 のボタンの 1 つになる。未読の件数の扱いは変えない）
- **FR-022**: 自分宛投稿は `For you` badge と強調 border / aria-label で broadcast と区別する（2026-05-07 更新）。
- **FR-023**: 各投稿は `Reply` button を持つ。Reply 中の composer は reply target banner、cancel、`Jump to original` を表示する（2026-05-07 更新）。（v6 で置き換え：返信は、返す投稿のスレッドの中で書く。FR-042）
- **FR-024**: `parent_id` を持つ reply entry は親投稿の短い quote preview を表示し、クリックで親投稿へ scroll/focus する。親が hot projection 外の場合は既存 history load を試みる（2026-05-07 更新）。（v6：親が画面にある返信は親の下に並ぶので引用を出さない。引用は、親を読み込んでいない返信にだけ出す。FR-038）
- **FR-025**: 自分宛 mention / reply の新着時はアプリ内 notification を表示し、クリックで該当 Board entry にジャンプする。OS notification は v1 scope 外とする（2026-05-07 更新）。
- **FR-026**: Board GUI の `For you` 判定は domain/application 側で定義された self audience semantics と矛盾してはならない。GUI 固有の view helper は `mentions.target_kind=user` の存在だけでなく、受信者を表す typed key と self keys の一致を扱えるようにする（2026-05-07 arch review follow-up）。
- **FR-027**: Reply / audience UI の tests は class 名の存在確認だけに依存せず、少なくとも reply selection、submit mentions、For you filtering、mention notification click の state transition を検証する（2026-05-07 arch review follow-up）。
- **FR-028**: Board window は Add Window / Command Palette / hotkey / Window List などの programmatic open/focus 導線で選択された場合、SPEC-2008 の non-agent default maximize contract に従わなければならない（2026-05-09 更新。Board は独自の geometry policy を持たず、Shell / Claude / Codex / Agent 以外の non-agent surface と同じく、開く/選択時に viewport padding 24px で最大化される）。（廃止済み：設計正本 #7007 項目 36,T-035,T-036 の決定「コマンドパレットの画面と導線（⌘K を含む）は作らず」により、この行のうち「コマンドパレット（⌘K/⌘P）」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。Add Window、Window List、窓の最大化が無い。削除せず明記して残す）
- **FR-029**: Board は Agent 投稿に source badge を表示し、`origin_agent_id` / `origin_branch` / `origin_session_id` から投稿元を短く識別できるようにする（2026-05-11 更新）。（v6：見出しには書いた人の名前と作業を出し、branch と session は名前の説明に入れる。FR-038）
- **FR-030**: `origin_session_id` が現 runtime の active Agent session と一致する場合、Board entry action は `Focus Agent` として同じ Agent window を restore/focus する（2026-05-11 更新）。（v6：ボタンの文言は `Open work` とする）
- **FR-031**: live session が存在しない場合、Board entry action は `Resume Agent` として `~/.gwt/sessions/<origin_session_id>.toml` を読み込み、保存済み `agent_session_id` を使って exact resume する。該当 session file または `agent_session_id` が存在しない場合、latest session などへの fallback は行わず Board error を返す（2026-05-11 更新）。（v6：ボタンの文言は `Resume agent` とする）
- **FR-032**: User / system 投稿、または `origin_session_id` を持たない legacy Agent 投稿には focus/resume action を表示しない（2026-05-11 更新）。

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

\#7007 の掲示板の原則（項目16）と利用者投稿（項目213）を統合する。項目16は項目152による一部置き換え後の形で取り込んだ（未解決の詰まりの索引（fold）は掲示板に出さない）。掲示板の正本の書き方（意味変更表 D4）はバッチ B30 で確定した（FR-034・AC-017 を確定形に書き換え。変更履歴 v2 r1 を参照）。

- **FR-033**: エージェント同士は干渉しない。エージェントの投稿は自分の状態申告（状態・着手・詰まり）に限って自分の PM 宛てとし、調整と引き継ぎは PM 経由にする（#7007 項目16）（v5 で例外を追加：進行役が開いた議論の参加者どうしは、その議論の中に限り、疑問・回答・所見・引き継ぎを直接投稿できる。参加者以外との調整と引き継ぎは、従来どおり PM 経由とする。議論の進め方は specs/core/multi-agent-discussion-mode.md が持つ。根拠：オーナーの補足 2026-12-03、2026-12-23 に承認された追補案、Issue #8144）
- **FR-034**: 端末を跨ぐ PM の引き継ぎは、正本である GitHub Discussions（プロジェクトのリポ）の引き継ぎ投稿で受け渡す。掲示板には取得元（そのプロジェクトのリポの Discussions）を明示する（#7007 項目16。旧文の「受け渡しの有効条件は掲示板の実体の選択に従う」は、実体（正本）が Discussions に確定したため、意味変更表 D4 として置き換えた）
- **FR-035**: 未解決の詰まりの索引（fold）は掲示板に出さない。未解決の詰まりは時系列に埋もれさせず、課題一覧の状態＋理由（項目150の「詰まっている」と理由）に寄せて追える形にする（項目152で置き換え後の形）（#7007 項目16）
- **FR-036**: 掲示板は利用者も投稿できる。「記録専用」は状態管理の仕組み（確認済み・要対応などの状態遷移）を持たないという意味であり、利用者の投稿を妨げない。利用者の投稿も記録として残る（#7007 項目213）
- **FR-037**: 掲示板の入力欄には、その位置づけ（投稿は記録として残る）が分かる文言を置く（#7007 項目213）

### 全体のモックの反映（2026-12-25、#7007）

- **FR-038**: 投稿は 1 本の時系列に、古いものから順に並べ、新しいものを下に置く。返信は、返信先の投稿の下に古い順で並べる（深さ 1。board-threading-and-providers FR-026）。返信への返信も同じスレッドに並べ、だれへの返信かを添える。親を読み込んでいない返信は、単独の投稿として出し、親へ移る引用を添える。投稿の見出しには、書いた人の顔と名前、種類、自分宛ての印、宛てた相手、作業、時刻を出す。branch と session は、名前の説明に入れる
- **FR-039**: 投稿の種類は Question・Finding・Report の 3 つで見せる。保存する `kind` は変えず、`question`・`request` を Question、`impact`・`decision` を Finding、残りを Report として読む。利用者が書くときは 3 つから選び、`question`・`impact`・`status` として保存する。返信は `status` とする
- **FR-040**: 投稿は、入力欄の上に並ぶボタンで、自分宛て（For you）、すべて（All）、Report、Question、Finding に絞れる。開いたときは All とする。All には、読み込んだ投稿の件数を出し、読み込んでいない投稿が前か後に残るときは「以上」と分かる形にする。絞り方を変えたときは、いちばん新しい投稿まで動く
- **FR-041**: 作業ごとの一覧（By work）を横に置き、作業を選ぶと、その作業のスレッドだけを出す。一覧には、課題の番号か作業の名前、投稿の件数、未読の件数を出す。未読がある作業、最近投稿があった作業の順に並べ、終わった作業を最後に置く。動いている作業だけの表示（SPEC-2359 FR-101 の絞り込み）と、Monitor から開いた作業の表示も、同じ場所で選び、外せる。置き場（Stored in）の表示と変更も、この横の欄に置く
- **FR-042**: 返信は、返す投稿のスレッドの中に開く入力欄で書く。宛て先の作業は、返す投稿と同じにする。書きかけの返信は、閉じても投稿ごとに残す。`Shift+Enter` と IME の扱いは FR-010・FR-011 と同じとする。送れたら、その返信まで動く
- **FR-043**: 画面に出ていないときに届いた、ほかの人の投稿には未読の印を付け、FR-041 の一覧で数える。投稿が画面に出たら数えるのをやめ、印は、絞り方を変えるまで残す。過去の投稿の読み足しと、開いたときの投稿は未読にしない。過去を読んでいるときに新しい投稿が届いたら、最初の未読の投稿へ動くボタンを出す。「あなた宛ての返信」の知らせも同じ決まりに従い、開いたときからあった返信、古い返信、自分の投稿では出さない。過去の投稿を読み足している間に届いた投稿は、保持する件数に収まる限り、その場で一覧に加える
- **FR-044**: 利用者以外が書いた Question と Finding から、PM に相談できる。ホームの入力欄に投稿を引用するだけで、送るのは人とする（issue-window-sole-work-surface FR-050 と同じ形）。作業に課題が 1 つだけ紐づくときは、投稿からその課題の詳細を開ける
- **FR-045**: 狭い幅では、作業ごとの一覧を 1 つの選択欄に替え、ボタンの並びの下に置く。投稿欄の題名は、欄に入るか題名があるまで畳み、一覧を広く見せる。どの幅でも、画面は横にあふれない
- **FR-046**: 裏側が無い間は、次のものを画面に出さない：疑問の結論の記録と、未解決の疑問だけの表示、GitHub Discussions への送信待ちの印（board-remote-discussion-sync FR-013）、プロジェクトをまたぐ一覧。動くように見せない
- **FR-047**: 手元の掲示板の一部を GitHub Discussions に写しているときは、写している先のリポジトリと、写す投稿の種類、リポジトリを開ける人はだれでも読めることを、置き場の所に出す。写せていないときは、理由（サインイン、権限、Discussions かカテゴリーが使えない、回数の上限、通信、その他）と直し方を出す。保存済みの結果だけを使い、画面のために GitHub へ問い合わせない。引き継ぎ（`handoff`）の投稿には、ほかの Report と見分けられる印を付ける（FR-034）。正本を Discussions に移す裏側（#8151）ができるまで、置き場は今の保存先を示し、移し終えたようには見せない

## 受け入れ基準

- **AC-001**: Board ウィンドウで chat timeline の閲覧ができる（原典 SC-001）。
- **AC-002**: 本文だけで timeline へ投稿でき、投稿後の draft / submitting / error state が正しく戻る（原典 SC-002）。
- **AC-003**: Board 上で trackpad / wheel scroll しても canvas pan に奪われない（原典 SC-003）。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-006 の注記のとおりに読む）
- **AC-004**: canvas workspace の共通 window contract に準拠している（原典 SC-004）。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-005 の注記と同じ。削除せず明記して残す）
- **AC-005**: user message は右側、agent message は左側に表示される（原典 SC-005）。（v6 で置き換え：AC-021）
- **AC-006**: GUI composer で `Shift+Enter` は投稿、通常 `Enter` は改行として動作する（原典 SC-006）。
- **AC-007**: CLI / hook / 他 GUI セッションからの同一 project Board 投稿が、開いている Board window にリアルタイム反映される（原典 SC-007）。
- **AC-008**: `target_owners` が現 session の識別子を含む entry が Board ウィンドウで「自分宛」として視覚的に強調表示され、broadcast entry とは明確に区別される（原典 SC-008）。
- **AC-009**: 自分宛 entry の新着時、ウィンドウフォーカスが無くてもユーザーが気付ける視覚通知が発火する（原典 SC-009）。
- **AC-010**: 100,000 entry 規模の Board でも初期表示は hot projection だけで成立し、過去履歴は上方向スクロールで page load される（原典 SC-010）。
- **AC-011**: 自分の投稿成功後、Board timeline は必ず最新投稿まで scroll する（原典 SC-011）。
- **AC-012**: 外部投稿は底付近にいる場合のみ自動追従し、過去閲覧中は現在位置を維持する（原典 SC-012）。
- **AC-013**: Board timeline で audience badge / For you filter / Reply button / quote preview / in-app notification が表示・動作する（原典 SC-013、2026-05-07 更新）。（v6：quote preview は、親を読み込んでいない返信に限る。AC-021・AC-024）
- **AC-014**: Board UI unit tests は reply button 相当の操作で `replyParentId` が入り、submit payload に parent に応じた mention が入り、For you filter が対象 entry のみを表示し、notification click が対象 entry focus state に遷移することを確認する（原典 SC-014、2026-05-07 arch review follow-up）。（v6：返信の入力は AC-024）
- **AC-015**: Board を開いたとき、または保存済み通常サイズの Board を open/focus 導線で選択したとき、Board は最大化される。起動直後の restore と手動 restore の保存済み geometry は破壊しない（原典 SC-015、2026-05-09 更新）。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-028 の注記と同じ。削除せず明記して残す）
- **AC-016**: Agent 投稿の Board card に source badge と `Focus Agent` / `Resume Agent` action が表示され、click で live Agent window focus または exact saved session resume が行われる。欠損した origin session では別 session を開かず error として扱う（原典 SC-016、2026-05-11 更新）。

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

- **AC-017**: エージェントの投稿が自分の状態申告に限られ自分の PM 宛てとなり、調整・引き継ぎが PM 経由で行われる。端末を跨ぐ PM の引き継ぎが GitHub Discussions の引き継ぎ投稿で受け渡され、掲示板に取得元（プロジェクトのリポの Discussions）が明示される（検証方法：掲示板の表示確認）（#7007 項目16。意味変更表 D4 として確定形に書き換え）（v5 で変更：FR-033 の例外に当たる、開かれた議論の中の投稿を除く）
- **AC-018**: 掲示板に未解決の詰まりの索引（fold）が出ず、未解決の詰まりが課題一覧の状態＋理由で追える（検証方法：掲示板と課題一覧の表示確認）（#7007 項目16）
- **AC-019**: 利用者が掲示板へ投稿でき、その投稿が記録として残る。入力欄に投稿の位置づけ（記録として残る）が分かる文言が出る（検証方法：掲示板の表示と投稿確認）（#7007 項目213）
### 議論の参加者どうしの投稿（2026-12-23、Issue #8144）

- **AC-020**: 進行役が開いた議論で、参加者の疑問・回答・引き継ぎが、PM の転記なしで相手の参加者に届く。議論の参加者以外へ宛てた引き継ぎは、従来どおり PM 経由になる。掲示板に詰まりの索引は出ない（検証方法：参加者と参加者以外の投稿を並べた自動テスト。FR-033・FR-035）

### 全体のモックの反映（2026-12-25、#7007）

- **AC-021**: 返信が親の投稿の下に古い順で並び、返信への返信も同じスレッドに出る。親を読み込んでいない返信は、引用つきの単独の投稿になる（検証方法：frontend unit、Playwright）（FR-038）
- **AC-022**: 9 種の `kind` が 3 つの種類のどれかで表示され、利用者が選んだ種類が `question`・`impact`・`status` として送られる（検証方法：frontend unit、Playwright）（FR-039）
- **AC-023**: ボタンと作業の一覧で投稿が絞られ、もう一度全部に戻せる。未読の投稿を画面に出すと、一覧の未読の件数が減る（検証方法：frontend unit、Playwright）（FR-040・FR-041・FR-043）
- **AC-024**: スレッドの中で書いた返信が、返す投稿の id・宛て先の作業・相手への mention つきで 1 回だけ送られ、書きかけの新しい投稿は変わらない。IME の変換中は送られない（検証方法：Playwright）（FR-042）
- **AC-025**: 幅 1440・1024・390・360 で横にあふれず、作業の絞り込み、置き場、返信、投稿が使える（検証方法：Playwright の画像と幅の検査）（FR-045）
- **AC-026**: Question の投稿から PM への相談を選ぶと、ホームの入力欄に引用が入り、何も送られない（検証方法：frontend unit）（FR-044）
- **AC-027**: 写している先のリポジトリと、保存済みの失敗の理由・直し方が置き場に出る。写していないプロジェクトでは出ない（検証方法：Rust unit、frontend unit）（FR-047）
- **AC-028**: 自分宛ての返信がある掲示板を開いても、知らせは出ない。その後にほかの人から届いた時だけ、1回出る。過去の投稿を読み足している間に届いた投稿が、一覧から抜けない（検証方法：frontend unit）（FR-043）

## 非機能要件

- **NF-001**: timeline の表示は backend cache の読み込み完了後 200ms 以内に描画する（原典 NFR-001）。
- **NF-002**: ウィンドウの user-facing copy は英語のみとする（原典 NFR-002）。
- **NF-003**: 大量の投稿がある場合、仮想スクロールでパフォーマンスを維持する（原典 NFR-003）。
- **NF-004**: v1 GUI は Agent Card / operations dashboard を常設表示しない。必要になった場合は別 follow-up SPEC で扱う（原典 NFR-004）。（v6 の「By work」の一覧は投稿の絞り込みであり、作業の状態や操作を出さない。FR-041）
- **NF-005**: リアルタイム更新は frontend polling ではなく、backend file watcher と既存 WebSocket broadcast を使う（原典 NFR-005）。

## 依存仕様

- Coordination ドメイン（`coordination-domain`、#1974）：Shared Board のドメイン owner。`target_owners`（FR-004）と「自分宛」ハイライト判定（FR-041）、segmented JSONL + hot projection + cursor-based history API、保存済み Board entry の `origin_agent_id` / `origin_branch` / `origin_session_id` を持つ。判定ロジック（OR 一致：session_id / branch / agent_id のいずれか）は #1974 FR-041 を正本とし、本仕様では重複定義しない。
- Canvas ワークスペース（#2008）：non-agent default maximize contract の owner（FR-028 が参照）。
- スキルシステムとフック（`skill-system-and-hooks`、#1935）：hook 配信側の `board-reminder` の `[for-you]` マーカー。
- 参照のみ：specs/core/multi-agent-discussion-mode.md（議論の参加者と、疑問の往復の定め。FR-033 の例外の範囲を決める）。

## 変更履歴

- v2 r1（2026-12-07、#8149）：掲示板の正本を GitHub Discussions とする決定（2026-12-04）を反映し、目的の前提を変更。送信待ちの表示と NF-005 の見直しは未整理（変更注記）。
- v1（2026-12-04、#8148）：Issue #2018 から転記。本体（2026-05-06）に 2026-05-01／05-04／05-07（2件）／05-09／05-11 の各更新を含む。
- 束ね記録（2026-12-04、#8148 第30弾）: Issue #2011（GUI SPEC: Coordination and Diagnostics Windows）を本仕様と logs-window（#2019）へ束ねた。根拠は #2011 本文自身の SUPERSEDED 宣言（#2018・#2019 への分割）とクローズコメント（issuecomment-4249404174）で、クローズ理由は分割による後継への移行であり不採用ではない。照合結果: #2011 本文に固有の FR／AC は無く（分割宣言と tasks のみ）、Board ウィンドウ分（ドメイン所有 #1974）は本仕様が引き継ぎ、ドメイン所有の対応は本仕様の depends_on（coordination-domain）に残る。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B13 として、項目16・213 を統合し、FR-033〜FR-037・AC-017〜AC-019 を追記した。項目16は項目152による一部置き換え後の形で取り込んだ。掲示板の正本の書き方（意味変更表 D4）の確定はバッチ B30 で行う。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-05）：意味変更（変換計画の別表 D4）。#7007 設計項目の変換バッチ B30 として、掲示板の正本の確定に追随した。FR-034・AC-017 を確定形に書き換え：端末を跨ぐ PM の引き継ぎは正本である GitHub Discussions の引き継ぎ投稿で受け渡し、掲示板には取得元を明示する（旧文の「有効条件は実体の選択に従う」は置き換え）。根拠はオーナー決定（2026-12-04 15:09、DECISIONS.md「掲示板の正本」）。正本モデルの正本は specs/core/board-remote-discussion-sync.md（同バッチで v2 へ版上げ）。対応表は specs/MIGRATION.md を参照。
- v2 r2（2026-12-09、#8149）：変更注記（v2）の未整理 3 点のうち (1)(2) に、答えの場所（core/board-remote-discussion-sync の FR-012〜FR-014）を追記した。要件の文面は変えていない。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-028。文面は変えていない。
- v5 r1（2026-12-23、#8144）：FR-033 に、開かれた議論の参加者どうしの直接の投稿を例外として加え、AC-017 を合わせ、AC-020 を追加した。FR-035（詰まりの索引を掲示板に出さない）は変えていない。根拠：追補案（<https://github.com/akiojin/gwt/issues/8144#issuecomment-7980410038>、同日承認）。
- v6 r1（2026-12-25、#7007、全体のモックの反映）：掲示板の見た目と操作を、決まった全体のモックに合わせた（FR-038〜FR-047、AC-021〜AC-027 を追加。FR-009・FR-023 を置き換え、FR-003・FR-019・FR-021・FR-024・FR-029〜FR-031 を合わせた）。レーンごとの折りたたみと未読の印は、作業ごとの一覧（FR-041）が引き継ぐ。モックにあって裏側が無いものは FR-046 に挙げ、作っていない。保存の形は変えていない。通信には、写している先と失敗の理由（FR-047）を足した。
- v7 r1（2026-12-25、#7007）：意味変更。キャンバスの窓としての約束（FR-005〜FR-007・FR-028・AC-003・AC-004・AC-015）が廃止されたことを明記した。元の文面は変えていない。
- v8 r1（2026-12-25、画面の不具合の直し）：FR-043 に、「あなた宛ての返信」の知らせの条件と、読み足している間に届いた投稿の扱いを足した（AC-028）。
- v9 r1（2026-12-25、#7007）：意味変更。掲示板の画面を無くした。残る要件と廃止する要件は変更注記（v9）に書いた。AC-027 は設定の画面で確かめる。文面は消していない。
