---
id: logs-window
title: Logs & 診断ウィンドウ — ログ表示・フィルタリング・通知・severity
area: gui
version: 8
revision: 1
status: current
depends_on:
  - notification-error-bus
issues:
  - 2019
  - 7007
supersedes_issues:
  - 2019
  - 2011
---

# Logs & 診断ウィンドウ — ログ表示・フィルタリング・通知・severity

> 転記注記：出典は Issue #2019 の本文に格納された SPEC 本体（`artifact:spec`、本体＋2026-05-20 Update の Process Console Facet を含む）。原典の成功基準 SC-001〜SC-006 は AC-001〜AC-006 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-009 は原典 ID を保持する。原典の tasks 節は転記対象外。2026-05-20 Update の実装方針（UI / Backend の分割）は設計節へ、データ契約はそのまま転記した。

## 目的と対象範囲

本仕様は、GUI canvas workspace 上の Logs ウィンドウ（構造化ログの閲覧・フィルタリング・severity 別表示・エラー通知の UX）を定義する。ドメインロジック（構造化ログ・エラーバス・通知キュー、`ProcessConsoleHub`）は通知・エラー基盤（#1924）が所有し、本仕様は GUI ウィンドウとしての振る舞いのみを責務とする。backend のログ cache / API を再利用し、frontend 側に独自の永続データモデルを作らない。

現行の実装 slice では、current log file snapshot load、`LoggingHandles::take_ui_rx()` からの live append、severity / keyword filter、warn/error unread badge と jump を同じ Logs surface に集約している。2026-05-20 Update で、外部プロセスの console 出力を Process kind ごとに絞る Process Console Facet を既存 Logs UI へ追加した（新規ウィンドウは作らない）。

## 対象外

- 構造化ログ・エラーバス・通知キュー・`ProcessConsoleHub` のドメイン契約（通知・エラー基盤 #1924 の範囲）。
- ログの永続化経路そのもの（canonical log pipeline は #1924 が持つ）。

## 用語

- **Process kind**：外部プロセスの種別。`gh` / `git` / `docker` / `agent` / `runner` の5種。
- **ring buffer**：kind ごとに process line を保持する上限付きバッファ（初期値 5000 行 / kind）。上限を超えた行は古い順に破棄される。
- **canonical log file**：`gwt-core::logging` が書く構造化ログファイル。process line は書かれず、command lifecycle summary だけが書かれる。

## 振る舞い

### US-1: 開発者が Logs ウィンドウでログを閲覧できる (P1) -- implemented

1. Logs ウィンドウを開いたとき、最新のログエントリが時系列で表示される。
2. 新しいログエントリがリアルタイムで追加表示される。
3. 各エントリに severity レベル・タイムスタンプ・メッセージが表示される。

### US-2: 開発者が Logs ウィンドウでログをフィルタリングできる (P1) -- implemented

1. severity レベル（error / warn / info / debug）でフィルタリングしたとき、該当レベル以上のログだけが表示される。
2. キーワードでフィルタリングしたとき、一致するログだけが表示される。
3. フィルタを解除したとき、全ログが再表示される。

### US-3: 開発者が Logs ウィンドウでエラー通知を確認できる (P1) -- implemented

1. error / warn レベルのログが発生したとき、通知バッジが表示される。
2. 通知をクリックしたとき、該当ログエントリにジャンプする。
3. 通知を既読にしたとき、バッジがクリアされる。

### US-4: 開発者が外部プロセスの console 出力を Logs ウィンドウで Process kind ごとにフィルタできる (P1) -- planned

1. gwt が外部プロセス（`gh pr list` 等）を起動したとき、Logs ウィンドウに stdout と stderr の各行が live で表示される。
2. Logs ウィンドウの Process chip フィルタで `gh` を選択したとき、`gh` 由来の行のみが表示され、`git` / `docker` / `agent` / `runner` の行は隠れる。
3. Process chip フィルタを `all` に戻したとき、すべての kind の行が再び表示される。
4. Process chip フィルタは severity フィルタ・keyword フィルタと AND 結合され、複数フィルタを同時に適用できる。
5. プロセスが終了したとき、Logs ウィンドウに `exit_code` と `duration` を含む summary 行が表示される。

### エッジケース

