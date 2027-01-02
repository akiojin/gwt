---
id: execution-gate-removal
title: 作業を止める実行ゲートの全廃（多重起動抑制の全廃から拡大）
area: core
version: 7
revision: 1
status: current
depends_on:
  - hooks-redesign-gate-triage
issues:
  - 3590
  - 8149
  - 9846
  - 9961
supersedes_issues:
  - 3590
---

# 作業を止める実行ゲートの全廃（多重起動抑制の全廃から拡大）

> 転記注記: 本ファイルは Issue #3590 の 2026-09-14 のコメント（comment 5660147785）に格納された spec artifact を正本として転記したものである。原典のタイトルは「多重起動抑制の全廃」で、2026-08-15 のスコープ拡大により対象は「作業を止める実行ゲート全般」へ拡大された。以後の限定契約・追補（#3652、#4305、#4313、#4395、2026-09-23 T-018 Phase 3 ゲート一覧、#4687、#3853、#5078、#5216、#5054、2026-10-13 追補 FR-3590-T1/T2、#5070、2026-10-23 FR-3590-T3、2026-10-23 FR-022 限定配送、#7033、#7358、#7629）も同 artifact 内の追記として転記した。各追補に付随する配送・精算証跡（PR 番号・canonical verification・coverage の記録）は要件ではないため転記対象外とし、状態注記に要約した。2026-12-03 の plan 再投稿と 2026-12-04 の tasks 再投稿は転記対象外である。原典の FR 番号は保持し、US-1〜US-6 と原典 AC-1〜AC-9、AC-T1-*、AC-T2-*、AC-T3-* を AC-001〜AC-024 へ対応付けた（対応表は specs/MIGRATION.md）。原典のチェック欄は持ち越していない（原典で AC-1・AC-5・AC-6・AC-8 と AC-T2-1〜3、AC-T3-1〜3 はチェック済み）。Issue は open のままである。
>
> 状態注記: FR-003 は 2 度改訂された。原典初版は `max_active` 設定・GUI 制御の撤去だったが、2026-09-23 の PM 裁定で「生存していない launch が枠を占有しない」へ改訂する方向が示され、2026-10-01 の PM 裁定で正式に承認された（cap は撤去しない）。本文の FR-003 は改訂後の文面で転記し、経緯は振る舞い節に残した。2026-08-24 PM supersession により Issue #3473 は本 SPEC へ吸収されず独立した startup safety owner となった。2026-08-31 のユーザー裁定（comment 5475004330）により、`launch.rs` の in-flight launch dedup（SPEC-2359 W-17 / FR-398）は、同一 launch の再要求のみを dedup し異なる Work identity を dedup しないことが current source で確認される限り、撤去対象外である。進め方は「1 スライス 1 PR」で、AC-1〜AC-3（起動を妨げない）と AC-4〜AC-6（記帳で終了を妨げない）は別スライスとし、AC-7 は最後に回す（原典の進め方）。

## 目的と対象範囲

2026-08-15、ユーザー裁定: **「多重起動を抑制している機能を全て排除する。そのせいでエージェントを起動できない問題が多発し、まともに開発が進められない」**。本 SPEC はこの裁定を実装する。多重起動を防ぐために導入された全ての機構を撤去し、**起動要求は常に成功する**ことを既定にする。

同日のスコープ拡大（ユーザー裁定「何かにつけて制約ばかりでまともに開発できない。効率が悪すぎて話にならない」）により、本 SPEC の対象は「多重起動抑制」から **「正当な作業の進行を拒否しうる全ての実行ゲート」** へ拡大された。判断基準は単純である: **agent が正しく仕事をしたのに、システムの記帳都合で次の一歩を拒否されるなら、そのゲートは撤去対象**。実装者向けの判断基準として、迷ったら **「拒否しない」側に倒す**。データ競合の懸念は耐性で扱い、拒否へ戻さない。「安全のため拒否する」は本 SPEC では誤りである。ユーザーの明示裁定により、**停止する危険よりも進まない害の方が大きい**と評価されている。

実害の実測（2026-08-15、原典）:

- `active_launches` 6 件のうち **#3504 / #3557 / #3567 / #3572 / #3574 の 5 件が UI・CLI の全経路から到達不能**になった。いずれも保持 window は消滅済みで ECR だけが `active` のまま。
- Issue #3557（Grok Build）は実装完了・push 済み・canonical verification 合格にもかかわらず、Launch も Start Work も `an execution generation already exists for issue #3557` で失敗し error pane を生成した。案内される `Continue work` は Work item が無いため UI に存在しない。
- 約 3 時間半（178→216 分）にわたり全 agent が停止した事象があり、原因は stale claim 7 件 ≥ `max_active` 5 による capacity 枯渇だった。
- 症状ごとに個別 Issue が積み上がった: #3426 / #3472 / #3473 / #3443 / #3034 / #3458。本 SPEC はこれらを**共通の根本原因（single-writer 設計）として吸収する**（ただし #3473 は 2026-08-24 PM supersession で独立 owner へ分離された）。

2026-08-15 に実際に開発を止めたゲート（実測、原典）:

| # | ゲート | 実害 | 既存 Issue |
|---|---|---|---|
| G-1 | live generation による launch 拒否 | Issue 5 件が UI・CLI の全経路から到達不能 | #3426 / #3472 / #3473 |
| G-2 | Monitor の claim / capacity | 全 agent が 3 時間半停止 | #3578 |
| G-3 | generation-scoped Work receipt 不在による `pr.create` / `pr.edit` / `pr.ready` 拒否 | 実装・検証・CI 完了済みの作業が PR に到達できず、PM 代理が必要になった | #3459 / #3581 |
| G-4 | `build.complete` / `build.abort` の同時拒否 | delivery 完了後に session が canonical exit を失い、Stop hook で永久ループ | #3581 |
| G-5 | `build.abort` ⇄ `workspace.ensure` の相互要求 | stranded lifecycle から自力復帰不能 | #3587 |
| G-6 | `execution.blocked` → `build.abort` の順序罠 | 終了系操作が、終了によって失われる権限を要求する | #3580（修正済み・部分的） |
| G-7 | workspace 競合判定（同一 branch / worktree の別 authority） | 再開可能な Work が競合扱いで弾かれる | #3443 |
| G-8 | `window_mismatch` による stop / failover 拒否 | 死んだ claim を誰も解放できない | #3578 |

