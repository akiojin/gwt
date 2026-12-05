# 仕様カバレッジ対応表（gwt GUI モック最終版）

作成：2026-12-04（同日、第1弾・第2弾の実装を受けて (b) 解消を反映）。対象モック：`integrated-cc/mock.html`（生成元 `_src/`）。

## 母集団と分類の基準

- 母集団は2系統：**(S) 転記済み仕様ファイル136件**（`~/workspace/gwt-specs-work/specs/` の実ファイル数。両席の監査は135件で数えており、`gui/error-report-dialog-foreground` の1件が漏れていたため本表で補正した）と、**(R) #7007 設計正本の259項目**（`docs/design/issue-7007/README.md`）。画面仕様の大半は (R) 側にあるため、両方を母集団にする。音声入力（VOICE SPEC）は参照のみで実体ファイルが無く、どちらの母集団にも入っていない（未転記のまま。第3部に記録）。
- 分類（オーナー明言 2026-12-04 17:49 の厳密化）：**(a)** 画面で見れる仕様で、モックに対応する画面・機能がある（対応先を明記）／ **(a-)** 対応する画面・機能はあるが、仕様の一部が不足している（不足を明記。集計では (a) と分けて数える）／ **(b)** 画面で見れる仕様なのにモックに無い＝欠落／ **(c)** 画面では見れない仕様＝モックには入れないが設計としては必要（各行に設計の置き場を併記）／ **廃止** 後続の決定で廃止・置換されたもの（モックに入れてはいけない。欠落に数えない）。
- モックを「最終版」と呼ぶ条件は (b) が 0 件であること。今回の更新（第1弾・第2弾の実装で画面が14に増えたことを受けた再分類）で (b) は 0 件になり、最終版の条件を満たした（2026-12-04）。
- 照合のキー（ChatGPT 席の方法論）：画面名だけでなく「どの初期状態から入り、どの結果までたどれるか」の経路で照合する。各行の「入口→結果」にその経路を書く。
- 突き合わせの材料：Claude Code 席の監査（`~/workspace/gwt-design-review/audit-claude-code-seat.md`、135件の付録A）、ChatGPT 席の監査と135仕様の照合表（`~/workspace/gwt-design-review/chatgpt-artifacts/`）。今回の追加（エージェント登録・SPEC閲覧・アプリ設定）と欠落埋め5件（対話ターミナル・プロジェクト管理・エージェント手動起動・PM の面・課題詳細の PR 情報）は、監査時点の判定を本表で更新した。

## 集計

| 母集団 | (a) | (a-) | (b) 欠落 | (c) 画面に出ない | 廃止・置換 | 計 |
|---|---|---|---|---|---|---|
| (S) 転記済み仕様 | 25 | 78 | 0 | 26 | 7 | 136 |
| (R) #7007 項目 | 95 | 82 | 0 | 47 | 35 | 259 |
| 合計 | 120 | 160 | 0 | 73 | 42 | 395 |

- 上の数は、編集後の第1部・第2部の各行の分類セルを数えた実数（2026-12-04 再集計）。前回（(b) 61件）からの変化：第1部は b→a 15・b→a- 3・b→c 1、a-→a 2（core/frontend-shared-state-model、core/notification-error-bus）；第2部は b→a 38・b→a- 4。仕上げ（古い記述の追随、2026-12-04）で第1部 a-→a 1（pm/pm-agent）。

- (c) の各行には設計の置き場（仕様ファイル自体、および該当する場合は再構築計画・設計項目への参照）を併記した。置き場の併記率は第1部・第2部とも全行（(c) の全行に「置き場：」を記載）。
- (b) は 0 件。再分類の内訳は末尾の「(b) 残件の一覧」に記載した。面単位の不足（既存面の機能不足を含む）は第3部に別途まとめた。

## 第1部　転記済み仕様（136件）