- ログエントリが大量に蓄積された場合、仮想スクロールで表示パフォーマンスを維持する。
- ログファイルが存在しない・読み取り不可の場合のエラー表示。
- フィルタリング中に新規ログが到着した場合、フィルタ条件に合致するものだけが追加されること。
- backend との通信が切断された場合、最後の既知のログを表示し再接続を試行する。
- 高頻度プロセス（`git status` を workspace projection が毎秒実行する等）の line stream が ring buffer 上限を超えた場合、kind ごとの古い行が先に破棄され、新しい行が表示される。
- secret を含む可能性のある stderr（`Authorization: ...` / `token=...` / `gh_*` / `ghp_*` / `ghs_*` prefix）は live forward と ring buffer 格納の前に `***redacted***` に置換される。
- ANSI escape sequence と carriage-return progress line（`docker pull` / `git clone` の進捗）は live forward では preserve、ring buffer 格納時は CR で行分割する。

## 機能要件

- **FR-001**: Logs ウィンドウは #1924 のログ cache / API を使用し、frontend 側に独自のログモデルを持たない。
- **FR-002**: ログエントリを時系列で表示し、リアルタイム更新を反映する。
- **FR-003**: severity レベルによるフィルタリングを提供する（error / warn / info / debug）。
- **FR-004**: キーワードによるフィルタリングを提供する。
- **FR-005**: error / warn レベルの通知バッジとジャンプ機能を提供する。
- **FR-006**: ウィンドウは canvas workspace の共通 contract（move / focus / arrange / stack / persistence）に準拠する。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。ログは固定の画面で、窓の移動、並べ替え、重ねる操作の約束を持たない。削除せず明記して残す）
- **FR-007**: Logs ウィンドウは Process kind chip フィルタ（`all` / `gh` / `git` / `docker` / `agent` / `runner`）を提供する。
- **FR-008**: Process kind フィルタは severity / keyword フィルタと直交し AND 結合される。
- **FR-009**: Process line は live forward で表示され、ring buffer のサイズ上限（kind ごと 5000 行を初期値）を超えた行は古い順に破棄される。

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **FR-010**: 端末全体のログ（gwt 本体・更新・端末全体の動き）を見る画面を、プロジェクト内のログとは別に用意する。その画面への導線は端末側（アプリ設定）に置き、更新に失敗したときの導線も端末全体のログへ向ける（#7007 項目205）。
- **FR-011**: ログのプロセス絞り込みは、どのプロジェクトでも同じに使えるプロジェクト共通の機能として揃え、プロジェクトごとの機能差（あるプロジェクトにだけ無い等）を作らない。索引の再構築（範囲ごと・すべて）と索引の状態の内訳表示も同じくプロジェクト共通の機能とし、その画面側の定めは検索画面の仕様（`search-window`、#7007 項目15、バッチ B26 で作成）と相互参照する（#7007 項目212）。

### 欠落からの回復と読み込み量（2026-12-23、#5016 T-LGAP）

- **FR-012**: 転送中の欠落の通知（`log_stream_gap`）を受けて行う自動の読み直しは、利用者の既読操作として扱わない。未読の error / warn は残し、取り戻した error / warn も未読に数える。自動の読み直しの途中で利用者が再読込や範囲の切り替えをしたときは、利用者の読み込みとして扱い、応答の時点で未読を 0 にする。その範囲をまだ一度も読めていないときは、過去の error / warn を未読に数えない。同じ error / warn が live と snapshot の両方で届いても、届く順序によらず 1 件と数え、既読のものを未読に戻さない。両者を同じ 1 件と判定できるように、live の行は、ファイルに書いた時刻と同じ `timestamp` を持つ。読み込み中に欠落の通知が届いたときは、その応答の後に 1 回だけ読み直し、同じウィンドウの読み込みを重ねない。再接続後の読み直しの扱いは変えない。
- **FR-013**: ログの snapshot は、画面が保持する最新 1000 件だけを canonical log file の末尾から読んで送る。1 日分の全件を読まない。壊れた行の件数は、読んだ範囲だけを数える。読み取りには `gwt-core::logging` の公開 reader を使い、ファイルが伸びても同じ行の `id` は変わらない。

### 全体のモックの反映（2026-12-25、#7007）