## 対象外

- 実行権限（authority）そのものの撤去。producing mutation の権限判定は起動可否とは別問題であり、本 SPEC では触れない。ただし**起動を妨げる分岐は撤去対象に含む**。
- 重量級検証の直列化（SPEC #3576 の verification lease）。これは CPU 資源の直列化であって多重起動抑制ではない。
- Board / PM の通知経路（#3550）。
- 各限定契約が自ら定める対象外（#5078: #3590 全体のゲート撤去、#5208 Host 全体障害、他 owner の状態変更、既存 verification/PR gate の迂回。#5070: UI、terminal refusal policy、other owner delivery、general logging redesign。FR-3590-T3: raw feedback 自体の実装 owner 化、一般的な authority 緩和、Work の再 open や trusted state 手編集、別 owner Issue #5876 の残機能実装。既存PR #6122の配送成立は取り消さない）。

## 用語

- **多重起動抑制**: 同一 owner（Issue / SPEC / Work）に対して 2 つ目の実行主体が生まれることを、拒否・待機・剪定のいずれかで妨げる機構の総称。
- **single-writer guard**: owner に live な execution generation がある間、新規 genesis 起動を拒否する規則。
- **claim**: Issue Monitor が Issue と起動 window を結び付けて占有を主張する記録。
- **capacity gate**: `max_active` と `active_launches` の比較により起動を保留する規則。
- **duplicate pruning**: startup restore が同一 owner の重複候補から 1 つを残して他を canvas から除去する処理。

## 振る舞い

US-1〜US-6 の期待挙動: 生きた generation があっても Launch は成功し agent window が開き、error pane は生成されず、`an execution generation already exists` の拒否は発生しない。Work item が無くても起動が成功し、「Continue work を使え」という到達不能な案内は表示されない。`active_launches` が `max_active` を超えていても capacity を理由に起動を保留せず、ready な Issue は検出次第起動される。同一 Issue に対して意図的に 2 回 Launch すると 2 つ目の window が開き、既存 window は影響を受けない。再起動後も duplicate であることを理由に window を剪定せず、復元可能な window は全て復元する。claim が保持する window が既に消滅していても `issue.monitor.stop` は `window_mismatch` で拒否されず、claim 記録は解放される。

Edge Cases（原典）: 同一 worktree で 2 つの session が同時に append-only な Work log（`.gwt/work/events.jsonl`）へ書き込む。同一 branch に対して 2 つの session が同時に commit / push する。同一 owner に対して 2 つの session が同時に `verify.run` / `pr.create` を実行する。撤去対象の記録（generation ledger 等）を参照している既存の recovery operation が、参照先を失う。

FR-003 改訂の経緯（原典）: Phase 2 と現行運用の矛盾として、FR-003（`max_active` 設定・GUI 制御の撤去）は現行運用と正面から矛盾することが 2026-09-23 の T-018 実測で示された。`occupied_slot_count() >= max_active` が admission の上限で、GUI と `issue.monitor.config.set` から操作され、#4117 は PM が heavy verification lease の飽和対策として `max_active` を 5 → 2 に下げた運用を前提にし、#4328 AC-3 は「生存窓がある間は `max_active` を超えない」を要件として確定し、`agent_resource_policy.rs`（FR-239）は CPU 上限と build 並列度を `max_active` から導出している。2026-08-15 の実害は cap の存在ではなく stale claim が枠を占有したことが原因である。2026-10-01 の PM 裁定はこの分析を採用し、FR-003 を「cap の撤去」から「生存していない launch が枠を占有しない」へ改訂した。加えて 2026-09-30 には逆向きの実害（同一 Issue の窓が 14 本まで増殖し Codex のセッションを焼き続け、PM の停止操作は authority 障害で全拒否され人の介入が必要になった）が観測されており、cap を撤去していたら増殖は止まらなかった。#4804（「同一 Issue の同時 launch を 1 本に制限する」）との関係は層が違うため矛盾しない。本 SPEC が撤去するものは停止・消滅した generation を理由に新規起動を拒否するゲートであり、#4804 が足すものは生きた窓が既にある Issue に 2 本目を立てないガードである。**「生きていないものは妨げない。生きているものは重複させない。」** これが両者の共通線であり、実装時に同じ生存判定を共有する。（2026-12-10 のオーナー裁定 C07 で置き換え：「生きているものは重複させない」を起動の拒否として実装しない。担当の数の規則は PM の割り当て規則として持ち、2 人目が現れても起動は成功する。FR-030・FR-031 と specs/core/same-worktree-cohabitation.md を参照）

止める規則の線引き（2026-12-10 のオーナー裁定 C07）: 本 SPEC の「起動要求は常に成功する」と、同じ worktree の担当の数に関する許可（Issue #8144 の「既定 1 担当、PM の許可で同居」）の関係を次のとおり定める。許可は PM の割り当て規則であり、起動の拒否ではない。PM が割り当てていない 2 人目が同じ worktree に現れても、その起動は成功する。一方、外部の事情による開始待ち（設計者席の推奨が挙げた例は、実行環境の利用上限と未サインイン）は本 SPEC の撤去対象に当たらないため残し、待ちには戻る時刻を表示する。今後新しく足す停止は、specs/skills/hooks-redesign-gate-triage.md の 3 問（満たせるか／見えるか／誤爆しないか）を通ったものに限る。同居の規則の中身は specs/core/same-worktree-cohabitation.md が持つ。

2026-10-01 実測（原典）: 記帳ゲートが 1 日で 4 件の起動を止めた。#3894 は `workspace.update` が transport_failure で失敗し、`workspace.ensure` は応答せず、PreToolUse が identity 未登録で通常コマンドを拒否した。#4466 は `workspace.ensure` prerequisite probe が canonical execution container の他 Work への attach を理由に拒否した。#4832 は `workspace.ensure` が workspace state transaction external commit is unresolved で止まった。#4777 は `workspace.ensure` が already-assigned を返した後も `workspace.update` が HTTP 409 transaction_conflict となった（2026-09-30）。4 件とも実装に 1 行も着手できないまま execution.blocked を宣言している。FR-026（配信と記帳を分ける）が成立していれば、少なくとも作業自体は進められた。

限定契約群（原典の追記。各 Issue が限定実装契約として本 SPEC の FR を精密化する）:

