---
id: terminal-execution-successor-path
title: terminal な実行の後継経路 — 終了した Work の再開・引き継ぎを正規の経路で行う
area: core
version: 7
revision: 1
status: current
depends_on:
  - managed-hooks-v2
issues:
  - 4074
supersedes_issues:
  - 4074
---

# terminal な実行の後継経路 — 終了した Work の再開・引き継ぎを正規の経路で行う

> 転記注記: 原典は Issue #4074 のコメント格納型 SPEC で、2 分割のコメント（ID 6354068707 / 6354068974、いずれも 2026-10-23 作成）に統合状態が格納されている。基本節（FR-001〜FR-007、AC-1〜AC-7）に、複数の追補 Issue の節が累積した構造である。機能要件は原典の ID と文面をそのまま保持する（FR-020〜FR-031 は、原典の #4734・#5254・#5288 の節にある ID なしの本文に転記時に付番したもの）。受け入れ基準は原典 AC-1〜AC-20 を番号順に AC-001〜AC-020 へ対応づけ、出典 Issue 番号付きの ID（AC-5053、AC-5288-R1 など）は原典の ID のまま保持し、いずれも原典の文面で書く（原典のチェック欄は持ち越さない）。目的・対象外・用語・振る舞い・設計は、原典の「背景 / ユビキタス言語」「ユーザーシナリオと受け入れシナリオ」「Out of Scope」「調査で判明している事実」「terminal 化契機 × successor 経路」「成功基準」「Notes」および各追補節から書く。原典の検証証跡・配送記録・AC-7 再調査の証拠表は転記していない（原典コメントに残る）。原典に独立した非機能要件の節はないため「なし」と明記する。
>
> **ID 衝突についての注記（改番しない）**: 原典には同一 ID の再定義が存在する。FR-015 は #4314 節と #4964 節で、FR-016 は #4314 追加監査節と #4964 節で、AC-15 は #4314 節と #4964 節で、それぞれ番号が同じで内容が異なる別要件・別基準である（AC-16 / AC-17 は #4314 節・追加監査節の基準）。原典の証跡テキストがこれらの ID を相互参照しているため、転記にあたって改番は行わず、出典節を併記して区別する。以下の FR-015 / FR-016 / AC-015 には出典を明示した。
>
> D8 裁定の注記: FR-001 の `execution.successor` は独立 operation としては実装されず、AC-001 は `issue.monitor.requeue` 経由で充足されることが確定している（原典 D8）。FR-001 の文面は原文どおり保持し、この裁定を差異として記録する。
>
> 状態注記: 現在の原典では、受け入れ基準は全件がチェック済みである。AC-7 は 2026-10-22 の PM 裁定で一度チェックが外され、2026-10-23 の改訂形で最終受入された（本転記の AC-007 は改訂形の文面）。Issue は completed でクローズ。

## 目的と対象範囲

2026-09-06..07 の 1 日で 6 件が後継 Issue として再登録された: #3864→#4032（record terminal）、#3567→#4044（review fail 後に Completed / immutable）、#4033→#4045、#3528→#4064（Completed、PR #4049 が develop と conflict）、#3906→#4068（execution.blocked terminal、#4038 待ち）、#3551→#4069（2026-08-27 の実装 commit が 10 日間 `origin/work/issue-3551` に未着地）。

- US-1: PM として、Completed / Blocked になった Issue #N を、後継 Issue を作らずに同じ `work/issue-N` 上で再起動したい。
- US-2: PM として、PR の無い未着地 branch を定期棚卸しで検知し、owner Issue に紐付けて再起動または archive の裁定をしたい。
- US-3: 実装 agent として、`execution.status` が提示する recovery を実行したら必ず受理されてほしい。

いずれの terminal 化契機も **後継 Issue（`【#N 後継】`）を起票する理由にはならない**。successor は同一 Issue・同一 `work/issue-N` branch・新 generation で成立する。

追補節の範囲（原典の各節の冒頭より）:

- 2026-09-14 限定 addendum（Discarded Work の後継 materialization）: 根拠は PM Board `0c5bc07b-364a-4856-800f-e7dd9109d8c8` と #4313 本文の scope 裁定。#4074 を Primary Execution Owner とし、#4313 は診断のみ reference-only、#3165 の依存 ready-scan は本変更着地後の dependent-follow-up とする。旧 Work の terminal / Discarded 折り畳みルールは変更しない。
- 2026-09-14 addendum（配信漏れ監査と close 警告、#4314）: Primary Execution Owner は #4314。FR-005 の未着地 inventory を拡張し、既存 successor / Work / Session transaction は変更しない。
- 2026-10-04 #4964（Aborted 手動 successor の新しい起動操作）: Completed/Blockedおよびexact terminal Activeからの手動Launch Agentに共通するsuccessor操作同一性の契約。
- 2026-10-09 #5076（Delivered terminal Work の次 slice）: Primary Execution Owner は #5076。PM 裁定（#5076 comment 6062342157）に従い、旧 Work / Session の変更や同 Session の移送は行わず、既存 fresh linked-owner launch coordinator を用いる。
- Issue #5053（PM delivery branch inventory）: Primary Execution Owner: #5053。FR-005 の収集対象を拡張し、記帳のみの分類・owner 導出・PR フィルタは既存処理を使う。

## 対象外

基本節（原典 Out of Scope）:

- Work event（`events.jsonl`）側の terminal 化ルール（#3725 / #3853 が所有）
- PR auto-merge gate、CI 失敗 PR の時限（#3868 / SPEC #3835）
- provider usage-limit 起因の終端（#3616）
- generation reclaim の Idle / Running 判定不一致（#4042）
- Issue #4029 の単独修正（auto-merge で進行中。本 SPEC は AC-3 の回帰防止契約のみ持つ）

追補節の対象外（原典の各節より）:

