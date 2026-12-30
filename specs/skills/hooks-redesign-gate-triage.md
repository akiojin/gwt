---
id: hooks-redesign-gate-triage
title: Hooks 再設計 — 3問テストによる gate triage・詰み解消・エージェント自力復旧
area: skills
version: 5
revision: 1
status: current
depends_on:
  - managed-hooks-v2
  - self-improvement-feedback-loop
issues:
  - 3393
supersedes_issues:
  - 3393
---

# Hooks 再設計 — 3問テストによる gate triage・詰み解消・エージェント自力復旧

> 転記注記: 本ファイルは Issue #3393 の 2026-07-29 のコメント（comment 5112942409）に格納された spec artifact を正本として転記したものである。contracts artifact（comment 5112950384）と data-model artifact（comment 5112948892）の要約は設計節に置いた。plan / research / quickstart / tasks の各 artifact は転記対象外である。原典の FR 番号は保持した。原典では FR-031 が 2 回定義されている（2026-08-24 refusal triage の FR-031 と 2026-08-31 #3465 amendment の FR-031）。転記時に後者を FR-033、同じく #3465 の FR-032 を FR-034 へ付け替えた（対応表は specs/MIGRATION.md）。ID の無い散文要件（#3626、#7349、#7852）には FR-035〜FR-037 を転記時に付番した。原典の受け入れ基準のチェック欄は持ち越していない（原典で AC-1〜AC-16 は全てチェック済み＝配信済み、AC-12 は 2026-07-31 に PR #3408 で配信と注記されている）。Issue は open のままである。
>
> 状態注記（Current Baseline 2026-08-07、normative）: P0〜P5 の diagnosis / blanket-gate removal / reachable recovery substrate は delivered history。P6-A operation-local outcome / reachable recovery / observe-only classifier は PR #3449 で実装済み。#3393 は governance liveness、soft obligation suspension、one-shot aggregate Stop、protected effect/transport、safe startup authority restoration の canonical owner である。SPEC #3248 T-383..390 と SPEC #2359 W-31 は traceability mirrors であり別実装 owner ではない。Execution evidence policy 自体は #3248、durable Work/Session projection は #2359 の所有である。Current backlog は P6-B/C T-605..612、bound Session bootstrap T-613..615、safe startup authority restoration T-616..620。T-515 は historical/non-blocking で P0〜P5 を open に保つ根拠にしない。PR #3445 の diagnosis improvement は stalled-generation や startup-restore completion を証明しない。Recovery は operation-local かつ compositional に保ち、central operation registry、universal governance store、global fail-open bypass を追加しない。
>
> 差異注記: 本 SPEC は SPEC #2359 の Inspection Resume zero-mutation 契約を supersede する（FR-012）。また本 SPEC は merge gate 自体を変更するため auto-merge 対象外とし、人間のレビューと GUI 視覚確認を必須とする（原典の備考）。

## 目的と対象範囲

2026-07-29 の hooks census では、約 50 gate family と 240 以上の拒否メッセージを確認した。問題は gate の総数ではなく、直近に追加された execution binding、ECR、verification、obligation、settlement の状態機械が合成されたとき、agent が要求を満たすことも安全に停止することもできない点にある。

本 SPEC は、すべての blocking gate を次の 3問テストで評価する。

1. **満たせるか**: agent が条件を満たす合法かつ到達可能な経路を持つ。
2. **見えるか**: 要求、現在状態、復旧 operation を agent と人間が観測できる。
3. **誤爆しないか**: 正当な作業や環境障害を false positive で止めない。

Issue #3394 で承認された後発裁定を本 SPEC の必須同梱修正として扱う。したがって、全 mutating tool call に同期 Host probe を課す PreToolUse blanket binding gate は削除し、binding probe は pane dispatch、continuation、recovery のように Host authority が本当に必要な operation に限定する。

Owner Bundle（原典）:

| Owner | 分類 | 本 SPEC での扱い |
|---|---|---|
| SPEC #3393 | Primary | 実装、検証、PR の主 owner |
| Issue #3394 | Bundled-required | D1〜D5 を同一 PR に含め、blanket deny を復活させない |
| SPEC #3248 | Contract dependency | ECR、Stop chain、gate governance の正本を amendment で同期 |
| SPEC #2359 | Contract dependency | generation、binding、Continue、Resume の supersede を同期 |
| SPEC #3164 | Contract dependency | typed producer、eligibility、Owner Resolution を再利用 |

2026-08-03 Addendum の Owner Bundle: SPEC #3393 が Primary execution owner（governance liveness、effect/cause kernel、recovery reachability、staged delivery）。Issue #3415 は Bundled-required（user adjudication と live deadlock evidence）。SPEC #3248 は Bundled-required contract owner（gate、Stop、obligation、classifier、transport-intent governance）。SPEC #2359 は Bundled-required contract owner（exact Session/Workspace recovery と operation-local authority outcomes）。PR #3419 は Delivered prerequisite（legacy built-in Agent identity canonicalization）。Issue #3412 は Delivered baseline（split-root publication と rolling-Host recovery）。Issues #3411、#3410、#3245 は Reference-only（independent deadlock と false-positive evidence）。P0〜P5 の既存 delivery と T-515 の historical settlement audit は P6 の prerequisite ではない。SPEC #3248 の既存 unrelated pending tasks も P6 の hidden completion requirement にしない。

2026-08-05 Addendum の Owner Bundle: Primary は SPEC #3393（continuation semantics、execution authority、startup launch admission、failure routing）。Bundled-required contract は SPEC #2359（persisted pane restoration は exact-session/no-fallback behavior と Paused placeholders を保持）。Dependent follow-up は SPEC #1935 / closed Issue #3398（browser-check managed-hook fallback convergence、別 PR で配信済みで AC-25〜28 の completion blocker ではない）。Reference-only は Issue #3423 と PR #3427（historical `ReboundCurrent` fix、その旧 `SuccessorCreated == Prepared` 前提は P6-A activation semantics により superseded）。

## 対象外

- hooks の非 blocking 機能 7 系統: context injection、live bridge、workspace projection、coordination event、managed asset materialization、provider bridge、bookkeeping。
- command shape gate と owner guard の全面再設計。
- CAS、append-only generation ledger、capability epoch、no-local-fallback の暗号・整合性モデルの置換。
- lane 廃止で消滅する intake gate の延命。
- README への内部 gate 設計の記載。
- #3164 の Owner Resolution、Issue create transport、候補 storage の再実装。
- #4686 addendum の対象外: global fail-open、timeout changes、contention と無関係な corrupted optional-sidecar handling、GUI changes、governance store redesign。
- #4788 addendum の対象外: new launch/worktree operations、Host capability や integrity validation の弱体化、Work shards の書き換え、GUI design changes、#4805 で配信済みの AC-1/4 の再実装。
- #3713 amendment の対象外: central policy registry、execution/Host authority の弱体化、external files の上書き、GUI redesign、Monitor stop settlement semantics の変更、prompt injection を explicit read acknowledgement として扱うこと。

## 用語

- **3問テスト**: blocking gate の維持、修正、warning 降格、削除を決める判定基準。
- **詰み（dead end）**: gate が要求する artifact または状態を、別の gate や環境条件が生成不能にする合成状態。
- **ECR**: Execution Control Record。Active、Completed、Blocked の terminality を持つ。
- **generation**: 単一 writer authority の世代。新しい producing session は同一 generation への正当な再 bind、または successor generation を得る。
- **binding**: session と generation の authority 関係。
- **免除チャネル**: recovery 自体を旧 binding gate で塞がない standalone `gwtd` JSON operation。
- **trivial verification**: 検証対象が存在しないこと自体を、理由付き derived plan と空 run で証明する verification。
- **宣言済み生成物**: verification plan に repo-relative path として明示され、plan integrity の対象となる command output。
- **typed eligibility**: SPEC #3164 FR-025 の候補昇格規則。allowlisted deterministic evidence は 1 件、interpretive evidence は異なる session の 2 件を必要とする。
- **Operation-local outcome**（2026-08-03 addendum）: 各 operation が所有する固有 result に、共通の effect/cause metadata を additive に添える結果。中央 registry は第二 SOT にしない。
- **Effect**（同）: `observe`、`reversible`、`protected` の三分類。Draft create/edit は reversible、Ready/merge/release/verified terminal と destructive/irreversible/permission-sensitive effect は protected。
- **Cause**（同）: structural/transient governance failure、external wait、not-ready、authority、integrity、managed identity、domain-invalid の失敗分類。
- **Soft obligation suspension**（同）: 安全性を保護しない obligation の強制だけを監査付きで停止する状態。protected evidence は対象外。
- **Authorized Transport Intent**（同）: canonical preflight 後の protected transport を exact target と一回の attempt に束縛する single-use permit。
- **Compositional recovery reachability**（同）: operation 名だけでなく全 prerequisite が同一 snapshot で成立し、実行側と同じ probe が成功すること。
- **One-shot aggregate Stop**（同）: 一回の Stop evaluation で全 finding を収集し、一つの安定した blocker/warning response と reachable next action を返すこと。

