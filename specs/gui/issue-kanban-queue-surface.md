---
id: issue-kanban-queue-surface
title: Issue サーフェスを Kanban 化し、実装キューを明示投入方式へ変える
area: gui
version: 3
revision: 1
status: current
depends_on:
  - issue-monitor-autonomous-mode
  - issue-window-primary-surface
  - agent-tier-auto-selection
issues:
  - 4499
supersedes_issues:
  - 4499
---

# Issue サーフェスを Kanban 化し、実装キューを明示投入方式へ変える

> 転記注記: 原典は Issue #4499 のコメント格納型 SPEC（2026-11-09 再投稿の 2 部、コメント ID 6754130610／6754131024）。FR-001〜FR-014・FR-5491・FR-R1／FR-R2・FR-H1／FR-H2・FR-L1〜FR-L3 は原典 ID を保持し、原典 AC-1〜AC-23 を AC-001〜AC-023 へ対応づけた（原典のチェック欄は持ち越さない）。AC-5491・AC-R1〜AC-R3・AC-H1〜AC-H3・AC-M1〜AC-M3・AC-L1〜AC-L3 は原典 ID を保持する。#6922 節の散文要件 3 件は原典に ID がないため転記時に FR-015〜FR-017 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典の成功基準・方針・フェーズ・レイアウト決定は設計節へ要約転記した。状態注記: Issue は完了クローズ。原典 artifact 内では AC-L1〜AC-L3 が未チェックのまま残っている（クローズ時点の artifact の状態であり、転記ではチェック欄を持ち越さない）。原典の独立 owner レビュー（2026-10-23）では AC-12／AC-17／AC-22／AC-23 が FAIL とされたが、その後の T-F1／T-F2 で当該 4 件の実装者側証拠が揃い配送された経緯を設計節に記録する。

## 目的と対象範囲

現行 Issue サーフェスの分かりにくさを解く。open な Issue がすべて同じリストに並び「これから実装されるもの」と「されないもの」が区別できず、状態は行内バッジに埋もれ、起動順も操作の結果も画面から読み取れない。本仕様は、実装キューを「open な Issue が自動で入る」方式から「ユーザーが明示的に入れたものだけが実装対象」になる方式へ変え、その操作面を Kanban として作り直す（ユーザー裁定 2026-09-18）。状態を列で表すことで、カードの所属列が状態そのものになり、列内の上下が順番になり、ドラッグという操作自体が状態変更になる。

## 対象外

- ラベル許可リストによる自動投入（#4158）。手動選択が入った後に併用するかを別途判断する
- `priority_order` の廃止。Queued 列内の並び順として引き続き使用する
- 複数マシン運用（ホスト別キューの共有・claim）。`terminal_queues` はホスト別の構造を持つが、本仕様は単一マシンを前提とする
- Board / Work サーフェスの Kanban 化。本仕様は Issue サーフェスのみ

## 用語

- **実装キュー（implementation queue）**: ユーザーが実装対象として選んだ Issue の順序付き集合。`terminal_queues` が実体
- **Backlog**: open だが実装キューに入っていない Issue。実装 agent は起動しない
- **Queued**: 実装キューに入っており、枠が空けば起動する Issue
- **Active**: 実装 agent が起動中の Issue
- **列（column）**: Kanban の縦のまとまり。Issue が属する状態そのもの
- **カード**: 1 件の Issue

## 振る舞い

- シナリオ 1（実装させたい Issue を選んで投入する）: ユーザーが Issue サーフェスを開くと Backlog 列に open な Issue が並び、この時点ではどれも実装されない。実装させたい Issue のカードを Queued 列へドラッグすると、Queued に入った Issue だけが枠が空き次第 Active へ移り、実装 agent が起動する。
- シナリオ 2（まとめて投入する）: Backlog 列で複数のカードを選択し、まとめて Queued 列へドラッグする、または一括操作で Queued へ移す。1 回の操作で全件がキューに入る（1 件ずつ送信しない）。
- シナリオ 3（実装をやめる）: Queued のカードを Backlog へ戻すと、まだ起動していなければ起動しなくなる。起動済みの場合は実行中の agent に影響しない（停止は既存の停止操作で行う）。
- シナリオ 4（順番を変える）: Queued 列の中でカードを上下にドラッグすると、その順で起動する。
- シナリオ 5（Issue #5491 節の受け入れシナリオ。元は ID なし、転記時に付番）: stale な active Work と queue 所属のある needs_human 行でも、launch がなければ Active は0件。カードに判断理由が見え、選択すると詳細が開く。live launch が1件加われば Active 列・ヘッダー・statusbar は1件になる。