- （#4314 節）監査対象各 branch の実際の merge、branch/worktree 操作、close/reopen 新設、Work successor / dependency ready-scan。
- （#5076 節）provider bootstrap、同 Session 移送、immutable history 編集、PM/queue policy 変更。
- （#5053 節）PM の PR 手順、自動 PR 化、GUI 変更、設定可能な namespace の追加。他の SPEC 残件はこの配送 slice の完了に含めない。

## 用語

- **ECR（Execution Control Record）**: 1 回の Execution launch の lifecycle record（`crates/gwt/src/cli/execution_state.rs`、SPEC-3248 P8a）。状態は `Active` / `Completed` / `Blocked`。
- **generation**: ECR を包む immutable snapshot（`generation-ledger.json` / `execution-generation-pointer.json`）。terminal 化した generation は変更できず、新しい generation（**successor**）を prepare → activate することでのみ作業を継続できる。
- **terminal**: `Completed` または `Blocked`。`settle()` は Active からしか遷移せず、`execution.reopen` は Completed を「immutable; use a fresh launch for new work」で拒否する。Blocked は同一 session 限定で reopen 可。
- **fresh launch**: Start Work / Issue Monitor が新 Session で owner Issue を起動する経路。`crates/gwt/src/launch_runtime.rs` の unique-commit guard を通る。
- **launch ref**: owner Issue の branch `work/issue-N`（local / `origin/`）。
- **後継 Issue**: 同一作業を継続するために人手で作り直した Issue（title `【#N 後継】`）。
- **未着地 branch**: `origin/develop` に対し ahead > 0 で、open PR が無い（または PR が closed / conflict）`work/issue-*` branch。

## 振る舞い

基本節（原典 AS-1〜AS-3）:

- シナリオ 1（AS-1）: Completed + PR conflict の同一 Issue 再開
  - Given: #3528 相当（Completed、PR が develop と conflict、launch ref に unique commits あり）
  - When: PM が JSON operation 1 回で successor generation を作成する
  - Then: Issue Monitor が同一 Issue を同一 branch で launch し、後継 Issue を作らずに完了する
- シナリオ 2（AS-2）: 未着地 branch の棚卸し
  - Given: #3551 相当（ahead > 0、open PR 無し）の `work/issue-*` branch
  - When: PM が open PR inventory を読む
  - Then: その branch が owner Issue・ahead 数・最終 commit 日付付きで現れ、PM の Stop reminder が棚卸しを要求する
- シナリオ 3（AS-3）: Blocked（依存待ち）の再開
  - Given: #3906 相当（`execution.blocked` で terminal、依存 Issue 待ち）
  - When: 依存 Issue が merge される
  - Then: 同一 Issue・同一 branch で再開する

Discarded Work 追補（2026-09-14）の受け入れシナリオ:

- Issue #3165 相当の Discarded Work と terminal ECR から fresh linked-owner launch を行うと、旧 Work と旧 ECR の監査を保持したまま新 Work / 新 ECR generation へ進み、新 Session の ensure / update が成功する。
- 同じ launch の再試行や次の新 Session の起動は、active successor を再利用する。
- predecessor の遅延 heartbeat 後も現在 Work は successor のままで、検証 receipt を predecessor の terminal 状態を理由に省略しない。
- Done Work の ensure 拒否、外国 owner/container、同一 Session の二重所属に対する既存の保護は維持する。

追補節の受け入れシナリオ:

- （#4964 節）Completed owner → 手動Launch Agent → Prepared candidate → close/reclaim → Aborted → 同ownerの新しいLaunch Agent → 別operationのPrepared → 認証済みSessionStartでActive。dark/lightの実headed Chromium、console/page errorゼロ。再送はexact request維持。
- （#5053 節）US-5053: PM は自身の配送元 pm/resident についても、pr.list の同じ inventory で未着地作業と記帳のみの残差を確認できる。
- （#5053 節）AS-5053: pm/resident と work/issue-* が origin/develop に対し ahead > 0 で open PR を持たないとき、pr.list は両方を同じフィールドで返す。PM の owner_issue は null を保持し、.gwt のみの投影差分は bookkeeping_only_branches に分ける。

## 機能要件

### 基本節（原典 FR-001〜FR-007）

- **FR-001**: PM が呼べる JSON operation（仮称 `execution.successor`）で、Completed / Blocked の predecessor から successor generation を prepare → activate できる。Continue work と同じ transaction（`prepare_successor` / `prepare_fresh_linked_owner_launch_successor`）を使い、独自経路を作らない。（差異注記: D8 裁定により独立 operation `execution.successor` としては実装せず、`issue.monitor.requeue` が充足経路。）
- **FR-002**: successor は Issue 番号・`work/issue-N` branch・worktree を継承し、generation id のみ進める（`predecessor_generation_id` で chain を保持）。
- **FR-003**: Issue Monitor の FreshRequired launch は、launch ref に unique commits がある場合、needs_human ではなく既存 branch を継承した successor launch を行う。worktree で live Session が作業中でも拒否せず、同じ worktree で始める（v4、2026-12-10 オーナー裁定 C07。specs/core/same-worktree-cohabitation.md FR-003）。
- **FR-004**: `execution.status` の `available_recoveries` は現在の session / authority で実際に受理される operation のみを列挙する（#4029 の回帰防止契約）。
- **FR-005**: 未着地 branch inventory を `pr.list` の応答に同居させて返す（branch、owner Issue、ahead 数、最終 commit 日付、open PR 有無）。専用 operation は作らない。
- **FR-006**: gwt-pm guidance に「terminal record のみを理由に後継 Issue を起票しない」条件と、successor 操作の手順を追記する。
- **FR-007**: Blocked（依存待ち）の Issue は依存解消まで Monitor inbox の hold と連動させ、解消時に successor を作る（依存解消前に successor を作らない）。

