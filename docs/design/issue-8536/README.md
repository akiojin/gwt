# Issue #8536 PM／エージェント層の書き直し 段 0 設計

本書は Issue #8536「PM／エージェント層を先に書き直す」の段 0 の成果物である。段 1〜5 の実装は、本書の境界・裁定・移行手順に沿って進める。

- 調査の基準：develop `935f969fbc`（2026-12-11）。行番号はこの時点のもの。
- パスは、断りが無いかぎり `crates/gwt/src/` からの相対で書く。
- 本書は仕様（`specs/`）を書き換えない。仕様の変更が必要な箇所は「3. 仕様どうしの食い違いと裁定」に載せ、仕様 PR で別に直す。

## 1. 位置づけ

### 1.1 この書き直しで直すもの

Issue #8536 が挙げた故障は、どれも「同じ事実を複数の場所が別々に持っている」ことから起きている。

| 故障 | 直接の原因（本書の調査で確認したもの） |
|---|---|
| PM セッションの帰属の取り違え（Issue #8530、Issue #8533） | PM の登録を `pm.json` と `agent-registry.json` の 2 か所が持ち、帰属の判定が 6 通りある（2.1 節） |
| registry のロック競合による起動の失敗（Issue #7550） | 端末全体で 1 本の排他ロックを、全プロジェクトの Monitor の設定の書き込みと、名簿の読み取りが通る（2.2 節） |
| Stop と Restart が効かない（Issue #8530） | プロジェクトの Stop は動いている担当を止めず、担当が残る間は押せる操作が無い。Restart は、状態が合わないと返信なしで終わる（2.3 節） |
| PM の Restart で前回の会話を再開できない（Issue #8518、Issue #8535） | Restart が登録を消してから起動するので、必ず新しい会話になる（2.1 節） |
| Agents 画面の UX（Issue #8506 ほか） | 一覧が 1 回の取得で 7 つのモジュールを読み、PM の状態を画面ごとに別の材料から組み立てる（2.4 節） |

### 1.2 範囲

Issue #8536 の「対象範囲」「対象外」をそのまま引き継ぐ。本書の調査で、範囲の線を次のように具体化した。

- `pm_registry.rs` の本番コード約 5,900 行のうち、PM セッション管理にあたるのは約半分である。残り（配信の受領記録、PM worktree の更新と掃除、PM ループと wake の状態、プロンプトの定数）は対象外の「PM の会話・報告・判断待ち」と Monitor の側に属する。書き直しでは、これらを新しい層へ持ち込まず、今の形のまま別のモジュールへ切り出す。
- Issue 本文の `pm.refresh` は operation ではない。`pm.refresh` は PM worktree 更新のロック名であり、operation は `pm.branch_freshness.refresh` である。どちらも対象外（PM worktree の更新）に属する。

## 2. 今の入口の一覧

### 2.1 PM セッション管理

#### gwtd の operation

カタログは `cli/operation_catalog.rs:670-759`、振り分けは `cli/json_envelope.rs:2251-2498`、実体は `cli/pm.rs:383`。

| operation | 種別 | 今の実装 | 書き直しでの扱い |
|---|---|---|---|
| `pm.status` | 読み取り | `cli/pm.rs:865`。`pm.json` を 2 つのパスから読む（`:867`、`:896`） | 新しい層の読み取り口へ付け替える |
| `pm.pause`・`pm.resume` | 変更 | 同じ処理（`cli/pm.rs:841`）。`pm.json` と、再開時は `pm-loop.json` を書く | 新しい層へ付け替える |
| `pm.stop`（別名 `pm.deregister`） | 変更 | `cli/pm.rs:941`、`:1591`。`pm.json` とセッション記録を書く | 新しい層へ付け替える。別名は段 5 で扱いを決める |
| `pm.auto_start.set` | 変更 | `cli/pm.rs:822` | 新しい層へ付け替える |
| `pm.agent.add` | 変更 | `cli/pm.rs:389`、`:959` | 台帳の書き込み口へ付け替える（2.2 節） |
| `pm.capabilities` | 読み取り | `cli/pm.rs:329` | そのまま |
| `pm.branch_freshness.refresh` | 変更 | `cli/pm.rs:782` | 対象外。そのまま |

`cli/pm.rs` には、セッション管理ではない operation も同居している（`pm.request_tasks.*`、`pm.plan.*`、`pm.peer.send`、`pm.report.*`、`pm.theme.*`、`pm.status.set`、`pm.operation.execute`。`cli/pm.rs:404-822`）。これらは対象外で、今の形で残す。

#### GUI からのイベント

定義は `protocol.rs:606-644`、振り分けは `app_runtime/mod.rs:12727-12768`。

| イベント | バックエンドの処理 | 画面側の送信元 |
|---|---|---|
| `OpenPmAgent` | `ensure_pm_agent_for_tab`（明示）（`app_runtime/mod.rs:12729`） | 送信元は見つかっていない（段 2 の着手時に確認する） |
| `SetPmAutoStart` | `app_runtime/pm.rs:892` | `web/pm-settings-panel.js:386` |
| `SetPmPaused` | `app_runtime/pm.rs:907` | 直接の送信元は無い。`SetProjectAutonomy` を経由する |
| `SetProjectAutonomy` | `app_runtime/mod.rs:14299-14308` | `web/hub-app.js:335`、`web/settings-surface.js:1383` |
| `SetPmLoopInterval` | `app_runtime/pm.rs:928` | `web/pm-settings-panel.js:263` |
| `SetPmLaunchProfile` | `app_runtime/pm.rs:961` | `web/app.js`、`web/agent-activity-model.js` |
| `RestartPmAgent` | `app_runtime/pm.rs:1036` | `web/pm-settings-panel.js:397` |
| `AgentRoster` の `SelectPm` | `app_runtime/workspace_views.rs:5184` → `agent_registry.rs:1567` | `web/app.js:6136` |

バックエンドから画面へは `PmStatus`（`protocol.rs:3203`）と `PmLaunchProfileResult`（`protocol.rs:3192`）を送る。準備の失敗は `IssueMonitorToast` を流用している（`app_runtime/pm.rs:2975`）。

#### 他の層からの呼び出し

| 呼び出し元 | 呼ぶもの |
|---|---|
| 起動時 | 全タブを起動待ちに積み（`app_runtime/startup.rs:988`）、順に自動起動する（`app_runtime/startup.rs:1896`） |
| プロジェクトを開いたとき | 自動起動（`app_runtime/project_tabs.rs:901`） |
| 実行ポリシーの解除 | 自動起動（`app_runtime/project_execution_policy.rs:211-216`） |
| 定期の tick | 一時的な起動失敗のやり直し（`app_runtime/mod.rs:9303`） |
| PM の窓が閉じたとき | 終了理由を Crash・Deregister・Preserve に分け（`project_runtime/owner.rs:13811-13824`）、後始末と再起動を決める（`project_runtime/pm_delivery.rs:105`、`app_runtime/pm.rs:2641`） |
| 起動の完了 | 本番の登録はここで行う（`project_runtime/installation.rs:1357-1366`） |
| セッションの復元 | PM worktree かどうかの判定（`project_runtime/installation.rs:486-487`） |
| Monitor | PM の wake（`app_runtime/mod.rs:9920-10369`）。対象外の経路 |
| Work の権限判定 | 登録済み PM worktree の権限（`agent_project_state.rs:5218`、`recovery_delivery.rs:289`、`project_runtime/installation.rs:311`、`project_runtime/owner.rs:11802`、`cli/pr/ci_delivery.rs:350-678`） |
| フック | PM ループの停止判定（`cli/hook/pm_loop_stop_check.rs`）、PM の識別の免除（`cli/hook/workflow_policy.rs`）、登録済み PM かどうか（`cli/hook/mod.rs`） |

`agent_project_state.rs`（14,531 行）のうち、PM に関わる本番コードは `:2659` と `:5201-5249` だけである。このファイルは書き直しの対象にせず、この 2 か所の呼び出し先だけを付け替える。

#### 今の構造で確認した問題

1. **登録の正本が 2 つある。** `pm.json` の登録と、`agent-registry.json` の PM 割当である。予約の処理が `pm.json` の登録を自分で消す（`agent_registry.rs:2233-2251`）。
2. **帰属の判定が 6 通りある。** 登録のセッション ID と環境変数の一致（`pm_registry.rs:5577`）、パスの形（`:5069`）、登録・worktree・正規 worktree の 3 点一致（`:5607-5627`）、git の共通ディレクトリをキーにした全ストアの走査（`:5129-5165`）、registry 側の照合（`agent_registry.rs:1842-1868`）、環境変数の印（`pm_registry.rs:1098-1140`）。
3. **生死の判定が 4 系統ある。** GUI の窓の有無（`app_runtime/pm.rs:2412`）、起動処理の pid と起動時刻（`project_runtime/installation.rs:1369-1380`）、`pm.status` のセッション記録の有無（`cli/pm.rs:877-882`）、registry の判定群（`agent_registry.rs:1902-2130`）。
4. **Restart は必ず新しい会話になる。** 登録を消し、生きている窓を閉じてから起動するので、再開の分岐に入らない（`app_runtime/pm.rs:1036-1068`）。前回の会話を再開するのは、登録が残っていて窓が死んでいる場合だけである（`app_runtime/pm.rs:604-617`）。
5. **ストア単位とリポジトリ単位の 2 つの範囲が混ざっている。** 呼び出し元が登録済み PM かどうかを、2 つのストアのどちらかで真なら真としている（`cli/pm.rs:1563-1588`）。
6. **書き込みの堅さが揃っていない。** `pm.json` はロックと fsync つきで書くが、`pm-loop.json` などはロックなしで書く。`pm.lock` は 3 つの操作名（`pm_prefs`、`pm_request_tasks`、`pm_plan_apply`）で共有されている。
7. **メモリ上の「進行中」の集合が 6 種ある**（`app_runtime/mod.rs:1874`、`:2308` ほか）。起動の判定は、途中で抜ける箇所が 10 以上ある（`app_runtime/pm.rs:459-618`）。
8. **未登録の PM セッションを、セッション記録の本文に `pm/worktree` という文字列があるかで探している**（`pm_registry.rs:5810`）。

