---
id: agents-never-stop
title: "実装エージェントを止めない — queue に入れたものは必ず実行でき、依頼・再起動・更新・その他の操作で止まらない"
area: monitor
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 5876
supersedes_issues:
  - 5876
---

## 目的と対象範囲

### 背景（ユーザー指示 2026-10-21）

> 実装エージェントが止まる原因が異様に多いです。完璧に改善するために徹底的に調べて、Issue登録して下さい。
> 何か依頼するたび、gwtを再起動するたび、それ以外にも何かするたびにエラーか何かで止まるので、非常に使いにくいので、それが絶対に発生しないようにして下さい。
> 走らせてはいけないのであれば、そもそもキューイングするべきではないので、実行時には必ず実行できるようにして下さい。

本 SPEC は、個別の停止原因を持つ既存 owner を束ね、「窓が止まらない」ことを**性質として**受け入れる umbrella です。各原因の修正は既存 owner で行い、本 SPEC は全体の受入と実測を持ちます。

### 実測ベースライン（PM 集計、Board の blocked 宣言、2026-10-07〜10-21 の 14 日）

blocked 宣言は 379 件で、1 日平均 27 件です。原因行による分類（単一ラベル）:

| 区分 | 件数 | 内容 |
|---|---|---|
| C execution/ECR lifecycle 拒否 | 128 | reopen 拒否、settled binding、opposite terminal state、generation 不一致 |
| E CI 赤・フレーク | 46 | Windows deadline 系フレーク、必須 Test の単発失敗で blocked |
| G hook/trust/権限 | 38 | Workspace identity hook、hook trust hash、permission 拒否 |
| A 検証 lease 待ち | 30 | 他プロジェクトの exclusive lease、FIFO 先頭の失敗 job |
| D workspace/Session ledger 拒否 | 28 | noncanonical Workspace assignment、canonical Work 不一致 |
| I 仕様・裁定待ち | 22 | PM 裁定待ちで停止 |
| B 再起動・自動更新で holder 消失 | 21 | 再起動で全世代 Blocked、holder Stopped |
| F PR/配送ゲート | 14 | autonomous Ready に fresh verify 必須など |
| H GitHub/ネットワーク | 6 | |
| その他 | 46 | |

2026-10-21 の実例:
- v9.132.0 の自動更新による再起動（04:38Z）で、稼働中の 3 窓が全部 Stopped/Blocked になり、PM が手作業で close/stop/requeue/launch_now した。
- 再起動直後に起動した窓が `execution binding is no longer current — this session's execution is settled` と `Agent Workspace identity is required` の両方で拒否され、起動直後に blocked を宣言した。
- 同じ Windows フレーク（1/5 run）で 3 世代が 4 時間 blocked を繰り返した。PM が 1 回 rerun したら緑になった。
- 3 窓とも他プロジェクトの exclusive verify lease で 45 分以上 admission 待ちになり、PR を作れなかった。
- 残作業 0 の Issue を Monitor が繰り返し起動した。

## 対象外

- 個別原因の修正コードそのもの（各 owner で行う）
- エージェントの判断が必要な仕様の裁定（AC-11 で人に届ける）

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

### 中心原則

1. **queue に入れたものは、起動時に必ず実行できる。** 実行可否は queue 投入時（admission）に判定する。起動に必要な前提（execution binding、Workspace identity、hook trust、spec の plan/tasks、hold、provider 枠、checkout）は gwt 自身が投入時と起動直前に検証・準備する。満たせないものは queue に入れず、理由を表示する。
2. **gwt が自分で解決できる理由で、窓を止めない。** 再起動、更新、フレーク、枠待ち、lease 待ち、記帳の不一致は gwt 側で処理し、担当に blocked を宣言させない。
3. **本当に自動解決できないものだけが、一度だけ人に届く。** 届くときは「何をすればよいか」を 1 つ添える。同じ理由で窓が繰り返し止まらない。

### Issue #6899: automatic host drain admission repair

Child owner Issue #6899 verifies disabled automatic drains do not block host launches, explicit update_drain:false defers the same pending update host-wide, and status/launch diagnostics name holder project/version/since. Its plan/tasks remain on that child. Preserve manual holds, current launch ledgers, pending-version and committed-apply safety checks. This slice does not prove umbrella AC-1/AC-3 or AC-10 measurement.

### Issue #7340 — 常駐 PM の手動復旧記録

- ユーザーシナリオ: 常駐 PM が正規の手動復旧を終え、PM runtime から `issue.monitor.recovery.record` を実行すると、実施者と時刻が Board に記録される。
- 実装計画: PM runtime から実 gateway を呼ぶ回帰テストで拒否を再現し、既存の Board 配信に操作専用の PM 権限判定を加え、同じテストで保存・再送・登録解除後の拒否を確認する。
- 配信タスクと受け入れ判定は Issue #7340 が所有する。SPEC #5876 の AC-10 の実測判定は独立して行う。

## 機能要件

### Issue #7340 — 常駐 PM の手動復旧記録