### Discarded Work 追補（2026-09-14、FR-008〜FR-012）

- **FR-008**: 新しい linked-owner launch が Discarded の現在 Work を引き継ぐ場合、旧 Work を保持し、同じ owner・branch・worktree の後継 Work を既存 Work transaction 内で開始する。新 Session を旧 Work に attach してから移送してはならない。
- **FR-009**: canonical Work ID は branch/container のルート識別として維持する。後継 Work ID は predecessor Work ID から決定的に生成し、既存 `related_work_item_id` で predecessor を参照する。同時 launch と再試行は一つの後継 Work を再利用する。新たな state file、event schema、JSON operation は追加しない。
- **FR-010**: launch、fresh execution activation、workspace.ensure/update、検証時の Work 判定、resume context は同じ successor chain を参照する。日時の新しさだけで旧 Work を現在 Work に選ばない。
- **FR-011**: 旧 Work の Discarded、owner、container、Session refs を書き換えない。新 Session が旧 Work に既に所属している場合は後付け移送しない。異なる owner/container や不正な successor link に authority を与えない。Done の明示 reopen は #3725 のまま維持する。
- **FR-012**: `workspace.ensure` 単独では terminal Work を復活させず、launch が作成済みの正当な後継 Work のみ再利用する。旧 Session のイベントを一律に successor へ転送しない。

### #4314 追補（FR-013〜FR-016）

- **FR-013**: （#4314 節）owner が closed の残存 branch を merge-tree と履歴・現行実装・明示裁定で (a)実配信漏れ、(b)等価本体着地済み、(c)採用中止/後続 owner へ移管 に分類し、実測を #4314 に記録する。競合ツリーの差分だけで (a) と断定しない。(a) は既存 owner の再開等で配信経路を確保し、branch は黙って削除しない。
- **FR-014**: （#4314 節）close の直前に owner work branch の develop への包含を確認する。merge projection に .gwt 以外の差分がある、または検査不能の場合、close 前に Issue に永続警告を記録する。競合・等価実装の誤拒否を避けるため警告経路を採用する。警告の記録失敗時は close を行わない。対象は Monitor settlement と #4249 の issue.close。後者の operation 自体は #4249 が所有し接続順を調整する。
- **FR-015**: （#4314 節）pr.list は .gwt のみが残る branch を bookkeeping_only_branches / bookkeeping_only_branch_count に分離し、unlanded_branches / unlanded_branch_count から除く。判定不能な枝を記帳のみと見なして隠さない。ahead / owner / 日付 / open PR 有無は両一覧で保持する。#4964 節の FR-015 とは別要件（ID 衝突の注記参照）。
- **FR-016**: （#4314 追加監査節）owner Issue が CLOSED で open PR が残る組み合わせも配信監査の対象とする。closing_issues が空の branch 名 fallback でも owner の実際の state を確認する。フィールドの正当性は既存 #4141 AC-5 が所有し、本 slice では重複実装しない。#4964 節の FR-016 とは別要件（ID 衝突の注記参照）。

### #4964 追補（FR-015・FR-016 の再定義）

- **FR-015**: （#4964 節）手動Prepared candidateがclose/reclaimされAbortedになった後、新しいユーザー起動は同じpredecessor generationから別のfresh operationとcandidateを既存successor transactionでprepareする。既存のAborted監査は保持する。#4314 節の FR-015 とは別要件（ID 衝突の注記参照）。
- **FR-016**: （#4964 節）同じ操作の再送は同じrequest/candidateを再利用する。Preparedの応答喪失回復、Activated/replaced successorのCAS保護を維持する。新しいoperationだけを理由に二重起動を許可しない。#4314 追加監査節の FR-016 とは別要件（ID 衝突の注記参照）。

### #5076 追補（FR-017〜FR-019）

- **FR-017**: （#5076 節）同 owner / 同 container の Done または Discarded Work の次 slice は、新 Session の正規 linked-owner launch 1 回で successor Work と execution binding を既存 transaction 内に確保する。旧 Work・旧 Session・旧 generation の履歴は不変。再試行は同じ valid successor を再利用する。Done に対する直接 ensure / update 拒否は維持する。
- **FR-018**: （#5076 節）execution.continue の rebound_current は非 terminal な Work の current generation 再束縛に限定する。terminal Work に所属済みの Session は typed RelaunchRequired を返し、新 Session の fresh linked-owner launch を案内する。execution.status は既存 gwt-execute recovery とこの前提を表示し、空の回復案内にしない。fresh coordinator の successor_created は Work 確保を確認できる応答を持つ。
- **FR-019**: （#5076 節）exact Active launch handshake の競合は typed retryable、authority / identity の恒久拒否は non-retryable とし、既存 ContinueWorkOutcome の error_code / retryable まで分類を保存する。Work / execution binding の保護を弱めない。

### 個別追補（出典 Issue 番号付き ID を保持）