### 2.2 エージェント登録と registry

#### gwtd の operation

| operation | 種別 | 今の実装 | 書き直しでの扱い |
|---|---|---|---|
| `agent.registry.status` | 読み取り | `agent_registry.rs:5200` | 新しい層の読み取り口へ付け替える |
| `agent.registry.reconcile` | 変更 | `agent_registry.rs:5284` | 段 1 で、新しい正本の検査と修復へ置き換える |
| `agent.registry.restore_schema3` | 変更 | `agent_registry.rs:1111`。Issue 本文の一覧に無い | 段 5 で消す（旧形式へ戻す口） |
| `pm.agent.add` | 変更 | `cli/pm.rs:965-1005` → `agent_registry.rs:1567` | 台帳の書き込み口へ付け替える |
| `issue.monitor.profiles`・`issue.monitor.profiles.set` | 読み取り・変更 | `cli/json_envelope.rs:1473`、`:1476` | Monitor の側。呼び出し口だけ付け替える |
| `issue.monitor.tiers`・`issue.monitor.tiers.set`・`issue.monitor.tier.set` | 読み取り・変更 | `cli/json_envelope.rs:1434`、`:1437`、`:1460` | 梯子（C-1）。段 3 で消す |
| `issue.monitor.config.set` | 変更 | `cli/issue.rs:5243`、`:5529`。名簿の人数と同時実行の上限を書く | 台帳と上限の書き込み口へ付け替える |

#### GUI のメッセージ

名簿の操作は 2.4 節にまとめた。registry に関わるものは、ほかに次がある。

| メッセージ | 定義 |
|---|---|
| `set_issue_monitor_max_active_agents` | `protocol.rs:1363` |
| `set_issue_monitor_tier` | `protocol.rs:1399` |
| `issue_monitor_profiles_set`・`get_issue_monitor_profiles` | `protocol.rs:1356`、`:1264` |
| `first_run_setup` | `protocol.rs:3268`、`app_runtime/first_run_setup.rs:96` |

#### 他の層からの呼び出し

| 呼び出し元 | 呼ぶもの | 規模 |
|---|---|---|
| Monitor の設定の書き込み | 書き込みのたびに registry のトランザクションを取る（`issue_monitor.rs:8601-8660`） | 本番の呼び出し元が約 90 |
| スケジューラー | 担当の予約・名簿の読み取り・セッションとの結びつけ・解放・担当のプロファイル | `issue_monitor/schedule.rs` に約 30 |
| 起動の経路 | 名前の割り当て、担当の予約と解放、PM の予約と取り消し | `project_runtime/installation.rs` に約 44 |
| 窓の持ち主と回収 | 回収した担当と PM の解放 | `project_runtime/owner.rs` に 13 |
| PM | 設定済みの PM を守る処理（`pm_registry.rs:5368`、`:5407`）、PM のプロファイルの状態 | 3 |
| フック | 担当の性格文、セッションと担当の対応 | `cli/hook/event_dispatcher.rs` に 3 |
| GUI | セッションと担当の対応 | 約 8 |

#### 担当のデータ

| 要素 | 中身 | 置き場 |
|---|---|---|
| 担当 | ID、ツール、名前、PM になれるか、特性、アバター、直近の持ち主 | `agent_names.rs:20` |
| 特性 | 推論（4 段）、速度（3 段）、性格文 | `agent_names.rs:158` |
| アバター | 既定・プリセット・画像 | `agent_names.rs:66` |
| 担当のプロファイル | ツール、モデル、推論、版、Fast mode、速度、実行先、権限スキップ | `agent_registry.rs:29` |
| 割当 | 役割（実装か PM か）、予約 ID、セッション ID、Issue、ホストの pid と起動時刻、プロジェクト | `agent_names.rs:217` |
| PM の識別 | 担当 ID、旧セッション、隔離した割当 | `agent_names.rs:321` |
| 同時実行の上限 | 自動か手動か、手動の上限 | `machine_agent_settings.rs:18-38` |

- 担当に、種類・熟練度・実行環境（経由ツール × プール／アカウント）のフィールドは無い。agent-presets と runtime-environment-model が求めるデータは、段 1 で新しく持つことになる。
- 候補プールと梯子は registry ではなく、Monitor のプロジェクト設定にある（`issue_monitor.rs:1151-1155`、`:2470-2511`）。試行回数から段を上げる計算は `issue_monitor.rs:119` にある。段の数は可変である。

#### ロックの競合（Issue #7550）

`shared Agent registry core` は、`machine-state/agent-registry.core.lock` に対する OS の排他ファイルロックである（`agent_registry.rs:776-781`）。端末全体で 1 本で、全プロジェクトと全プロセス（GUI、daemon、gwtd）が共有する。

取る場所は 2 つだけである。

| 経路 | 呼ばれ方 |
|---|---|
| 書き込みのトランザクション（`agent_registry.rs:4364-4377`） | Monitor の設定の書き込みすべて（`issue_monitor.rs:8639`）と、有効化の確認（`agent_registry.rs:5058`） |
| 全体のロック（`agent_registry.rs:783`） | PM の選択・予約・取り消し・再開・結びつけ・解放、担当のモデルと推論の変更、PM のプロファイルの状態の読み取り、移行と修復 |

競合が多い原因は、次の 4 つである。

1. **別のプロジェクトの書き込みが、同じロックを排他で通る。** Monitor の設定はプロジェクトのものだが、正本が registry にあるので、書き込みのたびに端末全体のロックを取る。
2. **ロックを持ったまま、重い読み書きをする。** トランザクションは、ロックを取ってから、共有部分とそのプロジェクトの記録（Issue #7550 の実測で 1.3 MB。Monitor の設定の全文を含む）を読んでデコードし、写しの 2 ファイルと照合する（`agent_registry.rs:4378-4437`）。共有部分が変わる場合は、割当の集計とプロセスの生死の問い合わせ、fsync つきの保存までロックを持ち続ける（`agent_registry.rs:4541`、`:535-556`）。ロックを早く手放すのは、共有部分が変わらないと分かった後だけである（`agent_registry.rs:4525-4530`）。
3. **読み取りが書き込みのトランザクションになっている。** 名簿の読み取り（GUI の `agent_roster` の `read` を含む）は、1 回でロックを最大 3 回取る（`agent_names.rs:962-1008`）。担当の予約と解放も同じ前置きを踏む（`agent_names.rs:1607`、`:1670`）。PM のプロファイルの状態の読み取りは、排他のロックと fsync を行う（`agent_registry.rs:3616`）。
4. **待ち方が 2 通りある。** 期限つきの呼び出しは 10 ms 間隔で取り直し、期限が切れると失敗する。期限なしの呼び出しは無期限に待つ（`gwt-core/src/operation_deadline.rs:588-628`）。

ログの 1 行（`named file lock acquisition failed or contended`）は、待ちが起きた取得ごとに 1 回出る。取得に成功しても出るので、420 件は失敗の数ではなく、待ちが起きた回数である。これは文言と発行の条件（`gwt-core/src/operation_deadline.rs:253-264`、`:533-542`）からの判断で、12-11 の実ログとは突き合わせていない。

#### 今の構造で確認した問題

1. **registry が、台帳・割当・Monitor の設定の 3 つを 1 つの正本にしている。** 台帳は端末のもの、割当は動いている間のもの、Monitor の設定はプロジェクトのものである。寿命も書く頻度も違うものが、1 本のロックを共有している。
2. **保存の形式が 2 つ併存している。** 単一ファイルの旧形式と、分割した新形式の両方を読み書きする（`agent_registry.rs:938-965`）。
3. **正本と写しを毎回照合している。** registry が正で、プロジェクトの `issue-monitor.json` と `.committed.json` は写しである。トランザクションごとにバイト列とハッシュを比べ、合わなければ修復へ回す。
4. **名簿を変える経路が 3 本ある**（`agent_names.rs:968-1005`）。
5. **移行のためだけのコードが残っている。** `agent_registry_import.rs` の全体、旧形式の取り出し、旧セッションの別名、同時実行の上限の旧設定からの移行である。
6. **名前の履歴の置き場が 2 通りある**（`agent_names.rs:456`）。履歴のロックは、競合すると待たずに失敗する。

### 2.3 ライフサイクル（起動・停止・再起動・Resume）

この節では、`crates/gwt/src/` の直下のファイルと `app_runtime/`・`project_runtime/` の下は、`crates/gwt/src/` からの相対で書く。`web/` と `web-react/` は `crates/gwt/` の直下である。ほかの crate は完全なパスで書く。

#### gwtd の operation

カタログは `cli/operation_catalog.rs:610-637`、実体は `cli/pane.rs:249`、`:533`。

| operation | 種別 | 今の実装 | 書き直しでの扱い |
|---|---|---|---|
| `pane.list`・`pane.read` | 読み取り | GUI へ問い合わせる（`cli/pane.rs:540`、`:998`） | そのまま |
| `pane.health` | 読み取り | GUI を通さず、保存済みの状態とセッション記録を読む（`cli/pane.rs:276`） | 新しい層の生死判定へ付け替える |
| `pane.name` | 変更 | `cli/pane.rs:575` | 台帳の名前の口へ付け替える |
| `pane.close`（別名 `pane.stop`） | 変更 | 窓を消す（`cli/pane.rs:1245`） | 新しい層の停止へ付け替える。別名の意味は下の問題 4 |
| `pane.recover` | 既定は確認だけ、`apply` で変更 | 自動で復元されたセッションを対象にする（`cli/pane.rs:1117`、`:1171`） | 新しい層の復元へ付け替える |
| `issue.monitor.launch_now`・`issue.monitor.stop`・`issue.monitor.failover`・`issue.monitor.requeue` | 変更 | `cli/issue.rs:2685`、`:3635`、`:4284`、`:4455` | スケジューラーの側。呼び出し口だけ付け替える |
| `fleet.inventory`・`fleet.orphans`・`fleet.disposition`・`fleet.orphan.terminate` | 読み取り・変更 | `cli/fleet.rs:63`、`cli/fleet_disposition.rs:94` | 新しい層の一覧と回収へ付け替える |
| `execution.continue` | 変更 | `cli/json_envelope.rs:2009` | 対象外。そのまま |