## 振る舞い

Dead-end Inventory（原典）: DE-1 は 1 family であり、4 つの再現形状を持つ。したがって family 数は DE-1〜DE-8 の 8 件である。

| ID | 合成状態 | Agent-reachable exit | 期待観測 |
|---|---|---|---|
| DE-1 | ledger-only、deletion-only、integration branch、merge-base unavailable のいずれかで derived plan を作れず、Blocked ECR を reopen できない | 理由付き trivial plan と空 run を登録し `execution.reopen` | `execution.status` が trivial reason と Fresh evidence を表示 |
| DE-2 | ECR または generation ledger の integrity failure により通常 operation がすべて fail-closed | 旧 record を一意な quarantine path へ退避し、別 trusted audit を残して fresh Active を atomic に再材料化 | corrupt source、repair audit、new generation が識別可能 |
| DE-3 | `execution.complete` が generation-scoped Work receipt を要求する一方、`workspace.update` が binding 409 で拒否され、Continue repair が成功を誤報する | continuation repair が receipt を再読して成功を検証し、不成立なら typed failure を返す | receipt generation、binding cause、repair outcome が表示 |
| DE-4 | offline、missing upstream、git status/readback failure が agent では解消不能なのに Stop を hard block | 環境障害を warning と structured record に降格し、agent-correctable dirty/pushable state だけを block | settlement facts と severity を別々に表示 |
| DE-5 | title guard が `workspace.update` を要求する一方、cwd/repository/branch authority mismatch により operation が構造的に成功不能 | shared applicability predicate で title guard を抑制し診断 warning を返す | applicability reason と利用可能な更新経路を表示 |
| DE-6 | Resume/Continue が Inspection として起動し、その session が永続的に編集不能 | 現行 generation への正当な再 bind、または successor takeover | predecessor stale、new writer、takeover audit を表示 |
| DE-7 | `execution.reopen` が満たせない deferred obligation を hard block として復活させ、新しい Stop dead end を作る | reopen は成功させ、復活候補は typed warning と非 blocking status にする | revived、deferred、persist_failed を真実どおり表示 |
| DE-8 | verification command の生成物が repository fingerprint を変え、その run が自分自身を stale にする | plan 宣言済み生成物だけを fingerprint から除外または rebase | undeclared source mutation は引き続き stale |

Additional dead-end inventory（2026-08-03 addendum）:

- **DE-9 — operation-result fan-out deadlock**: projection、receipt、bridge、audit の一つの governance failure が operation-local に閉じず、Draft、settlement、completion、Stop へ伝播して全出口を塞ぐ。
- **DE-10 — unsatisfiable soft-obligation loop**: title、settlement 等の soft obligation が構造的に充足不能、または同一 transient failure を反復しても open のまま残り、Stop が段階的に別 blocker を返し続ける。
- **DE-11 — classifier/transport deadlock**: command-shape の広域判定が別 repository や read-only/reversible effect まで拒否し、canonical transport failure 時も protected effect と低リスク effect を区別せず全経路を塞ぐ。

ユーザーストーリー（原典）:

- US-1 — 状態と出口を知る: エージェントとして、gate に止められたとき、要求、現在状態、原因、実行可能な recovery operation を 1 回の read-only query で知りたい。
- US-2 — Blocked を GUI で理解する: ユーザーとして、停止した作業の ECR、binding、verification、settlement、復旧候補を Execution surface で確認したい。
- US-3 — Resume 後に継続する: ユーザーとして、停止した agent を Resume または Continue したら、単一 writer 性を維持したまま編集を継続してほしい。
- US-4 — 正当な完了を誤検知させない: ユーザーとして、散文、offline、store/probe 障害によって正しく完了した作業を差し戻されたくない。
- US-5 — Governance failure 下でも安全に完遂する（2026-08-03 addendum）: エージェントとして、governance infrastructure の故障中も read-only、通常実装、検証、Draft handoff を継続し、protected effect だけは exact authority/evidence/intent で守られたまま、start から Ready/merge handoff まで人間の迂回操作なしに到達したい。

Edge Cases（原典）: Host は到達可能だが receipt が欠落、stale、または generation 不一致である。同じ corrupt record に対して複数 repair が競合する。quarantine destination が既に存在する。generated output path が absolute、`..` を含む、symlink で repository 外へ逃げる、または重複する。verification command が宣言済み生成物と未宣言 source の両方を変更する。Continue と Resume が同時に同じ generation の takeover を試みる。warning の保存先自体が破損している。offline から online に戻った後、open non-blocking obligation が再評価される。同一 evidence の再送、同一 session の interpretive evidence、未知 producer が候補数を水増しする。

2026-08-24 Startup restore / W-37 ordering correction（原典）: Issue #3473 / SPEC #2359 W-37 の startup batch reaper は P6-A2 の exact restore/admission contract を前提とする。`ReadyCurrent` または一意に選択された recoverable candidate の holder Session は、spawn admission と結果が確定するまで protected startup holder とし、reaper はその current Active generation を settlement してはならない。Normative ordering は durable fresh-launch recovery → P6-A2 candidate coalescing / exact revalidation / spawn admission → selected holder protection → W-37 batch reaper → Issue Monitor / PM dispatch とする。restore に選ばれなかった current Active owner は、W-37 coordinator が exact missing/terminal/defunct と再証明した場合だけ Blocked 化できる。live/unknown、ambiguous candidate、handshake/Prepared、changed binding、非 NotFound I/O error は無変更とする。本 correction は P6-B/P6-C 全体を #3473 へ吸収しない。

Issue #3745 Compatibility Amendment（原典）: SPEC #3393 は governance compatibility のためにのみ bundled-required である。timeout や degraded snapshot は observational Board delta や proven-redundant live-forward event を省略してよいが、RuntimeState、prompt-obligation arming、authority / integrity checks、protected-effect readiness、exact transport enforcement を skip してはならない。Profiling は observe-only かつ content-free である。Issue #3745 は central registry も generic fail-open bypass も導入しない。既存の P6-B、P6-C、bootstrap、startup backlog は Issue #3745 の hidden completion requirement ではない。

Issue #3777 Successor Execution Owner（2026-08-29、原典）: Issue #3777 は、以前 Issue #3745 が扱った hook latency governance compatibility amendment の現在の primary execution owner である。execution が degrade してよいのは observational Board delta と proven consumerless duplicate Forward のみであり、RuntimeState、action-critical reminders、governance obligations、content-free diagnostics は必須のままである。

2026-09-24 Addendum（Issue #4686 — prompt lock contention）: 本 Issue の generic file-lock error は、別 process が Board coordination lock を保持せず `project-state/pm-refresh.lock` を保持している場合にも再現する。prompt Board-history reader は既に coordination writer lock を回避している。本 slice は本 SPEC 内で残りの Issue #4686 acceptance を実装するもので、deadline durations の変更や authority checks の bypass は行わない。User scenario: resident PM が、background refresh が refresh lock を所有している間に prompt を受け取る。prompt は refresh が実行されたと主張せず、明示的な degraded freshness context とともに成功しなければならない。