- **FR-5053**: （#5053 節）配送元 remote ref の集合を一箇所で定義し、既存 work/ prefix と exact pm/resident を収集する。未知の owner を失敗扱いにしない。分類・JSON 契約は変更しない。
- **FR-5288-R6**: （#5288 節）An autonomous fresh launch must reconcile the exact exited child of an Active generation through the existing audited Host reaper before evaluating the duplicate-producer gate. Live, unknown, legacy and integrity-invalid authority remain fail-closed.
- **FR-5288-R7**: （#5288 節）Resume-owner-bleed detection must count distinct canonical branches rather than successive Work lifetimes of the same branch. Authenticated fresh launch restores a missing current owner before ordinary canonical assignment. A foreign-session revival diagnostic must not become fresh-launch authority or a launch blocker.
- **FR-5288-R8**: （#5288 節）exact absence of a legacy stopped member must allow authenticated supersession or an actionable PM recovery; a leftover sidecar alone must not force the impossible pane.close path.
- **FR-5288-R9**: （#5288 節）a foreign-owner terminal Work colliding at the branch canonical root must remain unchanged while a fresh, properly canonical owner lifetime is materialized. Ordinary ensure/build lookup must resolve the new assignment.
- **FR-5696-3**: （#5696 節）When a reopened/requeued owner has terminal Work, the Monitor must use the existing fresh-launch coordinator rather than accept an observation-only Resume as a successful producing launch. The exact terminal-Work predicate is shared with ordinary continuation. Preserve general observation-only Resume, live/native writer identity checks, and fail-closed answered handoff handling.
- **FR-5713-1**: （#5713 節）A live registered PM may audit-supersede an exact dead invalid successor despite foreign historical Work owners, including completed owners. Prove one canonical local checkout and execution owner independently; preserve recorded owners/events and refuse foreign containers, unrelated lineage, duplicate identities and live/unprovable member runtimes.
- **FR-5713-2**: （#5713 節）Authenticated fresh activation retains strict owner-conflict rejection and advertises the PM recovery operation. Readers follow an exact terminal supersession audit across the historical owner mismatch; fresh activation then publishes the existing owner-successor Start for a new lifetime.

### ID なしの追補本文（原典の節の本文。転記時に付番、FR-020〜FR-031）

- **FR-020**: （#4734 節・PM裁定 2026-09-28）認証済みcontinueが既存launch nonceをready再送として運び、既存fresh coordinatorへ委譲する。SessionStart nonce、Session CAS、Work external commitを迂回する直接activateは禁止。receipt無しPreparedの自動回収は旧Host死亡とactive-launch handshakeを共に証明できる場合のみ許可し、証明不能は回収せず記録する。Work containerがterminalのためbuild lifecycle記帳はPM裁定で省略、配送は継続する。（元は ID なし、転記時に付番）
- **FR-021**: （#5254 節・Goal）Blocked/Completed predecessor の Monitor fresh launch が既存 successor transaction で非 terminal canonical Work と Assigned Session を得て、ensure/update を実行できる。reopen の ok は同じ実状態を保証する。（元は ID なし、転記時に付番）
- **FR-022**: （#5254 節・要件と親 AC 対応）#5254 AC-1/5 → 親 AC-1/6、FR-008〜012: Monitor fresh preparation → authenticated readiness → 非 terminal Work/Assigned → workspace.ensure/update を Blocked/Completed・Discarded/Done の既存 fixture で検証する。旧 Work/Session の terminal 監査は保持する。（元は ID なし、転記時に付番）
- **FR-023**: （#5254 節・要件と親 AC 対応）#5254 AC-2 → 親 AC-1/6: reopen は canonical Work が terminal または Session が Unassigned なら成功しない。正当な非 terminal/Assigned の復旧は受理する。拒否は ECR/Work/Session を変更せず、診断と実行可能な既存 recovery 操作を返す。（元は ID なし、転記時に付番）
- **FR-024**: （#5254 節・要件と親 AC 対応）#5254 AC-3/5 → 親 AC-1/6: adopt → verify → reopen の間に recovery 自身が不要な Session 書換えを行わない。異なる ECR/authority への要求は HTTP500 でなく名前付き拒否。真の Session 変更に対する CAS は保持する。（元は ID なし、転記時に付番）
- **FR-025**: （#5254 節・要件と親 AC 対応）#5254 AC-4 → 親 AC-1/6: terminal 案内が参照する #4074 の successor Work 経路と実際の launch/recovery 経路を一致させる。（元は ID なし、転記時に付番）
- **FR-026**: （#5254 節・要件と親 AC 対応）#5254 AC-6: spec/plan/tasks に owner と親 AC-1/6 対応を登録し、他 owner の未完了項目を維持する。（元は ID なし、転記時に付番）
- **FR-027**: （#5254 節・AC-1 root-cause finding 2026-10-10）Monitor fresh readiness correctly creates both Discarded and Done successors, but workspace.ensure automatic stale-container repair excludes only Discarded history. It detaches the Done predecessor container, breaking the provenance required by canonical successor resolution and refusing the new Assigned Session as noncanonical. Preserve all terminal predecessor container history during automatic ensure repair; continue repairing incomplete foreign Work refs. The two-case Monitor acceptance test reproduced this exact failure (Blocked/Discarded PASS; Completed/Done RED). This is within AC-1/4/5 and parent AC-1/6, not a fixture-isolation change.（元は ID なし、転記時に付番）
- **FR-028**: （#5288 fresh launch recurrence 節）Issue #5288 AC-1 through AC-4 extend this terminal-recovery scope: six observed Work/history shapes must yield usable nonterminal Work, Assigned Session, and accepted ensure/update/verify.run after authenticated Monitor fresh readiness. Preserve terminal history. Settle exact startup-failure deliveries once and stop rematerialization. Recovery recommendations must advance state. Preserve typed adoption refusal diagnostics across the Host HTTP boundary.（元は ID なし、転記時に付番）
- **FR-029**: （#5254 v9.116.0 recurrence 節 2026-10-13）Scope remains #5254 AC-1/AC-5 and parent AC-1/AC-6. A proven deterministic successor chain must remain current when a historical intermediate Work has no owner metadata and the known owners in that chain agree. Missing metadata does not authorize a competing known owner: a conflict between any known owners, including across an ownerless intermediate, must still stop lineage resolution. Keep exact Start/predecessor provenance, canonical branch/container checks, terminal history, and authenticated Session/owner checks intact. Do not rewrite historical Work or treat the diagnostic revival-record warning as mutation authority.（元は ID なし、転記時に付番）
- **FR-030**: （#5288 再オープン節 2026-10-16・Goal）authenticated fresh launch が、死んだ同ownerまたはowner欠落の不整合 successor に塞がれず、新しい usable successor を得る。既存 terminal predecessor は不変。無効占有行は既存 Discard event で superseded の理由・決定的親リンク・canonical containerを監査し、DoneならDoneを保ち、その行の決定的 successor に進む。通常のDiscardだけをlineage権限にしない。（元は ID なし、転記時に付番）
- **FR-031**: （#5288 canonical assignment recurrence 節 2026-10-16）A reserved authenticated successor supersession audit remains lineage authority after persisted container detachment removes the terminal intermediate Work's container refs. Read-only canonical resolution must follow that exact audit's branch container without restoring mutable refs or reopening history. Nonterminal, ordinary Discard, malformed reserved IDs, foreign containers and known owner conflicts remain fail-closed.（元は ID なし、転記時に付番）