窓を残したままの Stop と、Restart は、gwtd から呼べない。GUI からしか呼べない。

#### GUI のメッセージ

定義は `protocol.rs:541`（画面から）と `:2897`（画面へ）。

| メッセージ | バックエンドの処理 | 画面側の送信元 |
|---|---|---|
| `close_window` | `app_runtime/window.rs:430` | gwtd の `pane.close`。画面からの送信箇所は見つかっていない |
| `stop_window` | `app_runtime/window.rs:679` | `web/knowledge-kanban-surface.js:5287`（Issue の行のメニューだけ） |
| `restart_window` | `app_runtime/window.rs:716` | `web/app.js:4786` |
| `recover_restored_window`・`close_fleet_pane` | `app_runtime/mod.rs:12843`、`:12831` | gwtd |
| `resume_workspace`・`list_resumable_agents`・`resume_workspace_agent` | `app_runtime/wizard.rs:2452`、`:2605` | `web/issue-other-surface.js:1539` ほか |
| `continue_work` | `app_runtime/continuation.rs:73` | `web/launch-pending-controller.js:306` |
| `resume_branch_latest_agent` | `app_runtime/wizard.rs:2907` | `web/branches-cleanup-surface.js:289` |
| `set_project_autonomy` | `app_runtime/mod.rs:14299` | `web/hub-app.js:335`、`web/settings-surface.js:1383` |
| `startup_auto_resume_ready` | `app_runtime/startup.rs:1659` | `web/app.js:2070` |
| `issue_monitor_launch_now`・`issue_monitor_requeue` | `app_runtime/mod.rs:13546` ほか | `web/knowledge-kanban-surface.js:5218`、`:5295` |

画面へは、`PaneCloseAccepted`、`PaneCloseResult`、`WindowCommandError`、`TerminalStatus`、`WindowState`、`LaunchProgress`、`WorkspaceResumeAgentError`、`ContinueWorkOutcome`、`IssueMonitorLaunchFailed` などを送る（`protocol.rs:3097-3627`）。

#### Monitor から窓が立つまで

| 順 | 段階 | 場所 | 区分 |
|---|---|---|---|
| 1 | scan と claim | `issue_monitor.rs:22291`、`:22702` | スケジューラー（対象外） |
| 2 | 起動要求の取り出し | `issue_monitor.rs:22858`、`:3955` | スケジューラーと新しい層の境界 |
| 3 | 実行ポリシーの確認 | `app_runtime/wizard.rs:4067` | 新しい層の入口 |
| 4 | 準備の待ち行列 | `app_runtime/wizard.rs:4136`、`:4298`、`:1180` | 新しい層 |
| 5 | 配信の適用 | `app_runtime/wizard.rs:5102`、`:5387`、`issue_monitor.rs:23634` | 新しい層とスケジューラーの往復 |
| 6 | 窓を作る | `app_runtime/launch.rs:526`、`:685` | 新しい層 |
| 7 | 持ち主へ送る | `app_runtime/mod.rs:16477`、`project_runtime/events.rs:297` | 新しい層（GUI から持ち主の daemon へ） |
| 8 | 持ち主の側の受け付け | `project_runtime/owner.rs:6075`、`project_runtime/installation.rs:3228` | 新しい層（上限の計上を含む） |
| 9 | worktree を用意する | `project_runtime/launch.rs:226`、`launch_runtime.rs:671`、`:195` | 新しい層 |
| 10 | セッション記録を書く | `session_launch.rs:721` | 新しい層 |
| 11 | プロセスを起こす | `project_runtime/launch.rs:969` 以降 | 新しい層 |
| 12 | スケジューラーへ結果を返す | `project_runtime/events.rs:228-242`、`app_runtime/issue_monitor_delivery_ack.rs:51` | 境界 |

付け替える境界は、順 2 と順 3 の間（スケジューラーが起動要求を渡すところ）と、順 12（結果を返すところ）の 2 か所である。

#### セッションの記録

| ファイル | 中身 | 書き方 |
|---|---|---|
| `~/.gwt/sessions/<id>.toml` | セッション（`crates/gwt-agent/src/session.rs:370`。以下この表と下の箇条書きの `session.rs` は同じファイル）。ID、プロバイダーの会話 ID、worktree、ブランチ、持ち主の Issue、状態、起動の経路と由来、復元元、実行の結びつき、起動時に窓を戻すか、連続中断の回数 | セッションごとのロックと、条件つきの保存 6 種（`session.rs:974-1098`） |
| `~/.gwt/sessions/runtime/<gwt の pid>/<id>.json` | 動いている間の状態。子プロセスの pid と起動時刻、フックの観測（`session.rs:567`） | 一時ファイル、fsync、rename |
| `~/.gwt/sessions/active-launch-handshakes/<id>.json` | 起動の進み具合（`session.rs:185`） | 貸し出しつきの書き込み |
| `~/.gwt/sessions/manual-handoffs/<id>.json` | 手動の引き継ぎの柵（`session.rs:223`） | 同上 |

- 実装エージェントの Resume は、セッション記録のプロバイダーの会話 ID から起動の設定を作る（`session.rs:907`、`session_launch.rs:65`）。自動の再開は、フックが残した証跡を条件にする（`session.rs:881`、`:903`）。
- PM は、`pm.json` の登録からセッション記録を引く（`app_runtime/pm.rs:459`）。再開の手がかりを持つのは、どちらもセッション記録である。

#### Stop と Restart の流れ

| 操作 | 今の流れ | 止まる場所 |
|---|---|---|
| プロジェクトの Stop | Monitor と PM を止める（`app_runtime/mod.rs:14299-14317`）。動いている担当は止めない | 動いている担当が 1 人でもいる間、画面は「Stop pending」になり、押せる操作が無い（`web-react/src/surfaces/ProjectAutonomy.jsx:27-36`、`:67-69`）。担当の数は Monitor の状態の写しから数える（`app_runtime/mod.rs:14319-14349`） |
| 窓の Stop | 持ち主へ Stop を送り、終了の確認を待つ（`app_runtime/window.rs:679`、`project_runtime/owner.rs:4423`、`:8433`） | 持ち主に前の命令が残っていると、待ち行列に積まれる（`app_runtime/pty_io.rs:539-577`）。持ち主が閉じている途中なら、完了を待つ（`project_runtime/owner.rs:4425-4458`） |
| 窓の Restart | `app_runtime/window.rs:716` | 状態が Stopped か Error でないと、返信なしで何もしない（`app_runtime/window.rs:721-743`）。Stop が終了の確認まで進んでいないと、Restart は無反応になる |
| PM の Restart | `app_runtime/pm.rs:1036` | プロジェクトの文脈が今のものでない場合と、登録の削除に失敗した場合は、返信なしで終わる（`app_runtime/pm.rs:1040-1042`、`:1055-1058`） |

#### 同じ worktree への起動を止めている箇所

| 場所 | 条件 | 今の動き |
|---|---|---|
| `launch_runtime.rs:322-336`、`:491` | 起動先のブランチに固有のコミットがあり、その worktree を生きたセッションが持っている | 人の判断待ちにする |
| `project_runtime/installation.rs:3490-3499`、`:3214` | Monitor からの起動（レビューを除く）で、対象の worktree に生きたセッションがいる | 保留にする |
| `project_runtime/installation.rs:3481-3485` | 同じ Issue の窓がすでにある | 拒否する |
| `project_runtime/installation.rs:3446-3452` | 自動実行の待ちを宣言している | 拒否する |
| `app_runtime/launch.rs:783-797`、`:599` | 同じ Work の生きた窓がある | 起動せず、既存の窓へ移る |
| `app_runtime/wizard.rs:5424-5431` | 同じ Issue の起動が進行中 | 待ち行列に戻す |
| `project_runtime/owner.rs:6110-6135` | PM worktree が閉じている途中か、照合待ち | 拒否する |
| `app_runtime/pm.rs:563-574` | 別のストアに生きた PM がいる | 起動を止め、既存の PM へ移る |
| `app_runtime/startup.rs:2211-2217` | 同じセッションを復元している途中 | 拒否する |

same-worktree-cohabitation と execution-gate-removal FR-030・FR-031 に照らすと、段 3 で外すのは上の 2 行目である（Issue #8527）。同じプロバイダー会話の二重起動を防ぐ行（9 行目）と、PM の行（7・8 行目）は残す。1 行目と 3〜6 行目は、段 3 の着手時に、明示の起動と自動の補充のどちらに当たるかで分ける。

#### 今の構造で確認した問題

1. **Stop に終わりが無い場合がある。** プロジェクトの Stop は担当を止めないので、担当が残るかぎり「Stop pending」が続く。画面には、担当を止める操作も、待っている相手の表示も無い。
2. **Restart が、拒否の理由を返さない経路を持つ。** 窓の Restart と PM の Restart のどちらにも、返信なしで終わる分岐がある。
3. **生死の判定が、同居の確認だけでも 2 系統ある。** 動いている間の状態と pid を見る判定（`launch_runtime.rs:491`）と、セッションの観測を使う判定（`project_runtime/installation.rs:3214`）である。PM の 4 系統（2.1 節）と合わせて 6 系統になる。
4. **`pane.stop` と画面の Stop の意味が違う。** `pane.stop` は `pane.close` の別名で、窓を消す。画面の `stop_window` は窓を残す。
5. **セッション記録の書き込み口が増えすぎている。** 条件つきの保存が 6 種、状態を書き込む関数が 18 本ある（`session.rs:974-1098`、`:2880-3216`）。結びつきの無い旧セッションのための別の経路も残っている（`session.rs:1038`、`:3272`）。
6. **動いている間の状態が、gwt の pid ごとの置き場に分かれている。** 生死を知るには、全部の置き場を走査する（`launch_runtime.rs:506-538`）。

### 2.4 Agents 設定画面

この節のパスは `crates/gwt/` からの相対で書く。