- **FR-014**: ログは 1 列の一覧とし、新しいものを上に置く。1 行に、時刻、レベル、出どころ、内容を出す。時刻は利用者の時間帯で秒まで出し、今日でない行には日付を付ける。
- **FR-015**: 行を押すと、その行の下に、詳しい内容、構造化された項目、日付つきの時刻が開く。もう一度押すと閉じる。別の行を押すと、開くのはその行だけになる。横に並ぶ詳細の欄は置かない。開いている行は、新しいログが届いても、画面の同じ位置に残る。
- **FR-016**: どこのログかは、このプロジェクト（Project logs）と gwt 全体（gwt logs）の 2 つのボタンで切り替える。レベルは、All、Info and up、Warnings and up、Errors only のボタンで絞り、それぞれに、今のほかの絞り込みに合う件数を出す。処理の種類（FR-007）と文字列（FR-004）の絞り込みは今のまま残す。
- **FR-017**: 外部の処理の終わりの行には、実行したコマンドと、かかった時間を出す。0 以外の終了コードは、どのレベルの行でも、行を開かずに分かるように出す。
- **FR-018**: エラーの行と、開いた行から、その行の内容（時刻、レベル、出どころ、内容、詳細、構造化された項目）を 1 回の操作でコピーできる。コピーするのは画面に出している記録だけとし、どこへも送らない。
- **FR-019**: 未読の error / warn の件数のボタン（FR-005）を押すと、最新の未読の行を開き、画面に出し、そこへフォーカスを移す。今の絞り込みでその行が隠れるときは、絞り込みを解除する。
- **FR-020**: 絞り込みに合う行が無いときは、そのことと、絞り込みを解除するボタンを出す。まだ記録が無いときと区別する。読めなかったときは、読めなかった理由だけを出し、「記録が無い」とは出さない。
- **FR-021**: 一覧の下に、画面に出すのは、その日（UTC）の最新の 1000 件までであること、記録が 30 日で消えることを出す。日数は `gwt-core::logging` の既定値と同じにする。
- **FR-022**: 狭い幅では、1 行目に時刻・レベル・出どころ、2 行目に内容を出す。どの幅でも、画面は横にあふれない。処理の種類と文字列の絞り込みは、狭い幅では別の行に置き、選んだ名前と案内の文字を切らない。
- **FR-023**: 裏側が無い間は、次のものを画面に出さない：ほかのプロジェクトのログの選択、診断のファイルへの書き出し。
- **FR-024**: gwt の内部の誤り（panic）は、終わる前に、理由、場所、スレッド、版、呼び出しの並びをログのファイルへ error として書く。次に開いたログの画面で読める。書き込みは、ほかの処理もロックも待たない
- **FR-025**: プロジェクトのログ（Project logs）に、そのプロジェクトの担当どうしの連絡（掲示板の投稿）を、時刻の順に 1 行ずつ混ぜて出す。1 行に、時刻、だれが、種類（Question／Finding／Report）、題と本文を出し、押すと全文が開く。連絡がタスクを名指ししていれば「Open task #N」を出し、どのタスクにも付かない連絡もここで読める。処理の種類の絞り込みに「Messages between agents」を足す。連絡は未読の警告に数えず、gwt 全体のログ（gwt logs）には出さない。最初に最新の 200 件までを、画面を止めずに読んで送り、その後は新しい連絡だけを送る。読めなかった時は、そのことを出し、読めていた分は残す。（オーナー決定 2026-12-25：掲示板の画面をやめ、担当どうしのやり取りはログで読む）
- **FR-026**: 画面のほかの所から、ログの 1 つの連絡を開ける。開くと、プロジェクトのログに替わり、絞り込みで隠れるときは絞り込みを解き、その行が開いて画面に出る。連絡をまだ読み込んでいないときは、届いてから開く。もう読めない連絡のときは、一覧をそのまま出す。（掲示板の画面への導線の引き継ぎ）
- **FR-027**: 幅 600px 以下では、記録を先に見せる。いつも出すのは、どこのログか、レベル、未読のボタンだけにし、処理の種類、文字列の絞り込み、読み直し、不具合の報告は「More」を押すと出す。処理の種類か文字列で絞っている間は、たたまない。

## 受け入れ基準