- **Issue #3652 の限定受け入れ条件**（2026-09-09）: FR-021 / FR-022 のうち、正常な execution.complete が成功した時点で同じ owner 番号・同じ Session の open build lifecycle も終了し、Stop hook が still active を再掲しないことを #3652 で保証する。direct Issue と gwt-spec の両方を対象とする。再実行は既に Completed な ECR を変更せず、残った同一 owner / Session の build の後処理だけを回復する。異なる owner / Session、owner 不明の build、および Blocked ECR は変更しない。receipt と continuation の追加提案は #3459 / #4011 の既存回復経路を使用し、新しい制限を加えない。multi-Active、verify / PR authority、Phase 3 全体の終端順序要件は本小区分の対象外とする。
- **Issue #4305: 復元の妥当性・会計・事後回収**（2026-09-14）: PM 裁定 688bc5ae と Issue #4305 の改訂 AC-1〜6 を本 SPEC の限定実装契約とする。起動抑制の追加・強化を行わない。復元入力と起動直前に worktree がディレクトリとして存在することを確認し、欠落を理由付きで skip する。復元サマリは件数と skip 理由を示す。launch / resume / restore の PTY 生存事実を PID と開始時刻で確認し、issue.monitor.status に active_sessions / active_session_count と worktree 別件数を追加し全実セッションを含める。既存 active_launches は Issue 番号配列のまま保持し、観測値を admission へ入力しない。自動復元元 Session を新 Session へ保存し、pane.list に復元由来と時刻を表示する。旧レコードは由来不明として自動回収しない。PM は指定起動時間帯の自動復元窓を列挙・事後回収できる。欠落 worktree を先に処理し、通常 launch・手動 restart・対象外時間帯を保護する。既存 pane close 権限と Session 同一性確認を用いる。受け入れは、欠落 worktree を含む直接 restore 入力、同一 worktree 複数 session の正確な観測、期間付き回収と通常 launch 保護を回帰検証すること。全体検証は Issue #4305 記載コマンドとする。
- **Issue #4313: Discarded Work の復旧要件の発見可能性**（2026-09-14）: PM 裁定 0c5bc07b と Issue #4313 の改訂 AC-1〜5 を、FR-023/024 の限定実装契約とする。Active ECR に対応する canonical Work が Discarded の場合、操作時の execution.status が黙って空の available_recoveries を返してはならない。既存の人手向け gwt-execute 案内と warnings を使用し、後継 Work materialization が必要であること、機構の owner #4074、gwt で #4074 を開き Start Work から実装を手配する操作を明示する。これは現在の Work を復旧できる gwtd operation の広告ではない。workspace.ensure の拒否も同じ具体的な人手案内を示し、自身の再試行を要求しない。#3165 相当の Discarded/Idle canonical Work と fresh Active ECR を fixture 化し、案内が非空で状態を変更しないことを検証する。Discarded 単調性、Done-only workspace.reopen、既存 protected recovery の受理条件、GUI 表示用 diagnosis は変更しない。復帰機構と #3165 の再開は #4074 に残し、本件では実装も再開も行わない。
- **Issue #4395: Prepared launch recovery の残差修正**（2026-09-15）: FR-001/002/009/023 の限定実装区分。Concurrent 候補も完全な Session binding、operation identity、owner の証拠に基づいて readiness 復元・activation・失敗 rollback・再起動復旧の対象に含める。既存 Active holder を変更しない。候補が複数でも、当該 Session の完全 binding と一致する候補を決定的に解決し、別試行の候補を削除しない。readiness 失敗は当該試行を rollback し、Prepared 残留ループを防止する。operation_id 指定の execution.release_prepared による grace 迂回、および同一 launch 失敗上限到達後の needs_human は既存実装を再利用する。受け入れ: 並行候補のreadiness復元、失敗時の候補除去、候補2件から当該試行を復旧、連続失敗needs_humanの既存回帰を検証する。検証コマンドはIssue #4395 AC-6に従う。#4074、#4305、SPEC 全体の未実装ゲート撤去は対象外。
- **Issue #4687: 死亡 Session の build lifecycle 復旧**: FR-021/023/024 の限定実装。旧 Session の active build state が残った場合、明示的な build.abort が owner Session の終了・不在を確認して lifecycle のみを終了できること。生存または生死不明の Session は保護する。build.start の Session 不一致は build.abort を復旧経路として案内する。fresh Session は abort 後に通常の build.start を実行できる。Work/ECR の終了や build.complete の receipt gate は変更しない。受け入れ基準は #4687 AC-1〜5（死亡確認付き正規終了、有効な復旧案内、fresh Session 再開、RED からの回帰、同型終了操作の棚卸し）。
- **Issue #3853 limited completion contract**: FR-021/022/023/024 の限定契約。exact current Host Session は、その latest Session assignment が Unassigned でも、uniquely attributable な canonical Done Work を confirm できる。Confirmation は read-only で、owner、agent、branch/worktree、uniqueness、execution-binding checks を保持し、Session を reassign せず別の terminal event も発しない。Nonterminal Work は mutation に assigned Session を引き続き要求する。MERGED PR metadata は Done confirmation を無効化しない。Invalid/ambiguous authority は保護されたままであるが、build completion diagnostics は terminal Work を workspace.ensure へ誘導してはならず、unsupported route を説明し、operation が無い場合は execution.status/recovery_probes と PM intervention を指す。Acceptance は #3853 AC-1–7。execution.complete-before-build の case は merged #3652 が所有済み。Assignment-loss prevention は merged #4940 / PR #4949 が所有済みで、原因と intended/erroneous の区別は #3853 に記録し再実装しない。September comments の Stop/blocked abort recovery は #4623 と既存 operation-local probes がカバーし、opposite / ambiguous terminal mutation は禁止のままである。AC-8 は既存 canonical-container recovery contract（#4465）で supported（workspace.work_prune の foreign-reference detach と Host workspace.ensure は closed owner Issue を要求しない。authority は uniquely validated canonical/current Work と exact durable Session/ECR binding からのみ選択し、owner equality 単独では winner を決めない。Missing/terminal/foreign canonical authority、duplicate identity/container、real conflicting Session attachment は PM resolution のため fail-closed のまま）。AC-9: container-ambiguity diagnostic は assigned Work と conflicting Work を識別し、canonical container ownership validation を要求し、dry_run と detach_candidates inspection を伴う conflicting Work scoped の workspace.work_prune を名指しし、owner-open pruning skips と foreign-reference detach を混同しない。matching detach candidate が無い場合は execution.status recovery_probes を inspect し、ensure を繰り返したり authority を捏造したりせず authority conflict を PM へ渡す。変更するのは diagnostic text とその既存 contract test のみである。
- **Issue #5078: terminal restore and identity recovery**: FR-021/023/024/025 の限定実装として #5078 の AC-1〜5 を適用する。同じ Session の exact current binding を `execution.continue` が validated と認めた場合、Blocked からの identity recovery に必要な `workspace.ensure` と通常の `workspace.update` は同じ権限で受理する。Blocked の Work Done、他 Session/owner、古い binding、Completed の producing mutation は引き続き受理しない。title-summary gate 閉鎖中の available_recoveries は gate が許可する operation のみを広告する。identity を回復できる操作が無い場合は `recovery_exhausted` として診断し、Monitor が自動 relaunch を繰り返さない。既存の Blocked settlement による再投入抑止を使える場合は重複機構を追加しない。`board.post kind:blocked` と `issue.comment` は identity gate 閉鎖中でも許可する。配信済み terminal execution の restore は identity gate を閉じず、既存の settlement と exact window close に到達する。実 Completed ledger と Monitor/runtime を接続した統合回帰で固定する。
- **Issue #5216: post-delivery bookkeeping coexistence**: FR-025/026/027 の限定修正。最終 Done とその source の commit/push、fresh verification、Ready PR の後で PR writer が生成した metadata shard と別 Session（独立レビュー窓を含む）の resume shard が同じ Work に共存しても、配信済み generation の終端 settlement が追加 commit/PR を要求しないこと。PR metadata は既存の producer certificate により判定する（kind:pr だけを免除理由にしない）。integrity-valid な同 Session の Completed delivery が確定した後は、現 generation に属する Work event delivery obligation を閉じる。未配送 event の status、pending identity、immutable shard bytes は監査用に保持し warning とする。別 Session/後継 generation の receipt と action obligation は変更しない。Active の未配送 source、未検証 completion、foreign/tampered authority、通常の Ready gate は従来どおり拒否する。MERGED PR + fresh evidence の既存経路で、foreign resume を削除せずに完了できることを確認する。#5216 の現在の AC-1〜3 のみを対象とする。2026-10-09 PM コメントの fresh verification 無し + required CI での Completed は追加案であり、remote merge commit/context 証跡と typed completion admission が必要な別スライスとして残す。今回 verification gate を省略しない。受け入れ: 既存 PR producer 証跡テスト、foreign resume と終端 receipt の共存から Complete/Stop までの回帰、matching build cleanup と authority/fingerprint negatives。ローカル canonical pre-pr を実行し、全体テスト・coverage は required CI と merge を確認する。
- **Issue #5054: build lifecycle successor inheritance**: FR-021/023/024 の限定契約。fresh same-Issue Session は、前任者の exact canonical generation が Blocked/Completed であるか runtime が decisively gone な場合に、残った active build lifecycle を継承する。live Active predecessor は保護されたままで、ambiguous evidence は fail closed とする。start と phase operations は ownership judgment を共有し、same-owner/current Session authority を保持する。Refusals は旧 Session id と runtime pid/heartbeat evidence を公開する。Explicit orphan build.abort recovery は引き続き利用可能。Acceptance と delivery requirements は #5054 AC-1〜AC-6 で、#5027 と #4959 は別 scope のままである。
- **Issue #5070: Durable Work transaction diagnostics and delivered completion**: refused Work transaction は元の GwtError を machine Host log（~/.gwt/logs/gwt.log.*）へ persist しなければならない（checkout gwtd が tracing subscriber なしに authorized compatibility continuation を行う場合を含む）。free-form causes を bridge responses に入れず、bounded diagnostic tokens と既存 allowlisted recovery operations のみを運ぶ。Refusals は実際の diagnostic surface と execution.status recovery probes を識別し、blind retries を促してはならない。diagnostic persistence 自体が失敗した場合は、存在する log entry を約束せず、その利用不能を明示的に報告する。exact current Host Session が uniquely attributable な canonical Done Work を既に所有している場合、build.complete は redundant な Host terminalization request や新しい terminal event なしにそれを confirm しなければならない。同じ fresh verification、live PR、owner、agent、branch/worktree、unique assignment、execution-binding、lock-time revalidation requirements を保持する。Issues #3853 / #3681 の limited completion contracts と Issue #4443 の bounded bridge diagnostics を保持する。Nonterminal denial/unknown outcomes と opposite / ambiguous terminals は fail-closed のままである。Acceptance は Issue #5070 AC-1〜AC-6 と AC-T1 が所有する。
- **Issue #7033: multi-host container aliases**: delivering Session は、同じ Work が別 host anchor と portable `.` alias を保持していても、自身の absolute branch/worktree anchor を解決しなければならない。Portable paths は reader CWD から mutation authority を取得してはならない。delivered Work の PR metadata recording は terminal state、foreign anchors、owner/Session checks を保持する。Refused container repair は competing branch/path anchors を識別する。Acceptance は Issue #7033 AC-1〜AC-3 が追跡する。
- **Issue #7358: Retry guidance during build completion**: `build.complete` で delivered Work を confirm する agent は、live workspace finalizer と authority failure を区別する必要がある。terminal confirmation が既存の typed workspace-operation-in-flight conflict を返した場合、confirmation は finalizer を待つ必要があり retry 可能であると報告する。実際の authority failure はその recovery guidance を保持する。Acceptance scenario: prepared workspace transaction が operation lock を保持している間に current Session が canonical Done Work を confirm すると、completion は wait を報告し、finalizer が lock を解放した後に同じ confirmation が成功する。
- **Issue #7629: 完了後の Session 起動と Work 精算**: FR-026/027 の限定実装。Completed execution が保持される作業ツリーの通常の start / resume は、Session のローカル投影のみを更新し、Git での Work イベント配信を要求しない。正規の新しい execution 世代の Work 記録は従来の起動経路で行う。受け入れ: 同じ作業ツリーで start と resume を行っても、配信済みの Work の settlement が clear を維持する。前世代の receipt の診断は、終端 Work と現世代で記帳が必要な Work を区別する。Auto feedback の診断は Issue #7984 が担当する。