2026-10-02 Addendum（Issue #4788 — Resume binding recovery parity）: Linked Monitor Resume は producing authority を保持するか、その候補を拒否して既存の fresh-launch path を使わなければならない。PR #4805 が Blocked-predecessor fallback とその launch regression を配信し、本 slice はそれらを保持する。Clarification for FR-4788-1: 同一 repository/worktree で owner が一致する exact unbound Host Session は、既存の dead-holder prerequisite が通過した後に限り、execution.continue を使って Blocked predecessor の既存の audited takeover を実行できる。この rebind は Blocked を保持し、Active へ到達するには verification と execution.reopen が必要である。Bound same-session Blocked の振る舞いと completed-record immutability は変更しない。Diagnosis と execution は takeover prerequisites を共有し、mismatched owners や live holders を拒否しなければならない。FR-4788-1 launch boundary: Blocked takeover は明示的な authenticated execution.continue を通じてのみ利用可能である。Automatic prepare_resume_producing_authority は Blocked owner を mutate せず producing binding なしを返し続けなければならない（launch installer は Active authority のみを受け入れるため）。配信済みの Monitor fresh fallback は変更しない。

Issue #5790（PM prompt-to-action obligation の到達可能性）: 既存の FR-064（SPEC Issue #3431）を精密化する。canonical PM worktree では implementation / verification / pr を新規生成せず、既に残っていても prompt-to-action Stop をブロックしない。issue_update は人間の明示依頼から従来どおり生成し、成功した issue.comment / issue.spec.edit の正規経路で settle する。既知の Scheduled supervision tick / Monitor 通知等は既存の完全形式識別を共用して producing obligation を生成しない。単なる [gwt] 接頭辞一致で人間の依頼を除外しない。実装セッションの gate / settlement / authority 契約は維持する。範囲外は新しい委任 settlement operation、PM 判定方式の変更、GUI、記録形式で、受け入れ owner は Issue #5790。Delivery（2026-10-20、ウメ）: PR #5796 が 2026-10-20T03:59:31Z に develop へ merge された。Independent final review で blockers なし。全 13 required CI checks PASS。残作業は owner #5790 については無し。

## 機能要件

### Stage H0 — 可視化と #3394 bootstrap

- **FR-001**: read-only JSON operation `execution.status` は ECR、blocked reason、missing verification、binding cause、generation、settlement facts/severity、obligation、evidence、available recovery を 1 応答で返さなければならない。
- **FR-002**: Issue #3394 D2 に従い、PreToolUse の blanket execution-binding gate と dispatcher 側の同等 step を削除しなければならない。authenticated Host probe は pane dispatch、continuation、recovery validation に限定して維持する。
- **FR-003**: Issue #3394 D1、D3-R、D4、D5 を同梱しなければならない。worktree anchor の第3形状、continuation repair の read-after-write 検証、`hook.health` と read-only git の repository anchor、typed diagnostics を実装し、一般 mutating call の deny には利用してはならない。
- **FR-004**: GUI Execution surface は ECR、binding、blocked reason、verification、settlement severity、recovery action を表示しなければならない。

### Stage H1 — 詰みの解消

- **FR-005**: plan derivation は DE-1 の 4 形状で、理由 enum を持つ `derived` な trivial plan を発行しなければならない。正規の trivial plan に限り empty run から Fresh evidence を作成できなければならない。（補足、2026-12-27：取り込み先のブランチが分からない時は、自分のブランチと `work/` のブランチを除いたほかのブランチから分かれた所を起点にして、コミット済みの変更も調べる。`merge-base unavailable` の trivial plan は、起点も変更も見つからない時だけに出す。コミット済みの変更を、調べずに確認済みにしない）
- **FR-006**: repair operation は corrupt ECR/ledger を一意な `.corrupt-*` path へ退避し、corrupt store とは別の trusted repair audit を残し、lease 下で owner ledger、ECR、pointer、fresh generation を atomic に整合させなければならない。
- **FR-007**: settlement evaluator は facts と severity を分離しなければならない。`MissingUpstream`、offline、`GitStatusError`、`RemoteReadbackError` は warning とし、`PathDirty`、`CommitNotPushed`、`RemoteDiverged` は remote が到達可能で agent が修正できる場合だけ hard block とする。
- **FR-008**: title guard と `workspace.update` は同じ applicability predicate を共有し、cwd、repository、branch、session authority のいずれかが不成立なら title requirement を発火させてはならない。
- **FR-009**: verification plan は repo-relative generated output allowlist を integrity 対象として保持しなければならない。absolute、parent traversal、repository 外 symlink を拒否し、宣言済み path だけを fingerprint から除外または rebase しなければならない。
- **FR-010**: `execution.reopen` は deferred obligation の充足可能性を原子的な前提にしてはならない。reopen を成功させ、復活処理を non-blocking typed outcome と status warning にし、保存失敗を成功として報告してはならない。

### Stage H2 — Resume と agent-reachable continuation

- **FR-011**: 免除チャネルに continuation JSON operation を追加し、戻り値を `rebound_current` または `successor_created` としなければならない。同一 current Active authority は再 bind し、terminal または foreign ownership は既存 prepare/activate transaction で successor を作る。
- **FR-012**: Resume 起動は producing authority を回復しなければならない。最新の正当な Resume/Continue を単一 writer とし、predecessor binding を stale 化し、takeover を ledger に監査記録する。SPEC #2359 の Inspection Resume zero-mutation 契約を supersede する。

### Stage H3 — 削除、降格、ガバナンス

- **FR-013**: push-only completion scanner と assistant commitment transcript scanner を削除しなければならない。prompt 起点の structured obligation gate は維持する。
- **FR-014**: self-improvement probe/store infrastructure failure と settlement の環境障害は Stop block ではなく warning と structured tracing にしなければならない。healthy store では non-blocking open obligation を保持し、corrupt store 自体への記録を要求してはならない。
- **FR-015**: 新規 blocking gate の計画と検証 guidance は、reachable recovery operation、diagnostic visibility、positive test、false-positive negative test を必須にしなければならない。正本は SPEC #3248 amendment と generated `gwt-plan-spec` / `gwt-verify` guidance とし、README や削除済み constitution を設計正本にしてはならない。
- **FR-016**: production の self-improvement producer は transcript keyword scan ではなく typed managed-hook failure event を発行しなければならない。event は producer、gate ID、failure code、target artifact、contract revision、session/event key、fingerprint を持ち、SPEC #3164 FR-025/FR-039 の登録 producer、typed eligibility、bounded Owner Resolution を再利用しなければならない。（置き換え、2026-12-25 に明記：受け手の自己改善の仕組みは 2026-09-05 の裁定で機能ごと廃止した（specs/core/self-improvement-feedback-loop.md は retired）。この行のうち、候補の登録、適格の判定、Owner Resolution に関わる部分は廃止済み。gwt の摩擦と不具合の報告は specs/core/gwt-feedback-reporting-path.md による。削除せず明記して残す）

### 2026-08-03 Addendum — Governance Liveness and Protected Effects

