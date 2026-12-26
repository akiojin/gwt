---
id: issue-window-primary-surface
title: Issue ウィンドウを主軸にする — 自動起動のプレビュー化と Work 窓の統合
area: gui
version: 5
revision: 2
status: current
depends_on: []
issues:
  - 3671
supersedes_issues:
  - 3671
---

# Issue ウィンドウを主軸にする — 自動起動のプレビュー化と Work 窓の統合

> 転記注記: 原典は Issue #3671 の本文格納型 SPEC（`artifact:spec`、ステータス completed。plan はコメント側の別 artifact、tasks は本文内の別 artifact で、いずれも転記対象外）。FR-001〜FR-019 は原典 ID を保持し（FR-017〜FR-019 は Issue #3884 由来の 2026-09-02 追記、FR-012 には同日の PM 裁定による CI サマリ除外を併記）、受け入れシナリオ 1〜11 を AC-001〜AC-011 へ対応づけた。原典の成功基準はテストコマンド列挙の形のため検証方法として設計節に記録する。原典に非機能要件の節はないため「なし」と明記する。状態注記: 本 SPEC は PR #3715／#4089 等で実装され、2026-09-07 に残タスク（T-029／T-035）完了、2026-09-21 の PM 検証で実装残なしが確認されクローズされた。

## 目的と対象範囲

Issue Monitor の自動起動が、起動のたびにキャンバスへ実ウィンドウを開く。ユーザーが何も操作していないのに画面が占有され、操作の主導権が失われる。2026-08-18 に v9.82.0 へ更新して再起動した直後は、復元に失敗した 12 枚のエラーウィンドウが一斉に開き、ユーザーが 1 枚ずつ手で閉じる作業が発生した。エージェントを増やすほどこの負荷は増える。

同時に、どのウィンドウを見ればよいのかが名前から読み取れない。`presetRoleLabel`（`crates/gwt/web/app.js:1482`）は `issue` / `issue_monitor` / `spec` の 3 preset をすべて "Issue" というラベルへ落としており、開いたウィンドウのタイトルからは面を区別できない。ADD WINDOW ダイアログは `data-preset="work"` に "Workspace" と表示する（`crates/gwt/web/index.html:586`）が、開いたウィンドウのタイトルは "Work" になる。

その "Work" ウィンドウが実際に並べているのは Work（起動単位）である。カードの行ラベルは Work purpose（SPEC-3075 FR-001）、レーンは `running` / `paused` / `needs_attention` / `remote` / `closed`、バッジは agent-session Work lifecycle（`crates/gwt/web/workspace-kanban-surface.js`）。ドメイン裁定（Workspace = branch の場 / Work = 起動 / Session = 会話）に照らすと、"Workspace" という表示名の方が実体とずれている。

結果として、ユーザーは「Issue を見る窓」と「Work を見る窓」を往復させられ、どちらが主かが定まらない。自動起動のウィンドウはその上に無断で重なる。

目指す状態は「ユーザーは Issue ウィンドウだけを見ていればよい」である。自動起動は勝手にウィンドウを開かず、Issue 行の右にプレビューとして現れ、必要なときだけウィンドウ化する。

なお本 SPEC は PM の可観測性を犠牲にしない。PM は `pane.list` / `pane.read` / `pm.message.send` で稼働中エージェントを監視・指示しており、これが失われると自動運転が全滅する。したがって「ウィンドウを作らない」ではなく「ウィンドウは存在させ、キャンバスに描画しない」という分離を採る。

## 対象外

- 右ペインからのキー入力（読み取り専用に限定する）。操作可能な端末は SPEC #3885 で扱う
- 複数エージェントの端末同時表示（タブ・分割）。端末は選択中の 1 件のみ（Issue #3884 の行内 status row は端末ではない）
- Agent Kanban ボードの UI 入口追加。実装は存在するが ADD WINDOW に無い状態は本 SPEC では変えない
- Work ウィンドウ surface の完全削除。FR-016 の一覧からの除外までを v1 とし、削除は別途判断する
- エラーや裁定待ちの通知手段の刷新（トースト等）。本 SPEC ではバッジ表示に留める
- Issue ウィンドウ以外の面（Board / PR / Logs）のレイアウト変更

## 用語

