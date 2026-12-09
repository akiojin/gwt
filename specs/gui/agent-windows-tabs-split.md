---
id: agent-windows-tabs-split
title: エージェント窓を自由配置キャンバスからタブ／分割へ（Works / Agents 面の分離と共通名簿化を含む）
area: gui
version: 1
revision: 2
status: current
depends_on:
  - issue-kanban-queue-surface
  - agent-tier-auto-selection
  - issue-window-primary-surface
issues:
  - 4777
supersedes_issues:
  - 4777
---

# エージェント窓を自由配置キャンバスからタブ／分割へ（Works / Agents 面の分離と共通名簿化を含む）

> 転記注記: 原典は Issue #4777 のコメント格納型 SPEC（2026-11-16 再投稿の 4 部、コメント ID 6919194962／6919195504／6919195972／6919196346、約 202,000 字）。本文は節インデックスのみで仕様実体はコメント側にある。原典は FR を持たず受け入れ基準（AC-1〜AC-88、AC-83a／83b／83c）で構成されるため、基底の規範文（背景の「守る性質」2 件と言語方針）から FR-001〜FR-003 を転記時に付番した（MIGRATION.md の付番対応表に記録）。FR-6749・FR-SI1／FR-SI2・FR-NRP1／FR-NRP2 は原典 ID を保持する。原典 AC-1〜AC-88 を AC-001〜AC-088 へ対応づけ、AC-83a〜AC-83c は原典 ID を保持した（原典のチェック欄は持ち越さない）。番号の再利用: 原典では 2026-11-09 のユーザー追補 2 件が AC-44／AC-45／AC-46 と AC-85／AC-86／AC-87／AC-88 を別の内容で再利用している。改番せず、出典（節名）を併記して区別する。改訂関係: AC-002 は 2026-10-24 改訂で縦リストへ置き換えられ、AC-010（Columns 保存）は同改訂で取り下げ、AC-003 のタブは Agents 面では使わないことになった。AC-041／AC-055 のうち Issue Settings で担当者や優先度を選ぶ部分は 2026-11-09 追補で廃止され、AC-068 は 2026-11-10 改訂で「名前は共有、担当は排他にしない」へ書き換えられた。状態注記: Issue は open（再オープン済み）。原典で未チェックのままの AC は AC-025〜AC-027、AC-043、AC-053〜AC-060、AC-066〜AC-082（AC-078〜AC-080 は #6749 裁定で未チェックへ戻された）、添付節の AC-085〜AC-088、2026-11-09 追補の AC-44〜AC-46 と AC-85〜AC-88 であり、本仕様は改訂が継続中である。

## 目的と対象範囲

エージェント窓の自由配置キャンバスを、タブ／分割とアプリが配置を決める一覧面へ置き換える（ユーザー、2026-09-29）。守るべき性質は 2 つあり、片方だけでは失敗である。(1) 走っているエージェントが全部動いていることが、ぱっと見で分かる。(2) そのうえで、ウィンドウを自由な座標に置き、その配置をユーザーが覚えることは捨てる。自由配置は「全部見える」を実現する手段の 1 つでしかなく、目的ではない。配置をアプリが決めても「全部見える」は達成できる。加えて、UI の読み取れなさ（「段」や「あなた」等の表示の意味が分からない）に対し、ホバーとキーボードフォーカスで説明を出すことを含む。その後の再オープン群で、Agents 面のリスト形式化、Works 面と Agents 名簿の分離、名簿の gwt 全体共通化、登録メンバーの実行設定編集、担当割り当ての規則までが本仕様の範囲に取り込まれた。

## 対象外

- Issue 本文と受け入れ基準の閲覧（issue-kanban-queue-surface の AC-023 で扱う）
- 段（tier）の決定ロジック（agent-tier-auto-selection）
- Kanban の列構成そのもの（issue-kanban-queue-surface）

## 用語

- **Works 面**: 動作中の作業（走っている全エージェント）を 1 エージェント = 1 行で表示する面
- **Agents 面**: エージェント名簿（登録メンバー）を表示・管理する面。gwt 全体で共通の名簿
- **surface**: レールで選択する表示面（PM 面 / Shell 面 / Works 面 / Agents 面等）。各面は開く対象を独立に選べる
- **休止（Resting）**: 名簿に登録されたまま無効化されている状態。登録・履歴・保存設定は保持される

## 振る舞い

- Kanban の Active 列の各カードが担当エージェントの最新出力を数行そのまま表示し、走っている launch が複数あればすべてが同時に見える。
- エージェントのウィンドウはタブとして開け、切り替えとクローズができる。クローズは画面を閉じるだけで、エージェントを停止させてはならない。閉じたタブは同じエージェントを再度開ける。
- 編集領域は 2 つに分割でき、各面は開く対象を独立に選べ、同じ対象を両面で開ける。
- Works 面で行を選ぶとそのエージェントの端末が全画面で開き、入力は各エージェント自身の入力欄へそのまま打つ（gwt 独自の送信欄は持たない）。
- Agents 面では登録メンバーの名前・tool・model・推論レベル等をその場で編集でき、変更は次の新規起動から適用される。

## 機能要件