- **FR-017**: JSON operations と hook policies は operation-local typed outcomes を保持しなければならない。shared kernel は additive な effect、cause、stable fingerprint、retryability、target state/generation、audit metadata、operation-local recovery probe results に限定され、central operation/outcome registry になってはならない。Diagnosis と execution は同じ side-effect-free prerequisite evaluators を呼ばなければならず、利用不能な候補は diagnostics としてのみ見え、`available_recoveries` には決して入らない。`execution.status` は invocation anchor、durable Project State root、exact Session worktree を一つの recovery context へ bind し、ECR を worktree から読み、Host continuation を Project State root で probe しなければならない。Workspace-home、exact-worktree、nested-cwd の invocation shapes は一致しなければならず、foreign repository、sibling worktree、branch mismatch は fail closed とする。missing、unreadable、corrupt、deleted、replaced な durable Session は read-only ECR facts を保持しつつ、全ての protected recovery probe と execution を fail closed にしなければならない。adopt/repair/reopen は owner→Session lease/CAS の下で exact preflight Session snapshot と predicate を再検証し、不一致時は全 authority bytes を保持する。exact-unbound Session については、Session binding と `workspace.ensure` が要求する Host capability を install できない場合、`execution.adopt` を advertise も実行もしてはならない（その takeover suffix が canonical continuation を fence してしまうため）。
- **FR-018**: Effect classification は少なくとも `observe`、`reversible`、`protected` を区別しなければならない。Draft create/edit は reversible。Ready、merge、release、verified completion、authority/integrity/managed-identity changes、destructive/irreversible mutations、append-only external messages、review resolution は protected。
- **FR-019**: Cause classification は structural governance failure、transient governance failure、external wait、not-ready、authority、integrity、managed identity、domain-invalid を区別しなければならない。transient fingerprint は operation、cause、repository/target、relevant state、execution generation を bind する。
- **FR-020**: suspendible soft obligation は structural governance failure で即時に、同一 transient fingerprint の 3 回目の連続発生で suspend しなければならない。Success または fingerprint component の変更で counter は reset される。Authority、integrity、managed identity、destructive/irreversible effect、protected evidence は決して suspend も auto-expire もしない。
- **FR-039**: FR-020 の suspend の対象は、担当が自分の操作で片付ける soft obligation のうち、GitHub の返事を待つもの（`issue_update` の `issue.comment`・`issue.spec.edit`、`pr` の `pr.create`・`pr.edit`）とする。`implementation` と `verification` は evidence なので suspend しない。`pr.ready` は protected なので数えない。数えるのは、回線の失敗、時間切れ、上限、途中までしか読めなかった場合で、GitHub が内容を見て断った失敗は数えず、数を 0 に戻す。fingerprint は、操作、原因、宛先、まだ開いている依頼、execution generation から作る。3 回目で Stop は warning に替わり、その依頼を待たない。依頼は開いたまま残し、`execution.complete` と Ready はこれまでどおり拒否する。操作の返事には `soft_failure`（数、上限、suspend したか）を付ける。suspend した記録は integrity hash 付きで残し、書き換えられた記録、読めない記録、別の Session の記録は数えない。
- **FR-021**: observe/reversible effects に対する governance infrastructure failure は warning と structured audit を発し、ordinary work、Draft、read-only、Stop を block してはならない。Audit persistence failure は low-risk effects では warn し、protected effects では deny する。Protected fail-open は禁止である。
- **FR-022**: semantic classifier は target repository、operation、effect を分類しなければならない。その最初の delivery slice は observe/non-destructive behavior に対して observation-only であり、新しい protected enforcement を activate してはならない。Shell-hook classification は pre-filter/diagnosis のみであり、authorization は exact operation/transport sink に残る。
- **FR-023**: Protected remote mutation は canonical authority/readiness validation の後にのみ発行される exact single-use Authorized Transport Intent を使わなければならない。Writer、consumer、consumption fence、transport attempt、exact readback は classifier-driven protected enforcement と同じ final activation slice で配信されなければならない。Consumed、expired、mismatched、response-unknown、replayed intent は fail closed とする。
- **FR-024**: Stop dispatch は全 active checkers を一度だけ評価し、warning、suspended obligation、protected blocker、reachable recovery を一つの deterministic response へ集約しなければならない。Evaluation と capture/refresh commits は分離し、各 side effect は最大 1 回だけ発生させる。First-block return と blocker-by-blocker retry loops は禁止である。

### 2026-08-05 Addendum — Startup restore authority preflight

背景（原典）: v9.73.0 startup auto-resume は、persisted open Agent pane の durable Session が current Execution generation を安全に所有できることを証明する前に全 pane の launch を試みた。SPEC #3393 P6-A が `successor_created` を既に activated な binding を返すよう変更した一方、launch path は以前の `PreparedContinuation` 前提を保持していた。その結果、`Prepared continuation no longer matches its owner generation attempt` や `execution binding owner does not match the linked Session owner` といった rapid startup failures、raw global Issue Monitor notifications、usable agent が存在しないのに Active と投影される Work rows が生じた。

- **FR-025**（Side-effect-free startup preflight）: Startup restore は、placeholder の除去、authority の mutate、process の spawn、Work resume event の発行に先立ち、exact persisted Session、provider conversation、repository/worktree/branch identity、owner、current generation、recoverability を評価しなければならない（MUST）。
- **FR-026**（Activated continuation contract）: Resume continuation coordinator が返す `rebound_current` と `successor_created` はいずれも既に activated な durable binding を運ぶ。Launch はその binding を install する前に trusted owner を Session へ install しなければならない（MUST）。`PreparedContinuation` は genuinely prepared で not-yet-activated な launches のために予約される。
- **FR-027**（One automatic producer per owner）: Startup は candidates を trusted owner で group 化しなければならない（MUST）。current Active generation に既に bound された unique pane が勝つ。bound された pane が無い場合、recoverable candidate は正確に 1 件だけが continue でき、複数の unbound/recoverable candidates は ambiguous として Paused のままにしなければならない（MUST）。
- **FR-028**（Contextual non-error recovery）: unavailable、ambiguous、または preflight-to-activation race に敗れた startup candidate は、自身の Work/Pane 内の English `Needs recovery` detail とともに `Stopped`/Paused のままにならなければならない（MUST）。Automatic startup failures は global Issue Monitor toast を発行せず、raw authority diagnostics を公開せず、Work を Active と mark してはならない（MUST NOT）。Technical detail は structured logs に残る。

### 2026-08-24 Direct follow-up — 自動 escalation の refusal triage（#3710 / #3696）

`execution.complete` の agent-correctable な拒否が、operation family と表示文言の文字列一致だけで permission refusal と判定され、不要な blocked escalation と `needs_human` を作っている。#3710 を primary implementation owner、#3696 を具体的な回帰 evidence とする。

- **FR-029**（構造化 refusal disposition）: 自動 escalation の判定は、拒否元が返す stable reason code、cause、recoverability、reachable action を使用しなければならない。表示文言の文字列一致を分類根拠にしてはならない。
- **FR-030**（Agent-recoverable suppression）: stale/missing verification、plan changed、dirty/unpushed Work event store など、agent が提示された操作で回復できる拒否は Board escalation と `needs_human` を作ってはならない。元の recovery action はそのまま caller へ返す。
- **FR-031**（Human-required preservation）: authority、permission、immutability により caller 自身では解消できない拒否は従来どおり escalation し、原因・依頼・再開条件は構造化 cause と一致しなければならない。

### 2026-08-31 Issue #3465 Amendment — Session-owned Discussion Stop Gate

Context（原典）: machine-local discussion log は repository-shared である一方、Stop は Session-local lifecycle decision である。canonical active proposal が Stop を block するには immutable origin ownership が必要である。Cross-Session discovery と resume visibility は repository-scoped のままで、本 amendment で狭めない。

- **FR-033**（原典 FR-031）: `discussion.update` は canonical entry の作成時に、正確な `GWT_SESSION_ID` から caller-controlled-inaccessible な `Origin Session` metadata を記録しなければならない。同じ date/title entry の書き換えは記録済み origin を保持し、ownership を暗黙に移転してはならない。exact Session が利用不能な場合、writer は metadata-free compatibility entry を保持してよい。
- **FR-034**（原典 FR-032）: discussion Stop checker は dispatcher の既存 current Session を消費し、origin が正確に一致する entries からのみ blockers を選択しなければならない。Foreign、unscoped、current-Session-unknown な entries は Stop に対して fail open とする。Global `load_pending_resume` の振る舞い、discussion search、明示的な resolve/park/reject transitions は変更しない。

### 2026-09-24 Addendum — Issue #4686 prompt lock contention

- **FR-4686-1**: safe-boundary refresh lock acquisition は contention で待ってはならない。deferrable なのは acquisition の contention result のみであり、path、identity、ownership、post-acquisition operation failures は既存の handling を保持する。Background refresh writers は serialize し続ける。
- **FR-4686-2**: Refresh と coordination lock boundaries は holder process ID、operation name、acquisition timestamp を記録し、contention diagnostics はそれらの observations を公開する。Missing/legacy または unreadable な holder metadata は明示的に unknown であり、authority evidence には決してならない。
- **FR-4686-3**: Unavailable な prompt Board reads は、既存の available context と retry position を保持しつつ、Board context の欠落を明示的に報告しなければならない。空の successful read に見せてはならない。