- **Issue ウィンドウ**: GitHub Issue の一覧・詳細と Issue Monitor の queue / 状態を見る面。preset は `issue` / `issue_monitor`。本 SPEC 後の主軸となる面
- **Work ウィンドウ**: 起動した Work（agent session）の一覧を見る面。preset は `workspace`、現在の表示名は "Workspace" / "Work" で揺れている。本 SPEC で段階的に廃止する
- **placement**: ウィンドウが「どこに属するか」を表す永続属性。`crates/gwt/src/persistence.rs` の `WindowPlacement`。現在は `Canvas` と `AgentKanban` の 2 値
- **IssuePreview placement**: 本 SPEC で追加する 3 つ目の placement。ウィンドウは存在するがキャンバスに描画されず、Issue ウィンドウの右ペインにミラー表示される状態
- **Windowize**: `IssuePreview` のウィンドウを `Canvas` へ移し、通常のキャンバスウィンドウとして表示する操作
- **自動起動**: Issue Monitor が queue から Issue を選んでエージェントを起動する経路。`LaunchFeedbackContext.issue_monitor_issue_number` が立つ
- **手動起動**: ユーザーが Start Work / Launch Agent から明示的に起動する経路。本 SPEC では挙動を変えない
- **読み取り専用プレビュー**: 右ペインに表示するライブ端末。出力は流れるが入力は受け付けない

## 振る舞い

Primary User Story（原典）: gwt を使う開発者は、PM エージェントとだけ会話し、GUI の操作を自分で行いたくない。Issue Monitor が自動でエージェントを起動しても画面は乱されず、Issue ウィンドウ 1 枚を見ていれば「どの Issue に誰が着いていて、いま何をしていて、どこで詰まっているか」が分かる。中身を詳しく見たいときだけ、その場でウィンドウ化する。具体的な受け入れシナリオは受け入れ基準 AC-001〜AC-011 のとおり。

## 機能要件

- **FR-001**: `WindowPlacement` に `IssuePreview { issue_window_id, issue_number }` variant を追加し、既存の永続 JSON（`Canvas` / `AgentKanban`）を読めるまま維持する（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。新しいセッションをキャンバスに置く形は使わない。既存の永続 JSON を読めることは有効。削除せず明記して残す）
- **FR-002**: 自動起動（`issue_monitor_issue_number` が立つ経路）で生成されるエージェントウィンドウの placement を `IssuePreview` にする（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。自動で始めたセッションを課題の側で見せることは有効）
- **FR-003**: 手動起動（Start Work / Launch Agent）の placement は `Canvas` のまま変更しない（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。手で始めたセッションも、キャンバスには置かない。削除せず明記して残す）
- **FR-004**: キャンバスの描画は `IssuePreview` の placement を持つウィンドウを対象外にする（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。描く先のキャンバスが無い。削除せず明記して残す）
- **FR-005**: `IssuePreview` のウィンドウは `pane.list` に現れ、`pane.read` で読め、`pm.message.send` で指示が届く
- **FR-006**: Issue Monitor の `window_id` / `launched_window_id` 追跡は `IssuePreview` でも従来どおり機能する
- **FR-007**: Issue ウィンドウは右ペインを持ち、選択中の Issue にひもづくエージェントの端末出力をライブで表示する（廃止済み：2026-12-26 のオーナー決定「任せる」により、Issue の中の読み取り専用の端末を外した。端末は、同じ見出しの「Terminal」で見て、入力もできる。issue-window-sole-work-surface FR-068）
- **FR-008**: 右ペインの端末は入力を受け付けない（廃止済み：2026-12-26 のオーナー決定「任せる」により、Issue の中の読み取り専用の端末を外した。端末は、同じ見出しの「Terminal」で見て、入力もできる。issue-window-sole-work-surface FR-068）
- **FR-009**: 右ペインに同時に表示する端末は 1 件のみとし、選択変更時は表示先を切り替える（廃止済み：2026-12-26 のオーナー決定「任せる」により、Issue の中の読み取り専用の端末を外した。端末は、同じ見出しの「Terminal」で見て、入力もできる。issue-window-sole-work-surface FR-068）
- **FR-010**: 右ペインから Windowize を実行すると placement が `Canvas` へ変わり、キャンバスに表示されてフォーカスされる（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。キャンバスへ切り出す操作（Windowize）の行き先が無い。削除せず明記して残す）
- **FR-011**: エージェントが error または人間裁定待ちになっても、キャンバスへ自動でウィンドウを開かない（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。エラーや判断待ちになっても、利用者の見ている画面を勝手に替えない、と読む）
- **FR-012**: Issue 行に Work の lifecycle・needs attention の理由・PR 番号と PR state を表示する。データ源は既存の Work projection を用い、新規のデータ経路を作らない
  - PM 裁定（2026-09-02）: 当初の FR-012 は「CI サマリを表示する」と「新規のデータ経路を作らない」を同時に要求しており、実装上両立しなかった。CI check rollup（`statusCheckRollup`）は `gwt-git::pr_status` / `cli::pr` の gh 呼び出しにしか存在せず、`ActiveWorkProjectionView` / `ActiveWorkItemView` は `pr_state` しか持たないため、表示には新規経路が必須になる。**CI サマリを本 SPEC の対象から外す**ことで矛盾を解消した。理由は 2 点。(1) 本 SPEC の主題は自動起動のプレビュー化であり、CI 表示はその成立に必須ではない。(2) gh 呼び出しの増加は host 共有の GraphQL quota を圧迫する。2026-09-01 に同 quota の枯渇で Issue Monitor の scan と PR 配送が 35 分停止した実績がある
  - CI 状態は Issue 行に表示された PR 番号から遷移して確認する。CI rollup を Work projection に載せる作業が将来必要になった場合は、別 Issue として起票する