- 機能要件: この操作では canonical detached PM Worktree と登録済み Host Session 台帳、および同一プロジェクトの照合で、producing binding のない常駐 PM を認める。同じ Session が同じ復旧 ID と内容で再送した場合は同じ Board 記録を返す。acknowledged 以外は外側も失敗として返す。

（これ以外の機能要件は元の Issue 本文に FR 形式では置かれておらず、要件の中心は「振る舞い」の中心原則と「受け入れ基準」にある）

次は、「振る舞い」の中心原則と上の記述から FR 形式に起こしたものである。

- **FR-001**: queue に入れたものは、起動時に必ず実行できる。実行できるかは queue へ入れる時（admission）に判定する。起動に必要な前提（execution binding、Workspace identity、hook trust、spec の plan／tasks、hold、provider の枠、checkout）は、gwt が投入時と起動の直前に検証し、準備する。満たせないものは queue に入れず、理由を表示する。
- **FR-002**: gwt が自分で解決できる理由（再起動、更新、フレーク、枠待ち、lease 待ち、記帳の不一致）では、窓を止めない。gwt の側で処理し、担当に blocked を宣言させない。
- **FR-003**: 自動で解決できないものだけを、1 度だけ人に届ける。届けるときは、何をすればよいかを 1 つ添える。同じ理由で窓を繰り返し止めない。
- **FR-004**: 常駐 PM の手動復旧の記録（`issue.monitor.recovery.record`）は、canonical detached PM Worktree、登録済みの Host Session 台帳、同一プロジェクトの照合によって、producing binding の無い常駐 PM にも認める。同じ Session が同じ復旧 ID と内容で再送した場合は、同じ Board 記録を返す。acknowledged 以外は、外側も失敗として返す。（Issue #7340）
- **FR-005**: 1 つの Issue の起動が短時間に上限（300 秒に 5 回）まで繰り返された場合、その Issue だけを needs_human に送り、以後その Issue を自動で起動しない。自動運転そのものは止めず、他の Issue の実行と起動を続ける。#4804 の受け入れ条件 3 のうち「Monitor が自分で停止する」部分は、この要件で置き換える。needs_human を立てる部分は変えない。

## 受け入れ基準

- AC-1: queue に入った Issue を起動した窓は、起動前提の不足（binding、Workspace identity、hook trust、plan/tasks 欠如、hold、checkout）を理由に停止・blocked しない。前提を満たせない Issue は admission で除外され、除外理由が monitor.status に出る
- AC-2: GUI 再起動・自動更新の前後で、稼働中だった各窓は PM の手作業なしに同じ owner・同じ作業から再開する（同じ session の継続、または context を引き継いだ後継 session）。再起動 3 回で手動回復 0 回
- AC-3: 自動更新の適用は、稼働中の窓を作業途中で失わない（区切りを待つか、適用後に AC-2 で再開する）。更新待ちが無期限に残らない
- AC-4: 必須 CI の単発失敗は、gwt が失敗 job の 1 回 rerun を自動で行ってから判定する。同じ head・同じ失敗で複数世代が blocked を繰り返さない
- AC-5: 検証 lease の待ちで窓が止まらない。他プロジェクトを含めて FIFO の公平性があり、失敗した先頭 job が待ち行列を塞がず、再投入で順番を失わない。待ち時間の上限と、その間の窓の状態が観測できる
- AC-6: blocked を宣言した世代は、PM の close/stop/requeue/launch_now 手順なしに後継へ引き継がれる。同じ理由での blocked 再宣言はしない（v3 r1 で読み替え、2026-12-25：担当の登録がある自律モードでは、枠と窓は手順なしに片付くが、次の担当は PM が割当で決める。specs/core/scheduler.md FR-014。それまで課題は投入待ちに残る）
- AC-7: 残作業 0 の Issue を Monitor が繰り返し起動しない
- AC-8: 進捗の無い窓（一定時間 activity 無し、Board 投稿無し）を gwt が検出し、本人へ再開指示を届けるか、理由を needs_human に 1 件だけ出す。idle 窓にも指示が届く
- AC-9: provider の capacity/rate limit で新しい窓または作業途中の窓が止まったままにならない。別 provider への切替か、待機と自動再開が行われる
- AC-9a: 作業途中のAgentがnative Codex capacity終了を表示したとき、RunningのままにせずWaitingと原因を投影し、既存PM idle wakeで一度通知する。引用・code・承認待ち・quota待ちを誤通知せず、PM busy/pausedの保留と回復時の古い通知破棄を保持する。
- AC-10: 実測: 本 SPEC の完了判定は、連続 7 日間で「blocked 宣言のうち gwt が自分で解決できた区分（上表の A/B/C/D/E/F/G）」が 1 日 1 件以下、PM の手動回復が 0 回であること。merge ではなく実測で判定する
- AC-11: 自動解決できない停止は、needs_human に 1 件だけ、具体的な行動 1 つを添えて出る。同じ停止が重複して出ない