### 2026-10-02 Addendum — Issue #4788 Resume binding recovery parity

- **FR-4788-1**: Execution status は recovery operation と同じ durable Session と Host binding prerequisites を評価しなければならない。binding のない linked Resume Session は Host が reject する adoption を決して advertise してはならない。Recovery は repository、owner、holder-liveness、terminality、integrity boundaries を保持しなければならず、local に回復できない場合は doomed operation を示唆せず明示的でなければならない。
- **FR-4788-2**: Issue Monitor status は、missing execution binding を持つ live linked Session を ordinary idle sessions とは別に識別しなければならない。既存の read-only active-session inventory を拡張し、admission、occupied slots、auto-requeue、GUI behavior は変更しない。

### Issue #3713 — Runtime coordination harness（2026-10-15）

Scope and owner（原典）: Issue #3713 は以下に承認された coordination rules とその plugin-conflict follow-up（comment 5351453914）の delivery owner である。本 amendment は既存 hooks SPEC #3393 に属し、PM responsibilities は #3431、GitHub mutation policy は #1942 に残る。

Enforcement mapping（原典）:

| Rule | SKILL/guidance | Hook | Operation / recovery |
|---|---|---|---|
| Agent addresses PM, PM addresses user | coordination and PM guidance explain responsibility | existing blocker escalation and Stop chain | Board post rejects non-PM user mentions, including recovery posts; retry with agent:pm or registered PM session mention |
| PM reads Board bodies each cycle | PM guidance requires explicit Board read | prompt injects unread count/kind; Stop rejects unread blocked/handoff | board.show records only returned entry IDs in a session-local receipt; read with all:true to recover |
| Close only after checking recent owner evidence | PM guidance explains evidence before stop | agent close/monitor operation checks recent owner entries | exact caller receipt versus owner entries in preceding 10 minutes; board.show all:true then retry |
| Branch observations are fresh | PM guidance says fetch each cycle | warning when branch inspection occurs without a fetch observed in the same turn | warning-only, git fetch origin then inspect again |
| External skills agree with mutation policy | generated guidance gives canonical alternatives | skill-use/prompt advisory before conflicting commands execute | hook.health lists count, files and affected commands; reuse actual GitHub-write classifier |

- **FR-H3713-1**（原典 H3713-1）: durably registered な exact PM session だけが agent Board post から user へ address できる。通常と recovery の両 delivery paths が同じ check を強制し、unsupported/invalid managed session identity は PM privilege を取得できない。Human GUI Board posts は既存 path を保持する。Rejection は agent に PM へ address するよう伝える。
- **FR-H3713-2**（原典 H3713-2）: Explicit Board read receipts は machine-local、session-scoped で、reminder injection state とは分離される。成功した board.show が実際に返した entries のみを、audience/limit filtering の後に記録し、automatic injections は reading を acknowledge しない。新しい revision/entry は unread のままである。Prompt counts と kind breakdown は observations であり、PM が何かを読んだという主張ではない。
- **FR-H3713-3**（原典 H3713-3）: registered PM は、その Board scope に unread blocked/handoff entries がある状態で turn を終えてはならない。recovery は bodies を返す executable board.show JSON envelope である。Non-PM sessions とそのような unread entries のない PM は block されない。Optional Board/receipt infrastructure failure は明示的に診断され fail-open であり、failure 時に zero unread と主張してはならない。
- **FR-H3713-4**（原典 H3713-4）: Agent pane.close（aliases を含む）と issue.monitor.stop は、target owner が過去 10 分以内に投稿した Board evidence を caller が明示的に読んでいない間は refuse する。authenticated caller session が receipt key であり、実際の target session/linked owner が scope を決める。blanket close ban を追加せず human GUI close を変更しない。Receipt update で retry が可能になり、その後の新しい owner post は prior read を無効化する。Infrastructure errors は warn し、成功した evidence を捏造しない。
- **FR-H3713-5**（原典 H3713-5）: Freshness は warning-only である。成功した PostToolUse git fetch は current session turn を mark し、SessionStart/UserPromptSubmit が fresh turn を開始する。same-turn fetch のない branch inspection は actionable warning を発する。Failed/unknown fetch は freshness を確立しない。
- **FR-H3713-6**（原典 H3713-6）: HookEvent と RawHookEvent は optional な active_skill と active_plugin identity を保持し、snake/camel spellings を一貫して受理する。それらは advisory provenance であり authorization では決してない。Legacy payloads は引き続き受理される。
- **FR-H3713-7**（原典 H3713-7）: external skill instructions が execution に至る前に、advisory context が current GitHub mutation policy と矛盾する commands を検出し canonical operation alternatives を供給する。Read-only gh は conflict ではない。`gh pr merge` を含む forbidden GitHub writes は実際の operation policy に従い、repository merge automation が権威であり続ける。External plugins を書き換えてはならない。Bounded scanning は symlink traversal を避け、partial/unavailable diagnostics を正直に報告する。hook.health は conflicting file paths/count を列挙し、advisory conflicts のみを理由に health を fail にしない。
- **FR-H3713-8**（原典 H3713-8）: 全ての新しい denial は reachable recovery、diagnostic visibility、positive denial test、false-positive-negative escape test を持たなければならない。Real operation/hook integration、session isolation、limited Board reads、PM exemption、recent/expired evidence、malformed/missing advisory state、legacy hook payloads を exercise する。

H3713 close/recovery integration clarification（原典）: explicit all:true recovery read は capped 500-entry hot projection だけでなく provider history を取得しなければならない。そうでなければ古い unread critical entry を永遠に acknowledge できない。returned IDs を記録する前に audience/limit filters を適用する。prompt deadlines は変更せず、unavailable observations は正直に報告する。complete read が incremental coverage を確立できるのは completeness/anchor checks を伴う場合のみで、revision/backdated-arrival/overflow detection を保持する。Correlated self-close も authenticated pane.close path である。その owner に対する他 agents の recent posts は capability acceptance の前に同じ read guard を使わなければならず、caller 自身の posts は暗黙に known とする。Refusal は originating direct-response channel を通って伝わり、executable Board-read envelope とともに CLI に到達し、capability/window/session を変更しないままにしなければならない。ClientHub-only refusal は不十分である（self-close clients は direct acceptance を待つため）。Agent-controlled close は visible canvas に影響する。Isolated headed Chromium coverage を両 themes で追加し、実際の refusal/read/retry behavior と console/page errors ゼロを確認する。Human visual confirmation は n/a（autonomous）。

H3713 final review clarifications（原典）: PM prompt observation は receipt decoding、history selection、manifest checks を残りの aggregate deadline の背後に置く。Timeout は unknown を報告し fail open で、zero と主張することは決してない。durable PM-registration lookup の小さい部分だけが bounded worker に先行し、通常・retired sessions は expiry 後も silent のままである。External instruction inventory は既定で enabled Claude plugins を対象とする。明示的な `.gwt/external-skill-roots.json` は automatic discovery を置換する。全ての desired roots を列挙するか、file を削除して discovery を復元する。この reversible override は scan を deterministic かつ bounded に保ち、inactive caches の additive sweep ではない。Monitor stop は observed launch window を persisted target Session へ解決する。Raw/combined compatibility は双方向に働き、2 つの qualified IDs は exact tab/window match を要求する。Missing、corrupt、ambiguous な workspace binding は明示的な optional-check warning であり、捏造された evidence ではない。

### 後続 Issue の散文要件