- **FR-013**: Work ウィンドウが持つ Continue work / Resume / cleanup の導線を Issue 行のアクションとして提供する
- **FR-014**: `presetRoleLabel` が `issue` / `issue_monitor` / `spec` を区別できるラベルへ変更する
- **FR-015**: `data-preset="work"` の ADD WINDOW 表示名とウィンドウタイトルを、実体（Work）に一致させる
- **FR-016**: FR-012 と FR-013 が満たされた後に限り、ADD WINDOW の一覧から Work ウィンドウを外す。既に開いているウィンドウは動作を維持する（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓を足す一覧（ADD WINDOW）が無い。削除せず明記して残す）
- **FR-017**（Issue #3884 AC-1、2026-09-02 追記）: Fleet Minimap は `IssuePreview` placement のウィンドウを描画しない。採用した表現は「描画しない」。Windowize で `Canvas` に戻ったウィンドウは従来どおり描画する。判定は `isOffCanvasPlacement`（`crates/gwt/web/agent-kanban-surface.js`）を共有し、Agent Kanban 配置も同様に描画対象外とする
- **FR-018**（Issue #3884 AC-3、2026-09-02 追記）: ステータスバーの RUNNING セルは、稼働中 agent のうち `IssuePreview` 配置の件数を `N inline` として併記し、ホバーで「N of M running agents are inline terminals in the Issue window」を示す。内訳が 0 のときは併記しない（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。キャンバスの窓と課題の中の端末を分けて数える `N inline` の内訳は使わない。動いている担当の数を出すことは有効。削除せず明記して残す）
- **FR-019**（Issue #3884 AC-6、PM 裁定 2026-09-02）: Issue 一覧の各行に、その Issue で稼働中の `IssuePreview` 配置 agent の**読み取り専用 status row**（agent 名・状態バッジ・最終活動行・現在状態の経過時間・Windowize）を、選択状態に依存せず常時表示する。status row は端末をマウントしない。FR-007〜FR-009 の右ペイン読み取り専用ミラーは維持する。操作可能な端末（行内 xterm・分割表示・切り出し）は SPEC #3885 で扱う。UI 文言に「preview」は使わない（一部置き換え、2026-12-26 に明記：一覧の行に出すものは specs/gui/issue-window-sole-work-surface.md の FR-061 が持つ。最後の出力と所属するテーマは、行ではなく詳細に出す。一覧は、絞り込みが All の時、テーマごとに分かれる。削除せず明記して残す）

### #7007 設計項目からの統合（2026-12-05、バッチ B12）

\#7007 の課題詳細の決定（項目115・128・201）を統合する。あわせて項目140の申し送りのうち単位 (b)（本文と目的の二重表示の解消、旧割り当てモデルの文の書き換え）と単位 (c) の B12 分（子課題行の行クリック）を FR-021・FR-023・FR-026 で消化した。