#### 画面からバックエンドへ

Agents 画面（`web/agents-surface.js`）は自分では送信しない。送信は `web/app.js:6134-6160` が配線する。

| 操作 | メッセージ | バックエンドの処理 |
|---|---|---|
| 一覧の取得と更新 | `agent_roster` の `read` | `src/app_runtime/workspace_views.rs:5138` |
| 登録・並べ替え・削除・改名 | `agent_roster` の `add`・`move`・`remove`・`rename` | 同上 → `src/agent_names.rs:962` |
| 特性・アバター | `agent_roster` の `set_traits`・`set_avatar` | 同上 |
| PM の選択 | `agent_roster` の `select_pm` | 同上 → `src/agent_registry.rs:1567` |
| 担当ごとのモデル・推論 | `agent_roster` の `set_tuning` | `src/agent_registry.rs:3417` |
| PM のプロファイル | `set_pm_launch_profile` | `src/app_runtime/pm.rs:961` |
| PM の自動起動・巡回間隔・Restart | `set_pm_auto_start`・`set_pm_loop_interval`・`restart_pm_agent` | `src/app_runtime/pm.rs:892`・`:928`・`:1036` |
| 担当ごとの実行環境の並び | `set_agent_execution_environments` | `src/execution_environments.rs:847` |
| 予定の取得と担当替え | `agent_schedule` の `read`・`reassign` | `src/app_runtime/workspace_views.rs:5099` |
| 次の Issue への切り替え | `agent_switch` の `request`・`cancel`・`read` | `src/app_runtime/agent_switch.rs:6` |

- 変更の操作は、モデル・推論の変更を除いて、画面が持つ改訂番号の一致を求める（`src/app_runtime/workspace_views.rs:5158-5170`）。
- `agent_roster` には、画面から送られていない操作（`Resize`、`SetPmEligibility`）が残っている（`src/agent_names.rs:256-303`）。
- 画面に、PM やプロジェクトを Stop・Resume する送信は無い。`SetPmPaused` はプロトコルと処理にあるが、画面からは送られない。

#### バックエンドから画面へ

| イベント | 中身 | 作る場所 |
|---|---|---|
| `agent_roster` | 一覧（改訂番号、担当の行、上限、過去の担当、セッションごとの対応） | `src/app_runtime/workspace_views.rs:4433`、`:4601-4954` |
| `agent_roster_error` | 一覧が作れなかった理由 | `src/app_runtime/workspace_views.rs:5062-5066`、`:5263-5268` |
| `pm_status` | PM の設定済みの担当、動いている担当とセッション、自動起動、停止中、巡回間隔、起動できない理由 | `src/app_runtime/pm.rs:818`、`src/project_runtime/pm_delivery.rs:1342` |
| `pm_launch_profile_result` | PM プロファイルの保存結果 | `src/app_runtime/pm.rs:961` |
| `agent_schedule`・`agent_switch` | Monitor の予定と切り替え | `src/app_runtime/workspace_views.rs:5099`、`src/app_runtime/agent_switch.rs:6` |
| `local_agent_activity` | この端末の担当の動き | `src/app_runtime/workspace_views.rs:146-200` |

#### 今の構造で確認した問題

1. **PM の帰属確認が 1 項目でも合わないと、一覧全体がエラーになる。** 一覧を作る処理が、設定済みの PM の解決に失敗した時点で全体を失敗にする（`src/app_runtime/workspace_views.rs:4441-4442`）。Issue #8533 の原因箇所である。
2. **PM の状態を、画面ごとに別の材料から組み立てている。** `pm_status`、プロジェクト実行の状態、Monitor の状態が別々に届き、Agents 画面とステータスストリップがそれぞれ判定する（Issue #8511、Issue #8521）。
3. **PM の推論の設定が 2 か所にある。** 担当の特性と、PM プロファイルである（Issue #8520）。
4. **一覧は 1 回の取得で 7 つのモジュールを読む。** registry、名簿、`pm.json`、上限、実行環境、セッション台帳、PM の現況である（`src/app_runtime/workspace_views.rs:4433-4954`）。

### 2.5 状態ファイルのまとめ

置き場は `~/.gwt/` からの相対で書く。

| ファイル | 範囲 | 持っている事実 | ロック |
|---|---|---|---|
| `projects/<hash>/project-state/pm.json` | プロジェクトのストア | PM の登録、PM の設定（止めているか、自動起動、プロファイル、巡回間隔、方針ファイル）、起動できない理由、PM worktree の鮮度、題名の動き | `pm.lock`（名前は `pm_prefs`） |
| `projects/<hash>/project-state/pm-loop.json`・`pm-wake-stall.json`・`pm-wake-delivered.json`・`pm-delivery-receipts.jsonl` | プロジェクトのストア | PM ループ、wake、配信の受領（対象外） | 無し、または `pm_prefs` |
| `machine-state/agent-registry.json` | 端末 | 名簿、担当のプロファイル、プロジェクトごとの割当、PM の割当、各プロジェクトの記録への参照 | `agent-registry.core.lock`、`agent-registry.lock` |
| `machine-state/agent-registry-sources/<key>.json` ほか | 端末（プロジェクトごと） | プロジェクトの Monitor の設定の全文と、未確定の変更 | 同上 |
| `machine-state/agent-registry.schema3-backup.json`・`agent-registry-import.json` | 端末 | 旧形式の控えと、取り込みの状態 | 同上、`inactive Agent imports` |
| `machine-state/agent-names.jsonl`（有効化の前は `projects/<hash>/agent-names.jsonl`） | 端末、またはプロジェクト | 名前の履歴 | 待たずに失敗する排他ロック |
| `machine-state/agent-settings.json` | 端末 | 同時実行の上限 | `machine agent settings` |
| `machine-state/agent-admission.lock` | 端末 | ロックだけ | `machine agent admission` |
| `projects/<hash>/project-state/issue-monitor.json`・`.committed.json` | プロジェクトのストア | Monitor の設定の写しと、復旧の基準 | registry のトランザクション |
| `sessions/<id>.toml`、`sessions/runtime/<gwt の pid>/<id>.json`、`sessions/active-launch-handshakes/<id>.json`、`sessions/manual-handoffs/<id>.json` | 端末 | セッション、動いている間の状態、起動の進み具合、手動の引き継ぎ | セッションごとのロックと貸し出し |

同じ事実を複数の場所が持っているものは、次の 3 つである。

- PM の登録：`pm.json` と `agent-registry.json`。
- 担当の割当：`agent-registry.json` とセッション記録（持ち主の Issue と worktree）。
- Monitor の設定：registry の記録と、プロジェクトの `issue-monitor.json`・`.committed.json`。

## 3. 仕様どうしの食い違いと裁定

関係する 20 の仕様を読み、13 件の食い違いを見つけた。仕様はすべて `status: current` である。

- **裁定済み**：後の裁定が仕様に記録されていて、古い側の文面に「置き換え」の注記を足せば済むもの。実装は新しい側に従って進めてよい。
- **裁定待ち**：どの仕様にも答えが無いもの。推奨を付けた。裁定が出るまで、その食い違いが塞ぐ段には着手しない。

### 3.1 一覧

| 番号 | 食い違い | 状態 | 従う側、または推奨 | 塞ぐ段 |
|---|---|---|---|---|
| C-1 | 失敗後に推論を上げる梯子 | 裁定済み | agent-presets FR-013（梯子は持たない） | 3、5 |
| C-2 | PM は台帳の 1 エージェントか、専用に固定か | 向きは裁定済み、細部は裁定待ち | agent-presets FR-021（専用に固定） | 1、4 |
| C-3 | PM の設定の置き場（プロジェクトか端末か） | 置き場は裁定済み、2 項目は裁定待ち | agent-presets FR-023（端末単位） | 2、4、5 |
| C-4 | PM のプロセスと会話は端末に 1 つか、プロジェクトごとか | 裁定待ち | 窓口は端末に 1 つ、実行セッションはプロジェクト単位 | 2 |
| C-5 | PM 専用の実行環境リストの画面 | 裁定済み | agent-presets FR-022（専用の画面は作らない） | 4 |
| C-6 | PM が次の実行環境へ進んだときの会話 | 裁定済みに近い | 同じ環境なら再開、次の環境なら新しい会話 | 2 |
| C-7 | 割当と候補選択の持ち主 | 裁定待ち | 担当は PM が決め、担当の実行環境の並びの中は自動で進む | 3 |
| C-8 | 起動時のその場かぎりの上書き | 裁定済み | launch-resolver FR-007（上書きを持たない） | 3、4 |
| C-9 | 同居と、復元時の「worktree あたり 1 セッション」 | 向きは裁定済み | execution-gate-removal FR-006・FR-031 | 3 |
| C-10 | 同居と、記帳の権威の「生存 2 行は曖昧」 | 裁定待ち | 権威のキーをセッションと割当の組にする | 1、3 |
| C-11 | PM が 1 人であることの強制と、自己回復 | 裁定済み | pm-launch-self-recovery FR-001・FR-002 | 2 |
| C-12 | 復元時に PM を先に起動する順序と、PM が立ち上がらない場合 | 裁定待ち | PM の立ち上がりに上限時間を置き、超えたら決定済みの割当は進める | 2、3 |
| C-13 | 「移行元の記録」と宣言した仕様が current のまま | 裁定待ち | 段 1 で新しい仕様を起こしてから、古い側の状態を変える | 1、3、5 |

### 3.2 裁定済みの食い違い

**C-1 梯子。** agent-registry FR-039・FR-045・AC-029 は 2 段の昇格列を書いているが、3 行とも「置き換え。後継は agent-presets FR-012・FR-013」の注記がある。agent-tier-auto-selection FR-002〜FR-008 も同じ注記を持つ。実装の種類は「標準」を既定値としてだけ持ち、失敗の回数から段を計算する処理は消す。Issue #8526 がこの受け入れ条件を持つ。