- **FR-035**（転記時付番、原典 Issue #3626: Resume installer failure liveness）: Automatic Resume/Continue は、continuation coordinator が成功しても capability installation が失敗した場合に input-capable であり続けなければならない。別個の unbound Session を開始し、predecessor authority/binding と owner ledger を保持し、degraded launch に対して bound bearer を決して発行しない。Fresh と explicitly prepared launches は既存の refusal behavior を保持する。理由と Start Work / Launch recovery を pane と Issue Monitor notifications に表示し、durable diagnostic evidence を残す。caller は degraded launch 上に Active execution identity を観測してはならない。Issue #3626 が implementation と acceptance の owner であり続ける。
- **FR-036**（転記時付番、原典 Issue #7349: Codex branch freshness recovery）: provider が process exit status のない shell output を供給する場合、advisory は `pm.branch_freshness.refresh` を提示しなければならない。registered PM だけがその project context でこの operation を invoke できる。この operation は `git fetch origin` を実行し、child の成功 exit の場合にのみ same-turn freshness を記録する。string-only response、failed fetch、foreign Session は receipt を供給しない。Codex-shaped regression test が warning、recovery、next-turn reset を exercise しなければならない。
- **FR-037**（転記時付番、原典 Issue #7852: PM の未読確認の上限）: 大規模な Board を持つ PM が UserPromptSubmit を実行すると、明示読了カーソル以降を件数・バイト上限付きで観測する。順次回収用の board.show は同じカーソルから実際の本文を返し、成功した明示読み取りだけがカーソルを進める。続きがある場合は部分結果と明示し、失敗は未知として扱う。Stop と close の既読証跡は維持する。

### 2026-12-24 Addendum — `workspace.ensure` の実行環境の確認（T-613／T-614）

- **FR-038**: `workspace.ensure` が Work を作成または修復してよいのは、runtime target が Host で、Docker binding を持たない durable Session だけとする。Docker binding が残る Host Session は、probe と実行の両方で、何も書き込まずに断る。Docker Session では、同じ Session の参照を持つ既存の割り当ての確認だけを行い、足りない Session 参照を書き足さない（work-session-continuation FR-618）。検証した後に runtime target または Docker binding が変わった場合は、Session lease の中で照合し直して断る。

## 受け入れ基準