- **AC-001**: Logs ウィンドウでログのリアルタイム閲覧ができる（原典 SC-001）。
- **AC-002**: severity レベルとキーワードによるフィルタリングができる（原典 SC-002）。
- **AC-003**: error / warn 通知のバッジ表示とジャンプができる（原典 SC-003）。
- **AC-004**: canvas workspace の共通 window contract に準拠している（原典 SC-004）。（廃止済み、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。FR-006 の注記と同じ。削除せず明記して残す）
- **AC-005**: gh / git / docker / agent / runner の 5 つの kind すべてで live 出力が Logs ウィンドウに表示される（原典 SC-005）。
- **AC-006**: Process kind フィルタが他 kind のトラフィックを隔離し、選択した kind のみの行が表示される（原典 SC-006）。

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **AC-007**: アプリ設定から端末全体のログの画面へ移動でき、更新に失敗したときの導線も同じ画面へ向く（検証方法：画面の導線確認）（#7007 項目205）。
- **AC-008**: どのプロジェクトのログでもプロセス絞り込みが同じに使え、プロジェクトによって絞り込み機能の有無が変わらない（検証方法：複数プロジェクトでの表示確認）（#7007 項目212）。

### 欠落からの回復と読み込み量（2026-12-23、#5016 T-LGAP）

- **AC-009**: 欠落の通知による読み直しの後も未読バッジが残り、取り戻した error / warn が未読に加わる。通知が続けて届いても、同じウィンドウで進行中の読み込みは 1 件までで、範囲を切り替えた直後でも古い範囲の応答を表示しない。読み直しの途中の範囲切り替えと再読込、最初の読み込みの失敗の後でも、既読の error / warn が未読に戻らず、再読込で未読が消える（検証方法：`logs-scope-facet.test.mjs` の `log_stream_gap` の 3 件と、`each alert counts once however its file and live copies interleave`、`a scope round trip during a gap re-read keeps old alerts read`、`a refresh during a gap re-read reads the alerts, and a failed refresh does not`、`a gap after a failed first load reads old alerts and keeps live ones unread`、`a gap re-read after a project migration reads the alerts of the new project`、`gwt-core` の `init_writes_tracing_events_as_jsonl_to_gwt_log`）。
- **AC-010**: 1000 件を超えるログがあるとき、snapshot は最新 1000 件だけを含む（検証方法：`load_log_entries_from_dir_is_bounded_to_the_latest_entries`、`tail_returns_the_latest_entries_without_decoding_older_lines`）。

### 全体のモックの反映（2026-12-25、#7007）

- **AC-011**: 行を押すと詳細がその下に開き、もう一度押すと閉じる。新しいログが届いても、開いた行は開いたまま同じ位置に残る（検証方法：frontend unit、Playwright）（FR-014・FR-015）。
- **AC-012**: レベルのボタンの件数が、処理の種類と文字列の絞り込みに合う行の数と一致し、押すとその行だけになる（検証方法：frontend unit）（FR-016）。
- **AC-013**: 0 以外の終了コードが閉じた行でも見え、コピーした文に、その行の時刻・出どころ・内容・構造化された項目が入る（検証方法：frontend unit、Playwright）（FR-017・FR-018）。
- **AC-014**: 絞り込みで隠れている未読の警告へ飛ぶと、絞り込みが解け、その行が開いて画面に出る（検証方法：frontend unit、Playwright）（FR-019）。
- **AC-015**: 合う行が無い、記録が無い、読めなかった、の 3 つが別の文で出る（検証方法：frontend unit）（FR-020）。
- **AC-016**: 幅 1440・1024・390・360 で横にあふれず、切り替え、絞り込み、詳細、コピーが使える（検証方法：Playwright の画像と幅の検査）（FR-022）。
- **AC-017**: 内部の誤りの直後に強制終了したプロセスの理由と場所が、ログの一覧に error として出る（検証方法：子プロセスの自動テスト）（FR-024）
- **AC-018**: 担当どうしの連絡が、記録と時刻の順に並び、種類で絞れ、タスクのある連絡からそのタスクを開ける。新しい連絡は 1 件だけが届き、同じ連絡がもう一度届いても行は増えない。gwt logs には出ない。（検証方法：自動テスト、frontend unit、Playwright）（FR-025）
- **AC-019**: gwt 全体のログを見ているときや、絞り込みで隠れているときに連絡を開くと、その連絡の行が開く。読めない連絡では、開いている行が変わらない（検証方法：frontend unit）（FR-026）
- **AC-020**: 幅 360 で、文字列の絞り込みは「More」を押すまで出ず、絞っている間は閉じられない。幅 1440 では、はじめから全部出て「More」は出ない（検証方法：Playwright）（FR-027）。

## 非機能要件