**C-5 PM 専用の実行環境リストの画面。** pm-agent FR-181 は、アプリ設定の「あなたの PM」に PM 専用の実行環境リストを置くとしている。agent-presets FR-022 は PM 専用の設定画面を作らないとしている。端末単位である点は一致する。画面は共通のエージェント設定の実行環境の並び（runtime-environment-model FR-016）へ寄せる。最後の 1 件を消せない定め（pm-agent FR-182）は残す。pm-agent FR-181 に注記が要る。

**C-6 PM が次の実行環境へ進んだときの会話。** pm-agent FR-026 は、再開では記録済みのセッションのエージェントを保ち、別のプロバイダーへ切り替えないとしている。launch-resolver FR-013 は、PM の実行環境が使えなければ並びの次へ進むとしている。両方を満たす読みは次のとおりである。同じ実行環境が使えるなら前回の会話を再開する（resident-pm-session-restore FR-001）。次の実行環境へ進んだら新しいプロバイダー会話として記録し、元のセッションと結びつける（agent-registry FR-040）。理由は画面に出す（resident-pm-session-restore FR-003）。gwt が保持する PM の文脈を新しい会話へ渡す形式は、どの仕様にも無い。段 2 の設計で決める。

**C-8 その場かぎりの上書き。** agent-registry FR-013 の注記は、起動時の上書きを agent-tool-configuration FR-016 に委ねている。agent-presets FR-004 と launch-resolver FR-007 は上書きを持たないとしている。新しい層の起動の入口は、モデル・推論・速度を受け取らない。agent-registry FR-013 に注記が要る。起動ウィザードの行き先は launch-resolver の未決事項（F15）であり、段 4 の前に裁定が要る。

**C-9 同居と、復元時の「worktree あたり 1 セッション」。** agent-interruption-lifecycle FR-047 は、復元で worktree あたり最大 1 セッションを受け付けるとしている。execution-gate-removal FR-006 は、起動時の復元の重複の剪定を撤去するとしている。新しい層は「worktree あたり 1」を持たず、同じプロバイダー会話を二重に起動しないことだけを守る。FR-047 のうち、着地済みと closed の持ち主を復元しない定めは別の論点として残す。FR-047 に注記が要る。

**C-11 PM が 1 人であることの強制と、自己回復。** pm-agent FR-001 は、PM が生きている間の新しい起動要求を拒否するとしている。pm-launch-self-recovery は、起動を永久に止める状態を作らないとしている。新しい層は、入口で 1 つの生死判定を行う。死亡と不明は回収して起動へ進む。拒否するのは、生きていることを確認できた場合だけで、その場合は既存の PM へ合流する。

### 3.3 向きだけ裁定済みで、細部が裁定待ちの食い違い

**C-2 PM は台帳の 1 エージェントか、専用に固定か。** agent-registry FR-001・FR-026・FR-030 と AC-015・AC-016・AC-019、common-pm-per-terminal AC-006 は、PM を登録済みのエージェントから指名し、割り当て直せる前提で書かれていて、注記が無い。agent-presets FR-021 と pm-agent FR-PM-1210-7 は、PM を専用に固定し、選ぶ形にしないとしている。

- 従う側：agent-presets FR-021。PM は台帳に固定の 1 行として存在し、名前・アバター・設定を持つ。指名、交代、「PM に割り当てる」の操作、PM の削除を止める定めは無くなる。今の `agent_roster` の `select_pm` と `SetPmEligibility` は段 4 で消す。
- 裁定待ち（D-1）：PM の行を一覧にどう出すか（削除できない行として並べるか、別枠にするか。並べ替えの対象にするか）。agent-presets の「詳細（未確定）」にある「PM の設定の既定値」「初回セットアップで PM をどう作るか」。
- 推奨：PM の行は一覧の先頭に固定の別枠で出し、削除と並べ替えの対象にしない。既定値は、熟練度が最上段、推論が高め。初回セットアップでは 4 人の担当と同時に作る。

**C-3 PM の設定の置き場。** pm-agent FR-001・FR-002・FR-132、agent-windows-tabs-split FR-T27-PM1・FR-025 は、PM の設定の正本をプロジェクトごとの `pm.json` としていて、注記が無い。agent-presets FR-023・AC-015 は、PM の設定をプロジェクト単位にしないとしている。

- 従う側：agent-presets FR-023。PM のツール・モデル（熟練度）・推論は、端末の PM の行が持つ。Issue #8524 がこの受け入れ条件を持つ。
- 裁定待ち（D-2）：`auto_start`（プロジェクトを開いたら PM を自動で起こすか）と、`loop_interval_secs`（巡回の間隔）を端末に 1 つにするか、プロジェクト単位で残すか。pm-agent FR-175 は、プロジェクト単位の開始と停止を人の操作として残している。
- 推奨：`paused`（そのプロジェクトで PM を止めているか）はプロジェクト単位で残す。`auto_start` と巡回の間隔は端末に 1 つにする。理由は、前者が「このプロジェクトを PM に任せるか」という実行文脈の属性で、後者が PM という担当の属性だからである。

### 3.4 裁定待ちの食い違い

**C-4 PM のプロセスと会話は端末に 1 つか、プロジェクトごとか（D-3）。** common-pm-per-terminal は、受け付け・判断・報告を端末で 1 つに集約し、プロジェクトの切り替えを「同じ PM の中での文脈の切り替え」とする。一方、resident-pm-project-config-isolation は、各プロジェクトに 1 つの PM worktree を用意するとし、resident-pm-session-restore と pm-launch-self-recovery は、予約とセッションを PM 1 体の単位で扱う。「窓口が 1 つ」が、プロバイダーのプロセスも 1 つという意味なのか、プロジェクトごとの実行セッションを 1 つの窓口に束ねる意味なのかを、どの仕様も定めていない。これが決まらないと、予約・再開の手がかり・PM worktree のキーが決まらない。

- 推奨：窓口（会話の記録、判断待ち、PM の設定、PM という担当）は端末に 1 つ。プロバイダーのセッションと PM worktree は実行文脈として、プロジェクト単位で持つ。再開の手がかりは「端末の PM × プロジェクト」で 1 つ持つ。
- 理由：common-pm-per-terminal AC-002・AC-004（プロジェクト単位の分離と、深い文脈の保持）と、resident-pm-project-config-isolation FR-003（PM の設定は gwt が持つ）の両方を満たす。今の PM worktree とプロジェクトごとのセッションをそのまま使えるので、移行が小さい。
- 別の案：プロバイダーのプロセスも端末に 1 つにする。プロジェクト固有の文脈を 1 つの会話に混ぜることになり、common-pm-per-terminal の懸念（文脈が浅くなる、ボトルネックになる）がそのまま当たる。

**C-7 割当と候補選択の持ち主（D-4）。** launch-profile-candidate-pool FR-004・FR-007・FR-008 は、gwt が候補を自動で選ぶとしていて、注記は「どちらの読みかは決まっていない」である。launch-resolver FR-001・FR-003 と AC-001 は、gwt が自動で担当を付ける経路を持たないとしている。

- 推奨：候補プールの「候補」を、担当ではなく、担当の実行環境の並びと読む。担当を選ぶのは PM、並びの中を進むのは自動とする（agent-registry FR-040）。
- 併せて要る裁定：並びの全部が使えないとき、起動を失敗にするか（launch-profile-candidate-pool FR-007）、開始待ちにするか（launch-resolver の未決事項 F16 の推奨）。本書の推奨は開始待ちである。

**C-10 同居と、記帳の権威（D-5）。** work-session-continuation AC-4606-2 は、生きた行が 2 つ以上あれば曖昧として拒否するとしている。同居を拒否しないなら、同じ worktree に生きたセッションが 2 つあるのが正常である。execution-gate-removal FR-009 は、ほかのセッションがいることを理由に精算を拒否してはならないとしている。work-session-continuation は「移行元の記録」であり、正本になる新しい仕様がまだ無い。

- 推奨：権威のキーを、worktree やブランチではなく、「セッション × 割当」にする。「2 行あれば曖昧」という判定は新しい層へ持ち込まない。段 1 の仕様 PR で条文を起こす。

**C-12 復元時の起動の順序（D-6）。** post-restart-session-authority FR-005 は、再起動の後、PM の介入なしに 5 分以内で複数の窓が通るとしている。pm-agent FR-PM-1210-6 と scheduler FR-065 は、PM を先に起動するとしている。PM が立ち上がらないと、実装エージェントの復元が待ち続ける。

- 推奨：PM の立ち上がりに上限時間を置く。超えたら、決定済みの割当の復元は進める。launch-resolver FR-006（PM が応答できなくても、決定済みの起動は決定どおり進める）と同じ向きである。上限時間の値は段 2 で決める。

**C-13 「移行元の記録」が current のまま（D-7）。** agent-management と work-session-continuation は、冒頭で「移行元の記録であり、正本は新しく起こす仕様の側」と宣言しているが、`status: current` である。Resume、セッション、Work の記帳の正本になる新しい仕様は見当たらない。

- 推奨：段 1 で、セッション記録とライフサイクルの仕様を新しく起こす（仕様 PR）。その merge の後に、古い 2 つの状態を変える。

### 3.5 仕様に注記が要る箇所

裁定済みの食い違いについて、古い側に「置き換え」の注記を足す仕様 PR を 1 本出す（段 1 の前。文面は変えない）。

| 仕様 | 注記が要る基準 | 後継 |
|---|---|---|
| agent-registry | FR-001、FR-013、FR-026、FR-030、AC-015、AC-016、AC-019 | agent-presets FR-004・FR-021、launch-resolver FR-007 |
| common-pm-per-terminal | AC-006 | agent-presets FR-021 |
| pm-agent | FR-001、FR-002、FR-026、FR-132、FR-181 | agent-presets FR-022・FR-023、pm-launch-self-recovery FR-001、launch-resolver FR-013 |
| agent-windows-tabs-split | FR-T27-PM1、FR-025 | agent-presets FR-023 |
| agent-interruption-lifecycle | FR-047（worktree あたり 1 の部分） | execution-gate-removal FR-006 |

pm-agent、agent-windows-tabs-split、agent-management、work-session-continuation、launch-flow-responsiveness は、該当する条文だけを読んだ。挙げた行のほかに食い違いが無いことまでは確かめていない。段ごとの着手時に、その段が触る条文を読み直す。