| 仕様 | 状態・版 | 分類 | 入口→結果（対応先） | 備考・設計の置き場 |
|---|---|---|---|---|
| ci/pr-ci-throughput | current（OPEN、AC-001/004/005/007 未達）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/ci/pr-ci-throughput.md／仕様ファイルのみ（repo 固有の CI 政策）；rebuild-plan に CI 所要時間・required checks の扱いの記述が無い（§4.1 は件数予算テストを必須 CI に入れるとするのみで、CI 時間目標 AC-001〜005 との関係が未整理）＝計画の不足（低） |
| core/agent-backends-removal | current（撤去仕様）・v1 r3／current | 廃止 | モックに入れない（撤去済みであることが正） | 起動時の設定警告（AC-003）と「backend を無視して再開した」旨（AC-004）は、警告を出す場所（通知画面・ログ画面・設定）は用意された（2026-12-04）。この2つの警告の表示例そのものはモックに無い |
| core/agent-distribution-routes-and-setup | current（completed）・v1 r1／current | a | ツール画面の配布の節→ツールごとの配布状態（一致／不一致／競合／失敗）と次の手を表示 | 配布の失敗・不一致・競合を利用者が確認する場所として、ツール画面に配布の節を追加した（2026-12-04 解消） |
| core/agent-health-assessment-api | current（completed）・v1 r1／current | a- | モニター→セッションの状態と理由（なぜ止まっているか）を表示 | settled_idle 等の5分類の語彙そのものは未採用（第3部） |
| core/agent-interruption-lifecycle | current（OPEN）・v1 r1／current | a- | モニター＋ターミナル→一時停止／再開、停止中に入力すると同じ会話を再開 | Interrupted の詳細・Stop All・自動クローズ猶予の設定は未配置（第3部） |
| core/agent-tool-configuration | current（本文は後続決定で置換済み、再転記未了）・v1 r3／current | a | ツール画面のエージェント節→登録・使うツールと実行環境の変更（次回起動から反映・実行中は止めない旨を明示） | 仕様本文は後続決定（#7007 項目77）への再転記が未了（監査§4） |
| core/always-on-performance-measurement | current（completed、#4292 は IMPLEMENTATION-GAP、#5230 AC-2/3 未了）・v1 r1／current | a | 設定（サイドバー「この端末」）の「計測」タブ→常時計測の停止（kill switch）・保持期間・予算の上書き | 設定を独立画面化し「計測」タブを追加した（2026-12-04 解消） |
| core/auto-feedback-structured-reporting | current（OPEN、AC-001/007 未達）・v1 r1／current | a- | モニター「自動で開始（プロジェクト別オン／オフ）」が自動運用設定に近い；不具合の報告シートの送信履歴（送信済み／保留／不確実 Uncertain） | receipt 一覧は不具合の報告シートの送信履歴で解消（2026-12-04）。不足：自動運用設定の画面上の説明（安全な自動起票を含む）が無い |
| core/autonomous-execution-auto-merge | current（completed）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/autonomous-execution-auto-merge.md／仕様ファイルのみ；rebuild-plan §3.1「specs/ に触れる PR は auto-merge 対象外」と本仕様の「自動実行は CI 通過で自動マージまで完結」・autonomous-work-model FR-041（auto-merge ラベル既定付与）との例外規則が仕様側に無い＝… |
| core/autonomous-work-model | current（OPEN、Phase 12/14/15/16 未完）・v1 r1／current | a- | テーマ・課題（状態グループ・開始待ちの並び替え・今すぐ開始）＋モニター（自動で開始）＋検索画面「意味で探す」（関係の深い順・索引の状態） | Resolved(PR) 状態・NotReady／HoldExcluded の理由・単発起動は起動シートで一部対応。Kanban は未配置（第3部） |
| core/backend-reliability | current・v1 r3／current | a- | データ状態の「取得失敗」帯（プロジェクト単位）のみ；health surface・強制解放はなし | 不足：actor・bridge・資源水位・強制回収記録を見る health surface が無い；保持状態（claim/window/generation/delivery）の強制解放操作が無い |
| core/board-entry-domain-api | current（completed）・v1 r1／current | a- | 掲示板「新しい投稿」・返信（置き換え：Board ウィンドウ→掲示板＝Discussions） | 不足：空本文（空白のみ）時に送信できない表示が棚卸しに無い |
| core/board-remote-discussion-sync | current（completed、ただし DECISIONS と前提が異なる）・v1 r1／current | a- | 掲示板→取得元（Discussions）の表示と送信待ちの預かり | 仕様側はローカル正本の前提のままで変更要求が未起票（監査§4-6）。Discussion へのリンク・カテゴリー設定は未配置 |
| core/bookkeeping-delivery-cycle-break | current（completed）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/bookkeeping-delivery-cycle-break.md／仕様ファイルのみ；rebuild-plan §5.2 の Work イベント絞り込み・§4.1 状態台帳で、記帳 shard と製品パスの分類（1箇所集約）を維持する条件が書かれていない＝計画の不足（低） |
| core/browser-check-preflight-hook-diagnostics | current（completed）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/browser-check-preflight-hook-diagnostics.md／仕様ファイルのみ；検証基盤（hook 診断・verify.run）を再構築でそのまま継承するか計画に記述なし（下記の検証基盤の不足に含む） |
| core/canonical-verification-throughput | current（OPEN、AC-6405 未了）・v1 r1／current | a- | モニター「共有資源の行」、課題詳細「共有資源（使用中／待ち）」 | 不足：共有資源の待ちについて、待機理由・経過時間・待機上限・順位（何番目か）・スロット数（N=4）・推定残り時間が無い（使用中／待ちの区別のみ） |
| core/clean-environment-bootstrap | current（v1 r4。FR-001・FR-005／AC-001・AC-002 は範囲外と確定、有効は FR-002〜004／AC-003〜006）・v1 r4／current | a- | ツール・アカウント・実行環境の「ツール」（使用中・最新・更新、ツールを導入シート）；サイドバー PM カード（常に稼働中）；課題詳細・モニターの起動エラー行（何が・影響・次の3点）；アカウント追加ウィザードの本体の確認（未導入なら「導入する」）；初回セットアップ | 「未導入」状態と導入の導線は、アカウント追加ウィザードの本体の確認ステップ（未導入なら「導入する」）とツールの導入で解消（2026-12-04）。不足：導入・更新が拒否される場合の理由と解除手順の表示が無い（FR-002／AC-003）；PM カード・モニターの PM 行に「未設定（エージェント未導入）」状態が無い（初回セットアップで PM の指名が必須になり、PM が起動できないときの案内は設定「あなたの PM」に出るが、未設定の見え方そのものは無い）（FR-003／AC-004）；起動エラーの「次にすること」にインストールコマ… |
| core/codebase-cleanup | current（完了済み：FR-001〜005 は PR #3025、FR-006〜009 は #4136 follow-up）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/codebase-cleanup.md／仕様ファイルのみ；計画側の不足なし（完了済みのリファクタリングで、再構築の受け入れ条件に関わらない） |
| core/coordination-domain | current・v1 r1／current | a- | 掲示板の「送信待ち（outbox）」表示（掲示板正本＝Discussions、ローカルは送信待ちと読み取りキャッシュ） | 不足：送信待ちはあるが、「競合（conflicted）」状態の表示が無い（FR-066）；送信状態（送信待ち／競合／送信済み）と起点（worktree origin）での絞り込みが無い（FR-066／AC-002）；送信済みの記録から該当する投稿（Discussions）へ移動する導線が無い（FR-066）；古い画面からの操作が拒否されたときの… |
| core/critical-path-test-infrastructure | current（完了済み、PR #3025）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/critical-path-test-infrastructure.md／仕様ファイルのみ；計画側の不足なし（完了済みのテスト基盤。段0 の物差し整備 §4.1-3 とは別物で、再構築の前提として残る） |
| core/custom-agents-removal | current（削除系）・v1 r3／current | 廃止 | モックに入れない（撤去済みであることが正） | 削除された面（任意 CLI コマンドの登録）は現行モックに残っていない。監査時点で導入候補に残っていた Gemini CLI は今回除去済み（Gemini は #4660 で撤去済み） |
| core/execution-gate-removal | current（FR-003 は 2026-10-01 改訂後の文面）・v1 r1／current | a- | 課題詳細の操作（今すぐ開始・再試行・一時停止・再開）；モニターの「自動で開始」；プロジェクト設定シート（同時実行上限の編集）；モニターのセッション詳細；起動エラー行 | 同時起動数の上限はプロジェクト設定シートで編集可能になった（端末全体の上限を併記、超えると理由を表示。2026-12-04 解消）。不足：枠の使用数（生きている起動だけを数えた占有数／上限）が見えない（FR-003／AC-009）；起動時の復元サマリ（復元件数・skip 理由）を見る場所が無い（#4305）；セッション詳細に「復元由来・復元時刻」が無い… |
| core/frontend-protocol | current（旧キャンバス型 GUI の wire 契約。memo は #2016 で除去）・v1 r1／current | a- | 全14画面（プロジェクトの開く／閉じる／追加・ターミナル入力を含む）；ホームの添付（チップ表示・取り消し可、画像は会話にサムネイル） | エージェント（PM）へのファイル添付・画像貼り付けはホームの添付で解消（2026-12-04）。不足：添付の送信中の進捗・失敗の表示は無い |
| core/frontend-shared-state-model | current（Issue open、AC-013・AC-015〜021 未達）・v1 r1／current | a | サイドバーの件数バッジ、ヘッダーの対応待ち件数と通知のベル（未読バッジ）、通知画面、モニター概要、止まっている理由、掲示板の「報告」タブ（PM レポートの読み取り） | 不足だった通知の集約面（通知一覧）は通知画面で解消し、残る不足が無いため 2026-12-04 に a- から a へ上げた |
| core/frontend-structure-improvement | current（v1 完了、全面分割 v2 は対象外のまま close）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/frontend-structure-improvement.md／仕様ファイルのみ；enum の wire 値を Rust から生成して JS が参照する契約（FR-001〜003）を新 GUI でも引き継ぐかが計画に無い（新 GUI のフロント基盤の節が無いことの一部） |
| core/github-api-budget | current（Issue open、#6877・#6954 は運用受け入れ未完）・v1 r1／current | a- | モニター概要・自動で開始；課題詳細の「今すぐ開始」；ツール・アカウント画面の使用量メーター（AI 提供元のみ） | 不足：GitHub API の予算（残量・消費の内訳・backoff 中の理由と解放時刻）を出す場所が無い（FR-007／FR-5603-3）；backoff 中に「今すぐ開始」を押したときの「再開予定時刻」の応答表示が無い（FR-006）；Issue キャッシュの更新停滞の表示が無い（FR-007）；ThrottlePolicy と PR 情… |
| core/gwt-cli | current（US-14・FR-093〜101 は #2920 へ移管）・v1 r1／current | a- | モニターのセッション状態（実行中・入力待ち・判断待ち）；検索画面（範囲9種・文字列／意味の切替）；設定「システム」のトレイのメニュー例（「終了」項目） | 横断検索（FR-107／FR-108）は検索画面で解消、アプリの終了はトレイのメニュー例に「終了」項目として表現した（2026-12-04）。不足：終了中の表示は無い（FR-102〜105。トレイ側 #2920 の扱いなら不要、低） |
| core/gwt-feedback-reporting-path | current・v1 r3／current | a | 設定「一般」の不具合の報告／モニターの起動エラー行／モバイルの「その他」→不具合の報告シート→送る内容のプレビュー→「承認して送る」→送信履歴（送信済み／保留／不確実 Uncertain）に増える | 送信プレビューと承認の面を不具合の報告シートとして追加した（入口3か所）（2026-12-04 解消） |
| core/gwtd-help-catalog-generation | current・v1 r2／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/gwtd-help-catalog-generation.md／仕様ファイルのみ；計画に置き場が無い（ヘルプ⇔カタログ一致の CI 検査は §3.1 の spec-validate と同種の機械検査だが、計画の CI 検査は仕様ファイル側のみ）；中核外の CLI 保守として後段・周辺領域に位置づける記述が要る |
| core/heavy-verification-serialization | current・v1 r1／current | a- | モニターの共有資源の行（使用中／待ち）；課題詳細の共有資源（使用中／待ち） | 不足：待ち順位・推定待ち時間・保持者が出ない；検証記録の状態（中断＝void／deferred）を失敗と区別して示す箇所がない；違反の通知がない；「警告のみ／ブロック」の設定項目がない；混雑記録を見る場所（エラー一覧）がない |
| core/hermes-agent-alignment | current・v1 r1／current | a- | ツール画面（Hermes の行はない）；実行環境（名前・経路・モデル・使う／使わない）；課題の「開始待ち」グループ | 不足：Hermes がツール・実行環境の一覧にない；エージェントごとの起動オプション（Provider／Profile／toolsets／skills／max-turns／safe-mode と注意文）を見る・設定する面がない；未設定案内とセットアップ導線がない；「対応する provider がないため開始待ち」という理由の表示例がない |
| core/hermes-llm-endpoint-selection | current・v1 r3／current | a- | 実行環境（名前・経路・モデル、追加・編集なし）；モニターの「自動で開始」（オン／オフと同時実行数の表示のみ）；モニターの起動エラー行 | 不足：起動プロファイル（エージェント＋Provider＋Model の組）の一覧・登録・編集がない；Provider 定義（エンドポイント URL、API キー、モデル）の追加・編集・切替の面がない；API キーを伏せ字で示す形がない；「Provider が見つからない」起動エラーの理由の表示例がない |
| core/hook-forward-bridge | current・v1 r1／current | a- | モニターのセッション行・詳細（状態・理由・トークン/分）、出力の末尾 | 不足：なし（状態表示の材料なので、既存の状態欄で足りる） |
| core/intake-lane-removal | current・v1 r1／current | 廃止 | モックに入れない（撤去済みであることが正） | 削除された面は新モックに残っていない（Intake の入口やレーン語彙はない）；worktree の形態（使い捨て／ブランチあり／不明）を示す箇所がない（ブランチ・worktree の表示はブランチ画面として 2026-12-04 にできたが、形態の区別は出していない） |
| core/launch-flow-responsiveness | current・v1 r1／current | a- | プロジェクト画面→開く／閉じる／追加（最近使ったもの）。モニター「エージェントを起動」→起動。検索画面→文字列で探す／意味で探す（索引の準備中・作成中・取得できない範囲の明示）。ターミナル→停止中のセッションへ入力すると同じ会話を再開 | 起動ウィザードの送信中・失敗の表示、意味検索の劣化時の無言再試行（振る舞いの詳細。画面は索引の状態と「探せていない範囲」の注記まで）、Resume の可否表示は未配置（第3部） |
| core/monolith-file-decomposition | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/monolith-file-decomposition.md／仕様ファイルのみ（完了済みのリファクタリング）。計画側の不足なし（再構築で対象ファイル自体が置き換わる） |
| core/notification-error-bus | current・v1 r1／current | a | 通知画面（ヘッダーのベル）→起動エラー・使用量の上限などを「情報」として集約；取得失敗の帯（プロジェクト単位の1行表示）は画面内の即時表示として併存 | 仕様の「通知センターに集約」は通知画面を正として解消した（監査 A8 の裁定事項は、帯を仕様に合わせるのではなく通知画面を設けることで決着）。残る不足が無いため 2026-12-04 に a- から a へ上げた |
| core/opencode-agent-alignment | current・v1 r1／current | a- | ツール画面の「ツールを導入（Gemini CLI／OpenCode）」；アカウント（提供元・サインイン状態・追加） | 不足：model の自由入力がない；OpenCode の未設定検知と、セットアップ（pane で auth login を実行）の導線がない（ターミナルの面自体がない）；起動失敗のエラーから導入へつなぐ導線がない；Resume／Continue の操作がない |
| core/per-project-supervisor-isolation | current・v1 r1／current | a- | 取得失敗の帯（1プロジェクトだけ取得できない、30秒ごと再試行）；対応待ち（needs_human） | 不足：「監督が止まった」状態を「取得失敗」と区別して示す表示がない；孤児 supervisor の一覧と回収の操作がない；Wedged 状態の表示と、再起動の確認ダイアログ（診断保存済みであることを含む）がない；scope つきのエラー一覧がない；アプリの終了（Quit）操作がない |
| core/performance-improvement-program | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/performance-improvement-program.md／仕様ファイル＋rebuild-plan §2.1・§4.1（段0の計測）。再構築後も計測と改善を回し続ける運用（FR-006）の置き場がない。AC-009 の 100ms と launch-flow NF-001 の 30ms が食い違っている |
| core/post-restart-session-authority | current・v1 r1／current | a- | モニターの起動エラー行（理由・再試行） | 不足：エラー一覧の面がない（notification-error-bus 側の不足と共通）。モニター行の理由は対応済み |
| core/pr-lifecycle-monitoring | current・v1 r1／current | a- | 課題詳細の「プルリクエスト」節→CI・レビュー・マージ可否・SHA・試行回数・自動マージの切替 | 失敗したジョブ／テストの内訳・close 候補の提示は未配置（第3部） |
| core/process-env-thread-local-seam | current・v1 r3／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/process-env-thread-local-seam.md／仕様ファイルのみ。計画側の不足なし（AC-9 は実際のエージェント窓での検証を要求しており、§1.2 の「実物で確認」と整合する） |
| core/project-data-directory | current・v1 r1／current | a- | プロジェクト画面→開いているプロジェクトと最近使ったものを表示し、開く／閉じるで状態が変わる | 再起動を跨ぐ復元そのものはモックの対象外（リロードで初期化）。session.json を正本に残すかは計画側の未決（監査 P14） |
| core/project-memo-store | retired・v1 r1／retired | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/project-memo-store.md／仕様ファイルのみ。rebuild-plan §5.6 の後方互換読みで足りる。不足なし |
| core/project-per-browser-tab | current・v1 r1／current | a- | プロジェクト画面→開いているプロジェクトの一覧・状態・閉じる（確認つき）・再度開く | ブラウザタブ分離そのものは製品構造（画面では再現しない）。「1タブ1プロジェクト」と共通 PM・全体表示の衝突は計画側の裁定待ち（監査 P3） |
| core/runtime-daemon | current・v1 r1／current | a- | モニター（概要4値、セッション一覧の状態・理由）、共通の骨組みのデータ状態（取得失敗の帯） | 不足：状態語彙で Not Started と Idle を区別していない（モックは run／wait／decide／input／paused／env 等で、「待機中」は割り当てのないエージェントの名簿にしか使っていない）；gwtd に接続できない／版が合わないときの全体表示（原因・期待版・回復操作）が無い。取得失敗の帯は「プロジェクト1件が取得… |
| core/self-improvement-feedback-loop | retired・v1 r1／retired | a- | 掲示板（「報告」の種類）、テーマ・課題（PM が起票した課題） | 不足：なし（削除された Improvement Inbox はモックに無い。代わりの経路は掲示板の「報告」で見られる） |
| core/settings-and-profiles | current・v1 r1／current | a | 設定画面（サイドバー「この端末」→設定。タブ8つ：一般／あなたの PM／ワークツリー／エージェント／環境プロファイル／AI／計測／システム）で変更し、その場で保存・再起動なしで反映（セッションの環境は次回の起動から）。環境プロファイルは作成・切替・削除（default は削除不可）・環境変数と無効化の CRUD・実効環境の説明。PM の設定は「あなたの PM」タブ、Issue Monitor の調整値はプロジェクト設定シートの「詳細設定（Issue Monitor）」 | 不足なし（2026-12-04 実物で再確認：PM の設定・Issue Monitor の設定区分は上記の場所に配置済み） |
| core/setup-prerequisites-discoverability | current・v1 r3／current | a- | 初回セットアップの「前提の確認」ステップ（ツール・Git・GitHub の有無を一覧し、GitHub はその場でサインイン）→アカウントとエージェント→PM の指名。ツール・アカウント・実行環境の「ツール」（導入・更新）、アカウント追加の中でのツール導入。PM を起動できない状態は PM カードの「起動できません」と設定→「あなたの PM」の案内（モック操作の帯「PM の起動失敗」） | 不足：前提の確認でツールが「見つかりません」のときの導入手順・導線が無い（GitHub 以外の行に次の手が無い）；ツール導入の失敗表示（原因と次の一手）が無い（モックの導入は常に成功する。ツール画面の配布の節が出す失敗と次の手は、スキル・フック・指示文の配布の失敗であって、ツール本体の導入の失敗ではないため代わりにならない）；PM の起動失敗はアカウント起因の一時的なものだけで、エージェント CLI が無いことによる失敗は出せない |
| core/spec-management | current・v2 r1／current | a | 仕様画面→一覧（領域・検索）・詳細（目的・FR・AC・NF・版・出典 Issue・依存）。課題詳細の「仕様」節→出典仕様の版へ遷移 | ピン留め（版／コミット）の記録自体は tasks 側の扱いで、画面は版の表示まで |
| core/spec-structured-schema-domain-api | current・v1 r1／current | a- | 仕様画面→構造化された FR／AC／NF をそのまま表示 | 整合検査そのものは内部（仕様ファイル＋再構築計画 §2.5） |
| core/team-development-gex | current・v1 r2／current | c | 画面に出ない（後段・留保） | 端末を跨ぐチーム開発（GEX）は DECISIONS で後段・留保と決定済み（`~/workspace/gwt-design-review/DECISIONS.md`）。単一端末のモックには入れない。置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/team-development-gex.md／DECISIONS の留保／rebuild-plan の後段・周辺領域（2026-12-04 に b から c へ再分類） |
| core/terminal-execution-successor-path | current・v1 r1／current | a- | テーマ・課題の詳細（操作：再試行、一時停止、再開）、モニター（起動エラーの再試行） | 不足：終了の種別（完了／失敗／中断／破棄）と破棄理由が出ない（状態グループに「破棄」が無い）；完了・中断した課題を「やり直す（後継を起動）」操作と、できない場合の理由が無い；試行の連鎖（元の実行→後継）の履歴が無い |
| core/test-hygiene-gates | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/test-hygiene-gates.md／仕様ファイルのみ（CI ゲート、完了済み）。**計画の不足**：再構築のコードにも既存の衛生ゲートと flake 検出ジョブを適用することが、§2 の共通の受け入れ基準に書かれていない（§4.1 の件数予算テストとは別物） |
| core/test-wall-clock-dependency-elimination | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/core/test-wall-clock-dependency-elimination.md／仕様ファイルのみ（open。AC-001・002・003・005 は未達）。**計画の不足**：上の行と同じ。未達の AC を再構築の中で誰が持つかの置き場が無い |
| core/tray-only-browser-front-door | current・v1 r1／current | a | 設定「システム」タブ→トレイのメニュー例（項目・判断待ち件数バッジ・バッジ表示トグル）、ログイン時に開く（OS 照会中→失敗→「もう一度試す」で成功）、ログへの導線、モバイルの接続（ペアリングコード・接続中の端末・失効）。版とリリースノートはリリース画面 | トレイ自体は OS 側の表示のため、設定の中のメニュー例として表現した（2026-12-04 解消） |
| core/usage-threshold-removal | current・v1 r1／current | 廃止 | モックに入れない（撤去済みであることが正） | 撤去された入力欄はモックに無い（よい）。説明文は「戻る時刻まで使わない」だけで、「拒否されたら次のアカウント／実行環境へ切り替える」ことが書かれていない；使用量メーターにしきい値の目盛りを付けないこと（注意点） |
| core/work-item-model-unification | current・v1 r1／current | a- | テーマ・課題＋仕様画面→課題詳細に出典仕様と版を表示 | 「Issue に plan／tasks が揃うまで実装しない」は再構築計画側の未整理（監査 P13） |
| core/work-stall-elimination | current・v1 r1／current | a- | 共通の骨組みのデータ状態（読み込み中、取得失敗、再試行）、テーマ・課題（50件ずつ表示）、掲示板、モニター（起動エラーの再試行） | 不足：課題読み込みの「遅い」途中状態（5秒）と上限エラー（60秒）、その後の自動復帰がデータ状態に無い；起動エラーの再試行が試行を消費しないことと、未送信 prompt・provider 診断の閲覧が無い；PM Reports の面は無い（PM レポートの面の不足は別の仕様の担当でも挙がる見込み） |
| git/git-view-branch-linkage | current（US-2 の差分・コミット閲覧は 2026-07-31 の superseding note で GUI に無いと記録）・v1 r1／current | a | ブランチ画面（サイドバー「この端末」）→「この端末のローカルリポジトリ」の明示、ブランチ一覧（追跡先との差・課題番号リンク）、ワークツリー一覧（片付け可否＋理由つき無効、片付けで消える） | ブランチ・ワークツリーの面を追加した（2026-12-04 解消）。差分・コミット閲覧は superseding note どおり GUI に置かない |
| git/github-issue-pr-browsing | current（PR ダッシュボード US-3 は develop で無効化済み、FR-019/020 等は #3273 FR-008 が優先、という差異注記あり）・v1 r1／current | a- | 課題詳細の PR 節（要約のみ） | GUI 内の PR 一覧・詳細ブラウザは撤去済み（第4部）。PR ダッシュボード AC との整理は仕様側の課題（監査§4-5） |
| gui/agent-color-coding | current（FR-010・シナリオ5の Custom agent は #7026 で除去済み）・v1 r1／current | a | モニターのセッション行・掲示板の記録者・課題詳細・エージェント一覧→ツール種別を色ドット＋種別名で表示（4面で統一） | 色と文字の両方で見分ける表示（AC-006/011）を追加した（2026-12-04 解消） |
| gui/agent-windows-tabs-split | current（open、改訂継続中。AC-010 取り下げ、AC-041/055 の一部廃止、AC-068 改訂）・v1 r1／current | a- | モニター（セッションのタブ相当の一覧と詳細）＋ツール画面のエージェント節 | 自由配置の窓は撤去済み（第4部）。担当別の履歴は未配置（第3部） |
| gui/board-threading-and-providers | current（completed。Board remote provider #2963 は not planned）・v1 r1／current | a- | 掲示板→課題に紐づく投稿とスレッド表示 | 自分宛（For you）の絞り込み・未読バッジ・結論記録の操作の一部は未配置（第3部） |
| gui/board-window | current・v1 r1／current | a | 掲示板→報告／疑問／所見の投稿・返信・結論の記録、送信待ち（outbox）の表示。正本は GitHub Discussions（2026-12-04 決定） |  |
| gui/canvas-window-usability | retired（2026-10-05 PM 裁定。US4 の FR-014〜019 は着地済みで生存、FR-020〜022 は #5033 が owner）・v1 r1／retired | a- | モニター（セッション一覧）；狭幅はモバイル表示 | 不足：キャンバス部分は不要でモックに残っていない（問題なし）；キーボードでのエージェント巡回（稼働優先の順）が無い（FR-014〜016、AC-013〜015） |
| gui/console-window | current（ただし #4174 で Console 面は製品から撤去済み。現行の到達可否は file-tree-console-surface-removal が正本）・v1 r1／current | 廃止 | モックに入れない（撤去済みであることが正） | Console 面は撤去済みで不要；起動失敗時に、起動コマンドの出力と終了コードを出力の中で読める表示と、診断のコピーが無い（FR-013/014/016、AC-021/023） |
| gui/file-tree-console-surface-removal | current（完了、PR #5572 で配信済み）・v1 r1／current | 廃止 | モックに入れない（撤去済みであることが正） | 撤去面が残っていないことは確認（問題なし）；撤去の代わりに必要な「PR 番号と GitHub で開くリンク」が課題詳細に無い（FR-009） |
| gui/gui-full-refresh | current（open。設計正本は docs/design/issue-7007、言語前提は DECISIONS と食い違い）・v1 r1／current | a- | 全14画面（ホーム／対応待ち／テーマ・課題／モニター／掲示板／仕様／通知／検索／プロジェクト／ブランチ／ログ／リリース／ツール・アカウント・実行環境／設定）＋初回セットアップ | AC-009（UI 文言は日本語）は DECISIONS（製品は英語のみ）と食い違う（監査§4-4）。不足の内訳は第2・3部 |
| gui/gui-react-rendering-migration | current・v1 r3／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/gui/gui-react-rendering-migration.md／FR-001〜010（React 19・ビルド工程・埋め込み・島・命令的ホスト・lint・ライセンス検査）は仕様ファイルのみ；計画にフロントエンドのビルド工程（Node、5ターゲット＋MSI＋macOS の配布、ライセンス・脆弱性検査）と描画層移行の位置づけが無い（§3.3 の SQLite 確認の… |
| gui/issue-kanban-queue-surface | current（完了クローズ。AC-L1〜L3 は artifact 上未チェック）・v1 r1／current | a- | テーマ・課題→キューの状態・順序・先頭へ移す・今すぐ開始 | 開始待ちから外す（未投入へ戻す）操作は未配置（第3部）。カンバンは独立画面にしない決定どおり |
| gui/issue-window-primary-surface | current（completed、2026-09-21 クローズ）・v1 r1／current | a- | テーマ・課題（行の状態グループ、詳細の担当・状態・理由、操作）；モニター（詳細の出力末尾） | 不足：窓の自動表示は新設計に窓が無く置き換え済み；課題詳細で担当の出力（読み取り専用のライブ表示）が見えない（FR-007、AC-002/003）；そこから入力可能な端末へ移る導線が無い（FR-010、AC-004）；課題の PR 番号・PR 状態が無い（FR-012、AC-008）；作業の続行・過去セッションの再開・cleanup が無い（F… |
| gui/issue-window-sole-work-surface | current（not_planned クローズだが正本。実装は #4082 が段階的に）・v1 r1／current | a- | テーマ・課題（状態グループ＝対応待ち/エラー/実行中/止まっている/開始待ち/完了、件数）；モニター（自動で開始・同時に N は表示のみ）；ブランチ画面（ブランチの進み／遅れ・ワークツリーの片付け。FR-003/003a、AC-003 に対応） | 不足：区分と件数はモックで対応；課題詳細に操作できる端末が無い（FR-005、AC-005）；他ホストで稼働中（remote）の区分が無い（FR-007）；課題に紐づかない作業の開始と resume picker が無い（FR-009/010、AC-0… |
| gui/knowledge-bridge-window | current（FR-036/037・AC-025〜027 は #3273 FR-008 へ supersede。FR-001〜012・AC-001〜010・NF-001〜003 は本文欠落）・v1 r1／current | a- | 仕様画面（読み取り専用）→段階のドラッグ変更は置かない | ドラッグによる段階変更は仕様 PR のマージで確定する方式と食い違うため読み取り専用に置き換え（監査§4-8） |
| gui/launch-wizard | current・v1 r1／current | a- | モニター「エージェントを起動」→エージェント／対象（単発・課題）／実行場所（Host・Docker）／ブランチ（新規・既存）を選んで起動し、セッション一覧に増える | 3段ウィザード・起動候補（Candidates）管理・前回設定で起動は未配置（第3部） |
| gui/logs-window | current・v1 r1／current | a | ログ画面（サイドバー「この端末」）→プロジェクト／端末全体の切替、プロジェクト選択、レベル・文字列の絞り込み、終了コード表示、「診断をコピー」「診断を書き出す」 | ログ・診断の面を追加した（2026-12-04 解消） |
| gui/memo-window | retired・v1 r1／retired | 廃止 | モックに入れない（撤去済みであることが正） | なし（削除された面がモックに残っていないことを確認。メモ機能の再導入は原典が「責務分担を再検討して新 owner SPEC を作る」と指示しており、モックに足す対象ではない） |
| gui/mobile-remote-access | current・v1 r1／current | a | 設定「システム」タブのモバイルの接続→ペアリングコード・接続中の端末・失効。モバイル幅（390）では下部ナビ＋「その他」から画面一式に到達 | モバイル接続（ペアリング・失効・接続状態）の面を追加した（2026-12-04 解消） |
| gui/notification-toast-center | current・v1 r1／current | a | ヘッダーのベル（未読バッジ）→通知画面→3分類（判断／完了報告／情報）のタブ・今日／昨日のグループ・未読ドット＋太字・「すべて既読にする」。操作の結果はトースト | 通知センター（ベル・未読・履歴）を追加した（2026-12-04 解消） |
| gui/operator-design-system | current・v1 r1／current | c | 画面に出ない（設計トークンと部品の仕様） | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/gui/operator-design-system.md ＋モックの .interface-design/system.md（対応づけは監査 B24） |
| gui/operator-ui-refinement | current・v1 r1／current | c | 画面に出ない（UI 改善の設計） | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/gui/operator-ui-refinement.md ＋ .interface-design/system.md |
| gui/profile-window | current・v1 r1／current | a- | ツール画面の設定節「環境プロファイル」→一覧・切替・追加・削除（default は削除不可、アクティブ削除で default へ戻る）・変数の追加／削除 | Mode（Use OS／Override／Disabled）の3値グリッドと Result 列、名前変更・説明変更、設定ファイル破損時の通知は未配置（第3部） |
| gui/project-tab-management | current・v1 r1／current | a- | プロジェクト画面→一覧・追加（フォルダ／GitHub）・最近使ったもの・閉じる／開く |  |
| gui/release-notes-window | current・v1 r1／current | a | リリース画面（サイドバー「この端末」）→「更新を確認」→更新があります（9.5.0）→適用シート（稼働中は「一時停止して今すぐ適用」の選択肢、既定は次回起動時に回す旨の理由つき無効）→適用後に版が 9.5.0 になりログに記録。リリースノートは版ごとに行を開く | リリースノートと更新の面を追加した（2026-12-04 解消） |
| gui/repository-browser-window | current（差異注記：Branches window の mount は 2026-07-28 時点で到達不能、cleanup は Work surface 経由で存続、完成か削除かは未決）・v1 r1／current | a- | ブランチ画面→ブランチ一覧・ワークツリー一覧と片付け、読み取り専用のファイル閲覧（ツリー＋本文） | 不足：独立ウィンドウではなく、ブランチ画面内の読み取り専用ファイル閲覧として内蔵した（2026-12-04 に b から a- へ） |
| gui/runtime-health-status-strip | current（2026-06-20 Done）・v1 r1／current | a | 全画面共通フッターの稼働指標の帯→gwt／gwtd の CPU・メモリ、キューの件数→「詳細」でプロセス表（並べ替え・単位の注記・セッション行からモニターへ）。モバイルでは URL・キュー・詳細のみ | 負荷の短い表示と詳細を追加した（2026-12-04 解消） |
| gui/server-url-surface | current（基底形の Status Strip URL セルは Amendment で撤去。現行は tray の Open in browser／Copy URL (<url>)、gwt open、headless 出力）・v1 r1／current | a | 稼働指標の帯→サーバーの URL とコピー | サーバー URL の表示とコピーを帯に置いた（2026-12-04 解消） |
| gui/settings-agent-management-surface | current（PR #5269 で配送済み）・v1 r1／current | a | ツール画面→サポートツールの catalog（導入済み／未導入・版・導入／更新・自動更新は既定オフで次回起動時のみ）と、エージェント節・設定節 |  |
| monitor/agent-tier-auto-selection | current（PR #5454 で配送済み）・v1 r1／current | a- | 課題詳細「実行環境」、モニターのセッション行（エージェント名）は近いが段の概念なし | 不足：課題詳細・セッション詳細に起動段／着地段／試行回数（段に数えない分を含む）が無い；Issue 単位の段の上書き（auto 解除と段指定）が無い；段の列の確認・編集と着地率が無い（不足一覧 11〜13） |
| monitor/agents-never-stop | current（#5876 束ね役、open）・v1 r2／current | a- | 課題の状態グループ（対応待ち／エラー／実行中／止まっている／開始待ち）と詳細（エラーの3点・理由・共有資源 使用中／待ち）；対応待ちの単一キュー（おすすめ1つ）；モニターの状態・理由；掲示板の報告 | 不足：「前提不足で開始できない（admission 除外）」状態と除外理由が課題一覧・詳細に無い；gwt 本体の更新待ち（保持者・版・開始時刻）の表示が無い；共有資源の待ちに待ち時間と上限が無い（不足一覧 14〜16） |
| monitor/design-phase-agent | current（Issue は open、AC-010〜022 未チェック）・v1 r1／current | a- | 対応待ちの判断カード（選択肢・おすすめ・自由記述）が FR-003／AC-018 の判断点を受けられる；課題詳細の「本文」（GitHub Issue の本文）と「コメント」（一覧・投稿）で設計対話の履歴を見られる | 不足：設計技法カタログ／skill 一覧を見る場所が無い；PM のレポート面が無く設計確定の報告を見る場所が無い（不足一覧 17〜19） |
| monitor/issue-auto-improve-monitor | current（Monitor エンジンの owner）・v1 r1／current | a- | モニター（概要4値、セッション一覧、起動エラー行の再試行、自動で開始＝プロジェクト別オン／オフ・同時 N は表示のみ、セッション詳細＝一時停止／再開・出力の末尾・出力をすべて見る（読み取りのみ））；課題（状態グループ、開始待ちの並び順、先頭へ移す、まとめて先頭へ、エラーの3点）；トースト | 不足：同時起動数の編集不可；起動プロファイルの保存・未保存表示・Start 不可理由が無い；Launch/Monitor/Autonomous の設定パネルが無い；権限準備の状態が無い；明示キューの積む／外す・未投入件数・自動補充が無い；他端末保持（blocked-by-claim）の状態が無い；依存・バンドル・循環警告が無い；最近の出来事の履… |
| monitor/issue-monitor-autonomous-mode | current（autonomous eligibility・強ゲート・retry/NeedsHuman・資源上限・completion policy の owner）・v1 r1／current | a- | モニター「自動で開始」→プロジェクト別のオン／オフ。同時実行上限は表示 | 無人マージの kill switch・上限の編集・配送とゲートの内訳は未配置（第3部） |
| monitor/issue-monitor-history-separation | current（#7575）・v1 r4／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/monitor/issue-monitor-history-separation.md／計画 §2.2（4種別を全履歴の読み書きから外す、10倍規模、250ms 予算、reopen 判定一致、中断後再開）と §5.2 の受け入れ条件に明記、旧 binary への戻しは §5.6。計画側の不足なし |
| monitor/launch-profile-candidate-pool | current（completed）・v1 r1／current | a- | ツール画面「実行環境」（名前・経路・モデル・使えるアカウント数・使う／使わない）と「アカウント」（使用量メーター）；セッション詳細「実行環境」 | 不足：候補（実行環境）の追加・編集が無い；preflight 除外の理由表示が無い；起動ごとの選択記録（候補・時刻・結果）を見る場所が無い；選択基準の設定が無い（不足一覧 39〜41） |
| monitor/observability-live-metrics | current（#7524）・v1 r4／current | a- | モニターの「共有資源の行」と課題詳細「共有資源（使用中／待ち）」が検証の占有を示す | 不足：検証容量の数値（容量・実行中・空き）が無い（不足一覧 42）；Cost／Landed PRs はモックに無く、無いことが決定に基づくかが不明（[P]8） |
| monitor/review-window-launch-failure-visibility | current（PR #7061 で配送済み）・v1 r1／current | a | モニター：起動エラーの行（再試行つき）、概要の「起動エラー」件数、行の役割・課題・理由 |  |
| monitor/urgent-self-improvement-fast-lane | current・v1 r1／current | a- | テーマ・課題（開始待ちの並び順、先頭へ移す、詳細の「順番」） | 不足：開始待ちの並びに「緊急枠」所属・理由・付与者・付与時刻の表示が無く、PM 順と緊急割り込みを区別できない；緊急枠上限の設定と上限到達の表示が無い；降格の操作・降格済み表示が無い |
| pm/common-pm-per-terminal | current・v1 r3／current | a | ホーム→端末に1人の PM と会話。範囲指定なし＝全体（2026-12-04 決定を反映済み） | 仕様側への変更要求の反映は待ち（監査§4-9） |
| pm/concern-tracking | current・v1 r1／current | a- | ホーム（PM の発言として） | 不足：なし（専用表示は仕様上対象外。digest の置き場はレポート面の不足として pm-report-window 行で扱う） |
| pm/pm-agent | current・v1 r1／current | a | ホーム（端末 PM との会話）＋モニターの PM カード→現在・待ち・次の契機の表示と再起動。報告は掲示板へ。設定→「あなたの PM」タブ：いまの PM と指名の入れ替え・PM の状態・PM の実行環境（優先度）・継続指示（一覧・追加・取り消し）・あなたのタスク（未完了件数・課題と期限・詳細へ）。PM が起動できない状態はサイドバー／モニターの PM カードが「起動できません」になり、「あなたの PM」タブに原因・自動で戻る時刻・待たずに起動する手順・起動し直すボタンを出す（モック操作の帯「PM の起動失敗」で再現） | 不足なし（2026-12-04 a-→a）。恒久的な起動失敗（Restart で直らない種類）の詳細は pm/resident-pm-project-config-isolation 側の不足として残す |
| pm/pm-fleet-management | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/pm/pm-fleet-management.md／仕様ファイルが置き場；計画 §5.4 (i)「PTY 台帳と回収の終端（所有者が PTY を数え OS の観測と照合）」が FR-001／FR-005／FR-006 の後継設計に当たる。不足なし |
| pm/pm-launch-self-recovery | current・v1 r3／current | a- | サイドバー PM カード（稼働中／接続中のみ） | 不足：「PM 起動できない」状態の表示と、GUI からの復旧操作（起動し直し・失効予約の回収の実行と結果）が無い |
| pm/pm-pane-self-delivery-guard | current・v1 r1／current | a- | モニター（PM 行を別表示）；ホーム | 不足：なし（新設計ではホームの会話はオーナーと PM の発言だけであり、PM 行もモニターで区別済み。システム由来の通知を会話に出す場合はオーナー発言と別の見た目にすること） |
| pm/pm-report-window | current・v1 r1／current | a- | 掲示板の「報告」タブ→PM レポートを時系列に読む（読み取り専用） | 専用リーダー（Markdown・コードのコピー・遡り）は未配置（第3部） |
| pm/pm-request-detail-refinement | current・v1 r1／current | a- | ホーム（判断カード） | 不足：「詳細を詰めますか？」の1行提示の例が無い；PM 既定裁定（上書き可）の記録を利用者が見る場所と上書き操作が無い |
| pm/pm-self-completion-operations | current（Issue は open、AC-007／008／018 等は未達のまま）・v1 r1／current | a- | モニター「自動で開始」（オン／オフ、同時に N まで＝表示のみ）；モニターの理由；対応待ち；モニターの待機中の名簿；掲示板の取得元 | 不足：キュー全体の停止理由（stall_reason）と必要な操作名の表示が無い；autonomous_mode の ON/OFF・max_active 編集・trust 登録の GUI 操作が無い（同時上限は編集不可）；稼働中バイナリの世代と更新の要否の表示が無い；自動更新の適用設定が無い；段階2承認の「次回から承認不要」選択肢と承認済み種類… |
| pm/pm-window-chat-only | current・v1 r1／current | a- | 置き換え済み：ホーム（会話のみ）；モニター（出力の末尾・出力をすべて見る） | 不足：ホームから PM の実行ログ（コマンド結果・ツール痕跡）へ行く導線が無い（モニター PM 行の詳細で全出力が見られるかも棚卸しに記載なし）；未対応 provider のフォールバック表示の扱いが無い（低） |
| pm/resident-pm-project-config-isolation | current・v1 r1／current | a- | サイドバー PM カード（稼働中／起動しています／起動できません）、モニターの PM カード、設定→「あなたの PM」タブの「PM の状態」（起動できない旨・原因・自動で起動し直す時刻・待たずに起動する手順・起動し直す）。モック操作の帯「PM の起動失敗」で再現 | 不足：モックが出す起動失敗は「実行環境のアカウントが上限・サインイン切れ」の一時的な失敗だけで、恒久的な起動失敗（設定の不備・CLI が無い等）が無い。そのため、恒久である旨・Restart では直らない旨・必要な操作・失敗したパスと経路の表示が無い |
| pm/resident-pm-session-restore | current・v1 r1／current | a- | ホーム（会話） | 不足：「前回の会話を引き継げず新しい会話で開始した（理由）」の区切り・注記の表示が無い |
| release/installer-and-update | current・v1 r1／current | a- | リリース画面（サイドバー「この端末」→リリース）：版と状態（最新です／確認しています／更新があります）・最後に確認した時刻・「更新を確認」・「9.5.0 に更新する」→更新シート（進捗）・稼働中のエージェントがいるときは適用せず次回起動に回す／一時停止して今すぐ適用を選べる・リリースノート（行を開くと詳細）。適用はログ（更新）に記録。自動適用のオン／オフは設定 | 不足：更新の失敗時の表示（原因・ログへの導線・やり直し）が無い（モックの適用は常に成功する） |
| release/release-flow | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/release/release-flow.md／仕様ファイルのみ（ビルド配布、/release、release.yml、Prepare Release の保護された develop 経由、frozen snapshot、hook materialization）；計画との関係：§3.1「specs/ に触れる PR は auto-merge しな… |
| search/lessons-semantic-search | current・v1 r1／current | a | 検索画面→探し方「意味で探す」→結果（0件は「該当なし」と「索引が準備できていない」を注記つきで出し分け） | 検索面を追加した（2026-12-04 解消） |
| search/semantic-search-infrastructure | current・v1 r1／current | a | 検索画面の索引の状態パネル（正常／索引を作っています／準備ができていません）→「索引を作る」→数秒後に正常 | 索引の健全性と再構築の入口を追加した（2026-12-04 解消） |
| search/semantic-search-normalization | current・v1 r1／current | a- | 検索画面「意味で探す」→語彙の違いを吸収した結果 | 不足：意味で探すの語彙対応として表現した。正規化そのものの規則は画面に出ない（2026-12-04 に b から a- へ） |
| skills/discussion-goal-autostart | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/skills/discussion-goal-autostart.md／仕様ファイルが置き場（`gwtd pane send` の self-only、`gwtd discuss goal-*`、managed hook の提示とガード、pane／hook bearer の project＋Session capability FR-011〜014）；計画側：skill… |
| skills/hooks-redesign-gate-triage | current・v1 r1／current | a- | 課題詳細（状態、エラーの3点、操作：再試行／一時停止／再開）、モニターのセッション詳細（状態・理由、一時停止／再開）、対応待ち（問い・起きたこと・おすすめ・影響） | 不足：Execution の面の各項目（ECR・binding・verification・settlement の重大度・obligation・復旧操作の一覧）が無い；`Needs recovery` の区別と Start Work／Launch recovery の導線が無い；binding 欠落の linked Session の区別が無い… |
| skills/managed-hooks-v2 | current（初期 FR-001〜011・lane 部分は superseded、#3248 は close 済みで残件は #4541〜#4546）・v1 r1／current | a- | 課題詳細（状態、エラーの3点、判断に回答、再試行、一時停止／再開）；モニター詳細（状態・理由）；対応待ち（判断・入力待ちのみ） | 不足：利用者確認（User Verification）の依頼種別が対応待ちに無い；ゲート拒否の理由と回復手順（Gate Doctor）の表示が無い（「理由」の1行しかない）；stale・conflict・ユーザー停止などの実行制御状態の語彙が無い；追加対応（follow-up）を始める操作が無い；PR の CI・レビュー・Merge Block… |
| skills/session-kind-hooks-guidance | retired（lane 廃止 #3245 で FR-001〜003・005 は obsolete、FR-004 は vacuous）・v1 r1／retired | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/skills/session-kind-hooks-guidance.md／仕様ファイルのみ（retired の記録）。計画側で必要な置き場は無い。教訓「env の signal は配線漏れに脆い」は §3.2 の token 注入の設計で参照するとよい |
| skills/skill-system-and-hooks | current（親 #1935 は OPEN、有限 slice 単位で配送中。FR-022・FR-014s は #3273 で superseded）・v1 r1／current | a- | モニター（セッション行・詳細の状態／理由）；ツール画面（Claude Code／Codex のツール一覧） | 不足：hook health の札も保留中の goal 表示もセッション行・詳細に無い；Hook Center（監査・修復・binary skew・trust・遅い handler）がどの面にも無い；起動時の self-heal 失敗の表示が無い |
| skills/spec-registration-skill | current（FR-013 は edit 経路で warn-only に緩和）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/skills/spec-registration-skill.md／仕様ファイルのみ。rebuild-plan §3.1 は仕様を `specs/` のファイル（Spec Kit 形式の固定見出し、CI `spec-validate.yml`）へ移すので、この仕様の前提（仕様 Issue の作成、7必須節、`spec_validate`、`gwtd register… |
| terminal/pty-stale-cleanup-drain | current（PR #5214 で配送、完了クローズ）・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/terminal/pty-stale-cleanup-drain.md／仕様ファイルと rebuild-plan §5.4（PTY 台帳と回収の終端(i)、失敗を型で返す(iii)）、§3.3（PTY・FD の実上限）。drain できなかった理由の3分類（FR-002）を §5.4(iii) の型付き失敗に含めるかは単位の仕様化で確定すればよく、計画の不足ではない |
| terminal/terminal-emulation | current（実装フェーズ、US-2〜US-4 は原典で未実装の記録あり）・v1 r1／current | a- | モニターのセッション詳細「ターミナルを開く」→出力の表示と入力（送ると出力に反映） | IME・選択コピー・URL を開く・スクロールバックの作り込みは未配置（第3部） |
| terminal/terminal-input-freeze-fix | current（PR #6850／#6873 で配送、完了クローズ）・v1 r1／current | a- | ターミナルシートの入力欄→入力が即時に送れる |  |
| usage/all-provider-usage-readers | current（完了クローズ）・v1 r1／current | a- | ツール・アカウント画面のアカウント欄（提供元・サインイン状態・使用量メーター・戻る時刻・5分ごと取得の注記・取得失敗の帯） | 不足：n/a 状態の provider（Grok Build、OpenCode、Hermes など読めないもの）と説明 tooltip が無い；対象ウィンドウの区別（5h／週次）と severity 色が示されていない；取得失敗が画面全体の帯になっていて、provider 単位で n/a にする表現になっていない；どの画面からでも一目で見られる… |
| usage/multi-account-pool-proxy | current（v1 r3。プール単位の画面の形・段取りなどが未決事項）・v1 r3／current | a- | ツール・アカウント画面（実行環境：名前・経路・モデル・使えるアカウント数・使う／使わない；アカウント：提供元・状態・メーター・サインインし直す・追加＝提供元選択→ブラウザでサインイン）；課題の「開始待ち」グループ；プロジェクト設定シートの「既定の実行環境の優先度」（並べ替え・追加・削除）；公式値か実績補完かは、Copilot プールの注記「残量は公式の値と実際の使用から補って出します」とアカウント詳細の「（公式の値と実績から補った推定）」で区別 | 不足：サインインがブラウザ前提で、ターミナルでのログイン（デバイスコードの表示を含む）が無い；プール対象外のプロバイダーで追加を無効にし理由を出す表現が無い；API キー型での契約の型の選択が無い；途中切り替えの有無の表示が無い；… |
| usage/provider-rate-limit-reset | current（完了クローズ、無料リセットのみ）・v1 r1／current | a- | ホーム（PM の会話カード）；アカウント欄の「戻る時刻」；対応待ちの判断カード | 不足：リセットの提案から実行までの導線（会話カード、またはアカウント行の「無料リセット」）が無い；承認ダイアログの中身（課金の可能性・認証ルート・有料利用は実行しない旨）がモックに無い；実行結果（hold 解除／失敗理由／監査警告）の表示が無い；検出閾値の設定項目が無い |
| usage/provider-usage-and-rate-limits | current・v1 r1／current | a- | ツール画面のアカウント節→使用率・リセット・制限状態 | 枠の内訳（5時間・週・モデル別）・クレジット・常時表示の使用量まとめは未配置（第3部） |
| workspace/docker-devcontainer-ui | current・v1 r1／current | a- | 起動シートの実行場所→Host／Docker の選択 | サービスの選択・準備の段階表示・ビルド出力は未配置（第3部 A13） |
| workspace/file-tree-browser | current・v1 r1／current | a- | ブランチ画面→読み取り専用のファイル閲覧（ツリー＋本文） | 不足ではなく設計判断：File Tree の独立面は #7007 第4部で撤去済みのため、ブランチ画面内の読み取り専用閲覧として内蔵するのが正（2026-12-04 に b から a- へ） |
| workspace/workspace-initialization | current・v1 r1／current | a- | プロジェクト画面「GitHub から取り込む／フォルダを開く」→名前と URL／場所を入れて開く（同名フォルダは上書きしない旨を明示） | 初期化の詳細（bare 化・移行確認）は未配置（第3部） |
| workspace/workspace-persistence | current・v1 r1／current | a- | 置き換え済み（キャンバス→6画面の固定画面）；モニターのセッション状態（一時停止中／再開） | 不足：再起動で止まったまま戻ったセッションの状態（「再起動後に停止」）と、同じセッションで再開できるかどうかの表示が無い（モックの一時停止は利用者が止めたものだけ） |
| workspace/workspace-projection-split | current・v1 r1／current | c | 画面に出ない | 置き場：仕様ファイル ~/workspace/gwt-specs-work/specs/workspace/workspace-projection-split.md／仕様ファイルが置き場；対応する計画の節は §5.2（単位1a、Work の投影）；計画の不足（低）：1a で投影を作り直すとき、この仕様の公開パス互換（FR-001／FR-004）を引き継ぐのか、新しい構成に置き換えるのかが書かれていない。また WindowCanvasState（旧キャンバス GU… |
| workspace/workspace-purpose-first-summary | current・v1 r1／current | a- | テーマ・課題 画面の一覧と詳細（件名＝Issue タイトル）；モニター（担当の課題名、出力の末尾） | 不足：課題の一覧・詳細は Issue タイトルしか出さず、PR がある場合の PR タイトル（目的の第1の出典）が無い；詳細に「これまで何をしていたか」（progress_summary）の欄が無い（セッション出力の末尾だけ）；詳細のサマリー（目的＋状態＋進捗）が無い |
| gui/error-report-dialog-foreground | current・1 | a | モニターの起動エラー行→不具合の報告→前面ダイアログ（赤い縁）で開く | エラーレポートの前面ダイアログを追加した（2026-12-04 解消）。本仕様は両席の監査の付録（135件）から漏れていた1件で、本表の母集団は実ファイル136件に補正した |

## 第2部　#7007 設計正本の項目（259件）

| 項目 | 要旨 | 分類 | 入口→結果／置き場・置換先 |
|---|---|---|---|
| 1 | プロジェクトはブラウザのタブで開く。プロジェクトごとに独立した URL ページを複数タブで並べる現行の使い方を土台とし、アプリ内タブは採用しない。 | a- | プロジェクト画面→一覧・開く／閉じるはある。ブラウザタブ分離そのものは製品構造で画面では再現しない。変換：2026-12-05 バッチ B15 で specs/core/project-per-browser-tab.md の FR-001・FR-016 へ対応付け（記録は specs/MIGRATION.md） |
| 2 | アプリの起点はホーム（現行 Hub）。ただしホームの中身はプロジェクトのランチャーではなく、端末 PM との会話の場所とする（開いたら PM が様子を話しかけ、返事を書けば仕事が進む体験）。プロジェクト一覧は脇に小さく置… | a | ホーム→端末 PM との会話が起点 |
| 3 | 複数プロジェクトの横断統一はしない。1画面＝1文脈。横断に置くのは判断待ちと件数レベルの要約だけとする。 | a- | 横断は対応待ちと件数レベルの要約＋ホームの全体会話（2026-12-04 決定で範囲を拡張）。変換：2026-12-05 バッチ B15 で specs/gui/gui-full-refresh.md へ統合（記録は specs/MIGRATION.md） |
| 4 | Your PM の独立ページは廃止する。PM の表示はホームに集約し、判断は各プロジェクトのページでも完結できる形にする。 | 廃止 | Your PM 独立ページの廃止（無いことが正）。PM の表示はホームへ集約（項目64）。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 5 | ホームにプロジェクトの内容は表示しない（2026-11-18 オーナー決定で改定。旧案の右側「プロジェクトの今」は置かない）。ホームは PM とのやり取りがメインであり、プロジェクトの作業状況・テーマ数・Issue 数な… | a | ホーム→プロジェクトの内容・一覧を出さない（会話のみ） |
| 6 | プロジェクト数の両端を設計に含める。無い状態では PM が案内役になり、GitHub から取り込む／フォルダを開くの入口を出す。多い状態（20件規模）でもホームの一覧は名前だけの導線のまま（項目5）とし、全件一覧は検索つ… | a- | プロジェクト画面→0件のときの空状態と追加の入口はある。PM が案内役になる会話側の出し方は未 |
| 7 | 全ページ共通のヘッダーとフッターを持つ。ヘッダー右には PM の状態（アバター＋判断待ち件数）、エージェントへの入口、設定への入口を常時同じ並びで置く。フッターにはバージョンと稼働状態のような静かな情報だけを置く。（項目… | a- | ヘッダー→PM の状態と対応待ち件数を常時表示。フッターは項目155で置き換え。変換：2026-12-05 バッチ B15 で specs/gui/gui-full-refresh.md へ統合（フッターは項目155で置き換え後の形。記録は specs/MIGRATION.md） |
| 8 | PM も Agent の一種である。用語は、ツール／プロバイダ（Codex・Claude Code 等）を「Tool」、名前を持ってタスクを担当する実体（メンバーと PM）を「Agent」と分ける。 | a | 用語は Tool／Agent に分離（ツール節・エージェント節）。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-001。用語の正本。記録は specs/MIGRATION.md） |
| 9 | 「PM を務める」は、エージェントの設定に置くチェックボックスの属性とする。意味は「現在の PM」の指名ではなく「PM になることができる」という可能の印である。PM の実行設定（使うツール／モデル）は、そのエージェント… | 廃止 | 項目44・100（PM は指名制）で置き換え。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 10 | エージェントの利用優先度は台帳の並び順（上から順）である。PM の選出もこの例外ではなく、PM 可能なエージェントの中で並び順が最も上で適格な1人が PM を務める。（PM の選出に関する部分は項目100で置き換え） | 廃止 | 項目44・100（PM は指名制）で置き換え。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 11 | レート制限への対処は、エージェントの追加と並び順で吸収する。PM 専用の「予備」機構は作らない。PM が替わるのは、ユーザーが割り当て直したときだけであり、自動引き継ぎはしない（項目100で置き換え）。PM の会話・記憶… | c | 置き場：#7007 README 自体（設計正本）＋ specs/usage/（レート制限への対処はエージェントの追加と並び順で吸収するモデル）。変換：2026-12-05 バッチ B14 で specs/pm/common-pm-per-terminal.md へ統合（記録は specs/MIGRATION.md） |
| 12 | PM には名前とアバターを持たせる（モックでは仮名「ツムギ」）。狙いは「Muse と話すのと同じ感覚で PM とも話せる」体験である。プロジェクトページの「相談」も同じ端末 PM であり、文脈が違うだけで会話は分裂しない… | a | 全画面→PM・全エージェントに名前とアバター。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-007。記録は specs/MIGRATION.md） |
| 13 | Custom Agents と Backends は廃止する（#7026 と連動）。 | 廃止 | Custom Agents と Backends の廃止（無いことが正）。仕様 core/custom-agents-removal・core/agent-backends-removal。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 14 | モックの作法：モックは現行画面の再現ではなく体験の設計として作る。画面内に設計意図の説明文は置かず、ラベル・状態の一言・PM の発言・空状態の案内のみを置く（設計の記録は本書と #7007 コメントに集約する）。モックの… | c | 置き場：#7007 README 自体（設計正本）（モックの作法。ただし製品 UI の言語は項目217→DECISIONS（英語のみ）が上位）。変換：バッチ B4 では別表 D1 の関係項目のためスキップ（記録は specs/MIGRATION.md） |
| 15 | Index（検索）は実態調査の結果を全部モックへ反映する（2026-11-15 オーナー決定）。検索の単位はプロジェクトのまま（全プロジェクト横断の検索は作らない）。検索面には、範囲9種（課題／仕様／掲示板／議論／作業／… | a | 検索画面→探し方2種（文字列／意味）、範囲9種のチェックボックス、索引の状態パネル（正常／索引を作っています／準備ができていません、「索引を作る」で数秒後に正常）、0件の2種の出し分け（未準備の注記つき）。検索はプロジェクト単位 |
| 16 | Board の原則を確定する（2026-11-15 オーナー決定、見直しの推奨案を一括適用）。エージェント同士は干渉しない。エージェントの投稿は自分の状態申告（状態・着手・詰まり）に限って自分の PM 宛てとし、調整と引… | a- | 掲示板→原則の多くは反映。正本は 2026-12-04 決定で Discussions に確定し、fold は課題側の状態＋理由へ（項目152）。変換：2026-12-05 バッチ B13 で specs/gui/board-window.md へ統合（記録は specs/MIGRATION.md） |
| 17 | アバターは PM だけでなく、エージェント台帳に載る全 Agent が持てることとする。ホームの PM 要約ブロック、共通ヘッダーの PM 状態、各プロジェクト画面のエージェント表示など、アバターが表示される箇所はすべて… | a- | アバター→全エージェントに表示はある。設定の導線は項目20側（未）。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-007・FR-008。記録は specs/MIGRATION.md） |
| 18 | アバターは Agent 側の属性である（#7278 の Agent／Tool 分離と整合させる）。名前・役割・PM 適格と並んで Agent の人格に属し、Tool インスタンス（アカウント単位の実体）には紐づけない。し… | 廃止 | 項目41（役割を外す）・44で置き換え。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md）。アバターの Tool 非依存の要件はバッチ B20（core/agent-registry）へ申し送り→バッチ B20 で FR-009・AC-006 として取り込み、申し送りを消化（記録は specs/MIGRATION.md） |
| 19 | アバターはアニメーションする表示に対応する。状態に応じた動き（例：稼働中／待機中／詰まり）を含めるか、その粒度は実装スライス T-019 で詰めるが、静止画前提の表示部品にはしない（アニメーション資産を設定できるデータ形… | 廃止 | アバターのアニメーション廃止（項目111。無いことが正）。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 20 | アバターの設定方法は2通りとする。(a) プリセットを複数用意し、その中から選択できる。(b) 自分の画像をアップロードして設定できる。未設定の Agent には既定のプリセット（イニシャル表示等）を割り当て、表示が欠け… | a | 設定「エージェント」→エージェントの設定→アバター（色6種のプリセット＋画像アップロード。未設定は標準のイニシャル表示）。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-010・FR-011。記録は specs/MIGRATION.md） |
| 21 | 進め方：モック v3 を作りながら、画面ごとに選択式で判断を聞いて整理する（2026-11-18 決定）。 | c | 置き場：#7007 README 自体（設計正本）（進め方の記録）。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 22 | ホームの判断待ち：会話の中の判断カードで、その場で決められるようにする。 | a | ホームの会話内判断カード→その場で選択・自由入力で回答 |
| 23 | テーマ：プロジェクト内の独立画面とする（テーマ一覧→テーマ詳細→配下の Issue）。テーマの記録は自動とする（会話で頼まれたこと・決まったことを PM がテーマとして残す）。現行の手動 capture 運用は前提にしな… | a- | テーマ・課題→テーマの一覧と配下の課題はある。テーマ詳細の独立画面と自動記録の見せ方は未 |
| 24 | 「今日の完了数」：実数化してテーマ画面に出す。ホームには出さない（項目5と整合）。現行の未実装 "Unknown" 枠は廃止する。 | a | テーマ・課題→テーマ詳細→今日の完了数（ホームには出さない） |
| 25 | エージェント：独立画面とし、全ページ共通ヘッダーから開く（項目7の入口と対応）。台帳が持つのは名前・アバター・役割・PM 適格・並び順（優先度）＋特性（項目26）のみとする。エージェント履歴・担当予定は台帳に置かず、プロ… | a- | エージェント節→独立画面ではなくツール画面内の節。台帳の属性（並び順・特性）は不足。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-004・FR-005。属性は置き換え後の確定形。記録は specs/MIGRATION.md） |
| 26 | エージェントの特性：推論レベル・速度（Fast／Ultrafast 等）・性格（開発や調査でどこを重点に置くか）を特性として持つ。特性はエージェント固定とし、起動計画で上書きしない。（項目189の「上書き」は起動時その場… | a | エージェントの設定→特性（推論レベル 低め／標準／高め／最大・速度 標準／Fast／Ultrafast・性格）。特性はエージェントに固定。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-012・FR-013。記録は specs/MIGRATION.md） |
| 27 | 使える Tool 種別：エージェント台帳には持たない。Tool は起動時に、Issue 側の計画と Tool プールの状態で決まる。これは #7278 の設計（Agent 側に Tool 種別・利用可能種別・優先度を持つ… | c | 置き場：#7007 README 自体（設計正本）＋ specs/core/agent-tool-configuration.md（台帳に使える Tool 種別を持たない決定）。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-006・AC-004。記録は specs/MIGRATION.md） |
| 28 | ツール画面：Tool インスタンスのプール（使用率・リセット・制限状態の管理）は独立画面とし、ヘッダーから開く。アプリ設定には入れない。プロバイダ使用量の表示はツール画面に寄せる。（項目45で置き換え：「ツール画面」はア… | 廃止 | 項目45（「ツール画面」→アカウント画面＋ツール管理）で置き換え。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 29 | PM の一本化：PM ビュー（8タブ）は廃止し、会話は相談に一本化する。判断は判断待ち画面と会話内カードへ、報告は掲示板へ統合し（PM の報告は掲示板に残る形）、進捗は作業・課題画面の実物を正本とする。Log タブ（No… | 廃止 | 項目64（PM とのやり取りはホームのみ）・152で置き換え。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 30 | 刷新の範囲：Logs・Profile・プロバイダ使用量・起動ウィザード・コマンドパレットも作り替えに含める。（項目36で置き換え：コマンドパレットは廃止する） | 廃止 | 項目36（コマンドパレット廃止）ほか各項目へ分解。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 31 | 階層は GitHub sub-issue 式とする：テーマ→Issue の2層に限らず、Issue の下にも子 Issue をぶら下げられる。子の完了は親へ集計され、進捗として見える（GitHub の sub-issue… | 廃止 | 項目173（sub-issue はテーマ→課題まで）で置き換え。変換：2026-12-05 バッチ B1 で廃止確定（記録は specs/MIGRATION.md） |
| 32 | ホームの上部にプロジェクトのタブを表示する：タブはプロジェクト名のみとし、件数・要約・バッジは出さない（項目5の「ホームにプロジェクトの内容を表示しない」と両立する）。先頭はホーム自体（ホーム）のタブとし、各プロジェクト… | 廃止 | 項目46（導線はプロジェクト画面へ）で置き換え。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 33 | 表示名の注記：「エージェント台帳」（項目25）の導線ラベル（上部タブ・ヘッダーの入口・コマンドパレット等の行き先名）は「エージェント」と呼ぶ。画面の中身（台帳としての属性・特性の一覧）は変えない。（項目36で置き換え：コ… | 廃止 | 項目36に関連する部分は廃止。ラベル自体は項目67で確定。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 34 | エージェントごとの設定画面：台帳の各エージェントから、そのエージェントの設定画面（詳細・編集）を開く形で設ける（2026-11-18 決定）。設定項目は台帳の定義（項目9・18・20・25・26）のとおり、名前・アバター… | a- | エージェント節の「設定」シート→名前は登録時、ツール・実行環境は変更可。アバター・特性は未。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-016〜FR-018。設定項目は置き換え後の確定形。記録は specs/MIGRATION.md） |
| 35 | 環境変数は端末で定義し、エージェントに割り当てる（2026-11-18 決定）：環境変数の定義（環境変数などの中身）は端末側で持ち、環境変数画面は端末の環境変数を管理する場所として残す（複数環境変数の一覧・追加・編集がで… | 廃止 | 項目102（環境変数の割り当てはプロジェクト側）で置き換え。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 36 | コマンドパレットは廃止する（2026-11-18 決定）：コマンドパレットの画面と導線（⌘K を含む）は作らず、刷新の対象から外す。項目30（刷新の範囲は全部含める）のうちコマンドパレットに関する部分、および項目33のう… | 廃止 | コマンドパレットの廃止（無いことが正）。項目259で残りの操作の扱いを確定。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 37 | 欠けている画面・流れをモック v3 へ追加する（2026-11-18 決定）：導線の棚卸し（dead-end 27件＋「現行にあってモックに無い画面」）に基づき、ツール追加／ツールの更新・サインイン・インストール、プロジ… | a- | 追加された流れの一部（ツール追加・プロジェクト追加・環境変数の CRUD・起動の一部）はある。通知パネル・更新の流れ・Hook Center・ブランチの片付け等は未（第3部）。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 38 | フロントエンド型ツールのバックエンド選択は未決（2026-11-18）：Hermes Agent／OpenCode／OpenClaw は、バックエンドを切り替えて使うフロントエンド型である（例：Hermes のバックエン… | 廃止 | 項目66（バックエンドはツール自身に委ねる）で解消。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 39 | エージェントは全プロジェクト共通のマスタとする（2026-11-18 決定）：エージェントはプロジェクトに所属しない。台帳がマスタの置き場であり、エージェントの属性にプロジェクトは持たない（#7278 の Agent 属… | a | ツール画面のエージェント節→端末共通の名簿（プロジェクトに所属しない）。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-002・FR-003。記録は specs/MIGRATION.md） |
| 40 | PM の割り当ては2層で扱う（2026-11-18 決定）：層1（エージェントの層）＝誰が PM を務めるかは、PM 適格（「PM を務める」）と台帳の並び順で決まる。台帳とエージェント設定に「この人を PM に割り当て… | 廃止 | 項目44・100（PM は指名制）で置き換え。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 41 | エージェントの属性から「役割」を外す（2026-11-18 決定）：役割はほぼ意味が無く、特性の「性格」で足りるため、属性として持たない。エージェントの属性は名前・アバター・PM 適格・並び順＋特性（推論レベル・速度・性… | a- | エージェント節→属性としての「役割」は持たない想定だが、現モックは課題ごとの担当表示（実装／レビュー）を役割欄に出しており、台帳の属性との区別が曖昧。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-006。記録は specs/MIGRATION.md） |
| 42 | モックのサンプルエージェントの差し替え（2026-11-18）：モック v3 のサンプルエージェントを、従来の4人（ツムギ／Haruto／Yui／Sora）から実名の7人（秦泉寺 章夫／小田 洋平／姫野 大樹／安藤 健二… | c | 置き場：#7007 README 自体（設計正本）（モック v3 のサンプルデータ差し替えの記録。本モックのサンプルは別）。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 43 | 性格は起動時に読み込む設定とする／環境変数割り当て UI はコンボボックスとする（2026-11-18 決定）：特性のうち「性格」は、短い説明文ではなく、エージェント起動時に読み込まれる指示文（AGENTS.md のよう… | c | 置き場：#7007 README 自体（設計正本）。変換：2026-12-05 バッチ B20 で specs/core/agent-registry.md を新規作成し取り込み（FR-012・FR-014・FR-015。環境変数割り当て UI の部分は項目102で置き換え済み。記録は specs/MIGRATION.md） |
| 44 | エージェントの属性から「PM を務める」（PM 適格）を外す（2026-11-18 決定）：適格という概念は持たない。誰が PM を務めるかは、ユーザーの指名（「この人を PM に割り当てる」）で決まる常に1人だけであり… | 廃止 | 項目100（PM は常に指名制）で確定形。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md） |
| 45 | 用語の統一：「ツール」＝本体（CLI）、「アカウント」＝登録済みアカウント（2026-11-18 決定）：従来「ツール画面」と呼んでいた画面（tools-pool）の実態はアカウントの画面であり、ツール（本体＝CLI）と… | a- | ツール画面→アカウントとツール管理を分離せず統合画面（名称は「ツール・アカウント・実行環境」）。変換：2026-12-05 バッチ B9 で specs/gui/settings-agent-management-surface.md（FR-007・FR-008）と specs/usage/multi-account-pool-proxy.md（FR-031）へ統合（記録は specs/MIGRATION.md） |
| 46 | ホームはチャットのみとし、プロジェクトへの導線はヘッダーの「プロジェクト」から開くプロジェクト画面とする（2026-11-18 決定）：ホームの本文には、プロジェクトのタブ行も脇（右カラム）の一覧も置かず、PM とのチャ… | a- | ホームはチャットのみ＋プロジェクト画面を新設。導線はヘッダーではなくサイドバー／タブバー |
| 47 | アカウントの追加はウィザード形式とする（2026-11-18 決定。再検討のうえ維持）：アカウント追加画面（tool-add）をステップ式のウィザードに作り替える。流れは、①種類を選ぶ → ②本体（CLI）の確認（未導入… | a | ツール画面「アカウントを追加」→4ステップのウィザード（種類10種→本体の確認（未導入なら「導入する」）→接続（サインイン／API キーで入口分岐）→確認と表示名） |
| 48 | 推論レベル・速度は、ツールに依存しない共通の段階をエージェントごとに1つ選ぶ（2026-11-18 決定）：推論レベルも速度も、ツール個別の設定にはしない。段階は細かくせず幅を大きめに取り、推論レベルは低め／標準／高め／… | a | エージェントの設定→推論レベル（低め／標準／高め／最大）・速度（標準／Fast／Ultrafast）をツールに依存しない共通の段階から1つ選ぶ |
| 49 | ホームの「プロジェクトが多い」状態を廃止する（2026-11-18 決定）：ホームがチャットのみになり、プロジェクトはプロジェクト画面へ移ったため、ホームの状態切替は「プロジェクトあり」「プロジェクトなし」の2つにする。… | a | ホーム→プロジェクトの内容・一覧を出さない（会話のみ） |
| 50 | プロジェクト画面の一覧に、状態などの目安を出す（2026-11-18 決定）：プロジェクト画面の各行には、名前だけではなく、状態（作業中／待機中／停止中。ドット＋短い状態文）、判断待ちの有無（「判断待ち N件」までの粒度… | a- | プロジェクト画面→行に状態・セッション数・未完了数を表示 |
| 51 | 初回セットアップ（初回起動）の画面を新設する（2026-11-18 決定）：現行モックの「起動ウィザード」はエージェントの起動計画ウィザードであり、初回起動の画面は存在しなかった。#7278 の決定（初回セットアップは必… | a- | モック操作の帯「初回セットアップ」→全画面の4ステップ（前提の確認→アカウントとエージェント→PM の指名→完了）；既存利用者への移行の案内はプロジェクト設定シートとブランチ画面；不足：設定からの再訪は、設定画面ではなくモック操作の帯のボタンから入る形で表現した |
| 52 | ウィザードの各ステップは、そのステップの判断だけを表示する（2026-11-18 決定）：アカウント追加ウィザードのステップ1が、後続ステップの内容（本体の確認やフロントエンド型の説明・バックエンドの置き場）まで含んだ設… | a | アカウント追加ウィザード→各ステップはそのステップの判断だけを表示（本体の確認・接続方法は後続のステップで出す） |
| 53 | 表示名は、ウィザードの最後にサマリーをもとに付ける（2026-11-18 決定）：アカウントの表示名は、ウィザードの途中のステップでは聞かない。最終ステップ（完了）に、それまでの設定の一覧（選んだ種類、本体の状態、サイン… | a | アカウント追加ウィザードの最終ステップ「確認と表示名」→それまでの設定のサマリーを見て表示名を付ける |
| 54 | モックはモバイル幅でも成立させる（2026-11-18 決定）：モバイル対応は刷新の目的の一つ（SPEC #6476）であり、モック段階でもスマートフォン幅（約390px、360〜430px の範囲）で主要画面が「読める… | a | 全画面→390px で主要操作が成立（検証済み）。変換：2026-12-05 バッチ B17 で specs/gui/mobile-remote-access.md へ統合（FR-011・FR-012・AC-015。記録は specs/MIGRATION.md） |
| 55 | モックには全画面モードを用意する（2026-11-18 決定）：モックはページの中にアプリ画面が埋め込まれているため分かりにくい箇所があるので、アプリ画面だけをビューポートいっぱいに表示できる全画面モードを設ける。冒頭の… | c | 置き場：#7007 README 自体（設計正本）（モックの全画面モード＝モックの見せ方）。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 56 | プロジェクト一覧から、そのプロジェクトの自律駆動を開始・停止できる（2026-11-18 決定）：開始・停止の対象は、PM の巡回ループだけではなく、そのプロジェクトの自律駆動の全体とする。新しい作業の割り当ては現行では… | a- | 自律駆動の開始・停止→モニターの「自動で開始」（プロジェクト別）にある。プロジェクト画面の行からは未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-080・FR-081、AC-094。記録は specs/MIGRATION.md） |
| 57 | Issue Monitor の設定は、主要な切替だけをプロジェクト設定に入れ、細かい調整値は「詳細設定」に分ける（2026-11-18 決定）：プロジェクト設定に「自律駆動」の節を作り、主要な切替だけを置く（Auto R… | a | プロジェクト画面→プロジェクト設定シート→自律駆動の切替、同時実行上限の編集（端末全体の上限を併記し、超えると理由を表示）、資格ラベルと明示的除外、既定の実行環境の優先度、担当 PM。Issue Monitor の調整値は「詳細設定」に折りたたみ。変換：2026-12-05 バッチ B14 で specs/core/settings-and-profiles.md へ統合（記録は specs/MIGRATION.md） |
| 58 | ターミナル表示は、browser-terminal（bt）で実証された描画問題が起きない状態を正とする（2026-11-18 決定）：ターミナル表示の要件は、bt で実際に起きて解決した問題が再発しないこととして定める。… | a- | ターミナル→入力可能な面はある。描画6要件の合否は実機の再現手順（項目185）で、モックでは判定しない。変換：2026-12-05 バッチ B17 で specs/terminal/terminal-emulation.md へ統合（FR-016・AC-052。記録は specs/MIGRATION.md） |
| 59 | ターミナル表示は作業単位で見る（2026-11-18 決定）：ターミナル表示は「いま見ている作業（Work）」に紐づく表示とし、表示の中でエージェントを切り替える操作（選択）は置かない。ターミナル表示への導線は、作業（作… | 廃止 | 項目137（課題への一本化）で置き換え。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md）。サインイン用シェル（ターミナル表示とは別の機能として残す）の要件はバッチ B27（gui/account-add-wizard）へ申し送り |
| 60 | 表記は「エージェント」に統一する（2026-11-18 決定）：プロジェクト側の画面名・見出し・対象物の呼称としての「担当者」を「エージェント」に揃える（「担当する」「担当セッション」「担当予定」等の動詞・複合語は対象外… | c | 置き場：#7007 README 自体（設計正本）＋ DECISIONS（製品 UI の文言は英語のみが上位の決定）。変換：バッチ B4 では別表 D1 の関係項目のためスキップ（記録は specs/MIGRATION.md） |
| 61 | 作業の表示には、担当しているエージェント名を出す（2026-11-18 決定）：作業画面の一覧・カードと、作業の詳細にあたる表示（その作業のターミナル表示を含む）に、その作業を担当しているエージェント名を表示する（アバタ… | a | モニター・課題詳細→担当エージェント名を表示。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 62 | Issue Monitor と PM の連携は、設計メモの A 案で進める（2026-11-18 決定）：連携の骨子は、役割分担を「1事項1決定者」とし（起動できるのは Issue Monitor だけ、人に上げるのは … | c | 置き場：#7007 README 自体（設計正本）＋ specs/pm/・specs/monitor/（Issue Monitor と PM の連携モデル）。変換：2026-12-05 バッチ B11 で specs/pm/pm-agent.md へ統合（FR-172〜FR-175、AC-061。記録は specs/MIGRATION.md） |
| 63 | 「開始画面」を「ホーム」に改名する（2026-11-18 決定）：あの画面は起動直後だけの画面ではなく、常に戻ってくる場所であるため、呼称を「ホーム」に統一する（モックのページ名・目次・導線文言・設定内の参照と、設計正本… | a | 画面名は「ホーム」 |
| 64 | PM とのやり取りはホームだけとし、プロジェクトページは「選択のみ」とする（2026-11-18 決定）：プロジェクト単位のページに PM とのやり取り専用の画面（相談）があると、同じ PM への指示が複数の窓口で進み、… | a | PM とのやり取りはホームのみ（プロジェクト側に会話を置かない）。変換：2026-12-05 バッチ B18 で specs/pm/common-pm-per-terminal.md へ統合（FR-006・FR-007・AC-008） |
| 65 | 相談・判断への応答は、選択肢と自由入力の両方を常時使える形とする（2026-11-18 決定、同日に改訂）：判断カード・話題カードへの返答では、選択肢のボタンと自由入力欄を常時併設する。自由入力は補足扱いに限定せず、選択… | a | 判断カード・対応待ち→選択肢と自由入力の両方 |
| 66 | フロントエンド型ツールのバックエンドはツール自身に委ね、gwt 側の表示はアカウント画面に集約する（2026-11-18 決定）：Hermes Agent／OpenCode／OpenClaw のバックエンド（プロバイダ／… | a- | アカウント節→フロントエンド型の接続先の表示は限定的（読み取り専用の選択表示は未整備）。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-009〜FR-012。表示の集約先は項目221・234の置き換え後の形。記録は specs/MIGRATION.md） |
| 67 | 台帳画面の見出しも「エージェント」に揃える（2026-11-18 決定）：項目33で導線ラベル（ヘッダーの入口・行き先名）は「エージェント」にしていたが、台帳画面自体の見出しは「エージェント台帳」のまま残っていたため、見… | a | 見出し・導線は「エージェント」に統一 |
| 68 | PM の置き場所を整理し、プロジェクトの作業・ターミナルの並びに混ぜない（2026-11-18 決定）：PM は特定のプロジェクトのものではなく端末全体を見る立場であるため（項目64）、プロジェクト単位のページに PM … | a- | PM カード→モニターに分離して配置（今回追加）。プロジェクトの作業・ターミナルの並びには混ぜていない。変換：2026-12-05 バッチ B11 で specs/pm/pm-agent.md へ統合（FR-176・FR-177、AC-062。項目169による置き換え後の形で取り込み、項目69の申し送りも消化。記録は specs/MIGRATION.md） |
| 69 | ホームの PM 会話は、話題単位のツリー構造とする（2026-11-18 決定）：会話の置き場はホームへの一本化（項目64）のまま変えないが、一本の時系列ストリームに全部を流すと話題が混ざり、「何の会話をしていたか」が分… | 廃止 | 項目227・229（返信は下部入力欄・タイムライン形式）で実装方法を変更。変換：2026-12-05 バッチ B2 で廃止確定（記録は specs/MIGRATION.md）。項目68への補足（PM の出力画面の戻り先はホーム／エージェントのみ）はバッチ B11（pm/pm-agent）へ申し送り |
| 70 | モックの操作は保存されず、セッション内でのみ一時反映される扱いとする（2026-11-18 決定）：永続化（localStorage 等）はせず、リロードで初期状態に戻ってよい。プロジェクト一覧の開始・停止は、プロジェク… | a | モックの操作はセッション内のみ一時反映し、リロードで初期状態に戻る。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 71 | モック内の全ボタンに、そのラベルに見合った目に見える反応を持たせ、デッドボタンを無くす（2026-11-18 決定）：遷移先の画面がモック内にあれば遷移し、状態を変える性質のものは状態を変え（一時反映でよい）、ダイアログ… | a | 全ボタンに目に見える反応（検証で全クリック確認）。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 72 | モックを読む人への解説は、アプリ画面の中に置かず、モックの説明側（画面の外）に置く（2026-11-18 決定）：項目69の状態切り替えの画面外化と同じ原則である。画面内に残すのは、その画面を使う人への情報（その場の状態… | a | 設計の説明は画面の外（design-note）へ分離。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 73 | 利用者から見える構造は「エージェント」と「実行環境」の2つだけとする（2026-11-18 最終決定）：この数分で検討した「フロントエンドとアカウントの2軸」「エージェント／フロントエンド／アカウントの3層」「割り当てを… | 廃止 | 項目102で一部置き換え。変換：2026-12-05 バッチ B2 で廃止確定（後継は項目77・90。記録は specs/MIGRATION.md） |
| 74 | 環境変数には2つの既定があり、プロジェクトの既定がエージェントの既定を上書きする（2026-11-18 決定。項目102で置き換え）：エージェント（マスタ）側に持つ「エージェントの既定」と、プロジェクト側に持つ「プロジェ… | 廃止 | 項目102（環境変数の割り当てはプロジェクト側）で置き換え。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 75 | 使用量には2種類あり、残量・制限の状態はアカウントの行に一元化する（2026-11-18 決定）：(1) 残量・制限の状態（使用率・リセット・制限状態）はプロバイダー側の枠の状態で、アカウントに紐づく。出すのはアカウント… | a- | アカウント節→残量・制限はアカウントの行に表示。端末全体の使用量の画面は未。変換：2026-12-05 バッチ B9 で specs/usage/provider-usage-and-rate-limits.md へ統合（FR-050・AC-024。記録は specs/MIGRATION.md） |
| 76 | モックでは、説明と実際の画面をちゃんと分ける（2026-11-18 原則として明言）：モックの画面の中に書かれているものは、実際の製品の画面でも出るものとして読まれる。したがって、画面の中には「実製品でもそのまま出す文」… | a | 設計の説明は画面の外（design-note）へ分離。変換：2026-12-05 バッチ B4 で廃止確定（記録は specs/MIGRATION.md） |
| 77 | ツール／アカウントの選択モデルは、エージェントとアカウントの間に「実行環境」の層を正式に置く形に改める（2026-11-18 決定、深掘りメモ `~/workspace/gwt-tool-account-selectio… | a | ツール画面→アカウント／ツールの上に実行環境の層を置く構成。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-007・FR-008。割り当ての形は項目82で置き換え済み。記録は specs/MIGRATION.md） |
| 78 | 実行環境には登録・削除・変更の扱いを定める（2026-11-18 決定、項目77の補足）：実行環境の作られ方は、組の型で分ける。(1) セット型（Claude Code や Codex のように、ツールとアカウントが一体… | a- | 実行環境→使う／使わないの切替はある。新規作成・削除は未 |
| 79 | アカウント／ツール／実行環境の位置付けは階層にする（2026-11-18、項目78の反映と同日の決定）：実行環境をこの領域の表の画面とし、ツールとアカウントはその構成要素の管理側に置く。アプリヘッダーの当該タブは「アカウ… | a | ツール画面→アカウント／ツールの上に実行環境の層を置く構成 |
| 80 | 選べない操作は隠さず、無効な状態で置き、理由を添える（2026-11-18、項目78のセット型の削除ボタンへの指定を、この領域の方針として一般化）：「無いように見える機能」と「押せるのに意味がないボタン」のどちらにも利用… | a | 選べない操作は無効＋理由表示（モック全体の作法）。変換：2026-12-05 バッチ B15 で specs/gui/operator-design-system.md へ統合（記録は specs/MIGRATION.md） |
| 81 | フロントエンド型経由の実行環境の実行時指定は、読み取り専用にする（2026-11-18 決定、項目66の扱いを実行環境にも適用し、項目78の変更の扱いの一部を置き換える）：経由がフロントエンド型ツール（Hermes Ag… | a- | フロントエンド型の実行時指定→読み取り専用の表示が一部のみ。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-013・FR-014。項目140(g) の申し送りも消化。記録は specs/MIGRATION.md） |
| 82 | 実行環境の割り当ては、プロジェクト側の優先度順で統一する（2026-11-18 決定、項目77の割り当てモデルを置き換える）：割り当ての置き場はプロジェクト側とし、プロジェクト設定に「利用可能な実行環境」のリストを持ち、… | 廃止 | 項目90（統合整理）が以後の正。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 83 | アカウントプール／プロキシ方式の要件は、#7007 の外に分離する（2026-11-18 決定）：複数アカウントを束ねる実行環境の裏側の仕組み（アカウントプールとプロキシ方式）は、#7007（GUI 全画面刷新）の要件に… | c | 置き場：#7007 README 自体（設計正本）＋ specs/usage/multi-account-pool-proxy.md（アカウントプールは独立要件へ分離）。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（分離の正本は同仕様の目的と対象範囲。記録は specs/MIGRATION.md） |
| 84 | （項目83と一体で独立要件へ分離）項目82との接点だけをここに残す：独立要件のアカウントプールが入ると、実行環境の単位はプロバイダーのプール（例：「Claude プール」）となり、項目82のプロジェクトの優先度リストはプ… | c | 置き場：#7007 README 自体（設計正本）＋ specs/usage/multi-account-pool-proxy.md（アカウントプールは独立要件へ分離）。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-009・選択モデル節で対応付け。プール単位の画面の形は項目121で決定済み。記録は specs/MIGRATION.md） |
| 85 | アカウント画面は、アカウントプール（独立要件）の表側として設計する（2026-11-18）：アカウント画面は、プールに登録されたアカウントを管理する画面として扱い、プロバイダー単位でプールのメンバーが並び、ログイン状態と… | a- | アカウント節→プールの表側として表示。担当の消費実績は未。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-023。記録は specs/MIGRATION.md） |
| 86 | ZCode をツール種別に追加し、Z.ai／GLM の前提を修正する（2026-11-18 決定）：アカウント追加ウィザードのステップ1の種別に ZCode を加え、9種別とする（項目47・52の種別一覧を更新する）。ツ… | a | アカウント追加ウィザードの種類に ZCode（Qwen とあわせて10種）；ツール画面のツール節・実行環境にも ZCode。変換：2026-12-05 バッチ B9 で specs/gui/settings-agent-management-surface.md へ統合（FR-010。記録は specs/MIGRATION.md） |
| 87 | Qwen を対応に含める（2026-11-18 本人希望）：ツール種別に Qwen Code を追加し、10種別とする（項目86の種別一覧を更新）。アカウントプール（独立要件）の対象にも Qwen アカウントを含め、対象… | a | ツール節・実行環境→Qwen Code を含む。変換：2026-12-05 バッチ B9 で specs/gui/settings-agent-management-surface.md へ統合（FR-011。プール対象の扱いは項目92・222の置き換え後の形。記録は specs/MIGRATION.md） |
| 88 | 経由ツールとプールは直交する（2026-11-18 本人確認）：Codex／Claude Code／Grok Build のようなセット型ツールの裏側にも API 互換の経路があるため、Hermes Agent／Open… | c | 置き場：#7007 README 自体（設計正本）＋ specs/usage/（経由ツールとプールの直交モデル） |
| 89 | Z.ai の特別扱いをやめる（2026-11-18）：これまでの設計で Z.ai だけを特別な扱い（専用ツールが無い唯一の API 型アカウント等）にしていたが、項目88の直交モデルではその特別扱いは不要になる。GLM … | a- | Z.ai／GLM→通常のプール・実行環境として表示（特別扱いなし）。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-024。記録は specs/MIGRATION.md） |
| 90 | 統合整理（2026-11-18 本人指示。項目78〜89の断片的な決定を統合し、以後の正とする。過去の項目と矛盾する箇所はこの整理に合わせて直す）：軸は3つに分ける。(1) ツール（ハーネス）：セット型 CLI＝Clau… | a- | プール対象の整理→GLM プール・Qwen の扱いは実行環境・アカウントの表示に反映。細部は各仕様へ |
| 91 | GLM（Z.ai）もプール対象に含める（2026-11-18 決定。項目86・項目90の未決を解消）：独立要件（アカウントプール）の対象は7種になる（Codex／Claude Code／Grok Build／Antigr… | a- | プール対象の整理→GLM プール・Qwen の扱いは実行環境・アカウントの表示に反映。細部は各仕様へ。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-002・FR-019で対応付け。種数は項目92の確定形で6種。記録は specs/MIGRATION.md） |
| 92 | Qwen はプール対象から外し、ツール種別は残す（2026-11-18 決定。項目87・項目91の一部を置き換え）：Qwen Code はツール種別として残す（種別は10種のまま）。Qwen アカウントはプール対象から外… | a- | プール対象の整理→GLM プール・Qwen の扱いは実行環境・アカウントの表示に反映。細部は各仕様へ。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-020。理由は項目222の置き換え後の形。記録は specs/MIGRATION.md） |
| 93 | 複数アカウント登録はプール対象のみ（2026-11-18 本人確認。項目90の統合整理への追加）：アカウントを複数登録できるのは、プール対象プロバイダー（Codex／Claude Code／Grok Build／Anti… | a- | アカウント追加→複数登録の制約（プール対象のみ）の表示は未。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-008で対応付け。記録は specs/MIGRATION.md） |
| 94 | システムトレイに判断待ち件数を出す（2026-11-18 決定。モック v3 の未決2件のうち1件が決着）：gwt のシステムトレイ（常駐アイコン）に、判断待ち（Decide）の件数を表示する。モック v3 では、説明側… | a | 設定「システム」タブ→トレイのメニュー例（項目と判断待ち件数のバッジ、バッジ表示のトグル）。変換：2026-12-05 バッチ B17 で specs/core/tray-only-browser-front-door.md へ統合（FR-017・AC-029。記録は specs/MIGRATION.md） |
| 95 | Board の正本はプロジェクト画面の中に置く（2026-11-18 決定。モック v3 の最後の未決が決着し、設計上の未決はゼロになった）：Board（掲示板）はプロジェクト画面の中に置き、プロジェクト単位を正本とする… | 廃止 | 項目152（掲示板は記録専用・実体はプロジェクトごと）で置き換え。さらに 2026-12-04 決定で正本は Discussions。変換：バッチ B3 では別表 D4 の関係項目のためスキップ（記録は specs/MIGRATION.md） |
| 96 | アバターは画像で出す（2026-11-18 本人指示）：エージェント「秦泉寺 章夫」のアバターは本人の写真（本人が提供し、公開リポジトリへの push を了承済み）とする。他の6人（小田 洋平／姫野 大樹／安藤 健二／原… | c | 置き場：#7007 README 自体（設計正本）（アバター画像のサンプルデータ）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 97 | 一覧での性格は冒頭の抜粋を1行で省略表示にする（2026-11-18 本人指摘）：性格は AGENTS.md のような指示文で実際は長くなり得るため、エージェント一覧（台帳）の性格チップは全文を入れず、冒頭の抜粋を1行で… | a | エージェント一覧→性格は冒頭1行のみの省略表示（全文はエージェントの設定で編集） |
| 98 | 割り当て直し・削除・停止などの操作には確認ダイアログを置く（2026-11-18 本人決定）：台帳の「PM に割り当てる」（および項目100で廃止されるまでの優先指定の変更・解除）には、実行前の確認ダイアログを設ける。ダ… | a- | 確認ダイアログ→プロジェクトを閉じる確認はある。割り当て直し等の確認は未。変換：2026-12-05 バッチ B15 で specs/gui/operator-ui-refinement.md へ統合（記録は specs/MIGRATION.md） |
| 99 | モック v3 の位置付けは「モック兼画面プロト」とする（2026-11-18 本人明言）：モック v3 は静的な画面見本ではなく、画面プロトタイプを兼ねる。ボタン・ダイアログ・状態切り替え・画面遷移などの操作が、プロトと… | c | 置き場：#7007 README 自体（設計正本）（モックの位置付け）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 100 | PM は常に指名制とする（2026-11-18 決定。項目11・項目44の一部を置き換え）：PM は常に1人だけ（排他）で、初回セットアップで指名し、切り替わりはユーザーの指名（割り当て直し）だけとする。「指名が無ければ… | a | エージェント行の「PM に割り当てる」→確認シート→確定でサイドバー・モニター・設定・ホームの PM 名が連動して替わる（PM は常に1人）。初回セットアップでは「PM の指名」ステップで指名。変換：2026-12-05 バッチ B11 で specs/pm/common-pm-per-terminal.md へ統合（FR-001〜FR-003、AC-006。記録は specs/MIGRATION.md） |
| 101 | エージェントの定義（2026-11-18 本人整理）：エージェントは「単なるラベル」という側面と、そこに特性が付加されているものとして捉える。ラベル＝名前とアバターで、「識別子的なもの」として働く（誰であるかを見分けるた… | c | 置き場：#7007 README 自体（設計正本）＋ specs/core/agent-tool-configuration.md（エージェントの定義）。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-005。記録は specs/MIGRATION.md） |
| 102 | 環境変数の割り当てはプロジェクト側へ移す（2026-11-18 決定。項目73・74の一部を置き換え）：エージェント設定の環境変数割り当て（コンボボックス）は廃止し、エージェント設定はラベル（名前・アバター）＋特性（推論… | a- | 環境変数→端末側のプロファイル（設定節）はある。プロジェクト側への割り当ては未。変換：2026-12-05 バッチ B14 で specs/gui/profile-window.md へ統合（記録は specs/MIGRATION.md） |
| 103 | 用語を「プロファイル」から「環境変数」へ改名する（2026-11-18 決定）：中身（環境変数の束）と名前を一致させるため、設計正本とモック全般で「プロファイル」を「環境変数」に改名する。対象は、作成・編集・削除の管理画… | a- | 用語→現モックは「環境プロファイル」の語を使っており「環境変数」への改名に未追随。変換：2026-12-05 バッチ B14 で specs/gui/profile-window.md へ統合（記録は specs/MIGRATION.md） |
| 104 | 内部コードの追随は #7007 の実装スライスに含める（2026-11-18 決定）：モック確定後の実装では、#7007 の実装スライス（T-015〜T-040）の範囲に、画面だけでなく内部コードも今回の設計へ追随させる… | c | 置き場：#7007 README 自体（設計正本）（内部コードの追随は実装スライスに含める決定）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 105 | エージェント一覧では PM を特別配置しない（2026-11-18 本人指示）：エージェント画面の一覧は台帳の並び順どおりに並べ、PM の行を上部へ分離・特別配置しない。PM であることは、そのエージェントの行に付く P… | a | エージェント節→PM を特別配置せず並び順どおり |
| 106 | 画面内の表示名を「エージェント」に統一する（2026-11-18 本人指摘）：画面名が「エージェント」に統一されているため、利用者向け表示に旧称「台帳」が残っていた箇所を「エージェント」側へ揃えた。対象は、エージェント編… | a | 見出し・導線は「エージェント」に統一 |
| 107 | エージェント設定に置くのは、そのエージェント自身で完結し他に干渉しない設定のみとする（2026-11-18 本人決定）：置くのはラベル（名前・アバター）と特性（推論レベル・速度・性格）だけである。他へ影響する操作は置かな… | a- | エージェント設定シート→そのエージェントで完結する設定（ツール・実行環境）のみ |
| 108 | 一覧の行アクションはアイコンボタンにする（2026-11-18 本人決定）：エージェント一覧の「出力を見る」「PM に割り当てる」はアイコンボタンとし、ラベルはホバー（ツールチップ）で出す。現在の PM の行では、割り当… | a | エージェント一覧→行アクションをアイコンボタン＋ツールチップで表示 |
| 109 | 戻る導線は遷移履歴で来た画面へ戻す（2026-11-18 本人指示）：各画面の戻るボタンは固定の移動先ではなく、実際に来た画面へ戻る振る舞いにする（プロトとして遷移履歴を持つ）。戻るボタンの位置は全画面でペイン先頭に統一… | c | 置き場：#7007 README 自体（設計正本）（戻る導線は遷移履歴に従う決定。現モックの遷移モデルとは異なる）。変換：2026-12-05 バッチ B15 で specs/gui/gui-full-refresh.md へ統合（記録は specs/MIGRATION.md） |
| 110 | 画面内の説明は最小限にし、補足はホバーへ寄せる（2026-11-18 本人所見）：画面に常時表示する文は、項目ラベル・状態の表示・操作に必要な最小限の短い補足だけにする。どうしても要る補足はホバー（ツールチップ）で出す。… | a- | 画面内の説明は最小限（作法として概ね実施）。変換：2026-12-05 バッチ B15 で specs/gui/operator-design-system.md へ統合（記録は specs/MIGRATION.md） |
| 111 | アバターのアニメーションを廃止する（2026-11-18 本人決定）：項目19の「アバターはアニメーションする表示に対応する」を取り消し、アバターは静止画（プリセット／アップロード画像）のみとする。モックではアニメーショ… | 廃止 | アバターのアニメーション廃止（項目111。無いことが正） |
| 112 | 「作業の出力行数」の設定を廃止する（2026-11-18 本人決定）：刷新後の作業画面には出力プレビューが無く、この設定の使う先が無いため、設定画面から項目自体を取り除く。作業の出力はターミナル表示で見る形に一本化する。 | 廃止 | 「作業の出力行数」設定の廃止（無いことが正）。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 113 | 作業画面の行は、進捗と活動をパッと見で確認できる形にする（2026-11-18 本人決定）：進捗バーは、その作業の Issue の子課題の進捗として置き、「子課題 X件・完了 Y件」の文とセットにする（他の画面の集計表示… | 廃止 | 項目137（課題への一本化）で作業画面自体を置き換え。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md）。行の表示形式の細部はバッチ B12 へ申し送り（バッチ B12 で specs/gui/issue-window-sole-work-surface.md の FR-034 として取り込み、申し送りを消化） |
| 114 | 課題の優先度と作業の優先度は分ける（2026-11-18 本人指示）：課題の優先度は、Monitor の待ち行列の順序（どれから起動するか）である。作業の優先度は、動いているセッション側の順序・扱いである。両者は別の概念… | c | 置き場：#7007 README 自体（設計正本）＋ specs/monitor/（課題の優先度と作業の優先度の分離）。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 115 | 課題は所属するテーマを必ず表示する（2026-11-18 本人指摘）：親テーマがある課題は、課題の一覧の行と課題の詳細で、所属するテーマを必ず表示する（「テーマ「名前」の配下」と出す）。テーマに属さない課題は表示しない。… | a | 課題一覧・詳細→所属テーマを表示。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-primary-surface.md へ統合（記録は specs/MIGRATION.md） |
| 116 | 作業画面はカンバン形式とする（2026-11-18 本人決定）：作業画面は一覧形式からカンバン形式へ変える。列は状態別（開始待ち／実行中／入力待ち／止まっている／完了）とし、待ち行列は「開始待ち」の列としてカンバンの中に… | 廃止 | 項目137（課題への一本化）で置き換え。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 117 | 課題画面は Open 中心のままとし、Closed は出さない（2026-11-18 本人決定）：課題画面に Close 済みの課題を出す切り替えは作らない。理由はキャッシュ効率である：Closed は際限なく増え続ける… | a- | 課題画面→完了は出すが GitHub の Closed とは別の扱い。Closed を一覧に出さない切り替えは未。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 118 | デザインパスを実施した（2026-11-18）：モック v3 の見た目を製品品質へ引き上げた。現行モックのライト基調（背景 #f2f3f5／面 #ffffff／文字 #1b1e24／アクセント #0f766e）を正として… | c | 置き場：#7007 README 自体（設計正本）（デザインパスの実施記録）。変換：2026-12-05 バッチ B15 で specs/gui/operator-design-system.md へ統合（記録は specs/MIGRATION.md） |
| 119 | ホームは「チャットであること」を最優先にする（2026-11-18 本人所見）：ホームの第一印象は PM との会話であること。会話の土台をグレーのチャット背景にし、PM の発言は白いバブル、話題カード・判断カードは会話の… | a | ホーム→チャットであることを最優先の見た目 |
| 120 | ボタンのアイコン化の方針（2026-11-18 本人指示）：全面アイコン化はしない。アイコンにするのは、頻繁に使う操作で意味が一目で分かる慣習的なもの（戻る／検索／追加／出力を見る／並び替えの上へ・下へ等。項目108の行… | a- | ボタンのアイコン化→頻出操作にアイコン＋ラベルで実施。変換：2026-12-05 バッチ B15 で specs/gui/operator-design-system.md へ統合（記録は specs/MIGRATION.md） |
| 121 | 実行環境はプール型の見た目にする（2026-11-18 本人決定。項目82改訂・項目83のモック反映。未決だった「プールのモック反映範囲」への回答）：プール対象の6プロバイダー（Claude Code／Codex／Gro… | a- | 実行環境→プール型の見た目。行の単位の統一は概ね反映 |
| 122 | 設定の意味は常時表示する（2026-11-18 本人所見。項目110の例外）：設定のトグル行は、ラベルだけでは効果が分からないものに、短い1行の説明（オンにすると何が起きるか）を常時出す。設定画面では「意味が読めること」… | a | 設定節→トグル行に意味の説明を常時表示。変換：2026-12-05 バッチ B14 で specs/core/settings-and-profiles.md へ統合（記録は specs/MIGRATION.md） |
| 123 | 担当プロジェクトの自動決定は設定ではなく PM の標準の振る舞いとする（2026-11-18 本人決定）：「ホームの会話の内容から、担当プロジェクトを自動で決める」は設定トグルから外し、仕様とする。判定できないときは P… | c | 置き場：#7007 README 自体（設計正本）＋ specs/pm/pm-agent.md（担当の自動決定は PM の標準の振る舞い）。変換：2026-12-05 バッチ B18 で統合（FR-179・AC-064）。「指定なし＝全体」との関係（D3）の確定はバッチ B30 |
| 124 | 止まった作業の通知も設定ではなく仕様とする（2026-11-18 本人決定）：「止まった作業は、理由と次の手つきで知らせる」は設定トグルから外し、PM の標準の振る舞いとする。止まった作業の通知には、理由と次の手つきを必… | a | モニター・課題詳細→止まった作業は理由と次の手つきを表示。変換：2026-12-05 バッチ B11 で specs/pm/pm-agent.md へ統合（FR-178、AC-063。記録は specs/MIGRATION.md） |
| 125 | 設定のグループ分けは対象ごととし、各対象の設定は1か所に置く（2026-11-18 本人所見）：アプリ設定の「あなたの PM」タブには PM の振る舞いの設定だけを置き、「アプリの更新 — gwt 本体」と「性能とシステ… | a- | 設定節→カテゴリ別のグループ分け。「あなたの PM」等の対象別再編は未。変換：2026-12-05 バッチ B14 で specs/core/settings-and-profiles.md へ統合（記録は specs/MIGRATION.md） |
| 126 | 一覧は行クリックで詳細を開く（2026-11-18 本人所見）：一覧の行全体をクリック（タップ）で詳細を開く形に統一し、「開く」系のボタンは置かない。行の中に別の操作（アイコンボタン／トグル／チェック等）がある場合は、そ… | a | 一覧の行クリックで詳細を開く。変換：2026-12-05 バッチ B15 で specs/gui/operator-ui-refinement.md へ統合（記録は specs/MIGRATION.md） |
| 127 | 作業カンバンの見にくさの是正（2026-11-18 本人所見）：修正前のスクリーンショットで特定した原因は、(1) 状態の三重表示（列見出し＋カード内バッジ＋本文の状態文）、(2) 進捗の二重表示（件数の文＋意味の読めな… | 廃止 | 項目137（課題への一本化）で置き換え。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md）。行の表示形式の細部はバッチ B12 へ申し送り（バッチ B12 で specs/gui/issue-window-sole-work-surface.md の FR-034 として取り込み、申し送りを消化） |
| 128 | 課題詳細に Issue の本文を出す（2026-11-18 本人所見）：課題詳細に、GitHub Issue の本文そのものを見出し・リスト等を含む形で読める「本文」の節を出す。「目的」は要約として残すが、本文とは別のも… | a | 課題詳細→GitHub Issue の本文（見出し・チェックリスト・コード）を「目的」の要約とは別に表示。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-primary-surface.md へ統合（記録は specs/MIGRATION.md） |
| 129 | プロジェクト側のエージェント画面には、プロジェクトに関わる情報だけを出す（2026-11-18 本人所見）：プロジェクト側のエージェント画面（担当の履歴・予定）の各カードから、推論・速度・性格のチップ（エージェントのマス… | a | モニター「セッション／エージェント履歴」切替→エージェント履歴カード（担当中・これまでの担当・担当の予定。推論・速度・性格のチップは出さない）。変換：2026-12-05 バッチ B18 で specs/gui/agent-windows-tabs-split.md へ統合（FR-004・AC-089） |
| 130 | ブランチ画面は、この端末のローカルであることを明示する（2026-11-18 本人確認）：ブランチ画面は、この端末のローカルリポジトリのブランチとワークツリーの一覧である（work/issue-* はセッションのワークツ… | a | サイドバー「この端末」→ブランチ画面→「この端末のローカルリポジトリ」の明示、ブランチ一覧（追跡先との差・課題番号リンク）とワークツリー一覧。変換：2026-12-05 バッチ B17 で specs/git/git-view-branch-linkage.md へ統合（FR-008・AC-013。記録は specs/MIGRATION.md） |
| 131 | リポジトリ移行（Bare + Worktree 化）の画面を追加する（2026-11-18 本人確認。モックの漏れ是正）：通常の Git チェックアウト（Bare + Worktree 配置でないリポジトリ）を開いたとき… | a | ブランチ画面（およびプロジェクト設定シートの案内）→Bare＋Worktree 移行フロー→確認→移行中→完了（対象プロジェクトのセッションを一時停止し、完了後に復帰）。変換：2026-12-05 バッチ B17 で specs/workspace/workspace-initialization.md へ統合（FR-055〜FR-057・AC-038〜AC-040。記録は specs/MIGRATION.md） |
| 132 | 掲示板の「未解決の詰まり」は判断ではない（2026-11-18 本人確認）：詰まりは、担当や PM が対応中のものを時系列に埋もれさせないための索引であり、本人の判断ではない。本人の判断が要るようになったら、判断キュー側… | a | 掲示板の未解決疑問と対応待ち（判断）を分離 |
| 133 | ボタンは動作にだけ使い、移動は行とリンクで表す（2026-11-18 本人所見）：ボタンは「何かを実行する動作」（始める・止める・承認する・送信する等）にだけ使う。画面移動（開く・見る・〜へ）はボタンにせず、行クリック／… | a- | ボタンは動作、移動は行とリンク（作法として概ね実施）。変換：2026-12-05 バッチ B16 で specs/gui/operator-design-system.md へ統合（FR-056。記録は specs/MIGRATION.md） |
| 134 | プロジェクトのナビゲーションには、そのプロジェクト内の画面だけを置く（2026-11-18 本人所見）：プロジェクトのレールとタブから「相談（ホームで）」を外した。PM への相談はホームで行う形（項目64）のままで、ホー… | c | 置き場：#7007 README 自体（設計正本）（プロジェクトのナビゲーション構成の決定）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md へ統合（FR-011。記録は specs/MIGRATION.md） |
| 135 | プロジェクトページのカードには説明文を置かない（2026-11-18 本人所見）：プロジェクトページ左上のカード（プロジェクト名の下）に出ていた「プロジェクトページ · ポリシー：実行中」という説明文の行を外し、カードは… | a- | プロジェクト画面→カードに説明文は置いていない（画面自体が一覧形式） |
| 136 | 作業は、対象の全セッションが見える形にする（2026-11-18 本人確認）：課題で Open な Issue が全て見えるのと同じく、作業でも対象のセッションを全て見える形にする。絞り込みは並び順とフィルタで行い、存在… | 廃止 | 項目137（課題への一本化）で置き換え。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 137 | 課題に一本化する（2026-11-18 本人決定。項目116（作業カンバン）と項目59（ターミナル表示の導線）を置き換え）：課題と作業を分けず、課題に一本化する。作業画面（カンバン含む）は廃止し、プロジェクトのレールから… | a- | 課題への一本化→課題画面に担当・状態を集約。ターミナルは課題詳細から直接開けずモニター経由。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 138 | 原則：現行 GUI に引きずられない（2026-11-18 本人明言）：画面構成・画面名・配置は、現行 GUI の形からではなく、概念と使い方から組み立てる。現行から引き継ぐものは、「引き継ぐ」と明示的に決めたものだけに… | c | 置き場：#7007 README 自体（設計正本）（原則：現行 GUI に引きずられない）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md の目的と対象範囲へ統合（記録は specs/MIGRATION.md） |
| 139 | 一本化後の課題画面の見せ方は、分かりやすさを基準に決める（2026-11-18 本人補足）：カンバン形式にこだわらない。基本は一覧（リスト）で、課題の行にセッションの状態・活動を持たせる形とする。 | a | テーマ・課題→一覧形式（カンバンにこだわらない）。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 140 | 全画面精査（112画面区分）の是正を実施（2026-11-18）：プロジェクト側のエージェント画面の見出しを「エージェント履歴・予定」に改名し台帳と名前を分ける／課題詳細の「本文」と「目的」の二重表示を解消（目的は「何を… | c | 置き場：#7007 README 自体（設計正本）（全画面精査の是正記録）。変換：2026-12-05 バッチ B6 で是正単位に分解し、各単位の行き先を申し送りとして確定（記録は specs/MIGRATION.md）。(g) はバッチ B7 で消化（FR-014）。(f) はバッチ B9 で消化（settings-agent-management-surface の FR-009）。(h) はバッチ B10 で消化（issue-monitor-autonomous-mode の FR-097・AC-103）。(b) と (c) の B12 分はバッチ B12 で消化（issue-window-primary-surface の FR-021・FR-023・FR-026）。(i) はバッチ B14 で消化（settings-and-profiles の FR-016・AC-011）。(e) のターミナル表示側はバッチ B17 で消化（terminal-emulation の FR-019・AC-055）。(l) の索引の実体はバッチ B17 の項目184（semantic-search-infrastructure の FR-427）と相互参照。(a) はバッチ B18 で消化（agent-windows-tabs-split の FR-006・AC-090）。(k) はバッチ B19 で消化（notification-toast-center の FR-023・AC-022） |
| 141 | Issue Monitor の2つの役割（順序＝課題の優先度、フィルター＝自律駆動／詳細設定の取り込み条件）の置き場を明示した（2026-11-18 本人確認）。定義は「自律駆動まわり」の節に集約した（項目142）。 | a- | Issue Monitor→順序（優先度）は課題画面、自動開始はモニター。取り込み条件（フィルター）の置き場は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-082。記録は specs/MIGRATION.md） |
| 142 | 自律駆動まわりを通しで整理した（2026-11-18 本人指示・決定）：概念を棚卸しして状態／設定／操作／仕組みに切り分け、定義と置き場を「自律駆動まわり」の節に集約した。別名の解消（キュー→待ち行列、Backlog→未… | a- | 自律駆動→自動開始のオン／オフはある。状態／設定／操作の通しの整理は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-083〜FR-085・FR-087・FR-089・FR-096、AC-095・AC-097。用語にも定義を追記。記録は specs/MIGRATION.md） |
| 143 | 整合パス（2026-11-18 本人意向）：新しい要望は足さず、既存の決定同士の矛盾と継ぎ足しの不整合を解消した。置き換え済みの項目（59・113・114・116・127・136）に置き換えの明記を畳み、項目66の「作業… | c | 置き場：#7007 README 自体（設計正本）（整合パスの記録）。変換：2026-12-05 バッチ B3 で廃止確定（記録は specs/MIGRATION.md） |
| 144 | リフィルと競合の扱い（2026-11-18 インタビューで確認した現行の事実と要件）：リフィルは新規の課題だけでなく Issue の更新の取り込みも含む。占有は競合を完全に防ぐ前提で設計せず、引き取り時の占有付け＋起動前… | c | 置き場：#7007 README 自体（設計正本）＋ specs/monitor/issue-monitor-autonomous-mode.md（リフィルと競合のモデル）変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-087・FR-090、AC-099。記録は specs/MIGRATION.md） |
| 145 | 待ち行列への入り口はラベルで制御する（2026-11-18 本人決定・見立て）：Auto Refill は常時オンとし、リフィルのオン／オフスイッチは廃止した。待ち行列に入れるかどうかは資格ラベル（名前は仮）で制御する：… | a- | 資格ラベル→Hold は無い（廃止どおり）。資格ラベルの表示と積極的な除外の表示は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-088・FR-089、AC-097・AC-098。記録は specs/MIGRATION.md） |
| 146 | 同時実行数の上限は2方式とし、待ち行列に上限は置かない（2026-11-19 決定）：同時実行数の上限の決め方は、(1) 自動算出（既定）：材料は端末の負荷（CPU・メモリ）だけとし、ツールの残量・制限は算出に混ぜない。… | a- | 同時実行数の上限→表示のみで編集は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-091・FR-092、AC-100。記録は specs/MIGRATION.md） |
| 147 | 優先度の初期値は入った順とし、依存関係も PM が制御する（2026-11-19 決定）：優先度の初期値は、待ち行列に入った順のままとする。自動ルールでは付けない。変更できるのは PM とユーザーだけとし、ユーザーが明示… | a | 開始待ち→入った順（Issue 作成順）が初期の優先度。着手順の並び替えあり変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-085・FR-086、AC-095・AC-096。記録は specs/MIGRATION.md） |
| 148 | Hold は廃止し、資格ラベルに一本化する（2026-11-19 決定。項目142の Hold の付け外しの権限の記述を置き換え）：Hold（gwt-hold）は廃止する。待ち行列に入れない制御は、資格ラベル（付いていな… | a- | 資格ラベル→Hold は無い（廃止どおり）。資格ラベルの表示と積極的な除外の表示は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-093、AC-101。記録は specs/MIGRATION.md） |
| 149 | 上位概念「タスク」を「テーマ」に改名する（2026-11-19 決定）：階層は プロジェクト → テーマ → 課題 → 子課題 とする。改名の対象は上位概念を指す「タスク」の用法であり、本書とモックの該当箇所（概念名・画… | a | 上位概念は「テーマ」（画面名はテーマ・課題）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md へ統合（FR-012、項目162と一体。記録は specs/MIGRATION.md） |
| 150 | 課題の状態語彙は6種に統一する（2026-11-19 決定）：状態は、開始待ち／実行中／入力待ち／詰まっている／エラー／完了 の6種とする。理由のない停止は状態として存在させない：課題が未完のままセッションが切れた場合は… | a- | 状態語彙→現モックは開始待ち／実行中／判断待ち／入力待ち／環境待ち／エラー／一時停止中／完了。6種への統一とは異なる（判断・入力の分離は DECISIONS の「対応待ち」と整合）。変換：2026-12-05 バッチ B13 で specs/core/work-item-model-unification.md へ統合（記録は specs/MIGRATION.md） |
| 151 | 現行にあってモックに無い機能3件は作らない（2026-11-19 決定。項目138の判断待ちを決着）：Recovery Center／ステータスバーの使用量ポップオーバー／ホットキー参照カードは、いずれも作らない。理由と… | 廃止 | Recovery Center／ステータスバーの一部を作らない決定（無いことが正）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md の対象外へ統合（記録は specs/MIGRATION.md） |
| 152 | 掲示板は記録専用・スレッド形式とし、実体はプロジェクトごとに選ぶ（2026-11-19 決定。項目95・項目16・スライス T-024 の前提を置き換え）：掲示板は記録専用とし、確認済み・要対応などの状態遷移の仕組み（状… | a- | 掲示板→記録・スレッド形式はある。正本は 2026-12-04 決定で Discussions（本項目の「実体はプロジェクトごとに選ぶ」より新しい決定が優先）。変換：2026-12-05 バッチ B13 で specs/gui/board-threading-and-providers.md へ統合（記録は specs/MIGRATION.md） |
| 153 | プロジェクトに属さないセッションの環境変数は、端末の既定セットを使う（2026-11-19 決定。項目102の未決を解消）：ホームの PM のような、プロジェクトに属さないセッションには、端末の既定セット（default… | a- | 端末の既定セット→設定節の default プロファイルが相当。変換：2026-12-05 バッチ B14 で specs/gui/profile-window.md へ統合（記録は specs/MIGRATION.md） |
| 154 | Closed の課題は、リンクから開くときだけ単体取得する（2026-11-19 決定。項目117の補足）：項目117（一覧に出さず、キャッシュや索引に抱え込まない）は維持する。そのうえで、他の画面や外部からのリンクで … | a | 通知・検索・テーマ詳細・エージェント履歴のリンク→Close 済み課題を単体で開く→「GitHub で Close 済みです」の表示（一覧には出ない）。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 155 | アプリヘッダーの「設定」はメニューに落とす（2026-11-19 決定）：全ページ共通ヘッダーのタブ行からは「設定」を外し、ヘッダーのメニュー（ドロップダウン）の中の項目とする。設定の画面自体は存続し、メニューから開ける… | a- | 設定の入口→ヘッダーに設定タブは無く、設定はツール画面内の節（結果として近い形）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md へ統合（FR-009・AC-011 を置き換え後の形に改訂。記録は specs/MIGRATION.md） |
| 156 | 初回セットアップとアカウント追加ウィザードのゲートを、モックで実挙動にした（2026-11-19 是正。項目51の実装漏れ）：項目51で「最低1件の登録＋サインインが済むまで次へ進めない」と決めたのに、モック v3 の初… | a- | モック操作の帯「初回セットアップ」→各ステップは条件を満たすまで「次へ」が理由つき無効（GitHub サインインのゲート、アカウントは最低1件の登録＋サインイン）；不足：設定からの再訪は、設定画面ではなくモック操作の帯のボタンから入る形で表現した |
| 157 | 判断キューの実体と項目の形を確定する（2026-11-19 深掘りインタビューで決定。項目62の単一キューの詳細化）：判断キューの実体は gwtd が機能として持つ（全セッションで共有する状態とし、PM のセッション側に… | a | 対応待ち→単一の判断キューの実体と項目の形 |
| 158 | 判断キューの運用を確定する（2026-11-19 決定）：(1) PM の一次処理：PM が答えられるものは PM がその場で閉じる。ユーザーへ上がるのは、製品・範囲の判断だけとする。(2) 回答の戻り経路：回答は gw… | a- | 判断キューの運用→回答・先送りはある。PM の一次処理の見せ方は未 |
| 159 | 原則：全ての操作は gwtd 経由とし、PM は全ての変更が可能とする（2026-11-19 決定）：gwt の全ての操作は、gwtd の型つき操作として用意する。画面だけ・手作業だけの操作は残さない。PM はその全部を… | c | 置き場：#7007 README 自体（設計正本）＋ specs/core/frontend-protocol.md（全ての操作は gwtd 経由の原則）。変換：2026-12-05 バッチ B18 で統合（FR-086〜FR-088・AC-038） |
| 160 | 積極的な除外は、資格とは別に残す（2026-11-19 決定。項目148の補足）：Hold は廃止のままとする。そのうえで、「資格ラベルを付けないこと（受動的に対象外であること）」と、「これは拾うなという明示的な除外指定… | a- | 資格ラベル→Hold は無い（廃止どおり）。資格ラベルの表示と積極的な除外の表示は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-094、AC-101。記録は specs/MIGRATION.md） |
| 161 | 掲示板の実体が外部サービスのときの障害時は、ローカルに貯めて復旧後に流す（2026-11-19 決定。項目152の補足）：掲示板の実体が Slack／Teams／GitHub Discussions のプロジェクトで、そ… | a | 掲示板→外部の障害時はローカルに貯め、送信待ちとして表示。変換：2026-12-05 バッチ B13 で specs/core/board-remote-discussion-sync.md へ統合（記録は specs/MIGRATION.md） |
| 162 | 「タスク」から「テーマ」への改名は全面とする（2026-11-19 決定。項目149の拡張）：項目149の改名は、上位概念を指す用法のすべてに適用する。画面名・導線名に加えて、行為の名前「タスク化」も「テーマ化」に置き換… | a | 上位概念は「テーマ」（画面名はテーマ・課題）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md へ統合（FR-012、項目149と一体。記録は specs/MIGRATION.md） |
| 163 | 状態「エラー」の立て直しは、基本は自動とし、繰り返す場合は PM 任せとする（2026-11-19 決定。項目150の補足）：エラーになった課題の判定と立て直しは、基本は自動で行う。何度もエラーを繰り返す場合は、自動の立… | a- | エラー→再試行の操作はある。繰り返す場合に PM 任せとする表示は未変換：2026-12-05 バッチ B10 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-095、AC-102。記録は specs/MIGRATION.md） |
| 164 | 同時実行数の上限が下がったときは、実行中は終えるまで待つ（2026-11-19 決定。項目146の補足）：自動算出で上限が下がったときは、動いているセッションはそのまま終えるまで待ち、新規起動だけを絞る。例外として、端末… | c | 置き場：#7007 README 自体（設計正本）＋ specs/monitor/（上限が下がったときは実行中を待つ）。変換：2026-12-05 バッチ B11 で specs/monitor/issue-monitor-autonomous-mode.md の FR-091 へ対応付け（バッチ B10 で取り込み済み。新規付番なし。記録は specs/MIGRATION.md） |
| 165 | 優先度の初期値「入った順」の起点は、Issue の作成順とする（2026-11-19 決定。項目147の確定形）：優先度の初期値は、資格のある課題を Issue の作成順に並べる FIFO とする。資格ラベルが付いた順で… | a | 開始待ち→入った順（Issue 作成順）が初期の優先度。着手順の並び替えあり。変換：2026-12-05 バッチ B11 で specs/monitor/issue-monitor-autonomous-mode.md の FR-085・AC-095 へ対応付け（バッチ B10 で取り込み済み。新規付番なし。記録は specs/MIGRATION.md） |
| 166 | 端末の既定の環境変数セットの置き場と、PM の環境変数を確定する（2026-11-19 決定。項目153の補足）：端末の既定セットは、環境変数画面で他の束と並べて置く（削除不可の印つきとする。モックでは項目153の反映で… | a- | 端末の既定セット→設定節の default プロファイルが相当。変換：2026-12-05 バッチ B14 で specs/gui/profile-window.md へ統合（記録は specs/MIGRATION.md） |
| 167 | 未着手は状態とは別に作らず、開始待ちに含める（2026-11-19 決定。項目150の未決を置き換え）：「未着手」という区分は、状態としても表示としても作らない。資格のある Open 課題は、すべて「開始待ち」で出す（待… | a | 状態に「未着手」を作らず開始待ちに含める。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 168 | Closed 課題を単体取得したときは、親テーマや子課題へ辿れる（2026-11-19 決定。項目154の補足）：リンクから Closed の課題を単体取得して開いたときは、その課題から親テーマや配下の課題へ辿れるように… | a | Close 済み課題の詳細→親テーマへの導線と子課題の扱いを表示。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 169 | エージェント履歴には PM の行を含める（2026-11-19 決定。項目68の一部を置き換え）：プロジェクト側のエージェント履歴は、PM を含む全員分を横断で見る形とする。項目68のうち「エージェント履歴から PM の… | a | モニター「エージェント履歴」→PM を含む全エージェントの履歴カード（PM には「PM」の印）。変換：2026-12-05 バッチ B18 で specs/gui/agent-windows-tabs-split.md へ統合（FR-005・AC-090） |
| 170 | 初回セットアップでは PM を必ず指名する（2026-11-19 決定。項目51の一部を置き換え）：初回セットアップの「エージェントと PM」のステップでは、PM の指名を必須とする。「台帳の先頭が務める」という仮置きは… | a- | モック操作の帯「初回セットアップ」→ステップ3「PM の指名」で候補から必ず1人を選ぶ（選ぶまで「次へ」は理由つき無効）；不足：設定からの再訪は、設定画面ではなくモック操作の帯のボタンから入る形で表現した |
| 171 | 置き換え済みの旧い決め方は、消さずに履歴として残す（2026-11-19 決定。以後の本書の運用方針）：決定が新しい決定で置き換わったときは、旧い記述を削除せず、置き換え注記（いつの・どの項目で置き換わったか）を付けて残… | c | 置き場：#7007 README 自体（設計正本）（置き換え済みの決定を履歴として残す運用方針）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 172 | テーマは GitHub の Issue として持つ（2026-11-19 決定。項目23・149の実体の確定）：テーマの実体は GitHub の Issue とし、配下の課題は sub-issue でぶら下げる。テーマの… | a- | テーマ→課題画面にある。GitHub の Issue であることの明示は未 |
| 173 | sub-issue で登録するのはテーマ→課題までとし、子課題は課題の本文内で管理する（2026-11-19 決定。項目31の一部を置き換え）：GitHub sub-issue の上限（親1件につき子100件まで等）を粒… | a- | 階層→テーマ→課題のみ表示。子課題の本文内管理の表示は未 |
| 174 | 実行環境のリストが空の場合は、起動時にセットアップへ入る（2026-11-19 決定）：プロジェクトで使える実行環境が1つも無い状態は、実行時の状態として残さない。リストが空の場合は、gwt の起動時に初回セットアップの… | a | ツール画面で実行環境をすべて「使わない」にした状態でモック操作の帯「初回セットアップ」→ステップ1に「実行環境が無いため、セットアップから始まります」 |
| 175 | 資格ラベルの占有の実体と解放を確定する（2026-11-19 決定。項目144・145と「自律駆動まわり」の節の詳細化）：(1) 取り込み時の「状態を変える」実体は、占有を表す状態への付け替えとする（ラベルを外すだけでは… | c | 置き場：#7007 README 自体（設計正本）＋ specs/monitor/（資格ラベルの占有と解放の実体）。変換：2026-12-05 バッチ B11 で specs/monitor/issue-monitor-autonomous-mode.md の FR-089・FR-090 へ対応付け（バッチ B10 で取り込み済み。新規付番なし。記録は specs/MIGRATION.md） |
| 176 | PM の優先度変更は、型つき指示＋CAS を通る（2026-11-19 決定。項目62・147の詳細化）：PM が課題の優先度を変えるときは、待ち行列を直接書き換えず、型つきの指示と CAS（compare-and-sw… | c | 置き場：#7007 README 自体（設計正本）＋ specs/pm/（PM の優先度変更は型つき指示＋CAS）。変換：2026-12-05 バッチ B18 で specs/pm/pm-agent.md へ統合（FR-180・AC-065） |
| 177 | ZCode の駆動方式の未決は、セット型として扱うことで解消する（2026-11-19 決定。項目86の未決を解消）：ZCode は、他のセット型 CLI と同じくセット型として扱う（バージョン固定を前提とする。実物確認… | a- | ZCode→セット型として扱う決定。ツール節に ZCode の明示は未。変換：2026-12-05 バッチ B9 で specs/gui/settings-agent-management-surface.md へ統合（FR-012。記録は specs/MIGRATION.md） |
| 178 | GitHub Copilot のプール行の残量は、公式値と実績で補う（2026-11-19 決定。項目121の補足）：プール行の残量は、公式の取り口で値が取れる分は公式値を出し、取れない分はプールを通った実績（gwt 自… | a | ツール画面の実行環境→GitHub Copilot のプール行（残量は公式値＋実績補完の注記つき）。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-025。項目215と一体。記録は specs/MIGRATION.md） |
| 179 | ドレイン停止のフローを確定する（2026-11-19 決定。項目56・70の一部を置き換え）：(1) 停止の確認ダイアログで「停止する」を押した時点で「停止待ち」に入り、新しい割り当てと PM の巡回はその場で止まる。動… | a- | ドレイン停止→「止めて閉じる」はあるが、進行中の仕事を終端まで進めるドレインとは異なる。変換：2026-12-05 バッチ B11 で specs/monitor/issue-monitor-autonomous-mode.md へ統合（FR-098・FR-099、AC-104。記録は specs/MIGRATION.md） |
| 180 | 性格（指示文）はそのまま通し、長さには上限を設ける（2026-11-19 決定。項目43の補足）：エージェントの性格文は、干渉チェックやシステム指示との優先順位のガードを設けず、そのまま通す（AGENTS.md と同じく… | a | エージェントの設定→性格（指示文はそのまま通す）、文字数と上限2,000字の表示、超過時は保存不可＋理由 |
| 181 | 推論レベル・速度の対応付けの丸めは下方向とし、結果は表に出さない（2026-11-19 決定。項目48の一部を置き換え）：エージェントの共通段階（項目48）をツール側の段階へ対応付けるとき、ツール側に無い段階は「その段階… | c | 置き場：#7007 README 自体（設計正本）（推論・速度の対応付けの丸め。結果は表に出さない決定） |
| 182 | テーマの自動記録の誤りを直す操作は、削除だけを用意する（2026-11-19 決定。項目23の補足）：PM が会話から自動記録したテーマが間違っていた場合の直しは、削除だけとする。テーマ同士の統合や、配下の課題の付け替え… | a | テーマ詳細→自動記録のテーマにだけ「削除」（確認つき）。統合・付け替えは置かない |
| 183 | フロントエンド型の隔離ホームは、プロジェクトを閉じても残し、削除で一緒に消す（2026-11-19 決定。項目66のライフサイクルの確定）：Hermes Agent／OpenClaw のプロジェクトごとの隔離ホーム（`.… | c | 置き場：#7007 README 自体（設計正本）（フロントエンド型の隔離ホームのライフサイクル）。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-015・AC-007。記録は specs/MIGRATION.md） |
| 184 | 検索の「意味で探す」の基盤は、現行のままローカルとする（2026-11-19 決定。項目15の基盤の確定）：意味検索の埋め込みは、現行実装のまま端末ローカルで作る（モデルは intfloat/multilingual-e… | c | 置き場：#7007 README 自体（設計正本）＋ specs/search/（意味検索の基盤はローカル）。変換：2026-12-05 バッチ B17 で specs/search/semantic-search-infrastructure.md へ統合（FR-427・AC-071。記録は specs/MIGRATION.md） |
| 185 | ターミナル表示の合格基準は、実機の再現手順とする（2026-11-19 決定。項目58の補足）：項目58の6要件の合否は、数値基準ではなく、実機での再現手順（bt で実証された問題の再現手順を実機で踏み、起きないことを確… | c | 置き場：#7007 README 自体（設計正本）＋ specs/terminal/（ターミナルの合格基準は実機の再現手順）。変換：2026-12-05 バッチ B17 で specs/terminal/terminal-emulation.md へ統合（FR-017・AC-053。記録は specs/MIGRATION.md） |
| 186 | アバターを含むエージェントの属性は、端末ローカルで確定する（2026-11-19 決定。項目96・T-018の前提の明記）：エージェント自体が端末ローカルである（端末を跨いだ共有は #7063 系のチーム開発の将来範囲で… | c | 置き場：#7007 README 自体（設計正本）（エージェントの属性は端末ローカルで確定） |
| 187 | 話題カードの件名は PM が付け、解決済みカードは残し続ける（2026-11-19 決定。項目69の補足）：ホームの話題カードの件名（タイトル）は、PM が内容を要約して付ける。解決済みカードは畳んだ状態で残し続け、検索… | a | ホーム→話題の件名は PM が付け、解決済みの話題を残す |
| 188 | 実行環境の単位は、プール対象とそれ以外で統一する（2026-11-19 決定。整合レビュー §2-1）：実行環境の行の単位は、プール対象のプロバイダーについてはプールに1行（プロバイダーのプール × 経由ツール × 実行… | a- | 実行環境→プール型の見た目。行の単位の統一は概ね反映 |
| 189 | 設定の置き場は「正本は1か所＋他はその場の上書き」とし、優先順位を明記する（2026-11-19 決定。整合レビュー §2-2）：同じ設定項目を複数の場所に置く場合は、正本を1か所に定め、他の場所の指定は「その場の上書き… | a- | 設定節→正本は1か所の形。上書き関係と優先順位の表示は未。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-016。記録は specs/MIGRATION.md） |
| 190 | 優先順の3系統は役割の違う別軸として明記し、起動候補の並びは合成結果とする（2026-11-19 決定。整合レビュー §2-3）：優先順には3つの別軸がある。(1) エージェントの並び順＝担当選びの優先度。(2) 実行環… | c | 置き場：#7007 README 自体（設計正本）（優先順の3系統は別軸とする決定） |
| 191 | 「止める」操作は2つに整理する（2026-11-19 決定。整合レビュー §2-4。「自律駆動まわり」の節の一部を置き換え）：止める操作は、(1) プロジェクト停止（自律駆動全体。項目56・179のドレイン方式）と、(2… | a- | 止める操作→一時停止／再開・止めて閉じるはある。2つへの整理の明示は未変換：2026-12-05 バッチ B11 で specs/monitor/issue-monitor-autonomous-mode.md の FR-097・AC-103 へ対応付け（バッチ B10 で取り込み済み。新規付番なし。記録は specs/MIGRATION.md） |
| 192 | ターミナルは入力できる実ターミナルとして扱う（2026-11-19 決定。整合レビュー §2-5。項目137のターミナル表示の前提を補足）：ターミナル表示は「見るだけ」の表示ではなく、browser-terminal（b… | a | モニターのセッション詳細「ターミナルを開く」→入力できる実ターミナル（今回追加）。変換：2026-12-05 バッチ B17 で specs/terminal/terminal-emulation.md へ統合（FR-018・AC-054。記録は specs/MIGRATION.md） |
| 193 | 「セッションを選ぶ」画面は廃止し、ターミナルは課題ごとに現行セッション1つとする（2026-11-19 決定。整合レビュー §2-6。項目37の「セッションを選ぶ（再開ピッカー）」を置き換え）：課題ごとに、その課題の現行… | 廃止 | 「セッションを選ぶ」画面の廃止（無いことが正）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md の対象外へ統合（記録は specs/MIGRATION.md） |
| 194 | PM 専用の実行環境リストを端末設定に持つ（2026-11-19 決定。整合レビュー §2-7）：PM のセッションが使う実行環境は、プロジェクト側の優先度リストとは別に、端末設定（アプリ設定の「あなたの PM」）に P… | a | 設定「あなたの PM」タブ→PM 専用の実行環境リスト（最後の1件は理由つきで外せない）。変換：2026-12-05 バッチ B18 で specs/pm/pm-agent.md へ統合（FR-181・FR-182・AC-066） |
| 195 | テーマ詳細では、テーマが GitHub の Issue であることを明示する（2026-11-19 決定。整合レビュー §2-8。項目172の見せ方の確定）：テーマの実体は GitHub の Issue である（項目17… | a- | テーマ詳細が無いため、GitHub の Issue である明示の置き場も無い |
| 196 | 設定の保存は全て自動保存に統一し、保存ボタンは置かない（2026-11-19 決定。整合レビュー §2-9）：設定の変更は、その場で自動保存される形に統一する。エージェント設定・実行環境の編集・起動候補・接続の設定など、… | a | 設定節→変更は即時反映し、保存ボタンを置かない。変換：2026-12-05 バッチ B14 で specs/core/settings-and-profiles.md へ統合（記録は specs/MIGRATION.md） |
| 197 | 実行場所（Host／Docker）は、実行環境とは別軸の「どこで実行するか」の選択とし、現行の検出ベースの形を踏襲する（2026-11-19 決定。整合レビュー §3 の Docker 論点）：(1) Docker 文脈… | a | 起動シート→実行場所（Host／Docker）を実行環境とは別軸で選択（今回追加）。変換：2026-12-05 バッチ B17 で specs/workspace/docker-devcontainer-ui.md へ統合（FR-027・FR-028・AC-026・AC-027。記録は specs/MIGRATION.md） |
| 198 | GitHub のサインインを、アカウント画面と初回セットアップで扱う（2026-11-19 決定。整合レビュー §3）：課題・テーマの実体が GitHub であるため、GitHub へのサインイン状態はアカウント画面に … | a- | GitHub のサインイン→アカウント追加（サインインを始める）はある。初回セットアップ側は未 |
| 199 | アカウントには削除・サインアウト・名前変更の操作を置き、API キー型の追加の入口を用意する（2026-11-19 決定。整合レビュー §3）：アカウントの詳細（アカウント画面の行から開く）で、表示名の変更、サインアウト… | a | ツール画面のアカウント行→アカウント詳細シート（表示名の変更・サインアウト・削除、API キーは伏せ字）；API キー型の追加はアカウント追加ウィザードの接続ステップで入口分岐。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-026・FR-027。削除の連動は項目78、入口の確定形は項目224・236。記録は specs/MIGRATION.md） |
| 200 | エージェントの並べ替えと削除を台帳に置く（2026-11-19 決定。整合レビュー §3）：エージェントの一覧（台帳）に、並べ替え（上へ・下へ。並び順は担当選びの優先度、項目190）と削除の操作を置く。削除には確認ダイア… | a | エージェント一覧→並べ替え（上へ／下へ）と削除（確認つき、PM と担当中は理由つき無効） |
| 201 | 課題への操作を課題詳細に置く（2026-11-19 決定。整合レビュー §3）：課題詳細で、コメントの投稿、課題の編集、課題を閉じる、ラベルの付け外し（自律駆動の対象にする・外すを含む）、優先度の操作（待ち行列の順序の上… | a | 課題詳細→コメント一覧と投稿欄（投稿で増える）、件名の変更、課題を閉じる（確認つき）、自律駆動の対象にする／外す。変換：2026-12-05 バッチ B12 で specs/gui/issue-window-primary-surface.md へ統合（記録は specs/MIGRATION.md） |
| 202 | PR・チェック・レビューは、独立画面を作らず課題詳細の節とする（2026-11-19 決定。整合レビュー §3）：課題に紐づく PR の状態、チェックの結果、レビューの状態（レビュー担当のエージェントを含む）は、課題詳細… | a | 課題詳細の「プルリクエスト」節→PR・チェック・レビューを節として表示（今回追加。独立画面は作らない）。変換：2026-12-05 バッチ B13 で specs/gui/issue-window-primary-surface.md へ統合（記録は specs/MIGRATION.md） |
| 203 | 初回セットアップは設定画面から再訪でき、PM の指名は候補から選ぶ形にし、既存利用者には移行の案内を出す（2026-11-19 決定。整合レビュー §3。項目51・100の補足）：初回セットアップの各ステップは、アプリ設… | a- | モック操作の帯「初回セットアップ」→PM は候補から選ぶ；既存利用者への移行の案内はプロジェクト設定シートとブランチ画面に表示；不足：設定からの再訪は、設定画面ではなくモック操作の帯のボタンから入る形で表現した |
| 204 | 未 Git 化フォルダの始め方と、閉じたプロジェクトの戻し方を用意する（2026-11-19 決定。整合レビュー §3）：Git 管理されていないフォルダを開くときは、その理由と始め方（そのまま開く／Git 化して開く）… | a- | 閉じたプロジェクトの戻し方→「開く」はある。未 Git フォルダの始め方は未。変換：2026-12-05 バッチ B17 で specs/workspace/workspace-initialization.md へ統合（FR-058・FR-059・AC-041・AC-042。記録は specs/MIGRATION.md） |
| 205 | 端末全体のログへの導線を端末側に置く（2026-11-19 決定。整合レビュー §3）：プロジェクト内のログとは別に、端末全体のログ（gwt 本体・更新・端末全体の動き）を見る画面を用意し、導線は端末側（アプリ設定）に置… | a | 設定「システム」タブのログへの導線→ログ画面（プロジェクト／端末全体の切替で端末全体のログ）。変換：2026-12-05 バッチ B19 で specs/gui/logs-window.md へ統合（FR-010・AC-007。記録は specs/MIGRATION.md） |
| 206 | アプリ設定に、言語・テーマ・OS 通知と音・不具合の報告・更新の時刻寄せを置く（2026-11-19 決定。整合レビュー §3）：アプリ設定（端末側）に、表示言語、ライト／ダークのテーマ、OS の通知と音、不具合の報告（… | a- | 設定節→テーマ・言語・更新はある。OS 通知と音・不具合の報告は未 |
| 207 | 同時実行数の上限は端末全体にも持つ（2026-11-19 決定。整合レビュー §3。項目146の補足）：同時実行数の上限は、プロジェクトごとの値（項目146）に加えて、端末全体の上限を持つ。プロジェクト別の上限は、端末全… | a- | 同時実行数の上限→プロジェクト別のみ。端末全体の上限は未。変換：2026-12-05 バッチ B14 で specs/core/settings-and-profiles.md へ統合（記録は specs/MIGRATION.md） |
| 208 | 他の端末の状況を見る画面は、この刷新では作らない（2026-11-19 決定。整合レビュー §3）：端末を跨いだ状態の可視化は #7063 系（チーム開発）の範囲とし、本刷新には含めない。競合の発生が見える形に残す既決（… | 廃止 | 他の端末の状況を見る画面は作らない（GEX は DECISIONS で留保）。変換：2026-12-05 バッチ B16 で specs/core/team-development-gex.md の対象外へ統合（記録は specs/MIGRATION.md） |
| 209 | 定期実行は gwt の製品機能としては持たない（2026-11-19 決定。整合レビュー §3）：定期実行（決まった時刻に取り込み等を動かす）の作成・一覧は、gwt の機能としては用意しない。モック内の「毎日 6:00」… | 廃止 | 定期実行は製品機能として持たない（無いことが正）。変換：2026-12-05 バッチ B16 で specs/gui/gui-full-refresh.md の対象外へ統合（記録は specs/MIGRATION.md） |
| 210 | フックは、スクリプトを登録する場所を設定に用意する（2026-11-19 決定。整合レビュー §3）：フックの画面は、監査と再生成だけでなく、利用者のスクリプトを登録する場所（タイミングの選択とスクリプトの指定）も持つ。… | a | ツール画面のフックの節（Hook Center）→監査・修復・版のずれ（binary skew）・信頼（trust）・遅い handler・利用者スクリプトの登録。変換：2026-12-05 バッチ B19 で specs/skills/skill-system-and-hooks.md へ統合（FR-216・AC-108。記録は specs/MIGRATION.md） |
| 211 | 通知は3分類（判断／完了報告／情報）とし、回数表示を入れる（2026-11-19 決定。整合レビュー §3。#7007 本文の要求の確定）：通知には「判断」「完了報告」「情報」の分類を持たせ、通知の画面では分類が読める形… | a | ヘッダーのベル（未読バッジ）→通知画面→3分類（判断／完了報告／情報）のタブと件数、今日・昨日のグループと件数、未読ドット＋太字。変換：2026-12-05 バッチ B19 で specs/gui/notification-toast-center.md へ統合（FR-022・AC-021。記録は specs/MIGRATION.md） |
| 212 | ログの絞り込み・索引の再構築・状態の内訳は、プロジェクト共通の機能として揃える（2026-11-19 決定。整合レビュー §3）：プロジェクトごとの画面の機能差（KeibaDB 側にだけ無い、等）は作らず、ログのプロセス… | a | ログ画面の絞り込み（レベル・文字列）と、検索画面の索引の状態・「索引を作る」を、どのプロジェクトでも同じ機能として用意。変換：2026-12-05 バッチ B19 で specs/gui/logs-window.md へ統合（FR-011・AC-008。索引の再構築・状態の内訳の画面側は search-window（バッチ B26）と相互参照。記録は specs/MIGRATION.md） |
| 213 | 掲示板は利用者も投稿でき、投稿も記録として残る（2026-11-19 決定。整合レビュー §3。項目152の補足）：項目152の「記録専用」は、状態管理の仕組み（確認済み・要対応などの遷移）を持たないという意味であり、利… | a | 掲示板→利用者も投稿でき、記録として残る。変換：2026-12-05 バッチ B13 で specs/gui/board-window.md へ統合（記録は specs/MIGRATION.md） |
| 214 | 「Tool 待ち」は状態ではなく、開始待ちに付く理由表示とする（2026-11-19 決定。整合レビュー §3。項目174の語彙上の位置づけの確定）：項目174の「Tool 待ち」は、状態語彙6種（項目150）には入れず… | a- | 「Tool 待ち」→環境待ちの理由表示に近いが語彙は異なる。変換：2026-12-05 バッチ B13 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 215 | GitHub Copilot のプール行を置く（2026-11-19 決定。整合レビュー §3。項目121の一部と未決事項を置き換え）：項目121で「プール画面のサンプルが未決のためモックには追加していない」とした Gi… | a | ツール画面の実行環境→GitHub Copilot のプール行。変換：2026-12-05 バッチ B8 で specs/usage/multi-account-pool-proxy.md へ統合（FR-025。残量は項目178。記録は specs/MIGRATION.md） |
| 216 | Issue #7007 の本文を、現在の決定に合わせて更新する（2026-11-19 決定。整合レビュー §4）：#7007 の Issue 本文に残っていた旧い前提（「UI は英語が正」「Home からの4面構成」「タ… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：バッチ B5 では別表 D1 の関係項目のためスキップ（記録は specs/MIGRATION.md） |
| 217 | 監査是正の記録（2026-11-19。Fable レビュー59件の実物検証に基づく）：製品 UI の言語は日本語を正とし、項目14・60に置き換え注記を付けた。項目159に開始・停止の例外（項目62(4)・#7663）を… | c | 置き場：#7007 README 自体（設計正本）（監査是正の記録。「製品 UI は日本語を正」は DECISIONS 2026-12-04（英語のみ）で上書き済み）。変換：バッチ B5 では別表 D1 の関係項目のためスキップ（記録は specs/MIGRATION.md） |
| 218 | 完了した課題の扱い（2026-11-19 決定。監査 B-7。本人の承認により推奨どおりで確定）：GitHub で Close された課題は、Close の取り込みが済んだ時点で課題の一覧から消える（項目117・154の… | a- | 完了した課題→完了表示はある。Close の時点を起点にする扱いは未。変換：2026-12-05 バッチ B13 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 219 | 起動・立て直しの決定者は Monitor に一本化する（2026-11-19 決定。監査 B-10。本人の承認により推奨どおりで確定）：セッションの起動と立て直しの実行は Monitor だけが行う（項目62）。PM は… | a- | 起動・立て直し→起動シートと再試行はモニター側にある。変換：2026-12-05 バッチ B11 で specs/monitor/issue-auto-improve-monitor.md へ統合（FR-175、AC-046。記録は specs/MIGRATION.md） |
| 220 | 実行環境リストは空にできない（2026-11-19 決定。監査 B-11。本人の承認により推奨どおりで確定）：プロジェクトの「利用可能な実行環境」のリストは、最後の1件を外せない。最後の1件では「外す」操作を無効にし、そ… | a- | 実行環境リスト→削除操作自体が無いため空にはならない（不変条件の見せ方は未） |
| 221 | アカウント画面の行の単位は端末に1行を正とする（2026-11-19 決定。監査 B-12。本人の承認により推奨どおりで確定）：アカウント画面の行の単位は項目73（端末に1行）を正とする。プロジェクトごとに存在する現在の… | a- | アカウント節→行の単位は概ね端末に1行。変換：2026-12-05 バッチ B9 で specs/usage/multi-account-pool-proxy.md へ統合（FR-029。項目234の置き換え後の形。記録は specs/MIGRATION.md） |
| 222 | プール対象の線引きの理由を統一する（2026-11-19 決定。監査 B-13。本人の承認により推奨どおりで確定）：プール対象（項目91・121の6種）の理由は「複数アカウントの運用が公式に可能なもの」に統一する。使用量… | c | 置き場：#7007 README 自体（設計正本）（プール対象の線引きの理由の統一）。変換：2026-12-05 バッチ B9 で specs/usage/multi-account-pool-proxy.md へ統合（FR-028。記録は specs/MIGRATION.md） |
| 223 | 「入力待ち」と「詰まっている」の境界を発生源で分ける（2026-11-19 決定。監査 B-14。本人の承認により推奨どおりで確定）：セッションが生きていて、利用者や PM の応答を待っている状態は「入力待ち」とする。応… | a | 対応待ち→入力待ちと詰まっているを発生源で区別。変換：2026-12-05 バッチ B13 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 224 | API キー型の追加入口とプール対象の関係（2026-11-19 決定。監査 B-16。本人の承認により推奨どおりで確定）：アカウント追加の入口は接続の型の選択で分ける（項目199）。プール対象かどうかは入口では決まらず… | a- | API キー型→追加の入口自体が未（項目199） |
| 225 | Issue 側にだけある要件を正本へ取り込む（2026-11-19 決定。監査 C-8。本人の承認により推奨どおりで確定）：#7007 本文の受け入れ条件のうち製品品質の基本に当たるものは、本書を正として取り込む。対象は… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 226 | ホームの判断カードは会話形式にする（2026-11-19 本人指示。項目119の具体化）：項目119の「チャットであることを最優先」は表面のスタイル（グレーの地、白いバブル、ピル形ボタン）だけでは不十分で、判断カードの中… | a | ホームの会話内判断カード→その場で選択・自由入力で回答 |
| 227 | ホームの返信は下部の入力欄に一本化する（2026-11-19 本人指示。項目69・65の実装方法の変更）：話題カードごとに返信欄を置く形は冗長なため廃止する。返信は各話題の返信アイコンから行い、押すと下部の入力欄に返信先… | a | ホーム→返信は下部の入力欄に一本化 |
| 228 | ホームの話題の見せ方は、カードで分割せず1本のタイムラインにする（2026-11-19 本人所感を受けたアビサル提案で実施。項目119・226の「話題をカードとして見せる」部分を置き換える）：スレッド（話題ツリー、項目6… | 廃止 | 項目229（タイムライン形式に統一）で置き換え。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 229 | ホームは Muse や ChatGPT のようなタイムライン形式のチャット表示に統一する（2026-11-19 本人指示。項目228を置き換える）：話題の区切り行も置かず、話題は見た目では区切らず発言の流れだけで示す。ど… | a | ホーム→タイムライン形式・時系列順（下が最新） |
| 230 | タイムラインの並びは時系列順で、一番下が一番新しい（2026-11-19 本人指示）：ホームのタイムラインは通常のチャットと同じく上が古い・下が新しい並びとし、新しい話題と返信は一番下へ追加する（新しい話題は、解決済みの… | a | ホーム→タイムライン形式・時系列順（下が最新） |
| 231 | チャット上部のターミナル表示ボタン（▶）はスクロールに埋もれさせない（2026-11-19 本人指示）：PM の出力（ターミナル表示）へのボタンはチャットの先頭に置いたままだと、一番上までスクロールしないと届かない。チャ… | a- | PM のターミナル→モニター経由で開ける。チャット上部の固定ボタンは未 |
| 232 | テーマの完了累計は GitHub 集計から都度作る（2026-11-19 決定。第2ラウンド監査 J-1、本人の選択により確定）：項目218の「テーマへの完了の集計は、その日のクローズ記録から作る」のうち、テーマへの完了… | a | テーマ詳細→完了の累計（GitHub 集計から都度作る旨の説明つき） |
| 233 | 実行環境リストが空になる経路の扱い（2026-11-19 決定。第2ラウンド監査 J-2、本人の選択により確定）：(1)「外す」操作の最後の1件ガード（項目220）は維持し、PM 専用の実行環境リスト（項目194）にも同… | a- | 実行環境リスト→削除操作自体が無いため空にはならない（不変条件の見せ方は未） |
| 234 | ツール側の行はアカウント画面から外す（2026-11-19 決定。第2ラウンド監査 J-3・J-6、本人の選択により確定。項目221の一部を置き換え）：フロントエンド型ツール（Hermes Agent／OpenClaw／… | a- | アカウント節とツール節→同じ画面に同居しており「外す」決定には未追随。変換：2026-12-05 バッチ B9 で specs/usage/multi-account-pool-proxy.md へ統合（FR-030。記録は specs/MIGRATION.md） |
| 235 | 判断待ちは「詰まっている」の理由分類のままとし、判断キュー経由の例外を明記する（2026-11-19 決定。第2ラウンド監査 J-4、本人の選択により確定）：判断待ちは、項目150の「詰まっている」の理由分類（判断待ち）… | a- | 判断待ち→現モックは独立の状態として表示（「詰まっている」の理由分類とは異なるが、DECISIONS の「対応待ち」一本化と整合）。変換：2026-12-05 バッチ B13 で specs/gui/issue-window-sole-work-surface.md へ統合（記録は specs/MIGRATION.md） |
| 236 | API キー型の入口では契約の型でプール入りを決める（2026-11-19 決定。第2ラウンド監査 J-5、本人の選択により確定。項目224の文面を是正）：アカウント追加の API キー型の入口（項目199）では、その入… | a- | API キー型→追加の入口自体が未（項目199） |
| 237 | 話題の件名と経過時刻をメタ行に小さく出す（2026-11-19 決定。第2ラウンド監査 J-7、本人の選択により確定）：ホームのタイムラインでは、話題の件名（項目187）と経過時刻を、話題の最初の PM 発言のメタ行に、… | a | ホーム→話題の件名と経過時刻をメタ行に表示 |
| 238 | 誤送信時の話題の付け替え操作は用意しない（2026-11-19 決定。第2ラウンド監査 J-9、本人の選択により確定）：返信先の話題を間違えて送った場合の付け替え操作は用意しない。直しは、その発言の削除＋正しい話題への再… | a | 誤送信時の話題の付け替え操作を用意しない（作らないことが適合） |
| 239 | 返信の単位は「話題」と定義する（2026-11-19 決定。第2ラウンド監査 J-10、本人の選択により確定）：項目227・229の「返信」の単位は「話題」とする。返信先への参照（引用）のジャンプ先だけを「発言」と呼ぶ。… | a | 返信の単位は「話題」 |
| 240 | 決着した話題は畳まれて解決済みの一覧側へ移る（2026-11-19 決定。第2ラウンド監査 J-11、本人の選択により確定）：話題は、決着した時点で畳まれて「解決済み」の一覧側へ移る。解決済みの一覧で開けば、タイムライン… | a | 決着した話題は解決済みの一覧へ移る |
| 241 | プロジェクト名は最初の PM 発言にだけ付ける（2026-11-19 決定。第2ラウンド監査 J-12、本人の選択により確定）：項目229のプロジェクト名の付け方を確定する。付けるのは話題の最初の PM 発言のメタ行だけ… | a- | プロジェクト名→現モックは各発言にプロジェクト札を付ける（最初の発言だけではない） |
| 242 | 受け入れ条件 AC-2 は判断待ち画面で満たす（2026-11-19 決定。第2ラウンド監査 J-13、本人の選択により確定）：#7007 本文の AC-2（判断待ちが画面上部に常時見える）は、判断待ち画面（キュー側）で… | a | 受け入れ条件 AC-2 は対応待ち画面で満たす |
| 243 | 実行環境の候補はリストの先頭から順に試し、フラグで事前に除外しない（2026-11-19 本人指示）：実行環境がレート制限などで使えない場合は次の候補へ進むが、その進み方は「設定されている実行環境リストを先頭から順に試す… | c | 置き場：#7007 README 自体（設計正本）＋ specs/core/agent-tool-configuration.md（実行環境の候補は先頭から順に試す）。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-018・AC-009。項目251(3) の申し送りも FR-019 として消化。記録は specs/MIGRATION.md） |
| 244 | 項目225の AC 引用を是正し、未是正一覧の所在を明記する（2026-11-19 是正。第2ラウンド監査の成立指摘に基づく）：項目225の「0件と unknown（取得できていない状態）の区別（AC-8）」は、#700… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 245 | 第2ラウンド監査是正の記録（2026-11-19。Fable 103件＋Grok 38件の照合結果に基づく）：照合の内訳は、成立111件／不成立2件／判断が要る15件／未確認13件。不成立2件（デザイン指摘 D1-1・D… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：2026-12-05 バッチ B5 で廃止確定（記録は specs/MIGRATION.md） |
| 246 | 第1ラウンド監査 未是正 A 分類のスライス切り直しの実施記録（2026-11-20。本人指示「リリースするまで対応を進める」に基づく）：項目217で未是正のまま残った A 分類16件を現行の正本とモックで再確認した結果… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：2026-12-05 バッチ B6 で廃止確定（記録は specs/MIGRATION.md） |
| 247 | 描画実測で「要修正」となった判断待ちの見つけやすさを是正する（2026-11-20。本人指示「リリースするまで対応を進める」に基づく。第2ラウンド監査の未確認13件の描画実測で、追4-1と229-4-1が「要修正」と判定… | a- | 判断待ちの見つけやすさ→対応待ちの入口と件数表示で概ね対応 |
| 248 | 判断待ち画面の「あとで」を、先送りの操作として定義する（2026-11-20。本人の指摘「『あとでしました』とは？『あとで』このボタンは何のためにあるのですか？」に基づく）：判断カードの「あとで」には専用の処理が無く、判… | a | 対応待ち→「あとで」は先送りの操作（末尾へ＋印） |
| 249 | モック全画面の横断監査で見つけた低レベルの不整合（文言・色・件数・並び・ボタンの意味）をまとめて是正する（2026-11-20。本人指摘「この程度の問題が発生するのはやめてもらいたい」を受けた再発防止の横断監査。全画面を… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：2026-12-05 バッチ B6 で廃止確定（記録は specs/MIGRATION.md） |
| 250 | タイムラインの並び順を是正する（2026-11-20。本人指摘）：実物確認の結果、未解決の話題の内部順序は項目230どおり（上が古い・下が新しい）だったが、解決済み一覧がタイムラインの下＝新しい側に置かれていて、全体の時… | a | ホーム→タイムライン形式・時系列順（下が最新） |
| 251 | 項目249の横断監査で「判断が要るため残したもの」4件を、推奨案どおりに是正する（2026-11-20。設計確認は推奨設定で決める方針（2026-11-19 本人指示）に基づく）：(1) テーマ一覧の統計行を一覧基準へ合… | c | 置き場：#7007 README 自体（設計正本）（文書・監査・是正の記録）。変換：2026-12-05 バッチ B6 で廃止確定（残存要件3件の申し送りあり。記録は specs/MIGRATION.md）。(3) はバッチ B7 で消化（FR-019） |
| 252 | 「セッションの始め方」を実行環境の実行時指定から外す（2026-11-20 本人決定）：セッションの始め方（新規／前回の続きから）は、アカウント＋ツールの組の性質ではなく、その課題をどう進めるかの話であり、決める場所は起… | a- | 起動シート→始め方はブランチの新規／既存のみ。「前回の続き」等は実行時指定に含めていない。変換：2026-12-05 バッチ B7 で specs/core/agent-tool-configuration.md へ統合（FR-017・AC-008。記録は specs/MIGRATION.md） |
| 253 | モバイル体験の基準は Muse アプリと同等とする（2026-11-24 本人指示）：項目54のモバイル幅のレイアウト規定（約390pxで主要画面が読める・操作できる形）は、崩れないための下限として維持する。その上で、モ… | a | 全画面→390px で主要操作が成立（検証済み）。変換：2026-12-05 バッチ B18 で specs/gui/mobile-remote-access.md へ統合（FR-013・AC-016） |
| 254 | チャットで返答待ちの間は、返答待ちであることが分かる表示を出す（2026-11-24 本人指示）：PM とのチャット（ホーム）で、利用者が送信してから応答が完了するまでの間、Muse アプリと同様に、応答を生成中であるこ… | a | ホーム→送信後に「（PM 名）が応答を生成しています」の返答待ち表示 |
| 255 | エージェント設定に任意の「実行環境の優先度」を持つ（2026-11-24 本人決定、Issue #7846）。未設定ならプロジェクトの優先度（項目82）を使う。設定時は、プロジェクトの「利用可能な実行環境」に含まれるもの… | a | エージェントの設定→実行環境の優先度（未設定ならプロジェクトの優先度を使う旨とその並びを表示、設定すると並べ替え・追加・削除） |
| 256 | 実行環境が削除されたときは全エージェントの優先度リストから同時に外す（2026-11-24 本人決定、Issue #7846）。プールのアカウントを削除しても、プールの実行環境が残る間はその参照を維持する。削除で空になっ… | c | 置き場：#7007 README 自体（設計正本）（実行環境が削除されたときの優先度リストの追随。項目255と対のモデル） |
| 257 | PM とのチャットで画像とファイルを添付できる（2026-11-24 本人指示）：PM とのチャット（ホーム）の入力欄から、本文と一緒に画像とファイルを添付して送信できるようにする。添付の方法は、添付ボタンからの選択、入… | a | ホームの入力欄の添付ボタン→チップ表示（取り消し可）→送信すると画像は会話にサムネイル |
| 258 | 会話の折りたたみを廃止し、スクロールによる遅延読み込みにする（2026-11-24 本人決定）：PM とのチャットで実際に起きた問題への対応。PM の応答は送信と同分に出ていたのに、応答を含む11件の記事が会話の折りたた… | a | ホーム→会話の折りたたみをせず遅延読み込み |
| 259 | コマンドパレットにしか入口が無かった5操作の扱い（2026-11-26 決定、Issue #7882。自律実行の既定判断で、オーナーが上書きできる）：(1) Recovery Center は廃止する。項目151で「作ら… | 廃止 | コマンドパレットにしか入口が無かった5操作の扱い（Recovery Center 等は作らない）。変換：2026-12-05 バッチ B6 で廃止確定（記録は specs/MIGRATION.md） |

## 第3部　監査で挙がった面・機能の不足（面単位）

4席の監査（Claude Code 席 A1〜A16・B1〜B24、ChatGPT 席の経路監査、Claude ウェブ席の「9面でも足りない面」）を統合した、面単位の不足一覧。第1・2部の行単位の分類と対応する。状態は本モックの現時点。

| 面・機能 | 状態 | 内容と残り |
|---|---|---|
| 仕様（SPEC）の閲覧 | 解消済み（今回） | 仕様画面（領域別・検索・詳細）と課題詳細からの導線を追加。残：版のピン留め記録は tasks 側 |
| アプリ設定 | 解消済み（設定画面） | 設定を独立画面化（サイドバー「この端末」、タブ8つ：一般／あなたの PM／ワークツリー／エージェント／環境プロファイル／AI／計測／システム）。PM の設定は「あなたの PM」、System（ログイン時に開く・ログへの導線）は「システム」、Issue Monitor の設定はプロジェクト設定シート（調整値は「詳細設定」）で解消 |
| エージェント登録・変更 | 解消済み（エージェントの設定・一覧） | 登録シートと設定シート（ツール・実行環境）に加え、特性（推論・速度・性格）・アバター設定・並べ替え・削除・実行環境の優先度を追加して解消 |
| プロジェクト管理 | 解消済み（プロジェクト画面・プロジェクト設定シート・ブランチ画面） | プロジェクト画面（開く／閉じる／追加／最近使ったもの）、プロジェクト設定シート（自律駆動・同時実行上限・既定の実行環境の優先度・担当 PM）、Bare＋Worktree 移行フロー（ブランチ画面）で解消 |
| 対話できるターミナル | 解消済み（今回・基本） | 入力・再開・対応待ちからの回答導線を追加。残：IME・選択コピー・URL を開く・スクロールバック、過去のセッション履歴の一覧 |
| エージェントの手動起動 | 解消済み（今回） | 起動シート（対象・実行場所・ブランチ）を追加。残：起動候補（Candidates）の管理、3段ウィザード、前回設定で起動 |
| PM 自体の面 | 解消済み（設定「あなたの PM」） | PM カード（状態・再起動）と報告タブ（読み取り専用）に加え、設定「あなたの PM」タブ（いまの PM・指名の変更・PM の状態・PM 専用の実行環境リスト・継続指示・あなたのタスク（User Tasks）・PM が起動できないときの案内）で解消 |
| 課題詳細の PR 情報 | 解消済み（今回・要約） | PR 節（CI・レビュー・マージ・SHA・試行回数・自動マージ）を追加。残：失敗したジョブ／テストの内訳、close 候補の提示 |
| 通知（トーストと通知センター） | 解消済み（通知画面） | ヘッダーのベルの未読バッジ、通知画面（3分類のタブ・今日／昨日のグループ・未読ドット＋太字・すべて既読にする）、トースト |
| ログ・診断 | 解消済み（ログ画面） | プロジェクト／端末全体の切替、レベル・文字列の絞り込み、終了コード、「診断をコピー」「診断を書き出す」 |
| 更新とリリースノート | 解消済み（リリース画面） | 更新の確認→適用シート（稼働中は一時停止して今すぐ適用の選択肢）→適用後の版とログ記録、版ごとのリリースノート |
| ブランチ・ワークツリー | 解消済み（ブランチ画面） | この端末のローカルリポジトリのブランチ（追跡先との差・課題番号リンク）とワークツリー（片付け可否と理由）、読み取り専用のファイル閲覧。旧 File Tree や独立 PR ブラウザは復活させていない。残：独立ウィンドウとしてのリポジトリブラウザは置かない（gui/repository-browser-window を a- とした理由） |
| 検索 | 解消済み（検索画面） | 探し方2種・範囲9種・索引の状態パネルと「索引を作る」・0件の2種の出し分け。残：正規化の規則そのものは画面に出ない（search/semantic-search-normalization を a- とした理由） |
| Docker の実行場所 | 一部 | 起動シートで Host／Docker を選べる。残：サービスの選択・準備の段階表示・ビルド出力 |
| モバイルの端末認可 | 解消済み（設定「システム」） | モバイルの接続（ペアリングコード・接続中の端末・失効） |
| 不具合の報告と承認 | 解消済み（不具合の報告シート） | 送る内容のプレビュー＋「承認して送る」、送信履歴（送信済み／保留／不確実 Uncertain）。入口は設定の一般・モニターの起動エラー行（前面ダイアログ）・モバイルの「その他」 |
| サーバー URL と稼働指標の帯 | 解消済み（全画面共通フッターの帯） | サーバーの URL＋コピー、gwt／gwtd の CPU・メモリ、キューの件数、「詳細」のプロセス表。モバイルでは URL・キュー・詳細のみ |
| システムトレイ | 解消済み（設定「システム」のトレイのメニュー例） | メニューの項目と判断待ち件数バッジ・バッジ表示トグル、ログイン時に開く（照会中→失敗→もう一度試す）。トレイ自体はアプリ外のため、設定内のメニュー例として表現 |
| 初回セットアップ・案件移行 | 解消済み（初回セットアップ・ブランチ画面） | 4ステップの初回セットアップ（前提の確認・GitHub サインインのゲート・アカウントとエージェント・PM の指名）、実行環境が無い状態からの入口、移行の案内（プロジェクト設定シート・ブランチ画面）。残：設定からの再訪は、設定画面ではなくモック操作の帯のボタンから入る形で表現した |
| 音声入力（VOICE SPEC） | 母集団の外 | 参照のみで実体ファイルが無く、転記もされていない。モックにも無い |

既存面の機能不足（Claude Code 席 B1〜B24 の要約。「解消済み」の印が無いものは残）：判断カードの「あとで」の見せ方（B1、一部対応）、先送りの自動再提示（B2）、対応待ちの並び替え（B3）、課題詳細の本文・コメント・編集（B4・B23、解消済み：課題詳細の本文・コメント・件名の変更・閉じる）、失敗ジョブの内訳（B5、PR 節で一部解消）、モニター行のツール種別表示（B6、解消済み：色ドット＋種別名）、共有資源の待ちの詳細（B7）、自動開始の kill switch と上限編集（B8、上限編集は解消済み：プロジェクト設定シート。kill switch は残）、掲示板の自分宛・未読・リンク（B9）、使用量の枠の内訳と常時表示（B10）、アカウントの削除・名前変更・API キー型（B11、解消済み：アカウント詳細シートとウィザードの接続ステップ）、ツールの削除予告と影響表示（B12）、実行環境の新規作成・削除（B13）、ワークツリー設定の保存先・検証（B14）、プロジェクト行の最終活動・既定シェル（B15）、ヘッダーのプロジェクト名の常時表示（B16）、ホームの範囲拡大フローの選択肢の出し方（B17）、Gemini CLI の導入候補（B18、今回除去済み）、「その他」シートのバージョン・ログ導線（B19、解消済み：モバイルの「その他」からリリース画面・ログ画面）、モバイルのプロジェクト切替（B20）、モバイルの課題の絞り込み（B21）、空状態の作り分け（B22）、デザインシステムとモックの対応づけ（B24）。

経路の確認（ChatGPT 席の11経路。「入口→操作→期待結果」で照合）：

| 経路 | 結果 |
|---|---|
| 初回起動→プロジェクトを開く→端末 PM と話す | 到達（初回セットアップの前提の確認→PM の指名→完了を追加。入口はモック操作の帯） |
| PM への指示→課題化→担当の起動→入力待ち→回答→PR→完了 | 到達（今回の欠落埋めで、入力・回答・PR 節まで通る） |
| 対応待ち（判断・入力・環境・エラー）→理由の確認→回答／再試行 | 到達 |
| プロジェクトの追加・移行・閉じる・再度開く | 到達（移行は Bare＋Worktree 移行フローで到達） |
| エージェントの登録・設定変更・手動起動 | 到達（今回追加） |
| 仕様の検索→版と AC の確認→出典課題へ | 到達（今回追加） |
| 障害時のログ確認→不具合の報告→承認 | 到達（ログ画面→診断をコピー／書き出す、不具合の報告シート→承認して送る→送信履歴） |
| 更新の確認→適用→リリースノート | 到達（リリース画面） |
| モバイルのペアリング→失効 | 到達（設定「システム」のモバイルの接続） |
| Docker での起動→準備の進捗→ターミナル | 一部到達（実行場所の選択のみ） |
| 検索→索引の健全性→再構築 | 到達（検索画面の索引の状態→索引を作る→正常） |

## 第4部　廃止・撤去（モックに入れてはいけないもの）

後続の決定で廃止・置換されたもの。モックに無いことが正しく、欠落 (b) には数えない。

- 自由配置キャンバスと窓の自由配置（置き換え先：画面の固定レイアウト）
- File Tree（独立面としては撤去。`workspace/file-tree-browser` 仕様のビューアは、ブランチ画面内の読み取り専用閲覧として内蔵するのが正とし、第1部では a- とした）
- Console ウィンドウ
- GUI 内の PR 一覧と詳細（独立ブラウザ。PR 情報は課題詳細の節に置く）
- Custom Agents（任意 CLI コマンドの登録）
- Agent Backends
- 使用率のしきい値
- メモウィンドウ
- コマンドパレット（入口が無かった操作の扱いは #7007 項目259）
- Intake レーン
- 「セッションを選ぶ」画面、Recovery Center、Your PM の独立ページ
- アバターのアニメーション、「作業の出力行数」の設定
- 他の端末の状況を見る画面、定期実行の製品機能
- Gemini CLI（#4660 で撤去済みのツール。導入候補から今回除去）

## 第5部　個別の確認項目の結果

- **#8144（1課題に2人の担当）**：(1) 1課題に2人を表示できること — 課題 #8144 の詳細で担当2人（若葉・千景）を表示することを実地確認した。(2) 入力待ちの担当だけに回答が届くこと — 対応待ちの入力項目は千景あてのセッションに分離され、宛先が明示され、回答はそのセッションにだけ届くことを実地確認した。2件は別々に合格。
- **スコープ決定（2026-12-04 17:45、指定なし＝全体）**：初期状態（指定なし）で送信でき、タグが「全体」になること／プロジェクトを1つ選ぶと範囲とタグがそれになること／選択を全部外すと全体に戻りそのまま送れることを実地確認した（自動検証 A1〜A11）。
- **モニター画面の重なり**：主要要素の bounding box の重なりチェックを幅 2048／1440／1150 × 両テーマで実施し、重なりなし・セッション名の列が潰れていないことを確認した（幅 1240 以下では詳細パネルを一覧の下に置く単列レイアウト）。

## (b) 残件の一覧

(b) は 0 件（2026-12-04 の更新で解消）。前回の (b) 61件（第1部19件＋第2部42件）は、第1弾・第2弾の実装（画面14・初回セットアップ・各シート）を受けて次のとおり再分類した。各行の理由・対応先・残る不足は各部の行に記載した。

- **a へ 53件**：第1部15件（`core/agent-distribution-routes-and-setup`、`core/always-on-performance-measurement`、`core/gwt-feedback-reporting-path`、`core/tray-only-browser-front-door`、`git/git-view-branch-linkage`、`gui/agent-color-coding`、`gui/logs-window`、`gui/mobile-remote-access`、`gui/notification-toast-center`、`gui/release-notes-window`、`gui/runtime-health-status-strip`、`gui/server-url-surface`、`search/lessons-semantic-search`、`search/semantic-search-infrastructure`、`gui/error-report-dialog-foreground`）＋第2部38件（項目15、20、24、26、47、48、52、53、57、86、94、97、100、108、128、129、130、131、154、168、169、174、178、180、182、194、199、200、201、205、210、211、212、215、232、254、255、257）
- **a- へ 7件**：第1部3件（`gui/repository-browser-window`、`search/semantic-search-normalization`、`workspace/file-tree-browser`）＋第2部4件（項目51、156、170、203。不足は「設定からの再訪は、設定画面ではなくモック操作の帯のボタンから入る形で表現した」）
- **c へ 1件**：`core/team-development-gex`（GEX は DECISIONS で後段・留保。単一端末のモックには入れない）
- あわせて、(a-) だった `core/frontend-shared-state-model` と `core/notification-error-bus` は残る不足が無くなったため a へ上げた（(b) の件数には影響しない）。