- **AC-001**（原典 AS-1 / US-1）: DE-1〜DE-8 のいずれかの状態で `execution.status` を実行すると、ECR、binding cause、verification、settlement、obligation、利用可能な recovery が 1 応答で返る。
- **AC-002**（原典 AS-2 / US-1）: Host 不達または binding 不整合の状態で Git、Edit/Write、Cargo の一般 mutating call を実行しても、PreToolUse blanket gate は拒否せず、Host authority が必要な operation だけが typed error を返す。
- **AC-003**（原典 AS-3 / US-1）: DE-1 の各再現形状と Blocked ECR の状態で plan derive、empty run、reopen を順に実行すると、GUI 操作なしに Active へ戻る。
- **AC-004**（原典 AS-4 / US-1）: corrupt ECR または ledger の状態で repair operation を実行すると、旧 record は失われず quarantine され、fresh Active と trusted repair audit が atomic に作られる。
- **AC-005**（原典 AS-5 / US-2）: Blocked、stale binding、host-unreachable の各状態で Execution surface を開くと、状態、理由、次の recovery action が Operator tokens と共有 UI primitive で表示される。
- **AC-006**（原典 AS-6 / US-1）: offline、missing upstream、git status/readback failure の状態で Stop settlement を評価すると、warning と structured record を返して Stop を塞がない。
- **AC-007**（原典 AS-7 / US-1）: dirty または unpushed で remote が到達可能な状態で Stop settlement を評価すると、agent が commit/push で直せる具体的理由を hard block として返す。
- **AC-008**（原典 AS-8 / US-1）: `workspace.update` が authority mismatch で構造的に不可能な状態で title guard を評価すると、要求を出さず applicability warning を返す。
- **AC-009**（原典 AS-9 / US-1）: verification command が宣言済み生成物だけを変更した状態で run を完了すると、evidence は Fresh のままになる。未宣言 source mutation では Stale になる。
- **AC-010**（原典 AS-10 / US-1）: deferred obligation の状態で `execution.reopen` を実行すると、reopen は成功し、obligation persistence outcome は `revived`、`deferred`、`persist_failed` のいずれかとして真実どおり返る。
- **AC-011**（原典 AS-11 / US-3）: Host restart 中の current Active generation で agent が continuation operation を実行すると、`rebound_current` で同一 authority を回復する。
- **AC-012**（原典 AS-12 / US-3）: terminal または foreign-owned generation を Continue/Resume すると、`successor_created` で新 generation が Active になり predecessor binding は stale になる。
- **AC-013**（原典 AS-13 / US-4）: 正当な完了報告に「実装しました」「検証しました」等が含まれていても、Stop するとき transcript scanner は block しない。
- **AC-014**（原典 AS-14 / US-4）: self-improvement probe/store infrastructure failure の状態で Stop しても、warning と tracing を残し Stop を塞がない。（廃止、2026-12-27 に明記：自己改善の仕組みは機能ごと外したので、その障害を扱う処理は無い。specs/core/self-improvement-feedback-loop.md（2026-09-05 の裁定で廃止）、本仕様 FR-016）
- **AC-015**（原典 AS-15 / US-4）: registered deterministic evidence 1 件または interpretive evidence が異なる 2 session に到達した状態で typed eligibility を評価すると、既存 Owner Resolution を通じて candidate の owner Issue が作成または再利用される。（置き換え、2026-12-25 に明記：受け手の自己改善の仕組みは 2026-09-05 の裁定で機能ごと廃止した（specs/core/self-improvement-feedback-loop.md は retired）。この行のうち、候補の登録、適格の判定、Owner Resolution に関わる部分は廃止済み。gwt の摩擦と不具合の報告は specs/core/gwt-feedback-reporting-path.md による。削除せず明記して残す）
- **AC-016**（原典 AS-16 / US-4）: 新しい blocking gate の計画について plan/verify contract test を実行すると、recovery、visibility、positive/false-positive-negative test のいずれかが欠ける案は acceptance を満たさない。
- **AC-017**（原典 AC-1）: `execution.status` が DE-1〜DE-8 を識別する十分な facts、severity、recovery を返す。
- **AC-018**（原典 AC-2）: Host/binding failure でも一般 Git、Edit/Write、Cargo を blanket deny しない。
- **AC-019**（原典 AC-3）: #3394 D1〜D5 の回帰 fixture がすべて GREEN で、repair は偽成功を返さない。
- **AC-020**（原典 AC-4）: DE-1 の 4 fixture が trivial plan、empty run、reopen を完了する。
- **AC-021**（原典 AC-5）: corrupt ECR/ledger が data loss なしに quarantine され fresh Active へ復旧する。
- **AC-022**（原典 AC-6）: GUI Execution surface が Blocked、stale、host-unreachable、recovery action を表示する。
- **AC-023**（原典 AC-7）: settlement matrix が環境 warning と agent-correctable hard block を区別する。
- **AC-024**（原典 AC-8）: title guard は `workspace.update` 不可能時に発火しない。
- **AC-025**（原典 AC-9）: 宣言済み生成物は evidence を自己無効化せず、未宣言 source mutation は Stale にする。
- **AC-026**（原典 AC-10）: reopen obligation outcome が truthful かつ non-blocking である。
- **AC-027**（原典 AC-11）: continuation が `rebound_current` と `successor_created` を正しく返す。
- **AC-028**（原典 AC-12）: Resume 後に編集でき、predecessor stale と takeover audit を確認できる。（原典注記: 2026-07-31 delivered、PR #3408 merged — 自動 Resume 4 経路が spawn 前に continuation coordinator で PreparedContinuation へ昇格。unlinked は観察起動 carve-out として fail-open）
- **AC-029**（原典 AC-13）: 正当な完了報告が散文 scanner で block されない。
- **AC-030**（原典 AC-14）: self-improvement/settlement infrastructure failure が warning になり Stop を塞がない。（一部置き換え、2026-12-27 に明記：自己改善の仕組みは機能ごと外したので、その障害は扱わない。記帳の環境の障害を警告にとどめ、終了を止めないことは有効。specs/core/self-improvement-feedback-loop.md（2026-09-05 の裁定で廃止）、本仕様 FR-014）
- **AC-031**（原典 AC-15）: typed producer が deterministic 1 件／interpretive 2 session の eligibility と owner resolution に接続される。（置き換え、2026-12-25 に明記：受け手の自己改善の仕組みは 2026-09-05 の裁定で機能ごと廃止した（specs/core/self-improvement-feedback-loop.md は retired）。この行のうち、候補の登録、適格の判定、Owner Resolution に関わる部分は廃止済み。gwt の摩擦と不具合の報告は specs/core/gwt-feedback-reporting-path.md による。削除せず明記して残す）
- **AC-032**（原典 AC-16）: gate governance contract tests、Rust/frontend tests、fmt、clippy、doc、coverage、ユーザー視覚確認がすべて完了する。
- **AC-033**（原典 AS-17 / US-5）: projection/bridge/receipt failure、または managed Project State root が linked worktree と異なる exact unbound durable Session があるとき、workspace home、exact worktree、nested cwd のいずれから diagnosis を生成しても、3 つの invocation anchors が同じ exact Session recovery context を解決し、各 operation は固有 outcome に effect/cause/fingerprint/state/generation metadata を保持し、`available_recoveries` は operation-local prerequisite probe が通過する候補のみを含み、`execution.adopt` は Session binding/capability を確立できず canonical continuation を fence してしまう場合は利用不能であり、Session は `execution.continue` を使って `workspace.ensure` が利用可能になる前に 1 つの successor を作成し bind できる。legal takeover 後の valid historical rebound audit は有効なままだが、current mutation を決して授権しない。
- **AC-034**（原典 AS-18 / US-5）: governance infrastructure failure があり valid authority と integrity があるとき、read-only、low-risk local work、Draft create/edit を要求しても、operation は warning と structured audit とともに到達可能なままである。
- **AC-035**（原典 AS-19 / US-5）: authority、integrity、managed identity、destructive/irreversible mutation、append-only external messaging/review resolution、Ready/merge/release/verified terminal effect について required proof が欠落または無効なとき、operation は fail-closed のままで、automatic expiry や suspension はそれを bypass しない。
- **AC-036**（原典 AS-20 / US-5）: suspendible soft obligation について structural governance failure が証明されると初回で suspend し、同一 transient fingerprint が反復すると attempt 1 と 2 は warn し attempt 3 で suspend する。
- **AC-037**（原典 AS-21 / US-5）: transient soft-failure counter について operation が成功する、または cause、target state、execution generation、fingerprint が変化すると counter は reset される。protected evidence obligations は決して suspend しない。
- **AC-038**（原典 AS-22 / US-5）: dirty/unpushed state、missing verification、CI wait、pending user verification があるとき、normal work、Draft、read-only、Stop を要求しても、それらの facts は global deny として伝播しない。Ready/merge/release/verified terminal は 1 つの aggregate `not_ready` diagnosis を返し、CI/user verification wait は明示的な external wait のままである。
- **AC-039**（原典 AS-23 / US-5）: current repository commands、scratch repository checkout、read-only Git/GitHub queries、Draft、Ready、destructive mutations について semantic classifier が最初に ship されるとき、それは target repository と effect を識別し diagnostics を記録するが、新しい classifier-driven protected denies を activate しない。Scratch/read-only の正当な作業は reject されない。
- **AC-040**（原典 AS-24 / US-5）: 複数の Stop findings または protected remote mutation を評価すると、各 checker は 1 回だけ実行され、warnings/suspensions/protected blockers は 1 つの deterministic response と 1 つの reachable next action で返され、protected transport は owner、session、generation、repository、target/ref、reviewed SHA、effect、expiry、nonce/attempt、exact readback に bind される。intent は 1 回だけ消費できる。Protected classifier enforcement は intent writer/consumer と同じ slice で activate する。
- **AC-041**（原典 AC-17）: AS-17 が live split-root unbound-Session fixture に対して workspace-home、exact-worktree、nested-cwd invocation で pass する。全 shapes が同じ ECR と Host principal を診断し、impossible recovery は advertise されず、non-compositional adopt は mutation なしに利用不能であり、legal successor binding が ensure/update reachability を復元し、foreign/sibling/branch mismatch と missing/replaced/corrupt durable Session は byte-identical fail-close で、preflight-to-mutation Session races は authority を変更できず、historical audit integrity は current authority を与えずに有効なままである。
- **AC-042**（原典 AC-18）: AS-18 が read-only、low-risk local work、scratch repository、Draft create/edit に対して injected governance infrastructure failures の下で pass する。
- **AC-043**（原典 AC-19）: AS-19 security-negative matrix が protected fail-open ゼロと、authority/integrity/identity failure 時の byte-identical state を証明する。
- **AC-044**（原典 AC-20）: AS-20 structural と transient threshold fixtures が integrity-protected suspension audit とともに pass する。
- **AC-045**（原典 AC-21）: AS-21 reset と protected-evidence exclusion fixtures が pass する。
- **AC-046**（原典 AC-22）: AS-22 が readiness facts が protected transitions にのみ影響し、Draft/read-only/ordinary work/Stop を block せずに集約されることを証明する。
- **AC-047**（原典 AC-23）: AS-23 observe-only classifier と false-positive matrix が既存 enforcement behavior を変更せずに pass する。
- **AC-048**（原典 AC-24）: AS-24 が one-shot Stop、single-use/replay-safe intent、mixed-version refusal、simultaneous protected activation、manual bypass なしの end-to-end start→Ready/merge handoff を証明する。
- **AC-049**（原典 AS-25 / AC-25）: persisted pane の Session が current Active generation に exact に bound されているとき、startup restore が実行されると、side-effect-free preflight がその pane を選択し、global notification なしに resume する。
- **AC-050**（原典 AS-26 / AC-26）: terminal または exact-unbound Session に 1 つの unambiguous safe continuation があるとき、coordinator が `successor_created` を返すと、launch は返された binding を Active として扱い、binding の前に `linked_issue_number` を install し、Prepared-attempt validation を決して実行しない。
- **AC-051**（原典 AS-27 / AC-27）: 1 owner に複数の persisted panes があるとき、1 pane が current authority に一致すればその pane だけが auto-start する。複数の candidates が unbound で none が authoritative な場合、全て Paused のままである。（廃止、2026-12-27 に明記：再起動の時は、人が始めた担当を、同じ課題に何人いても全部戻す。スケジューラーが残した、割当の無い古い起動の窓だけを 1 つにまとめる。specs/core/execution-gate-removal.md FR-006）
- **AC-052**（原典 AS-28 / AC-28）: corrupt、foreign、blocked、unreadable、ambiguous、concurrently changed authority のとき、startup restore が実行されても placeholder と prior canonical Work outcome は変更されず、pane Details は non-technical recovery message を表示し、`issue_monitor_toast`、raw authority text、Work resume event はいずれも発行されない。
- **AC-053**（原典 AS/AC-29、#3710）: stale evidence による `execution.complete` 拒否は `verify.run` を案内し、Board entry、Issue comment、`needs_human` を作らない。
- **AC-054**（原典 AS/AC-30）: dirty Work event store による拒否は commit/push/retry を案内し、auto-escalation しない。（一部置き換え、2026-12-27 に明記：記帳が済んでいなくても、取り込みを終えた作業の終了は断らず、警告を残して通す。そのことを人へ上げないことは有効。specs/core/execution-gate-removal.md FR-026）
- **AC-055**（原典 AS/AC-31）: terminal record に対する `execution.reopen` は immutability escalation を維持する。
- **AC-056**（原典 AS/AC-32）: 同じ reason code の表示文言を変更しても disposition は変化せず、異なる cause を同じ `permission` と表示しない。
- **AC-057**（原典 AS-33 / AC-33、#3465）: canonical active discussion entries が Session A と Session B に owned されているとき、どちらの Session が Stop を評価しても、その Session 自身の entry だけが discussion blocker を生じ得る。entry order と他 Session の unresolved question は結果に影響しない。同一 Session proposals は block し、foreign-Session proposals は block しない（entry がどちらの順序で複数 active でも）。
- **AC-058**（原典 AS-34 / AC-34、#3465）: origin metadata のない active entry、または exact current Session のない Stop evaluation があるとき、discussion Stop gate は Silent である（ownership を証明できないため）。entry は repository-scoped discussion resume/discovery には引き続き visible である。`discussion.update` は rewrite 時に origin を保持し、resume discovery は backward compatible のままである。
- **AC-059**（原典 AC-4686-1）: 実際に保持された PM refresh lock が、duration assertion や timeout extension を acceptance oracle とせず、successful UserPromptSubmit dispatch と deferred-refresh explanation を生じることが実装前に RED で検証される。
- **AC-060**（原典 AC-4686-2）: 別 thread が保持する実際の coordination lock は prompt Board history delivery を妨げない。writer serialization と holder diagnostics は testable なままである。
- **AC-061**（原典 AC-4686-3）: Holder PID/operation/acquired-at と missing-holder diagnostics がカバーされ、invalid PM identity は failure のままである。
- **AC-062**（原典 AC-4686-4）: hook reachability について concern/runtime/coordination/recovery と additional direct callers を audit し、protected boundaries を保持し、明示的な Board-read degradation を検証する。
- **AC-063**（原典 AC-4788-2）: dead Blocked predecessor と linked unbound resumed Session を再現し、truthful recovery advertisement と allowed recovery path を検証する。bound same-session verification/reopen path は passing control として保持する。
- **AC-064**（原典 AC-4788-3）: Status active-session observations は linked sessions の binding absence を公開し、unlinked inspection sessions と bound linked sessions は missing producing authority として報告されない。
- **AC-065**（原典 AC-4788-5）: Required Issue test と strict workspace Clippy commands が pass し、delivery 前に fresh canonical evidence がある。
- **AC-066**（原典 AC-5790-1）: PM の実装・検証・PR 依頼は生成されず、旧記録も Stop を止めない。
- **AC-067**（原典 AC-5790-2）: PM の issue_update は issue.comment 成功経路で settle できる。
- **AC-068**（原典 AC-5790-3）: 実装セッションの同一依頼は従来どおり Stop を止め、正規 settlement で解放される。
- **AC-069**（原典 AC-5790-4）: PM 再現と既知自動通知の除外、および似た人間の明示依頼の非除外をテストする。
- **AC-070**（FR-038）: 次の場合に `workspace.ensure` が断り、現在の投影、作業一覧、作業イベントのファイルが 1 バイトも変わらない。(1) Host Session に Docker binding が残っている（割り当て先の Work が無い場合と、ある場合の両方）。(2) 検証の後、Session lease を取るまでに、runtime target か Docker binding が変わった（Host と Docker の両方）。(3) Docker Session の割り当て先の Work に、その Session の参照が無い。(1) は `execution.status` の復旧候補にも出ない。
- **AC-071**（FR-039）: 同じ `issue.comment` が回線の失敗で 3 回続くと、1 回目と 2 回目の Stop は止まり、3 回目の Stop は warning を出して通る。依頼は開いたままで、完了と Ready は拒否される。原因、宛先、依頼、generation のどれかが変わるか、操作が GitHub に届くと、数え直しになる。`verify.run` と `pr.ready` の失敗、書き換えた記録では suspend しない。