## 4. 新しい層の境界

### 4.1 設計の決定

新しい層は、次の 7 つを守る。どれも、2 章で確認した問題への直接の対処である。

1. **1 つの事実は 1 か所が持つ。** 写しを作らない。写しと正本を照合する処理も作らない。
2. **読み取りは書かない。** 読み取りの口は、プロセスをまたぐロックを取らず、fsync もしない。
3. **プロセスをまたぐロックは 2 種類だけにする。** 台帳の書き込みと、席の予約である。ロックを持っている間にするのは、小さなファイル 1 つの読み書きだけとする。プロジェクトの設定の全文の読み込み、プロセスの生死の問い合わせ、関係のないファイルの fsync は、ロックの外で行う。
4. **拒否は必ず理由を返す。** 何もせずに終わる経路を作らない。拒否の結果は、理由と、次に取れる操作を持つ。
5. **生死の判定は 1 つにする。** 答えは「生きている」「死んでいる」「分からない」の 3 つとする。「分からない」は回収できる側に倒す（pm-launch-self-recovery FR-001・FR-002）。
6. **帰属のキーは 1 つにする。** パスの形、環境変数の印、ファイルの本文の文字列では判定しない。
7. **起動の入口は、モデル・推論・速度を受け取らない。** 起動の内容は、担当に設定済みの値から決まる（launch-resolver FR-007）。

### 4.2 正本の配置

| 事実 | 新しい正本 | 範囲 | 書かれる頻度 | 今の置き場 |
|---|---|---|---|---|
| 担当の定義（名前、アバター、特性、種類、熟練度、推論、速度、ツール、実行環境の並び、格下げのフラグ、権限スキップ、並び順） | 台帳 | 端末 | 人が設定を変えたとき | `agent-registry.json` の名簿とプロファイル |
| PM の定義（名前、アバター、ツール、熟練度、推論、実行環境の並び）と、端末単位の PM の設定 | 台帳の PM の行 | 端末 | 人が設定を変えたとき | プロジェクトごとの `pm.json`、`agent-registry.json` の PM の割当 |
| 同時実行の上限 | 台帳 | 端末 | 人が設定を変えたとき | `agent-settings.json` |
| 名前の履歴 | 台帳に付く追記ファイル | 端末（1 か所） | 窓が立つたび | `agent-names.jsonl`（2 か所） |
| 割当と予約（担当、プロジェクト、持ち主の Issue、役割） | セッション記録 | セッションごとに 1 ファイル | 起動と終了のとき | `agent-registry.json` の割当と、セッション記録の両方 |
| プロバイダーの会話 ID、状態、連続中断の回数、復元元 | セッション記録 | セッションごとに 1 ファイル | 状態が変わったとき | セッション記録（今と同じ） |
| 動いている間の状態（子プロセスの pid、起動時刻、フックの観測） | セッション記録に付くファイル | セッションごとに 1 ファイル | 動いている間 | gwt の pid ごとの置き場 |
| プロジェクトごとの PM の実行文脈（そのプロジェクトで止めているか、起動できない理由と待ち時間、方針ファイル） | プロジェクトの PM 文脈ファイル | プロジェクト | 人の操作と、起動の失敗のとき | `pm.json` |
| Monitor の設定 | プロジェクトの `issue-monitor.json`（持ち主は Monitor） | プロジェクト | Monitor が動くたび | registry の記録（正本）と、プロジェクトの写し |

この配置で、今の 3 つの重複（2.5 節）が無くなる。

- PM の登録は、役割が PM のセッション記録になる。`pm.json` の登録と registry の PM の割当は無くなる。
- 担当の割当は、セッション記録だけが持つ。「このプロジェクトで誰が何を担当しているか」は、生きているセッション記録の一覧から作る。
- Monitor の設定は、プロジェクトのファイルが正本に戻る。registry は関わらない。

Monitor の設定の正本を registry の外へ出すことは、Issue #8536 の「Monitor は呼び出し口だけ付け替える」より一歩踏み込む。段 1 の目的（registry のロック競合を設計から外す）は、これ無しでは満たせない。Monitor の設定の書き込みは 1 つのトランザクションの関数（`issue_monitor.rs:8601-8660`）に集まっているので、付け替える場所は 1 か所である。Monitor の設定の中身と、スケジューラーの判断は変えない。

### 4.3 帰属のキー

プロジェクトのキーは、リポジトリなら git の共通ディレクトリ、リポジトリでないフォルダなら正規化したパスとする。今のコードが、ストア（`~/.gwt/projects/<hash>`）は 1 つのリポジトリに 2 つできることがあり、git の共通ディレクトリは割れないと確認している（`pm_registry.rs:5122-5131`）。

セッション記録は、席を予約した時点のプロジェクトのキーを持つ。「このセッションはプロジェクト X のものか」は、このフィールドが等しいかどうかだけで決める。

### 4.4 生死の判定

入力は、セッション記録と、それに付く「動いている間の状態」である。子プロセスの pid と起動時刻の組が、今の OS のプロセスと一致すれば「生きている」、記録があって一致しなければ「死んでいる」、記録が読めないか足りなければ「分からない」とする。

GUI の窓の有無は、生死の判定に使わない。窓は、新しい層の結果を映すだけにする。

### 4.5 他の層から呼ぶ口

新しい層は、4 つの口を持つ。他の層は、この口だけを通る。ファイルを直接読み書きしない。

**台帳の口**

| 呼び出し | 入力 | 結果 |
|---|---|---|
| 台帳を読む | 無し | 担当の一覧、PM の行、上限、改訂番号。ロックを取らない |
| 担当を足す・消す・並べ替える・属性を変える | 変更の内容と、読んだときの改訂番号 | 新しい改訂番号。改訂番号が合わなければ、理由つきで拒否 |
| PM の行の設定を変える | 同上 | 同上 |
| 上限を変える | 同上 | 同上 |
| 名前を割り当てる | プロジェクトのキー | 名前 |
| 変更を知る | 無し | 改訂番号が変わったことの通知 |

**セッション記録の口**

| 呼び出し | 入力 | 結果 |
|---|---|---|
| 席を予約する | 担当、プロジェクトのキー、役割、持ち主の Issue（PM は無し）、worktree | 予約済みのセッション。上限を超えるなら、理由つきで拒否 |
| 起動を記録する | セッション、子プロセスの pid と起動時刻、プロバイダーの会話 ID | 動いている状態のセッション |
| 状態を進める | セッション、次の状態、理由 | 進めた後のセッション。進められない遷移なら、理由つきで拒否 |
| 一覧を読む | 絞り込み（プロジェクト、役割、生死） | セッションの一覧と、それぞれの生死。ロックを取らない |
| 生死を判定する | セッション | 生きている・死んでいる・分からない |
| 回収する | 死んでいる、または分からないセッション | 席を空ける。会話 ID は残す |

**PM の口**

| 呼び出し | 入力 | 結果 |
|---|---|---|
| PM を確保する | プロジェクトのキー、きっかけ（自動・明示） | 「すでに生きている PM へ合流した」「前回の会話を再開して起動した」「新しい会話で起動した（理由つき）」「起動できない（理由と、次に取れる操作つき）」のどれか |
| PM を Restart する | プロジェクトのキー、会話を続けるか新しくするか | 同上。既定は、前回の会話を続ける |
| PM を止める | プロジェクトのキー | 止まった、または、止められない理由 |
| プロジェクトで PM を止めておく・戻す | プロジェクトのキー | 新しい状態 |
| PM の状態を読む | プロジェクトのキー | 1 つにまとめた状態。ロックを取らない |

PM の状態は、「動いている」「起動している途中」「止めている」「起動できない（理由つき）」のどれか 1 つに決まる形で返す。画面は、この 1 つの値を映すだけにする（Issue #8511、Issue #8521）。

**ライフサイクルの口**

| 呼び出し | 入力 | 結果 |
|---|---|---|
| 起動する | 割当（担当、プロジェクトのキー、持ち主の Issue、worktree）、きっかけ（Monitor・人の操作・復元） | 動いているセッション、または、起動できない理由。モデル・推論・速度は受け取らない |
| 止める | セッション、窓を残すかどうか | 期限の内に、「止まった」か「止められなかった理由」のどちらかで終わる |
| Restart する | セッション | 動いているセッション、または、理由つきの拒否 |
| Resume する | セッション、または Work | 前回の会話を続けたセッション。続けられなければ、理由つきで拒否する（黙って新しい会話にしない。resident-pm-session-restore FR-003） |
| 起動時に復元する | 無し | 復元したセッションと、復元しなかったセッションの理由 |

**新しい層が外へ求めるもの**

新しい層は、窓とプロセスを自分では作らない。次の 4 つを、外の実装に求める。

| 求めるもの | 今の実装 |
|---|---|
| 窓とプロセスを作る・閉じる | `gwt` crate の、持ち主の daemon と窓の実装 |
| worktree を用意する | `launch_runtime.rs` |
| プロセスが生きているかを OS に聞く | `gwt-core` |
| 今の時刻 | テストで差し替えられる形にする（テスト衛生ゲートの 1） |

### 4.6 ロックの設計

| ロック | 範囲 | 持っている間にすること | 取る場面 |
|---|---|---|---|
| 台帳の書き込み | 端末 | 台帳のファイル 1 つの読み込み、改訂番号の照合、書き込み | 人が設定を変えたとき |
| 席の予約 | 端末 | 生きている席の数の確認と、セッション記録 1 つの作成 | 起動のとき |
| セッションごとのロック | セッション 1 つ | そのセッション記録の読み書き | 状態が変わったとき |

- 読み取りは、どのロックも取らない。ファイルは一時ファイルからの rename で置き換えるので、読み手は必ず完全な内容を読む。
- 別のプロジェクトの Monitor の設定の書き込みは、互いに待たない。端末のロックを通らないからである。
- 席の予約は、生死の問い合わせをロックの外で済ませてから取る。ロックの中では、数え直しと記録の作成だけを行う。
- 待ち方は 1 つにする。すべて期限つきで、期限が切れたら理由つきで失敗する。無期限に待つ呼び出しは作らない。