- **FR-020**: 親テーマがある課題は、課題の一覧の行と課題の詳細で、所属するテーマを必ず表示する（「テーマ「名前」の配下」と出す）。テーマに属さない課題は表示しない（#7007 項目115）（一部置き換え、2026-12-26 に明記：一覧の行に出すものは specs/gui/issue-window-sole-work-surface.md の FR-061 が持つ。最後の出力と所属するテーマは、行ではなく詳細に出す。一覧は、絞り込みが All の時、テーマごとに分かれる。削除せず明記して残す）
- **FR-021**: 課題詳細の子課題行も、全行を行全体のクリックで課題詳細へ行ける形に統一する。ただし子課題は課題の本文内の項目であり独自の詳細画面は持たないため、行クリックで開く先は親の課題詳細とする（項目173が優先する。テーマ側の詳細はバッチ B23 で specs/gui/theme-management.md へ取り込む）（#7007 項目115、項目140の単位 (c) の申し送り）
- **FR-022**: 課題詳細に、GitHub Issue の本文そのものを見出し・リスト等を含む形で読める「本文」の節を出す。「目的」は要約として残すが、本文とは別のものとして位置付ける（#7007 項目128）
- **FR-023**: 課題詳細で「本文」と「目的」を二重表示しない。「目的」は「何を直すか」の1〜2文に絞り、事実は本文だけに置く（#7007 項目140の単位 (b) の申し送り）
- **FR-024**: 課題詳細で、コメントの投稿、課題の編集、課題を閉じる、ラベルの付け外し（自律駆動の対象にする・外すを含む）、優先度の操作（待ち行列の順序の上げ下げ）ができる（#7007 項目201）（一部置き換え、2026-12-25 に明記：ラベルで自律駆動の対象にする・外す部分は廃止済み。割当と順番は PM が決め（オーナー裁定 2026-12-10）、人は PM に頼むか順番を変える。ふつうのラベルの付け外しは有効。削除せず明記して残す）
- **FR-025**: 挙動に影響するラベル（gwt-feedback＝担当レーンの振り分け、gwt-spec＝SPEC の進め方、資格ラベル、除外ラベル）の効果は、「自律駆動まわり」の節の定義どおり、課題の画面でも属性として見える形にする（#7007 項目201）（一部置き換え、2026-12-25 に明記：`gwt-spec`、資格ラベル、除外ラベルは、gwt が意味を持つラベルから外れた（オーナー裁定 2026-12-15、裁定69）。残るのは、フィードバックの系統と `gwt-queued` だけである。削除せず明記して残す）
- **FR-026**: 課題詳細の表示文は、現行の割り当てモデル（プロジェクトの優先度順で最初に使える実行環境が選ばれる）に合わせ、旧割り当てモデルの文を残さない。モデルの実体は項目243（specs/core/agent-tool-configuration.md へ統合済み）と項目90（バッチ B22 で specs/core/runtime-environment-model.md へ）が持つ（#7007 項目140の単位 (b) の申し送り）

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

\#7007 の PR・チェック・レビューの置き場（項目202）を統合する。

- **FR-027**: PR・チェック・レビューは、独立画面を作らず課題詳細の節とする。課題に紐づく PR の状態、チェックの結果、レビューの状態（レビュー担当のエージェントを含む）は、課題詳細の中の節として出す。節の表示文は現行の割り当てモデルに合わせる（FR-023・FR-026）。PR のライフサイクル自体の正本は specs/core/pr-lifecycle-monitoring.md が持ち、本節はその表示先の定めに留める（#7007 項目202）

## 受け入れ基準