## 受け入れ基準

### 基本節（原典 AC-1〜AC-7）

- **AC-001**: Completed または Blocked の ECR を持つ Issue に対し、PM が JSON operation 1 回で同一 Issue 番号・同一 `work/issue-N` branch 上に successor generation を作成し、Issue Monitor がそれを launch できる（#4032 / #4064 相当の再現テストで、後継 Issue を作らずに完了する）（検証方法：原典 AC-1。D8 裁定により充足経路は `issue.monitor.requeue`）。
- **AC-002**: Issue Monitor の FreshRequired launch は unique commits を持つ launch ref に対し needs_human ではなく既存 branch を継承した successor launch を行い、commit を失わない（`launch_runtime.rs` の guard に対する RED → GREEN テスト。live Session 保持時も、その Session のファイルを変えずに起動する）（検証方法：原典 AC-2）。
- **AC-003**: `execution.status` の `available_recoveries` に列挙された operation は、現在の session / authority で実際に受理される（列挙と受理の一致テスト）（検証方法：原典 AC-3）。
- **AC-004**: `pr.list` の応答が「open PR 無し、または PR closed で ahead > 0 の `work/issue-*` branch」を owner Issue・ahead 数・最終 commit 日付付きで返し、PM の Stop reminder がその棚卸しを要求する（検証方法：原典 AC-4）。
- **AC-005**: SPEC 本文に terminal 化契機の一覧（execution.complete / execution.blocked / reaper による Blocked 化 / Work terminal 化）と各契機の successor 経路が表で記載され、gwt-pm guidance（`pm_guidance.rs`）に後継 Issue 起票禁止条件が追記される（検証方法：原典 AC-5）。
- **AC-006**: #3906 相当（Blocked、依存 Issue 待ち）が依存解消後、同一 Issue・同一 branch で再開する統合テストが GREEN（検証方法：原典 AC-6）。
- **AC-007**: Issue #4032 / work/issue-3864 の限定原因分類が file:line 付きの証拠とともに記録され、未確定項目（当時の Host 内部述語・coordinator 詳細・binary SHA）と、plan 着手前に調査しなかった時点違反が明示されている（PM裁定7c528811、原本監査 Issue comment6353608433）。（検証方法：原典 AC-7。状態注記: 2026-10-22 PM 裁定で一度未チェック化され、2026-10-23 の改訂形で最終受入）。

### Discarded Work 追補（原典 AC-8〜AC-12）

- **AC-008**: Discarded predecessor を変更せず、既存 launch transaction が一つの後継 Work を作成して新 Session をそこへ所属させる。（検証方法：原典 AC-8）。
- **AC-009**: 再試行・同時 launch と旧 Work の遅延イベントでも successor の identity と参照が安定する。（検証方法：原典 AC-9）。
- **AC-010**: fresh launch / activation → ensure → update と検証 receipt が同じ後継 Work を参照し、#3165 相当の deadlock を再現テストで防ぐ。（検証方法：原典 AC-10）。
- **AC-011**: Done / 異 owner・container / current Session 重複の保護と Discarded 単調性を維持する。（検証方法：原典 AC-11）。
- **AC-012**: 対象 Rust tests、fmt、clippy と差分レビューが成功し、正本 SPEC と PR に証跡・残件境界を記録する。（検証方法：原典 AC-12）。

### #4314 追補（原典 AC-13〜AC-17）

- **AC-013**: （#4314 節）#4314 の当初15本＋追加#3698の実測分類が記録され、実配信漏れに再開 owner がある（検証方法：原典 AC-13）。
- **AC-014**: （#4314 節）develop への PR merge 後に branch に source commit が追加された場合、owner close の直前に永続警告が残る。既存 settlement コメントがある再試行でも検査を省略しない（検証方法：原典 AC-14）。
- **AC-015**: （#4314 節）.gwt-only / source 差分 / 検査不能の枝が正しい一覧に現れ、.gwt-only だけでは配信警告しない（検証方法：原典 AC-15。#4964 節の AC-015 とは別基準、ID 衝突の注記参照）。
- **AC-016**: （#4314 節）関連 git/CLI/settlement 回帰、cargo test -p gwt-core -p gwt --all-features、cargo clippy --all-targets --all-features -- -D warnings、fmt が成功する（検証方法：原典 AC-16）。
- **AC-017**: （#4314 追加監査節）closed owner + open PR の組み合わせを一覧上で検出できる（#4167/#3625、#4223/#4206、#4024/#3972 相当）。#4141 着地後に確認する（検証方法：原典 AC-17）。

### #4964 追補（原典 AC-15 の再定義）

- **AC-015**: （#4964 節）#4964 AC1-3をRED→GREEN回帰と隔離headed両テーマで検証し、Aborted後のfresh operation、同一操作の冪等性、Activated/replaced保護を成立させる（検証方法：#4964 節の AC-15。#4314 節の AC-015 とは別基準）。

### #5076 追補（原典 AC-18〜AC-20）