## 非機能要件

- **NF-001**（原典 NFR-001 Security）: CAS、append-only ledger、capability epoch、no-local-fallback の security core を弱めない。
- **NF-002**（原典 NFR-002 Atomicity）: repair と successor takeover は lease、prepare、activate、read-after-write validation を用い、中間 Active writer を二重化しない。
- **NF-003**（原典 NFR-003 Observability）: deny と warning は stable reason code、current state、reachable recovery を含む。
- **NF-004**（原典 NFR-004 Compatibility）: 既存 JSON fields を破壊せず additive に拡張し、新 outcome は unknown-field tolerant な consumer と両立する。
- **NF-005**（原典 NFR-005 UI）: Operator Design System tokens と既存共有 primitive を使用し、raw color や独自 overlay shell を追加しない。
- **NF-006**（原典 NFR-006 Testability）: clock、Host response、git/remote、store failure、concurrency を deterministic fixture で注入できる。
- **NF-007**（原典 NFR-007 Performance）: 一般 mutating call の hot path に同期 network probe を置かない。read-only status は通常 200 ms 以内を目標とする。
- **NF-008**（原典 NFR-008 Coverage）: 変更対象を含む workspace 全体で 90% 以上の test coverage を維持する。

## 依存仕様

- managed-hooks-v2（#3248）: ECR、Stop chain、gate governance の正本。execution evidence policy の所有者であり、本 SPEC の FR-015 の正本でもある。SPEC #3248 T-383..390 は traceability mirror。
- self-improvement-feedback-loop（#3164）: registered producer、typed eligibility、Owner Resolution を再利用する（FR-016、FR-025/FR-039 参照）。ただし同仕様は retired であり、存続する正本は削除の受け入れ基準である点に注意（差異は原文どおり転記した）。
- 参照・契約依存（ファイル未転記分を含む）: SPEC #2359（generation、binding、Continue、Resume の owner。W-31 は traceability mirror。本 SPEC の FR-012 が Inspection Resume 契約を supersede し、2026-08-05 addendum では persisted pane restoration の bundled-required contract）、SPEC #3075（workspace purpose 表示契約。GUI 変更で回帰させない）、SPEC #1935 / closed Issue #3398（browser-check managed-hook fallback convergence、dependent follow-up）、Issue #1942（GitHub mutation policy の所有者、#3713 amendment）。

## 設計

成功基準（原典）:

- DE-1〜DE-8 の全 fixture に agent-reachable exit があり、再現 RED が GREEN になる。
- human-only な session discard または GUI restart を recovery の唯一手段にしない。
- Resume/Continue 後に単一 writer を維持しながら編集可能になる。
- blocking reason の 100% が stable cause と reachable operation を提示する。
- 一般 mutating call の同期 Host probe をゼロにする。

P6 success and scope boundary（2026-08-03 addendum、原典）:

- Governance fault-injection E2E が implementation、verification、Draft、Ready/merge handoff に zero human bypass で到達する。
- Every advertised recovery が execution が使うのと同じ precondition evaluator を pass する。
- Protected effect fail-open count は zero、low-risk governance-failure hard-block count は zero。
- PR #3419 は delivered prerequisite であり再実装しない。
- P6 は 3 つの independently testable delivery stages を使う。P0〜P5 historical delivery と dependent SPECs の unrelated pending tasks は P6 を block しない。

contracts artifact（comment 5112950384）要約: `execution.status` 等の JSON operation 契約、effect/cause metadata の additive 拡張形式、Authorized Transport Intent の発行・消費・readback 契約、one-shot aggregate Stop の response 形式を定義する。詳細は原典コメントを正本とする。

data-model artifact（comment 5112948892）要約: ECR、generation ledger、binding、obligation（soft suspension counter を含む）、quarantine record、repair audit のデータ構造を定義する。詳細は原典コメントを正本とする。

## 変更履歴

- 2026-12-04: Issue #3393 から転記（version 1, revision 1）
- 2026-12-25: 廃止した自己改善の仕組みを前提にした FR-016・AC-015・AC-031 に置き換えを明記した（version 2, revision 1、#8149）。文面は変えていない
- 2026-12-25: v3 r1。意味変更。T-613／T-614 のうち、実行環境の確認の部分を FR-038 と AC-070 として定めた。Issue #3393 の tasks にだけあった条件で、実装には無かった。
- 2026-12-26: v4 r1。意味変更。FR-020 の suspend の対象と数え方を FR-039・AC-071 に定めた。要件はあったが、対象が書かれておらず、実装も無かった（#3393）。
- 2026-12-27: v4 r2。意味を変えない整理。今の決定で古くなった受け入れ基準 4 件に、廃止または一部置き換えの印を付けた（AC-014、AC-030、AC-051、AC-054）。文面は変えていない。
- 2026-12-27: v5 r1。意味変更。FR-005 に、取り込み先のブランチが分からない時の起点の決め方を足した。コミット済みの変更があるのに、調べる物が無いとしていた。