- **FR-001**: 走っているエージェントが全部動いていることが、ぱっと見で分かる表示を保つ（元は ID なし、転記時に付番。原典 背景の「守る」性質）。
- **FR-002**: ウィンドウの自由配置は捨て、配置はアプリが決める。ユーザーは座標を指定しない（元は ID なし、転記時に付番。原典 背景の「捨てる」性質）。
- **FR-003**: 製品の文言は英語とする。モックの日本語は検討用であり、実装時に英語文言を確定する（元は ID なし、転記時に付番。原典 参照節）。
- **FR-6749**: AssignedByYou 予約から exact pending delivery への引継ぎも含め、admission と手動/Auto の profile 解決が同じ member の登録 tool を尊重する。別 tool や未選択 member へ自動 fallback せず、host、busy、pending claim/delivery、switch pin、permission、quota の既存防御を維持する。schema、UI、registry、pool 設定や順序を変更しない（Issue #6749）。
- **FR-SI1**: selected-member と requested-tier の freshness check は、Codex の legacy generic fast_mode を wizard と同じ実効 false へ正規化する。明示的な codex_speed、model、reasoning、runtime target と既存の owner/claim fence は厳密比較を保ち、実際の stale 設定と speed 変更は拒否する。他のエージェントの Fast 契約は保持する（2026-11-12 amendment）。
- **FR-SI2**: 共有保存 core は legacy boolean を互換データとして保持してよいが、それ単独では Codex Fast を有効化しない。明示的な共有 speed は永続化された Session launch_args と実際の provider argv へ届かなければならない（2026-11-12 amendment）。
- **FR-NRP1**: native renderer の reentry 時に、browser receive boundary と同一 runtime の snapshot accepted/applied カウンタを ready/drained 状態とともに原子的に取得し、settled baseline から測る。既存 xterm node と開いている接続を boundary で固定し、置換は fail closed とする。freshness は自らの post-boundary の terminal_output / terminal_snapshot のみで判定し、accepted カウンタの増加と観測した自 snapshot receipt を正確に対応づけ、最新の accepted snapshot が完全に applied されていることを要求する（2026-11-12 amendment。要旨）。
- **FR-NRP2**: reentry 時の自 sent grid を独立に観測し、正の有限な cols/rows と現在の frontend metrics の一致を要求する。この小さな witness は reentry で reset/arm する。物理 resize ACK を主張しない（2026-11-12 amendment。要旨）。

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **FR-004**: プロジェクト側のエージェント画面（担当の履歴・予定）には、プロジェクトに関わる情報だけを出す。各カードに、エージェントのマスタ属性（推論・速度・性格のチップ）と環境変数のチップは出さない（マスタ属性はエージェント設定で、環境変数はプロジェクト設定で見るもの）。実行環境の表示と、それに付随する使用量の表示は残す（#7007 項目129）
- **FR-005**: プロジェクト側のエージェント履歴は、PM を含む全員分を横断で見る形とし、エージェント履歴には PM の行を含める。担当予定の方は、PM は課題を持たないため対象外とする（#7007 項目169。項目68の「エージェント履歴から PM の行を外す」部分を置き換える）
- **FR-006**: プロジェクト側のエージェント画面の見出しは「エージェント履歴・予定」とし、エージェント台帳と名前を分ける。エージェント履歴の表の列名は「ツール」ではなく「実行環境」とする（#7007 項目140の是正単位 (a)）

## 受け入れ基準