- **AC-018**: （#5076 節）#5076 AC-1〜6/8 の回帰で、Done/Discarded predecessor → fresh new Session → successor Work + valid binding → workspace.update を再起動なしで成功させる。旧 Work/Session 不変、再試行再利用、owner/container guard を確認する（検証方法：原典 AC-18）。
- **AC-019**: （#5076 節）#5076 AC-2/3/5 で terminal Work の status に新 Session 前提が出て、同 Session の continue は rebound せず、nonterminal rebound と fresh successor の応答を区別する（検証方法：原典 AC-19）。
- **AC-020**: （#5076 節）#5076 AC-9/10 で handshake conflict と恒久 authority refusal の error_code / retryable が応答まで保存される。実機の窓は作らない。AC-7 の workspace clippy / fmt と対象回帰が成功する（検証方法：原典 AC-20）。

### 個別追補の受け入れ（出典 Issue 番号付き ID を保持）

- **AC-5053**: （#5053 節）Issue #5053 AC-1〜6 を満たす。実 Git fixture の PM/work 収集、PM owner null、記帳のみの分離、指定 nextest / workspace Clippy の成功を証跡化する。
- **AC-5288-R1**: （#5288 節）Issue #4783の空container投影、Issue #3824の親リンク欠落、invalid terminal占有を固定し、fresh activationと監査終端・新Assigned Work・ensure/update/verify.runを検証する。ownerless terminalの正常Start chainは既存baseの挙動を維持する。
- **AC-5288-R2**: （#5288 節）develop配送後、Issue #4783/#4777/#3824の正規Monitor起動を実測する。
- **AC-5288-R3**: （#5288 節）回復拒否にPMが実行できる正規operationを具体的に示す。live/別owner/別branch/無関係lineageの安全境界は緩和せず、実行しても状態が進まない操作を回復と偽らない。
- **AC-5288-R4**: （#5288 節）Repaired successor Sessions accept workspace.ensure → workspace.update → verify.plan; cover persisted-detachment cold reload/compaction and the two observed shapes. Record actual Issue #4783 Session 1caffa6a / Issue #4777 Session a81ca1ae operation results separately from regression evidence.
- **AC-5288-R5**: （#5288 節）Canonical assignment does not alternate between noncanonical and ensure-required refusals. A refusal must name an applicable canonical recovery operation; genuine foreign assignment remains rejected.
- **AC-5288-R6**: （#5288 節）Reproduce the dead-child Active gate ordering; recommended fresh recovery reaches Prepared/activated successor while live/unknown Active generations remain refused.
- **AC-5288-R7**: （#5288 節）Reproduce three same-branch Done/successor Resume stamps, intake repair and canonical ensure/build readiness. Preserve actual cross-branch contamination detection and terminal history.
- **AC-5288-R8**: （#5288 節）Reproduce Issue #3287 member69d99877 (Stopped/no execution binding/legacy sidecar19461, exact old host and child absent), superseded close/fresh activation succeed, live/unknown guards remain fail-closed.
- **AC-5288-R9**: （#5288 節）Reproduce Issue #2359 canonical branch root Done/owner3350 vs authenticated SPEC-2359; new Work and canonical ensure/build succeed, old terminal history unchanged.
- **AC-5288-R10**: （#5288 節）Regression proof for both observed shapes, scoped validation, fresh canonical verification and develop delivery before owner acceptance.
- **AC-5696-3**: （#5696 節）A reopened Completed owner through ResumeIfSafe creates a new Active producing generation, exact Session binding and Assigned successor Work; workspace.update and canonical verify.run succeed.
- **AC-5696-4**: （#5696 節）Regression evidence covers stopped unbound legacy member, foreign-owner terminal root and reopened Completed Resume; core lineage survives compaction/cold replay, ordinary owner transitions and live/unknown evidence stay rejected, and the source is delivered through a verified Ready PR into develop.
- **AC-5713-1**: （#5713 節）The advertised PM close succeeds for the reported foreign-owner invalid successor, then fresh activation creates a new producing Work lifetime.
- **AC-5713-2**: （#5713 節）Recovery advice and PM operation preconditions agree; no new recovery protocol or history rewrite.
- **AC-5713-3**: （#5713 節）Ordinary agents, live/unprovable runtime, foreign container and unrelated lineage remain rejected; audit survives shared intake/compaction/cold replay and source is delivered to develop.

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- managed-hooks-v2（Issue #3248）: 原典 Related Artifacts の「SPEC 出自: #3248（ECR P8a）」。
- 参照（原典 Related Artifacts）:
  - 症状側: #4011 #4029 #3852 #3853 #3725 #3732 #3625 #3696 #4042 #3712
  - PR 側: #3868 #3835
  - 修正済み前提: #3457 #3472 #3934 #3964 #3489
  - 実例: #4032 #4044 #4045 #4064 #4068 #4069
  - SPEC 出自: #3248（ECR P8a）、#3165 / #3200（Issue Monitor）
  - コード: `crates/gwt/src/cli/execution_state.rs`、`crates/gwt/src/app_runtime/launch.rs:1163-1290`、`crates/gwt/src/app_runtime/continuation.rs:5457`、`crates/gwt/src/launch_runtime.rs:148,234-266`、`crates/gwt-git/src/pr_status.rs:542-555`、`crates/gwt-git/src/merged_branch_prune.rs:190-204`

## 設計

### terminal 化契機 × successor 経路（原典 AC-5 が SPEC 本文への記載を求める表）