## 機能要件

- **FR-001**: Issue サーフェスを列構成の Kanban として描画する。既定の列は Backlog / Queued / Active / Done。
- **FR-002**: Backlog → Queued への移動を「実装キューに入れる」操作とし、`issue.monitor.queue.push` に対応させる。
- **FR-003**: Queued → Backlog への移動を「キューから外す」操作とし、`issue.monitor.queue.remove` に対応させる。
- **FR-004**: Queued 列内の並べ替えを `issue.monitor.queue.move` に対応させ、表示順と起動順を一致させる。
- **FR-005**: 複数カードの選択と一括移動を可能にし、1 回の送信にまとめる（`issue_numbers` に全件を載せる）。
- **FR-006**: Active 列と Done 列はシステムが決める。ユーザーはここへ直接ドラッグできない。誤操作を受け付けず、理由を示す。
- **FR-007**: `is_auto_improve_candidate` を変更し、実装キューに入っている Issue だけを候補とする。open であることは候補の条件にしない。
- **FR-008**: 操作が backend に受理されなかった場合、成功したように見せない。カードを元の列に戻し、理由を表示する。
- **FR-009**: 既存の行内アクション（launch-now / requeue / configure など）をカード上でも利用できるようにし、リスト UI で行えた操作を失わない。
- **FR-010**: Operator Design System の token と共有 primitive を使用し、raw hex / rgb / 独自 palette を新規 CSS に直書きしない。
- **FR-011**: 自動投入の ON / OFF トグルを提供する。ON のとき、Backlog の Issue が上限件数まで自動で Queued に入る。既定は OFF（ユーザーが選んだものだけが実装される）。`terminal_queue_auto_refill` / `terminal_queue_auto_refill_limit` を実体とする。
- **FR-012**: FR-011 のトグルは Issue（Kanban）サーフェスに置く。自律実行の `monitor-autonomous` トグルと同じ場所・同じ並びに置き、「キューにどう入るか」と「入ったものを自動実行するか」を一望できるようにする。JSON operation からも設定できるようにする。#4271 は適用しない（あちらは `auto_apply_updates`＝アプリ全体の更新方針を Settings へ移す話で、本トグルは Issue キュー自体の挙動であり層が異なる）。
- **FR-013**: 自動で入ったカードと、ユーザーが入れたカードを Queued 列上で区別できるようにする。`queued_by`（`auto-refill` / ユーザー）を表示の根拠とする。
- **FR-014**: 自動投入が ON でも、ユーザーは Queued から Backlog へ戻せる。戻したものが同じスキャンで再投入されない（戻す操作が自動投入に打ち消されない）。
- **FR-015**: Auto-refill を ON にする要求の limit が 0 の場合、共通設定処理が既定値 3 を保存する。正の設定値は保持する（原典 #6922 節。元は ID なし、転記時に付番）。
- **FR-016**: Settings は保存済みの Refill limit（0 を含む）を表示する（原典 #6922 節。元は ID なし、転記時に付番）。
- **FR-017**: Auto-refill ON かつ Monitor STOPPED の場合、Queued の空メッセージとスイッチ付近で Monitor START により補充が始まることを案内する。補充は従来どおり Monitor の scan で実行する（原典 #6922 節。元は ID なし、転記時に付番）。補充対象の選定、明示除外、起動スケジューラは変更しない。
- **FR-5491**: live な agent window がない needs_human / blocked_by_claim または blocked Work の行は、過去の Work の active_agents や queue 所属より判断待ちを優先し Backlog に置く。Needs human / Blocked by claim badge と原因を表示し、カードから詳細を開ける。live な同一 owner の window がある場合の Active 判定は維持する（Issue #5491）。
- **FR-R1**: Backlog↔Queued の drop は確定した queue 所属に従って表示し、移動できない場合は既存フィードバック欄に理由を表示する。カード不在・不正な drag・同じ列・接続不在も無言で終了しない（2026-10-23 再開、PM comment 6361806261）。
- **FR-R2**: 既存の queue control の拒否通知と monitor status/inbox の拒否・除外理由を操作結果に反映する。hold / allowed_labels / not_ready の policy を新設・変更せず、実際に届いた理由を表示する。
- **FR-H1**: Monitor は hold ラベルの有無を起動 admission に使わない。Queued の open Issue は当該ラベルがあっても候補になり、Backlog の Issue は起動しない。source-trust の除外は fail-closed のままとし、hold ラベルではなく実際の理由を表示する（hold ラベル廃止、2026-10-23）。
- **FR-H2**: 移行では、hold ラベルの付いた open Issue 8 件（#2359／#3340／#4249／#4740／#4810／#4895／#5333／#5429）を先にキューから外してから hold ラベルを外し、auto-refill と urgent admission の下で手動除外を保持する。保存済みの孤児 terminal 所属も正規の queue operation で除去する。
- **FR-L1**: Settings はリポジトリの GitHub ラベル名と色から複数選択でき、自由文のラベル入力は受け付けない。リポジトリ単位のキャッシュで Settings を開くたびの再取得を避け、明示的な更新では全ページを取得する。読み取り失敗時はキャッシュ済みラベルと設定済み選択を保持し、エラーを表示する（Issue #6211）。
- **FR-L2**: 正常に読み込まれたカタログに無い設定済みラベルは利用不可として印を付け、除去できる状態に保つ。カタログが未知・未読込のときはラベルが削除されたと主張しない。
- **FR-L3**: Kanban の Issue カードは同じカタログを使い、色付きラベルチップを最大 3 件と超過件数を表示する。長い名前でカードが広がらない。色メタデータは検証済みの外部 GitHub データとして扱い、レイアウトと中立色は Operator token を使う。カードごとのリクエストは行わない。

