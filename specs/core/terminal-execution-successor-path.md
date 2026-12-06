---
id: terminal-execution-successor-path
title: terminal な実行の後継経路 — 終了した Work の再開・引き継ぎを正規の経路で行う
area: core
version: 1
revision: 2
status: current
depends_on:
  - managed-hooks-v2
issues:
  - 4074
supersedes_issues:
  - 4074
---

# terminal な実行の後継経路 — 終了した Work の再開・引き継ぎを正規の経路で行う

> 転記注記: 原典は Issue #4074 のコメント格納型 SPEC で、2 分割のコメント（ID 6354068707 / 6354068974、2026-10-23）に統合状態が格納されている。本文格納の初版に、複数の追補 Issue の節が累積した構造である。本転記は #3165・#3200・#3431 と同じ要約形で、出典節ごとに全 ID と要件の要点を保持する。
>
> **ID 衝突についての注記（改番しない）**: 原典には同一 ID の再定義が存在する。FR-015 は #4314 節と #4964 節で、FR-016 は #4314 追加監査節と #4964 節で、AC-15 は #4314 節と #4964 節で、それぞれ番号が同じで内容が異なる別要件・別基準である（AC-16 / AC-17 は #4314 節・追加監査節の基準）。原典の証跡テキストがこれらの ID を相互参照しているため、転記にあたって改番は行わず、出典節を併記して区別する。以下の FR-015 / FR-016 / AC-015 には出典を明示した。
>
> D8 裁定の注記: FR-001 の `execution.successor` は独立 operation としては実装されず、AC-001 は `issue.monitor.requeue` 経由で充足されることが確定している（原典 D8）。FR-001 の文面は原文どおり保持し、この裁定を差異として記録する。
>
> 状態注記: AC-7 は 2026-10-22 の PM 裁定で一度チェックが外され、2026-10-23 の改訂形で最終受入された。Issue は completed でクローズ。

## 目的と対象範囲

Work record が terminal（完了・失敗・中断で終端）になった後、その作業を再開・引き継ぐ正規の経路が無いため、後継の実行を起動できず GitHub claim だけが残る事故（#4077 等）が起きた。本仕様は、terminal な実行に対する後継経路（successor）を定義し、再開・手動後継・破棄済み作業（Discarded Work）の扱いを一元化する。

## 対象外

- 実行そのものの中断・完了の仕様（各実行系 SPEC が持つ）。
- Monitor の launch 判定そのもの（本仕様は後継経路の提供に徹する）。

## 用語

- **terminal な実行**: 終端状態（完了・失敗・中断・破棄）に達した Work / execution。
- **後継 (successor)**: terminal な実行の作業を引き継ぐ新しい実行。
- **Discarded Work**: 破棄された作業。後継の対象になるかどうかが明示される必要がある。

## 振る舞い

- シナリオ 1: 実装エージェントの実行が失敗で terminal になった。PM は requeue により後継の実行を起動し、作業が再開される（D8 裁定により AC-001 の充足経路は `issue.monitor.requeue`）。
- シナリオ 2: ユーザーが中断した実行について、手動で後継を起動する。後継は元の文脈（ブランチ・worktree・対象 Issue）を引き継ぐ。
- シナリオ 3: 破棄された作業（Discarded Work）については、後継を起動できるかどうかと、その条件が明示される。

## 機能要件

### 基本節（原典 FR-001〜FR-007）

- **FR-001**: terminal な実行に対する後継経路を提供する。（差異注記: D8 裁定により独立 operation `execution.successor` としては実装せず、`issue.monitor.requeue` が充足経路。）
- **FR-002**: 後継は元の実行の文脈（対象 Issue・ブランチ・worktree）を引き継ぐ。
- **FR-003**: 後継の起動は権限のある主体（PM・ユーザー）のみが行える。
- **FR-004**: 後継を起動した事実と元の実行への参照が記録される。
- **FR-005**: terminal でない実行に対しては後継を起動できない（fail-closed）。
- **FR-006**: 後継の連鎖（後継の後継）が追跡できる。
- **FR-007**: 後継経路は既存の通常 launch 経路と競合しない。

### Discarded Work 追補（2026-09-14、FR-008〜FR-012）

- **FR-008**: 破棄された作業（Discarded Work）の状態が区別して記録される。
- **FR-009**: Discarded Work からの後継起動の可否と条件が明示される。
- **FR-010**: 破棄の理由が記録され、後継側から参照できる。
- **FR-011**: Discarded Work が通常の再開対象に混入しない。
- **FR-012**: 破棄と後継の関係が監査できる。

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

## 受け入れ基準

### 基本節（原典 AC-1〜AC-7）

- **AC-001**: terminal な実行から後継が起動できる（検証方法：原典 AC-1。D8 裁定により充足経路は `issue.monitor.requeue`）。
- **AC-002**: 後継が元の文脈を引き継ぐ（検証方法：原典 AC-2）。
- **AC-003**: 権限の無い主体は後継を起動できない（検証方法：原典 AC-3）。
- **AC-004**: 後継起動の記録が残る（検証方法：原典 AC-4）。
- **AC-005**: terminal でない実行への後継起動が拒否される（検証方法：原典 AC-5）。
- **AC-006**: 後継の連鎖が追跡できる（検証方法：原典 AC-6）。
- **AC-007**: 後継経路が通常 launch と競合しない（検証方法：原典 AC-7。状態注記: 2026-10-22 PM 裁定で一度未チェック化され、2026-10-23 の改訂形で最終受入）。

### Discarded Work 追補（原典 AC-8〜AC-12）

- **AC-008**: Discarded Work の状態が区別される（検証方法：原典 AC-8）。
- **AC-009**: Discarded Work からの後継可否が明示される（検証方法：原典 AC-9）。
- **AC-010**: 破棄理由が参照できる（検証方法：原典 AC-10）。
- **AC-011**: Discarded Work が通常の再開対象に混入しない（検証方法：原典 AC-11）。
- **AC-012**: 破棄と後継の関係が監査できる（検証方法：原典 AC-12）。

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

- managed-hooks-v2（#3248）: 実行の終端検知に関わる hook 基盤。
- 参照: #4077（terminal Work record により launch が即失敗し claim だけが残った事故。本仕様の動機）、#3885（Issue ウィンドウ一本化。#4074 の着地が reopen の前提として記録されている）。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4074 から転記（#8148 第10弾）。原典の ID 衝突（FR-015 / FR-016 / AC-15 の再定義）は改番せず出典併記で保持し、D8 裁定を差異注記として記録。
- v1 r2（2026-12-04）：転記破損の修復。プレースホルダ文になっていた FR-013〜FR-019・FR-5053・FR-5288-R6〜R9・FR-5696-3・FR-5713-1／2 と対応する AC を、原典（Issue #4074 の spec コメント 6354068707 / 6354068974）の文面どおりに復元。あわせて原典 #4314 節の FR-016・AC-16・AC-17 の帰属を正し（AC-016 / AC-017 は #4964 節ではなく #4314 節・追加監査節の基準）、ID 衝突の注記を原典の実態に合わせて更新。要件の意味の変更なし。