| terminal 化契機 | 到達状態 | successor 経路 | PM の操作 |
| --- | --- | --- | --- |
| agent の `execution.complete`（`build.complete` 内の settlement を含む） | Completed | 次の linked-owner launch が `prepare_exact_manual_launch_successor`（`MANUAL_COMPLETED_OWNER_LAUNCH_SOURCE`）で解放 | `issue.monitor.requeue` → Monitor launch |
| agent の `execution.blocked` | Blocked | 次の linked-owner launch が `prepare_fresh_linked_owner_launch_successor` で解放 | 依存解消を待ってから `issue.monitor.requeue` |
| startup / scan reaper が dead holder の Active を終端化（`reap_startup_defunct_active_generation`） | Blocked | 既存fresh coordinatorによるsuccessor activationとPrepared continue ready再送を#4734の実HTTP回帰で確認 | original nonceでexecution.continue。失敗launchは既存receiptまたはexact dead-Host proofで回収。証明不能は保持・診断 |
| `build.complete` が authority ambiguous で失敗し Work だけ terminal 化（#4075 実例） | ECR は Active のまま / Work は terminal | dead holder 経路（`prepare_exact_terminal_active_successor`）、または reaper 経由で Blocked 化してから Blocked 経路 | `issue.monitor.stop` で launch 行を回収してから `issue.monitor.requeue` |
| Active のまま、作業場所（worktree）が削除された | ECR は Active のまま。worktree の一覧を読む scan reaper からは見えない | `issue.monitor.stop` が owner ledger で世代を Blocked にする。削除された worktree のファイルは作り直さない。以後は Blocked 経路 | `issue.monitor.stop`（応答の `generation_release` で結果を確かめる）の後、`issue.monitor.requeue` |
| Active のまま、プロジェクトを別のフォルダーへ移し、`execution.rebind` で結び直した（#9883） | 担当の Session は移す前のフォルダーを指したまま。そのフォルダーが無く、プロセスも終わっていると確かめられれば、次の scan reaper が世代を Blocked にする。確かめられない時、人が止めている時、利用上限で待っている時、起動の途中の時は残す。Session の記録は書き換えない | 以後は Blocked 経路 | 待てば自動で解ける。すぐに解く時は `execution.repair`（担当の Session を指定。理由は監査の記録に残る） |
| Active のまま、プロジェクトを移した後に台帳が作り直された（#9883） | 台帳は、新しいフォルダーに残った実行の記録から作り直され、担当の Session は前の台帳の結び付きを持ったまま。世代が違う形と、世代は同じで前のフォルダーを指す形の2つがある。結び付きは二度と合わないので、その Session のプロセスが終わっていて、記録のフォルダーがもう無い（または今のフォルダーと同じ）と確かめられれば解く。解かなかった時は、その理由をログと、起動を断る文に出す | 以後は Blocked 経路。Issue の起動は、断らずにその場で解いて始める | 待てば自動で解ける。すぐに解く時は「Try again」か `execution.repair` |

いずれの契機も **後継 Issue（`【#N 後継】`）を起票する理由にはならない**。successor は同一 Issue・同一 `work/issue-N` branch・新 generation で成立する。

### 裁定（原典 Notes）

- PM default ruling (override available) D1: terminal 化は維持し successor を正規化する（PR merge まで Active 維持はしない）。理由: terminal は監査と Stop gate の前提（SPEC-3248、`content_hash` 保護）で、Active 維持は #3725 / #3853 の Work terminal と二重管理になる。
- PM default ruling (override available) D2: successor は同一 Issue・同一 branch・新 generation とする。理由: generation ledger が既に `predecessor_generation_id` chain を持ち、識別子増殖の根治になる。**ユーザー確認待ち（core spec choice）**。
- PM default ruling (override available) D3: unique-commit guard は「拒否」から「継承 launch（live Session 保持時のみ拒否）」へ変更する。理由: guard の目的（commit 保護）は継承 launch で満たせ、現状の拒否は PM に別 Issue を作らせているだけ。**ユーザー確認待ち（core spec choice）**。
- PM default ruling (override available) D4: successor 作成は PM の明示 JSON operation を先行し、Monitor による自動化は自律モード限定の後続 Phase。理由: 自動化は #4042 型の requeue/failed 往復を再演するリスク。
- PM default ruling (override available) D5: Blocked（依存待ち）は依存解消まで hold し、解消時に successor（FR-007）。
- PM default ruling (override available) D6: 未着地 branch inventory は `pr.list` に同居させ、専用 operation は作らない。既存の `git_divergence` / `list_remote_work_branches` で実装可。
- PM default ruling (override available) D7: #4029 は単独 fix のまま先に着地させ、本 SPEC は AC-3 の一致テストだけ持つ。

実装セッションの裁定（2026-09-07、自律実行。上書き可）:

- **D8: FR-001 の `execution.successor`（仮称）は独立 operation として実装しない。** 理由は 3 つ。(1) FR-001 自身が「Continue work と同じ transaction を使い、独自経路を作らない」を要求しているが、その transaction は `prepare_successor` → `activate_successor` を **launch する Host のプロセス内で不可分に**実行するもの（`crates/gwt/src/app_runtime/launch.rs:1155-1290`）である。(2) PM 側で prepare だけ実行すると Prepared successor が残り、#3852 が報告する `manual successor refuses while a Prepared successor or takeover targets the current generation` を再演する。transaction をプロセス跨ぎに割ると FR-001 の目的と逆の結果になる。(3) フェーズ 2 の guard 修正後、PM は **`issue.monitor.requeue` の 1 operation** で同じ結果に到達する（requeue → Monitor の `FreshRequired` launch → launch が successor transaction 全体を同一 Issue・同一 `work/issue-N` branch 上で実行）。AC-1 が要求する結果はこの経路で満たされる。
- **D9: T-5（#3852 の refuses を本 SPEC の transaction で解消するか、前提にするか）は「前提にする」で確定。** D8 により本 SPEC は Prepared successor を新たに作らないため、#3852 の refuses 条件には触れない。

### 調査で判明している事実（原典）