## 機能要件

- **FR-001**: owner に live な execution generation が存在することを理由に fresh launch を拒否してはならない。`app_runtime/launch.rs` の genesis 拒否経路（`existing_generation_conflict_detail` を返す分岐）を撤去する。
- **FR-002**: execution generation ledger の「同時に active な generation は 1 つ」という不変条件を撤去する。同一 owner に対して複数の active generation が併存できることを正とする。（2026-08-24 PM supersession: FR-002 / T-006 の multi-Active production migration は #3473 と同時実装してはならない。本 SPEC の実装開始時に、W-37 reaper を廃止、multi-Active 対象外へ限定、または compatibility no-op とする migration decision を明示し、関連 audit/ledger reader を一括更新する。#3473 の完了を本 SPEC 全体の hidden blocker とせず、本 SPEC も #3473 completion を待たせない。）
- **FR-003**（2026-10-01 PM 裁定による改訂後）: `max_active` による同時起動数の上限と、その設定・GUI・operation は**残す**。撤去するのは、生存していない launch が枠を占有し続ける経路である。枠の占有は「生きている launch」に限り、pane が terminal / missing な行と owner Issue が CLOSED の行は、次の scan を待たずに枠を返す。
- **FR-004**: Issue Monitor の claim による占有主張を撤去する。`active_launches` を起動可否の判断材料に使ってはならない。claim 相当の記録を残す場合は**観測用途に限定**し、起動を妨げてはならない。
- **FR-005**: `issue.monitor.stop` / `failover` / `recover` は `window_mismatch` を理由に拒否してはならない。operator（PM）の stop / failover は window を照合しない。window の省略・消滅済み window の指定のいずれでも live launch を解放し、応答は monitor が保持する window を返す。runtime の exact terminal settlement（自身が観測した window を閉じる内部経路）は operator 経路ではないため window の完全一致を維持する。
- **FR-006**: startup restore の duplicate pruning を撤去する。同一 owner の重複を理由に window を除去してはならない。（v5 での実装の形：人が始めた担当は、同じ課題・同じ worktree に別の担当がいても、同じ会話が既に開いている場合を除いて復元する。スケジューラーが起動し直して残った古い起動の窓だけは、割当の無いものを 1 つにまとめる（#4441、#8949）。割当のある席はすべて復元する）
- **FR-007**: workspace の競合判定のうち、「同一 branch / worktree に別の稼働可能な authority が存在する」ことを理由に起動・再開を妨げる分岐を撤去する。
- **FR-008**: 撤去により到達不能となるエラーメッセージ・recovery 案内（「use Continue work to create a successor」等）を削除する。存在しない導線を案内してはならない。
- **FR-009**: 撤去後も、起動された各 session は自分自身の execution binding を持ち、自分の成果物を settle できる。他 session の存在を理由に settle を拒否してはならない。
- **FR-010**: 撤去対象の機構に依存していた既存 operation（`execution.adopt` / `execution.reopen` / `workspace.ensure` 等）は、single-writer 前提を外した上で動作を維持するか、不要になった場合は明示的に削除する。中途半端な参照残りを許さない。
- **FR-020**: PR 操作（`pr.create` / `pr.edit` / `pr.ready` / `pr.comment`）は、generation-scoped Work receipt の有無を前提条件にしてはならない。branch が push 済みであれば実行できる。
- **FR-021**: lifecycle の終了操作（`build.complete` / `build.abort` / `execution.complete` / `execution.blocked`）は、**呼び出し順序に関わらず、いつでも成功しなければならない**。「終了によって失われる権限を、終了操作が要求する」構造を全て撤去する。
- **FR-022**: 終了操作は冪等とする。既に終了している対象への再実行はエラーではなく成功として扱う。（2026-10-23 限定配送: typed Completed execution replay — 同一 Session Completed だけ remote marker 再検査を省き、既存 settle の Session/integrity/cleanup、初回 Active と Blocked/opposite-terminal の挙動を維持する。Completed 後も FreshWithQuarantine の run が残る条件での execution.complete 再実行成功と ECR・build bytes 不変を fixture で固定した。）
- **FR-023**: recovery 経路に循環を作ってはならない。ある操作 A が操作 B を要求し、B が A を要求する組み合わせを禁止する。`execution.status` の `available_recoveries` は、**実際に到達可能な操作のみ**を列挙しなければならない。
- **FR-024**: 存在しない導線を案内してはならない（FR-008 の一般化）。案内する recovery が UI / CLI に実在することを、案内の生成時点で検証する。
- **FR-025**: agent の Stop を、記帳が閉じていないことを理由に恒久的にブロックしてはならない。記帳が閉じられない場合でも session は終了できる。
- **FR-026**: 配信（PR が作成・マージされ、成果が upstream に存在する）と記帳（Work event receipt、settlement、obligation の記録）を独立に判定する。**記帳の失敗は、配信済み作業の終了（`execution.complete` / `build.complete` / Stop）を拒否する理由にしない。** 記帳が閉じられない場合は warning として残し、終了は通す。（設計原則「配信と記帳を分ける」。PM Board `115670b3` の提起を採用。採用理由: 2026-09-14 の 5 件と 2026-09-22 の 5 件は、いずれも配信は成立しており記帳だけが閉じなかった。そのたびに PM が同じ裁定「記帳の失敗は追わない」を出している。この裁定を仕様に置けば、PM の常駐を終了の前提にしなくて済む。）
- **FR-027**: 拒否文言が案内する復旧手順は、そのゲート自身が次に評価する条件以外を変えてはならない。特に記帳ゲートは、HEAD 全体の push を要求せず **event commit の到達性だけ**を判定する（事実 1）。
- **FR-028**: `CommitNotPushed` / `RemoteDiverged` の拒否文言は、比較した 2 つの ref と SHA を示す（2026-09-14 #1974、HEAD が upstream と同一なのに拒否された事例の観測性）。
- **FR-029**: 通常の起動中、再起動・切断・未到達の配信は、SPEC #3200 FR-052 に従って同じ delivery ID で再送し、対応する ACK まで保持する。Issue #5140 の窓未作成タイムアウトに加え、作成済みの pane が ACK 前に停止した場合は AC-3 の期限回収を適用する。claim TTL 経過後に、作成元 PID の新鮮な観測で同じ Issue と pane ID の停止が確認でき、稼働の証拠と保護がない場合は、該当 delivery と claim を解放して再キューする。その delivery ID の遅延 ACK は失効扱いとする。稼働・未観測・別ホストの観測は、この回収条件を満たさない（原典 2026-12-06「AC-3 と SPEC #3200 FR-052 の再送契約」節。元は ID なし、転記時に付番。文中の AC-3 は原典の番号で、本仕様の AC-009 に当たる）。
- **FR-3590-T1**（2026-10-13 追補、takeover 後の settlement 残留）: 正規の takeover/reopen（ledger に監査記録された単一 writer、#3393 FR-012）を経た現 Session の terminal receipt は、現 generation の完了を認可する対象に含める。foreign/tampered/未監査 takeover は従来どおり拒否する。観測: takeover 後の現 Session が build.complete を正常終了したのに、同じ generation の Work receipt の Session/ledger binding が現 takeover を認可しない旨の warning が出た。execution.status の `settlement_obligation_open=true` も残った。根拠: #5216 追補は「別 Session/後継 generation の receipt と action obligation は変更しない」と定めており、takeover は「別 Session」側に落ちる。`verification_record.rs:2432` の `work_event_receipt_authorizes_current_generation` も takeovers を unauthorized と明記している。
- **FR-3590-T2**（2026-10-13 追補、Stop ゲートは in_force の monitor wait 宣言を参照する）: wait 宣言が in_force の間、Stop の 4 経路（build lifecycle、ECR、prompt-to-action P11、PR 再通知）は決済要求ではなく「待機継続」を返す。wait が満了・解除されたら従来の評価に戻る。観測: `issue.monitor.wait`（他 Issue の着地待ち）を登録した窓に、ターン終了のたびに「gwt-build-spec for SPEC-N is still active (phase: verify). Continue … build.complete … build.abort」が返る（#5342、2026-10-13。2026-09-27 コメントの SPEC-3340 も同族）。根拠: `state_file_stop_check.rs:24-62` の `decide()` は stop_hook_active、skill-state active、session だけを見ており、wait を参照しない。hook 配下で wait を扱うのは `workflow_policy.rs:1952` だけ。
- **FR-3590-T3**（2026-10-23、canonical container aliases and terminal settlement）: PM 裁定 Board fc533851-b594-45a1-9057-83337e9853c1 により raw feedback Issue #6128 を本 SPEC へ吸収する（Issue #6128 は独立実装 owner ではなく観測証跡）。portable event の owning-root 文脈を正しく扱い、同一物理 container の表記差と PR 付加情報だけで正当な PR metadata・terminal confirmation を拒否しない。既存の汚染された terminal Work にも、trusted state 手編集・重複 PR・Done の再発行を伴わない正規の修復・精算経路を提供する。異なる Work/owner/Session や物理 worktree の真の authority 競合は既存どおり保護する。
- **FR-030**: 同じ worktree の担当の数に関する許可（同居の許可）は、PM の割り当て規則として実装する。起動の拒否として実装してはならない。（オーナー裁定 2026-12-10、C07）
- **FR-031**: PM が割り当てていない 2 人目の担当が同じ worktree に現れても、その起動は成功する。同居の許可が無いことを理由に、起動を拒否・保留・剪定してはならない。（オーナー裁定 2026-12-10、C07）
- **FR-032**: 外部の事情による開始待ちは残す。外部の事情とは gwt の記帳の都合ではない事情を指し、設計者席の推奨が挙げた例は実行環境の利用上限と未サインインである。（オーナー裁定 2026-12-10、C07）
- **FR-033**: 外部の事情による開始待ちには、戻る時刻（待ちが解けて開始できる見込みの時刻）を表示する。（オーナー裁定 2026-12-10、C07）
- **FR-034**: 新しく足す停止（正当な作業の進行を止めうる規則）は、specs/skills/hooks-redesign-gate-triage.md の 3 問（満たせるか／見えるか／誤爆しないか）を通ったものに限る。3 問を通らない停止を足してはならない。（オーナー裁定 2026-12-10、C07）
- **FR-035**: `execution.complete` は、`params.pr` で対象の PR を指定できる。指定した PR にも、指定しない時と同じ照合（同じリポジトリとブランチ、検証した HEAD、取り込み済みか）を当て、通らなければ記録を変えずに断る。同じブランチの PR の一覧を全部読めたと言えない時（1 回で読む上限の 100 件に達した時を含む）は、自動で選ばず、呼ばれた操作で PR を指定する方法を案内する。`build.complete` が、終える build の記録がないまま呼ばれ、同じ課題の実行が active で残る時は、残っていることと `execution.complete` での終え方を出力で伝える。（#9961）
- **FR-036**（#9846）: 同じ窓が動いている間、実行を完了した Session は、自分が保持する現世代の binding で自分の Work を done にできる。done 以外の更新と `workspace.ensure` は完了後も断る。追跡 Work イベントや配信の義務は増やさない。No Action は成果の取り込みとして記録しない。別の Session、別の binding、後継の世代への更新は断る。追跡イベントを書く経路を選んだ後に実行が完了した時は、書く前に断る。配信に必要な Work の記帳は実行完了の前に行う。完了時に未完了の Work を更新できる場合は、完了の応答で手元の Done 更新を案内する。