- **AC-001**: Kanban の Active 列の各カードが、担当エージェントの最新出力を数行そのまま表示する。走っている launch が 3 本なら 3 本すべてが同時に見える（検証方法：原典 AC-1）。
- **AC-002**: 走っているエージェントを等分に並べる一覧面がある。配置はアプリが決め、ユーザーは座標を指定しない（検証方法：原典 AC-2。2026-10-24 改訂で「等分に並べる一覧面」は縦 1 列のリストへ置き換えられた。グリッドのカードは使わない）。
- **AC-003**: エージェントのウィンドウをタブとして開ける。タブは切り替えとクローズができる。クローズは画面を閉じるだけで、エージェントを停止させてはならない（PM 裁定 2026-10-05）。クローズしたタブは同じエージェントを再度開ける（検証方法：原典 AC-3。2026-10-24 改訂で Agents 面ではタブを使わず AC-018 の全画面端末で開く）。
- **AC-004**: 編集領域を 2 つに分割できる。分割は解除できる。各面は開く対象を独立に選べる。同じ対象を両面で開けること。「面ごとに独立したタブ列を持つ」要求は取り下げた（PM 裁定 2026-10-05）（検証方法：原典 AC-4）。
- **AC-005**: プレビュー（読み取り専用）と個別タブ（入力可能）の違いが画面から読み取れる（検証方法：原典 AC-5）。
- **AC-006**: 意味が自明でない表示に、ホバーとキーボードフォーカスの両方で説明が出る。対象は最低限、列見出し・状態タイル・トグル・段のチップ・投入元（検証方法：原典 AC-6）。
- **AC-007**: 既存の自由配置キャンバスからの移行方針が決まっている（残す / 段階的に外す / 即時に外す のいずれかを本仕様で裁定する）（検証方法：原典 AC-7）。
- **AC-008**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-001〜AC-006 を実測し、console / page error がゼロであることを示す（検証方法：原典 AC-8）。
- **AC-009**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-9）。
- **AC-010**: Agents 面の Columns（横に並べるエージェント数）の設定が保存され、面の再表示・GUI の再読み込み・アプリの再起動の後も同じ値で表示される（検証方法：原典 AC-10。2026-10-24 改訂で本 AC は取り下げられ、Agents 面から Columns の指定そのものが撤去された）。
- **AC-011**: レールの各面は自分の窓だけを表示する。PM 面に出すのは PM 窓と、PM 面から開いた補助窓（Settings など）だけで、実装エージェント・Start Work の窓・名前未確定（`Naming…`）の窓は Agents 面にだけ出す。再起動・自動復元・更新適用の後も、復元された窓が元の面に戻り PM 面に紛れ込まないこと（検証方法：原典 AC-11、2026-10-15 追加）。
- **AC-012**: Agents 面のカード見出しとタブの窓タイトルを 1 行に固定し、折り返さない。収まらない部分は見出しの中で横スクロールでき、全文はホバーとキーボードフォーカスで読める。名前は常に先頭に見えていること（検証方法：原典 AC-12、2026-10-15 追加）。
- **AC-013**: PM 面と Shell 面はレールに固定された面であり、閉じる・移動する・リサイズするなどのキャンバス窓 chrome（× を含む）を持たない。PM 面から PM のセッションを止めたり、画面上から消したりする操作は存在しない（検証方法：原典 AC-13、2026-10-22 再オープン）。
- **AC-014**: 旧キャンバスの窓 chrome（close/minimize/geometry/group）は、すべての面から撤去されている。エージェント面のタブの close は AC-003 の改訂どおり「画面を閉じるだけ」の操作として残す。コード上にキャンバス配置用の geometry/camera/group の描画経路が残っていないことを grep ベースの構造テストで固定する（検証方法：原典 AC-14）。
- **AC-015**: 再起動・自動復元・更新適用の後も、AC-013／AC-014 が成り立つ（復元で旧 chrome が戻らない）（検証方法：原典 AC-15）。
- **AC-016**: Works 面は、PM と実装エージェントを区別せず、走っている全エージェントを 1 エージェント = 1 行の縦リストで表示する。PM の行は先頭に置く。行は状態（running / waiting / idle / error）を色の帯と状態表示で示し、名前・作業内容・Issue 番号（PM は「PM」）・provider・経過時間・モデル・警告数を持つ（検証方法：原典 AC-16、2026-10-24 再オープン）。
- **AC-017**: 各行は担当エージェントの端末の最新出力を数行そのまま表示する（AC-001 と同じ内容をリストの行に載せる）（検証方法：原典 AC-17）。
- **AC-018**: 行をクリック（またはキーボードで Enter / Space）すると、そのエージェントの端末が全画面で開く。全画面の中身はエージェント自身の端末そのもので、gwt 独自の送信欄は持たない。Esc を含むキー入力は端末へ渡し、全画面を閉じるのは「一覧に戻る」操作だけとする。全画面のまま前後のエージェントへ切り替えられる。閉じてもエージェントは止まらない（検証方法：原典 AC-18）。
- **AC-019**: 各行と全画面の見出しに、そのエージェントのトークン使用量（入力・キャッシュ・出力）とコンテキスト残量を表示する。値は provider が報告する実測値で、取得できないときは「—」と表示し、推定値を実測のように見せない。リストの上部に全エージェント合計のトークン使用量を表示する（検証方法：原典 AC-19）。
- **AC-020**: 各行に、直近 30 分のトークン/分（または同等の活動量）を示す小さな時系列グラフを表示し、リスト上部に全エージェント合計のグラフを表示する。動いているエージェントと止まって待っているエージェントが、グラフの形と色で一目で区別できる。`prefers-reduced-motion` のときはアニメーションしない（検証方法：原典 AC-20）。
- **AC-021**: 各行に、ブランチと develop からの先行コミット数、検証の状態（未実行 / 実行中 / 待ち とその見込み）、最後の操作とその時刻を表示する。個別 PR の情報・一覧は表示しない。日次着地 PR 数は AC-035 の集計として表示する（検証方法：原典 AC-21）。
- **AC-022**: 旧端末面の All agents / 個別 agent タブ列、grid、Columns 指定 UI が撤去されている。再起動・自動復元・更新適用後も戻らない。Agents 名簿の「チーム」「これまでの担当（実データ）」タブは承認モックどおり保持する（検証方法：原典 AC-22）。
- **AC-023**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-016〜AC-022 を実測し、console / page error がゼロであることを示す。幅 400px 前後でも行が崩れず横スクロールが出ない（検証方法：原典 AC-23）。
- **AC-024**: 左レールに Works 面と Agents 面が別々にある。Works は動作中の作業（AC-016〜AC-022）を出し、Agents はこのプロジェクトのエージェント名簿を出す（検証方法：原典 AC-24、2026-10-24 再オープン）。
- **AC-025**: エージェントは gwt 全体共通の永続メンバーとして保存され、project 切替でも同じ UUID/名前を使う（検証方法：原典 AC-25。原典では未チェック — 最新の T-27／AC-066〜AC-072 の共通化は未実装と記録）。
- **AC-026**: repository/project-qualified な同 SPEC/Issue の前回担当が共通名簿で idle/eligible なら優先する。他 project の同番号や名前だけで割り当てず、busy member を二重使用しない（検証方法：原典 AC-26。原典では未チェック。2026-11-09 追補で担当順序の 2 番目として具体化された）。
- **AC-027**: 登録人数は machine max_active と独立。登録/PM 可チェックで global 容量を増やさない。enabled 実装候補から現在 PM を除き、Monitor の既存 slot/capacity 規則で admit する（検証方法：原典 AC-27。原典では未チェック）。
- **AC-028**: 名簿の行に名前、現在の作業、状態 pill（Works で稼働中 #Issue／待機中／追加直後で次の Issue 待ち）、担当 Issue 数・着地数・稼働時間・tokens を表示する。選択した右詳細に provider/model/在籍開始、同じ 4 集計、担当履歴、Works で端末を開く/休止操作を置く。値は実測し、未取得は「—」（検証方法：原典 AC-28）。
- **AC-029**: メンバーを選ぶと、担当してきた Issue の履歴（日時、Issue 番号、作業内容、結果）を新しい順に表示する。稼働中のメンバーは、そこから Works の端末を開ける。PR は表示しない（検証方法：原典 AC-29）。
- **AC-030**: 「これまでの担当（実データ）」にこの project の担当実績 KPI と、名前・実装/レビュー種別・担当 Issue・UTC 期間・投稿数の表を置く。一回限りの legacy 名も含め、曖昧な同名を同一 member にしない。sample 人数/Issue を固定せず、実データが無ければ「—」（検証方法：原典 AC-30）。
- **AC-031**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-024〜AC-030 を実測し、console / page error がゼロであることを示す。幅 400px 前後でも崩れない（検証方法：原典 AC-31）。
- **AC-032**: Works と Agents を相互に移動できるようにする（Works の名前はリンクにして Agents ウィンドウを開く、Agents ウィンドウの現在のタスクをクリックすると Works が開く）（検証方法：原典 AC-32、2026-10-24 追加）。
- **AC-033**: Agents 面の各メンバーに、現在のタスクの次に担当する予定の Issue（queue の割り当て予定）を表示する。予定はメンバーごとに 1 件以上を割り当ての理由（同じ SPEC の続き／queue の順番）とあわせて出す。ユーザーは Agents 面で、予定の Issue を別のメンバーに付け替えたり、稼働中のメンバーの作業を予定の Issue に切り替えたりできる。切り替えでは、いまの作業を区切ってから（commit/push と記録を残して）次へ移り、作業は失われない（検証方法：原典 AC-33、2026-10-24 追加）。
- **AC-034**: 「Active」の件数が、いまこの端末で動いているエージェント数と一致する（検証方法：原典 AC-34、2026-10-24 追加）。
- **AC-035**: Agents は固定名簿＋Team/Past tabs・人数/容量バー・選択詳細/履歴・追加/休止、Works は PM 先頭の 1 agent 1 行＋直近 3 行・状態件数・当日 tokens/$/着地 PR・全体 tokens/min・native fullscreen とする。相互リンクは選択 member と exact 現作業へ到達する。構成・項目・操作は承認 mock に合わせる。取得不能値は欄を保ち「—」、サンプル値で埋めない（検証方法：原典 AC-35、承認モックの一致）。
- **AC-036**: 正規 PM Session に結び付いた同じ assigned agent_name と PM role badge を、PM surface の header、Works の先頭行、Agents の先頭の PM identity 行に表示する。名前未取得時は PM 役割を保持し架空の名前を生成しない（検証方法：原典 AC-36、2026-10-25 追加）。
- **AC-037**: sidebar に Stop all agents の項目や flyout は無い。既存の個別 agent の stop/restart 操作と command-palette の stop-all は機能し続ける（検証方法：原典 AC-37、2026-10-26 の user rail revisions）。
- **AC-038**: sidebar に List windows ボタン、window-count badge、window-list panel は無い。専用の frontend 描画・開閉・list 専用状態・styles・models を除去する。共有 window catalog と backend pane/window API は他機能が使う範囲で残す（検証方法：原典 AC-38）。
- **AC-039**: Add Window ダイアログと plus ボタン（#add-button）は除去する。Logs、Index、Profile は既存の create_window/navigation 経路を使う直接の sidebar 項目を持つ。sidebar の高さが不足する場合は縦スクロールし、全項目へ到達できる（検証方法：原典 AC-39）。
- **AC-040**: member は stable UUID と保存済み provider/model/reasoning/runtime/permissions 設定を持ち、登録後も対応能力の範囲で編集できる。現 live Session の実設定と過去 snapshot は別 fact として保持する（検証方法：原典 AC-40、2026-10-26 PM 追補 3。旧契約「人物と tool 永久固定」は本 AC で改訂）。
- **AC-041**: Issue Settings は登録人物を選択する。Agents でその人物の名前と設定を常時 inline 編集できる。既存 catalog/対応 model 候補を取得し、インストール/認証は共通 Tools へ接続する。provider fixture の固定出荷は禁止（検証方法：原典 AC-41。2026-11-09 追補で Issue Settings が登録人物を選択する部分は廃止された）。
- **AC-042**: 保存設定の変更は次の NEW launch から適用し、live Work/実プロセスを即時変更しない。旧 Session 再開は元 tool を保持し、利用不能時の理由と回復導線を示して別 tool へ黙って切替しない（検証方法：原典 AC-42）。
- **AC-043**: 既存名簿/profile から保存設定へ冪等移行する。名前/設定/選択/履歴を失わず再読込・再起動して保持する（検証方法：原典 AC-43。原典では未チェック）。
- **AC-044**（T-24）: 左レールの Issues は独立した Issues host を開き、見出し・選択状態・実際の内容が Issues で一致する。Settings 見出しや Settings sidebar を伴わない（検証方法：原典 AC-44、2026-10-26 の T-24）。
- **AC-045**（T-24）: Project Settings は設定内容を表示し、Issue 一覧・Kanban・Issue 詳細本体を含めない。Monitor/capacity/refill/labels/registered-agent 設定は、設定用と分かる入口から引き続き操作できる（検証方法：原典 AC-45）。
- **AC-046**（T-24）: Issues と Settings を同時 split しても各 host・選択 section・入力・focus を奪い合わず、一方の navigation が他方の内容を切り替えない（検証方法：原典 AC-46）。
- **AC-047**（T-24）: Issues の検索/filter/selection/scroll/preview と Settings の編集中入力・focus を既存保持契約に従い維持する。共通状態モデルと既存 Kanban・設定制御を再利用し、重複 store や polling を追加しない（検証方法：原典 AC-47）。
- **AC-048**（T-24）: rail/keyboard/command/Issue リンク/設定 deep-link/reload/アプリ restore の各入口が正しい面へ到達する。旧 settingsSection:issues と旧 split 保存状態は、独立 Issues と Settings 設定欄へ互換移行できる（検証方法：原典 AC-48）。
- **AC-049**（T-24）: headed Chromium の dark/light、通常幅と約 400px で AC-044〜AC-048（T-24）を実測し、console/page error がゼロ（検証方法：原典 AC-49）。
- **AC-050**（T-25）: 新規登録で自由な表示名と対応 agent/provider/model/reasoning 等を選択できる。登録後 rename は同 member ID/担当履歴/進行中 Work を保持し、現在の表示名を関連表示へ追随させる。空名・正規化重複名（休止者を含む）を拒否し勝手な連番追加をしない。監査履歴は当時名 snapshot を保持する（検証方法：原典 AC-50）。
- **AC-051**（T-25）: 登録済み member の編集は Edit/Save ボタンを挟まず inline autosave。IME 未確定・空/重複/無効 draft は canonical 値を破壊せず field error を表示する。saving/saved/error と retry、非同期応答の逆転/revision conflict を扱い、最新有効値を誤上書きしない。新規登録の Register 操作は維持する（検証方法：原典 AC-51）。
- **AC-052**（T-25）: stable member ID / 保存 config revision / live Session actual launch config / immutable historical snapshot を区別し表示する。current Work と対応履歴/Past 表を分け、Issue・role・結果・開始/終了・当時 name/provider/model を保持する。取得不能は「—/不明」で埋め、捏造や実測 0 への置換をしない（検証方法：原典 AC-52）。
- **AC-053**（T-25）: 登録/inline 編集に「PM として利用可能」を設け、eligible=true から PM 担当 1 名を選択する。選択 PM は実装担当と同時選択できず、PM は実装 slot 外。登録人数変更でも machine 上限は維持する（検証方法：原典 AC-53。原典では未チェック）。
- **AC-054**（T-25）: PM 交代は singleton を保ち、current status/reports/decisions/pending asks の durable brief を新 PM へ引継ぐ。provider 変更時は新 native 会話で開始し、異 provider へ元 native 会話を移植するとは約束しない（検証方法：原典 AC-54。原典では未チェック）。
- **AC-055**（T-25）: Issue Settings は上部 PM 担当、enabled 実装候補、queue/対象ラベル/自動登録/同時実行ポリシーをまとめる。人物固有の設定は Agents、install/auth は Tools に集約する（検証方法：原典 AC-55。原典では未チェック。2026-11-09 追補で Issue Settings で担当者や優先度を選ぶ部分は廃止された）。
- **AC-056**（T-25）: Works の既存 RUNNING/WAITING/IDLE/ERROR/Active、Today total/input/cache/output/cost/landed PR、Fleet/各行 30 分 tokens/min graph を 1 項目も削除しない。PM は同じ一人一行一覧の先頭に名前/PM role/現在作業/次の動き/user action を追加する（検証方法：原典 AC-56。原典では未チェック）。
- **AC-057**（T-25）: Works 各行に名前/役割/目的/Issue/provider/model/経過/警告、実際のターミナル原文の抜粋（Settings の整数 3〜10 行・既定 3・即時反映/永続）、Input/Cache/Output、Context remaining、Branch/Ahead、Verification、Last action を保持する（検証方法：原典 AC-57。原典では未チェック）。
- **AC-058**（T-25）: 全体刷新せず現行 tokens/spacing/radii/共通部品と Mona Sans/Hubot Sans/JetBrains Mono を再利用する。dark/light・PC/mobile・狭幅で到達可能（検証方法：原典 AC-58。原典では未チェック）。
- **AC-059**（T-25）: Works から既存 canonical Work lane/filter の Board を直接開く。正本 Board 全履歴と既存 pagination を用い、最新 50 件 board_refs だけに限定しない（検証方法：原典 AC-59。原典では未チェック）。
- **AC-060**（T-25）: Work Board でも mention/To/reply/未読/General と PM の all:true 横断 read/blocked/handoff 監督を維持する（検証方法：原典 AC-60。原典では未チェック）。
- **AC-061**（T-25）: provider/model 候補は実 catalog と対応能力に追随する。unsupported 組合せ・非同期候補取得失敗に field error/再試行を示し、保存済み値を無断に別候補へ置換しない。mock の例データを本番候補や実ログとして出荷しない（検証方法：原典 AC-61）。
- **AC-062**（T-26）: Project settings > Launch control に Max active 行、Auto/Manual セレクタ、数値入力、APPLY、同行専用の容量説明/配分表示がなく、重複した人数設定操作を提供しない（検証方法：原典 AC-62、2026-10-30）。
- **AC-063**（T-26）: Project settings の Autonomous 切替と Monitoring の開始/停止は既存の正規操作・保存・再読込で動作し、両者の状態を互いに変更しない（検証方法：原典 AC-63）。
- **AC-064**（T-26）: 人数変更は既存 Agents 名簿の正規操作に集約され、Project settings の open/remount/status 受信では名簿や machine 容量の書込みを発生させない（検証方法：原典 AC-64）。
- **AC-065**（T-26）: 実 app の headed Chromium で dark/light、約 400px、同時 host と再読込を確認し、console/page error ゼロを示す（検証方法：原典 AC-65）。
- **AC-066**（T-27）: Agents 画面と登録名簿は gwt 全体で共通となり、project A/B 切替・同時表示・再読込/再起動でも同一 UUID の人物・保存設定・enabled 状態が一致する。project 未選択でも共通名簿を管理できる（検証方法：原典 AC-66。原典では未チェック）。
- **AC-067**（T-27）: 人数/登録の操作は共通 Agents に集約され、Project settings の重複操作は T-26 どおり撤去される。Autonomous/Monitoring は project ごとの既存状態を維持する（検証方法：原典 AC-67。原典では未チェック）。
- **AC-068**（T-27）: 二つの project/GUI/Monitor から同時に admission しても端末共通上限を超えない。同じ名前の member が複数 project で同時に担当を持つことは許可し、二重割当を理由に起動を止めない（検証方法：原典 AC-68、2026-11-10 改訂後の文面。旧文は「同じ member の二重割当を防ぐ」）。
- **AC-069**（T-27）: 共通 Agents の担当 project/owner/作業状態と、各 project の担当 Agents 表示が同じ確定 assignment を表し、開始・終了・移動時に一致して更新される（検証方法：原典 AC-69。原典では未チェック）。
- **AC-070**（T-27）: 担当履歴/Past は project 名と repository-qualified owner を含めて保持し、共通一覧と project 絞込みを往復できる。取得不能を 0 や架空の担当で埋めない（検証方法：原典 AC-70。原典では未チェック）。
- **AC-071**（T-27）: 既存 project 名簿の移行は冪等・再開可能で、登録/保存 profile/履歴/旧 identity 対応を失わない（検証方法：原典 AC-71。原典では未チェック）。
- **AC-072**（T-27）: 共通登録・二 project 同時 admission・共通上限・両向き担当表示・project 切替/閉じる/再起動・移行を既存 unit/native 回帰と実 headed dark/light・約 400px で検証する。現在は全て未実装とし、旧 project-local PASS を新契約の証明に転用しない（検証方法：原典 AC-72。原典では未チェック）。
- **AC-073**（T-27 追補）: Agents は PM role と担当 project を明示し、PM と実装担当の tool/model/reasoning を同じ editor component/共有 view model で編集する（検証方法：原典 AC-73、2026-10-31。原典では未チェック）。
- **AC-074**（T-27 追補）: PM の保存は既存の project-qualified canonical profile と writer を使い、reload/restart を生き延び、次の NEW launch で適用される。無断の PM stop/restart/hot-swap/live Session rebind はしない（検証方法：原典 AC-74。原典では未チェック）。
- **AC-075**（T-27 追補）: 実 provider catalog/capability の扱いは、非対応の tool/model/reasoning 組合せを actionable なエラー/再試行つきで拒否し、取得失敗時に保存済み値を保持し、Agent/project 間の漏れを防ぐ（検証方法：原典 AC-75。原典では未チェック）。
- **AC-076**（T-27 追補）: legacy/unset/conflicting profile と project 切替は、元の設定と identity を冪等・回復可能な扱いで保持する。unknown な稼働値は unknown のままにする（検証方法：原典 AC-76。原典では未チェック）。
- **AC-077**（T-27 追補）: 既存 unit/native テストと実 headed Chromium dark/light（desktop と約 400px）で PM/実装担当の保存、現在値と設定値の区別、次回 NEW launch への反映、project 切替/reload、漏れなし、console/page error ゼロを検証する（検証方法：原典 AC-77。原典では未チェック）。
- **AC-078**（PA-1）: target member を実際に変更する Reassign では、その member 自身の登録 provider に一致する選択 profile のない target を保存前に明確な理由で拒否し、schedule revision/予約/roster/registry/prefs を変えず、claim/launch を発生させない（検証方法：原典 AC-78、2026-11-02 の PA 節。#6749 裁定で変更後 AC-78〜AC-080 は再検証前として未チェックへ戻された）。
- **AC-079**（PA-2）: 自身の登録 provider に一致する profile が選択済みの正当な target への再割当は AssignedByYou と exact member を保持して成功する（検証方法：原典 AC-79）。
- **AC-080**（PA-3）: 旧不適合予約を削除・自動再割当せず、通常予約の primary 不一致と明示予約先の登録 provider/profile 不一致または profile 不足の原因を表示する（検証方法：原典 AC-80）。
- **AC-081**（PA-4）: provider 適合以外の既存 host/project・busy/rest・switch pin・pending claim/delivery・exact replay 防御と legacy unbound pool の挙動を維持する（検証方法：原典 AC-81）。
- **AC-082**（PA-5）: 既存 fixture を使う最小の拒否/不変性・理由表示回帰と正当保存の負例、既存 schedule/固定 tool 移行・復元テストで検証する。新 suite・実共有ホストの再割当・大きなテスト行列を作らない（検証方法：原典 AC-82）。
- **AC-083**: canonical roster に存在する無効 member は live 割当が無くても Team に同 stable ID/順序で残り、Resting を示す。selection・履歴・保存設定は保持し、表示のための登録/設定 mutation を送らない。実 canonical roster から消えた member を過去 cache から復活させない（検証方法：原典 AC-83、2026-11-03 追補）。
- **AC-084**: 登録総数、有効人数、Active、並行 capacity を区別する。休止者を新規担当候補/有効人数へ加えず、休止中に残る既 live 割当は従来どおり Works から確認できる（検証方法：原典 AC-84）。
- **AC-085**（添付修復節）: 既 unit 回帰の RED→GREEN/独立 review と、既 works-agents headed Chromium dark/light・約 400px・reload/切断再同期・console/page error ゼロで AC-083／AC-084 を実測する（検証方法：原典 AC-85、2026-11-03。原典では未チェック）。
- **AC-086**（添付修復節）: 元 target/operation を保った正常添付は一つの physical body write だけを行い、実 owner receipt 成功後だけ Attached となって既定の表示後に隠れる。queue 受理・upload 100%・空 event vector だけでは成功にならない（検証方法：原典 AC-86。原典では未チェック）。
- **AC-087**（添付修復節）: missing window/tab/Session、handler 前 ProjectContext 不在/foreign 拒否、staging 中の target 置換、owner refusal/timeout/接続喪失、legacy 不足契約は同 operation へ Failed または正直な Unknown を返し、100% Queued に無限滞留せず、自動再送/二重 write/置換 Session への注入を行わない（検証方法：原典 AC-87。原典では未チェック）。
- **AC-088**（添付修復節）: 完了/retired operation の遅い Queued、wrong target の receipt、旧 operation の success/timer、reentry/reconnect が current operation の surface を再表示/上書き/隠すことも再注入することもない（検証方法：原典 AC-88。原典では未チェック）。
- **AC-044**（2026-11-09 追補、メンバー設定編集）: Agents の選択メンバー詳細で、名前に加えて利用 tool（Claude Code / Codex 等）、model、推論レベル（reasoning effort）、Fast Mode をその場で編集・保存できる。選択肢は tool ごとの実対応範囲から出し、対応しない項目は理由つきで無効表示にする（#4108 / #4228 の回帰を起こさない）（検証方法：原典 AC-44（2026-11-09 追補）。原典では未チェック。T-24 の AC-044 とは別内容）。
- **AC-045**（2026-11-09 追補）: Codex の Ultrafast モードは、その Codex アカウントで利用可能と判定できるとき（例: Pro 500 プラン）だけ選択肢に出す。利用可否はプラン名の固定表ではなく、Codex 側の実際の可否で判定する。利用不可・判定不能のときは選択肢を出さず、理由を表示する（検証方法：原典 AC-45（2026-11-09 追補）。原典では未チェック）。
- **AC-046**（2026-11-09 追補）: Fast / Ultrafast は tool ごとに独立した設定として保存し、別 tool へ伝播しない（#4228）。保存した設定は AC-042 どおり次の新規起動から反映され、実 headed E2E（dark/light）と launch 引数の検証テストで確かめる（検証方法：原典 AC-46（2026-11-09 追補）。原典では未チェック）。
- **AC-085**（2026-11-09 追補、担当割り当て規則）: Issue Settings に、担当エージェントの選択や優先度を設定する欄が存在しない。担当の候補と優先順位は Agents ウィンドウの一覧（有効なメンバー）の並び順だけで決まる。Agents 一覧で並び順を変えると、保存・再読込・再起動の後も、その順が次の割り当てに使われる（検証方法：原典 AC-85（2026-11-09 追補）。原典では未チェック。添付修復節の AC-085 とは別内容）。
- **AC-086**（2026-11-09 追補）: Issue の担当は次の順で決まる。(1) Issue 側に担当エージェントが明示指定されていれば、その人。(2) 明示指定が無ければ、同じ project・同じ SPEC/Issue の前回担当（AC-026 の条件どおり、共通名簿で idle かつ eligible のとき）。(3) どちらも無ければ、Agents 一覧の上から順に最初の空いている有効メンバー。明示指定された人が作業中・休止中のときは、その Issue は待機し、別の人には回さない。待機の理由を Issue と Agents に表示する（検証方法：原典 AC-86（2026-11-09 追補）。原典では未チェック）。
- **AC-087**（2026-11-09 追補）: Issue 側で担当エージェントを明示指定・解除する操作がある（Issues の Kanban カード/詳細から）。明示指定の有無と指定先は Issue 上と Agents の「次の担当予定」（AC-033）に表示される。明示指定が無い Issue に、PM や Monitor が勝手に担当を固定しない（検証方法：原典 AC-87（2026-11-09 追補）。原典では未チェック）。
- **AC-088**（2026-11-09 追補）: (1)〜(3) の各経路と、明示指定先が作業中で待機する場合、前回担当が作業中で一覧順に回る場合を、既存の schedule の回帰テストで正例・負例として確認する（検証方法：原典 AC-88（2026-11-09 追補）。原典では未チェック）。
- **AC-83a**: Team 一覧の休止 member 行に「復帰」操作があり、押すとその member だけが enabled に戻る（同じ stable ID・名前・tool・履歴を保持する）。人数を増やす操作で別の休止 member が戻ることはない（検証方法：原典 AC-83a、2026-11-10 追記）。
- **AC-83b**: 新規登録が既存の休止 member の名前と衝突したとき、エラー文はその member を名指しし、Team 一覧の該当行へ移動できる。利用者は、その member の復帰か、AC-050 の rename かを選べる（検証方法：原典 AC-83b）。
- **AC-83c**: AC-83a / 83b を、休止 member を含む roster を入力にした unit 回帰と、実 headed（dark / light）で検証する（検証方法：原典 AC-83c）。

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **AC-089**: プロジェクト側のエージェント画面の各カードに、推論・速度・性格のチップと環境変数のチップが無く、実行環境と使用量の表示がある（検証方法：画面の表示確認）（#7007 項目129）。
- **AC-090**: エージェント履歴に PM の行が含まれ、担当予定には PM が現れない。画面の見出しが「エージェント履歴・予定」であり、履歴の表の列名が「実行環境」である（検証方法：画面の表示確認）（#7007 項目169・項目140の是正単位 (a)）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-kanban-queue-surface（#4499。先行する Issue サーフェスの Kanban 化）
- agent-tier-auto-selection（#4774。段の決定ロジック）
- issue-window-primary-surface（#3671。プレビュー）