- 状態 enum: `ExecutionControlStatus { Active, Completed, Blocked }`（execution_state.rs:437-441）。`settle_locked()`（:9731）は `status != Active` なら `AlreadySettled`。`settled_at` 以降は `content_hash` で保護。
- successor 経路は 3 本: (1) GUI Continue work（`app_runtime/continuation.rs:5457` → `prepare_successor`（Completed 限定、:7234）→ `activate_successor`（:8108）。Blocked predecessor 非対応、PM の JSON operation から呼べない）、(2) fresh linked-owner launch（`app_runtime/launch.rs:1163-1290`、`FreshSuccessorRoute { Blocked, Completed, DeadHolder }`）、(3) startup/scan reaper（`reap_startup_defunct_active_generation()`、dead holder の Active を Blocked に terminal 化）。
- unique-commit guard: `launch_runtime.rs:148,234-266`。fresh launch で local/remote `work/issue-N` が `origin/<base>` に対し ahead > 0 なら `needs_human: unique commits present on existing launch ref ...` で launch を拒否（既存 worktree の再利用にも進まない）。Monitor は requeue / launch_now / 自律失敗後に `FreshRequired` を付与するため、push 済み commit がある Issue の Monitor 再起動はほぼ必ず needs_human に落ちる。
- PR inventory も同規則: `gwt-git/src/pr_status.rs:542-555` が Conflicted / CiRed PR に `blocker = owner_relaunch_refused_unique_commits` を付ける。
- branch prune（#3970、`issue_monitor_worker.rs:998-1041` → `gwt-git/src/merged_branch_prune.rs:190-204`）は unmerged commit を skip するだけで、未着地 branch の棚卸しは存在しない。
- Blocked successor を PM が起動する経路は launch_now しかなく、`manual successor refuses while a Prepared successor or takeover targets the current generation` で落ちる（#3852）。
- 要検証の矛盾: #4032 本文は「fresh launch でも同じ record を引く（2 session で再現）」と報告しているが、launch.rs:1163-1290 では Completed / Blocked は successor に解放されるはず。疑い: (i) FreshRequired launch が unique-commit guard で PTY 前に落ちた、(ii) `execution.status` の `diagnose()` が `.gwt/skill-state/execution-control.json` mirror を読み terminal を返し続けた、(iii) #3852 の Prepared successor 残留。plan 着手前に `~/.gwt/logs` で確定する。

上の「要検証の矛盾」に対する原典の AC-7 再調査の結論: **記録された実装再試行は、reaperでBlockedになった旧holderのgenerationに対する、producing bindingを持たないprovider Resumeだった。新しい実装用Active generationが作られないままworkspace.updateが呼ばれ、Active authorityを満たせなかった。** 当時の「fresh launchでも同じrecord」という呼称と、保存された実際の起動modeを区別する。実装用Normal fresh launchが拒否されたという証明は得られていない。（証拠の表と一次資料の位置は原典コメントに残る。）

### 成功基準（原典）

- 後継 Issue（`【#N 後継】`）の起票理由から「record terminal / immutable」が消える。
- 未着地 branch の最大滞留が 1 PM tick 周期以内に検知される。
- `available_recoveries` の提示 → 実行で拒否される事例がゼロになる。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4074 から転記（#8148 第10弾）。原典の ID 衝突（FR-015 / FR-016 / AC-15 の再定義）は改番せず出典併記で保持し、D8 裁定を差異注記として記録。
- v1 r2（2026-12-04）：転記破損の修復。プレースホルダ文になっていた FR-013〜FR-019・FR-5053・FR-5288-R6〜R9・FR-5696-3・FR-5713-1／2 と対応する AC を、原典（Issue #4074 の spec コメント 6354068707 / 6354068974）の文面どおりに復元。あわせて原典 #4314 節の FR-016・AC-16・AC-17 の帰属を正し（AC-016 / AC-017 は #4964 節ではなく #4314 節・追加監査節の基準）、ID 衝突の注記を原典の実態に合わせて更新。要件の意味の変更なし。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #4074 のコメント 6354068707 / 6354068974）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001、FR-003〜FR-012、AC-001〜AC-012、目的・対象外・用語・振る舞い・依存仕様の参照。FR-002 は要約だった。設計節は無かった）。
- v3 r1（2026-12-09、#8149）：原典に同じ ID の無い行と ID なしの規範的な箇条を、原典（Issue #4074 の spec コメント 6354068707 / 6354068974）と箇条単位で照合した。既存の行はいずれも原典と同文で、差し替えは 0 件。原典の子 Issue の節にあって本ファイルのどこにも無かった ID なしの本文 12 件を、FR-020〜FR-031 として原文のまま追加した（#4734 節の PM 裁定 1 件、#5254 節の Goal・要件と親 AC 対応 5 箇条・AC-1 root-cause finding・v9.116.0 recurrence の 8 件、#5288 節の fresh launch recurrence・再オープンの Goal・canonical assignment recurrence の 3 件）。対象外の #5053 節の項目に、落ちていた末尾の 1 文を戻した。#5254 節・#5288 再オープン節の「Non-goals / untouched:」の段落は、付け先が未決のため追加していない。既存の ID の付け替えはない。
- v4 r1（2026-12-25、#8526）：意味変更。live Session が使っている worktree への起動を拒否する条文（FR-003、AC-002）を、起動を拒否しない裁定（2026-12-10 C07、specs/core/same-worktree-cohabitation.md FR-002〜FR-004）に合わせた。
- v5 r1（2026-12-25、#8541）：設計の表に、作業場所が削除されて Active のまま残った世代の行を足した。
- v6 r1（2026-12-31、#9883）：意味変更。移して結び直したプロジェクトで、移す前のフォルダーを指す担当の世代も、終わったと確かめられれば解くようにした。
- v7 r1（2026-12-31、#9883）：意味変更。移した後に台帳が作り直されたプロジェクトで、前の台帳の結び付きを持つ担当の世代も、終わったと確かめられれば解くようにした。解かない理由を、ログと断りの文に出す。