## 受け入れ基準

- **AC-001**（原典 US-1）: Issue #N に `status: active` の execution generation があり保持 Session は Idle かつ pane は消滅済みのとき、Launch Agent を押すと起動が成功し agent window が開く。error pane は生成されず、`an execution generation already exists` の拒否は発生しない。
- **AC-002**（原典 US-2）: Issue #N に ECR は存在するが works store に Work item が無いとき、Launch Agent を押すと起動が成功する。「Continue work を使え」という到達不能な案内は表示されない。
- **AC-003**（原典 US-3）: `active_launches` が `max_active` を超えている（stale claim を含む）とき、Issue Monitor が ready な Issue を検出すると、capacity を理由に起動を保留しない。ready な Issue は検出次第起動される。（一部置き換え、2026-12-27 に明記：同時に動かす数の上限（`max_active`）は残し、上限に達していれば待ち、止まった起動や古い記録が枠を占めて起動を待たせないことは変わらない。FR-003、AC-009）
- **AC-004**（原典 US-4）: Issue #N に対して既に agent window が 1 つ稼働しているとき、同じ Issue に対して再度 Launch すると、2 つ目の window が開く。既存 window は影響を受けない。
- **AC-005**（原典 US-5）: 同一 owner に紐づく window が複数 persist されているとき、アプリを再起動しても、duplicate であることを理由に window を剪定しない。復元可能な window は全て復元する。
- **AC-006**（原典 US-6）: claim が保持する window が既に消滅しているとき、`issue.monitor.stop` を実行しても `window_mismatch` で拒否されない。claim 記録は解放される。
- **AC-007**（原典 AC-1）: 停止・消滅した execution generation を理由に、新規の genesis 起動が拒否されない（US-1）。
- **AC-008**（原典 AC-2）: works store に Work item が無い Issue でも起動が成功する。到達不能な復旧手段を案内しない（US-2）。
- **AC-009**（原典 AC-3）: 生存していない launch が `max_active` の枠を占有しない。cap そのものは維持する（改訂後 FR-003）。
- **AC-010**（原典 AC-4）: 記帳（Work event receipt / settlement / obligation）の失敗が、配信済み作業の終了を拒否しない。warning として残して終了は通す（FR-026）。
- **AC-011**（原典 AC-5）: 記帳ゲートの拒否文言が案内する復旧手順は、そのゲート自身が次に評価する条件だけを変える（FR-027）。
- **AC-012**（原典 AC-6）: `CommitNotPushed` / `RemoteDiverged` の拒否文言が、比較した 2 つの ref と SHA を示す（FR-028）。
- **AC-013**（原典 AC-7）: 上記 4 件（#3894 / #4466 / #4832 / #4777）の拒否形がいずれも再現しないことを、当該の操作列で検証する。
- **AC-014**（原典 AC-8）: 本 SPEC の変更が #4804 の「生きた窓がある Issue に 2 本目を立てない」を壊さない。両者が同じ生存判定を共有している。（2026-12-10 のオーナー裁定 C07 で置き換え：2 本目を立てない規則は PM の割り当て規則として守り、起動の拒否としては守らない。2 人目が現れた場合の起動は成功する。AC-025・AC-026 を参照）
- **AC-015**（原典 AC-9）: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する。
- **AC-016**（原典 AC-T1-1）: takeover → 最終 Done → push → fresh verification → MERGED → build.complete の後、`settlement_obligation_open=false` になり、receipt binding の warning が出ない（回帰テストを実 ledger で固定する）。
- **AC-017**（原典 AC-T1-2）: 未監査の takeover と foreign Session では、従来どおり obligation を閉じない（negative テスト）。
- **AC-018**（原典 AC-T1-3）: Blocked 中に Host が拒否した workspace.update（receipt unconfirmed / do not resend）がある generation でも、手編集や同 Session からの再送をせず、正規経路で完了監査を閉じられる。経路の設計は #4074 の successor 経路を参照する。
- **AC-019**（原典 AC-T2-1）: in_force の wait を持つ Session の Stop で、4 経路いずれも continue を要求しない（経路ごとのテスト）。
- **AC-020**（原典 AC-T2-2）: wait が解除・期限切れ・依存充足になった後の最初の Stop では、従来どおり build.complete/abort を要求する。
- **AC-021**（原典 AC-T2-3）: #4919 本文の「wait が in_force の間は Stop gate の producing obligation を評価しない」症状を本 AC で閉じたと記録する。
- **AC-022**（原典 AC-T3-1）: 同一 Work 内の absolute/null-PR と owning-root に由来する relative-dot/PR を再現する fixture で、正当な pr.edit metadata 記録と build.complete の Done 確認が成功し、新たな同型重複を作らない。
- **AC-023**（原典 AC-T3-2）: 既存の当該 Done Work を手編集・新 PR・新 Done イベントなしで正規修復でき、owner/Session/Done・Discarded の単調性・immutable event 監査を保つ。修復後の再実行は冪等である。
- **AC-024**（原典 AC-T3-3）: 異なる物理 worktree、別 Work、foreign owner/Session、由来を証明できない relative path、改ざんは曖昧さを隠して認可しない。実際の既存保護契約を negative fixture で維持する。
- **AC-025**: ある worktree に PM が割り当てた実装担当が 1 人稼働している状態で、PM の割り当てに無い 2 人目の担当を同じ worktree で起動すると、起動が成功する。同居の許可が無いことを理由にした拒否・保留・error pane は発生しない（検証方法：自動テスト。FR-030・FR-031）。
- **AC-026**: 同居の許可の有無は PM の割り当ての記録にだけ現れ、起動経路の入力に使われていない（検証方法：起動経路の入力の確認と自動テスト。FR-030）。
- **AC-027**: 外部の事情（実行環境の利用上限、未サインイン）で開始を待っている担当について、待ちの表示に戻る時刻が出る（検証方法：待ちの状態を再現した画面と `gwtd` の応答の確認。FR-032・FR-033）。
- **AC-028**: 本版より後に足された停止のそれぞれについて、3 問（満たせるか／見えるか／誤爆しないか）の判定結果が記録されている。判定結果の無い停止が存在しない（検証方法：停止の一覧と判定記録の突き合わせ。FR-034）。
- **AC-029**: 同じブランチに PR が 100 件、101 件または 104 件ある取り込み済みの実行は、`build.start` の記録がなく Work が Done でも、`execution.complete` に検証済みの PR を指定すると、その実行だけが完了し、もう一度呼んでも記録が変わらない。指定しない時は断られ、`execution.complete` の `params.pr` が案内される。99 件なら指定なしで完了する。別のブランチ、別のリポジトリ、検証した HEAD と違う PR の指定は断られ、記録は変わらない（検証方法：自動テスト。FR-035）。
- **AC-030**: 実行を完了した Session が案内どおり Work を done にできる。追跡イベントは変わらず、配信の義務は増えない。別の binding と古い世代からは断られる（検証方法：自動テスト。FR-036）。

