# GUI と gwtd の operation パリティ台帳

[Issue #7518](https://github.com/akiojin/gwt/issues/7518) の台帳です。WebSocket の
[`FrontendEvent`](../crates/gwt/src/protocol.rs) に定義されたイベントごとに、
[operation カタログ](../crates/gwt/src/cli/operation_catalog.rs) の canonical 名と対応範囲を記録します。
イベント名は Rust のバリアント名です。

- **対応**は同じ操作結果への経路です。呼び出し元の認証や要求・応答の形式は各経路の契約に従います。
- **一部対応**は対象や作用の範囲が異なります。差分を各行に記録しています。
- **GUI 内部**はブラウザやネイティブ UI の表示、接続、確認フローの都合で必要です。
- **人だけ**は PM にさせない変更です。サインインと鍵の入力、PM の指名、稼働中のエージェントをすぐ止める操作などが入ります。
  利用者が行う手順は [`host_operations.rs`](../crates/gwt/src/host_operations.rs) の `OWNER_ONLY` にあり、`pm.capabilities` から読めます。
- 変更の行は、**対応**か**一部対応**か**人だけ**のどれかにします。どれでもない変更は足せません。
- 1 つのイベントが複数の設定を運ぶときは、PM が頼めない値を `host_operations.rs` の `OWNER_ONLY_VALUES` に書きます。
  `pm.capabilities` に、その値の名前と、利用者が行う手順が出ます。
- **読み取り**は状態変更を要求しない操作です。
- 「今の画面は送らない」とある行は、送っていた画面を外した後に、イベントと処理だけが残っているものです。
  新しい画面からは使わず、処理を消した時に行も消します（2026-12-26 に、画面のコードと照らして付けました）。

バリアントを追加・削除したときと、対応する operation の名前や作用を変更したときは台帳も更新します。
Rust CI の `gui_envelope_parity_ledger_tracks_frontend_events_and_catalog` がイベントの欠落・重複、
対応の理由の欠落、カタログに存在しない operation 名、画面だけでできる変更が新しく増えたことを検出します。
`catalog_covers_every_dispatched_operation` がカタログと dispatch の一致を確認します。

追加した操作は、ホストの CLI から直接、または対象プロジェクトの登録済み PM セッションから呼び出せます。

- `project.open` は `path` を受け取り、稼働中の gwt がプロジェクトを開いた後に `project_key` と `url_path` を返します。ブラウザは起動しません。
- `pane.layout.place` はカレントプロジェクトのペイン `id`、Kanban `board_id`、`lane_id`、任意の `order` を受け取ります。ID は GUI のワークスペース状態に含まれる `tab_id::window_id` 形式です。レーンには `plan`、`active`、`blocked`、`done` を指定できます。
- `pm.auto_start.set` は `enabled` と任意の `project_root` を受け取ります。保存結果は `pm.status` からも確認できます。設定は次回プロジェクトを開く際に適用されます。

稼働中の gwt に画面と同じイベントを送る操作は、`host_operations.rs` の `TABLE` に 1 行ずつあります。
登録済みの PM セッションだけが呼び出せます。画面と同じ処理が動くので、操作ごとの実装は持ちません。

- 「利用者の確認が要る」操作は `reason`（利用者に見せる理由）を必ず受け取ります。最初の呼び出しは何も変えず、判断待ちに
  確認のカードを出して `confirmation_required` を返します。利用者が画面で承認した後、同じ `params` でもう一度呼ぶと 1 回だけ動きます。
- 承認は 24 時間で切れます。PM や CLI による回答、自由入力の回答、ほかの判断にまとめられたカードは承認になりません。
- 操作を足すときは、`TABLE`、`gwt_core::pm_authorization::HOST_OPERATIONS`、operation カタログ、この台帳に 1 行ずつ足します。

| FrontendEvent | 区分 | canonical operation | 対応範囲・理由 |
| --- | --- | --- | --- |
| `RestartWedgedOwner` | 人だけ | — | 応答しなくなった project owner を、診断を残してから起動し直す。その下で動くエージェントを、ほかのプロジェクトの分も含めてすぐ止めるので、確かめてから人が行う。 |
| `RefreshOrphanDaemons` | 一部対応 | `fleet.orphans` | orphan 情報を取得できる。GUI は Daemon の復旧画面向けに観測を更新する。 |
| `ReapOrphanDaemon` | 一部対応 | `fleet.orphan.terminate` | orphan の停止に対応する。GUI の観測トークンと envelope のプロセス識別情報は別の契約を持つ。 |
| `FrontendReady` | GUI 内部 | — | ブラウザ接続ごとに初期スナップショットの配信を開始する。 |
| `LoadTerminalSnapshots` | 読み取り | — | 名前で挙げた端末の画面だけを読む。エージェントが始まって端末の中身が別のセッションに替わった時、開いているページが、その端末の分だけを頼む。 |
| `ProjectClientAttention` | GUI 内部 | — | 可視性・フォーカス・通知許可を現在のブラウザ接続に記録する。 |
| `NativeNotificationPermission` | GUI 内部 | — | このパソコンの通知の許可の状態を読む。利用者がボタンを押した時だけ、OS に許可を求める。 |
| `MarkNotices` | GUI 内部 | — | 利用者が読んだ知らせ、消した知らせを、全部のページの一覧に反映する。タスクにもプロジェクトにも作用しない。 |
| `RetryWorkspaceStateLoad` | GUI 内部 | — | ワークスペース表示の初期ロードを再試行する。 |
| `RestoreWorkspaceStateCopy` | 人だけ | — | 読めなくなったプロジェクトの記録を、gwt が取っておいた控えに戻す。控えより後の記録が画面から無くなるので、いつの控えかを見て確かめてから人が行う。読めない記録は消さず、隣に残す。 |
| `RepairProjectRecord` | 人だけ | — | gwt の記録と写しに書かれたプロジェクトのフォルダーが違う時、どちらで仕事をするかを決める。どちらに本物があるかは人にしか分からないので、画面の 2 つのフォルダーを見て人が選ぶ。選ばなかった方のフォルダーには触らず、置き換える前の写しは隣に残す。 |
| `ProjectAggregateAck` | GUI 内部 | — | 集約スナップショットの受領を接続ごとに伝える。 |
| `SetClaudeAccountUsageEnabled` | 対応 | `usage.claude_account.set` | Claude の使用量収集のオン・オフ。利用者の確認が要る。 |
| `RefreshUsage` | 対応 | `usage.refresh` | 認証済みアカウントの使用量を再取得する。 |
| `AgentRoster` | 一部対応 | `agent.registry.status` | 登録状況の診断ができる。メンバーを変える操作は前の画面のもので、今の画面は読むだけである。 |
| `AgentSchedule` | 対応 | `scheduler.schedule.read`, `scheduler.schedule.assign`, `scheduler.schedule.reassign` | 同じプロジェクトの割当表を取得・変更する。 |
| `AgentSwitch` | 対応 | `scheduler.switch.read`, `scheduler.switch.request`, `scheduler.switch.cancel` | 安全なエージェント切替の状態取得・要求・取消を行う。 |
| `StandingInstructions` | 人だけ | — | ずっと続ける指示と、AI に任せる範囲のルールを、人が設定で足す・変える・取り下げる操作。PMは、人の発言を Q&A の報告の `instruction` で記録し、ルールは `pm.rule.propose` で人のカードに出す |
| `PmReview` | 人だけ | — | PM の評価と監査は、見張られる側の PM が切ったり流したりできないようにする。読むのは `pm.evaluation.read` と `pm.audit.read`、指摘への返事は `pm.audit.reply` |
| `StartupAutoResumeReady` | GUI 内部 | — | GUI 起動タイミングに合わせ、保存済みの再開処理を進める。 |
| `StartupFirstFrame` | GUI 内部 | — | ブラウザの初回描画の計測点を記録する。 |
| `StartupTerminalReady` | GUI 内部 | — | ブラウザ上の端末が入力可能になったことを報告する。 |
| `OpenPmAgent` | GUI 内部 | — | PM ペインを前面に出すための、前の画面の受け口。今の画面は送らない（使うのは実機の試験だけ）。PM は、プロジェクトを開いた時に gwt が始める。 |
| `SetPmAutoStart` | 対応 | `pm.auto_start.set` | 次回プロジェクトを開く際の PM 自動起動設定を保存する。 |
| `SetPmPaused` | 対応 | `pm.pause`, `pm.resume` | 常駐 PM の自律処理を一時停止または再開する。 |
| `SetPmLoopInterval` | 対応 | `pm.loop_interval.set` | PM の定期ループの間隔を保存する。利用者の確認が要る。 |
| `SetPmLaunchProfile` | 人だけ | — | 次回 PM 起動のモデル等を保存する前からの受け口。今の画面からは送らない。PM は、アカウントの並びの先頭から、いちばん上のレベルのモデルで動く（オーナー決定 2026-12-25、launch-resolver FR-025）。替えたい時は、人がアカウントの並びを変える。 |
| `RestartPmAgent` | 人だけ | — | 実行中 PM を停止し、設定済みプロファイルの新しい会話で再起動する。動いているエージェントをすぐ止めるので、設定の PM から人が行う。 |
| `StartOverallPm` | 人だけ | — | 全体の PM を始め直す。新しい会話で始めることもでき、動いている全体の PM を止めるので、ホームか設定の PM から人が行う。 |
| `GetPmRepair` | 人だけ | — | 接続中のプロジェクトで検証した PM 会話候補を Agents の確認画面に返す。 |
| `RepairPmRegistration` | 人だけ | — | Agents で明示選択した会話の登録または誤登録の解除を、表示時の世代と照合して実行する。 |
| `OpenProjectDialog` | GUI 内部 | — | ネイティブのフォルダー選択ダイアログを開く。 |
| `SelectCloneProjectParent` | GUI 内部 | — | クローン先の親フォルダーをネイティブダイアログで選択する。 |
| `GithubRepositorySearch` | 対応 | `repository.search` | クローンダイアログ用に GitHub のリポジトリ候補を検索する。 |
| `CloneProjectStart` | 対応 | `project.clone` | 指定した親フォルダーへクローンして開く。利用者の確認が要る。親フォルダーは絶対パスで受け取る。 |
| `ReopenRecentProject` | 対応 | `project.open` | 指定パスのプロジェクトを稼働中のホストで開く。 |
| `SetClosedProjectListed` | 人だけ | — | 閉じたプロジェクトをホームの一覧から外す、または戻す。フォルダーと記録は消さない。何を見えなくするかは利用者が画面で選ぶ（project-list-screen FR-018）。 |
| `PreviewCloseProject` | GUI 内部 | — | ブラウザ接続ごとに閉じる対象と確認トークンを発行する。 |
| `ConfirmCloseProject` | 一部対応 | `project.execution.choose` | 承認付きでプロジェクト終了時の実行方針を選ぶ。ビュー固有の閉じる処理は GUI の確認トークンとビュー revision に従う。 |
| `CancelCloseProject` | GUI 内部 | — | 現在の接続の確認トークンを破棄する。 |
| `ProjectViewReady` | GUI 内部 | — | ブラウザの project view が読み込み済みになったことを登録する。 |
| `GetProjectExecutionStatus` | 対応 | `project.execution.status` | プロジェクトの実行方針と操作の状態を取得する。 |
| `CreateWindow` | GUI 内部 | — | GUI に画面を開く。エージェントの作業は `scheduler.launch_now` などから始まる。 |
| `FocusWindow` | GUI 内部 | — | GUI ワークスペースで選択中のウィンドウを変更する。 |
| `CycleFocus` | GUI 内部 | — | GUI の並び順で次または前のウィンドウへフォーカスを移す。 前の画面のもので、今の画面は送らない。 |
| `ActivateWindowTab` | GUI 内部 | — | GUI ウィンドウの表示タブと最近の選択を更新する。 前の画面のもので、今の画面は送らない。 |
| `PlaceAgentWindowInKanban` | 対応 | `pane.layout.place` | 対象ペインを同じプロジェクトの Kanban ボードの指定レーンに配置する。 |
| `MoveAgentKanbanCard` | 一部対応 | `pane.layout.place` | レーンと並び順を変更できる。折りたたみ状態は GUI の表示が持つ。 |
| `UndockAgentWindow` | GUI 内部 | — | Kanban や Issue 内の表示から独立した GUI ウィンドウへ戻す。 |
| `DockAgentWindowToIssue` | GUI 内部 | — | Issue の一覧行へペインの表示を戻す。 |
| `SetAgentKanbanCardCollapsed` | GUI 内部 | — | Kanban カードの表示上の折りたたみ状態を更新する。 |
| `UpdateTerminalGrid` | GUI 内部 | — | ブラウザが測った端末の行・列数を PTY に反映する。 |
| `UseTerminalHere` | GUI 内部 | — | スマホの大きさになっていた端末を、このパソコンで使い始めたことを伝える。 |
| `ListWindows` | 一部対応 | `pane.list`, `pane.restart.candidates` | ペインを列挙できる。GUI は project view のウィンドウ全体を返す。`pane.restart.candidates` は、開き直せるエージェントだけを返す。 |
| `ListFleetPanes` | 一部対応 | `fleet.inventory` | 認証済み agent transport から生存ペインを取得する。envelope は他の fleet 情報も併せて返す。 |
| `PaneName` | 対応 | `pane.name` | 認証済みのペインに割り当てられた名前を取得する。 |
| `CloseWindow` | 一部対応 | `pane.close` | ペインの停止と削除に対応する。envelope は認証された呼び出し元の対象に限定される。 |
| `CloseFleetPane` | 対応 | `fleet.disposition` | fleet の正確なペインと session を指定して閉じる。 |
| `RecoverRestoredWindow` | 対応 | `pane.recover` | 復元された対象を特定し、agent transport 上で復旧操作を行う。 |
| `StopWindow` | 人だけ | — | GUI にウィンドウと出力を残したまま実行だけ停止する。保存していない作業を失うことがあるので人が行う。PM は、保存を待つ停止を `scheduler.stop` で頼める。 |
| `AddFollowUpTask` | 一部対応 | `issue.create` | 終わったタスクに書いた文から、同じテーマの下に続きの Issue を作り、順番の最後に入れる。`issue.create` は題名と本文を別に渡し、テーマは `theme_check` で決める。順番に入れるのは `scheduler.queue.push` である。 |
| `StopTask` | 一部対応 | `scheduler.stop` | タスクの担当を、保存を待って、または今すぐ止める。`scheduler.stop` は `wait_for_save` と理由で同じ停止を頼める。保存を待つ停止は `scheduler.switch.cancel` で取り消せる。順番の先頭へ戻すことと、手で始めた担当を止めることは GUI の経路だけである。 |
| `RestartWindow` | 対応 | `pane.restart` | 現在のウィンドウと出力履歴を保って保存済みペインを再開する。止まったか失敗したエージェントだけを、利用者の承認の後に開く。対象は `pane.restart.candidates` で読む。 |
| `TerminalInput` | 一部対応 | `pane.send` | 自分のペインに一行を送信できる。GUI の対話的な端末入力はキー入力や改行をそのまま扱う。 |
| `LoadPmConversation` | 読み取り | — | 正規 PM ペインに結び付く会話の履歴を表示用に読む。 |
| `LoadHomeConversation` | 読み取り | — | ホームの会話に出す、開いている各プロジェクトの判断キューを読む。プロジェクトを指定すると、そのプロジェクトだけを読む。 |
| `LoadTaskTokens` | 読み取り | — | 1つのタスクで使ったトークンの合計を、タスクの会話へ返す。 |
| `LoadDecisionCounts` | 読み取り | — | プロジェクト画面のヘッダーとステータスバーに出す、開いている各プロジェクトの判断キューの待ち件数を読む。 |
| `HomePmSend` | 人だけ | — | ホームの入力欄から、利用者の言葉を PM へ送る。届いた文は利用者の発言として記録され、許可や指示の根拠になる。PM が利用者の代わりに話せないように、操作は持たない。PM から担当への伝言は `pm.message.send` を使う。 |
| `GetFirstRunSetup` | 読み取り | — | 初回セットアップに出す、登録済みのツール、台帳のエージェント、PM の指名、セットアップの要否を読む。`refresh` は導入済みツールを検出し直す。 |
| `SaveFirstRunSetup` | 人だけ | — | この端末の PM の指名（台帳のエージェント、または新しいエージェントの名前）を保存する。初回セットアップの画面からの操作に限る（Issue #7731）。 |
| `GetSetupChecks` | 読み取り | — | 初回セットアップに出す、AI ツール、GitHub、Git がそろっているかを確かめる。 |
| `SaveGitIdentity` | 人だけ | — | Git の記録に使う名前とメールを、この端末の設定に保存する。初回セットアップの画面からの操作に限る。 |
| `StartGithubSignIn` | 人だけ | — | 操作元のブラウザ専用のターミナルで、GitHub へのサインインか、足りない権限の追加を始める。 |
| `StartToolSignIn` | 人だけ | — | 操作元のブラウザ専用のターミナルで、AI ツールそのもののサインインを始める。初回セットアップの画面からの操作に限る。 |
| `StartFirstRunSetup` | 人だけ | — | 新しい端末の PM と担当をまとめて作り、始める。初回セットアップの画面からの操作に限る。 |
| `PutUnderGit` | 人だけ | — | Git に入っていないフォルダーを Git に入れ、選んだ時は本人の GitHub に非公開のリポジトリを作って送る。何をどこへ置くかは、開く前の画面で本人が選ぶ。 |
| `InspectProject` | 読み取り | — | プロジェクトを開く前に、書き込みの権限、ブランチ、必須の検査、課題、指示の文書、フォルダーの形を読む。何も変えない。 |
| `GithubApps` | 人だけ | — | gwt の GitHub App の状態を読み、用意、鍵の追加、片付け、プロジェクトごとの身元の切り替えを進める。GitHub での登録・インストール・鍵の作成・削除の確認は利用者が押す（github-identity-separation FR-028〜FR-050）。 |
| `LoadPmOverview` | 読み取り | — | 設定の「PM」に出す、全部のPMの様子の読み取り。PMは `pm.projects` などの自分の読み取りを使う |
| `LoadPmReports` | 一部対応 | `pm.report.list` | 永続化された PM レポートを取得できる。GUI の応答は PM の状態・テーマ・判断待ちと表示 revision を返し、レポートの一覧は載せない。 |
| `LoadPmRequestTask` | 対応 | `pm.request_tasks.read` | PM への依頼タスクとその詳細を取得する。 |
| `ReopenPmRequestTask` | 一部対応 | `pm.request_tasks.apply` | 再開するドメイン操作を共有する。GUI は操作者として、envelope は正規 PM として処理する。 |
| `CancelPmRequestTask` | 一部対応 | `pm.request_tasks.apply` | 取消のドメイン操作を共有する。GUI は操作者として、envelope は正規 PM として処理する。 |
| `UpdatePmRequestTask` | 一部対応 | `pm.request_tasks.apply` | 項目更新のドメイン操作を共有する。GUI は操作者として、envelope は正規 PM として処理する。 |
| `CompletePmRequestTask` | 一部対応 | `pm.request_tasks.apply` | 完了のドメイン操作を共有する。GUI は操作者として、envelope は正規 PM として処理する。 |
| `HomeMessageMove` | 人だけ | — | 利用者が、全体の PM へ送った発言の渡し先を直す。利用者の選択なので、PM の操作（`pm.forward`）とは分ける。 |
| `HomeMessageCancel` | 人だけ | — | 利用者が、全体の PM へ送った発言を取り消す。元の発言は記録に残る。 |
| `LoadToday` | 読み取り | — | 開いている全プロジェクトの、今日終わったタスクと今日取り込んだPRの件数を、プロジェクトの一覧へ返す。 |
| `FindProjectFolders` | 読み取り | — | プロジェクトを開く画面のために、置き場所と今のプロジェクトの隣にある、Git のフォルダーの名前と日付を読む。何も変えない。 |
| `LookAtProjectsFolder` | 読み取り | — | プロジェクトを置く場所として書いたフォルダーが使えるか、困ることが無いかを、保存する前に見る。何も作らない。 |
| `HomeAnswerDecision` | 対応 | `decision.answer` | ホームからプロジェクトを指定して、そのプロジェクトの判断キューの判断へ回答する。PM が動いていなくても記録され、gwtd が待機セッションへ配送する。 |
| `HomeDeferDecision` | 対応 | `decision.defer` | ホームから、判断を判断待ちのままキューの末尾へ回す。件数は変わらない。 |
| `ReopenDecision` | 人だけ | — | プロジェクトの画面から同じことをする。 |
| `HomeReopenDecision` | 人だけ | — | 自分の答えを取り消すか、PM が取り下げた問いを自分で決め直す。問いは同じ番号のまま判断待ちに戻り、待っていたセッションへ知らせる。 |
| `AnswerDecision` | 対応 | `decision.answer` | 判断キューの判断へ回答する。GUI は操作者として、envelope は正規 PM または利用者の直接呼び出しとして記録し、どちらも gwtd が待機セッションへ配送する。 |
| `DeferDecision` | 対応 | `decision.defer` | 判断を判断待ちのままキューの末尾へ回す。件数は変わらない。 |
| `PaneSendInput` | 対応 | `pane.send` | agent transport で呼び出し元自身のペインに入力を送る。 |
| `AnswerAgentQuestion` | 人だけ | — | 担当が自分の道具で出した質問に、会話の画面で人が選んだ答えを渡す。担当は利用者の答えとして受け取るので、PM は代わりに選ばない。 |
| `PmPaneSendInput` | 対応 | `pm.message.send` | PM 権限を確認して同じプロジェクトの対象ペインへ送信する。 |
| `AgentSchedulerScanNow` | GUI 内部 | — | agent transport 専用の即時スキャン要求。envelope の再キュー等が内部の通知経路として使う場合がある。 |
| `PasteImage` | GUI 内部 | — | 旧クライアントによる直接ペーストを拒否し、アップロード経由へ誘導する。 |
| `PasteImageUploaded` | GUI 内部 | — | ブラウザからアップロードした画像をペインへ渡す。接続に紐づくアップロードを照合する。 |
| `AttachmentUploadFailed` | GUI 内部 | — | ブラウザの添付アップロード失敗を操作 ID に対応づける。 |
| `AttachFiles` | GUI 内部 | — | ブラウザから受け取った添付をペインへ渡す。接続に紐づく添付を照合する。 |
| `LoadBranches` | 読み取り | — | プロジェクト表示用のブランチ一覧を取得する。 前の画面のもので、今の画面は送らない。 |
| `Repository` | 人だけ | — | ブランチの画面。ブランチ、worktree、ファイルを読み、片付けで残るものを調べる。変えるのは、完了したタスクの worktree を自動で消すかどうかのこのプロジェクトの選択だけで、消えるものを利用者が画面で確かめて選ぶ。 |
| `RequestRemoteStartWorkBranches` | 読み取り | — | Start Work の対象として選択可能なリモートブランチを取得する。 |
| `LoadBoard` | 対応 | `board.show` | 現在のプロジェクトの Board を取得する。 前の画面のもので、今の画面は送らない。 |
| `LoadBoardHistory` | 一部対応 | `board.show` | Board 履歴を読める。GUI は表示済みエントリーを起点としたページングを行う。 前の画面のもので、今の画面は送らない。 |
| `LoadProfile` | 一部対応 | `settings.environment_set.list` | GUI が選択しているプロファイルの設定と環境変数ビューを取得する。operation は組の名前だけを返し、変数は返さない。 |
| `LoadLogs` | 一部対応 | `errors.list` | エラー台帳を読める。GUI のログ画面は、開いているほかのプロジェクトの選択と、他のログ種別も扱う。 |
| `LoadCommandOutput` | 読み取り | — | ログの画面の「Commands」に出す、gwt 自身が動かしたコマンドの出力のうち、まだ受け取っていない行を読む。鍵や個人の値は取り除いて返す。 |
| `ExportLogs` | 読み取り | — | ログの画面が出している記録を、鍵や個人の値を取り除いた 1 つの文にして返す。保存は、ブラウザで利用者が押した時だけ行う。 |
| `CheckKnowledgeRevision` | 読み取り | — | Knowledge の一覧を再読込すべきか判定する revision を読む。 |
| `LoadKnowledgeBridge` | 一部対応 | `issue.view`, `issue.spec.read` | Issue または SPEC の本文を取得できる。GUI は選択状態と一覧の再取得を管理する。 |
| `ReportKnowledgeError` | GUI 内部 | — | GUI の Knowledge 処理エラーを操作段階とともにエラー台帳へ記録する。 |
| `SearchKnowledgeBridge` | 一部対応 | `search` | 検索を実行できる。GUI は Knowledge の選択コンテキストを保持する。 |
| `SearchProjectIndex` | 対応 | `search` | プロジェクトインデックスを指定スコープで検索する。 |
| `RequestWorkAdvisory` | 読み取り | — | Start Work で重複作業を調べるための候補を取得する。 |
| `SelectKnowledgeBridgeEntry` | GUI 内部 | — | Knowledge ウィンドウ内の選択とプレビューを更新する。 |
| `EditIssue` | 対応 | `issue.edit`, `issue.comment`, `issue.close` | 選択中の課題の題名を変える、コメントを足す、閉じる。課題詳細を更新する。 |
| `EditIssueSubtask` | 一部対応 | `issue.edit` | 課題本文の子課題を追加・削除し、選択中の課題詳細を更新する。エンベロープでは本文を編集できる。 |
| `RunBranchCleanup` | 一部対応 | `branch.prune_merged` | マージ済みブランチの削除に対応する。PM が消す時は、ブランチを全部載せたカードの承認が要る。GUI は候補選択、作業ツリーの削除オプションと進捗も扱う。 |
| `RunWorkspaceCleanup` | 一部対応 | `worktree.remove_merged` | ブランチに紐づく作業ツリーの除去を、利用中のセッションと削除オプションを確認して実行する。`worktree.remove_merged` は `branches` で名指しでき、取り込み済みで、誰も使っておらず、消して困るものが無いときだけ消す。PM が消す時は、フォルダーとブランチを全部載せたカードの承認が要る。リモートのブランチの削除と、フォルダーの強制削除は GUI だけで行う。 |
| `SyncBranchCleanup` | GUI 内部 | — | 再接続したブラウザへ実行中のクリーンアップの履歴を再配信する。 |
| `ClearBranchCleanupStatus` | GUI 内部 | — | 確認済みクリーンアップの GUI 進捗履歴を破棄する。 |
| `RebuildIndexCell` | 対応 | `index.rebuild` | インデックスの対象スコープを指定して再構築する。 |
| `RefreshIndexStatus` | 対応 | `index.status` | 現在のインデックスの健全性と進捗を確認する。 |
| `PostBoardEntry` | 対応 | `board.post` | 認証された投稿者と指定した宛先の権限で Board に投稿する。 前の画面のもので、今の画面は送らない。 |
| `RetryBoardSharing` | 対応 | `board.sync` | `allow_public`（公開に変わったリポジトリへ送ってよいという答え）は、人だけの操作なので画面にだけ置く。`retry: true` と同じく、送れなかった投稿を戻して GitHub Discussions との同期をすぐに試す。 |
| `OpenBoardOriginAgent` | GUI 内部 | — | Board 投稿の送信元ペインを GUI で開く。 前の画面のもので、今の画面は送らない。 |
| `SelectProfile` | GUI 内部 | — | プロファイル編集ウィンドウ内で表示対象を変更する。 |
| `CreateProfile` | 対応 | `settings.environment_set.create` | ホストに永続化される環境変数プロファイルを新規作成する。空の組を作る。 |
| `SetActiveProfile` | 対応 | `settings.environment_set.default.set` | 将来の起動で評価されるホストのアクティブプロファイルを切り替える。鍵が替わるので、利用者の承認の後に動く。 |
| `SaveProfile` | 人だけ | — | ホストの環境変数プロファイルの名前、説明と設定を更新する。変数の値には鍵が入るので、値は PM を通さず、設定から人が入れる。 |
| `DeleteProfile` | 対応 | `settings.environment_set.delete` | ホストの環境変数プロファイルを削除する。利用者の承認の後に動く。 |
| `OpenIssueLaunchWizard` | GUI 内部 | — | 指定 Issue を起点に起動ウィザードの入力状態を初期化する。 |
| `OpenStartWorkInAgentKanban` | GUI 内部 | — | Kanban のボードとレーンを起点に Start Work を開く。 前の画面のもので、今の画面は送らない。 |
| `OpenAgentKanbanLaunchWizard` | GUI 内部 | — | 起動ウィザードに作成先の Kanban レーンを設定する。 |
| `ResumeWorkspace` | 一部対応 | `execution.continue` | Work を指定して Execution を継続できる。GUI は表示上の再開元や再開履歴からも対象を選べる。 |
| `ListResumableAgents` | 読み取り | — | ワークスペースの再開候補と過去の会話を列挙する。 前の画面のもので、今の画面は送らない。 |
| `ResumeWorkspaceAgent` | 一部対応 | `execution.continue` | Work の Execution 継続に対応する。個別の Session と会話の指定は GUI の再開経路で扱う。 |
| `LoadSessionHistory` | 読み取り | — | 終わった担当の記録、会話、最後の端末の出力を表示用に読む。 |
| `LoadSessionWork` | 読み取り | — | セッションの会話で、1 行に畳んだ作業の中身を表示用に読む。 |
| `LoadTaskNotes` | 一部対応 | `board.show` | タスクの会話に並べる記録と、答えを待つ問いを表示用に読む。問いは `decision.list` でも読める。 |
| `ReplyToTaskNote` | 一部対応 | `board.post` | 記録のスレッドに返事を残す点が対応する。利用者の言葉として残し、そのスレッドに書いた担当へ知らせるのは画面の経路だけである。 |
| `LoadStartByHand` | 読み取り | — | 「手で始める」で選べるツール、ブランチ、動かす場所を読む。 |
| `StartByHand` | 人だけ | — | 「手で始める」の1枚に書いた内容で、担当か端末を始める。タスクの「Launch now」もこれで始める。PM はタスクを順番に入れて始める。 |
| `LoadStartNote` | 読み取り | — | まだ始まっていないタスクに、利用者が残した一言を読む。 |
| `SaveStartNote` | 人だけ | — | 始まる時に担当へ渡す一言を、この端末に残す。空にすると取り消す。GitHub には書かない。 |
| `LoadMergedChecks` | 読み取り | — | 取り込んだ後に確かめる物を、タスクごとに、確かめる人と一緒に読む。 |
| `ReportMergedCheck` | 人だけ | — | 利用者が自分で確かめた結果を、利用者の言葉として PM に送る。認定は、PM が `issue.settle` で行う。 |
| `StageSessionFiles` | GUI 内部 | — | 会話に添えるファイルを、担当の作業フォルダーに置く。担当へ送るのは、続く `PaneSendInput` か `ContinueSession` である。 |
| `ContinueSession` | 一部対応 | `execution.continue` | 課題につながる担当は Execution の継続に対応する。書いた文を最初の入力として渡すのは GUI の経路だけである。 |
| `ContinueWork` | 対応 | `execution.continue` | Work ID で作業中の Execution を開始または復旧する。 |
| `ResumeBranchLatestAgent` | 一部対応 | `execution.continue` | Work の Execution 継続に対応する。GUI はブランチから最新の Session を選ぶ。 前の画面のもので、今の画面は送らない。 |
| `OpenLaunchWizard` | GUI 内部 | — | 選択中の GUI ウィンドウに起動ウィザードを開く。 |
| `OpenActiveWorkLaunchWizard` | GUI 内部 | — | 現在の Work を再利用するウィザードの起動入力を初期化する。 前の画面のもので、今の画面は送らない。 |
| `LaunchWizardAction` | 一部対応 | `scheduler.launch_now` | Issue の起動に対応する。画面遷移と下書きは GUI のウィザードが持つ。 |
| `SetSchedulerEnabled` | 対応 | `scheduler.config.set` | Issues モニターの有効状態を切り替える。GUI は起動設定が不足している場合にウィザードを開く。 |
| `SetProjectAutonomy` | 一部対応 | `scheduler.config.set`, `pm.pause`, `pm.resume` | プロジェクトの停止・開始（Issue #7728）。GUI は Issues の割り当てと PM 巡回を 1 操作で切り替える。CLI は `scheduler.config.set` の `enabled` と `pm.pause` / `pm.resume` を組み合わせる。最初の開始で自動実行モードもオンにする知らせは GUI だけが出し、CLI の開始はモードを変えない。 |
| `SetSchedulerAutonomousMode` | 対応 | `scheduler.config.set` | プロジェクトの自動実行モードを切り替える。 |
| `GetUpdateSettings` | 対応 | `update.settings.status` | 更新の適用設定と現在の状態を取得する。 |
| `GetHookDoctor` | 対応 | `hook.doctor` | プロジェクトの hook を診断し、明示された場合に修復する。 |
| `UpdateUserHooks` | 一部対応 | `hook.doctor` | 登録済みフックの監査結果は同じ診断で読める。スクリプトの登録と削除は、利用者が画面で明示した操作に限る。 |
| `SetAutoApplyUpdates` | 対応 | `update.settings.set` | アプリ全体の自動更新適用を変更する。envelope は既存の承認契約を使う。 |
| `SetUpdateHours` | 対応 | `update.hours.set` | 自動の更新をいつ行うか（いつでも、夜の23時から6時だけ）を変更する。利用者の確認が要る。 |
| `BugReport` | 一部対応 | `feedback.create`, `feedback.status`, `feedback.retry` | 不具合の報告を書く、公開される中身を見る、送る、送った後の状態を見る。GUI は利用者が全文を見てから送る。 |
| `GetSchedulerProfiles` | 対応 | `scheduler.profiles` | 保存済みの Issues 起動プロファイルを取得する。 |
| `SchedulerProfilesSet` | 対応 | `scheduler.profiles.set` | Issues が使う起動プロファイル群を更新する。 |
| `LoadFinishedWork` | 読み取り | — | 「Tasks」の画面に出す、終わったタスクと、種類と Level ごとの結果を読む（Issue #7007）。 |
| `LoadThemes` | 読み取り | — | テーマ画面に出す、プロジェクトのテーマ（sub-issue を持つ Issue）と今日の完了数を読む（Issue #7643）。 |
| `LoadLandedMetric` | 対応 | `metrics.landed` | 画面には出さず、PM が `gwtd` から読む。当日にプロジェクトの実装先ブランチへマージされた PR 数を、既存の観測データから返す。 |
| `DeleteTheme` | 対応 | `pm.theme.delete` | テーマの GitHub Issue を not planned で閉じる（Issue #7643）。利用者の確認が要る。 |
| `ChangeTheme` | 対応 | `pm.theme.describe`, `pm.theme.stop`, `pm.theme.restart` | テーマの目的と終わりの条件を直す、止める、再開する、終わったテーマを「まだ終わっていない」に戻す（specs/gui/theme-management.md FR-019〜FR-024）。 |
| `LoadContainers` | 対応 | `container.list` | プロジェクトの作業の場所にあるコンテナ（Compose の service）の様子と、中で動いている担当を読む。 |
| `ChangeContainer` | 対応 | `container.change` | コンテナを始める、止める、起動し直す、作り直す。画面は、担当が止まる時と作り直す時に確かめる。PMからは、どれも利用者の確認が要る。 |
| `LoadSpecs` | 一部対応 | `issue.spec.list`, `issue.spec.read` | 仕様の画面に出す、プロジェクトの仕様ファイルの一覧と、選んだ1件の本文を読む。エンベロープは Issue の側の仕様を読む。 |
| `ProjectMemory` | 人だけ | — | 設定のプロジェクトの記憶に、覚えたことの一覧を読み、1件ずつ直す、忘れさせる、元に戻す。残すことを決めるのは人なので、直しと忘れるは人の画面操作に限る。担当は `memory.add` で足し、`search` で読む。 |
| `GetExecutionEnvironments` | 一部対応 | `project.container_use.read` | 実行環境の定義、アカウント、開いているプロジェクトの優先度リストを取得する。operation は、このプロジェクトのアカウントごとのコンテナの設定と、選べる service の名前だけを返す。 |
| `AddPoolAccount` | 人だけ | — | 追加アカウントを登録してブラウザ専用のサインインターミナルを開く（Issue #7842）。 |
| `SignInPoolAccount` | 人だけ | — | 既存アカウントのサインインターミナルを開く（Issue #7842）。 |
| `SaveApiKeyAccount` | 人だけ | — | Anthropic か OpenAI の API キーを確かめ、OS のキーチェーンに保存してアカウントを足す。使った分の支払いに本人が同意する操作なので、人の画面操作に限る。入力値は操作ログから除外する。 |
| `SaveCopilotAccount` | 人だけ | — | 認証主体を確認して Copilot の PAT を macOS Keychain に保存する。入力値は操作ログから除外する（Issue #7842）。 |
| `ModelServer` | 人だけ | — | 手元のモデルの接続先と、ほかの会社の API キーを確かめ、足し、モデルとキーを選び、外す。作業の送り先を決める操作なので、人の画面操作に限る。キーは OS のキーチェーンに保存し、操作ログから除外する。 |
| `MovePoolAccount` | 人だけ | — | 同じプロバイダー内でアカウントの優先順を変更する（Issue #7842）。 |
| `UsePoolAccount` | 人だけ | — | サインイン済みのアカウントをプールの先頭に移す（Issue #7842）。 |
| `SetAccountOrder` | 人だけ | — | この端末のアカウントを使う順を、保存した手元のモデルも含めた 1 列で保存する。どの契約を先に使うかが変わるため、人の画面操作に限る。 |
| `SetAccountUsed` | 人だけ | — | この端末のアカウント 1 つを、端末全体で使うかどうかを保存する。ログインは消さない。どの契約を使うかが変わるため、人の画面操作に限る。 |
| `TakeBackBypassAnswer` | 人だけ | — | Claude Code を確認なしで動かすことへの、アカウントごとの答えを取り消す。gwt はホームでもう 1 回聞く。答えた本人だけが取り消せる。 |
| `RenamePoolAccount` | 人だけ | — | この端末の実行環境のうち、ツール自身のサインイン 1 件の名前を変える。人の画面操作に限る。 |
| `DeletePoolAccount` | 人だけ | — | 確認画面を経て追加アカウントをプールから削除する（Issue #7842）。 |
| `ResumeNextPoolAccount` | 人だけ | — | 対象のセッションのターン終了後に別のアカウントで再開する（Issue #7842）。使えなくなったアカウントからの切り替えは gwt が自分でする。どの契約を使うかは利用者が決めるので、早めに替える時は人がアカウントの画面から行う。 |
| `PoolAccountLoginInput` | 人だけ | — | 操作元のブラウザ専用サインインターミナルへ入力する（Issue #7842）。 |
| `ClosePoolAccountLogin` | 人だけ | — | 操作元のブラウザ専用サインインターミナルを閉じる（Issue #7842）。 |
| `GetProjectEnvironmentSet` | 対応 | `project.environment_set.read` | プロジェクト設定に表示する環境変数セットの候補名と割り当てを取得する。 |
| `SetProjectEnvironmentSet` | 対応 | `project.environment_set.set` | 次のエージェント起動に使う環境変数セットの割り当てを保存する（Issue #7651）。利用者の確認が要る。 |
| `SetProjectMark` | 対応 | `project.mark.set` | 左の案内に出すプロジェクトの印を変える。null で自動の印に戻す。利用者の確認が要る。画像は人が画面で選ぶ時だけ付くので、operation は受け取らない。 |
| `GetProjectBaseBranch` | 対応 | `project.base_branch.read` | 作業を始める元のブランチと、選べるブランチを取得する。 |
| `SetProjectBaseBranch` | 対応 | `project.base_branch.set` | 作業を始める元のブランチを変える。null で自動の決め方に戻す。タスクが動いている間は断る。利用者の確認が要る。 |
| `ProjectTrust` | 人だけ | — | プロジェクトのファイルを信頼した答えを読み、または取り消す。取り消すと、gwt がツールの設定に書いた分も消す。答えた本人だけが取り消せる。 |
| `ListProjectPictures` | 読み取り | — | プロジェクトの印に使える画像の候補を、リポジトリの Git の中身から読む。 |
| `AddExecutionEnvironment` | 人だけ | — | アカウントと経由ツールの組をホストに登録する。実行環境の画面からの操作に限る（Issue #7741）。 |
| `UpdateExecutionEnvironment` | 人だけ | — | 実行環境の名前と実行時指定を変更する。実行環境の画面からの操作に限る（Issue #7741）。 |
| `DeleteExecutionEnvironment` | 人だけ | — | 実行環境を削除し、各プロジェクトのリストから外す。確認画面を経る操作に限る（Issue #7741）。 |
| `SetProjectEnvironmentDocker` | 対応 | `project.container_use.set` | 次に始まる担当を、プロジェクトのどのコンテナの中で動かすかを、使うアカウントごとに保存する。今の状態は `project.container_use.read`。利用者の確認が要る。 |
| `SetProjectAccounts` | 人だけ | — | このプロジェクトで使うアカウントを、「全体と同じ」か、選んだものだけかで保存する。アカウント自体は消さない。人の画面操作に限る。 |
| `SetProjectRunsOn` | 人だけ | — | このプロジェクトのタスクを、このパソコンで動かすか、Docker の設定で動かすかを保存する。前に保存した値は消さない。人の画面操作に限る。 |
| `SetPmExecutionEnvironments` | 人だけ | — | この端末の PM 専用の実行環境リストを優先度順で保存する。空のリストは保存側で拒否する。アプリ設定からの操作に限る（Issue #7732）。 |
| `SetAgentExecutionEnvironments` | 人だけ | — | エージェント設定から実行環境の優先度を保存する。空のリストはプロジェクト順を使う（Issue #7846）。 |
| `SetSchedulerMaxActiveAgents` | 一部対応 | `scheduler.config.set`, `settings.machine.set` | 端末で同時に動かす数を変更する。PM は `scheduler.config.set` で減らせる。増やす時は、利用者の確認が要る `settings.machine.set` で頼む。担当は変えられない。 |
| `GetRepositoryLabels` | 対応 | `repository.labels` | Issues の設定候補としてリポジトリのラベルを取得する。 |
| `SetSchedulerDeliveryLimits` | 人だけ | — | PR の取り込みを待つ時間と、自動で直す回数の上限を保存する。増やすと担当がその分だけ長く働くので、人の画面操作に限る。今の値は `scheduler.status` で読める。 |
| `ReorderSchedulerIssues` | 対応 | `scheduler.priority.set` | Issues の優先順を一括で更新する。 |
| `SchedulerQueuePush` | 対応 | `scheduler.queue.push` | 明示した Issue をキューに登録する。 |
| `SchedulerQueueAdopt` | 対応 | `scheduler.queue.adopt` | 前の名前のパソコンの順番に残った Issue を、このパソコンの順番へ移す。 |
| `SchedulerQueueRemove` | 対応 | `scheduler.queue.remove` | 指定 Issue をキューから除外する。 |
| `SchedulerQueueMove` | 対応 | `scheduler.queue.move` | 指定 Issue をキュー内で移動する。 |
| `OpenScheduler` | GUI 内部 | — | Issues 画面へのクライアント側の遷移を記録する。 |
| `ListScheduler` | 対応 | `scheduler.status` | Issues の実行状態を取得する。 |
| `AddTask` | 対応 | `issue.create`, `pm.theme.link`, `scheduler.queue.push` | タスクを、内容とテーマを付けて足し、望めば待ち行列に入れる（specs/gui/theme-management.md FR-025）。 |
| `SchedulerRequeue` | 対応 | `scheduler.requeue` | 失敗済みで稼働中の実行がない Issue をキューへ戻す。 |
| `SchedulerConfigureIssue` | GUI 内部 | — | 個別 Issue の起動設定ウィザードを開く。 |
| `SchedulerConfigureProfile` | GUI 内部 | — | Issues の起動プロファイル編集ウィザードを開く。 前の画面のもので、今の画面は送らない。 |
| `CheckForUpdates` | GUI 内部 | — | ヘッダーから明示的な更新確認を開始し、ホストの検出結果を表示へ反映する。 |
| `ApplyUpdate` | GUI 内部 | — | 旧クライアント向けの更新再起動経路。 |
| `ApplyUpdateStart` | 対応 | `update.download` | 更新のダウンロードと準備を行う。envelope は版を名指しする。利用者の確認が要る。 |
| `CancelUpdateDownload` | 対応 | `update.download.cancel` | ダウンロードを取り消し、準備済みのペイロードを破棄する。 |
| `ApplyUpdateLater` | 一部対応 | `release.update.defer` | 更新を延期できる。GUI はダウンロード済みアセットの保留マニフェストも確認する。 |
| `ApplyUpdateRestartNow` | 人だけ | — | 準備済みバイナリ適用とホストの再起動は GUI の再起動確認後に実施する。 |
| `GetUpdateRestartImpact` | 対応 | `update.restart_impact` | 再起動で影響を受けるホストの稼働状況を取得する。 |
| `ApplyUpdateWhenIdle` | 対応 | `update.apply_when_idle` | 稼働中のエージェントが終わった後に適用する。envelope は準備済みの版を名指しする。利用者の確認が要る。 |
| `CancelUpdateAutoApply` | 対応 | `update.auto_apply.cancel` | 適用猶予と drain を解除する。本体の自動適用設定は変えない。 |
| `OpenUpdateLog` | GUI 内部 | — | 更新ログを OS 既定のアプリで開く。 |
| `OpenServerUrl` | GUI 内部 | — | 稼働中サーバーの URL を OS 既定のブラウザで開く。 |
| `ListCustomAgents` | 一部対応 | `agent.custom.list` | ID と表示名だけを返す。GUI はコマンドと環境変数も編集のために読む。 |
| `ListSupportedAgents` | 対応 | `agent.tool.list` | 組み込みエージェントと検出状態を取得する。 |
| `MaintainSupportedAgent` | 対応 | `agent.tool.maintain` | ホストの AI ツールを導入・更新する。利用者の確認が要る。 |
| `ListAgentVersions` | 読み取り | — | ツールの選べる版の一覧を読む。 |
| `KeepAgentVersion` | 人だけ | — | gwt が始めるエージェントで使うツールの版を固定する、固定をやめる。どの版に戻すかは不具合に当たった人が画面で選ぶ。 |
| `UseOfficialAgent` | 人だけ | — | 作っている会社の入れ方のツールだけを残す（公式の方を入れ、動くと確かめてから、別の入れ方の物を外す）。本人が入れた物を外すので、本人が画面で押した時だけ行う。 |
| `SetAgentAutoUpdate` | 対応 | `agent.tool.auto_update.set` | AI ツールの自動更新設定を、全部のツールか 1 つのツール（`agent_id`）について切り替える。利用者の確認が要る。 |
| `ListCustomAgentPresets` | 読み取り | — | カスタムエージェントを作るためのプリセットを列挙する。 前の画面のもので、今の画面は送らない。 |
| `AddCustomAgentFromPreset` | 人だけ | — | バックエンド設定を伴うホストのカスタムエージェントを作成する。 前の画面のもので、今の画面は送らない。 |
| `UpdateCustomAgent` | 人だけ | — | ホストのカスタムエージェント定義とバックエンド設定を更新する。 |
| `DeleteCustomAgent` | 対応 | `agent.custom.delete` | カスタムエージェント定義を削除する。利用者の確認が要る。 |
| `TestBackendConnection` | 人だけ | — | GUI に入力された認証情報で外部バックエンドへ接続する。 |
| `ListAgentBackends` | 一部対応 | `agent.backend.list` | ID、表示名、モデルだけを返す。GUI は接続先も編集のために読む。 |
| `AddAgentBackend` | 人だけ | — | 組み込みエージェント向けの外部バックエンド設定をホストに追加する。 |
| `UpdateAgentBackend` | 人だけ | — | 組み込みエージェント向けの外部バックエンド設定をホストで編集する。 |
| `DeleteAgentBackend` | 対応 | `agent.backend.delete` | 外部バックエンド設定を削除する。利用者の確認が要る。 |
| `TestAgentBackendConnection` | 人だけ | — | 選択されたエージェントと認証情報を使い、外部バックエンドへ接続する。 |
| `StartMigration` | 人だけ | — | 対象タブを確認し、ディスク上のプロジェクト配置を移行する。途中で止まった移行を元に戻すこと、そのままにすることも同じ（`recover`）。 |
| `SkipMigration` | GUI 内部 | — | 現在のタブを従来のレイアウトで開く。 |
| `QuitMigration` | GUI 内部 | — | 移行ダイアログの判断からネイティブのアプリ終了経路へ進む。 |
| `GetSystemSettings` | 対応 | `settings.system.read` | ホストの設定画面に表示する現在値を取得する。 |
| `GetNotificationSettings` | 対応 | `settings.notifications.read` | 通知の種類、音、静かな時間の現在値を取得する。 |
| `GetBoardAuthStatus` | 対応 | `settings.board_auth.read` | Board 用の OAuth 認証状態と接続設定を表示する。 |
| `BoardProviderSignIn` | 人だけ | — | OS ブラウザで利用者の OAuth 同意を取り、ホストへ認証を戻す。 |
| `BoardProviderSignOut` | 人だけ | — | ホストのセキュアストアに保存された Board プロバイダー認証を消去する。 |
| `UpdateBoardProviderConfig` | 人だけ | — | ホスト設定とセキュアストアを使い、Board プロバイダーの接続設定を更新する。 |
| `UpdateBoardDiscussions` | 人だけ | — | 設定の「Notifications & messages」で、Board の正本を GitHub Discussions に置くか、そのカテゴリーを変更する。このパソコンの全プロジェクトに効く。公開リポジトリでは投稿が公開されるので、入れる前に画面で確かめる。 |
| `UpdateBoardOauthPort` | 人だけ | — | 次回起動時にバインドするホストの OAuth コールバックポートを変更する。 |
| `GetProjectBoardConfig` | 対応 | `board.config.show` | プロジェクト個別設定と有効な Board のルーティング、GitHub Discussions で共有しているかと送れない理由を確認する。 |
| `UpdateProjectBoardConfig` | 人だけ | — | プロジェクト個別に保存した Board の置き場を変更する。 |
| `UpdateSystemSettings` | 一部対応 | `settings.system.set`, `settings.agent_resource.set`, `settings.board_provider.set` | 言語は `settings.system.set`。資源の上限と Board の書き込み先は利用者の確認が要る。Codex の hook の信頼設定は画面だけで変える。 |
| `UpdateNotificationSettings` | 対応 | `settings.notifications.set` | このパソコンの通知の種類、音、静かな時間を変更する。利用者の確認が要る。 |
| `GetMachineSettings` | 対応 | `settings.machine.read` | 端末で使うシェル、設定の保存先、常時計測の現在値を取得する。 |
| `Team` | 人だけ | — | プロジェクトの設定の「Team」。ほかの人の作業、受け渡し、相談を読み、進み具合を見せるかと、PM どうしの相談を相手ごとに認めるか、止めるかを変える。読むのは `pm.team_work` と `pm.team_question` でもできる（specs/core/team-work-on-github.md）。 |
| `OwnMachines` | 人だけ | — | 設定の「System」の「My computers」。自分のマシンどうしの共有の置き場を決め、止め、今すぐ共有する。ほかのマシンの中身は `pm.request_tasks.read` でも読める（specs/core/request-task-sharing.md）。 |
| `DeveloperMode` | 人だけ | — | 詳しい診断の記録（Developer Mode）の入り切り、時間を限った採取、次の起動の採取の予約、採取した中身の表示。コマンドの操作は持たない（specs/core/developer-mode.md）。 |
| `UpdateMachineSettings` | 一部対応 | `settings.machine.set` | 端末で使うシェル、新しいプロジェクトの置き場所、gwt を開いた時の画面、常時計測の入り切り、保持期間、同時に動かす数、混んでいる時に減らすか、速さを変更する。利用者の確認が要る。追加の支払いになる速さの許可、終わったタスクのフォルダーの扱い、1 日のトークンの知らせは、人だけが変える。 |
| `GetAutostartStatus` | 対応 | `settings.autostart.read` | OS のユーザー別自動起動登録の状態を取得する。 |
| `UpdateAutostart` | 対応 | `settings.autostart.set` | OS のユーザー別自動起動登録を追加・削除する。利用者の確認が要る。 |
| `SaveUiTrace` | GUI 内部 | — | ブラウザで採取した UI トレースをプロジェクトの診断ファイルに保存する。 |
| `OpenReleaseNotes` | GUI 内部 | — | バンドル済み変更履歴の指定バージョンを GUI ウィンドウに表示する。 |
| `ApplyUpdateToVersion` | 対応 | `update.download` | 指定した版のアセットをダウンロードして準備する。利用者の確認が要る。 |
| `CloseWork` | 対応 | `workspace.close` | 指定 Work の終了を記録する。実行中の Work の終了は拒否される。 |