- AC-12: 親 SPEC が OPEN で実行可能な未完 tasks と未達 AC が残る slice を正規精算した後、Monitor は PM の pane.close / stop / requeue / launch_now なしに、同じ owner の fresh 後継 generation を通常 admission 経由で一度だけ起動する。前任 Work の要約・次 AC / 最小 Plan を後継の入力に渡し、後継は現行 SPEC を再確認する。Completed の権限は再利用しない。全 tasks/AC 完了、CLOSED、hold、他 owner、生存中の producing holder、読取不能な前提は継続させない。再scan・prefs再読込・再起動で重複起動しない。7日実測と親 AC-10 の証明は別に残す。

- AC-13: 正規 issue.monitor.wait の成功 receipt 後、同じ owner/session/generation の有効 wait は期限または明示解除まで後続 writer によって失われず、正当な長い待機は Stop/継続へ一貫して反映される。正常保持・期限/明示解除・競合 writer・正当長 wait・stale/foreign 拒否を対照検証し、raw state 手編集や Done Work 書換を回復手段にしない（B3、PM 8b0171d0）。

- AC-14: ある Issue の起動が上限まで繰り返されると、その Issue は needs_human になり、gwt を再起動しても自動では起動されない。その間も自動運転は ON のままで、他の Issue は起動できる。

### Issue #6690: delivered rows and failure state

A current work-branch merged delivery must not remain AgentFailed or contribute to failure_surge / failure-derived needs_human. Reconcile legacy failed rows after a fresh merge read using the existing durable failure-release fence. Keep an OPEN parent with remaining work queued for measurement or a next slice; a delivery is not parent completion or acceptance proof. A previous launch's PR must not clear a later launch failure; preserve independent review vetoes and explicit human holds. This is the child Issue #6690 acceptance boundary, not proof of umbrella AC-10.

### AC-13 acceptance reconciliation (2026-11-08 JST)

AC-13 is proven by the existing canonical native/model/Stop/fallback contrasts and delivered PR #6755/#6760 implementation, accepted via PR #6854 (head5ac06f48d7af13bdbcb0e4cd0710d3e4020ac4a4, merge3c4f0e2e641d768a29519f9855557735ff0ba37c; both in fetched develop). Independent audit Critical0/Important0 verified30tests, four commands, all raw bytes/hash and five unchanged sources. Canonical owner lifecycle sequence5 records gen-f93332f7fe45da4443815b67 Active->Completed on2026-11-07T16:01:54.663448300Z with vrr-4bb52819d079422e8a38f4a7cbf73554/hash e33dc7f2145d89e4730967c2d6789403e748f8ba8079dfaecb68dd1dae915f7c; a fresh successor is independently recorded. SPEC synchronization lag is corrected here. Required PR6854 checks:12SUCCESS+1 permitted SKIPPED, no failure. Parent OPEN/AC10 not_evaluated and unrelated unchecked criteria remain unchanged. This does not attribute the historical Issue #5016 writer or establish unobserved earlier generation settlements. Full provenance and current-generation finite reconciliation remain in tasks/plan.

## 非機能要件

なし

## 依存仕様

### 既存 owner との対応（各原因の修正はこちらで行う）

| 原因 | owner |
|---|---|
| 再起動で slot leak・世代 Blocked | #4131、#5840、#4804（#5535 は再発） |
| 更新待ち・適用 | update_drain 既存実装は CLOSED（#4037/#4376/#4801/#5062/#5351）。Monitor OFF の automatic drain / host解除 / 保持者診断の再発は Issue #6899 が担当 |
| lease 待ち・FIFO | #5082、#5469 |
| PR/配送ゲートの lease 結合 | #3590 |
| フレーク・自動 rerun | #4740 |
| blocked 後の継続 | #3590（#4782 は再発） |
| 起動時の binding/identity 拒否 | #5705 は再発、#5332 |
| 残作業 0 の再起動ループ | #4157 |
| 停滞検出・idle 窓への指示 | #5390、#3897 |
| hook trust | #5270 |
| provider capacity | 本 SPEC で扱う（open の owner なし） |
| merge 済み source の独立レビュー再受付（review FAIL 後に PR が merge され、open PR 前提の dispatch と同 SHA FAIL hold で正式受入が再発行できない） | #3200（独立レビュー gate の owner。#4117 / #4815 は open PR 上の再 dispatch 制御で CLOSED、重複ではない。PM 裁定 5b399b90、2026-11-08） |

## 変更履歴

- v3 r1（2026-12-25、#8526）：意味変更。AC-6 を、成果が原因の失敗は PM が次の担当を決める裁定（specs/core/scheduler.md FR-014）に合わせて読み替えた。
- v2 r1（2026-12-24、#4804）：意味変更。起動の繰り返しが上限に達したとき、自動運転の全体ではなく、その Issue だけを止める規則を FR-005・AC-14 に追加した。
- v1 r3（2026-12-08、#8149）：機能要件を FR-001〜FR-004 として起こした（原典に FR 形式の記述が無く、「振る舞い」の中心原則と機能要件の節の記述から起こした起草時の案。意味は足していない）。
- v1 r1（2026-12-03）：Issue #5876 から移行（初版）。移行対象は本文の spec artifact のみで、plan／tasks artifact は移行していない。