## 非機能要件

- **NF-001**（原典 NFR-001）: 撤去は挙動の削除であって、代替の抑制機構の新設ではない。「より賢い抑制」を導入してはならない。
- **NF-002**（原典 NFR-002）: 撤去に伴い削除されるテストは、削除理由を明示する。抑制挙動を期待するテストは削除対象であり、修正して残してはならない。
- **NF-003**（原典 NFR-003）: 同時実行時のデータ競合（同一 worktree への並行書き込み、同一 branch への並行 push）は**抑制ではなく耐性**で扱う。書き込みの原子性・追記の順序非依存性で対処し、起動を妨げる方向へ戻さない。

## 依存仕様

- 依存する仕様はない（front matter の depends_on は空）。関連する所有関係は次のとおりである。（2026-12-10 のオーナー裁定 C07 で置き換え：v4 で hooks-redesign-gate-triage を depends_on に足した。次の 2 行を参照）
- specs/skills/hooks-redesign-gate-triage.md：新しく足す停止を通す 3 問の正本（FR-034）。
- specs/core/same-worktree-cohabitation.md：同じ worktree に複数の担当が同居する規則の正本。同仕様が本仕様に依存するため、本仕様の depends_on には載せない（FR-030・FR-031 の相手側）。
- SPEC #3576（重量級検証の直列化）: CPU 資源の直列化であり多重起動抑制ではないため対象外（転記先は heavy-verification-serialization）。
- SPEC #2359 W-37: Issue #3473（独立 startup safety owner）の canonical contract。W-17 / FR-398 は in-flight launch dedup で、2026-08-31 ユーザー裁定により撤去対象外。
- 吸収する既存 Issue（本 SPEC の実装で解消されるべきもの、原典の Related Artifacts）: #3426（生きた generation により Launch が失敗し error pane を生成する、FR-001 / FR-008）、#3472（Completed generation を持つ owner への fresh launch が拒否される、FR-001 / FR-002）、#3443（再開可能な foreign Idle Work が競合判定から除外される、FR-007）、#3034（Launch/Resume の操作ロック不在による二重実行 race、FR-004 / NFR-003）、#3458（`execution.adopt` が execution binding を install しない、FR-010）、#3578（PM から stale claim を解放できない、FR-004 / FR-005 — claim 撤去により問題自体が消滅する）。#3473 は当初この一覧に含まれていたが 2026-08-24 PM supersession で独立 owner へ分離された。