- **AC-001**（原典 シナリオ 1）: Given Issue Monitor が有効で queue に Issue がある、When 自動起動が成立する、Then キャンバス上のウィンドウ数は増えず、Issue ウィンドウの該当行が稼働状態になる（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。「キャンバス上のウィンドウ数は増えず」は当てはまらない。課題の行が稼働の状態になることは有効）
- **AC-002**（原典 シナリオ 2）: Given 自動起動されたエージェントが稼働中、When ユーザーが Issue ウィンドウでその Issue 行を選択する、Then 右ペインにそのエージェントの端末出力がライブで表示され、キー入力は端末へ渡らない（廃止、2026-12-27 に明記：Issue の内容の横に読み取り専用の端末は出さず、端末は同じ見出しの「Terminal」で開き、入力もできる。FR-007・FR-008 の廃止、specs/gui/issue-window-sole-work-surface.md FR-068）
- **AC-003**（原典 シナリオ 3）: Given 3 件のエージェントが同時稼働している、When ユーザーが別の Issue 行へ選択を移す、Then 右ペインの表示が新しい Issue のエージェントへ切り替わり、同時に複数の端末が表示されることはない（廃止、2026-12-27 に明記：選んだ行に合わせて替わる右の端末は無く、端末はそのタスクの「Terminal」で開く。FR-007・FR-009 の廃止、specs/gui/issue-window-sole-work-surface.md FR-068）
- **AC-004**（原典 シナリオ 4）: Given 右ペインにエージェントが表示されている、When ユーザーが Windowize を実行する、Then そのウィンドウがキャンバスに現れてフォーカスされ、入力可能になる（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-010 の注記と同じ。削除せず明記して残す）
- **AC-005**（原典 シナリオ 5）: Given 自動起動されたエージェントが error または人間裁定待ちになる、When その状態が観測される、Then キャンバスにウィンドウは開かず、Issue 行のバッジがその状態を示す（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-011 の注記のとおりに読む。課題の行のバッジが状態を示すことは有効）
- **AC-006**（原典 シナリオ 6）: Given `IssuePreview` のウィンドウが存在する、When PM が `pane.list` / `pane.read` / `pm.message.send` を実行する、Then 従来のキャンバスウィンドウと同じ結果が得られる
- **AC-007**（原典 シナリオ 7）: Given ユーザーが Start Work または Launch Agent から起動する、When ウィンドウが生成される、Then 従来どおりキャンバスに表示される（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-003 の注記と同じ。削除せず明記して残す）
- **AC-008**（原典 シナリオ 8）: Given Issue にひもづく Work が存在する、When Issue ウィンドウを見る、Then その行に lifecycle・needs attention の理由・PR 番号と PR state が表示される
- **AC-009**（原典 シナリオ 9）: Given 複数の Issue 系ウィンドウを開いている、When ウィンドウのタイトルを見る、Then どの面（Issue 一覧 / Issue Monitor / SPEC）かが区別できる
- **AC-010**（原典 シナリオ 10）: Given Work ウィンドウの機能が Issue 行へ移設されていない項目がある、When ADD WINDOW の一覧を見る、Then Work ウィンドウはまだ選択できる（廃止、2026-12-27 に明記：窓を足す一覧（ADD WINDOW）も Work の窓も無くなったので、選べるように残すものが無い。FR-016 の廃止）
- **AC-011**（原典 シナリオ 11、Issue #3884 AC-5、2026-09-02 追記）: Given Issue Monitor が 3 件以上を自動起動し、キャンバスに他のウィンドウが無い、When ユーザーがミニマップ・ステータスバー・Issue ウィンドウを見る、Then ミニマップに Issue ウィンドウ以外の矩形は描画されず、RUNNING セルに `3 inline` の内訳が出て、Issue ウィンドウでは何も選択しなくても 3 行それぞれに agent 名・状態・最終活動行・経過時間の status row が表示される。Windowize した 1 件はミニマップに現れ、内訳は `2 inline` に減り、その行の status row は消える（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。ミニマップ、`3 inline` の内訳、Windowize に関わる部分は当てはまらない。課題の行に担当の名前、状態、最後の活動、経過時間を出すことは有効。削除せず明記して残す）

### #7007 設計項目からの統合（2026-12-05、バッチ B12）