## 受け入れ基準

- **AC-001**: Issue サーフェスが Backlog / Queued / Active / Done の列を持つ Kanban として描画される（検証方法：原典 AC-1）。
- **AC-002**: Backlog のカードを Queued へドラッグすると、その Issue が実装キューに入る。backend に `issue_numbers` を含む 1 回の push として届く（検証方法：原典 AC-2）。
- **AC-003**: Queued のカードを Backlog へ戻すとキューから外れ、未起動なら起動しなくなる（検証方法：原典 AC-3）。
- **AC-004**: 複数カードを選択してまとめて移動でき、1 回の送信にまとめられる（検証方法：原典 AC-4）。
- **AC-005**: Queued 列内の並べ替えが起動順に反映される（検証方法：原典 AC-5）。
- **AC-006**: Active / Done へのユーザー操作によるドラッグは受け付けず、理由が表示される（検証方法：原典 AC-6）。
- **AC-007**: `is_auto_improve_candidate` が実装キュー所属で判定し、キューに入れていない open Issue では実装 agent が起動しないことを回帰テストで固定する（検証方法：原典 AC-7）。
- **AC-008**: backend が操作を受理しなかった場合にカードが元の列へ戻り、エラーが表示される（検証方法：原典 AC-8）。
- **AC-009**: リスト UI で可能だった行内アクションがカードでも実行できる（検証方法：原典 AC-9）。
- **AC-010**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-001〜AC-009 を実測し、console / page error がゼロであることを確認する（検証方法：原典 AC-10）。
- **AC-011**: Operator token と共有 primitive の使用が frontend contract test で固定される（検証方法：原典 AC-11）。
- **AC-012**: 自動投入の ON / OFF トグルが Issue（Kanban）サーフェスの `monitor-autonomous` と同じ場所にあり、既定が OFF であることを確認する。OFF の間は Backlog の Issue が自動で Queued に入らない（検証方法：原典 AC-12）。
- **AC-013**: トグルを ON にすると上限件数まで自動で Queued に入り、上限を超えて入らないことを回帰テストで固定する（検証方法：原典 AC-13）。
- **AC-014**: 自動で入ったカードとユーザーが入れたカードが Queued 列上で区別でき、`queued_by` が表示の根拠になっている（検証方法：原典 AC-14）。
- **AC-015**: 自動投入が ON の状態で Queued から Backlog へ戻した Issue が、次のスキャンで自動的に再投入されない（検証方法：原典 AC-15）。
- **AC-016**: `cargo test -p gwt-core -p gwt --all-features --no-fail-fast` と `cargo clippy --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-16）。
- **AC-017**: Monitor の操作列から、**ラベルの無いアイコンのみのコントロールを無くす。** 現状の `ERROR` / `Active 3/3` / `Queue 195` / `AUTONOMOUS` / `Max` / `STOP` / `AUTO-APPLY UPDATES` / 歯車 は 2 行に 8 個が並び、歯車はラベルを持たない。 **状態表示と操作を分け、各操作が可視のラベルを持つ**ことを frontend contract test で固定する。ホバーでしか読めない tooltip はラベルとして認めない。（検証方法：原典 AC-17）。
- **AC-018**: **Issue サーフェスのフィルタを 1 段に収める。** 現状の `OPEN|CLOSED|ALL` / `LIST|SPLIT` / `All work states` の 3 段のうち、 **Kanban の列が状態を表すため `OPEN|CLOSED|ALL` と `All work states` は重複する。** どれを残しどれを畳んだかを本文に記録し、本文が見える前に消費する縦幅が現状より小さいことを実測で示す。（検証方法：原典 AC-18）。
- **AC-019**: **`issue.monitor.launch_now` が terminal queue への明示投入も行う。** FR-007 適用後も「`launch_now` した Issue が実際に起動する」ことを回帰テストで固定する。 **`priority_order` の更新だけでは起動しないことを RED で先に確認すること。** これを欠くと、FR-007 が着地した瞬間に PM の唯一の明示起動手段が黙って壊れる。（検証方法：原典 AC-19）。
- **AC-020**: **queue が未定義・空のとき、「Queued が空なので何も起動しない」ことが画面から読み取れる。** 移行直後は Queued 列が空になり艦隊が停止する。これは仕様どおりだが、 **理由が画面から分からなければ障害と区別がつかない。** 空列のプレースホルダ等で示す。（検証方法：原典 AC-20）。
- **AC-021**: **右ペインのプレビューを失わない。** SPEC-3671 FR-007 / FR-008 / FR-009 が着地済みの機能であり、Kanban 化で落としてはならない。 FR-007  選択中の Issue にひもづくエージェントの端末出力をライブ表示する FR-008  そのペインは入力を受け付けない（`readOnly`） FR-009  同時表示は 1 件のみ。選択変更で表示先を切り替える **カード選択がその切り替えのトリガになる。** `windowize-issue-preview` による Canvas への切り出しも維持する。担当エージェントが居ない Issue を選んだときは、理由（Queued 待ち / 着地済み）を出す。（検証方法：原典 AC-21）。
- **AC-022**: **段（tier）をカードに出し、カードから上書きできる。** SPEC #4774 が入れる段の自動選択に対する操作面であり、UI が無いと #4774 の FR-011（Issue 単位の上書き）が使えない。 Active のカード      実行中の段それ以外のカード      次に走る段プレビューのヘッダ    実行中の段と、その (provider / model / effort) 上書き               カードまたはプレビューから 1 段上げられる **#4774 が未着地の間は、段の表示を出さない分岐で構わない。** ただし **出す場所と操作を本 SPEC で決めておく**こと。あとから足すと Kanban を作り直すことになる。（検証方法：原典 AC-22）。
- **AC-023**: **Issue の本文と受け入れ基準を Kanban から離れずに読める。** カードを選ぶと、右ペインでその Issue の本文・受け入れ基準・投入元（手動 / 自動）・段が読める。エージェントの出力表示と同じ面に置き、切り替えて見られること。旧リスト UI には本文閲覧の導線があり、AC-9 の行内アクション棚卸しはこれを含んでいない。（検証方法：原典 AC-23）。
- **AC-5491**: Issue #5491 の AC-1〜3（launch のない判断待ち行の Backlog 配置）を unit と headed Chromium dark/light（console/page error ゼロ）で確認し、修正 source を develop へ配信する（検証方法：原典 AC-5491）。
- **AC-R1**: Backlog → Queued（および Queued → Backlog）への drop は必ず移動成功か移動できない理由の表示になり、無言終了を残さない（検証方法：原典 AC-R1）。
- **AC-R2**: サーバーが queue 追加を拒否した場合、その拒否理由をカードまたはフィードバック欄に表示する（検証方法：原典 AC-R2）。
- **AC-R3**: 受理される Issue と拒否される Issue の双方で、既存 unit と headed Chromium dark/light の回帰テストを実行し、console/page error ゼロを確認する（検証方法：原典 AC-R3）。
- **AC-H1**: Monitor は hold を起動 admission に使わず、Backlog がオペレータの除外機構となり、HoldExcluded が hold ラベルの理由として現れない（検証方法：原典 AC-H1）。
- **AC-H2**: Issue #2359／#3340／#4249／#4740／#4810／#4895／#5333／#5429 が先にキューから外され、次に hold ラベルが外され、意図しない起動や再投入が起きない（検証方法：原典 AC-H2）。
- **AC-H3**: 回帰テストで (a) hold ラベルの付いた Queued Issue が起動候補になること、(b) Backlog の Issue はラベルによらず起動しないことを示す（検証方法：原典 AC-H3）。
- **AC-M1**: Issues 上部を、押せない label/value の状態行（Monitor / 実行枠 / Queued / Backlog / 検証枠 / 最終 scan）、可視ラベル付き操作行、検索/view の filter 行の DOM・表示順とする。既存の live agent census や通知導線は保持する（検証方法：原典 AC-M1、承認モック整合の PM 裁定 6391025819、2026-10-25）。
- **AC-M2**: 承認本文の列規則・件数、Backlog 初期 5 件と残件表示、番号→タイトル→ラベル/投入元バッジ、3px の所属線、Active の活動情報を照合し、差分を既存表示経路で修正する。残件から全件へ到達でき、検索・選択・仮想化・preview を保持する（検証方法：原典 AC-M2）。
- **AC-M3**: 既存回帰と実 Chromium headed dark/light で変更を検証し、console/page errors ゼロ。PR に承認本文の構造記述と dark/light 実装スクショを並置し、相違・後続境界を明記する（検証方法：原典 AC-M3）。
- **AC-L1**: Issue #6211 の AC-1／2／3 が、実 Settings 操作、キャッシュ再利用、手動更新、更新失敗時の保持、利用不可の設定済みラベルを通して成立する（検証方法：原典 AC-L1）。
- **AC-L2**: Issue #6211 の AC-4／5 が、件数制限付きの色付きカードチップ、既存の仮想化、選択 p95 が 50ms 未満であることを通して成立する（検証方法：原典 AC-L2）。
- **AC-L3**: 既存回帰チェックと checkout/fresh-HOME の Chromium headed dark/light が console/page error ゼロで通り、必須 CI が成功し source が develop へマージされる（検証方法：原典 AC-L3）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-monitor-autonomous-mode（#3200。自動投入トグルと隣り合う自律実行トグルの置き場所）
- issue-window-primary-surface（#3671。AC-021 の右ペインプレビューの前提）
- agent-tier-auto-selection（#4774。AC-022 の段表示・上書きの前提）

関連する既存 Issue: #4225（PR。`terminal_queues` と `issue.monitor.queue.push/remove/move` のバックエンド。本仕様の前提）、#4243（`/ws` の `FrontendEvent` に queue remove variant が無い配線の欠落。本仕様の前提）、#4498（リスト UI + チェックボックス案。本仕様に差し替えられた）、#4158（ラベル許可リストによる opt-in。別方式として保留）、#4271（`auto_apply_updates` の Settings 移行。本仕様には適用しない）、#4231（admission の観測性）、#5491・#6211・#6922（本仕様へ節として取り込まれた後続 Issue）。

## 設計

原典の方針: 既存資産の上に載せ、作り直さない。キュー操作の backend は PR #4225 に実装済みであり、本仕様が足すのは描画層と、キュー所属を起動判定の正本にする 1 箇所である。フェーズは Phase 0（PR #4225 の着地が前提）→ Phase 1（起動判定をキュー所属へ移す。ユーザー要望の本体であり UI より先に成立させる）→ Phase 2（Kanban 描画、読み取りのみ）→ Phase 3（ドラッグと複数選択の配線）→ Phase 4（自動投入トグル）→ Phase 5（実測検証）。

原典の成功基準: `cargo test -p gwt-core -p gwt --all-features --no-fail-fast`、`cargo clippy --all-targets --all-features -- -D warnings`、Node テスト一式が全 PASS し、headed E2E で Backlog → Queued のドラッグによって実際に実装 agent が起動するところまでを実操作で確認でき、console / page error がゼロであること。

画面レイアウトの決定事項（2026-09-29 ユーザー承認）: ヘッダは 3 段（1 段目＝押せない状態表示、2 段目＝可視ラベル付き操作、3 段目＝フィルタ 1 段）。2 つのトグル（自動投入・自律実行）は隣接させる。列は 4 つでヘッダに「その列の規則」と件数を常時出す。Backlog は先頭 5 件だけ描き末尾に残件数を出す。カードは左端 3px の縦線で所属を示し、`あなた` / `自動` のバッジをテキストでも出す（色だけに頼らない）。ドラッグへの応答は受理列と拒否列で視覚的に区別し、拒否理由は約 4 秒で自動的に消える。Queued が空のときは破線枠のプレースホルダで「何も起動しません」と理由を示す。見た目は既存の `GWT · OPERATOR` の視覚言語を維持し、配色は Operator Design System の token を使う。

PM 裁定（2026-09-29）: `launch_now` の同時変更は本仕様の同一配送で行う（分離すると FR-007 着地の瞬間に PM の唯一の明示起動手段が壊れる窓が生じる）。admission / cancellation / disk rebase / order / projection は `terminal_queues` 一本に揃え、UI 専用キューや互換層は新設しない。queue 未定義時は「全 open 通過」を残さず、未定義も空も起動しないが正とし、黙って止めない（AC-020）。

配送と独立レビューの経緯（原典の記録）: 独立 owner レビュー（2026-10-23）は AC-1〜AC-23 のうち AC-12／AC-17／AC-22／AC-23 を FAIL とした。その後 T-F1（PR #6255）で AC-12／AC-17、T-F2（PR #6258）で AC-22／AC-23 の実装者側証拠が揃い配送された。承認モック整合（AC-M1〜AC-M3）は PR #6271 で配送され、ドラッグ応答（T-M10）は PR #6763 で配送された。過去の owner-wide 独立 FAIL verdict は履歴として保持され、通常の fresh 独立再レビューは別判定として維持される。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4499 から転記（#8148 第12弾）。
- v2 r1（2026-12-08、#8149）：機能要件 0 行・受け入れ基準 7 行（計 7 行）の文面を、原典（Issue #4499 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-09、#8149）：原典に同じ ID の無い行（AC-001〜AC-023、FR-015〜FR-017）を原典（Issue #4499 の spec コメント 6754130610／6754131024）と照合し、いずれも原典と同文であることを確かめた（差し替えなし）。原典の Issue #5491 節にあって本ファイルに無かった ID なしの受け入れシナリオ 1 件を、「振る舞い」へシナリオ 5 として原文のまま追加した。既存の行は変更なし。