- **NF-001**: ログ一覧の表示は backend cache の読み込み完了後 200ms 以内に描画する（原典 NFR-001）。
- **NF-002**: ウィンドウの user-facing copy は英語のみとする（原典 NFR-002）。
- **NF-003**: 大量のログエントリがある場合、仮想スクロールでパフォーマンスを維持する（原典 NFR-003）。

## 依存仕様

- 通知・エラー基盤（`notification-error-bus`、#1924）：構造化ログ・エラーバス・通知キューと `ProcessConsoleHub` のドメイン owner。process line を canonical log file に書かない契約（#1924 FR-037）と summary の書き込み契約を持つ。

## 設計

2026-05-20 Update（Process Console Facet）の実装分割（原典の記録）：

- **UI**：既存 severity / keyword フィルタに直交する Process chip 行を `crates/gwt/web/app.js` の `logStateMap` と `renderLogs` に追加する。チップ状態は `requestLogs` の payload に乗せて backend に通知し、subscribe channel から kind フィルタ済みの行が来る。
- **Backend**：`ProcessConsoleHub`（#1924 のドメイン）が kind ごとの ring buffer と broadcast を保持し、`load_logs_events` が hub を subscribe して socket dispatcher に橋渡しする。
- **データ契約**：process line は `tracing::trace!(target = "gwt.process.line", kind, stream, message)` として emit されるが canonical log file には書かれない（#1924 FR-037）。command lifecycle summary だけが `tracing::info!(target = "gwt.process.summary", kind, command, exit_code, duration_ms, stdout_lines, stderr_lines)` として canonical file に書かれる。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2019 から転記。本体＋2026-05-20 Update（Process Console Facet）を含む。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B19 として、項目205・212 を統合し、FR-010・FR-011・AC-007・AC-008 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-23、#5016）：T-LGAP の独立レビューで見つかった実害 3 件の修正に合わせ、FR-012・FR-013・AC-009・AC-010 を追加した。既存の FR / AC の文面と ID は変えていない。
- v1 r4（2026-12-24、#5016）：PR #8965 の独立レビューの指摘 3 件に合わせ、FR-012 と AC-009 に、読み直し中の利用者の操作、最初の読み込みに失敗した後の扱い、同じ警告を 1 件と数えることを追記した。
- v2 r1（2026-12-25、#7007、全体のモックの反映）：ログの画面を、決まった全体のモックに合わせた（FR-014〜FR-023、AC-011〜AC-016 を追加）。横に並ぶ詳細の欄を、行の下に開く形に替えた。モックの「30日で消えます」は、今の保存日数の 7 日に合わせた。既存の FR / AC の文面と ID は変えていない。
- v3 r1（2026-12-25、#7007）：意味変更。キャンバスの窓としての約束（FR-006・AC-004）が廃止されたことを明記した。元の文面は変えていない。
- v4 r1（2026-12-25）：意味変更。gwt の内部の誤りをログに残す決まり（FR-024、AC-017）を足した。
- v5 r1（2026-12-25、#8554）：意味変更。FR-021 の日数を、ログの保持の既定値と一緒に 30 日にした（project-data-directory FR-025、裁定14）。
- v6 r1（2026-12-25、#7007、全体のモックの反映）：担当どうしの連絡をログで読めるようにした（FR-025、AC-018）。
- v7 r1（2026-12-25、#7007）：意味変更。掲示板の画面を無くすのに合わせ、ほかの所から 1 つの連絡を開く要件（FR-026、AC-019）を足した。
- v8 r1（2026-12-26、#7007）：意味変更。スマホの幅で、操作の欄が場所を取り、記録が 3 件ほどしか見えなかったため、あまり使わない操作をたたむことにした（FR-027、AC-020）。
- 束ね記録（2026-12-04、#8148 第30弾）: Issue #2011（GUI SPEC: Coordination and Diagnostics Windows）を本仕様と board-window（#2018）へ束ねた。根拠は #2011 本文自身の SUPERSEDED 宣言（#2018・#2019 への分割）とクローズコメント（issuecomment-4249404174）で、クローズ理由は分割による後継への移行であり不採用ではない。照合結果: #2011 本文に固有の FR／AC は無く（分割宣言と tasks のみ）、Logs & 診断ウィンドウ分（ドメイン所有 #1924）は本仕様が引き継ぎ、#2011 の plan が定めた原則（error／notification を window 単位で回復可能に扱う）は本仕様の通知・severity 契約が担う。