## 設計

成功基準（原典）:

- US-1〜US-6 の全シナリオが実機で再現できる。
- `an execution generation already exists` / operator 経路の `window_mismatch` 拒否 / 死んだ launch による枠占有由来の起動保留が、コード上に存在しない（`window_mismatch` は runtime exact settlement の内部分類としてのみ残る）。
- 本日到達不能になった #3504 / #3557 / #3567 / #3572 / #3574 が、いずれも Launch で起動できる。
- #3426 / #3472 / #3473 / #3443 / #3034 / #3458 の再現手順がいずれも解消される。

追加成功基準（2026-08-15 スコープ拡大、原典）:

- delivery が完了した session が、**他 session や記帳の状態に関わらず**、PR 作成 → Ready 化 → lifecycle 終了までを自力で完了できる。
- PM が代理操作を行わなければ前進しない状況が発生しない。
- `execution.status` が案内する recovery を順に実行すると、**有限手数で必ず settle に到達する**（循環しない）。
- 2026-08-15 に発生した G-1〜G-8 の再現手順が、いずれも解消される。

2026-09-23 T-018 Phase 3 ゲート一覧（current develop 実測、原典の要約）: T-021〜T-027 の根拠として、Phase 3 の対象操作のゲートを実測した一覧が原典に記録されている。主な確定事実は次のとおりである。(1) 記帳ゲートは HEAD 全体の push を要求する（event commit ではなく HEAD 全体が upstream の祖先であることを判定し、満たさなければ `CommitNotPushed` / `RemoteDiverged`（Blocked）を返す。push は pre-push hook の coverage を起動する）。(2) shard 追加だけの `chore(work):` commit は verification を stale にしない（`.gwt` は fingerprint から除外され、新規 shard 追加だけの単一親 commit は HEAD anchor から外れる。stale になるのは shard の変更・削除、legacy `events.jsonl`、merge commit、source を含む commit）。(3) 0-command の trivial plan は heavy lease を取らない（heavy command がある場合だけ admission を行い、trusted store の write lease は取る）。(4) PR 系は記帳ゲートから既に分離済みで、残る PR ゲートは authority / verification / obligation であり、復旧が HEAD を動かすものは無い。(5) 終端操作は既に冪等（`AlreadySettled` は exit 0）。ゲート一覧表の詳細（操作・位置・条件・分類）は原典コメントを正本とする。