正本の置き方は、今と同じファイルのままとする。常駐のプロセス 1 つだけが書く形や、SQLite へ移す形は採らない。GUI、daemon、gwtd の 3 つのプロセスが書く今の形のままで上の規則は守れるし、SQLite の中核は Issue #8536 の対象外だからである。

### 4.7 効果の測り方

段 1 は、ロックの待ちを減らす改善である。`docs/perf/README.md` の完了条件に従い、改善の前後で次を実測して PR に記録する。

- 同じ操作の列（複数のプロジェクトで Monitor を動かし、Agents 画面を開いたままにする）での、ロックの待ちが起きた回数。
- 名簿の読み取り 1 回と、PM の状態の読み取り 1 回の所要。

## 5. 状態ファイルの移し方

### 5.1 どこへ移すか

| 今のファイル | 中身 | 移す先 | 段 |
|---|---|---|---|
| `pm.json` | PM の登録 | 役割が PM のセッション記録 | 2 |
| `pm.json` | PM のプロファイル（ツール、モデル、推論） | 台帳の PM の行 | 2 |
| `pm.json` | 自動起動、巡回間隔 | 台帳の PM の行（D-2 の裁定による） | 2 |
| `pm.json` | 止めているか、方針ファイル、起動できない理由、クラッシュの回数と待ち時間 | プロジェクトの PM 文脈ファイル | 2 |
| `pm.json` | PM worktree の鮮度、題名の動き | 対象外の側の、それぞれのファイル | 2 |
| `pm-loop.json`、`pm-wake-stall.json`、`pm-wake-delivered.json`、`pm-delivery-receipts.jsonl` | PM ループ、wake、配信の受領 | そのまま（対象外）。ロックの名前だけ、PM の設定と分ける | 2 |
| `agent-registry.json` | 名簿とプロファイル | 台帳 | 1 |
| `agent-registry.json` | プロジェクトごとの割当、PM の割当 | セッション記録 | 1 |
| `agent-registry-sources/` の記録 | Monitor の設定の全文 | プロジェクトの `issue-monitor.json`（正本に戻す） | 1 |
| `agent-settings.json` | 同時実行の上限 | 台帳 | 1 |
| `agent-names.jsonl`（2 か所） | 名前の履歴 | 端末の 1 か所 | 1 |
| `sessions/<id>.toml` | セッション | 同じ場所。担当、プロジェクトのキー、役割、予約の状態を足す | 1 |
| `sessions/runtime/<gwt の pid>/<id>.json` | 動いている間の状態 | セッションごとに 1 か所 | 3 |
| `agent-registry.schema3-backup.json`、`agent-registry-import.json`、未確定の印、旧スナップショット | 旧形式の控えと、取り込みの状態 | 移さない。段 5 で消す | 5 |

Issue #8536 の受け入れ条件は、段 5 の後にプロジェクトごとの `pm.json` が残っていないことである。プロジェクト単位で残る事実（止めているか、など）は、`pm.json` とは別の名前のファイルに置く。

### 5.2 PM のプロファイルがプロジェクトごとに違う場合（D-8、裁定待ち）

今は、プロジェクトごとの `pm.json` が、別々のツール・モデル・推論を持てる。端末に 1 つへまとめるとき、どれを採るかを定めた仕様は無い。common-pm-per-terminal AC-005 は、移行の手順があることだけを求めている。

- 推奨：いちばん最近に PM が動いていたプロジェクトの値を採る。採らなかった値は移行の記録に残し、移行の後に 1 回だけ画面に出す。
- 理由：利用者がいま使っている設定が残る。採らなかった値も消えない。
- Issue #8524 の受け入れ条件が、値が違う場合の移行テストを求めている。

### 5.3 移し方の規則

1. **一方向に移す。** 段ごとに、新しい正本を作り、旧のファイルから 1 回だけ取り込む。取り込みは、何度実行しても同じ結果になるようにする。
2. **二重には書かない。** 取り込みの後は、読み取りは新から、書き込みは新だけにする。旧のファイルへは書かない。旧と新を照合する処理は作らない。
3. **旧のファイルは、段 5 まで消さない。** 取り込みの後、旧のファイルは「移行済み」の印に置き換える。旧のバイナリがそれを読んで書き戻すことが無いようにするためである。この端末では、アプリの gwtd と、checkout から作った gwtd が同時に動くので、新旧のバイナリの同居は必ず起きる。旧のバイナリが印を見て読み書きを拒むことは、段 1 のテストで確かめる。確かめられない旧の版がある場合は、その版を使う端末を先に更新する手順を、段 1 の PR に書く。
4. **取り込みに失敗したら、止まる。** 新しい正本が作れなかった領域の操作は、理由つきで拒否する。旧のファイルは触らない。壊れた旧のファイルを黙って捨てて、空の正本で始めることはしない。
5. **戻し方を 1 つ持つ。** 段 5 の前までは、印を外して旧のバイナリへ戻す操作を持つ。段 5 で、この操作と旧のファイルを一緒に消す。
6. **移行のテストは、実際に起きた形を入力にする。** 単一ファイルの旧形式、分割した形式、予約が残ったままの状態、PM の割当が残ったままの状態（pm-launch-self-recovery FR-003 が Issue #7475 を事例にしている）を入力にして、取り込みの後に PM が起動できることを確かめる。

## 6. 置き場

新しい層は、既存の `gwt-agent` crate の中に、新しいモジュールの群として置く。台帳、セッション記録、PM、ライフサイクルの 4 つに分ける。

| 案 | 評価 |
|---|---|
| **`gwt-agent` crate の中の新しいモジュール（採用）** | セッションの型がすでにこの crate にある。`gwt` crate からは呼べるが、この crate から `gwt` crate は呼べないので、新しい層が Monitor、GUI のプロトコル、窓の実装に寄りかかることを、コンパイラーが止める。crate を増やさない |
| 新しい crate | 境界は同じく守れる。セッションの型を使うために `gwt-agent` へ依存するか、型を写すことになる。crate が 1 つ増える |
| `gwt` crate の中の新しいモジュール | 約 88 万行の crate の中で、境界をコンパイラーが守らない。旧のコードを新しい層から呼べてしまう。1 行の変更で crate 全体を作り直す |

- 今 `gwt` crate にある担当の型（`agent_names.rs`、`agent_registry.rs`）は、段 1 で `gwt-agent` crate へ移す。
- GUI へ送る表示用の型と、gwtd の operation の入出力は、`gwt` crate に残す。新しい層の結果から組み立てる。
- 窓とプロセスの実装は、`gwt` crate に残す。4.5 節の「外へ求めるもの」を実装する。
- `gwt-agent` crate のカバレッジの基準は、今のまま（80%）とする。

対象外のもの（配信の受領、PM worktree の更新、PM ループと wake）は、`pm_registry.rs` から、`gwt` crate の中の別のモジュールへ、今の形のまま切り出す。中身は変えない。

## 7. 段ごとの範囲と受け入れ条件

段 1〜5 を、それぞれ子 Issue として起票する。下の受け入れ条件は、その案である。

### 7.1 段の順序

- 段 1 の前に、仕様 PR を 2 本出す。裁定済みの食い違いへの注記（3.5 節）と、セッション記録とライフサイクルの新しい仕様（C-10、C-13）である。
- 段 2 と段 3 は、段 1 の後に始める。段 2 は D-3 の裁定が、段 3 は D-4・D-5 の裁定が先に要る。
- 段 4 は、段 2 の後に始められる。段 3 とは並べて進められる。D-1・D-2 と、起動ウィザードの行き先（launch-resolver の未決事項 F15）の裁定が先に要る。
- 段 5 は、段 1〜4 のすべての後に行う。

### 7.2 段 1：台帳とセッション記録の正本

範囲：4.2 節の配置のうち、台帳、名前の履歴、割当と予約、Monitor の設定の正本の戻し。担当の型を `gwt-agent` crate へ移す。registry を通っている呼び出し（スケジューラー、起動の経路、回収、フック、GUI）を、台帳の口とセッション記録の口へ付け替える。

受け入れ条件の案：

- 台帳とセッション記録の読み取りが新しい正本から行われ、書き込みが新しい正本だけに行われる。
- 名簿の読み取り、PM の状態の読み取り、フックからの読み取りが、プロセスをまたぐロックを取らない（テスト）。
- あるプロジェクトの Monitor の設定の書き込みが、別のプロジェクトの書き込みを待たせない（テスト）。
- `shared Agent registry core` のロックが無い。同じ操作の列でのロックの待ちの回数を、改善の前後で実測して PR に記録する。
- 旧形式（単一ファイル、分割、予約が残った状態、PM の割当が残った状態）からの移行テストがあり、移行の後に担当の起動と PM の起動ができる。
- 移行の後、旧のバイナリが旧のファイルへ書き戻さない（テスト）。
- 担当が、種類、熟練度、実行環境の並び、格下げのフラグを持てる（設定の画面は段 4）。
- 仕様 PR 2 本が merge されている。

### 7.3 段 2：PM セッション管理

範囲：PM の口（4.5 節）。`pm_registry.rs` の登録・帰属・設定・クラッシュ後の扱い、`app_runtime/pm.rs` の起動の判定と Restart、`cli/pm.rs` の `pm.status`・`pm.pause`・`pm.resume`・`pm.stop`・`pm.auto_start.set`。対象外のものの切り出し（6 章）。

受け入れ条件の案：

- PM の登録の正本が 1 つ、帰属の判定が 1 つ、生死の判定が 1 つである。
- PM を Restart すると、前回の会話が続きとして再開する。新しい会話を明示して選べる。再開できなければ、理由が出て新しい会話で起動する。古い予約は引き継がれない（Issue #8535 の受け入れ条件 1〜5）。
- PM の起動と Restart に、返信なしで終わる経路が無い。拒否したときは、理由が画面に出る（Issue #8533 の受け入れ条件 3 を、新しい層で保つ）。
- PM の設定（ツール、熟練度、推論）が端末に 1 つで、1 か所で変えると、全部のプロジェクトの PM の次の起動に効く。プロジェクトごとの `pm.json` からの移行テストがあり、値が違う場合を含む（Issue #8524 の受け入れ条件 1〜3）。
- どの状態からでも、PM が起動できる（pm-launch-self-recovery AC-001。死んだ予約、分からない予約、前の版の予約を入力にしたテスト）。
- PM の状態が、1 つの値として返る（4.5 節）。
- `pm.json` を読む箇所と書く箇所が、移行の取り込みのほかに無い。
- [host-verification] Windows の実機で、PM の Restart と再開が、複数のプロジェクトで使える。