関連する既存 Issue: #5595（キャンバス撤去の受け入れ補足）、#6749（明示予約先の固定 tool による起動。FR-6749 と PA 節の改訂）、#4108 / #4228（tool ごとの設定範囲の回帰対象）。

## 設計

AC-3 / AC-4 の改訂（2026-10-05、PM 裁定）: 正本 spec と PM の plan が別の操作モデルを指していたため、PM が正本側を改訂した。裁定 1 — クローズは入れる。ただし画面を閉じるだけで、エージェントを停止させてはならない（窓を閉じて作業を失う事故が繰り返されているため。エージェントの停止は Issue Monitor の責務）。裁定 2 — 面ごとの独立タブ列は取り下げ、surface 選択を正本にする。各面が開く対象を独立に選べる形とし、同じ対象を両面で開けることを要求に加えた。取り下げた「独立タブ列」は明記して残し、将来必要になったら別 Issue で起票する。

その後の改訂の流れ（原典の記録）: 2026-10-22 に旧キャンバス chrome の完全撤去とキャンバス状態・コードの撤去で再オープン。2026-10-24 に Agents 面のリスト形式化（AC-002／AC-010／AC-003 の改訂）と、名簿と Works 面の分離で再オープン。2026-10-25 に承認モックとの一致（AC-035）と PM の名前・役割の 3 面一致（AC-036）。2026-10-26 に user rail の改訂（AC-037〜AC-039）、登録エージェントの利用ツール固定（AC-040〜AC-043）、Issues の Project Settings からの独立（T-24、AC-044〜AC-049）。2026-10-27 に登録の具体化（T-25、AC-050〜AC-061）。2026-10-30 に Project settings の重複 Max active 操作の廃止（T-26、AC-062〜AC-065）と Agents の gwt 全体共通名簿化（T-27、AC-066〜AC-072、追補 AC-073〜AC-077）。2026-11-01 に T4 Works reactivation continuity の bounded addendum。2026-11-02 に PA（予定保存と起動受付の静的適合性、AC-078〜AC-082）。2026-11-03 に無効メンバーの一覧保持（AC-083〜AC-085）と添付 Queued 修復（AC-086〜AC-088）。2026-11-07 に #6749（FR-6749）が PA の明示予約制約を改訂。2026-11-09 にメンバー設定編集と担当割り当て規則のユーザー追補。2026-11-10 に休止メンバーの可視化と指名復帰（AC-83a〜AC-83c）、Works の全行と Agents の対応、名前共有・担当非排他の改訂（AC-068 改訂）。2026-11-12 に Codex explicit speed の相互運用（FR-SI1／FR-SI2）と native renderer reentry（FR-NRP1／FR-NRP2）の amendment。配送証跡と受入記録は原典 artifact の各節が保持し、本仕様の Issue は open のまま改訂が続いている。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4777 から転記（#8148 第12弾）。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B18 として、項目129・169 と項目140の是正単位 (a) を統合し、FR-004〜FR-006・AC-089・AC-090 を追記した。対応表は specs/MIGRATION.md を参照。