## 変更履歴

- 2026-12-04: Issue #3590 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：機能要件 1 行・受け入れ基準 0 行（計 1 行）の文面を、原典（Issue #3590 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-08、#8149）：原典（Issue #3590 の spec コメント 5660147785、2026-12-06 更新）と箇条単位で照合した。切り詰めの差し戻し 3 件（FR-002：2026-08-24 PM supersession の後続の 1 文。FR-3590-T1・FR-3590-T2：観測・根拠の文面を原典の全文に戻した。ファイル位置の識別子と拒否文言が落ちていた）、原典にあって本ファイルに無かった要件の追加 1 件（FR-029：2026-12-06「AC-3 と SPEC #3200 FR-052 の再送契約」節。転記後に原典へ足された節）。振る舞いの 2 箇所（Issue #4395 の受け入れと検証コマンドの区別、Issue #5216 の別スライスの但し書きと受け入れ）と対象外の 1 箇所（FR-3590-T3 の「既存PR #6122の配送成立は取り消さない」）を原典の文面で補った。受け入れ基準・非機能要件は変更なし。
- v4 r1（2026-12-10、#8149）：オーナー裁定（2026-12-10、C07「止める規則の線引き」）を反映した。追加は FR-030〜FR-034、AC-025〜AC-028、振る舞いの「止める規則の線引き」の段落、依存仕様 2 行、depends_on の hooks-redesign-gate-triage、issues の 8149。既存の行は消さず、裁定と食い違う 3 箇所（振る舞いの FR-003 改訂の経緯の末尾「生きているものは重複させない」、AC-014、依存仕様の 1 行目）に行末の注記を付けた。同居の規則の中身は新規の specs/core/same-worktree-cohabitation.md に置いた。
- v5 r1（2026-12-25、#8526）：FR-006 に、人が始めた 2 人目を再起動後も復元することと、スケジューラーの古い起動だけをまとめる範囲を書いた。
- v5 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、置き換えの印を付けた（AC-003）。
- v6 r1（2027-01-02、#9961）：FR-035 と AC-029 を足した。同じブランチの PR が 100 件以上ある実行を、`build.start` の記録がなくても `execution.complete` の PR 指定で完了できるようにする。
- v7 r1（2027-01-02、#9846）：FR-036 と AC-030 を足した。実行を完了した本人が、同じ世代の Work を手元で done にできるようにする。