### 7.4 段 3：実装エージェントのライフサイクル

範囲：ライフサイクルの口（4.5 節）。`gwt-agent/src/session.rs` の書き込み口の整理、窓とプロセスの起動・停止・回復（`pane.close`・`pane.recover`・`pane.health`）、Monitor から窓が立つまでの経路（2.3 節の順 3〜12）。

受け入れ条件の案：

- Monitor からの起動、人の操作による起動、復元が、同じ 1 つの入口を通る。入口は、モデル・推論・速度を受け取らない（launch-resolver AC-006）。
- 停止の要求は、期限の内に「止まった」か「止められなかった理由」のどちらかで終わる（テスト）。
- Restart に、返信なしで終わる経路が無い（テスト）。
- 同じ worktree に担当がいても、明示の起動が成功する。自動の補充は、同じ worktree に 2 人目を割り当てない。止めていた箇所と、変えた理由が PR にある（Issue #8527 の受け入れ条件 1〜3）。
- 起動時の復元が、「worktree あたり 1 セッション」を理由に担当を落とさない。同じプロバイダーの会話を二重に起動しない（C-9）。
- 成果物が原因の失敗でやり直したとき、次の起動の推論が前回と同じである。失敗の原因の分類表とそのテストがある。実行環境を自動で進めたことが PM に知らされる（Issue #8526 の受け入れ条件 1〜3）。
- 生死の判定が、段 2 と同じ 1 つの判定である。
- 動いている間の状態が、セッションごとに 1 か所にある。
- [host-verification] Windows の実機で、担当の起動・停止・Resume が、複数のプロジェクトで使える。

### 7.5 段 4：Agents 設定画面

範囲：`agents-surface.js`、`pm-settings-panel.js`、`settings-surface.js` の担当と PM の部分、`workspace_views.rs` の一覧を作る部分。新しい層の台帳の口と PM の口の上で作り直す。

受け入れ条件の案：

- 一覧が、台帳の口と、セッション記録の口の読み取りだけから作られる。PM の帰属の確認が失敗しても、一覧が出て、担当を登録できる（Issue #8533 の受け入れ条件 1・2・4）。
- Issue #8511、Issue #8512、Issue #8513、Issue #8514、Issue #8519、Issue #8520、Issue #8521、Issue #8523 の受け入れ条件を満たす。
- PM を登録済みの担当から選ぶ操作が無い。PM の設定が、ほかの担当と同じ設定の画面で開ける（agent-presets AC-014・AC-015・AC-016）。
- 担当の設定で、種類と熟練度を選べる（agent-presets AC-001、AC-005〜AC-008、AC-010〜AC-012）。
- 起動の導線に、その場かぎりでパラメーターを変える項目が無い（agent-presets AC-004）。
- プロジェクトの Stop が待っている間、何を待っているかが画面に出る。
- Issue #8506 の項目 6（時刻、改訂番号、担当 ID の書式）と項目 7（ステータスストリップのはみ出し、エラー件数の不一致）を満たす。この 2 つは、今ある Issue に切り出されていない。
- 文言は英語。dark と light の両方で、実際のブラウザーによる確認を通す。
- [host-verification] Windows の実機で、Agents 画面での登録が、複数のプロジェクトで使える。

### 7.6 段 5：旧のコードと旧の状態ファイルを消す

受け入れ条件の案：

- `pm_registry.rs` と `agent_registry.rs` の旧の経路が残っていない。`agent_registry_import.rs`、`machine_agent_settings.rs` の旧設定からの移行、`session.rs` の旧セッション向けの経路も残っていない。
- プロジェクトごとの `pm.json`、`agent-registry.json`、`agent-registry-sources/`、旧形式の控え、取り込みの状態のファイルを、アプリが作らず、読まない。残っているファイルは、起動時に片づける。
- `agent.registry.restore_schema3`、梯子の operation（`issue.monitor.tiers`・`issue.monitor.tiers.set`・`issue.monitor.tier.set`）、画面から送られていない `agent_roster` の操作（`Resize`・`SetPmEligibility`・`select_pm`）が無い。
- 別名（`pm.deregister`、`pm.stop` と意味の違う `pane.stop`）の扱いが決まり、実装されている。
- 旧のバイナリへ戻す操作（5.3 節の 5）が無い。

## 8. 保留した Issue の対応

Issue #8536 が「この書き直しに取り込む」とした Issue と、受け入れ条件を満たす段の対応である。

| Issue | 内容 | 満たす段 |
|---|---|---|
| Issue #8511 | Agents 画面の PM の状態を 1 つにまとめる | 4（状態を 1 つの値にするのは 2） |
| Issue #8512 | 重複した表示を 1 か所にまとめる | 4 |
| Issue #8513 | PM のプロファイルの表示と数値を実態に合わせる | 4 |
| Issue #8514 | 無効なボタンに理由を出し、唯一の PM の削除を無効にする | 4 |
| Issue #8519 | Agents の 2 つの入口の役割を分ける | 4 |
| Issue #8520 | PM のプロファイルの推論の欄を外す | 4（値の移行は 2） |
| Issue #8521 | PM・Monitor・プロジェクトの状態を 1 つの見え方にする | 2 と 4 |
| Issue #8523 | 端末全体の同時実行の上限をアプリ設定へ移す | 4（上限の正本は 1） |
| Issue #8524 | PM の設定を端末単位にする | 2 |
| Issue #8526 | 再試行を失敗の原因で分け、梯子を外す | 3 |
| Issue #8527 | 同じ worktree への 2 人目の起動を拒否しない | 3 |
| Issue #8535 | PM の Restart で前回の会話を再開する | 2 |

取り込みの際に、次の 3 点を直す必要がある。

- Issue #8514 の「唯一の PM の削除を無効にする」は、PM が専用に固定されると（C-2）、PM の行に削除の操作が無い形で満たされる。
- Issue #8513 は、特性と PM のプロファイルのどちらを優先するかを「オーナーの判断待ち」としている。Issue #8520 は、2026-12-10 の裁定で特性を正とすると書いている。段 4 の子 Issue では、Issue #8520 の記述に合わせる。
- Issue #8523 は、プロジェクトごとの固定の上限を戻すかどうかを、オーナーの裁定待ちとしている。段 4 の前に裁定が要る。

Issue #8533 は、今のコードで応急に直す。新しい層は、その受け入れ条件を保つ（段 2 と段 4 の受け入れ条件に入れた）。

## 9. 裁定待ちの一覧

| 番号 | 問い | 推奨 | 塞ぐ段 |
|---|---|---|---|
| D-1 | PM の行を一覧にどう出すか。PM の設定の既定値。初回セットアップで PM をいつ作るか | 先頭に固定の別枠で出し、削除と並べ替えの対象にしない。既定値は、熟練度が最上段、推論が高め。初回セットアップで 4 人の担当と同時に作る | 1、4 |
| D-2 | PM の自動起動と巡回間隔を、端末に 1 つにするか、プロジェクト単位で残すか | 「止めているか」はプロジェクト単位。自動起動と巡回間隔は端末に 1 つ | 2、4 |
| D-3 | PM のプロセスと会話は、端末に 1 つか、プロジェクトごとか | 窓口は端末に 1 つ。プロバイダーのセッションと PM worktree はプロジェクト単位 | 2 |
| D-4 | 候補プールの「候補」の読みと、並びの全部が使えないときの扱い | 候補は担当の実行環境の並び。全部が使えなければ開始待ち | 3 |
| D-5 | 同居のときの、記帳の権威のキー | セッションと割当の組 | 1、3 |
| D-6 | 復元のとき、PM が立ち上がらない場合 | 上限時間を置き、超えたら決定済みの割当は進める | 2、3 |
| D-7 | 「移行元の記録」の 2 つの仕様の扱い | 段 1 で新しい仕様を起こしてから、状態を変える | 1、3、5 |
| D-8 | PM のプロファイルがプロジェクトごとに違う場合に、どれを端末の設定に採るか | いちばん最近に PM が動いていたプロジェクトの値 | 2 |

D-1〜D-8 は、2026-12-11 に Issue #8536 の判断待ちとして登録した（D-5 と D-7 は 1 件にまとめた）。裁定が出たら、本書の該当する箇所を裁定の内容で書き換える。

ほかの仕様や Issue が裁定待ちとしていて、この書き直しが待つものは次のとおりである。

- 起動ウィザードの行き先（launch-resolver の未決事項 F15）。段 4。
- 権限スキップの今の値を引き継ぐか（launch-resolver の未決事項 F19）。段 1。
- プロジェクトごとの固定の上限を戻すか（Issue #8523）。段 4。
- agent-presets の「詳細（未確定）」のうち、種類と熟練度の組ごとの値、熟練度の 3 段の名前。段 4。

## 10. 確かめていないこと

- 12-11 の gwt.log の 451 件と、2.2 節の原因との突き合わせ。
- `OpenPmAgent` と `close_window` の、画面側の送信元。
- 持ち主の daemon が閉じている途中の Stop の待ちに、期限があるかどうか。
- `machine agent admission` のロックが、起動の経路のどこから取られるか。
- `workspace.ensure` と `execution.*` の側にある、同じ worktree に関する確認。
- `issue.monitor.schedule.*` と `issue.monitor.switch.*` が registry を書くかどうか。
- pm-agent、agent-windows-tabs-split、agent-management、work-session-continuation、launch-flow-responsiveness の、読んでいない条文。
- 旧のバイナリが、「移行済み」の印を見て読み書きを拒むかどうか（5.3 節の 3）。

どれも、該当する段の着手時に確かめる。