- **AC-012**: 親テーマがある課題は、一覧の行と詳細に所属テーマが「テーマ「名前」の配下」と表示され、テーマに属さない課題には表示されない（検証方法：課題一覧と課題詳細の表示確認）（#7007 項目115）
- **AC-013**: 課題詳細の子課題行を行クリックすると、親の課題詳細が開く（検証方法：課題詳細の表示確認）（#7007 項目115、項目140の単位 (c)）
- **AC-014**: 課題詳細に Issue の本文そのものが読める「本文」の節があり、「目的」は「何を直すか」の1〜2文の要約として本文と別に置かれ、事実の二重表示が無い（検証方法：課題詳細の表示確認）（#7007 項目128、項目140の単位 (b)）
- **AC-015**: 課題詳細から、コメントの投稿、課題の編集、課題を閉じる、ラベルの付け外し、優先度の上げ下げができ、挙動に影響するラベルの効果が属性として見える（検証方法：課題詳細の操作確認）（#7007 項目201）
- **AC-016**: 課題詳細の表示文が現行の割り当てモデルに沿っており、旧割り当てモデルの文が残っていない（検証方法：課題詳細の表示確認）（#7007 項目140の単位 (b)）

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

- **AC-017**: 課題詳細に PR・チェック・レビューの節があり、課題に紐づく PR の状態・チェックの結果・レビューの状態（レビュー担当のエージェントを含む）が表示され、独立画面は無い（検証方法：課題詳細の表示確認）（#7007 項目202）

## 非機能要件

なし（原典に非機能要件の節はない）

## 依存仕様

- workspace-purpose-first-summary（#3075: Work カードの行ラベルを Work purpose とする決定。本 SPEC の Issue 行表示の前提）
- Issue #3884（可視化の後続。ミニマップ非描画・RUNNING 内訳・行内 status row。FR-017〜FR-019 と AC-011 の出典）
- SPEC #3885（Issue ウィンドウを唯一の作業面にする。操作可能な端末はそちらで扱う）

## 設計

原典の成功基準（検証方法として記録）: `cargo test -p gwt --lib` と `cargo test -p gwt --bin gwt` が GREEN（`app_runtime` 配下のテストは `--bin gwt` ターゲットにしか存在しないため両方を実行する）。`crates/gwt/web/__tests__/issue-preview-placement.test.mjs` を追加し `node --test` で GREEN。Playwright の embedded-frontend E2E で「自動起動でキャンバスのウィンドウ数が増えない／右ペインに出力が流れる／Windowize でキャンバスに出る」の 3 点が PASS。`IssuePreview` の window に対する `pane.list` / `pane.read` / `pm.message.send` の回帰テストが GREEN（PM 可観測性の担保）。手動起動が `Canvas` placement のままであることを固定する回帰テストが GREEN。`cargo fmt --all -- --check` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が GREEN。

実装参照（原典 Related Artifacts）: `crates/gwt/src/persistence.rs`（`WindowPlacement`）、`crates/gwt/src/app_runtime/launch.rs`（`AgentWindowPlacement`）、`crates/gwt/src/app_runtime/wizard.rs`（自動起動／手動起動の分岐）、`crates/gwt/web/knowledge-kanban-surface.js`（Issue 面）、`crates/gwt/web/workspace-kanban-surface.js`（Work 面・移設元）、`crates/gwt/web/agent-kanban-surface.js`（placement 判定の既存実装）。

## 変更履歴

- 2026-12-04: Issue #3671 から転記（version 1, revision 1）
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B12 として、項目115・128・201 を統合し、FR-020〜FR-026・AC-012〜AC-016 を追記した。項目140の申し送り（単位 (b) と単位 (c) の B12 分）を FR-021・FR-023・FR-026 で消化した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B13 として、項目202 を統合し、FR-027・AC-017 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-25、#8149）：意味変更。割当を PM が決める裁定（2026-12-10）とラベルの原則廃止（裁定69）に合わせ、FR-024・FR-025 に一部の置き換えを明記した。文面は変えていない。
- v3 r1（2026-12-25、#7007）：意味変更。キャンバスとミニマップを前提にした FR-001〜FR-004・FR-010・FR-011・FR-016・FR-018 と AC-001・AC-004・AC-005・AC-007・AC-011 に、廃止された部分を明記した。元の文面は変えていない。
- v4 r1（2026-12-26、#7007、オーナー決定）：意味変更。Issue の中の読み取り専用の端末を外したので、FR-007〜FR-009 に廃止を明記した。文面は変えていない。
- v5 r1（2026-12-26、#8149）：意味変更。一覧の行に出すものの後継を明記した。文面は変えていない。
- v5 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 3 件に、置き換えの印を付けた（廃止 3 件：AC-002、AC-003、AC-010）。文面は変えていない。
